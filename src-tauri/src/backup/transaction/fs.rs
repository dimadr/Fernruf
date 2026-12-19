use super::super::{FileVersion, MAX_PLAIN, safe_relative};
use nix::libc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::Path,
};
use zeroize::Zeroizing;

pub type Result<T> = io::Result<T>;
pub fn error(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn name(s: &str) -> Result<CString> {
    if s.is_empty() || matches!(s, "." | "..") || s.contains('/') {
        return Err(error("Invalid restore component"));
    }
    Ok(CString::new(s)?)
}
fn status(rc: i32) -> Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
pub fn optional<T>(r: Result<T>) -> Result<Option<T>> {
    match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}
#[cfg(target_os = "linux")]
extern "C" fn lease_sigio_noop(_: libc::c_int) {}

/// Install a single empty SA_RESTART SIGIO handler before the first lease.
/// Never overwrite an existing foreign handler: fail closed instead.
#[cfg(target_os = "linux")]
pub(crate) fn ensure_sigio_handler() -> Result<()> {
    use std::sync::OnceLock;
    static READY: OnceLock<std::result::Result<(), i32>> = OnceLock::new();
    let result = *READY.get_or_init(|| unsafe {
        let mut old: libc::sigaction = std::mem::zeroed();
        if libc::sigaction(libc::SIGIO, std::ptr::null(), &mut old) != 0 {
            return Err(io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO));
        }
        let handler = lease_sigio_noop as *const () as usize;
        if old.sa_sigaction == handler {
            return Ok(());
        }
        if old.sa_sigaction != libc::SIG_DFL && old.sa_sigaction != libc::SIG_IGN {
            return Err(libc::EBUSY);
        }
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handler;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        if libc::sigaction(libc::SIGIO, &action, std::ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO));
        }
        Ok(())
    });
    result.map_err(|code| error(format!("SIGIO handler conflict: {}", io::Error::from_raw_os_error(code))))
}

