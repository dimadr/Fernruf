//! Creating an SSH host: a new Ed25519 key, an entry in the user's SSH config and a
//! connection test. Nothing here replaces existing files: keys are only created under
//! fresh names, the config is appended to after a backup, and a server key is written to
//! `known_hosts` only after the user has seen and confirmed its fingerprint.
use crate::{applock::AppLock, local, process_group::kill_owned, ssh_runner};
use nix::fcntl::{Flock, FlockArg};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use tauri::State;

const PROMPT_LIMIT: Duration = Duration::from_secs(30);
const KEY_LIMIT: u64 = 16 * 1024;
mod tofu;
pub(crate) use tofu::Confirmations;
#[cfg(test)]
pub(crate) use tofu::tests::assert_lock_revocation;
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use tofu::tests::{webview_generator, webview_tofu};

/// A refusal the interface can translate. `detail` names the file or carries the OpenSSH message.
#[derive(Debug, Serialize)]
pub struct Failure {
    pub code: String,
    pub detail: String,
}

impl Failure {
    fn new(code: &str, detail: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            detail: detail.into(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct KeyChoice {
    pub path: String,
    pub has_public: bool,
}

#[derive(Debug, Serialize)]
pub struct Keys {
    pub keys: Vec<KeyChoice>,
    pub agent: bool,
    pub user: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct NewKey {
    pub name: String,
    pub comment: String,
    /// Only ever sent to `ssh-keygen` through its PTY.
    pub passphrase: String,
    #[serde(default)]
    pub add_to_agent: bool,
}

#[derive(Debug, Serialize)]
pub struct GeneratedKey {
    pub path: String,
    pub public_key: String,
    pub agent: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    /// Keys and the agent, as OpenSSH decides them.
    #[default]
    Keys,
    /// A password the user types into the terminal. Nothing of it is stored, sent or read here.
    Password,
}

#[derive(Clone, Debug, Deserialize)]
pub struct HostEntry {
    pub alias: String,
    pub hostname: String,
    pub user: Option<String>,
    pub port: u16,
    /// One of the listed keys, in the `.ssh/name` form. `None` leaves the choice to SSH and the agent.
    pub identity: Option<String>,
    #[serde(default)]
    pub auth: Auth,
}

#[derive(Debug, Serialize)]
pub struct SavedHost {
    pub path: String,
    pub backup: Option<String>,
    pub block: String,
}

fn home() -> Result<PathBuf, Failure> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| Failure::new("home", "HOME"))
}

fn ssh_dir(home: &Path, create: bool) -> Result<PathBuf, Failure> {
    let dir = home.join(".ssh");
    match fs::symlink_metadata(&dir) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(dir),
        Ok(_) => Err(Failure::new("ssh_dir", dir.display().to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700).recursive(true);
            builder
                .create(&dir)
                .map_err(|error| Failure::new("ssh_dir", error.to_string()))?;
            Ok(dir)
        }
        Err(_) => Err(Failure::new("ssh_dir_missing", dir.display().to_string())),
    }
}

fn valid_key_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with(['.', '-'])
        && !name.ends_with(".pub")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn valid_hostname(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".:%_-".contains(&b))
}

fn valid_user(user: &str) -> bool {
    // A POSIX user name: no options and nothing OpenSSH would parse differently.
    user.as_bytes().first().is_some_and(|first| first.is_ascii_lowercase() || *first == b'_')
        && user.len() <= 32
        && user
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
}

fn valid_comment(comment: &str) -> bool {
    comment.len() <= 128 && !comment.chars().any(char::is_control)
}

fn read_small(path: &Path) -> Result<String, Failure> {
    let file = fs::File::open(path).map_err(|error| Failure::new("read", error.to_string()))?;
    if file
        .metadata()
        .map_err(|error| Failure::new("read", error.to_string()))?
        .len()
        > KEY_LIMIT
    {
        return Err(Failure::new("read", path.display().to_string()));
    }
    let mut text = String::new();
    file.take(KEY_LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|error| Failure::new("read", error.to_string()))?;
    Ok(text)
}

fn listed_keys(home: &Path) -> Result<Vec<crate::backup::KeyCandidate>, Failure> {
    let mut keys = crate::backup::candidates(home).map_err(|detail| Failure::new("keys", detail))?;
    keys.retain(|key| key.path.strip_prefix(".ssh/").is_some_and(valid_existing_key));
    Ok(keys)
}

fn keys(home: &Path) -> Result<Keys, Failure> {
    let keys = listed_keys(home)?
        .into_iter()
        .map(|key| KeyChoice {
            path: key.path,
            has_public: key.has_public,
        })
        .collect();
    Ok(Keys {
        keys,
        agent: agent_available(),
        user: std::env::var("USER").unwrap_or_default(),
    })
}

/// `ssh-add -l` answers 0 (keys loaded) or 1 (no keys) when an agent is reachable.
fn agent_available() -> bool {
    let Some(socket) = std::env::var_os("SSH_AUTH_SOCK") else {
        return false;
    };
    let mut command = tokio::process::Command::new("/usr/bin/ssh-add");
    command.arg("-l").env("SSH_AUTH_SOCK", socket);
    tauri::async_runtime::block_on(ssh_runner::bounded(command, Duration::from_secs(5)))
        .is_ok_and(|output| output.status.code().is_some_and(|code| code <= 1))
}

/// Runs a program on a PTY and answers its passphrase prompts. The secret only ever
/// travels through the PTY: not through arguments, environment, files or logs.
fn answer_prompts(
    doc: &ssh_runner::Document,
    program: &str,
    args: &[&str],
    secret: &str,
    prompts: usize,
) -> Result<bool, Failure> {
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| Failure::new("pty", error.to_string()))?;
    let mut command = CommandBuilder::new(program);
    for arg in args {
        command.arg(arg);
    }
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|error| Failure::new("pty", error.to_string()))?;
    let mut writer = pair
        .master
        .take_writer()
        .map_err(|error| Failure::new("pty", error.to_string()))?;

    doc.check().map_err(|e| Failure::new("closed", e))?;
    let mut child = pair
        .slave
        .spawn_command(command)
        .map_err(|error| Failure::new("start", error.to_string()))?;
    drop(pair.slave);
    // The supervisor owns an unreaped child. No delayed kill can race PID reuse.
    let deadline = Instant::now() + PROMPT_LIMIT;
    thread::scope(|scope| {
        let io = scope.spawn(move || -> io::Result<()> {
            let mut last = None;
            let mut buffer = [0u8; 512];
            let mut answered = 0;
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.raw_os_error() == Some(nix::libc::EIO) => break,
                    Err(e) => return Err(e),
                    Ok(n) => {
                        let prompt = buffer[..n].ends_with(b": ")
                            || (last == Some(b':') && &buffer[..n] == b" ");
                        last = Some(buffer[n - 1]);
                        if answered < prompts && prompt {
                            writer.write_all(secret.as_bytes())?;
                            writer.write_all(b"\n")?;
                            writer.flush()?;
                            answered += 1;
                        }
                    }
                }
            }
            Ok(())
        });
        loop {
            let status = child.try_wait();
            if let Ok(Some(status)) = status {
                io.join()
                    .map_err(|_| Failure::new("pty", "reader stopped"))?
                    .map_err(|e| Failure::new("pty", e.to_string()))?;
                doc.check().map_err(|e| Failure::new("closed", e))?;
                return Ok(status.exit_code() == 0);
            }
            if status.is_err() || doc.check().is_err() || Instant::now() >= deadline {
                kill_owned(child.process_id());
                child
                    .wait()
                    .map_err(|e| Failure::new("wait", e.to_string()))?;
                return Err(Failure::new(
                    "closed",
                    "SSH operation cancelled or timed out",
                ));
            }
            thread::sleep(Duration::from_millis(20));
        }
    })
}

#[cfg(test)]
fn generate(home: &Path, request: &NewKey) -> Result<GeneratedKey, Failure> {
    generate_in(&ssh_runner::document().unwrap(), home, request)
}

