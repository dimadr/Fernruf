use super::{
    Failure, asks_password, connection_failure, first_message, interactive_only, ssh_dir,
    ssh_failure, valid_hostname,
};
use crate::{platform::openssh::program, ssh_runner};
#[cfg(unix)]
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[cfg(unix)]
use std::fs::{DirBuilder, OpenOptions};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::process::Command;
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(120);
const MAX_CONFIRMATIONS: usize = 32;
const MAX_KNOWN_HOSTS: u64 = 4 * 1024 * 1024;
const SSH_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostKey {
    kind: String,
    fingerprint: String,
}

#[derive(Debug, Serialize)]
pub struct TestReport {
    pub(super) status: &'static str,
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    confirmation: Option<Prompt>,
}

impl TestReport {
    fn status(status: &'static str, detail: Option<String>) -> Self {
        Self {
            status,
            detail,
            confirmation: None,
        }
    }
}

#[derive(Debug, Serialize)]
struct Prompt {
    token: Uuid,
    hostname: String,
    port: u16,
    host_key_alias: Option<String>,
    key: HostKey,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmationInput {
    token: Uuid,
}

fn unverified(detail: impl Into<String>) -> Failure {
    Failure::new("tofu_unverified", detail)
}

pub(super) fn stale() -> Failure {
    Failure::new("tofu_stale", "")
}

#[derive(Debug, PartialEq, Eq)]
struct Route {
    alias: String,
    hostname: String,
    port: u16,
    host_key_alias: Option<String>,
    effective: String,
    hops: Vec<String>,
}

impl Route {
    fn field<'a>(config: &'a str, name: &str) -> Option<&'a str> {
        config.lines().find_map(|line| {
            let (key, value) = line.split_once(' ')?;
            (key == name).then_some(value.trim())
        })
    }

    fn lookup(&self) -> String {
        if let Some(alias) = &self.host_key_alias {
            alias.clone()
        } else if self.port == 22 {
            self.hostname.to_ascii_lowercase()
        } else {
            format!("[{}]:{}", self.hostname.to_ascii_lowercase(), self.port)
        }
    }

    fn check_probe_route(&self, probe: &str) -> Result<(), Failure> {
        // Match sessiontype and Match command can select different routes
        // for an interactive tab, an unauthenticated probe, and a login test.
        let fields = [
            "hostname",
            "port",
            "user",
            "hostkeyalias",
            "proxyjump",
            "proxycommand",
            "proxyusefdpass",
            "addressfamily",
            "bindaddress",
            "bindinterface",
            "hostkeyalgorithms",
            "canonicalizehostname",
            "canonicaldomains",
            "canonicalizefallbacklocal",
            "canonicalizemaxdots",
            "canonicalizepermittedcnames",
        ];
        for field in fields {
            if Self::field(&self.effective, field) != Self::field(probe, field) {
                return Err(Failure::new("tofu_route", field));
            }
        }
        Ok(())
    }

    fn accepts_destination(&self, path: &Path) -> bool {
        Self::field(&self.effective, "userknownhostsfile")
            .is_some_and(|files| files.split_whitespace().any(|file| Path::new(file) == path))
    }
}

#[derive(Debug)]
struct ObservedKey {
    public: HostKey,
    blob: String,
    line: String,
}

impl ObservedKey {
    fn matches(&self, other: &Self) -> bool {
        self.public == other.public && self.blob == other.blob
    }
}

#[derive(Debug)]
pub(super) struct Candidate {
    route: Route,
    key: ObservedKey,
    destination: PathBuf,
}

#[derive(Debug)]
pub(super) enum Verified {
    Report(TestReport),
    Unknown(Candidate),
}

pub(super) struct Pending {
    document: ssh_runner::Document,
    candidate: Candidate,
    issued: Instant,
    epoch: u64,
}