pub struct Dir(pub(crate) File);
impl Dir {
    pub fn home(path: &Path) -> Result<Self> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(path)
            .map(Self)
    }
    fn open(&self, n: &str, flags: i32) -> Result<File> {
        let n = name(n)?;
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                n.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_fd(fd) })
        }
    }
    pub fn dir(&self, n: &str) -> Result<Self> {
        self.open(n, libc::O_RDONLY | libc::O_DIRECTORY).map(Self)
    }
    pub fn mkdir(&self, n: &str) -> Result<()> {
        status(unsafe { libc::mkdirat(self.0.as_raw_fd(), name(n)?.as_ptr(), 0o700) })?;
        self.sync()
    }
    pub fn ensure(&self, n: &str) -> Result<Self> {
        if let Some(dir) = optional(self.dir(n))? {
            return Ok(dir);
        }
        match self.mkdir(n) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            other => other?,
        }
        let dir = self.dir(n)?;
        self.sync()?;
        Ok(dir)
    }
    pub fn private(&self) -> Result<()> {
        let m = self.0.metadata()?;
        if !m.is_dir() || m.mode() & 0o7777 != 0o700 || m.uid() != unsafe { libc::geteuid() } {
            return Err(error("Unsafe restore directory permissions or owner"));
        }
        #[cfg(target_os = "linux")]
        {
            use std::ffi::CString;
            let fd = self.0.as_raw_fd();
            for attr in ["system.posix_acl_access", "system.posix_acl_default"] {
                let attr = CString::new(attr).unwrap();
                let size = unsafe { libc::fgetxattr(fd, attr.as_ptr(), std::ptr::null_mut(), 0) };
                if size > 0 {
                    return Err(error("Unsafe restore directory ACL"));
                }
                if size < 0 {
                    let cause = io::Error::last_os_error();
                    if cause.raw_os_error() != Some(libc::ENODATA) {
                        return Err(error(format!("Cannot confirm restore directory ACL: {cause}")));
                    }
                }
            }
        }
        Ok(())
    }
    pub fn lock(&self, exclusive: bool) -> Result<()> {
        let op = if exclusive {
            libc::LOCK_EX
        } else {
            libc::LOCK_SH
        };
        status(unsafe { libc::flock(self.0.as_raw_fd(), op | libc::LOCK_NB) })
            .map_err(|e| error(format!("Restore directory lock: {e}")))
    }
    pub fn id(&self) -> Result<(u64, u64)> {
        let m = self.0.metadata()?;
        Ok((m.dev(), m.ino()))
    }
    pub fn sync(&self) -> Result<()> {
        self.0.sync_all()
    }
    pub fn parent(&self, path: &str, create: bool) -> Result<(Self, String)> {
        safe_relative(path).map_err(error)?;
        let mut dir = Self(self.0.try_clone()?);
        let mut parts = path.split('/').peekable();
        while let Some(p) = parts.next() {
            if parts.peek().is_none() {
                return Ok((dir, p.to_string()));
            }
            dir = if create { dir.ensure(p)? } else { dir.dir(p)? };
        }
        Err(error("Empty restore path"))
    }
    pub fn file(&self, n: &str) -> Result<File> {
        let f = self.open(n, libc::O_RDONLY)?;
        if !f.metadata()?.is_file() {
            return Err(error("Restore requires a regular file"));
        }
        Ok(f)
    }
    pub fn write(&self, n: &str, bytes: &[u8], mode: u32) -> Result<()> {
        let mut f = self.open(n, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)?;
        f.write_all(bytes)?;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        f.sync_all()?;
        self.sync()
    }
    // A public writer can keep the displaced inode open across RENAME_SWAP.
    // Probe the kernel's busy-file check using a second private name for that
    // same inode. No bytes are copied. Removing this name never removes the
    // data. Once it succeeds there are no old public descriptors; now hash
    // the private inode, including any last write made just before close.
    #[cfg(target_vendor = "apple")]
    pub fn quiesce(&self, slot: &str, witness: &str) -> Result<()> {
        // Darwin <sys/fcntl.h>. Older kernels/filesystems must fail closed.
        const AT_NODELETEBUSY: i32 = 0x4000;
        let Some(file) = optional(self.file(slot))? else {
            return if optional(self.file(witness))?.is_none() {
                Ok(())
            } else {
                Err(error("Restore cleanup witness has no corresponding file"))
            };
        };
        let fd = self.0.as_raw_fd();
        let a = name(slot)?;
        let b = name(witness)?;
        match status(unsafe { libc::linkat(fd, a.as_ptr(), fd, b.as_ptr(), 0) }) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            r => r?,
        }
        let m = file.metadata()?;
        let witness_meta = self.file(witness)?.metadata()?;
        if (m.dev(), m.ino()) != (witness_meta.dev(), witness_meta.ino()) || m.nlink() != 2 {
            return Err(error("Unexpected links on displaced restore file"));
        }
        let remove_if_idle = || status(unsafe { libc::unlinkat(fd, b.as_ptr(), AT_NODELETEBUSY) });
        match remove_if_idle() {
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => (),
            Err(e) => return Err(e),
            Ok(()) => return Err(error("Filesystem lacks busy-file protection")),
        }
        drop(file);
        remove_if_idle()
            .map_err(|e| error(format!("Restore cleanup deferred; close open files: {e}")))?;
        self.sync()
    }
    #[cfg(target_os = "linux")]
    pub fn quiesce(&self, slot: &str, witness: &str) -> Result<()> {
        // Support probe for a fresh private file: F_WRLCK must be available and
        // immediately releasable. Data is not changed here.
        ensure_sigio_handler()?;
        let Some(file) = optional(self.file(slot))? else {
            return if optional(self.file(witness))?.is_none() {
                Ok(())
            } else {
                Err(error("Restore cleanup witness has no corresponding file"))
            };
        };
        let fd = file.as_raw_fd();
        status(unsafe { libc::fcntl(fd, libc::F_SETLEASE, libc::F_WRLCK) })?;
        let state = unsafe { libc::fcntl(fd, libc::F_GETLEASE) };
        let release = unsafe { libc::fcntl(fd, libc::F_SETLEASE, libc::F_UNLCK) };
        if state != libc::F_WRLCK {
            status(release)?;
            return Err(error("Filesystem lacks busy-file protection"));
        }
        status(release)
    }
    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    pub fn quiesce(&self, _: &str, _: &str) -> Result<()> {
        Err(error("Busy-file protection unavailable"))
    }
    #[cfg(target_vendor = "apple")]
    pub fn restore_cleared_mode(&self, _: &str, _: u32) -> Result<()> {
        Ok(())
    }
    /// Linux: restore mode if a previous attempt crashed after fchmod(0)
    /// but before unlinking the private displaced inode.
    #[cfg(target_os = "linux")]
    pub fn restore_cleared_mode(&self, slot: &str, mode: u32, expected: (u64, u64)) -> Result<()> {
        let Some(file) = optional(self.open(slot, libc::O_PATH))? else { return Ok(()) };
        let m = file.metadata()?;
        if !m.is_file() || m.nlink() != 1 || m.uid() != unsafe { libc::geteuid() }
            || (m.dev(), m.ino()) != expected || mode & !0o777 != 0 {
            return Err(error("Unexpected recovery file identity, owner, links or mode"));
        }
        if m.mode() & 0o7777 == 0 && mode != 0 {
            // O_PATH cannot be passed to fchmod. procfs dereferences only
            // this still-owned descriptor, even if the slot has been renamed.
            let pinned = format!("/proc/self/fd/{}", file.as_raw_fd());
            std::fs::set_permissions(&pinned, std::fs::Permissions::from_mode(mode))?;
            if file.metadata()?.mode() & 0o7777 != mode {return Err(error("Mode recovery failed"));}
            self.sync()?;
        }
        Ok(())
    }
    /// Capture a displaced private inode under a write lease. On macOS this is
    /// the existing busy-file probe plus an open of the retained slot; on Linux
    /// the returned guard keeps the lease until the caller verifies content and
    /// retires the slot. Linux returns an error (preserving the slot) on any
    /// existing opener, mapping, hardlink, foreign owner or lease break.
    pub fn quiesce_lock(&self, slot: &str, witness: &str) -> Result<Option<QuiesceGuard>> {
        #[cfg(target_os = "linux")]
        {
            ensure_sigio_handler()?;
            let Some(file) = optional(self.file(slot))? else {
                return if optional(self.file(witness))?.is_none() {
                    Ok(None)
                } else {
                    Err(error("Restore cleanup witness has no corresponding file"))
                };
            };
            if optional(self.file(witness))?.is_some() {
                return Err(error("Unexpected links on displaced restore file"));
            }
            let meta = file.metadata()?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(error("Unexpected links on displaced restore file"));
            }
            if meta.uid() != unsafe { libc::geteuid() } {
                return Err(error("Unexpected owner on displaced restore file"));
            }
            let fd = file.as_raw_fd();
            if let Err(e) = status(unsafe { libc::fcntl(fd, libc::F_SETLEASE, libc::F_WRLCK) }) {
                let code = e.raw_os_error().unwrap_or(0);
                if matches!(code, libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP) {
                    return Err(error(format!("Filesystem lacks lease support: {e}")));
                }
                return Err(error(format!("Restore cleanup deferred; close open files: {e}")));
            }
            let state = unsafe { libc::fcntl(fd, libc::F_GETLEASE) };
            if state != libc::F_WRLCK {
                let _ = unsafe { libc::fcntl(fd, libc::F_SETLEASE, libc::F_UNLCK) };
                return Err(error("Restore cleanup deferred; close open files: lease broken"));
            }
            Ok(Some(QuiesceGuard {
                dir: Self(self.0.try_clone()?),
                slot: slot.to_string(),
                file,
                mode: meta.mode() & 0o7777,
                lease: true,
                zeroed: false,
            }))
        }
        #[cfg(target_vendor = "apple")]
        {
            self.quiesce(slot, witness)?;
            let Some(file) = optional(self.file(slot))? else {
                return Ok(None);
            };
            Ok(Some(QuiesceGuard {
                dir: Self(self.0.try_clone()?),
                slot: slot.to_string(),
                file,
            }))
        }
        #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
        {
            let _ = (slot, witness);
            Err(error("Busy-file protection unavailable"))
        }
    }
    // Only private transaction names are ever unlinked.
    pub fn discard(&self, n: &str, dir: bool) -> Result<()> {
        #[cfg(test)]
        if dir && n.starts_with(".fernruf-config-recovery-") {
            crate::astra_fault::check("rmdir")?;
        }
        optional(status(unsafe {
            libc::unlinkat(
                self.0.as_raw_fd(),
                name(n)?.as_ptr(),
                if dir { libc::AT_REMOVEDIR } else { 0 },
            )
        }))?;
        #[cfg(test)]
        if n == "config" {
            crate::astra_fault::check("unlink_sync")?;
        }
        self.sync()
    }
    pub fn replace_private(&self, from: &str, to: &str) -> Result<()> {
        status(unsafe {
            libc::renameat(
                self.0.as_raw_fd(),
                name(from)?.as_ptr(),
                self.0.as_raw_fd(),
                name(to)?.as_ptr(),
            )
        })?;
        self.sync()
    }
    // A successful syscall can precede a failed directory sync. Recovery examines both names.
    pub fn publish(&self, from: &str, dest: &Self, to: &str, exchange: bool) -> Result<()> {
        let (a, b) = (name(from)?, name(to)?);
        #[cfg(target_vendor = "apple")]
        let rc = unsafe {
            libc::renameatx_np(
                self.0.as_raw_fd(),
                a.as_ptr(),
                dest.0.as_raw_fd(),
                b.as_ptr(),
                if exchange {
                    libc::RENAME_SWAP
                } else {
                    libc::RENAME_EXCL
                },
            )
        };
        #[cfg(target_os = "linux")]
        let rc = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                self.0.as_raw_fd(),
                a.as_ptr(),
                dest.0.as_raw_fd(),
                b.as_ptr(),
                if exchange {
                    libc::RENAME_EXCHANGE
                } else {
                    libc::RENAME_NOREPLACE
                },
            )
        } as i32;
        #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
        let rc = return Err(error("Atomic restore unsupported on this filesystem"));
        status(rc)?;
        dest.sync()?;
        self.sync()
    }
}

