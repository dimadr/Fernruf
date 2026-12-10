//! Creating an SSH host: a new Ed25519 key, an entry in the user's SSH config and a
//! connection test. Nothing here replaces existing files: keys are only created under
//! fresh names, the config is appended to after a backup, and a server key is written to
//! `known_hosts` only after the user has seen and confirmed its fingerprint.
use crate::{
    applock::AppLock, local, platform::openssh::program, process_group::kill_owned, ssh_runner,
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
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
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

#[derive(Clone, Debug, Deserialize)]
pub struct HostEntry {
    pub alias: String,
    pub hostname: String,
    pub user: Option<String>,
    pub port: u16,
    /// One of the listed keys, in the `.ssh/name` form. `None` leaves the choice to SSH and the agent.
    pub identity: Option<String>,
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
        Ok(false) => {
            create_private_dir(&dir).map_err(|error| Failure::new("ssh_dir", error.to_string()))?;
            Ok(dir)
        }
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
    crate::backup::candidates(home).map_err(|detail| Failure::new("keys", detail))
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
    // The Windows ssh-agent service stays stopped and disabled in this stage.
    false
}

#[cfg(unix)]
fn agent_available() -> bool {
    let Some(socket) = std::env::var_os("SSH_AUTH_SOCK") else {
        return false;
    };
    let mut command = tokio::process::Command::new(program("ssh-add"));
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
) -> Result<bool, Failure> {
    use crate::platform::windows::conpty::{ConPty, ReadOutcome, SpawnRequest};

    let pty = ConPty::spawn(&SpawnRequest {
        program: program.to_path_buf(),
        arguments: args.iter().map(|arg| (*arg).to_string()).collect(),
        cwd: None,
        environment: Vec::new(),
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
    if path.try_exists().unwrap_or(true) || public.try_exists().unwrap_or(true) {
        return Err(Failure::new("key_exists", request.name.clone()));
    }
    let comment = if request.comment.trim().is_empty() {
        format!("{}@fernruf", request.name)
    } else {
        request.comment.trim().to_string()
    };
    let path_text = path.display().to_string();
    let keygen = program("ssh-keygen");
    let created = answer_prompts(
        &keygen,
        &["-q", "-t", "ed25519", "-f", &path_text, "-C", &comment],
        &request.passphrase,
        2,
    )?;
    if !created {
        // Nothing is left behind under a name the user may retry with.
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&public);
        return Err(Failure::new("keygen", String::new()));
    }
    let public_key = read_small(&public)?.trim_end().to_string();

    // Adding to the agent is a convenience: a refusal must not undo the generated key.
    let agent = request.add_to_agent
        && std::env::var_os("SSH_AUTH_SOCK").is_some()
        && answer_prompts(
            &program("ssh-add"),
            &[&path_text],
            &request.passphrase,
            1,
        )
        .unwrap_or(false);
    Ok(GeneratedKey {
        path: format!(".ssh/{}", request.name),
        public_key,
        agent,
    })
}

fn public_key(home: &Path, path: &str) -> Result<String, Failure> {
    let name = path.strip_prefix(".ssh/").unwrap_or_default();
    if !valid_key_name(name) {
        return Err(Failure::new("key_name", path.to_string()));
    }
    Ok(read_small(&ssh_dir(home, false)?.join(format!("{name}.pub")))?
        .trim_end()
        .to_string())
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
    let mut lines = vec![format!("# Fernruf\nHost {}", entry.alias)];
    lines.push(format!("    HostName {}", entry.hostname));
    if let Some(user) = &entry.user {
        lines.push(format!("    User {user}"));
    }
    if entry.port != 22 {
        lines.push(format!("    Port {}", entry.port));
    }
    if let Some(identity) = &entry.identity {
        if !listed_keys(home)?
            .iter()
            .any(|key| &key.path == identity)
        {
            return Err(Failure::new("identity", identity.clone()));
        }
        lines.push(format!("    IdentityFile ~/{identity}"));
        lines.push("    IdentitiesOnly yes".to_string());
    }
    Ok(lines.join("\n"))
}

fn host_line(line: &str) -> Vec<String> {
    line.trim_start()
        .strip_prefix("Host")
        .filter(|rest| rest.starts_with([' ', '\t']))
        .map(|rest| rest.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Every word of every `Host` line the user's configuration defines.
fn aliases(home: &Path) -> Result<Vec<String>, Failure> {
    let files =
        crate::ssh_config::config_files(home).map_err(|detail| Failure::new("config_read", detail))?;
    let mut result = Vec::new();
    for file in files {
        for line in read_small(&file)?.lines() {
            result.extend(host_line(line));
        }
    }
    Ok(result)
}

fn save(home: &Path, entry: &HostEntry) -> Result<SavedHost, Failure> {
    let block = block(entry, home)?;
    let dir = ssh_dir(home, false)?;
    let config = dir.join("config");
    let original = read_config(&config)?;
    let mut defined = aliases(home)?;
    defined.extend(
        String::from_utf8_lossy(&original.bytes)
            .lines()
            .flat_map(host_line),
    );
    if defined
        .iter()
        .any(|word| word.eq_ignore_ascii_case(&entry.alias))
    {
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

    let backup = replace_config(&dir, &config, &original, &text)?;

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
    #[cfg(windows)]
    {
        crate::platform::windows::file::replace_file(staging, config)
            .map_err(|error| Failure::new("config_write", error.to_string()))
    }
    #[cfg(unix)]
    {
        fs::rename(staging, config)
            .map_err(|error| Failure::new("config_write", error.to_string()))
    }
}

// Returns an independent copy of the previous config. The stable guard
// serializes Fernruf writers across renames and across application instances.
fn replace_config(
    dir: &Path,
    config: &Path,
    original: &ConfigSnapshot,
    text: &[u8],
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
    let result = (|| {
        if !original.bytes.is_empty() {
            backup = Some(write_config_file(
                dir,
                "config.fernruf-backup-",
                &original.bytes,
                0o600,
                "backup",
            )?);
        }
        publish_config(config, &staging, original)
    })();
    let _ = fs::remove_file(staging);
    if result.is_err() {
        if let Some(copy) = &backup {
            let _ = fs::remove_file(copy);
        }
    }
    result?;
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
    let text = String::from_utf8_lossy(&original.bytes).into_owned();
    let lines: Vec<&str> = text.lines().collect();
    // A block runs from its `Host` line up to the next `Host` or `Match` line.
    let starts_block = |line: &str| {
        let trimmed = line.trim_start();
        !host_line(line).is_empty() || trimmed.starts_with("Match ") || trimmed.starts_with("Match\t")
    };
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut current: Option<(usize, bool)> = None;
    for (index, line) in lines.iter().enumerate() {
        if !starts_block(line) {
            continue;
        }
        if let Some((start, mine)) = current.take() {
            if mine {
                ranges.push((start, index));
            }
        }
        let words = host_line(line);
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
    let block = lines[start..block_end].join("\n");
    let mut kept: Vec<&str> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let blank = line.trim().is_empty();
        let previous_blank = kept.is_empty() || kept.last().is_some_and(|last| last.trim().is_empty());
        if (start..end).contains(&index) || (blank && previous_blank) {
            continue;
        }
        kept.push(line);
    }
    while kept.last().is_some_and(|last| last.trim().is_empty()) {
        kept.pop();
    }
    let mut text = kept.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    let backup = replace_config(&dir, &config, &original, text.as_bytes())?;

    Ok(SavedHost {
        path: config.display().to_string(),
        backup: backup.map(|path| path.display().to_string()),
        block,
    })
}

fn classify(stderr: &str) -> &'static str {
    let lower = stderr.to_ascii_lowercase();
    // A changed key of a known server is not an unknown server: the interface refuses
    // the connection and never offers the fingerprint confirmation.
    if lower.contains("remote host identification has changed")
        || (lower.contains("offending") && lower.contains("key in"))
        || (lower.contains("host key for") && lower.contains("has changed"))
    {
        "changed"
    } else if lower.contains("host key verification failed")
        || lower.contains("host key is known")
    {
        "hostkey"
    } else if lower.contains("permission denied") || lower.contains("authentication failed") {
        "auth"
    } else if [
        "connection refused",
        "connection timed out",
        "connection closed",
        "could not resolve hostname",
        "no route to host",
        "network is unreachable",
        "operation timed out",
        "timed out",
    ]
    .iter()
    .any(|reason| lower.contains(reason))
    {
        "unreachable"
    } else {
        "error"
    }
}

fn first_message(stderr: &str) -> Option<String> {
    stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(240).collect())
}

/// Private keys OpenSSH would use, the local agent and the local user name.
#[tauri::command]
pub async fn ssh_keys(lock: State<'_, AppLock>) -> Result<Keys, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(|| home().and_then(|home| keys(&home)))
        .await
        .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[tauri::command]
pub async fn ssh_key_generate(lock: State<'_, AppLock>, request: NewKey) -> Result<GeneratedKey, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(move || home().and_then(|home| generate(&home, &request)))
        .await
        .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[tauri::command]
pub async fn ssh_public_key(lock: State<'_, AppLock>, path: String) -> Result<String, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(move || home().and_then(|home| public_key(&home, &path)))
        .await
        .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[tauri::command]
pub async fn ssh_host_preview(lock: State<'_, AppLock>, entry: HostEntry) -> Result<String, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(move || home().and_then(|home| block(&entry, &home)))
        .await
        .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[tauri::command]
pub async fn ssh_host_save(lock: State<'_, AppLock>, entry: HostEntry) -> Result<SavedHost, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(move || home().and_then(|home| save(&home, &entry)))
        .await
        .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[tauri::command]
pub async fn ssh_host_remove(lock: State<'_, AppLock>, alias: String) -> Result<SavedHost, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(move || home().and_then(|home| remove(&home, &alias)))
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
    tauri::async_runtime::spawn_blocking(move || {
        let lock = app.state::<AppLock>();
        let epoch = unlocked(&lock, Ok)?;
        let ssh = tofu::OpenSsh::default();
        let checked = ssh.verify(&home()?, &alias)?;
        let report = unlocked(&lock, |current| {
            if current != epoch {
                return Err(tofu::stale());
            }
            app.state::<Confirmations>().report(checked, epoch, Instant::now())
        })?;
        if report.status == "ok" && verify_only != Some(true) {
            let result = ssh.test_connection(&alias)?;
            return unlocked(&lock, |current| {
                if current != epoch {
                    return Err(tofu::stale());
                }
                Ok(result)
            });
        }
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
    tauri::async_runtime::spawn_blocking(move || {
        let lock = app.state::<AppLock>();
        let confirmations = app.state::<Confirmations>();
        let pending = unlocked(&lock, |epoch| confirmations.take(confirmation, epoch, Instant::now()))?;
        let original_home = home()?;
        let checked = tofu::OpenSsh::default().recheck(&original_home, &pending)?;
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
    fn a_missing_config_is_created_and_a_symlinked_one_is_refused() {
        let f = Fixture::new();
        let config = f.0.join(".ssh/config");
        let saved = save(&f.0, &HostEntry { user: None, port: 22, ..entry("plain") }).unwrap();
        assert!(saved.backup.is_none());
        assert_eq!(fs::read_to_string(&config).unwrap(), "# Fernruf\nHost plain\n    HostName example.invalid\n");
        assert_eq!(mode(&config), 0o600);

        let other = Fixture::new();
        std::os::unix::fs::symlink(&config, other.0.join(".ssh/config")).unwrap();
        assert_eq!(save(&other.0, &entry("x")).unwrap_err().code, "config_symlink");
    }

    #[test]
    fn openssh_failures_are_classified_for_the_interface() {
        assert_eq!(classify("ssh: connect to host db port 22: Connection refused"), "unreachable");
        assert_eq!(classify("ssh: Could not resolve hostname db: nodename nor servname"), "unreachable");
        assert_eq!(classify("deploy@db: Permission denied (publickey)."), "auth");
        assert_eq!(classify("Host key verification failed."), "hostkey");
        // Слова лабораторного sshd (порт 2299): неизвестный сервер и изменившийся ключ.
        assert_eq!(classify("No ED25519 host key is known for [db]:2299 and you have requested strict checking.\nHost key verification failed."), "hostkey");
        assert_eq!(classify("@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\nOffending ED25519 key in /Users/a/.ssh/known_hosts:1\nHost key for [db]:2299 has changed and you have requested strict checking.\nHost key verification failed."), "changed");
        assert_eq!(classify("something else"), "error");
        assert_eq!(first_message("\n  ssh: exit status 2  \n").as_deref(), Some("ssh: exit status 2"));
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
        assert!(made.public_key.starts_with("ssh-ed25519 ") && made.public_key.ends_with(" id_ed25519_lab@fernruf"));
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
        assert!(empty.public_key.starts_with("ssh-ed25519 ") && empty.public_key.ends_with(" plain key"));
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
        let mut correct = std::process::Command::new(program("ssh-keygen"));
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
        let mut wrong = std::process::Command::new(program("ssh-keygen"));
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
}