pub(super) struct Checked {
    candidate: Candidate,
    original: Option<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct Confirmations(Mutex<BTreeMap<Uuid, Pending>>);

impl Confirmations {
    pub(super) fn report(
        &self,
        checked: Verified,
        document: &ssh_runner::Document,
        epoch: u64,
        now: Instant,
    ) -> Result<TestReport, Failure> {
        let candidate = match checked {
            Verified::Report(report) => return Ok(report),
            Verified::Unknown(candidate) => candidate,
        };
        let mut pending = self.0.lock().map_err(|_| stale())?;
        document.check().map_err(|_| stale())?;
        pending.retain(|_, entry| {
            entry.document.check().is_ok()
                && entry.epoch == epoch
                && now.saturating_duration_since(entry.issued) < TTL
                && entry.candidate.route.alias != candidate.route.alias
        });
        if pending.len() >= MAX_CONFIRMATIONS {
            return Err(stale());
        }
        let token = Uuid::new_v4();
        let prompt = Prompt {
            token,
            hostname: candidate.route.hostname.clone(),
            port: candidate.route.port,
            host_key_alias: candidate.route.host_key_alias.clone(),
            key: candidate.key.public.clone(),
        };
        pending.insert(
            token,
            Pending {
                document: document.clone(),
                candidate,
                issued: now,
                epoch,
            },
        );
        Ok(TestReport {
            status: "hostkey",
            detail: None,
            confirmation: Some(prompt),
        })
    }

    pub(super) fn take(
        &self,
        input: ConfirmationInput,
        epoch: u64,
        now: Instant,
    ) -> Result<Pending, Failure> {
        let entry = self
            .0
            .lock()
            .map_err(|_| stale())?
            .remove(&input.token)
            .ok_or_else(stale)?;
        entry.check(epoch, now)?;
        Ok(entry)
    }

