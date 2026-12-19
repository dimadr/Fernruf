//! A positive snapshot permits PIN verification, never an automatic unlock.
use super::{AppHandle, AppLock, LockSource};
use futures_util::StreamExt;
use std::{
    os::fd::AsRawFd,
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};
use tokio::time::{sleep, timeout};
use zbus::{Connection, OwnedObjectPath, Proxy, proxy::CacheProperties};

const LOGIN: &str = "org.freedesktop.login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const DBUS: &str = "org.freedesktop.DBus";
const PROPS: &str = "org.freedesktop.DBus.Properties";
type Result<T> = std::result::Result<T, zbus::Error>;
fn unknown() -> zbus::Error {
    zbus::Error::Failure("session unavailable".into())
}

fn clock(id: i32) -> Option<Duration> {
    let mut t = nix::libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    (unsafe { nix::libc::clock_gettime(id, &mut t) } == 0)
        .then(|| Duration::new(t.tv_sec as u64, t.tv_nsec as u32))
}

pub(super) fn boot() -> Option<Duration> {
    clock(nix::libc::CLOCK_BOOTTIME)
}

#[derive(Clone, Copy)]
pub(super) struct Sample {
    at: Duration,
    slept: Duration,
}
impl Sample {
    pub(super) fn read() -> Option<Self> {
        let before = clock(nix::libc::CLOCK_MONOTONIC)?;
        let at = boot()?;
        let after = clock(nix::libc::CLOCK_MONOTONIC)?;
        if after.saturating_sub(before) > Duration::from_millis(5) {
            return None;
        }
        Some(Self {
            at,
            slept: at.saturating_sub(before),
        })
    }
    fn continuous(self, next: Self) -> bool {
        next.at.saturating_sub(self.at) < Duration::from_secs(3)
            && self.slept.abs_diff(next.slept) < Duration::from_millis(20)
    }
}

pub(super) struct Monitor {
    clear: Option<Sample>,
    pub(super) generation: u64,
    last_activity: Option<Duration>,
    #[cfg(test)]
    simulated: bool,
}
impl Monitor {
    pub(super) fn new() -> Self {
        Self {
            generation: 0,
            clear: None,
            last_activity: boot(),
            #[cfg(test)]
            simulated: false,
        }
    }
    #[cfg(test)]
    pub(super) fn simulated() -> Self {
        Self {
            simulated: true,
            ..Self::new()
        }
    }
    pub(super) fn touch(&mut self) {
        self.last_activity = boot()
    }
    pub(super) fn expired(&self, limit: Duration) -> bool {
        #[cfg(test)]
        if self.simulated {
            return false;
        }
        !self
            .last_activity
            .zip(boot())
            .is_some_and(|(start, end)| end.saturating_sub(start) < limit)
    }
    pub(super) fn ready(&self) -> bool {
        #[cfg(test)]
        if self.simulated {
            return true;
        }
        self.clear
            .zip(Sample::read())
            .is_some_and(|(a, b)| a.continuous(b))
    }
    // A missed heartbeat or a forced suspend must revoke the old grant
    // before accepting a new sample. Repeated unknown is idempotent.
    pub(super) fn observe(&mut self, sample: Option<Sample>) -> bool {
        let old = self.clear;
        self.clear = sample;
        let revoke = old.is_some_and(|a| !sample.is_some_and(|b| a.continuous(b)));
        if revoke {
            self.generation += 1;
        }
        revoke
    }
}

async fn proxy<'a>(
    c: &Connection,
    name: &'a str,
    path: &'a str,
    iface: &'a str,
) -> Result<Proxy<'a>> {
    zbus::proxy::Builder::<Proxy>::new(c)
        .destination(name)
        .path(path)
        .interface(iface)
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

type Row = (String, u32, String, String, OwnedObjectPath);
async fn graphical(
    c: &Connection,
    path: &OwnedObjectPath,
    uid: u32,
    seat: Option<&str>,
) -> Result<bool> {
    let p = proxy(c, LOGIN, path.as_str(), SESSION).await?;
    let (user, _): (u32, OwnedObjectPath) = p.get_property("User").await?;
    let (session_seat, _): (String, OwnedObjectPath) = p.get_property("Seat").await?;
    Ok(user == uid
        && !session_seat.is_empty()
        && seat.is_none_or(|s| s == session_seat)
        && p.get_property::<String>("Class").await? == "user"
        && matches!(
            p.get_property::<String>("Type").await?.as_str(),
            "wayland" | "x11"
        ))
}
async fn find_session(c: &Connection, manager: &Proxy<'_>) -> Result<OwnedObjectPath> {
    let uid = unsafe { nix::libc::geteuid() };
    let seat = std::env::var("XDG_SEAT").ok().filter(|s| !s.is_empty());
    let by_pid: Result<OwnedObjectPath> = manager
        .call("GetSessionByPID", &(std::process::id(),))
        .await;
    if let Ok(path) = by_pid {
        if graphical(c, &path, uid, seat.as_deref()).await? {
            return Ok(path);
        }
    }
    let rows: Vec<Row> = manager.call("ListSessions", &()).await?;
    let mut found = None;
    for (_, user, _, s, path) in rows {
        if user == uid
            && !s.is_empty()
            && seat.as_ref().is_none_or(|v| v == &s)
            && graphical(c, &path, uid, Some(&s)).await?
        {
            if found.replace(path).is_some() {
                return Err(unknown());
            }
        }
    }
    found.ok_or_else(unknown)
}

