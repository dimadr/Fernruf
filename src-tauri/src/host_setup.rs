//! Creating an SSH host: a new Ed25519 key, an entry in the user's SSH config and a
//! connection test. Nothing here replaces existing files: keys are only created under
//! fresh names, the config is appended to after a backup, and a server key is written to
//! `known_hosts` only after the user has seen and confirmed its fingerprint.
use crate::{
    applock::AppLock, local, platform::openssh::program, ssh_runner,
};
#[cfg(unix)]
use nix::fcntl::{Flock, FlockArg};
#[cfg(unix)]
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
#[cfg(unix)]
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
#[cfg(any(unix, test))]
use std::thread;
use tauri::State;

const PROMPT_LIMIT: Duration = Duration::from_secs(30);
const KEY_LIMIT: u64 = 16 * 1024;
mod tofu;
pub(crate) use tofu::Confirmations;
#[cfg(test)]
#[cfg(all(test, unix))]
pub(crate) use tofu::tests::assert_lock_revocation;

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
    crate::platform::paths::home_dir().map_err(|_| Failure::new("home", "HOME"))
}

#[cfg(unix)]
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

#[cfg(windows)]
fn ssh_dir(home: &Path, create: bool) -> Result<PathBuf, Failure> {
    use crate::platform::windows::file::{create_private_dir, is_reparse_point};
    let dir = home.join(".ssh");
    match is_reparse_point(&dir) {
        Ok(true) => Err(Failure::new("ssh_dir", dir.display().to_string())),
        Ok(false) => match fs::symlink_metadata(&dir) {
            // The user's existing .ssh is only inspected. Its DACL and the
            // permissions of its children are never rewritten.
            Ok(metadata) if metadata.is_dir() => Ok(dir),
            Ok(_) => Err(Failure::new("ssh_dir", dir.display().to_string())),
            Err(error) => Err(Failure::new("ssh_dir", error.to_string())),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {
            create_private_dir(&dir).map_err(|error| Failure::new("ssh_dir", error.to_string()))?;
            Ok(dir)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(Failure::new("ssh_dir_missing", dir.display().to_string()))
        }
        Err(error) => Err(Failure::new("ssh_dir", error.to_string())),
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
    #[cfg(windows)]
    let file = crate::platform::windows::file::open_readonly_nofollow(path)
        .map_err(|error| Failure::new("read", error.to_string()))?;
    #[cfg(unix)]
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

#[cfg(windows)]
fn local_user() -> String {
    std::env::var("USERNAME").unwrap_or_default()
}

#[cfg(not(windows))]
fn local_user() -> String {
    std::env::var("USER").unwrap_or_default()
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
        user: local_user(),
    })
}

/// `ssh-add -l` answers 0 (keys loaded) or 1 (no keys) when an agent is reachable.
#[cfg(windows)]
fn agent_available() -> bool {
    // Only query the existing service pipe; never start or enable the service.
    crate::platform::windows::agent::AgentPipe::resolve(None)
        .is_ok_and(|pipe| pipe.status_sync().available())
}

#[cfg(unix)]
fn agent_available() -> bool {
    let Some(socket) = std::env::var_os("SSH_AUTH_SOCK") else {
        return false;
    };
    let Ok(ssh_add) = program("ssh-add") else {
        return false;
    };
    let mut command = tokio::process::Command::new(ssh_add);
    command.arg("-l").env("SSH_AUTH_SOCK", socket);
    tauri::async_runtime::block_on(ssh_runner::bounded(command, Duration::from_secs(5)))
        .is_ok_and(|output| output.status.code().is_some_and(|code| code <= 1))
}

/// Runs a program on a PTY and answers its passphrase prompts. The secret only ever
/// travels through the PTY: not through arguments, environment, files or logs.
#[cfg(unix)]
fn answer_prompts(
    program: &Path,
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
    let mut child = pair
        .slave
        .spawn_command(command)
        .map_err(|error| Failure::new("start", error.to_string()))?;
    drop(pair.slave);
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|error| Failure::new("pty", error.to_string()))?;
    let mut writer = pair
        .master
        .take_writer()
        .map_err(|error| Failure::new("pty", error.to_string()))?;

    // A program that never finishes is killed when the limit passes.
    let done = Arc::new(AtomicBool::new(false));
    let (pid, armed) = (child.process_id(), done.clone());
    let _ = thread::Builder::new()
        .name("ssh-prompt-watchdog".into())
        .spawn(move || {
            thread::sleep(PROMPT_LIMIT);
            if !armed.load(Ordering::Acquire) {
                kill_owned(pid);
            }
        });

    let mut seen: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 512];
    let mut answered = 0;
    let status = loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break child.wait(),
            Ok(n) => {
                // `read_passphrase` turns the echo off before asking, so the secret is never echoed back.
                seen.extend_from_slice(&buffer[..n]);
                if answered < prompts && seen.ends_with(b": ") {
                    let line = format!("{secret}\n");
                    let _ = writer.write_all(line.as_bytes());
                    let _ = writer.flush();
                    answered += 1;
                }
            }
        }
    };
    done.store(true, Ordering::Release);
    seen.clear();
    status
        .map_err(|error| Failure::new("wait", error.to_string()))
        .map(|status| status.exit_code() == 0)
}