fn generate_in(
    doc: &ssh_runner::Document,
    home: &Path,
    request: &NewKey,
) -> Result<GeneratedKey, Failure> {
    let _owner = ssh_runner::claim(doc).map_err(|e| Failure::new("closed", e))?;
    let dir = ssh_dir(home, false)?;
    if !valid_key_name(&request.name) {
        return Err(Failure::new("key_name", request.name.clone()));
    }
    if !valid_comment(&request.comment) {
        return Err(Failure::new("comment", String::new()));
    }
    if request.passphrase.len() > 1024 || request.passphrase.contains(['\n', '\r']) {
        return Err(Failure::new("passphrase", String::new()));
    }
    let path = dir.join(&request.name);
    let public = PathBuf::from(format!("{}.pub", path.display()));
    let occupied = |path| !fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
    if occupied(&path) || occupied(&public) {
        return Err(Failure::new("key_exists", request.name.clone()));
    }
    let comment = if request.comment.trim().is_empty() {
        format!("{}@fernruf", request.name)
    } else {
        request.comment.trim().to_string()
    };
    let staging = dir.join(format!(".fernruf-key-{}", uuid::Uuid::new_v4()));
    fs::DirBuilder::new().mode(0o700).create(&staging)
        .map_err(|error| Failure::new("keygen", error.to_string()))?;
    let result = (|| {
        let private = staging.join("key");
        let staged_public = staging.join("key.pub");
        let created = answer_prompts(
            doc,
            "/usr/bin/ssh-keygen",
            &["-q", "-t", "ed25519", "-f", &private.to_string_lossy(), "-C", &comment],
            &request.passphrase,
            2,
        )?;
        if !created {
            return Err(Failure::new("keygen", String::new()));
        }
        let public_key = read_public_key(&staged_public)?;
        let publish_error = |error: io::Error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                Failure::new("key_exists", request.name.clone())
            } else {
                Failure::new("keygen", error.to_string())
            }
        };
        doc.check().map_err(|e| Failure::new("closed", e))?;
        fs::hard_link(&private, &path).map_err(publish_error)?;
        // A conflicting public file belongs to its creator. Keep the newly
        // generated private key, even if publishing the public counterpart fails.
        fs::hard_link(&staged_public, &public).map_err(publish_error)?;
        Ok(public_key)
    })();
    let _ = fs::remove_dir_all(&staging);
    let public_key = result?;
    let path_text = path.display().to_string();

    // Adding to the agent is a convenience: a refusal must not undo the generated key.
    let agent = request.add_to_agent
        && std::env::var_os("SSH_AUTH_SOCK").is_some()
        && answer_prompts(
            doc,
            "/usr/bin/ssh-add",
            &[&path_text],
            &request.passphrase,
            1,
        )
        .unwrap_or(false);
    doc.check().map_err(|e| Failure::new("closed", e))?;
    Ok(GeneratedKey {
        path: format!(".ssh/{}", request.name),
        public_key,
        agent,
    })
}

fn valid_existing_key(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && !matches!(name, "." | "..")
        && !name.ends_with(".pub")
        && !name.chars().any(|c| c.is_control() || matches!(c, '/' | '%' | '$' | '`'))
}

fn read_public_key(path: &Path) -> Result<String, Failure> {
    use nix::fcntl::{openat, OFlag};
    use std::{os::fd::{AsRawFd, FromRawFd}, process::{Command, Stdio}};
    let failure = || Failure::new("read", path.display().to_string());
    let parent = fs::OpenOptions::new().read(true)
        .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
        .open(path.parent().ok_or_else(failure)?).map_err(|_| failure())?;
    let fd = openat(Some(parent.as_raw_fd()), Path::new(path.file_name().ok_or_else(failure)?),
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
        nix::sys::stat::Mode::empty()).map_err(|_| failure())?;
    let mut file = unsafe { fs::File::from_raw_fd(fd) };
    let meta = file.metadata().map_err(|_| failure())?;
    if !meta.is_file() || meta.len() > KEY_LIMIT { return Err(failure()); }
    // Reject a private-key header before reading the rest of the file.
    let mut kind = Vec::new();
    loop {
        let mut b = [0];
        file.read_exact(&mut b).map_err(|_| failure())?;
        if matches!(b[0], b' ' | b'\t') {break;}
        if kind.len() >= 128 || !b[0].is_ascii_graphic() {return Err(failure());}
        kind.push(b[0]);
    }
    let kind = std::str::from_utf8(&kind).map_err(|_| failure())?;
    if !["ssh-", "ecdsa-sha2-", "sk-"].iter().any(|p| kind.starts_with(p)) {return Err(failure());}
    let mut rest = String::new();
    let remaining = KEY_LIMIT - kind.len() as u64 - 1;
    file.take(remaining + 1).read_to_string(&mut rest).map_err(|_| failure())?;
    let line = rest.trim_end_matches(['\r','\n']);
    if rest.len() as u64 > remaining || line.chars().any(|c| c.is_control() && c != '\t') {
        return Err(failure());
    }
    let blob = line.split_ascii_whitespace().next().ok_or_else(failure)?;
    if !blob.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)) {return Err(failure());}
    let public = format!("{kind} {blob}");
    // Parse exactly one public record through OpenSSH. Never pass a filename or
    // an untrusted comment to ssh-keygen, which also understands private files.
    let mut child = Command::new("/usr/bin/ssh-keygen").args(["-l", "-f", "-"])
        .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().map_err(|_| failure())?;
    let written = writeln!(child.stdin.take().ok_or_else(failure)?, "{public}");
    let status = child.wait().map_err(|_| failure())?;
    if written.is_err() || !status.success() {return Err(failure());}
    Ok(public)
}

fn public_key(home: &Path, path: &str) -> Result<String, Failure> {
    let name = path.strip_prefix(".ssh/").unwrap_or_default();
    if !valid_existing_key(name) {
        return Err(Failure::new("key_name", path.to_string()));
    }
    read_public_key(&ssh_dir(home, false)?.join(format!("{name}.pub")))
}

fn block(entry: &HostEntry, home: &Path) -> Result<String, Failure> {
    if !ssh_runner::valid_alias(&entry.alias) {
        return Err(Failure::new("alias", entry.alias.clone()));
    }
    if !valid_hostname(&entry.hostname) {
        return Err(Failure::new("hostname", entry.hostname.clone()));
    }
    if entry.user.as_deref().is_some_and(|user| !valid_user(user)) {
        return Err(Failure::new("user", String::new()));
    }
    if entry.port == 0 {
        return Err(Failure::new("port", String::new()));
    }
    // A password entry names no key: the password itself is never part of the config.
    if entry.auth == Auth::Password && entry.identity.is_some() {
        return Err(Failure::new("auth", String::new()));
    }
    let mut lines = vec![format!("# Fernruf\nHost {}", entry.alias)];
    lines.push(format!("    HostName {}", entry.hostname));
    if let Some(user) = &entry.user {
        lines.push(format!("    User {user}"));
    }
    lines.push(format!("    Port {}", entry.port));
    if let Some(identity) = &entry.identity {
        if !listed_keys(home)?
            .iter()
            .any(|key| &key.path == identity)
        {
            return Err(Failure::new("identity", identity.clone()));
        }
        let name = identity.strip_prefix(".ssh/").unwrap_or_default();
        if !valid_existing_key(name) {
            return Err(Failure::new("identity", identity));
        }
        let value = format!("~/{identity}");
        let value = if value.chars().any(|c| c.is_whitespace() || matches!(c, '"' | '\\' | '\'' | '#')) {
            format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
        } else { value };
        lines.push(format!("    IdentityFile {value}"));
        lines.push("    IdentitiesOnly yes".to_string());
    }
    if entry.auth == Auth::Password {
        // OpenSSH asks for the password in the terminal. `keyboard-interactive` is
        // included because servers with PAM, also with one-time codes, offer it instead.
        lines.push("    PreferredAuthentications password,keyboard-interactive".to_string());
        lines.push("    PubkeyAuthentication no".to_string());
    }
    Ok(lines.join("\n"))
}

/// `PreferredAuthentications` allows only a typed password. Such an entry cannot be
/// authenticated by a background command: OpenSSH would have to ask for the password.
pub(crate) fn interactive_only(preferred: &str) -> bool {
    let methods: Vec<&str> = preferred
        .trim()
        .split(',')
        .filter(|method| !method.is_empty())
        .collect();
    !methods.is_empty()
        && methods
            .iter()
            .all(|method| matches!(*method, "password" | "keyboard-interactive"))
}

/// The reason of a failed connection, by the words OpenSSH uses for it. The first
/// match wins, so a changed or unknown key is never reported as a network failure.
/// `None` leaves the text unclassified: the cause is then not guessed.
pub(crate) fn connection_failure(stderr: &str) -> Option<&'static str> {
    let lower = stderr.to_ascii_lowercase();
    let any = |reasons: &[&str]| reasons.iter().any(|reason| lower.contains(reason));
    [
        (
            "changed",
            lower.contains("remote host identification has changed")
                || (lower.contains("offending") && lower.contains("key in"))
                || (lower.contains("host key for") && lower.contains("has changed")),
        ),
        ("hostkey", lower.contains("host key is known")),
        (
            "dns",
            any(&[
                "could not resolve hostname",
                "name or service not known",
                "nodename nor servname",
                "no address associated with hostname",
                "temporary failure in name resolution",
            ]),
        ),
        (
            "auth",
            any(&[
                "permission denied",
                "authentication failed",
                "too many authentication failures",
            ]),
        ),
        ("refused", lower.contains("connection refused")),
        (
            "unreachable",
            any(&[
                "no route to host",
                "network is unreachable",
                "network is down",
                "host is down",
                "host unreachable",
            ]),
        ),
        ("timeout", lower.contains("timed out")),
    ]
    .into_iter()
    .find_map(|(code, hit)| hit.then_some(code))
}