    pub(super) fn commit(
        &self,
        home: &Path,
        pending: Pending,
        checked: Checked,
        epoch: u64,
        now: Instant,
    ) -> Result<PathBuf, Failure> {
        // Keep a newly issued confirmation from racing the write, and check
        // time and lock generation again after the network round trip.
        let entries = self.0.lock().map_err(|_| stale())?;
        pending.check(epoch, now)?;
        if entries.values().any(|entry| {
            entry.epoch == epoch
                && now.saturating_duration_since(entry.issued) < TTL
                && entry.candidate.route.alias == pending.candidate.route.alias
        }) {
            return Err(stale());
        }
        append(home, &checked)
    }
}

impl Pending {
    fn check(&self, epoch: u64, now: Instant) -> Result<(), Failure> {
        self.document.check().map_err(|_| stale())?;
        if self.epoch != epoch || now.saturating_duration_since(self.issued) >= TTL {
            return Err(stale());
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct OpenSsh {
    // The test fixture supplies its own OpenSSH config. The app uses system defaults.
    config: Option<PathBuf>,
}

/// The OpenSSH spelling of the null device on this platform.
fn null_device() -> &'static str {
    #[cfg(windows)]
    {
        "NUL"
    }
    #[cfg(not(windows))]
    {
        "/dev/null"
    }
}

fn run(command: Command) -> Result<Output, String> {
    tauri::async_runtime::block_on(ssh_runner::bounded(command, SSH_TIMEOUT))
}

impl OpenSsh {
    fn command(&self) -> Result<Command, Failure> {
        let program = program("ssh").map_err(|detail| Failure::new("tofu_tool", detail))?;
        let mut command = Command::new(program);
        command.env("LC_ALL", "C");
        if let Some(config) = &self.config {
            command.arg("-F").arg(config);
        }
        Ok(command)
    }

    fn effective(
        &self,
        alias: &str,
        options: &[impl AsRef<std::ffi::OsStr>],
    ) -> Result<String, Failure> {
        let mut command = self.command()?;
        command.args(["-G"]).args(options).arg("--").arg(alias);
        Self::read_effective(command)
    }

    fn read_effective(command: Command) -> Result<String, Failure> {
        let output = run(command).map_err(|detail| ssh_failure(detail.clone(), &detail))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(ssh_failure(first_message(&stderr).unwrap_or_default(), &stderr));
        }
        String::from_utf8(output.stdout).map_err(|e| unverified(e.to_string()))
    }

    fn route(&self, alias: &str) -> Result<Route, Failure> {
        if !ssh_runner::valid_alias(alias) {
            return Err(Failure::new("alias", alias));
        }
        match &self.config {
            Some(path) => crate::ssh_config::require_configured_in(path.parent().unwrap_or(Path::new(".")), path, alias),
            None => crate::ssh_config::require_configured(alias),
        }.map_err(|detail| Failure::new("config_read", detail))?;
        let effective = self.effective(alias, crate::terminal::interactive_args())?;
        let hostname = Route::field(&effective, "hostname")
            .filter(|name| valid_hostname(name))
            .ok_or_else(|| unverified("HostName"))?
            .to_owned();
        let port = Route::field(&effective, "port")
            .and_then(|port| port.parse::<u16>().ok())
            .filter(|&port| port != 0)
            .ok_or_else(|| unverified("Port"))?;
        let host_key_alias = Route::field(&effective, "hostkeyalias").map(str::to_owned);
        if host_key_alias
            .as_deref()
            .is_some_and(|name| !valid_hostname(name))
        {
            return Err(unverified("HostKeyAlias"));
        }
        let mut hops = Vec::new();
        let mut remaining = Vec::new();
        add_jumps(&effective, &mut remaining);
        let mut resolved = std::collections::BTreeSet::new();
        while let Some(hop) = remaining.pop() {
            if !resolved.insert(hop.clone()) {
                continue;
            }
            if resolved.len() > 8 {
                return Err(unverified("ProxyJump"));
            }
            let (name, args) = jump_target(&hop)?;
            let config = self.effective(name, &args)?;
            add_jumps(&config, &mut remaining);
            hops.push(config);
        }
        Ok(Route {
            alias: alias.into(),
            hostname,
            port,
            host_key_alias,
            effective,
            hops,
        })
    }

    fn probe(
        &self,
        alias: &str,
        capture: Option<&Path>,
        trust_files: Option<&str>,
        authenticate: bool,
        evaluate: bool,
        trace: Option<&Path>,
    ) -> Result<Command, Failure> {
        let mut command = self.command()?;
        if let Some(trace) = trace {
            command.arg("-E").arg(trace);
        }
        if evaluate {
            command.arg("-G");
        }
        // Keep OpenSSH in charge of HostName, canonicalization, and both proxy options.
        command.args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ForwardX11=no",
            "-o",
            "PermitLocalCommand=no",
            "-o",
            "ControlPath=none",
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "ControlMaster=no",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            "ForkAfterAuthentication=no",
        ]);
        if let Some(path) = capture {
            command
                .args([
                    "-o",
                    "StrictHostKeyChecking=accept-new",
                    "-o",
                    &format!("GlobalKnownHostsFile={}", null_device()),
                    "-o",
                    "KnownHostsCommand=none",
                    "-o",
                    "CheckHostIP=no",
                    "-o",
                    "VerifyHostKeyDNS=no",
                    "-o",
                ])
                .arg(format!("UserKnownHostsFile={}", path.display()));
        } else {
            command.args(["-o", "StrictHostKeyChecking=yes"]);
            if let Some(paths) = trust_files {
                command.arg("-o").arg(format!("UserKnownHostsFile={paths}"));
            }
        }
        if authenticate {
            command.args([
                "-o",
                "LogLevel=ERROR",
                "-o",
                "RemoteCommand=none",
                "--",
                alias,
                "true",
            ]);
        } else {
            command.args([
                "-N",
                "-o",
                "LogLevel=DEBUG1",
                "-o",
                "PreferredAuthentications=none",
                "-o",
                "IdentityAgent=none",
                "-o",
                "PubkeyAuthentication=no",
                "-o",
                "PasswordAuthentication=no",
                "-o",
                "KbdInteractiveAuthentication=no",
                "-o",
                "HostbasedAuthentication=no",
                "-o",
                "GSSAPIAuthentication=no",
                "--",
                alias,
            ]);
        }
        Ok(command)
    }