/// Windows counterpart: ConPTY (managed Job) and the same prompt protocol.
#[cfg(windows)]
fn answer_prompts(
    program: &Path,
    args: &[&str],
    secret: &str,
    prompts: usize,
    agent: Option<&crate::platform::windows::agent::AgentPipe>,
) -> Result<bool, Failure> {
    use crate::platform::windows::conpty::{ConPty, ReadOutcome, SpawnRequest};

    let pty = ConPty::spawn(&SpawnRequest {
        program: program.to_path_buf(),
        arguments: args.iter().map(|arg| (*arg).to_string()).collect(),
        cwd: None,
        environment: agent.map(|pipe| pipe.environment()).into_iter().collect(),
        cols: 80,
        rows: 24,
    })
    .map_err(|error| Failure::new("pty", error.to_string()))?;

    let deadline = Instant::now() + PROMPT_LIMIT;
    let mut seen: Vec<u8> = Vec::new();
    let mut answered = 0;
    let exit = loop {
        if Instant::now() >= deadline {
            pty.terminate();
            break None;
        }
        match pty.read(Duration::from_millis(100)) {
            ReadOutcome::Data(bytes) => {
                seen.extend_from_slice(&bytes);
                if seen.len() > 16 * 1024 {
                    let excess = seen.len() - 16 * 1024;
                    seen.drain(..excess);
                }
                // `read_passphrase` disables echo before printing the prompt.
                // ConPTY may replace the trailing space with a cursor-forward
                // sequence, so accept the colon before an escape as well.
                let prompt = seen.ends_with(b": ")
                    || seen.ends_with(b":")
                    || seen.windows(2).any(|window| window == b":\x1b");
                if answered < prompts && prompt {
                    let line = format!("{secret}\r");
                    if pty.write(line.as_bytes(), Duration::from_secs(5)).is_err() {
                        break None;
                    }
                    answered += 1;
                    seen.clear();
                }
            }
            ReadOutcome::Timeout => {
                if let Some(code) = pty.try_exit_code() {
                    break Some(code);
                }
            }
            ReadOutcome::Closed => break pty.try_exit_code(),
        }
        if let Some(code) = pty.try_exit_code() {
            break Some(code);
        }
    };
    let _ = pty.shutdown(Duration::from_secs(2));
    Ok(exit == Some(0))
}