/// `Failure` of a connection OpenSSH reported as failed. The cause is named only when
/// its words are recognised. A host key that failed verification for another reason
/// keeps saying so, and so does a report with no text at all.
pub(crate) fn ssh_failure(detail: impl Into<String>, stderr: &str) -> Failure {
    let detail = detail.into();
    match connection_failure(stderr) {
        Some(kind) => Failure::new(&format!("ssh.{kind}"), detail),
        None if stderr.trim().is_empty() || stderr.to_ascii_lowercase().contains("host key verification failed") => {
            Failure::new("tofu_unverified", detail)
        }
        None => Failure::new("ssh.other", detail),
    }
}

/// The methods OpenSSH lists after `Permission denied` include one that asks for a password.
pub(crate) fn asks_password(stderr: &str) -> bool {
    stderr
        .rsplit_once("Permission denied (")
        .is_some_and(|(_, methods)| {
            let methods = methods.trim_end_matches([')', '.', ' ', '\r', '\n']);
            methods
                .split(',')
                .any(|method| matches!(method.trim(), "password" | "keyboard-interactive"))
        })
}

fn check_saved_entry(staging: &Path, entry: &HostEntry) -> Result<(), Failure> {
    let mut command = tokio::process::Command::new("/usr/bin/ssh");
    command.args(["-G", "-F"]).arg(staging)
        .args(crate::terminal::interactive_args()).args(["--", &entry.alias]);
    let failure = |detail: String| Failure::new("config_write", detail);
    let output = tauri::async_runtime::block_on(ssh_runner::bounded(command, Duration::from_secs(15)))
        .map_err(&failure)?;
    if !output.status.success() {
        return Err(failure(String::from_utf8_lossy(&output.stderr).trim().to_owned()));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let field = |key| text.lines().filter_map(|line| line.split_once(' '))
        .find_map(|(name, value)| (name == key).then_some(value));
    let expected_port = entry.port.to_string();
    let route_matches = field("hostname").is_some_and(|host| host.eq_ignore_ascii_case(&entry.hostname))
        && field("port") == Some(expected_port.as_str())
        && entry.user.as_deref().is_none_or(|user| field("user") == Some(user));
    let key_auth = matches!(field("pubkeyauthentication"), Some("yes" | "true" | "unbound" | "host-bound"))
        && field("preferredauthentications").is_none_or(|methods| methods.split(',').any(|m| m.trim() == "publickey"));
    let auth_matches = match (entry.auth, &entry.identity) {
        (Auth::Password, _) => field("preferredauthentications") == Some("password,keyboard-interactive")
            && matches!(field("pubkeyauthentication"), Some("no" | "false"))
            && [field("passwordauthentication"), field("kbdinteractiveauthentication")]
                .iter().any(|option| matches!(option, Some("yes" | "true"))),
        (Auth::Keys, Some(identity)) => matches!(field("identitiesonly"), Some("yes" | "true"))
            && key_auth
            && field("identityfile") == Some(format!("~/{identity}").as_str()),
        (Auth::Keys, None) => key_auth && field("identityagent") != Some("none")
            && text.lines().any(|line| line.strip_prefix("identityfile ").is_some_and(|path| !path.is_empty() && path != "none")),
    };
    if !auth_matches && entry.auth == Auth::Keys {
        return Err(failure(format!("OpenSSH: выбранный режим ключей недоступен (PubkeyAuthentication={}, PreferredAuthentications={}, IdentityAgent={}, IdentityFile={})",
            field("pubkeyauthentication").unwrap_or("—"), field("preferredauthentications").unwrap_or("default"),
            field("identityagent").unwrap_or("default"), field("identityfile").unwrap_or("—"))));
    }
    if !route_matches || !auth_matches {
        return Err(failure(format!("OpenSSH: {}:{} ({}), {}:{}",
            field("hostname").unwrap_or_default(), field("port").unwrap_or_default(),
            field("preferredauthentications").unwrap_or_default(), entry.hostname, entry.port)));
    }
    Ok(())
}

fn host_line(line: &str) -> Result<Vec<String>, Failure> {
    let Some((key, value)) = crate::ssh_config::directive(line) else {
        return Ok(Vec::new());
    };
    if !key.eq_ignore_ascii_case("host") {
        return Ok(Vec::new());
    }
    shell_words::split(value).map_err(|e| Failure::new("config_read", e.to_string()))
}

fn save(home: &Path, entry: &HostEntry) -> Result<SavedHost, Failure> {
    let block = block(entry, home)?;
    let dir = ssh_dir(home, false)?;
    let config = dir.join("config");
    let original = read_config(&config)?;
    let mut defined = crate::ssh_config::defined_aliases(home)
        .map_err(|detail| Failure::new("config_read", detail))?;
    for line in String::from_utf8_lossy(&original.bytes).lines() {
        defined.extend(host_line(line)?);
    }
    if defined.iter().any(|word| word.eq_ignore_ascii_case(&entry.alias)) {
        return Err(Failure::new("alias_exists", entry.alias.clone()));
    }

    let mut text = original.bytes.clone();
    if !text.is_empty() && !text.ends_with(b"\n") {
        text.push(b'\n');
    }
    if !text.is_empty() {
        text.push(b'\n');
    }
    text.extend_from_slice(block.as_bytes());
    text.push(b'\n');

    let backup = replace_config_checked(&dir, &config, &original, &text, |staging| {
        check_saved_entry(staging, entry)
    })?;

    Ok(SavedHost {
        path: config.display().to_string(),
        backup: backup.map(|path| path.display().to_string()),
        block,
    })
}

#[derive(Default, PartialEq, Eq)]
struct ConfigSnapshot {
    bytes: Vec<u8>,
    identity: Option<(u64, u64)>,
    mode: u32,
}

fn read_config(path: &Path) -> Result<ConfigSnapshot, Failure> {
    let read_error = |error: io::Error| Failure::new("config_read", error.to_string());
    let mut file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(ConfigSnapshot::default());
        }
        Err(error) if error.raw_os_error() == Some(nix::libc::ELOOP) => {
            return Err(Failure::new("config_symlink", path.display().to_string()));
        }
        Err(error) => return Err(read_error(error)),
    };
    let metadata = file.metadata().map_err(read_error)?;
    if !metadata.is_file() {
        return Err(Failure::new("config_symlink", path.display().to_string()));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(read_error)?;
    Ok(ConfigSnapshot {
        bytes,
        identity: Some((metadata.dev(), metadata.ino())),
        mode: metadata.permissions().mode() & 0o777,
    })
}

fn write_config_file(
    dir: &Path,
    prefix: &str,
    bytes: &[u8],
    mode: u32,
    code: &str,
) -> Result<PathBuf, Failure> {
    let path = dir.join(format!("{prefix}{}", uuid::Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .map_err(|error| Failure::new(code, error.to_string()))?;
    let result = file
        .write_all(bytes)
        .and_then(|_| file.set_permissions(fs::Permissions::from_mode(mode)))
        .and_then(|_| file.sync_all());
    if let Err(error) = result {
        let _ = fs::remove_file(&path);
        return Err(Failure::new(code, error.to_string()));
    }
    Ok(path)
}

fn publish_config(config: &Path, staging: &Path, original: &ConfigSnapshot) -> Result<(), Failure> {
    if original.identity.is_none() {
        // Exclusive publication of a new file, even if an editor creates it at this instant.
        return fs::hard_link(staging, config).map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                Failure::new("config_changed", config.display().to_string())
            } else {
                Failure::new("config_write", error.to_string())
            }
        });
    }
    if read_config(config)? != *original {
        return Err(Failure::new("config_changed", config.display().to_string()));
    }
    exchange_config(config, staging, original)
}