#[cfg(target_os = "linux")]
pub(crate) static RETAINED: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
pub struct Retention {
    pool: Dir,
    slot: Dir,
    id: String,
    moved: bool,
}

#[cfg(target_os = "linux")]
impl Drop for Retention {
    fn drop(&mut self) {
        if !self.moved {
            let _ = self.slot.discard("manifest.json", false)
                .and_then(|_| self.pool.discard(&self.id, true));
        }
    }
}

pub struct QuiesceGuard {
    dir: Dir,
    slot: String,
    file: File,
    #[cfg(target_os = "linux")]
    mode: u32,
    #[cfg(target_os = "linux")]
    lease: bool,
    #[cfg(target_os = "linux")]
    zeroed: bool,
}

#[cfg(test)]
fn test_quiesce_cut(point: &str) {
    if std::env::var("FERNRUF_TEST_QUIESCE_CUT").as_deref() == Ok(point) {
        unsafe {
            libc::raise(libc::SIGKILL);
        }
        panic!("SIGKILL failed");
    }
}

impl QuiesceGuard {
    pub fn file(&self) -> &File {
        &self.file
    }

    #[cfg(target_os = "linux")]
    fn lease_state(&self) -> i32 {
        unsafe { libc::fcntl(self.file.as_raw_fd(), libc::F_GETLEASE) }
    }