#[cfg(unix)]
fn generate(home: &Path, request: &NewKey) -> Result<GeneratedKey, Failure> {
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
    let keygen = program("ssh-keygen").map_err(|detail| Failure::new("keygen", detail))?;
    let result = (|| {
        let private = staging.join("key");
        let staged_public = staging.join("key.pub");
        let created = answer_prompts(
            &keygen,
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
        && program("ssh-add")
            .ok()
            .is_some_and(|ssh_add| {
                answer_prompts(&ssh_add, &[&path_text], &request.passphrase, 1).unwrap_or(false)
            });
    Ok(GeneratedKey {
        path: format!(".ssh/{}", request.name),
        public_key,
        agent,
    })
}

#[cfg(windows)]
fn generate(home: &Path, request: &NewKey) -> Result<GeneratedKey, Failure> {
    use crate::platform::windows::file::{
        create_new_private_dir, open_readonly_nofollow, private_file_new, replace_exclusive,
    };
    use zeroize::Zeroizing;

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
    let occupied =
        |path| !fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
    if occupied(&path) || occupied(&public) {
        return Err(Failure::new("key_exists", request.name.clone()));
    }
    let comment = if request.comment.trim().is_empty() {
        format!("{}@fernruf", request.name)
    } else {
        request.comment.trim().to_string()
    };
    let keygen = program("ssh-keygen").map_err(|detail| Failure::new("keygen", detail))?;
    let staging = dir.join(format!(".fernruf-key-{}", uuid::Uuid::new_v4()));
    create_new_private_dir(&staging)
        .map_err(|error| Failure::new("keygen", error.to_string()))?;
    let result = (|| {
        let staged_private = staging.join("key");
        let staged_public = staging.join("key.pub");
        let created = answer_prompts(
            &keygen,
            &[
                "-q",
                "-t",
                "ed25519",
                "-f",
                &staged_private.to_string_lossy(),
                "-C",
                &comment,
            ],
            &request.passphrase,
            2,
            None,
        )?;
        if !created {
            return Err(Failure::new("keygen", String::new()));
        }
        let public_key = {
            let text = read_small(&staged_public)?.trim_end().to_string();
            if text.is_empty() {
                return Err(Failure::new("keygen", String::new()));
            }
            text
        };
        let read_key = |source: &Path, limit: u64| -> Result<Zeroizing<Vec<u8>>, Failure> {
            let file = open_readonly_nofollow(source)
                .map_err(|error| Failure::new("keygen", error.to_string()))?;
            if file.metadata().map_err(|e| Failure::new("keygen", e.to_string()))?.len() > limit {
                return Err(Failure::new("keygen", String::new()));
            }
            let mut bytes = Zeroizing::new(Vec::new());
            (&file)
                .take(limit + 1)
                .read_to_end(&mut bytes)
                .map_err(|error| Failure::new("keygen", error.to_string()))?;
            if bytes.len() as u64 > limit {
                return Err(Failure::new("keygen", String::new()));
            }
            Ok(bytes)
        };
        let private_bytes = read_key(&staged_private, 16 * 1024)?;
        let public_bytes = read_key(&staged_public, 64 * 1024)?;
        let prepared_private = staging.join("publish.key");
        let prepared_public = staging.join("publish.key.pub");
        let write_prepared = |target: &Path, bytes: &[u8]| -> Result<(), Failure> {
            let mut file = private_file_new(target)
                .map_err(|error| Failure::new("keygen", error.to_string()))?;
            file.write_all(bytes)
                .and_then(|_| file.sync_all())
                .map_err(|error| Failure::new("keygen", error.to_string()))
        };
        write_prepared(&prepared_private, &private_bytes)?;
        write_prepared(&prepared_public, &public_bytes)?;
        let publish_error = |error: io::Error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                Failure::new("key_exists", request.name.clone())
            } else {
                Failure::new("keygen", error.to_string())
            }
        };
        // Publication never replaces an existing name. Only our private
        // staging directory is removed afterwards; a private key published
        // before a conflicting public name stays, as in the Unix reference.
        replace_exclusive(&prepared_private, &path).map_err(publish_error)?;
        replace_exclusive(&prepared_public, &public).map_err(publish_error)?;
        Ok(public_key)
    })();
    let _ = fs::remove_dir_all(&staging);
    let public_key = result?;
    let path_text = path.display().to_string();

    // Adding to the agent is a convenience: a refusal must not undo the generated key.
    // Probe and add through the same validated pipe, even with an inherited override.
    let agent = request.add_to_agent
        && crate::platform::windows::agent::AgentPipe::resolve(None).is_ok_and(|pipe| {
            pipe.status_sync().available() && program("ssh-add").is_ok_and(|ssh_add| {
                answer_prompts(&ssh_add, &[&path_text], &request.passphrase, 1, Some(&pipe))
                    .unwrap_or(false)
            })
        });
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

#[cfg(unix)]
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
    #[cfg(unix)]
    return read_public_key(&ssh_dir(home, false)?.join(format!("{name}.pub")));
    #[cfg(windows)]
    return Ok(read_small(&ssh_dir(home, false)?.join(format!("{name}.pub")))?
        .trim_end()
        .to_string());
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
    let program = program("ssh").map_err(|detail| Failure::new("config_write", detail))?;
    let mut command = tokio::process::Command::new(program);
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

#[cfg(unix)]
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

#[cfg(windows)]
fn read_config(path: &Path) -> Result<ConfigSnapshot, Failure> {
    use crate::platform::windows::file::{file_identity, is_reparse_point, open_readonly_nofollow};
    let read_error = |error: io::Error| Failure::new("config_read", error.to_string());
    match is_reparse_point(path) {
        Ok(true) => return Err(Failure::new("config_symlink", path.display().to_string())),
        Ok(false) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(ConfigSnapshot::default());
        }
        Err(error) => return Err(read_error(error)),
    }
    let mut file = open_readonly_nofollow(path).map_err(read_error)?;
    let identity = file_identity(&file).map_err(read_error)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(read_error)?;
    Ok(ConfigSnapshot {
        bytes,
        identity: Some(identity),
        // The Windows equivalent of 0600 is the private DACL enforced by SecureFs.
        mode: 0o600,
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
    #[cfg(unix)]
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .map_err(|error| Failure::new(code, error.to_string()))?;
    #[cfg(windows)]
    let mut file = crate::platform::windows::file::private_file_new(&path)
        .map_err(|error| Failure::new(code, error.to_string()))?;
    #[cfg(unix)]
    let result = file
        .write_all(bytes)
        .and_then(|_| file.set_permissions(fs::Permissions::from_mode(mode)))
        .and_then(|_| file.sync_all());
    #[cfg(windows)]
    let result = {
        let _ = mode;
        file.write_all(bytes).and_then(|_| file.sync_all())
    };
    if let Err(error) = result {
        let _ = fs::remove_file(&path);
        return Err(Failure::new(code, error.to_string()));
    }
    Ok(path)
}

#[cfg(unix)]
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

/// Replaces an existing config through `ReplaceFileW` with the previous object
/// kept in a private recovery slot. The displaced object is checked after the
/// kernel replacement: an external edit that raced with this write is put back
/// into place instead of being overwritten, and if it cannot be put back its
/// private path is reported and retained.
#[cfg(windows)]
fn publish_config(config: &Path, staging: &Path, original: &ConfigSnapshot) -> Result<(), Failure> {
    publish_config_with_hook(config, staging, original, || {})
}

#[cfg(windows)]
fn publish_config_with_hook(
    config: &Path,
    staging: &Path,
    original: &ConfigSnapshot,
    before_replace: impl FnOnce(),
) -> Result<(), Failure> {
    publish_with_replace(config, staging, original, before_replace,
        crate::platform::windows::file::replace_preserving_backup)
}

#[cfg(windows)]
fn publish_with_replace(
    config: &Path,
    staging: &Path,
    original: &ConfigSnapshot,
    before_replace: impl FnOnce(),
    mut replace_preserving_backup: impl FnMut(&Path, &Path, &Path) -> io::Result<()>,
) -> Result<(), Failure> {
    use crate::platform::windows::file::replace_exclusive;
    use crate::backup::transaction::Dir;

    if original.identity.is_none() {
        return replace_exclusive(staging, config).map_err(|e| {
            Failure::new(if e.kind() == io::ErrorKind::AlreadyExists {
                "config_changed"
            } else {
                "config_write"
            }, e.to_string())
        });
    }
    let incoming = read_config(staging)?;
    if read_config(config)? != *original {
        return Err(Failure::new("config_changed", config.display().to_string()));
    }
    let parent = config
        .parent()
        .ok_or_else(|| Failure::new("config_write", "Missing parent"))?;
    let slot = format!(".fernruf-config-recovery-{}", uuid::Uuid::new_v4());
    let retained = parent.join(&slot).join("config");
    let io_error =
        |err: io::Error| Failure::new("config_write", format!("{}: {err}", retained.display()));
    let root = Dir::home(parent).map_err(io_error)?;
    root.mkdir(&slot).map_err(io_error)?;
    let private = match root.dir(&slot).and_then(|dir| dir.private().map(|_| dir)) {
        Ok(dir) => dir,
        Err(error) => {
            let _ = root.discard(&slot, true);
            return Err(io_error(error));
        }
    };
    before_replace();
    // Even on failure (notably ERROR_UNABLE_TO_MOVE_REPLACEMENT_2) the
    // displaced object may already be the only original under retained.
    replace_preserving_backup(config, staging, &retained).map_err(|err| {
        Failure::new("config_write", format!("{} ({err}), {}, {}",
            config.display(), retained.display(), staging.display()))
    })?;

    if discard_config_if_ours(&retained, original).is_ok() {
        drop(private);
        let _ = root.discard(&slot, true);
        return Ok(());
    }

    // A second editor may also have replaced the public name. Preserve
    // the second displaced file unless it is demonstrably our publication.
    let ours = parent.join(&slot).join("second");
    let restored = replace_preserving_backup(config, &retained, &ours);
    let detail = if restored.is_ok() && discard_config_if_ours(&ours, &incoming).is_ok() {
        drop(private);
        let _ = root.discard(&slot, true);
        config.display().to_string()
    } else {
        format!("{} ({}, {})", config.display(), retained.display(), ours.display())
    };
    Err(Failure::new("config_changed", detail))
}

#[cfg(windows)]
fn discard_config_if_ours(path: &Path, expected: &ConfigSnapshot) -> io::Result<()> {
    use crate::platform::windows::file::{delete_held, file_identity, hold_file};
    let mut held = hold_file(path, false)?;
    let mut bytes = Vec::new();
    if Some(file_identity(&held)?) != expected.identity
        || held.metadata()?.len() != expected.bytes.len() as u64
    {
        return Err(io::Error::other("Config identity changed"));
    }
    held.read_to_end(&mut bytes)?;
    if bytes != expected.bytes {
        return Err(io::Error::other("Config content changed"));
    }
    delete_held(&held)
}

// Once exchanged, the staging name may own an external editor's inode.
// Keep it under an independent private name until its identity and final
// contents are verified, including writes through a pre-existing descriptor.
#[cfg(unix)]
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
    let name = staging.file_name().and_then(|n| n.to_str()).ok_or_else(|| Failure::new("config_write", "Invalid staging name"))?;
    root.publish(name, &private, "config", false).map_err(io_error)?;
    private.publish("config", &root, "config", true).map_err(io_error)?;
    let idle = private.quiesce("config", "writer");
    if idle.is_ok() && read_config(&retained)? == *original {
        private.discard("config", false).map_err(io_error)?;
        root.discard(&slot, true).map_err(io_error)?;
        return Ok(());
    }
    // A second race can exchange yet another editor's inode into the slot.
    // Always retain it. Never unlink either side on the error path.
    if read_config(config)? == incoming {
        private.publish("config", &root, "config", true).map_err(io_error)?;
    }
    Err(Failure::new("config_changed", format!("{} ({})", config.display(), retained.display())))

}

const CONFIG_BACKUP_PREFIX: &str = "config.fernruf-backup-";
const CONFIG_BACKUP_LIMIT: usize = 10;

#[cfg(unix)]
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

#[cfg(windows)]
fn rotate_config_backups(dir: &Path, newest: &Path) -> io::Result<()> {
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
        if metadata.is_file() {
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
    #[cfg(unix)]
    let _guard = Flock::lock(guard, FlockArg::LockExclusiveNonblock)
        .map_err(|(_, error)| Failure::new("config_write", error.to_string()))?;
    #[cfg(windows)]
    let _guard = crate::platform::windows::file::lock_exclusive_nonblock(guard)
        .map_err(|error| Failure::new("config_write", error.to_string()))?;
    let staging = write_config_file(
        dir,
        ".fernruf-config-",
        text,
        original.mode | 0o600,
        "config_write",
    )?;
    let mut backup = None;
    #[cfg(windows)]
    let mut submitted = false;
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
        #[cfg(windows)]
        { submitted = true; }
        publish_config(config, &staging, original)
    })();
    #[cfg(unix)]
    let _ = fs::remove_file(staging);
    #[cfg(windows)]
    if !submitted {
        let _ = fs::remove_file(staging);
    }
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
    tauri::async_runtime::spawn_blocking(move || with_home(|home| generate(&home, &request)))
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
        let ssh = tofu::OpenSsh::default();
        let checked = ssh.verify(&home()?, &alias)?;
        document.check().map_err(|_| tofu::stale())?;
        let report = unlocked(&lock, |current| {
            if current != epoch {
                return Err(tofu::stale());
            }
            app.state::<Confirmations>()
                .report(checked, &document, epoch, Instant::now())
        })?;
        if report.status == "ok" && verify_only != Some(true) {
            let result = ssh.test_connection(&alias)?;
            document.check().map_err(|_| tofu::stale())?;
            return unlocked(&lock, |current| {
                if current != epoch {
                    return Err(tofu::stale());
                }
                Ok(result)
            });
        }
        document.check().map_err(|_| tofu::stale())?;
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
    let document = ssh_runner::document().map_err(|e| Failure::new("closed", e))?;
    tauri::async_runtime::spawn_blocking(move || {
        let lock = app.state::<AppLock>();
        let confirmations = app.state::<Confirmations>();
        let pending = unlocked(&lock, |epoch| confirmations.take(confirmation, epoch, Instant::now()))?;
        let _access = restore_access()?;
        let original_home = home()?;
        let checked = tofu::OpenSsh::default().recheck(&original_home, &pending)?;
        document.check().map_err(|_| tofu::stale())?;
        unlocked(&lock, |epoch| confirmations.commit(&original_home, pending, checked, epoch, Instant::now()))
            .map(|path| path.display().to_string())
    })
    .await
    .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[cfg(all(test, unix))]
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

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use crate::platform::windows::file::private_file;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "fernruf-host-win-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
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

    fn output_within(
        mut command: std::process::Command,
        limit: Duration,
    ) -> Option<std::process::Output> {
        use std::process::Stdio;
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + limit;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return child.wait_with_output().ok(),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
    }

    #[test]
    fn save_remove_and_backup_work_on_windows() {
        let f = Fixture::new();
        let config = f.0.join(".ssh/config");
        let saved = save(&f.0, &entry("win-1")).unwrap();
        assert!(saved.backup.is_none());
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "# Fernruf\nHost win-1\n    HostName example.invalid\n    User deploy\n    Port 2222\n"
        );
        // The config satisfies the same SecureFs checks as application data.
        private_file(&config, false).unwrap();

        assert_eq!(save(&f.0, &entry("win-1")).unwrap_err().code, "alias_exists");

        let removed = remove(&f.0, "win-1").unwrap();
        assert!(removed.backup.is_some(), "the previous config is preserved");
        assert!(!fs::read_to_string(&config).unwrap().contains("Host win-1"));
    }

    #[test]
    fn keygen_receives_the_passphrase_over_conpty() {
        let f = Fixture::new();
        let request = NewKey {
            name: "id_ed25519_win".into(),
            comment: "windows bench".into(),
            passphrase: "correct horse battery staple".into(),
            add_to_agent: false,
        };
        let made = generate(&f.0, &request).unwrap();
        assert_eq!(made.path, ".ssh/id_ed25519_win");
        assert!(made.public_key.starts_with("ssh-ed25519 "));
        assert!(!made.agent);

        let key = f.0.join(".ssh/id_ed25519_win");
        private_file(&key, false).unwrap();
        private_file(&f.0.join(".ssh/id_ed25519_win.pub"), false).unwrap();
        let staging: Vec<_> = fs::read_dir(f.0.join(".ssh"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(".fernruf-key-"))
            .collect();
        assert!(staging.is_empty(), "{staging:?}");
        let mut correct = std::process::Command::new(program("ssh-keygen").unwrap());
        correct
            .args(["-y", "-P", &request.passphrase, "-f"])
            .arg(&key);
        let output =
            output_within(correct, Duration::from_secs(10)).expect("ssh-keygen -y finished");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let derived = String::from_utf8_lossy(&output.stdout);
        let prefix = made.public_key.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
        // Windows OpenSSH also prints the comment; the key material is what counts.
        let derived_prefix = derived.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
        assert_eq!(derived_prefix, prefix);

        // A wrong passphrase must not yield the key. Windows ssh-keygen may
        // prompt instead of failing, so bound the run and kill it if it does.
        let mut wrong = std::process::Command::new(program("ssh-keygen").unwrap());
        wrong
            .args(["-y", "-P", "wrong passphrase", "-f"])
            .arg(&key);
        let wrong = output_within(wrong, Duration::from_secs(10));
        assert!(
            wrong.is_none() || !wrong.unwrap().status.success(),
            "a wrong passphrase must not unlock the key"
        );
    }

    #[test]
    fn ssh_dir_rejects_a_junction() {
        let f = Fixture::new();
        let target = f.0.join("real-ssh");
        fs::create_dir_all(&target).unwrap();
        fs::remove_dir_all(f.0.join(".ssh")).unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(f.0.join(".ssh"))
            .arg(&target)
            .status()
            .unwrap();
        assert!(status.success(), "junction created");
        assert_eq!(save(&f.0, &entry("x")).unwrap_err().code, "ssh_dir");
    }

    #[test]
    fn windows_openssh_error_words_are_classified() {
        // Captured from the system OpenSSH client on Windows 11 10.0.26300.
        assert_eq!(
            connection_failure(
                "banner exchange: Connection to UNKNOWN port -1: Connection refused"
            ),
            Some("refused")
        );
        assert_eq!(
            connection_failure("ssh: connect to host 10.255.255.1 port 22: Connection timed out"),
            Some("timeout")
        );
        assert_eq!(
            connection_failure(
                "ssh: Could not resolve hostname no-such-host.invalid: \u{041d}\u{0435} \u{0443}\u{0434}\u{0430}\u{043b}\u{043e}\u{0441}\u{044c} \u{043d}\u{0430}\u{0439}\u{0442}\u{0438} \u{0443}\u{0437}\u{0435}\u{043b}."
            ),
            Some("dns")
        );
        assert_eq!(
            connection_failure(
                "dimadr@127.0.0.1: Permission denied (publickey,password,keyboard-interactive)."
            ),
            Some("auth")
        );
        assert_eq!(
            connection_failure(
                "No ED25519 host key is known for 127.0.0.1 and you have requested strict checking.\r\nHost key verification failed."
            ),
            Some("hostkey")
        );
        // The client prints the Windows known_hosts path with backslashes; only
        // the reason words are read, never the path.
        let changed = "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r\n@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\r\n@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r\nOffending ED25519 key in E:\\Development\\Fernruf\\fr\\kh_changed:1\r\nHost key verification failed.";
        assert_eq!(connection_failure(changed), Some("changed"));
    }

    #[test]
    fn ambiguous_replace_preserves_both_names() {
        let f = Fixture::new();
        let dir = f.0.join(".ssh");
        let config = dir.join("config");
        fs::write(&config, b"old").unwrap();
        let original = read_config(&config).unwrap();
        let staging = write_config_file(&dir, ".new-", b"new", 0o600, "config_write").unwrap();
        let mut saved = PathBuf::new();
        publish_with_replace(&config, &staging, &original, || {}, |dst, _, recovery| {
            fs::write(dst, b"editor")?;
            fs::rename(dst, recovery)?;
            saved = recovery.to_owned();
            Err(io::Error::from_raw_os_error(1177))
        }).unwrap_err();
        assert_eq!(fs::read(saved).unwrap(), b"editor");
        assert_eq!(fs::read(staging).unwrap(), b"new");
    }

    #[test]
    fn reverse_exchange_keeps_a_second_edit() {
        let f = Fixture::new();
        let dir = f.0.join(".ssh");
        let config = dir.join("config");
        fs::write(&config, b"old").unwrap();
        let original = read_config(&config).unwrap();
        let staging = write_config_file(&dir, ".new-", b"new", 0o600, "config_write").unwrap();
        let mut second = PathBuf::new();
        publish_with_replace(&config, &staging, &original, || {}, |dst, src, recovery| {
            fs::write(dst, if second.as_os_str().is_empty() { "first" } else { "second" })?;
            second = recovery.to_owned();
            crate::platform::windows::file::replace_preserving_backup(dst, src, recovery)
        }).unwrap_err();
        assert_eq!(fs::read(config).unwrap(), b"first");
        assert_eq!(fs::read(second).unwrap(), b"second");
    }

    #[test]
    fn config_external_edit_race_is_restored_and_reported() {
        let f = Fixture::new();
        let dir = f.0.join(".ssh");
        let config = dir.join("config");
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
        let external = dir.join("editor");
        fs::write(&external, b"Host edited\n").unwrap();
        let error = publish_config_with_hook(&config, &staging, &original, || {
            fs::remove_file(&config).unwrap();
            fs::rename(&external, &config).unwrap();
        })
        .unwrap_err();
        assert_eq!(error.code, "config_changed");
        assert_eq!(fs::read(&config).unwrap(), b"Host edited\n");
        assert!(!staging.exists());
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".fernruf-config-recovery-")
            })
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn existing_ssh_directory_keeps_its_acl() {
        use crate::platform::windows::file::{create_private_dir, open_directory, verify_private_dir};
        let f = Fixture::new();
        let dir = f.0.join(".ssh");
        // The fixture created `.ssh` with the normal inherited DACL, which is
        // not the protected Fernruf private DACL.
        let before = open_directory(&dir).unwrap();
        assert!(verify_private_dir(&before).is_err());
        drop(before);
        save(&f.0, &entry("plain")).unwrap();
        create_private_dir(&dir).unwrap();
        let after = open_directory(&dir).unwrap();
        assert!(
            verify_private_dir(&after).is_err(),
            "existing .ssh must not be rewritten to the private DACL"
        );
    }

    #[test]
    fn keygen_never_removes_an_occupied_name() {
        let f = Fixture::new();
        let key = f.0.join(".ssh/id_taken");
        fs::write(&key, b"external key").unwrap();
        let request = NewKey {
            name: "id_taken".into(),
            comment: "windows bench".into(),
            passphrase: "correct horse battery staple".into(),
            add_to_agent: false,
        };
        let error = generate(&f.0, &request).unwrap_err();
        assert_eq!(error.code, "key_exists");
        assert_eq!(fs::read(&key).unwrap(), b"external key");
        assert!(!f.0.join(".ssh/id_taken.pub").exists());
    }
}