// Once exchanged, the staging name may own an external editor's inode.
// Keep it under an independent private name until its identity and final
// contents are verified, including writes through a pre-existing descriptor.
fn exchange_config(config: &Path, staging: &Path, original: &ConfigSnapshot) -> Result<(), Failure> {
    use crate::backup::transaction::Dir;
    let parent = config.parent().ok_or_else(|| Failure::new("config_write", "Missing parent"))?;
    let slot = format!(".fernruf-config-recovery-{}", uuid::Uuid::new_v4());
    let retained = parent.join(&slot).join("config");
    let io_error = |err: io::Error| Failure::new("config_write", format!("{}: {err}", retained.display()));
    let root = Dir::home(parent).map_err(io_error)?;
    let incoming = read_config(staging)?;
    root.mkdir(&slot).map_err(io_error)?;
    let private = root.dir(&slot).map_err(io_error)?;
    private.private().map_err(io_error)?;
    #[cfg(target_os = "linux")]
    {
        let (dev,ino)=original.identity.ok_or_else(|| Failure::new("config_changed",config.display().to_string()))?;
        private.write("mode", format!("{:o} {dev} {ino}\n", original.mode).as_bytes(), 0o600).map_err(io_error)?;
    }
    let name = staging.file_name().and_then(|n| n.to_str()).ok_or_else(|| Failure::new("config_write", "Invalid staging name"))?;
    root.publish(name, &private, "config", false).map_err(io_error)?;
    private.publish("config", &root, "config", true).map_err(io_error)?;
    let mut verified = false;
    match private.quiesce_lock("config", "writer") {
        Ok(Some(guard)) => {
            let meta = guard.file().metadata().map_err(io_error)?;

            let matches = original.identity == Some((meta.dev(), meta.ino()))
                && meta.mode() & 0o777 == original.mode
                && config_matches(guard.file(), &original.bytes).map_err(io_error)?;
            if matches {
                #[cfg(target_os = "linux")]
                let retired = guard.reserve(&root, "config").and_then(|pending| guard.retire(pending));
                #[cfg(not(target_os = "linux"))]
                let retired = guard.retire();
                match retired {
                    Ok(()) => verified = true,
                    Err(e) => {
                        if matches!(private.file("config"), Err(ref err) if err.kind()==io::ErrorKind::NotFound) {
                            eprintln!("Fernruf config committed, deferred cleanup of {slot}: {e}");
                            let _ = private.discard("mode", false).and_then(|_| root.discard(&slot, true));
                            return Ok(());
                        }
                    }
                }
            }
        }
        Ok(None) => {}
        Err(_) => {}
    }
    if verified {
        // The exchanged inode is verified. From here on only housekeeping can fail.
        if let Err(e) = private.discard("mode", false)
            .and_then(|_| root.discard(&slot, true))
        {
            eprintln!("Fernruf config committed, deferred cleanup of {slot}: {e}");
        }
        return Ok(());
    }
    // A second race can exchange yet another editor's inode into the slot.
    // Always retain it. Never unlink either side on the error path.
    if read_config(config)? == incoming {
        private.publish("config", &root, "config", true).map_err(io_error)?;
    }
    Err(Failure::new("config_changed", format!("{} ({})", config.display(), retained.display())))

}

fn config_matches(file: &std::fs::File, expected: &[u8]) -> io::Result<bool> {
    if file.metadata()?.len() != expected.len() as u64 { return Ok(false); }
    let mut actual = Vec::new();
    file.take(expected.len() as u64 + 1).read_to_end(&mut actual)?;
    Ok(actual == expected && file.metadata()?.len() == expected.len() as u64)
}

#[cfg(target_os = "linux")]
fn read_mode_sidecar(slot: &crate::backup::transaction::Dir) -> io::Result<(u32,(u64,u64))> {
    let file = slot.file("mode")?;
    let meta = file.metadata()?;
    let bad = || io::Error::other("Missing or invalid recovery identity. Preserve the private file.");
    if meta.uid() != unsafe { nix::libc::geteuid() } || meta.nlink()!=1
        || meta.mode() & 0o7777 != 0o600 || meta.len()>64 {return Err(bad());}
    let mut text=String::new();
    file.take(65).read_to_string(&mut text)?;
    let mut fields=text.split_whitespace();
    let mode=u32::from_str_radix(fields.next().ok_or_else(bad)?,8).map_err(|_|bad())?;
    let dev=fields.next().ok_or_else(bad)?.parse().map_err(|_|bad())?;
    let ino=fields.next().ok_or_else(bad)?.parse().map_err(|_|bad())?;
    if fields.next().is_some(){return Err(bad());}
    Ok((mode,(dev,ino)))
}

/// Automatic Linux recovery for a crash between fchmod(0) and unlink in
/// exchange_config: restore the saved config mode from the private `mode`
/// sidecar. Orphan private slot dirs with only `mode` left after a crash
/// following unlink are removed. Never deletes displaced config data.
#[cfg(target_os = "linux")]
pub(crate) fn recover_config_modes_in(dir: &Path) -> Result<usize, Failure> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(Failure::new("config_read", e.to_string())),
    };
    let owner = unsafe { nix::libc::geteuid() };
    let mut recovered = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(id) = name.strip_prefix(".fernruf-config-recovery-") else { continue };
        let Ok(uuid) = uuid::Uuid::parse_str(id) else { continue };
        if uuid.get_version() != Some(uuid::Version::Random) || uuid.to_string() != id {
            continue;
        }
        let slot = dir.join(name);
        let Ok(meta) = fs::symlink_metadata(&slot) else { continue };
        if !meta.is_dir() || meta.uid() != owner {
            continue;
        }
        let config = slot.join("config");
        let mode_file = slot.join("mode");
        let config_meta = fs::symlink_metadata(&config).ok();
        let mode_meta = fs::symlink_metadata(&mode_file).ok();
        if config_meta.is_none() {
            // After a successful unlink, only the private mode sidecar remains.
            if let Some(mm) = &mode_meta {
                if mm.is_file() && mm.uid() == owner && mm.nlink() == 1 && mm.len() <= 64 {
                    let names: Vec<_> = match fs::read_dir(&slot) {
                        Ok(entries) => entries.flatten().map(|e| e.file_name()).collect(),
                        Err(_) => continue,
                    };
                    if names.len() == 1 && names[0] == "mode" {
                        if fs::remove_file(&mode_file).is_ok() && fs::remove_dir(&slot).is_ok() {
                            recovered += 1;
                        }
                    }
                }
            }
            continue;
        }
        let cm = config_meta.unwrap();
        if !cm.is_file() || cm.uid() != owner || cm.nlink() != 1 {
            continue;
        }
        if cm.permissions().mode() & 0o7777 != 0 {
            continue;
        }
        let restore = || -> io::Result<()> {
            let private=crate::backup::transaction::Dir::home(&slot)?;
            private.private()?;
            let (mode,id)=read_mode_sidecar(&private)?;
            private.restore_cleared_mode("config",mode,id)
        };
        restore().map_err(|e|Failure::new("config_write",format!("{}: {e}",slot.display())))?;
        recovered += 1;
    }
    Ok(recovered)
}

#[cfg(target_os = "linux")]
pub(crate) fn recover_config_modes() {
    let Ok(home) = home() else { return };
    let dir = home.join(".ssh");
    match recover_config_modes_in(&dir) {
        Ok(0) => {}
        Ok(count) => eprintln!("Fernruf: recovered {count} SSH config recovery record(s)"),
        Err(e) => eprintln!("Fernruf SSH config recovery: {}", e.detail),
    }
}

const CONFIG_BACKUP_PREFIX: &str = "config.fernruf-backup-";
const CONFIG_BACKUP_LIMIT: usize = 10;

fn rotate_config_backups(dir: &Path, newest: &Path) -> io::Result<()> {
    let owner = unsafe { nix::libc::geteuid() };
    let mut backups = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(suffix) = name.to_str().and_then(|name| name.strip_prefix(CONFIG_BACKUP_PREFIX)) else {
            continue;
        };
        let Ok(id) = uuid::Uuid::parse_str(suffix) else { continue };
        if id.get_version() != Some(uuid::Version::Random) || id.to_string() != suffix {
            continue;
        }
        let metadata = entry.metadata()?;
        if metadata.is_file() && metadata.uid() == owner && metadata.nlink() == 1
            && metadata.permissions().mode() & 0o7777 == 0o600
        {
            let path = entry.path();
            let created = metadata.created().or_else(|_| metadata.modified())?;
            backups.push((path == newest, created, path));
        }
    }
    backups.sort_unstable_by(|a, b| b.cmp(a));
    for (_, _, path) in backups.into_iter().skip(CONFIG_BACKUP_LIMIT) {
        fs::remove_file(path)?;
    }
    Ok(())
}

// Returns an independent copy of the previous config. The stable guard
// serializes Fernruf writers across renames and across application instances.
fn replace_config(
    dir: &Path,
    config: &Path,
    original: &ConfigSnapshot,
    text: &[u8],
) -> Result<Option<PathBuf>, Failure> {
    replace_config_checked(dir, config, original, text, |_| Ok(()))
}