    #[cfg(target_os = "linux")]
    fn restore_mode(&mut self) {
        if self.zeroed {
            unsafe {
                libc::fchmod(self.file.as_raw_fd(), self.mode as libc::mode_t);
            }
            self.zeroed = false;
        }
    }

    #[cfg(target_os = "linux")]
    fn release(&mut self) {
        if self.lease {
            unsafe {
                libc::fcntl(self.file.as_raw_fd(), libc::F_SETLEASE, libc::F_UNLCK);
            }
            self.lease = false;
        }
    }

    #[cfg(target_os = "linux")]
    fn same_inode(&self) -> Result<bool> {
        let meta = self.file.metadata()?;
        let name = name(&self.slot)?;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::fstatat(
                self.dir.0.as_raw_fd(),
                name.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Ok(false);
        }
        Ok(st.st_dev as u64 == meta.dev() && st.st_ino as u64 == meta.ino() && st.st_nlink == 1)
    }

    // A pending open can already have passed DAC before reaching break_lease.
    // Never unlink the displaced inode, even after a successful lease check.
    #[cfg(target_os = "linux")]
    pub fn reserve(&self, root: &Dir, target: &str) -> Result<Retention> {
        let pool = root.ensure(".fernruf-retained")?;
        pool.private()?;
        pool.lock(true)?;
        // Bound the number of retained originals per destination directory.
        // Never rotate by age or silently evict an unresolved original.
        let mut count = 0;
        for entry in std::fs::read_dir(format!("/proc/self/fd/{}",pool.0.as_raw_fd()))? {
            entry?;
            count += 1;
            if count >= 256 {
                return Err(error("Review .fernruf-retained before replacing more files"));
            }
        }
        let id = uuid::Uuid::new_v4().to_string();
        pool.mkdir(&id)?;
        let slot = pool.dir(&id)?;
        slot.private()?;
        let meta = self.file.metadata()?;
        let record = serde_json::json!({
            "version":1,"target":target,"device":meta.dev(),"inode":meta.ino(),
            "mode":format!("{:o}", self.mode),"size":meta.len(),
            "mtime":[meta.mtime(),meta.mtime_nsec()]
        });
        slot.write("manifest.json", &serde_json::to_vec(&record)?, 0o600)?;
        Ok(Retention { pool, slot, id, moved:false })
    }