    fn strict_probe(&self, route: &Route, authenticate: bool, trace: Option<&Path>) -> Result<Output, Failure> {
        let mut trust = None;
        if Route::field(&route.effective, "checkhostip") == Some("yes") {
            let temporary = Capture::new()?;
            let configured = Route::field(&route.effective, "userknownhostsfile")
                .ok_or_else(|| unverified("UserKnownHostsFile"))?;
            let mut paths = Vec::new();
            for (index, original) in configured.split_whitespace().enumerate() {
                if original == "none" || original == null_device() {
                    paths.push(original.to_owned());
                    continue;
                }
                let original = Path::new(original);
                if !original.is_absolute()
                    || original.as_os_str().as_encoded_bytes().contains(&b'%')
                {
                    return Err(unverified("UserKnownHostsFile"));
                }
                let copy = temporary.0.join(format!("trust-{index}"));
                if let Some(bytes) = read_destination(original)? {
                    fs::write(&copy, bytes).map_err(known_hosts_error)?;
                }
                paths.push(copy.display().to_string());
            }
            if paths.is_empty() {
                return Err(unverified("UserKnownHostsFile"));
            }
            trust = Some((temporary, paths.join(" ")));
        }
        let paths = trust.as_ref().map(|(_, paths)| paths.as_str());
        let probe = Self::read_effective(
            self.probe(&route.alias, None, paths, authenticate, true, None)?,
        )?;
        route.check_probe_route(&probe)?;
        run(self.probe(&route.alias, None, paths, authenticate, false, trace)?)
            .map_err(|detail| ssh_failure(detail.clone(), &detail))
    }