fn replace_config_checked(
    dir: &Path,
    config: &Path,
    original: &ConfigSnapshot,
    text: &[u8],
    check: impl FnOnce(&Path) -> Result<(), Failure>,
) -> Result<Option<PathBuf>, Failure> {
    let guard = local::private_file(&dir.join(".fernruf-config.guard"), true)
        .map_err(|error| Failure::new("config_write", error.to_string()))?;
    let _guard = Flock::lock(guard, FlockArg::LockExclusiveNonblock)
        .map_err(|(_, error)| Failure::new("config_write", error.to_string()))?;
    #[cfg(target_os = "linux")]
    recover_config_modes_in(dir)?;
    let staging = write_config_file(
        dir,
        ".fernruf-config-",
        text,
        original.mode | 0o600,
        "config_write",
    )?;
    let mut backup = None;
    let result = (|| {
        check(&staging)?;
        if !original.bytes.is_empty() {
            backup = Some(write_config_file(
                dir,
                CONFIG_BACKUP_PREFIX,
                &original.bytes,
                0o600,
                "backup",
            )?);
        }
        publish_config(config, &staging, original)
    })();
    let _ = fs::remove_file(staging);
    // A rename can succeed even when a following directory sync fails.
    // Keep the snapshot on any ambiguous publication outcome.
    result?;
    // The configuration is already committed. A pruning failure must never
    // be reported as a failed write or remove the just-created recovery copy.
    if let Some(copy) = &backup {
        if let Err(error) = rotate_config_backups(dir, copy) {
            eprintln!("Fernruf config backup rotation: {error}");
        }
    }
    Ok(backup)
}

/// Takes the `Host` block of one alias out of the user's configuration. A block that names
/// more than that alias is shared with other servers and is left alone.
fn remove(home: &Path, alias: &str) -> Result<SavedHost, Failure> {
    if !crate::ssh_runner::valid_alias(alias) {
        return Err(Failure::new("alias_invalid", alias.to_string()));
    }
    let dir = ssh_dir(home, false)?;
    let config = dir.join("config");
    let original = read_config(&config)?;
    let text = std::str::from_utf8(&original.bytes)
        .map_err(|e| Failure::new("config_read", e.to_string()))?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut current: Option<(usize, bool)> = None;
    for (index, line) in lines.iter().enumerate() {
        if !crate::ssh_config::directive(line)
            .is_some_and(|(key, _)| key.eq_ignore_ascii_case("host") || key.eq_ignore_ascii_case("match"))
        {
            continue;
        }
        if let Some((start, mine)) = current.take() {
            if mine {
                ranges.push((start, index));
            }
        }
        let words = host_line(line.trim_end())?;
        let mine = words.iter().any(|word| word.eq_ignore_ascii_case(alias));
        if mine && words.len() != 1 {
            return Err(Failure::new("alias_shared", alias.to_string()));
        }
        current = Some((index, mine));
    }
    if let Some((start, mine)) = current.take() {
        if mine {
            ranges.push((start, lines.len()));
        }
    }
    let Some(&(start, end)) = ranges.first() else {
        return Err(Failure::new("alias_missing", alias.to_string()));
    };
    if ranges.len() > 1 {
        return Err(Failure::new("alias_shared", alias.to_string()));
    }
    // The block ends before the blank line that separates it from the next one.
    let mut block_end = end;
    while block_end > start && lines[block_end - 1].trim().is_empty() {
        block_end -= 1;
    }
    let block = lines[start..block_end].concat().trim_end_matches(['\r', '\n']).to_owned();
    let kept = [lines[..start].concat(), lines[end..].concat()].concat();
    let backup = replace_config(&dir, &config, &original, kept.as_bytes())?;

    Ok(SavedHost {
        path: config.display().to_string(),
        backup: backup.map(|path| path.display().to_string()),
        block,
    })
}

fn first_message(stderr: &str) -> Option<String> {
    stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(240).collect())
}

fn restore_access() -> Result<crate::backup::transaction::Access, Failure> {
    crate::backup::transaction::access().map_err(|detail| Failure::new("config_read", detail))
}

fn with_home<T>(f: impl FnOnce(PathBuf) -> Result<T, Failure>) -> Result<T, Failure> {
    let _access = restore_access()?;
    f(home()?)
}