    #[cfg(target_os = "linux")]
    pub fn retire(mut self, mut pending: Retention) -> Result<()> {
        if self.lease_state() != libc::F_WRLCK || !self.same_inode()? {
            return Err(error("Restore cleanup deferred; close open files"));
        }
        #[cfg(test)]
        test_quiesce_cut("before-fchmod");
        status(unsafe { libc::fchmod(self.file.as_raw_fd(), 0) })?;
        self.zeroed = true;
        self.file.sync_all()?;
        #[cfg(test)]
        test_quiesce_cut("after-fchmod");
        if self.lease_state() != libc::F_WRLCK || !self.same_inode()? {
            return Err(error("Restore cleanup deferred; close open files"));
        }
        #[cfg(test)]
        test_quiesce_cut("before-unlink");
        // Mark the move before either fsync. A failed fsync must leave both
        // the manifest and the original available, with permissions closed.
        status(unsafe { libc::syscall(libc::SYS_renameat2,
            self.dir.0.as_raw_fd(),name(&self.slot)?.as_ptr(),
            pending.slot.0.as_raw_fd(),name("original")?.as_ptr(),libc::RENAME_NOREPLACE) as i32 })?;
        pending.moved = true;
        self.zeroed = false;
        #[cfg(test)]
        test_quiesce_cut("after-unlink");
        pending.slot.sync()?;
        self.dir.sync()?;
        #[cfg(test)]
        test_quiesce_cut("after-sync");
        self.release();
        if let Some(notify) = RETAINED.get() { notify(); }
        Ok(())
    }

    #[cfg(target_vendor = "apple")]
    pub fn retire(self) -> Result<()> {
        self.dir.discard(&self.slot, false)
    }

    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    pub fn retire(self) -> Result<()> {
        Err(error("Busy-file protection unavailable"))
    }
}

