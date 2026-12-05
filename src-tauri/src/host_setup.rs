//! Creating an SSH host: a new Ed25519 key, an entry in the user's SSH config and a
//! connection test. Nothing here replaces existing files: keys are only created under
//! fresh names, the config is appended to after a backup, and a server key is written to
//! `known_hosts` only after the user has seen and confirmed its fingerprint.
use crate::{applock::AppLock, local, process_group::kill_owned, ssh_runner};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use tauri::State;

const PROMPT_LIMIT: Duration = Duration::from_secs(30);
const KEY_LIMIT: u64 = 16 * 1024;
const KEY_TYPES: [&str; 4] = ["ssh-ed25519", "ecdsa-sha2-nistp256", "ssh-rsa", "rsa-sha2-512"];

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

#[derive(Debug, Serialize)]
pub struct HostKey {
    pub kind: String,
    pub fingerprint: String,
    /// The exact `known_hosts` line.
    pub line: String,
}

#[derive(Debug, Serialize)]
pub struct TestReport {
    /// `ok`, `hostkey` (unknown server key), `changed` (known key differs),
    /// `auth`, `unreachable` or `error`.
    pub status: String,
    pub detail: Option<String>,
    pub keys: Vec<HostKey>,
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
    crate::backup::candidates(home).map_err(|detail| Failure::new("keys", detail))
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
fn answer_prompts(program: &str, args: &[&str], secret: &str, prompts: usize) -> Result<bool, Failure> {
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
    let created = answer_prompts(
        "/usr/bin/ssh-keygen",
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
        && answer_prompts("/usr/bin/ssh-add", &[&path_text], &request.passphrase, 1).unwrap_or(false);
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
    let (original, mode) = match fs::symlink_metadata(&config) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => (
            fs::read(&config).map_err(|error| Failure::new("config_read", error.to_string()))?,
            metadata.permissions().mode() & 0o777,
        ),
        Ok(_) => return Err(Failure::new("config_symlink", config.display().to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), 0o600),
        Err(error) => return Err(Failure::new("config_read", error.to_string())),
    };
    let mut defined = aliases(home)?;
    defined.extend(String::from_utf8_lossy(&original).lines().flat_map(host_line));
    if defined
        .iter()
        .any(|word| word.eq_ignore_ascii_case(&entry.alias))
    {
        return Err(Failure::new("alias_exists", entry.alias.clone()));
    }

    let mut text = original.clone();
    if !text.is_empty() && !text.ends_with(b"\n") {
        text.push(b'\n');
    }
    if !text.is_empty() {
        text.push(b'\n');
    }
    text.extend_from_slice(block.as_bytes());
    text.push(b'\n');

    let backup = replace_config(&dir, &config, &original, &text, mode)?;

    Ok(SavedHost {
        path: config.display().to_string(),
        backup: backup.map(|path| path.display().to_string()),
        block,
    })
}

// Replaces the configuration file. A copy of the previous configuration stays next to it;
// a reader never sees half a file. Returns the copy.
fn replace_config(
    dir: &Path,
    config: &Path,
    original: &[u8],
    text: &[u8],
    mode: u32,
) -> Result<Option<PathBuf>, Failure> {
    let backup = (!original.is_empty()).then(|| {
        dir.join(format!(
            "config.fernruf-backup-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs())
        ))
    });
    if let Some(backup) = &backup {
        let mut copy = local::private_file(backup, true)
            .map_err(|error| Failure::new("backup", error.to_string()))?;
        copy.write_all(original)
            .map_err(|error| Failure::new("backup", error.to_string()))?;
    }
    let staging = dir.join(format!(".fernruf-config-{}", std::process::id()));
    let written = (|| {
        let mut file = local::private_file(&staging, true)
            .map_err(|error| Failure::new("config_write", error.to_string()))?;
        file.set_permissions(fs::Permissions::from_mode(mode | 0o600))
            .map_err(|error| Failure::new("config_write", error.to_string()))?;
        file.write_all(text)
            .map_err(|error| Failure::new("config_write", error.to_string()))?;
        fs::rename(&staging, config).map_err(|error| Failure::new("config_write", error.to_string()))
    })();
    if written.is_err() {
        let _ = fs::remove_file(&staging);
    }
    written?;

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
    let (original, mode) = match fs::symlink_metadata(&config) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => (
            fs::read(&config).map_err(|error| Failure::new("config_read", error.to_string()))?,
            metadata.permissions().mode() & 0o777,
        ),
        Ok(_) => return Err(Failure::new("config_symlink", config.display().to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), 0o600),
        Err(error) => return Err(Failure::new("config_read", error.to_string())),
    };
    let text = String::from_utf8_lossy(&original).into_owned();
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
    let backup = replace_config(&dir, &config, &original, text.as_bytes(), mode)?;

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

/// A `host keytype base64` line, as `ssh-keyscan` prints it.
fn known_hosts_line(line: &str) -> Option<(String, String)> {
    let mut words = line.split_whitespace();
    let host = words.next()?;
    let kind = words.next()?;
    let key = words.next()?;
    let valid = !host.is_empty()
        && host.len() <= 255
        && host.bytes().all(|b| b.is_ascii_graphic())
        && KEY_TYPES.contains(&kind)
        && (64..=8192).contains(&key.len())
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
        && words.next().is_none();
    valid.then(|| (host.to_string(), kind.to_string()))
}

/// The keys a server presents, with the fingerprints OpenSSH prints for them.
fn server_keys(hostname: &str, port: u16) -> Vec<HostKey> {
    let Ok(scan) = std::process::Command::new("/usr/bin/ssh-keyscan")
        .args(["-T", "5", "-p", &port.to_string()])
        .arg(hostname)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&scan.stdout)
        .lines()
        .filter(|line| known_hosts_line(line).is_some())
        .filter_map(|line| {
            let Ok(printed) = std::process::Command::new("/usr/bin/ssh-keygen")
                .args(["-l", "-f", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .and_then(|mut child| {
                    child
                        .stdin
                        .take()
                        .map(|mut stdin| stdin.write_all(format!("{line}\n").as_bytes()))
                        .unwrap_or(Ok(()))?;
                    child.wait_with_output()
                })
            else {
                return None;
            };
            // `256 SHA256:… host (ED25519)`
            let text = String::from_utf8_lossy(&printed.stdout).into_owned();
            let mut words = text.split_whitespace();
            let _bits = words.next()?;
            let fingerprint = words.next()?;
            let kind = text.rsplit_once('(')?.1.trim_end_matches(')').to_string();
            Some(HostKey {
                kind,
                fingerprint: fingerprint.to_string(),
                line: line.trim_end().to_string(),
            })
        })
        .take(8)
        .collect()
}

fn accept(home: &Path, lines: &[String]) -> Result<PathBuf, Failure> {
    let dir = ssh_dir(home, true)?;
    let path = dir.join("known_hosts");
    let mut checked = Vec::new();
    for line in lines.iter().take(16) {
        let (host, kind) =
            known_hosts_line(line).ok_or_else(|| Failure::new("hostkey", String::new()))?;
        checked.push((host, kind, line.trim_end().to_string()));
    }
    if checked.is_empty() {
        return Err(Failure::new("hostkey", String::new()));
    }
    let mut existing = match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => fs::read_to_string(&path)
            .map_err(|error| Failure::new("known_hosts", error.to_string()))?,
        Ok(_) => return Err(Failure::new("known_hosts", path.display().to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(Failure::new("known_hosts", error.to_string())),
    };
    let write = |file: &mut fs::File, text: &str| {
        file.seek(SeekFrom::End(0))
            .and_then(|_| file.write_all(text.as_bytes()))
            .map_err(|error| Failure::new("known_hosts", error.to_string()))
    };
    let mut file = local::private_file(&path, true)
        .map_err(|error| Failure::new("known_hosts", error.to_string()))?;
    for (host, kind, line) in checked {
        // The same host and key type is never listed twice.
        let listed = existing.lines().any(|old| {
            let mut words = old.split_whitespace();
            words.next() == Some(host.as_str()) && words.next() == Some(kind.as_str())
        });
        if listed {
            continue;
        }
        if !existing.is_empty() && !existing.ends_with('\n') {
            write(&mut file, "\n")?;
            existing.push('\n');
        }
        write(&mut file, &format!("{line}\n"))?;
        existing.push_str(&line);
        existing.push('\n');
    }
    file.flush()
        .map_err(|error| Failure::new("known_hosts", error.to_string()))?;
    Ok(path)
}

fn test(alias: &str) -> Result<TestReport, Failure> {
    if !ssh_runner::valid_alias(alias) {
        return Err(Failure::new("alias", alias.to_string()));
    }
    let mut command = tokio::process::Command::new("/usr/bin/ssh");
    command.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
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
        "ControlMaster=no",
        "-o",
        "LogLevel=ERROR",
        alias,
        "true",
    ]);
    // The test never forwards anything and never prompts: it cannot touch the user's ports.
    let output = tauri::async_runtime::block_on(ssh_runner::bounded(command, Duration::from_secs(25)));
    let stderr = output
        .as_ref()
        .map(|output| String::from_utf8_lossy(&output.stderr).into_owned())
        .unwrap_or_default();
    if let Ok(output) = &output {
        if output.status.success() {
            return Ok(TestReport {
                status: "ok".into(),
                detail: None,
                keys: Vec::new(),
            });
        }
    }
    let status = match &output {
        Ok(_) => classify(&stderr).to_string(),
        Err(detail) if detail.contains("timed out") => "unreachable".into(),
        Err(_) => "error".into(),
    };
    let keys = if status == "hostkey" {
        crate::ssh_config::details(alias)
            .ok()
            .map(|details| server_keys(&details.hostname, details.port.unwrap_or(22)))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    // The changed-key banner hides the reason: show the line that names it.
    let detail = match &output {
        Ok(_) if status == "changed" => stderr
            .lines()
            .map(str::trim)
            .find(|line| line.contains("has changed"))
            .map(String::from)
            .or_else(|| first_message(&stderr)),
        Ok(_) => first_message(&stderr),
        Err(detail) => Some(detail.clone()),
    };
    Ok(TestReport {
        status,
        detail,
        keys,
    })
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

#[tauri::command]
pub async fn ssh_host_test(lock: State<'_, AppLock>, alias: String) -> Result<TestReport, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(move || test(&alias))
        .await
        .map_err(|error| Failure::new("internal", error.to_string()))?
}

#[tauri::command]
pub async fn ssh_host_accept(lock: State<'_, AppLock>, lines: Vec<String>) -> Result<String, Failure> {
    lock.guard(std::time::Instant::now())
        .map_err(|detail| Failure::new("locked", detail))?;
    tauri::async_runtime::spawn_blocking(move || {
        home()
            .and_then(|home| accept(&home, &lines))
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
    fn server_keys_are_accepted_only_in_known_hosts_format_and_listed_once() {
        let line = "[db.invalid]:2222 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExampleExampleExampleExample";
        assert!(known_hosts_line(line).is_some());
        for bad in [
            "",
            "db.invalid madeupkey AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExampleExampleExampleExample",
            "db.invalid ssh-ed25519 short",
            "db.invalid ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExampleExampleExampleExample extra",
            "db.invalid ssh-rsa AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExampleExampleExampleExample; rm -rf /",
        ] {
            assert!(known_hosts_line(bad).is_none(), "{bad}");
        }
        let f = Fixture::new();
        let path = accept(&f.0, &[line.into()]).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{line}\n"));
        accept(&f.0, &[line.into()]).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{line}\n"));
        fs::write(&path, "other.invalid ssh-rsa AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExampleExampleExampleExample").unwrap();
        accept(&f.0, &[line.into()]).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.lines().count() == 2 && text.ends_with('\n'));
        assert_eq!(accept(&f.0, &["garbage".into()]).unwrap_err().code, "hostkey");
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