/// Private keys OpenSSH would use, the local agent and the local user name.
#[tauri::command]
pub async fn ssh_keys(lock: State<'_, AppLock>) -> Result<Keys, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(|| with_home(|home| keys(&home)))
        .await
        .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[tauri::command]
pub async fn ssh_key_generate(lock: State<'_, AppLock>, request: NewKey) -> Result<GeneratedKey, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    let doc = ssh_runner::document().map_err(|e|Failure::new("closed",e))?;
    tauri::async_runtime::spawn_blocking(move || with_home(|home| generate_in(&doc,&home, &request)))
        .await
        .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[tauri::command]
pub async fn ssh_public_key(lock: State<'_, AppLock>, path: String) -> Result<String, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(move || with_home(|home| public_key(&home, &path)))
        .await
        .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[tauri::command]
pub async fn ssh_host_preview(lock: State<'_, AppLock>, entry: HostEntry) -> Result<String, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(move || with_home(|home| block(&entry, &home)))
        .await
        .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[tauri::command]
pub async fn ssh_host_save(lock: State<'_, AppLock>, entry: HostEntry) -> Result<SavedHost, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(move || with_home(|home| save(&home, &entry)))
        .await
        .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[tauri::command]
pub async fn ssh_host_remove(lock: State<'_, AppLock>, alias: String) -> Result<SavedHost, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(move || with_home(|home| remove(&home, &alias)))
        .await
        .map_err(|error| Failure::new("internal", error.to_string()))?
}

fn unlocked<T>(
    lock: &AppLock,
    action: impl FnOnce(u64) -> Result<T, Failure>,
) -> Result<T, Failure> {
    lock.with_unlocked_epoch(|epoch| Ok(action(epoch)))
        .map_err(|detail| Failure::new("locked", detail))?
}

#[tauri::command]
pub async fn ssh_host_test(
    app: tauri::AppHandle,
    alias: String,
    verify_only: Option<bool>,
) -> Result<tofu::TestReport, Failure> {
    use tauri::Manager;
    let document = ssh_runner::document().map_err(|e| Failure::new("closed", e))?;
    tauri::async_runtime::spawn_blocking(move || {
        let lock = app.state::<AppLock>();
        let epoch = unlocked(&lock, Ok)?;
        let _access = restore_access()?;
        let ssh = tofu::OpenSsh {
            document,
            config: None,
        };
        let checked = ssh.verify(&home()?, &alias)?;
        let report = unlocked(&lock, |current| {
            if current != epoch || ssh.document.check().is_err() {
                return Err(tofu::stale());
            }
            app.state::<Confirmations>().report(checked, &ssh.document, epoch, Instant::now())
        })?;
        if report.status == "ok" && verify_only != Some(true) {
            let result = ssh.test_connection(&alias)?;
            return unlocked(&lock, |current| {
                if current != epoch || ssh.document.check().is_err() {
                    return Err(tofu::stale());
                }
                Ok(result)
            });
        }
        ssh.document.check().map_err(|_| tofu::stale())?;
        Ok(report)
    })
    .await
    .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[tauri::command]
pub async fn ssh_host_accept(
    app: tauri::AppHandle,
    confirmation: tofu::ConfirmationInput,
) -> Result<String, Failure> {
    use tauri::Manager;
    let doc = ssh_runner::document().map_err(|e| Failure::new("closed", e))?;
    tauri::async_runtime::spawn_blocking(move || {
        let lock = app.state::<AppLock>();
        let confirmations = app.state::<Confirmations>();
        let pending = unlocked(&lock, |epoch| confirmations.take(confirmation, epoch, Instant::now()))?;
        let _access = restore_access()?;
        let original_home = home()?;
        let checked = tofu::OpenSsh {
            document: doc.clone(),
            config: None,
        }
        .recheck(&original_home, &pending)?;
        confirmations
            .accept(&original_home, pending, checked, &lock, &doc)
            .map(|path| path.display().to_string())
    })
    .await
    .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "fernruf-host-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            fs::create_dir_all(root.join(".ssh")).unwrap();
            Self(root)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Fails the test instead of hanging when `work` does not finish in time.
    fn within<T: Send + 'static>(limit: Duration, work: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(work());
        });
        rx.recv_timeout(limit)
            .expect("the operation exceeded its time limit")
    }

    #[test]
    fn remove_takes_one_block_out_and_keeps_the_rest() {
        let f = Fixture::new();
        let config = f.0.join(".ssh/config");
        fs::write(
            &config,
            "Host keep\n    HostName old.example\n    User old\n\nHost gone\n    HostName example.invalid\n    User deploy\n    Port 2222\n\nHost last\n    HostName last.example\n",
        )
        .unwrap();
        let removed = remove(&f.0, "gone").unwrap();
        assert_eq!(removed.block, "Host gone\n    HostName example.invalid\n    User deploy\n    Port 2222");
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "Host keep\n    HostName old.example\n    User old\n\nHost last\n    HostName last.example\n"
        );
        let backup = PathBuf::from(removed.backup.expect("a backup of the previous config"));
        assert!(fs::read_to_string(&backup).unwrap().contains("Host gone"));
    }

    #[test]
    fn remove_preserves_other_section_syntax_and_bytes() {
        let f = Fixture::new();
        let config = f.0.join(".ssh/config");
        let neighbours = "host=second\r\n HostName second.invalid\r\nmatch originalhost third\r\n User third";
        fs::write(&config, format!("Host first\r\n User first\r\n{neighbours}")).unwrap();
        remove(&f.0, "first").unwrap();
        assert_eq!(fs::read_to_string(config).unwrap(), neighbours);
    }

    #[test]
    fn new_profiles_follow_effective_config_and_bounded_includes() {
        let f = Fixture::new();
        let dir = f.0.join(".ssh");
        let data = "# comment for the fixture\n".repeat(900);
        let include = dir.join("fixture.conf");
        fs::write(&include, format!("{data}Host existing\n    Port 2200\n")).unwrap();
        let config = dir.join("config");
        let original = format!("Include \"{}\"\nHost prod-*\n    HostName current.invalid\n", include.display());
        fs::write(&config, &original).unwrap();
        assert_eq!(save(&f.0, &entry("existing")).unwrap_err().code, "alias_exists");
        assert_eq!(save(&f.0, &entry("prod-new")).unwrap_err().code, "config_write");
        assert_eq!(fs::read_to_string(&config).unwrap(), original);
        save(&f.0, &entry("new")).unwrap();
    }

    #[test]
    fn existing_key_with_spaces_is_quoted_and_public_reads_reject_other_files() {
        let f = Fixture::new();
        let dir = f.0.join(".ssh");
        let path = ".ssh/team key";
        fs::write(f.0.join(path), "-----BEGIN OPENSSH PRIVATE KEY-----\nfixture\n").unwrap();
        let pub_path = dir.join("team key.pub");
        fs::write(&pub_path, "-----BEGIN OPENSSH PRIVATE KEY-----\nfixture\n").unwrap();
        assert!(public_key(&f.0, path).is_err());
        fs::remove_file(&pub_path).unwrap();
        std::os::unix::fs::symlink(f.0.join(path), &pub_path).unwrap();
        assert!(public_key(&f.0, path).is_err());
        let request = HostEntry { identity: Some(path.into()), ..entry("new") };
        assert!(save(&f.0, &request).unwrap().block.contains("IdentityFile \"~/.ssh/team key\""));
    }

    #[test]
    fn remove_leaves_what_it_does_not_own_alone() {
        let f = Fixture::new();
        let config = f.0.join(".ssh/config");
        let original = "Host one two\n    HostName shared.example\n\nHost other\n    HostName other.example\n";
        fs::write(&config, original).unwrap();
        assert_eq!(remove(&f.0, "one").unwrap_err().code, "alias_shared", "a block that names several servers");
        assert_eq!(remove(&f.0, "missing").unwrap_err().code, "alias_missing");
        assert_eq!(remove(&f.0, "bad alias!").unwrap_err().code, "alias_invalid");
        assert_eq!(fs::read_to_string(&config).unwrap(), original, "nothing was written");
    }

    fn entry(alias: &str) -> HostEntry {
        HostEntry {
            alias: alias.into(),
            hostname: "example.invalid".into(),
            user: Some("deploy".into()),
            port: 2222,
            identity: None,
            auth: Auth::Keys,
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn input_is_validated_before_anything_is_written() {
        for name in ["id_ed25519_web", "Key.1", "a-b_c"] {
            assert!(valid_key_name(name), "{name}");
        }
        for name in ["", ".hidden", "a/b", "a pub", "key.pub", "-option", "x\n"] {
            assert!(!valid_key_name(name));
        }
        assert!(valid_hostname("10.0.0.1") && valid_hostname("db.internal") && valid_hostname("::1"));
        assert!(!valid_hostname("") && !valid_hostname("-oProxyCommand=x") && !valid_hostname("a b"));
        assert!(valid_user("deploy") && !valid_user("") && !valid_user("-r") && !valid_user("Dév"));
        assert!(!valid_comment("a\nb") && valid_comment(""));

        let f = Fixture::new();
        assert_eq!(block(&HostEntry { hostname: "-oProxyCommand=x".into(), ..entry("x") }, &f.0).unwrap_err().code, "hostname");
        assert_eq!(block(&HostEntry { alias: "x -y".into(), ..entry("x") }, &f.0).unwrap_err().code, "alias");
        assert_eq!(block(&HostEntry { port: 0, ..entry("x") }, &f.0).unwrap_err().code, "port");
        assert_eq!(block(&HostEntry { user: Some("root -x".into()), ..entry("x") }, &f.0).unwrap_err().code, "user");
        assert_eq!(block(&HostEntry { identity: Some(".ssh/nope".into()), ..entry("x") }, &f.0).unwrap_err().code, "identity");
        assert!(!f.0.join(".ssh/config").exists());
    }

    #[test]
    fn config_entry_is_previewed_appended_after_a_backup_and_never_repeated() {
        let f = Fixture::new();
        let config = f.0.join(".ssh/config");
        fs::write(&config, "Host existing\n    HostName old.example\n    User old").unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();

        let preview = block(&entry("web-1"), &f.0).unwrap();
        assert_eq!(
            preview,
            "# Fernruf\nHost web-1\n    HostName example.invalid\n    User deploy\n    Port 2222"
        );
        let saved = save(&f.0, &entry("web-1")).unwrap();
        assert_eq!(saved.block, preview);
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            format!("Host existing\n    HostName old.example\n    User old\n\n{preview}\n")
        );
        assert_eq!(mode(&config), 0o600);
        let backup = PathBuf::from(saved.backup.expect("a backup of the previous config"));
        assert_eq!(fs::read_to_string(&backup).unwrap(), "Host existing\n    HostName old.example\n    User old");
        assert_eq!(mode(&backup), 0o600);
        assert!(!f.0.join(".ssh").join(format!(".fernruf-config-{}", std::process::id())).exists());

        for alias in ["web-1", "WEB-1", "existing"] {
            assert_eq!(save(&f.0, &entry(alias)).unwrap_err().code, "alias_exists", "{alias}");
        }
        assert_eq!(fs::read_to_string(&config).unwrap().matches("Host web-1").count(), 1);
    }

    #[test]
    fn config_staging_and_backups_do_not_reuse_old_files() {
        let f = Fixture::new();
        let dir = f.0.join(".ssh");
        let config = dir.join("config");
        let abandoned = dir.join(format!(".fernruf-config-{}", std::process::id()));
        let initial = b"Host old\n    HostName long-name.example\n";
        fs::write(&abandoned, initial.repeat(50)).unwrap();
        fs::write(&config, initial).unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o640)).unwrap();

        let first = replace_config(&dir, &config, &read_config(&config).unwrap(), b"Host a\n")
            .unwrap()
            .unwrap();
        let second = replace_config(&dir, &config, &read_config(&config).unwrap(), b"Host b\n")
            .unwrap()
            .unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read(&first).unwrap(), initial);
        assert_eq!(fs::read(&second).unwrap(), b"Host a\n");
        assert_eq!(fs::read(&config).unwrap(), b"Host b\n");
        assert_eq!(fs::read(&abandoned).unwrap(), initial.repeat(50));
        assert_eq!(mode(&config), 0o640);
        assert_eq!(mode(&first), 0o600);
        assert_eq!(mode(&second), 0o600);
    }

    #[test]
    fn config_publication_rejects_an_editor_change_after_staging() {
        let f = Fixture::new();
        let dir = f.0.join(".ssh");
        let config = dir.join("config");
        let missing = read_config(&config).unwrap();
        fs::write(&config, b"Host original\n").unwrap();
        let original = read_config(&config).unwrap();
        let staging = write_config_file(
            &dir,
            ".fernruf-config-",
            b"Host fernruf\n",
            0o600,
            "config_write",
        )
        .unwrap();
        fs::write(&config, b"Host edited\n").unwrap();
        for snapshot in [&original, &missing] {
            assert_eq!(
                publish_config(&config, &staging, snapshot)
                    .unwrap_err()
                    .code,
                "config_changed"
            );
            assert_eq!(fs::read(&config).unwrap(), b"Host edited\n");
        }
    }

    #[test]
    fn astra_generator_shutdown() {
        let f = Fixture::new();
        let marker = f.0.join("generator");
        let (doc, exit) = ssh_runner::isolated_document();
        thread::scope(|scope| {
            let handle = scope.spawn(|| {
                let _permit = ssh_runner::claim(&doc).unwrap();
                answer_prompts(
                    &doc,
                    "/bin/sh",
                    &[
                        "-c",
                        "echo $$ > \"$1\"; exec /bin/sleep 30",
                        "test",
                        marker.to_str().unwrap(),
                    ],
                    "",
                    0,
                )
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            let pid: i32 = loop {
                if let Some(pid) = fs::read_to_string(&marker)
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                {
                    break pid;
                }
                assert!(Instant::now() < deadline);
                thread::yield_now();
            };
            exit(true);
            tauri::async_runtime::block_on(ssh_runner::drain());
            assert!(handle.join().unwrap().is_err());
            assert!(Instant::now() < deadline);
            assert_eq!(
                nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
                Err(nix::errno::Errno::ESRCH)
            );
        });
    }

    #[test]
    fn astra_config_post_commit() {
        // Linux retains the displaced inode under .fernruf-retained (RR-7/R-1),
        // so the legacy unlink fault point only exists on macOS. Directory
        // cleanup failures remain non-fatal on both platforms.
        #[cfg(target_os = "linux")]
        let points = ["rmdir"];
        #[cfg(not(target_os = "linux"))]
        let points = ["unlink_sync", "rmdir"];
        for point in points {
            let f = Fixture::new();
            let dir = f.0.join(".ssh");
            let path = dir.join("config");
            fs::write(&path, b"before").unwrap();
            let original_inode = fs::metadata(&path).unwrap().ino();
            let snapshot = read_config(&path).unwrap();
            crate::astra_fault::arm(point);
            let backup = replace_config(&dir, &path, &snapshot, b"published")
                .unwrap()
                .unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"published");
            assert!(replace_config(&dir, &path, &snapshot, b"stale").is_err());
            assert_eq!(fs::read(backup).unwrap(), b"before");
            assert_eq!(fs::read(path).unwrap(), b"published");
            #[cfg(target_os = "linux")]
            {
                let retained = dir.join(".fernruf-retained");
                let saved = std::fs::read_dir(&retained)
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path();
                assert!(saved.join("manifest.json").is_file());
                let saved_meta = fs::metadata(saved.join("original")).unwrap();
                assert_eq!(saved_meta.ino(), original_inode);
                assert_eq!(saved_meta.mode() & 0o7777, 0);
            }
            crate::astra_fault::check(point).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn config_quiesce_crash_recovery() {
        if let Some(root) = std::env::var_os("FERNRUF_HOST_CHILD") {
            let root = PathBuf::from(root);
            let dir = root.join(".ssh");
            let config = dir.join("config");
            let original = read_config(&config).unwrap();
            let staging = write_config_file(
                &dir,
                ".fernruf-config-",
                b"fernruf",
                original.mode | 0o600,
                "config_write",
            )
            .unwrap();
            let _ = exchange_config(&config, &staging, &original);
            panic!("child was not killed");
        }
        for point in ["before-fchmod", "after-fchmod", "before-unlink", "after-unlink", "after-sync"] {
            let f = Fixture::new();
            let dir = f.0.join(".ssh");
            let config = dir.join("config");
            fs::write(&config, b"before").unwrap();
            fs::set_permissions(&config, fs::Permissions::from_mode(0o640)).unwrap();
            use std::os::unix::process::ExitStatusExt;
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "host_setup::tests::config_quiesce_crash_recovery",
                    "--test-threads=1",
                ])
                .env("FERNRUF_HOST_CHILD", &f.0)
                .env("FERNRUF_TEST_QUIESCE_CUT", point)
                .output()
                .unwrap();
            assert_eq!(output.status.signal(), Some(nix::libc::SIGKILL), "{point}: {output:?}");
            assert_eq!(fs::read(&config).unwrap(), b"fernruf", "{point}");
            assert_eq!(mode(&config), 0o640, "{point}");
            let slots: Vec<_> = fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with(".fernruf-config-recovery-"))
                .collect();
            assert_eq!(slots.len(), 1, "{point}: {slots:?}");
            let recovered = recover_config_modes_in(&dir).unwrap();
            let slot = dir.join(&slots[0]);
            match point {
                "before-fchmod" => {
                    assert_eq!(recovered, 0);
                    assert_eq!(mode(&slot.join("config")), 0o640);
                    assert_eq!(fs::read(slot.join("config")).unwrap(), b"before");
                }
                "after-fchmod" | "before-unlink" => {
                    assert_eq!(recovered, 1);
                    assert_eq!(mode(&slot.join("config")), 0o640, "{point}");
                    assert_eq!(fs::read(slot.join("config")).unwrap(), b"before");
                }
                "after-unlink" | "after-sync" => {
                    assert_eq!(recovered, 1);
                    assert!(!slot.exists(), "{point}");
                }
                _ => unreachable!(),
            }
            assert_eq!(recover_config_modes_in(&dir).unwrap(), 0, "{point}: idempotent");
        }
    }

    #[test]
    fn config_comparison_requires_exact_eof() {
        let dir=std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let path=dir.join("config");
        let bytes=vec![b'a';1024*1024+1];
        fs::write(&path,&bytes).unwrap();
        assert!(config_matches(&fs::File::open(&path).unwrap(),&bytes).unwrap());
        assert!(!config_matches(&fs::File::open(&path).unwrap(),&bytes[..1024*1024]).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn config_exchange_returns_the_actual_displaced_editor_file() {
        let f = Fixture::new();
        let dir = f.0.join(".ssh");
        let path = dir.join("config");
        fs::write(&path, b"before").unwrap();
        let original = read_config(&path).unwrap();
        let staging = write_config_file(&dir, ".fernruf-config-", b"fernruf", 0o600, "config_write").unwrap();
        fs::write(dir.join("editor"), b"external").unwrap();
        fs::rename(dir.join("editor"), &path).unwrap();
        assert_eq!(exchange_config(&path, &staging, &original).unwrap_err().code, "config_changed");
        assert_eq!(fs::read(path).unwrap(), b"external");
    }

    #[test]
    fn a_missing_config_is_created_and_a_symlinked_one_is_refused() {
        let f = Fixture::new();
        let config = f.0.join(".ssh/config");
        let saved = save(&f.0, &HostEntry { user: None, port: 22, ..entry("plain") }).unwrap();
        assert!(saved.backup.is_none());
        assert_eq!(fs::read_to_string(&config).unwrap(), "# Fernruf\nHost plain\n    HostName example.invalid\n    Port 22\n");
        assert_eq!(mode(&config), 0o600);

        let other = Fixture::new();
        std::os::unix::fs::symlink(&config, other.0.join(".ssh/config")).unwrap();
        assert_eq!(save(&other.0, &entry("x")).unwrap_err().code, "config_symlink");
    }

    // Слова системного OpenSSH 10.6 (macOS) и OpenSSH на Linux, снятые с реального клиента.
    #[test]
    fn openssh_failures_are_classified_for_the_interface() {
        assert_eq!(connection_failure("ssh: connect to host db port 22: Operation timed out"), Some("timeout"));
        assert_eq!(connection_failure("ssh: connect to host db port 22: Connection timed out"), Some("timeout"));
        assert_eq!(connection_failure("ssh: connect to host db port 22: Connection refused"), Some("refused"));
        assert_eq!(connection_failure("ssh: connect to host db port 22: No route to host"), Some("unreachable"));
        assert_eq!(connection_failure("ssh: connect to host db port 22: Network is unreachable"), Some("unreachable"));
        assert_eq!(
            connection_failure("ssh: Could not resolve hostname db: nodename nor servname provided, or not known"),
            Some("dns")
        );
        assert_eq!(connection_failure("ssh: Could not resolve hostname db: Name or service not known"), Some("dns"));
        assert_eq!(connection_failure("deploy@db: Permission denied (publickey)."), Some("auth"));
        assert_eq!(connection_failure("deploy@db: Too many authentication failures"), Some("auth"));
        // Слова лабораторного sshd (порт 2299): неизвестный сервер и изменившийся ключ.
        assert_eq!(
            connection_failure("No ED25519 host key is known for [db]:2299 and you have requested strict checking.\nHost key verification failed."),
            Some("hostkey")
        );
        let changed = "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\nOffending ED25519 key in /Users/a/.ssh/known_hosts:1\nHost key for [db]:2299 has changed and you have requested strict checking.\nHost key verification failed.";
        assert_eq!(connection_failure(changed), Some("changed"));
        // A changed key is never reported as a network failure, whatever else the text says.
        assert_eq!(connection_failure(&format!("{changed}\nssh: connect to host db port 22: Operation timed out")), Some("changed"));
        // Nothing recognised: the cause stays open instead of being guessed.
        assert_eq!(connection_failure("kex_exchange_identification: Connection closed by remote host"), None);
        assert_eq!(connection_failure("config line 5: Bad configuration option: badoption"), None);
        assert_eq!(connection_failure(""), None);
        assert_eq!(first_message("\n  ssh: exit status 2  \n").as_deref(), Some("ssh: exit status 2"));
    }

    #[test]
    fn a_failed_connection_names_its_cause_or_admits_it_is_unknown() {
        // A timeout is a timeout, not a host key that could not be verified.
        let failure = ssh_failure(
            "ssh: connect to host 10.0.0.1 port 2222: Operation timed out",
            "ssh: connect to host 10.0.0.1 port 2222: Operation timed out",
        );
        assert_eq!((failure.code.as_str(), failure.detail.as_str()), ("ssh.timeout", "ssh: connect to host 10.0.0.1 port 2222: Operation timed out"));
        // The limit of the supervised run ended the client: also a timeout, and it is said so.
        assert_eq!(ssh_failure("SSH command timed out", "SSH command timed out").code, "ssh.timeout");
        assert_eq!(ssh_failure("deploy@db: Permission denied (publickey).", "deploy@db: Permission denied (publickey).").code, "ssh.auth");
        assert_eq!(ssh_failure("Host key verification failed.", "Host key verification failed.").code, "tofu_unverified");
        assert_eq!(ssh_failure("", "").code, "tofu_unverified");
        let other = ssh_failure("kex_exchange_identification: read: Connection reset by peer", "kex_exchange_identification: read: Connection reset by peer");
        assert_eq!((other.code.as_str(), other.detail.as_str()), ("ssh.other", "kex_exchange_identification: read: Connection reset by peer"));
    }

    #[test]
    fn a_password_entry_holds_no_key_and_no_password() {
        let f = Fixture::new();
        let password = HostEntry { auth: Auth::Password, port: 22, ..entry("pw") };
        let text = block(&password, &f.0).unwrap();
        assert_eq!(
            text,
            "# Fernruf\nHost pw\n    HostName example.invalid\n    User deploy\n    Port 22\n    PreferredAuthentications password,keyboard-interactive\n    PubkeyAuthentication no"
        );
        // The only line with the word is the list of methods OpenSSH may use.
        let lines: Vec<&str> = text.lines().filter(|line| line.to_ascii_lowercase().contains("password")).collect();
        assert_eq!(lines, ["    PreferredAuthentications password,keyboard-interactive"]);
        assert_eq!(block(&HostEntry { identity: Some(".ssh/x".into()), ..password.clone() }, &f.0).unwrap_err().code, "auth");
        // Keys and the agent keep their entry unchanged.
        assert_eq!(block(&entry("keys"), &f.0).unwrap(), "# Fernruf\nHost keys\n    HostName example.invalid\n    User deploy\n    Port 2222");
    }

    // FR-011: the real client reads the entry as intended. It offers no key, and only a
    // password typed into the terminal can authenticate.
    #[test]
    fn openssh_reads_a_password_entry_as_password_only() {
        let f = Fixture::new();
        let text = block(
            &HostEntry {
                auth: Auth::Password,
                port: 22,
                ..entry("pw")
            },
            &f.0,
        )
        .unwrap();
        let config = f.0.join(".ssh/config");
        fs::write(&config, &text).unwrap();
        let output = std::process::Command::new("/usr/bin/ssh")
            .args(["-G", "-F"])
            .arg(&config)
            .arg("pw")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "OpenSSH accepted the entry");
        let effective = String::from_utf8_lossy(&output.stdout);
        // One line of `ssh -G`: the option, a space, its value.
        let field = |name: &str| {
            effective
                .lines()
                .find_map(|line| line.strip_prefix(&format!("{name} ")))
                .map(str::trim)
        };
        assert!(interactive_only(field("preferredauthentications").unwrap()));
        assert_eq!(field("pubkeyauthentication"), Some("false"));
    }

    #[test]
    fn only_a_typed_password_makes_an_entry_interactive() {
        assert!(interactive_only("password,keyboard-interactive"));
        assert!(interactive_only("password"));
        assert!(interactive_only("keyboard-interactive"));
        assert!(!interactive_only("gssapi-with-mic,hostbased,publickey,keyboard-interactive,password"));
        assert!(!interactive_only("publickey,password"));
        assert!(!interactive_only(""));
        assert!(asks_password("dimadr@127.0.0.1: Permission denied (publickey,password,keyboard-interactive)."));
        assert!(asks_password("deploy@db: Permission denied (password)."));
        assert!(!asks_password("deploy@db: Permission denied (publickey)."));
        assert!(!asks_password("Permission denied"));
        assert!(!asks_password("deploy@db: Permission denied (publickey).\nConnection closed."));
    }

    #[test]
    fn config_backup_rotation_keeps_ten_and_leaves_other_files_alone() {
        let fixture = Fixture::new();
        let dir = fixture.0.join(".ssh");
        let config = dir.join("config");
        fs::write(&config, b"# initial").unwrap();
        let user_copy = dir.join("config.fernruf-backup-manual");
        fs::write(&user_copy, b"user backup").unwrap();
        let link = dir.join(format!("{CONFIG_BACKUP_PREFIX}{}", uuid::Uuid::new_v4()));
        std::os::unix::fs::symlink(&user_copy, &link).unwrap();
        let mut latest = None;
        for version in 0..12 {
            let original = read_config(&config).unwrap();
            latest = replace_config(&dir, &config, &original, format!("# {version}").as_bytes()).unwrap();
        }
        let count = fs::read_dir(&dir).unwrap().filter(|entry| {
            let entry = entry.as_ref().unwrap();
            entry.file_type().unwrap().is_file()
                && entry.file_name().to_str().and_then(|name| name.strip_prefix(CONFIG_BACKUP_PREFIX))
                    .is_some_and(|suffix| uuid::Uuid::parse_str(suffix).is_ok())
        }).count();
        assert_eq!(count, CONFIG_BACKUP_LIMIT);
        assert_eq!(fs::read(latest.unwrap()).unwrap(), b"# 10");
        assert_eq!(fs::read(user_copy).unwrap(), b"user backup");
        assert!(fs::symlink_metadata(link).unwrap().is_symlink());
    }

    // A real `ssh-keygen`: the passphrase must reach it only through the PTY.
    #[test]
    fn keygen_receives_the_passphrase_through_the_pty_and_never_replaces_a_key() {
        let f = Fixture::new();
        let request = NewKey {
            name: "id_ed25519_lab".into(),
            comment: String::new(),
            passphrase: "correct horse battery".into(),
            add_to_agent: false,
        };
        let made = within(Duration::from_secs(20), {
            let (home, request) = (f.0.clone(), request.clone());
            move || generate(&home, &request)
        })
        .unwrap();
        assert_eq!(made.path, ".ssh/id_ed25519_lab");
        let public_file = fs::read_to_string(f.0.join(".ssh/id_ed25519_lab.pub")).unwrap();
        assert_eq!(public_file.trim_end(), format!("{} id_ed25519_lab@fernruf", made.public_key));
        assert!(made.public_key.starts_with("ssh-ed25519 "));
        assert_eq!(made.public_key.split_whitespace().count(), 2);
        let key = f.0.join(".ssh/id_ed25519_lab");
        assert_eq!(mode(&key), 0o600);

        // The passphrase the user typed is the one that protects the file.
        let check = std::process::Command::new("/usr/bin/ssh-keygen")
            .args(["-y", "-P", "correct horse battery", "-f"])
            .arg(&key)
            .output()
            .unwrap();
        assert!(check.status.success());
        let wrong = std::process::Command::new("/usr/bin/ssh-keygen")
            .args(["-y", "-P", "another passphrase", "-f"])
            .arg(&key)
            .output()
            .unwrap();
        assert!(!wrong.status.success());

        // An existing key is never replaced, whatever is asked.
        let again = generate(&f.0, &NewKey { passphrase: String::new(), ..request.clone() }).unwrap_err();
        assert_eq!(again.code, "key_exists");
        assert!(f.0.join(".ssh/id_ed25519_lab.pub").is_file());

        let empty = generate(
            &f.0,
            &NewKey {
                name: "id_ed25519_plain".into(),
                comment: "plain key".into(),
                passphrase: String::new(),
                add_to_agent: false,
            },
        )
        .unwrap();
        let public_file = fs::read_to_string(f.0.join(".ssh/id_ed25519_plain.pub")).unwrap();
        assert_eq!(public_file.trim_end(), format!("{} plain key", empty.public_key));
        assert!(empty.public_key.starts_with("ssh-ed25519 "));
        assert_eq!(empty.public_key.split_whitespace().count(), 2);
        assert_eq!(
            generate(&f.0, &NewKey { name: "../escape".into(), ..NewKey { passphrase: String::new(), ..request } })
                .unwrap_err()
                .code,
            "key_name"
        );
        assert!(!f.0.join("escape").exists());
    }
}