#[cfg(target_os = "linux")]
impl Drop for QuiesceGuard {
    fn drop(&mut self) {
        self.restore_mode();
        self.release();
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub version: FileVersion,
    pub digest: [u8; 32],
}
impl Stamp {
    // rename changes ctime; inode, mode, size, mtime and content must still match.
    pub fn matches(&self, other: &Self) -> bool {
        let mut version = other.version;
        version.changed = self.version.changed;
        self.version == version && self.digest == other.digest
    }
}
pub fn capture_file(file: &File) -> Result<(Stamp, Zeroizing<Vec<u8>>)> {
    let m = file.metadata()?;
    if m.nlink() != 1 || m.mode() & 0o7000 != 0 || m.len() > MAX_PLAIN as u64 {
        return Err(error("Unsupported restore target size, mode or link count"));
    }
    let version = FileVersion::from(&m);
    let mut data = Zeroizing::new(Vec::new());
    (&*file).take(MAX_PLAIN as u64 + 1).read_to_end(&mut data)?;
    if data.len() as u64 != version.size || version != FileVersion::from(&file.metadata()?) {
        return Err(error("Restore target changed while being read"));
    }
    let digest = Sha256::digest(&*data).into();
    Ok((Stamp { version, digest }, data))
}
pub fn capture(dir: &Dir, n: &str) -> Result<(Stamp, Zeroizing<Vec<u8>>)> {
    let file = dir.file(n)?;
    capture_file(&file)
}
pub fn stamp(dir: &Dir, n: &str) -> Result<Option<Stamp>> {
    optional(capture(dir, n)).map(|r| r.map(|(s, _)| s))
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::mpsc;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> (Self, Dir) {
            let path = std::env::temp_dir().join(format!("fernruf-fs-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            let dir = Dir::home(&path).unwrap();
            (Self(path.clone()), dir)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn retire(guard:QuiesceGuard,dir:&Dir)->Result<()> {
        let pending=guard.reserve(dir,"test")?;
        guard.retire(pending)
    }
    #[test]
    fn guard_retire_blocks_opath_reopen_and_removes_slot() {
        let (tmp, dir) = Tmp::new();
        dir.write("slot", b"old", 0o600).unwrap();
        let name = CString::new("slot").unwrap();
        let op = unsafe {
            libc::openat(
                dir.0.as_raw_fd(),
                name.as_ptr(),
                libc::O_PATH | libc::O_CLOEXEC,
                0,
            )
        };
        assert!(op >= 0);
        assert_eq!(std::fs::read(tmp.0.join("slot")).unwrap(), b"old");
        let guard = dir.quiesce_lock("slot", "witness").unwrap().unwrap();
        retire(guard, &dir).unwrap();
        let proc_path = CString::new(format!("/proc/self/fd/{op}")).unwrap();
        let fd = unsafe {
            libc::open(
                proc_path.as_ptr(),
                libc::O_WRONLY | libc::O_TRUNC | libc::O_CLOEXEC,
            )
        };
        let err = if fd >= 0 {
            unsafe { libc::close(fd) };
            0
        } else {
            std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
        };
        let held = std::fs::metadata(format!("/proc/self/fd/{op}")).unwrap();
        let retained=std::fs::read_dir(tmp.0.join(".fernruf-retained")).unwrap()
            .next().unwrap().unwrap().path();
        let saved=std::fs::metadata(retained.join("original")).unwrap();
        assert_eq!((saved.dev(),saved.ino(),saved.nlink()),(held.dev(),held.ino(),1));
        assert_eq!(saved.mode() & 0o7777,0);
        assert!(retained.join("manifest.json").is_file());
        unsafe { libc::close(op) };
        assert_eq!(err, libc::EACCES, "O_PATH reopen after fchmod(0) must be denied");
        assert!(!tmp.0.join("slot").exists());
        assert!(!tmp.0.join("witness").exists());
    }

    fn blocked_writer(path: PathBuf, start: mpsc::Receiver<()>, done: mpsc::Sender<std::result::Result<(), std::io::Error>>) {
        let _ = start.recv();
        let result = (|| -> std::io::Result<()> {
            let mut f = std::fs::OpenOptions::new().write(true).truncate(true).open(path)?;
            f.write_all(b"LATE")?;
            f.sync_all()
        })();
        let _ = done.send(result);
    }

    #[test]
    fn guard_retire_detects_pending_open_preserves_slot_and_mode() {
        let (tmp, dir) = Tmp::new();
        dir.write("slot", b"old", 0o640).unwrap();
        let path = tmp.0.join("slot");
        let guard = dir.quiesce_lock("slot", "witness").unwrap().unwrap();
        let (start_tx, start_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || blocked_writer(path, start_rx, done_tx));
        start_tx.send(()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(retire(guard, &dir).is_err(), "a blocked/pending opener must abort cleanup");
        done_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap().unwrap();
        worker.join().unwrap();
        let meta = std::fs::metadata(tmp.0.join("slot")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o7777, 0o640);
        assert_eq!(std::fs::read(tmp.0.join("slot")).unwrap(), b"LATE");
    }

    #[test]
    fn restore_cleared_mode_recovers_after_crash_and_rejects_links() {
        let (tmp, dir) = Tmp::new();
        dir.write("slot", b"old", 0o640).unwrap();
        let file = dir.file("slot").unwrap();
        assert_eq!(unsafe { libc::fchmod(file.as_raw_fd(), 0) }, 0);
        drop(file);
        let m=std::fs::metadata(tmp.0.join("slot")).unwrap();
        let id=(m.dev(),m.ino());
        assert!(dir.restore_cleared_mode("slot",0o640,(id.0,id.1+1)).is_err());
        assert!(dir.restore_cleared_mode("slot",0o4640,id).is_err());
        assert_eq!(m.permissions().mode() & 0o7777,0);
        dir.restore_cleared_mode("slot", 0o640,id).unwrap();
        assert_eq!(std::fs::metadata(tmp.0.join("slot")).unwrap().permissions().mode() & 0o7777, 0o640);
        let guard = dir.quiesce_lock("slot", "witness").unwrap().unwrap();
        retire(guard, &dir).unwrap();
        dir.write("linked", b"x", 0o600).unwrap();
        let linked = tmp.0.join("linked");
        std::fs::hard_link(&linked, tmp.0.join("link2")).unwrap();
        let m=std::fs::metadata(&linked).unwrap();
        assert!(dir.restore_cleared_mode("linked",0o640,(m.dev(),m.ino())).is_err());
        assert!(dir.quiesce_lock("linked", "witness").is_err());
        assert!(linked.exists());
    }

    #[test]
    fn twenty_retirements_leave_only_private_originals() {
        let (tmp, dir) = Tmp::new();
        for i in 0..20 {
            let name = format!("slot-{i}");
            dir.write(&name, format!("v{i}").as_bytes(), 0o600).unwrap();
            let guard = dir.quiesce_lock(&name, "witness").unwrap().unwrap();
            let (_, data) = capture_file(guard.file()).unwrap();
            assert_eq!(&*data, format!("v{i}").as_bytes());
            retire(guard, &dir).unwrap();
            assert!(!tmp.0.join(&name).exists());
        }
        assert_eq!(std::fs::read_dir(&tmp.0).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(tmp.0.join(".fernruf-retained")).unwrap().count(),20);
    }

    #[test]
    #[ignore = "waits kernel lease-break-time (~45s)"]
    fn guard_detects_forced_break_preserves_slot_and_mode() {
        let (tmp, dir) = Tmp::new();
        dir.write("slot", b"old", 0o640).unwrap();
        let path = tmp.0.join("slot");
        let guard = dir.quiesce_lock("slot", "witness").unwrap().unwrap();
        let (start_tx, start_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || blocked_writer(path, start_rx, done_tx));
        start_tx.send(()).unwrap();
        done_rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap().unwrap();
        worker.join().unwrap();
        assert!(retire(guard, &dir).is_err());
        let meta = std::fs::metadata(tmp.0.join("slot")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o7777, 0o640);
        assert_eq!(std::fs::read(tmp.0.join("slot")).unwrap(), b"LATE");
    }
}