    pub(super) fn test_connection(&self, alias: &str) -> Result<TestReport, Failure> {
        let route = self.route(alias)?;
        let report = match self.strict_probe(&route, true, None) {
            Ok(output) if output.status.success() => TestReport::status("ok", None),
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                TestReport::status(
                    connection_status(&route.effective, &stderr),
                    first_message(&stderr),
                )
            }
            Err(error) => return Err(error),
        };
        Ok(report)
    }

    pub(super) fn verify(&self, home: &Path, alias: &str) -> Result<Verified, Failure> {
        let route = self.route(alias)?;
        self.verify_route(home, route)
    }

    fn verify_route(&self, home: &Path, route: Route) -> Result<Verified, Failure> {
        // A private trace belongs to the final client. ProxyJump and ProxyCommand
        // stderr may describe a different connection and cannot prove trust here.
        let temporary = Capture::new()?;
        let path = temporary.0.join("target.log");
        let strict = self.strict_probe(&route, false, Some(&path))?;
        let mut trace = Vec::new();
        File::open(&path).map_err(|error| unverified(error.to_string()))?
            .take(64 * 1024 + 1).read_to_end(&mut trace)
            .map_err(|error| unverified(error.to_string()))?;
        if trace.len() > 64 * 1024 {
            return Err(unverified("OpenSSH trace exceeds 64 KiB"));
        }
        let trace = String::from_utf8_lossy(&trace);
        let proxy = String::from_utf8_lossy(&strict.stderr);
        let reported = trace.lines().chain(proxy.lines())
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with("debug"))
            .collect::<Vec<_>>().join("\n");
        if connection_failure(&reported) == Some("changed") {
            return Ok(Verified::Report(TestReport::status("changed", diagnostic(&reported))));
        }
        let name = route.lookup();
        let mut exchange = None;
        let mut unknown = None;
        for line in trace.lines() {
            if let Some(key) = line.strip_prefix("debug1: Server host key: ") {
                exchange = Some(key);
            }
            // OpenSSH only starts user authentication after it has accepted
            // the host key and verified the exchange, including the fallback
            // to a portless known_hosts entry (FR-013).
            if line == "debug1: SSH2_MSG_SERVICE_ACCEPT received" {
                return Ok(Verified::Report(TestReport::status("ok", None)));
            }
            if line.starts_with("No ")
                && line.split_once(" host key is known for ").is_some_and(|(_, rest)| {
                    rest.strip_suffix(" and you have requested strict checking.")
                        == name.get(..name.len().min(200))
                })
            {
                unknown = exchange;
                break;
            }
        }
        let Some(exchange) = unknown else {
            let detail = diagnostic(&reported).unwrap_or_default();
            if connection_failure(&reported) == Some("auth") {
                return Err(unverified(detail));
            }
            return Err(ssh_failure(detail, &reported));
        };
        let destination = home.join(".ssh/known_hosts");
        if !route.accepts_destination(&destination) {
            return Err(unverified("UserKnownHostsFile"));
        }
        if existing_host(&destination, &name)? {
            return Ok(Verified::Report(TestReport::status("changed", None)));
        }
        let key = self.observe(&route)?;
        if exchange != format!("{} {}", key.public.kind, key.public.fingerprint)
            || self.route(&route.alias)? != route
        {
            return Err(stale());
        }
        Ok(Verified::Unknown(Candidate {
            route,
            key,
            destination,
        }))
    }

    fn observe(&self, route: &Route) -> Result<ObservedKey, Failure> {
        let temporary = Capture::new()?;
        let path = temporary.0.join("known_hosts");
        // OpenSSH can record the negotiated final key here. This is a private,
        // disposable trust store, with authentication and forwarding disabled.
        let probe = Self::read_effective(
            self.probe(&route.alias, Some(&path), None, false, true, None)?,
        )?;
        route.check_probe_route(&probe)?;
        run(self.probe(&route.alias, Some(&path), None, false, false, None)?)
            .map_err(|detail| ssh_failure(detail.clone(), &detail))?;
        let recorded = super::read_small(&path).map_err(|_| unverified(route.lookup()))?;
        let line = recorded.trim();
        let mut fields = line.split_ascii_whitespace();
        let Some((host, kind, blob)) = fields
            .next()
            .zip(fields.next())
            .zip(fields.next())
            .map(|((host, kind), blob)| (host, kind, blob))
        else {
            return Err(unverified(route.lookup()));
        };
        if fields.next().is_some()
            || line.contains(['\n', '\r'])
            || (host != route.lookup() && !host.starts_with("|1|"))
        {
            return Err(unverified(route.lookup()));
        }
        let keygen = program("ssh-keygen").map_err(|detail| unverified(detail))?;
        let mut lookup = Command::new(&keygen);
        lookup.args(["-F", &route.lookup(), "-f"]).arg(&path);
        if !run(lookup).map_err(unverified)?.status.success() {
            return Err(unverified(route.lookup()));
        }
        let mut print = Command::new(&keygen);
        print.args(["-E", "sha256", "-l", "-f"]).arg(&path);
        let output = run(print).map_err(unverified)?;
        let text = String::from_utf8_lossy(&output.stdout);
        let fingerprint = text
            .split_whitespace()
            .nth(1)
            .filter(|value| output.status.success() && value.starts_with("SHA256:"))
            .ok_or_else(|| unverified(route.lookup()))?;
        Ok(ObservedKey {
            public: HostKey {
                kind: kind.into(),
                fingerprint: fingerprint.into(),
            },
            blob: blob.into(),
            line: line.into(),
        })
    }

    pub(super) fn recheck(&self, home: &Path, pending: &Pending) -> Result<Checked, Failure> {
        let original = read_destination(&pending.candidate.destination)?;
        let route = self.route(&pending.candidate.route.alias)?;
        if route != pending.candidate.route {
            return Err(stale());
        }
        let Verified::Unknown(candidate) = self.verify_route(home, route)? else {
            return Err(stale());
        };
        if candidate.destination != pending.candidate.destination
            || !candidate.key.matches(&pending.candidate.key)
        {
            return Err(stale());
        }
        Ok(Checked {
            candidate,
            original,
        })
    }
}

fn add_jumps(config: &str, remaining: &mut Vec<String>) {
    if let Some(jumps) = Route::field(config, "proxyjump").filter(|&value| value != "none") {
        remaining.extend(jumps.split(',').rev().map(str::to_owned));
    }
}