async fn watch(report: &impl Fn(Option<Sample>, Duration)) -> Result<()> {
    // Each reconnect creates new subscriptions and re-resolves the session.
    // A Lock whose Unlock was lost belongs to the old subscription only.
    let mut latch = false;
    let (system, user) = tokio::try_join!(Connection::system(), Connection::session())?;
    let sysbus = proxy(&system, DBUS, "/org/freedesktop/DBus", DBUS).await?;
    let bus = proxy(&user, DBUS, "/org/freedesktop/DBus", DBUS).await?;
    let xfce = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .any(|s| s.eq_ignore_ascii_case("xfce"));
    let (name, path) = if xfce {
        ("org.xfce.ScreenSaver", "/org/xfce/ScreenSaver")
    } else {
        ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver")
    };
    let mut logind_owner = sysbus
        .receive_signal_with_args("NameOwnerChanged", &[(0, LOGIN)])
        .await?;
    let mut locker_owner = bus
        .receive_signal_with_args("NameOwnerChanged", &[(0, name)])
        .await?;
    let manager = proxy(&system, LOGIN, "/org/freedesktop/login1", MANAGER).await?;
    let mut power = manager.receive_signal("PrepareForSleep").await?;
    let locker = proxy(&user, name, path, name).await?;
    let mut screen = locker.receive_signal("ActiveChanged").await?;
    let session_path = find_session(&system, &manager).await?;
    let session = proxy(&system, LOGIN, session_path.as_str(), SESSION).await?;
    let props = proxy(&system, LOGIN, session_path.as_str(), PROPS).await?;
    let mut changes = props
        .receive_signal_with_args("PropertiesChanged", &[(0, SESSION)])
        .await?;
    let mut locks = session.receive_all_signals().await?;
    let budget: u64 = manager.get_property("InhibitDelayMaxUSec").await?;
    if budget == 0 {
        return Err(unknown());
    }
    // Leave scheduling margin for logind. Never wait for process exit here.
    let allowance = Duration::from_micros(budget - budget / 5).min(Duration::from_secs(2));
    let fd: zbus::OwnedFd = manager
        .call(
            "Inhibit",
            &("sleep", "Fernruf", "Lock SSH terminals", "delay"),
        )
        .await?;
    let flags = unsafe { nix::libc::fcntl(fd.as_raw_fd(), nix::libc::F_GETFD) };
    if flags < 0 || flags & nix::libc::FD_CLOEXEC == 0 {
        return Err(unknown());
    }

    let mut active = false;
    let mut snapshot = None;
    let mut next = tokio::time::Instant::now();
    loop {
        // Drain queued transitions before committing a snapshot. All inputs
        // close access on loss. Neither Unlock nor resume grants access.
        let read = async {
            tokio::time::sleep_until(next).await;
            timeout(Duration::from_millis(850), async {
                let sleeping: bool = manager.get_property("PreparingForSleep").await?;
                if sleeping {
                    return Err(unknown());
                }
                let locked: bool = session.get_property("LockedHint").await?;
                let current: bool = session.get_property("Active").await?;
                let shield: bool = locker.call("GetActive", &()).await?;
                if find_session(&system, &manager).await? != session_path {
                    return Err(unknown());
                }
                Ok(current && !locked && !shield)
            })
            .await
            .map_err(|_| unknown())?
        };
        tokio::select! {
            biased;
            _=logind_owner.next()=>return Err(unknown()),
            _=locker_owner.next()=>return Err(unknown()),
            _=power.next()=>{
                // Both edges and a broken stream revoke before the delay FD drops.
                // Reconnect and obtain a fresh inhibitor even on cancelled sleep.
                report(None, allowance);
                return Err(unknown())
            }
            signal=locks.next()=>{
                let msg=signal.ok_or_else(unknown)?;
                match msg.header().member().map(|m|m.as_str()){
                    Some("Lock")=>{latch=true;report(None, allowance);}
                    Some("Unlock")=>latch=false,
                    _=>{}
                }
                snapshot=None;
            }
            signal=screen.next()=>{
                active=signal.ok_or_else(unknown)?.body().deserialize::<bool>()?;
                if active {report(None, allowance);}
                snapshot=None;
            }
            signal=changes.next()=>{
                let msg=signal.ok_or_else(unknown)?;
                let (_,mut changed,invalid):(String,std::collections::HashMap<String,zbus::OwnedVariant>,Vec<String>)=msg.body().deserialize()?;
                if invalid.iter().any(|k|k=="LockedHint"||k=="Active")
                    || changed.remove("LockedHint").is_some_and(|v|!matches!(bool::try_from(v),Ok(false)))
                    || changed.remove("Active").is_some_and(|v|!matches!(bool::try_from(v),Ok(true))){
                    report(None, allowance);
                }
                snapshot=None;
            }
            _=std::future::ready(()), if snapshot.is_some()=>{
                report(snapshot.take().flatten(), allowance);

                next=tokio::time::Instant::now()+Duration::from_millis(650);
            }
            clear=read, if snapshot.is_none()=>{
                let clear=clear?;
                snapshot=Some(if clear && !latch && !active {Sample::read()}else{None});
            }
        }
    }
}

use std::sync::atomic::{AtomicBool, Ordering};
static HIDDEN: AtomicBool = AtomicBool::new(false);

// A delayed acknowledgement must never show an older, unlocked document.
pub(super) fn rendered(app: &AppHandle, epoch: u64) {
    if !HIDDEN.load(Ordering::Acquire) {
        return;
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let status = handle.state::<AppLock>().status(Instant::now());
        if status.lock_epoch == epoch && HIDDEN.load(Ordering::Acquire) {
            if let Some(window) = handle.get_webview_window("main") {
                if window.show().is_ok() {
                    HIDDEN.store(false, Ordering::Release);
                }
            }
        }
    });
}

pub(super) fn start(app: AppHandle) {
    let _ = std::thread::Builder::new()
        .name("linux-lock".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(async {
                let report = |sample, budget| {
                    let started = Instant::now();
                    let Some(status) = app.state::<AppLock>().enter_lock(
                        LockSource::Observation(sample),
                        started,
                        || {
                            app.state::<crate::terminal::TerminalState>()
                                .revoke_document(false)
                        },
                    ) else {
                        return;
                    };
                    let app = app.clone();
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    let window_app = app.clone();
                    let epoch = status.lock_epoch;
                    // Hide before accepting a painted lock screen. No GTK work
                    // or process launch synchronization under the state mutex.
                    let _ = app.run_on_main_thread(move || {
                        let state = window_app.state::<AppLock>().status(Instant::now());
                        if state.locked && state.lock_epoch == epoch {
                            if let Some(window) = window_app.get_webview_window("main") {
                                if window.is_visible().unwrap_or(true) && window.hide().is_ok() {
                                    HIDDEN.store(true, Ordering::Release);
                                    // Request another DOM acknowledgement even if
                                    // the first lock event preceded GTK dispatch.
                                    let _ = window_app.emit("applock-locked", state);
                                }
                            }
                        }
                        let _ = tx.send(());
                    });
                    tauri::async_runtime::spawn_blocking(move || {
                        super::notify_revoked(&app, status);
                    });
                    let _ = rx.recv_timeout(Duration::saturating_sub(budget, started.elapsed()));
                };
                loop {
                    let _ = watch(&report).await;
                    report(None, Duration::from_millis(500));
                    sleep(Duration::from_secs(1)).await;
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_linux_bus_events() {
        if std::env::var("FERNRUF_TEST_BUS").as_deref() != Ok("private") {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            for (i, expected) in [3, 1, 1, 1].into_iter().enumerate() {
                let states = std::cell::RefCell::new(Vec::new());
                let report = |sample: Option<Sample>, budget: Duration| {
                    assert!(budget <= Duration::from_secs(2));
                    let mut v = states.borrow_mut();
                    if v.last() != Some(&sample.is_some()) {
                        v.push(sample.is_some())
                    }
                };
                let result = timeout(
                    Duration::from_secs(if expected == 3 { 4 } else { 1 }),
                    watch(&report),
                )
                .await;
                if result.is_ok() {
                    report(None, Duration::ZERO);
                }
                let events = states.into_inner();
                eprintln!("bus events {events:?}, {result:?}");
                assert_eq!(events.iter().filter(|v| **v).count(), expected);
                assert_eq!(result.is_err(), i == 3);
                if i == 3 {
                    assert_eq!(events, vec![true]);
                    break;
                }
                sleep(Duration::from_millis(350)).await;
            }
        });
    }

    #[test]
    fn sleep_or_missing_heartbeat_invalidates_sample() {
        let a = Sample::read().unwrap();
        assert!(a.continuous(a));
        assert!(!a.continuous(Sample {
            slept: a.slept + Duration::from_millis(50),
            ..a
        }));
        assert!(!a.continuous(Sample {
            at: a.at + Duration::from_secs(4),
            ..a
        }));
    }
}