fn jump_target(hop: &str) -> Result<(&str, Vec<String>), Failure> {
    let hop = hop.strip_prefix("ssh://").unwrap_or(hop);
    let (user, address) = hop
        .rsplit_once('@')
        .map_or((None, hop), |(user, host)| (Some(user), host));
    let (host, port) = if let Some(rest) = address.strip_prefix('[') {
        let (host, rest) = rest
            .split_once(']')
            .ok_or_else(|| unverified("ProxyJump"))?;
        (
            host,
            if rest.is_empty() {
                None
            } else {
                Some(
                    rest.strip_prefix(':')
                        .ok_or_else(|| unverified("ProxyJump"))?,
                )
            },
        )
    } else {
        address
            .rsplit_once(':')
            .map_or((address, None), |(host, port)| (host, Some(port)))
    };
    if !valid_hostname(host) {
        return Err(unverified("ProxyJump"));
    }
    let mut args = Vec::new();
    if let Some(user) = user {
        if user.is_empty()
            || user
                .bytes()
                .any(|byte| !byte.is_ascii_alphanumeric() && !b"._-".contains(&byte))
        {
            return Err(unverified("ProxyJump"));
        }
        args.extend(["-l".into(), user.into()]);
    }
    if let Some(port) = port {
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|&value| value != 0)
            .ok_or_else(|| unverified("ProxyJump"))?;
        args.extend(["-p".into(), port.to_string()]);
    }
    Ok((host, args))
}

/// Status of a connection test that did not succeed, by what OpenSSH reported.
fn connection_status(effective: &str, stderr: &str) -> &'static str {
    match connection_failure(stderr) {
        Some("hostkey") => "error",
        // This entry allows only a password, which the check cannot enter: the terminal
        // asks for it. The server's own list says whether it accepts one.
        Some("auth")
            if Route::field(effective, "preferredauthentications").is_some_and(interactive_only) =>
        {
            if asks_password(stderr) {
                "password"
            } else {
                "no_password"
            }
        }
        Some(status) => status,
        None => "error",
    }
}

fn diagnostic(stderr: &str) -> Option<String> {
    stderr
        .lines()
        .map(str::trim)
        .find(|line| line.contains("has changed"))
        .or_else(|| {
            stderr
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty() && !line.starts_with("debug"))
        })
        .map(|line| line.chars().take(240).collect())
}

struct Capture(PathBuf);

impl Capture {
    fn new() -> Result<Self, Failure> {
        let directory = std::env::temp_dir().join(format!("fernruf-tofu-{}", Uuid::new_v4()));
        #[cfg(unix)]
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"/._-".contains(&byte);
        #[cfg(windows)]
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b":\\/._-".contains(&byte);
        if !directory
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .copied()
            .all(allowed)
        {
            return Err(unverified("OpenSSH temporary path"));
        }
        #[cfg(unix)]
        DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .map_err(|e| unverified(e.to_string()))?;
        #[cfg(windows)]
        crate::platform::windows::file::create_private_dir(&directory)
            .map_err(|e| unverified(e.to_string()))?;
        Ok(Self(directory))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn open_destination(path: &Path, write: bool, create: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(write)
        .create_new(create)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    // SAFETY: geteuid has no input and simply reports the process credential.
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != unsafe { nix::libc::geteuid() } {
        return Err(io::Error::other("Unsafe known_hosts file"));
    }
    Ok(file)
}

#[cfg(windows)]
fn open_destination(path: &Path, write: bool, create: bool) -> io::Result<File> {
    use crate::platform::windows::file::{private_file, private_file_new, private_file_rw};
    if create {
        private_file_new(path)
    } else if write {
        private_file_rw(path)
    } else {
        // SecureFs enforces reparse/hard-link rejection, current-user ownership
        // and the private DACL that stands in for `0600`.
        private_file(path, false)
    }
}

fn read_contents(file: &mut File) -> io::Result<Vec<u8>> {
    let mut contents = Vec::new();
    file.take(MAX_KNOWN_HOSTS + 1).read_to_end(&mut contents)?;
    if contents.len() as u64 > MAX_KNOWN_HOSTS {
        return Err(io::Error::other("known_hosts exceeds the size limit"));
    }
    Ok(contents)
}

fn read_destination(path: &Path) -> Result<Option<Vec<u8>>, Failure> {
    match open_destination(path, false, false) {
        Ok(mut file) => read_contents(&mut file)
            .map(Some)
            .map_err(known_hosts_error),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(known_hosts_error(error)),
    }
}

fn existing_host(path: &Path, lookup: &str) -> Result<bool, Failure> {
    if read_destination(path)?.is_none() {
        return Ok(false);
    }
    let keygen = program("ssh-keygen").map_err(|detail| Failure::new("known_hosts", detail))?;
    let mut command = Command::new(keygen);
    command
        .args(["-F", lookup, "-f"])
        .arg(path)
        .env("LC_ALL", "C");
    let output = run(command).map_err(known_hosts_error)?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) if output.stderr.is_empty() => Ok(false),
        _ => Err(known_hosts_error(String::from_utf8_lossy(&output.stderr))),
    }
}

fn known_hosts_error(error: impl std::fmt::Display) -> Failure {
    Failure::new("known_hosts", error.to_string())
}

fn append(home: &Path, checked: &Checked) -> Result<PathBuf, Failure> {
    let path = ssh_dir(home, true)?.join("known_hosts");
    if path != checked.candidate.destination {
        return Err(stale());
    }
    let file =
        open_destination(&path, true, checked.original.is_none()).map_err(known_hosts_error)?;
    #[cfg(unix)]
    let mut file = Flock::lock(file, FlockArg::LockExclusiveNonblock)
        .map_err(|(_, error)| known_hosts_error(error))?;
    #[cfg(windows)]
    let mut file = crate::platform::windows::file::lock_exclusive_nonblock(file)
        .map_err(known_hosts_error)?;
    let actual = read_contents(&mut file).map_err(known_hosts_error)?;
    if actual != checked.original.as_deref().unwrap_or_default() {
        return Err(stale());
    }
    let separator = if actual.is_empty() || actual.ends_with(b"\n") {
        ""
    } else {
        "\n"
    };
    let addition = format!("{separator}{}\n", checked.candidate.key.line);
    file.seek(SeekFrom::End(0)).map_err(known_hosts_error)?;
    if let Err(error) = file
        .write_all(addition.as_bytes())
        .and_then(|_| file.sync_all())
    {
        let _ = file.set_len(actual.len() as u64);
        return Err(known_hosts_error(error));
    }
    Ok(path)
}

#[cfg(all(test, unix))]
pub(crate) mod tests;

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    fn checked(home: &Path, host: &str) -> Checked {
        Checked {
            candidate: Candidate {
                route: Route {
                    alias: host.into(),
                    hostname: host.into(),
                    port: 22,
                    host_key_alias: None,
                    effective: String::new(),
                    hops: Vec::new(),
                },
                key: ObservedKey {
                    public: HostKey {
                        kind: "ssh-ed25519".into(),
                        fingerprint: "SHA256:test".into(),
                    },
                    blob: "AAAATEST".into(),
                    line: format!("{host} ssh-ed25519 AAAATEST"),
                },
                destination: home.join(".ssh/known_hosts"),
            },
            original: None,
        }
    }

    #[test]
    fn appends_second_host_preserving_first_record() {
        let home = std::env::temp_dir().join(format!("fernruf-tofu-{}", Uuid::new_v4()));
        fs::create_dir_all(home.join(".ssh")).unwrap();
        let path = append(&home, &checked(&home, "first.example")).unwrap();
        let first = fs::read(&path).unwrap();
        assert_eq!(
            String::from_utf8(first.clone()).unwrap(),
            "first.example ssh-ed25519 AAAATEST\n"
        );
        let mut second = checked(&home, "second.example");
        second.original = Some(first);
        append(&home, &second).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "first.example ssh-ed25519 AAAATEST\nsecond.example ssh-ed25519 AAAATEST\n"
        );
        let _ = fs::remove_dir_all(&home);
    }
}
