use crate::ssh_runner::valid_alias;
use glob::{MatchOptions, Pattern};
use std::{
    collections::BTreeSet,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};
use serde::Serialize;
use tauri::State;
use std::time::Instant;

const MAX_FILES: usize = 256;
const FILE_BYTES: usize = 1024 * 1024;
const TOTAL_BYTES: usize = 4 * FILE_BYTES;
const MAX_ENTRIES: usize = 4096;

pub(crate) fn directive(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let end = line.find(|c: char| c.is_ascii_whitespace() || c == '=').unwrap_or(line.len());
    let key = &line[..end];
    let value = line[end..].trim_start();
    Some((key, value.strip_prefix('=').unwrap_or(value).trim_start()))
}

#[derive(Default)]
struct Import {
    revision: DefaultHasher,
    files: usize,
    bytes: usize,
    entries: usize,
    candidates: BTreeSet<String>,
    stack: Vec<PathBuf>,
}

enum Rule {
    Host(Vec<String>),
    Match(Vec<String>),
    HostName(String),
    Include(Vec<Rule>),
    UnresolvedInclude,
}

impl Import {
    fn entry(&mut self) -> Result<(), String> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err("SSH Include traversal limit exceeded".into());
        }
        Ok(())
    }

    fn paths(&mut self, pattern: &Path) -> Result<Vec<PathBuf>, String> {
        let mut paths = vec![PathBuf::new()];
        for component in pattern.components() {
            let Component::Normal(part) = component else {
                for p in &mut paths {
                    p.push(component);
                }
                continue;
            };
            let part = part.to_str().ok_or("Invalid Include path")?;
            if !part.contains(['*', '?', '[']) {
                for p in &mut paths {
                    self.entry()?;
                    p.push(part);
                }
                continue;
            }
            let matcher = Pattern::new(part).map_err(|e| e.to_string())?;
            let options = MatchOptions {
                require_literal_leading_dot: true,
                ..MatchOptions::new()
            };
            let mut next = Vec::new();
            for dir in paths {
                let entries = match fs::read_dir(&dir) {
                    Ok(entries) => entries,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                        ) =>
                    {
                        continue;
                    }
                    Err(e) => return Err(e.to_string()),
                };
                for entry in entries {
                    self.entry()?;
                    let entry = entry.map_err(|e| e.to_string())?;
                    if entry
                        .file_name()
                        .to_str()
                        .is_some_and(|s| matcher.matches_with(s, options))
                    {
                        if next.len() >= MAX_FILES {
                            return Err("SSH Include match limit exceeded".into());
                        }
                        next.push(entry.path());
                    }
                }
            }
            paths = next;
        }
        paths.sort();
        Ok(paths)
    }

    fn load(&mut self, file: &Path, home: &Path) -> Result<Vec<Rule>, String> {
        if self.stack.len() > 16 || self.files >= MAX_FILES {
            return Err("SSH Include file/depth limit exceeded".into());
        }
        let path = fs::canonicalize(file).map_err(|e| e.to_string())?;
        if self.stack.contains(&path) {
            return Err("Recursive SSH Include".into());
        }
        let mut open = fs::OpenOptions::new();
        open.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.custom_flags(nix::libc::O_NONBLOCK);
        }
        let input = open.open(&path).map_err(|e| e.to_string())?;
        if !input.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err("SSH config must be a regular file".into());
        }
        self.files += 1;
        let limit = FILE_BYTES.min(TOTAL_BYTES - self.bytes);
        let mut text = String::new();
        input
            .take(limit as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        if text.len() > limit {
            return Err("SSH config byte limit exceeded".into());
        }
        path.hash(&mut self.revision);
        text.hash(&mut self.revision);
        self.bytes += text.len();
        self.stack.push(path);
        let mut rules = Vec::new();
        let mut dynamic = false;
        for line in text.lines().map(str::trim) {
            let Some((key, rest)) = directive(line) else {
                continue;
            };
            let key = key.to_ascii_lowercase();
            if !matches!(key.as_str(), "host" | "hostname" | "include" | "match") {
                continue;
            }
            // OpenSSH on Windows accepts native separators in paths; the config
            // parser must not treat them as shell escapes.
            #[cfg(windows)]
            let rest = rest.replace('\\', "/");
            #[cfg(windows)]
            let rest = rest.as_str();
            let mut words = shell_words::split(rest).map_err(|e| e.to_string())?;
            if words.len() > 256 || words.iter().any(|w| w.len() > 4096) {
                return Err("SSH config directive limit exceeded".into());
            }
            match key.as_str() {
                "host" => {
                    dynamic = false;
                    for word in words.iter().filter(|s| valid_alias(s)) {
                        self.candidates.insert(word.clone());
                        if self.candidates.len() > 2048 {
                            return Err("SSH alias limit exceeded".into());
                        }
                    }
                    rules.push(Rule::Host(words));
                }
                "match" => {
                    for criterion in words.iter_mut().step_by(2) {
                        criterion.make_ascii_lowercase();
                    }
                    dynamic = !known_match(&words);
                    rules.push(Rule::Match(words));
                }
                "hostname" if words.len() == 1 => rules.push(Rule::HostName(words[0].clone())),
                "include" if dynamic => rules.push(Rule::UnresolvedInclude),
                "include" => {
                    for word in words {
                        if word.contains(['%', '$'])
                            || (word.starts_with('~') && !word.starts_with("~/"))
                        {
                            rules.push(Rule::UnresolvedInclude);
                            continue;
                        }
                        let pattern = if let Some(rest) = word.strip_prefix("~/") {
                            home.join(rest)
                        } else {
                            home.join(".ssh").join(word)
                        };
                        for path in self.paths(&pattern)? {
                            if path.is_file() {
                                rules.push(Rule::Include(self.load(&path, home)?));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        self.stack.pop();
        Ok(rules)
    }
}

// OpenSSH host patterns use only '*' and '?'. A negated match always wins.
fn matches_patterns<'a>(words: impl Iterator<Item = &'a str>, name: &str) -> bool {
    let mut positive = false;
    for word in words {
        let pattern = word.strip_prefix('!').unwrap_or(word);
        if wildcard(pattern.as_bytes(), name.as_bytes()) {
            if word.starts_with('!') {
                return false;
            }
            positive = true;
        }
    }
    positive
}

fn wildcard(pattern: &[u8], name: &[u8]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star = None;
    while n < name.len() {
        match pattern.get(p) {
            Some(b'*') => {
                p += 1;
                star = Some((p, n));
            }
            Some(c) if *c == b'?' || c.eq_ignore_ascii_case(&name[n]) => {
                p += 1;
                n += 1;
            }
            _ => match star {
                Some((resume, start)) => {
                    n = start + 1;
                    p = resume;
                    star = Some((p, n));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|b| *b == b'*')
}

fn known_match(words: &[String]) -> bool {
    words == ["all"]
        || (!words.is_empty()
            && words.len() % 2 == 0
            && words
                .chunks_exact(2)
                .all(|w| matches!(w[0].trim_start_matches('!'), "host" | "originalhost")))
}

fn condition(words: &[String], alias: &str, hostname: Option<&str>) -> Option<bool> {
    if words == ["all"] {
        return Some(true);
    }
    if !known_match(words) {
        return None;
    }
    for w in words.chunks_exact(2) {
        let name = if w[0].ends_with("originalhost") {
            alias
        } else {
            hostname?
        };
        if matches_patterns(w[1].split(','), name) == w[0].starts_with('!') {
            return Some(false);
        }
    }
    Some(true)
}

struct Candidate<'a> {
    alias: &'a str,
    // Outer None means no HostName yet, inner None means a dynamic value.
    hostname: Option<Option<String>>,
    found: bool,
}
impl Candidate<'_> {
    fn visit(
        &mut self,
        rules: &[Rule],
        inherited: Option<bool>,
        work: &mut usize,
    ) -> Result<(), String> {
        let mut active = inherited;
        for rule in rules {
            let cost = match rule {
                Rule::Host(w) | Rule::Match(w) => 1 + w.len(),
                _ => 1,
            };
            *work = work
                .checked_sub(cost)
                .ok_or("SSH import evaluation limit exceeded")?;
            match rule {
                Rule::Host(words) => {
                    active = inherited.map(|v| {
                        v && matches_patterns(words.iter().map(String::as_str), self.alias)
                    });
                    if active == Some(true)
                        && words.iter().any(|w| w.eq_ignore_ascii_case(self.alias))
                    {
                        self.found = true;
                        return Ok(());
                    }
                }
                Rule::Match(words) => {
                    let name = self
                        .hostname
                        .as_ref()
                        .map_or(Some(self.alias), |h| h.as_deref());
                    active = inherited.and_then(|_| condition(words, self.alias, name));
                }
                Rule::HostName(name) if active != Some(false) && self.hostname.is_none() => {
                    let name = name.replace("%h", self.alias);
                    self.hostname =
                        Some((active == Some(true) && !name.contains('%')).then_some(name));
                }
                Rule::UnresolvedInclude if active != Some(false) && self.hostname.is_none() => {
                    self.hostname = Some(None)
                }
                Rule::Include(inner) if active != Some(false) => {
                    self.visit(inner, active, work)?;
                    if self.found {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

// Host literals discovered during the bounded Include traversal, even when
// the enclosing condition keeps a stanza out of the dashboard.
pub(crate) fn defined_aliases(home: &Path) -> Result<BTreeSet<String>, String> {
    let config = home.join(".ssh/config");
    let mut import = Import::default();
    if config.try_exists().map_err(|e| e.to_string())? {
        import.load(&config, home)?;
    }
    Ok(import.candidates)
}

#[derive(Debug, Serialize)]
pub struct Inventory {
    aliases: Vec<String>,
    revision: String,
}

fn inventory(home: &Path) -> Result<Inventory, String> {
    let config = home.join(".ssh/config");
    if !config.try_exists().map_err(|e| e.to_string())? {
        return Ok(Inventory { aliases: Vec::new(), revision: String::new() });
    }
    let mut import = Import::default();
    let rules = import.load(&config, home)?;
    let mut work = 2_000_000;
    let mut result = Vec::new();
    for alias in import.candidates {
        let mut candidate = Candidate {
            alias: &alias,
            hostname: None,
            found: false,
        };
        candidate.visit(&rules, Some(true), &mut work)?;
        if candidate.found {
            result.push(alias);
        }
    }
    Ok(Inventory { aliases: result, revision: import.revision.finish().to_string() })
}

// A syntactically valid alias alone is insufficient: OpenSSH also accepts bare DNS names.
pub(crate) fn require_configured_in(home: &Path, config: &Path, alias: &str) -> Result<(), String> {
    if !valid_alias(alias) {
        return Err("Invalid SSH alias".into());
    }
    let mut import = Import::default();
    let rules = import.load(config, home)?;
    if import.candidates.contains(alias) {
        let mut candidate = Candidate { alias, hostname: None, found: false };
        let mut work = 2_000_000;
        candidate.visit(&rules, Some(true), &mut work)?;
        if candidate.found {
            return Ok(());
        }
    }
    Err("SSH alias missing from config".into())
}

pub(crate) fn require_configured(alias: &str) -> Result<(), String> {
    let home = crate::platform::paths::home_dir()?;
    require_configured_in(&home, &home.join(".ssh/config"), alias)
}

#[tauri::command]
pub async fn ssh_aliases(lock: State<'_, crate::applock::AppLock>) -> Result<Inventory, String> {
    lock.guard(std::time::Instant::now())?;
    tauri::async_runtime::spawn_blocking(|| {
        let _access = crate::backup::transaction::access()?;
        inventory(&crate::platform::paths::home_dir()?)
    })
    .await
    .map_err(|e| e.to_string())?
}

// --- Effective configuration (`ssh -G`) ------------------------------------------------

/// Effective OpenSSH values for one alias, as `ssh -G` reports them.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HostDetails {
    pub alias: String,
    pub hostname: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    /// Forwarding lines exactly as `ssh -G` prints them: `localforward`, `dynamicforward`, `remoteforward`.
    pub forwardings: Vec<String>,
    /// Only a typed password can authenticate this entry, so no background command can.
    pub password: bool,
}

const DETAILS_LIMIT: usize = 512;

fn parse_details(alias: &str, output: &str) -> HostDetails {
    let mut details = HostDetails {
        alias: alias.to_owned(),
        hostname: String::new(),
        port: None,
        user: None,
        forwardings: Vec::new(),
        password: false,
    };
    for line in output.lines().take(4096) {
        let Some((key, value)) = line.split_once(' ') else { continue };
        let value = value.trim();
        match key {
            "hostname" => details.hostname = value.chars().take(255).collect(),
            "port" => details.port = value.parse().ok(),
            "user" => details.user = Some(value.chars().take(128).collect()),
            "preferredauthentications" => {
                details.password = crate::host_setup::interactive_only(value)
            }
            "localforward" | "dynamicforward" | "remoteforward" => {
                if details.forwardings.len() < 64 {
                    details.forwardings.push(line.chars().take(512).collect());
                }
            }
            _ => {}
        }
    }
    details
}

/// `ssh -G` prints the effective configuration without connecting.
fn details(document: &crate::ssh_runner::Document, alias: &str) -> Result<HostDetails, String> {
    document.check()?;
    if !valid_alias(alias) {
        return Err("Invalid SSH alias".into());
    }
    let program = crate::platform::openssh::program("ssh")?;
    #[cfg(windows)]
    let output = {
        let mut command = tokio::process::Command::new(program);
        command.args(["-G", "-T", alias]);
        tauri::async_runtime::block_on(crate::ssh_runner::config_in(document, command))?
    };
    #[cfg(not(windows))]
    let output = std::process::Command::new(program)
        .args(["-G", "-T", alias])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output().map_err(|e| e.to_string())?;
    document.check()?;
    if !output.status.success() {
        return Err("Не удалось прочитать настройки SSH".into());
    }
    let text: String = String::from_utf8_lossy(&output.stdout).chars().take(256 * 1024).collect();
    Ok(parse_details(alias, &text))
}

/// Local listen ports of `ssh -G` forwarding lines: `localforward` and `dynamicforward`
/// listen here; `remoteforward` listens on the server and is skipped.
pub(crate) fn local_ports(forwardings: &[String]) -> Vec<(String, u16)> {
    let mut ports = Vec::new();
    for line in forwardings {
        let mut words = line.split_whitespace();
        let listen = match words.next() {
            Some("localforward") | Some("dynamicforward") => words.next(),
            _ => None,
        };
        let Some(listen) = listen else { continue };
        // `[host]:port`, `host:port` or a bare port.
        let (host, port) = match listen.rsplit_once(':') {
            Some((host, port)) => (host.trim_matches(['[', ']']), port),
            None => ("127.0.0.1", listen),
        };
        let Ok(port) = port.parse::<u16>() else { continue };
        // Empty, wildcard and localhost binds all mean the loopback interface.
        let host = if host.is_empty() || host == "*" || host.eq_ignore_ascii_case("localhost") {
            "127.0.0.1"
        } else {
            host
        };
        ports.push((host.to_owned(), port));
    }
    ports
}

/// A port is busy when something already listens on it. Binding a listener is the only
/// honest test: it catches other Fernruf tabs and any unrelated process alike.
pub(crate) fn busy_ports(ports: &[(String, u16)]) -> Vec<(String, u16)> {
    ports
        .iter()
        .filter(|(host, port)| std::net::TcpListener::bind((host.as_str(), *port)).is_err())
        .cloned()
        .collect()
}

/// A local forwarding cannot start because something already listens on its port.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ForwardingConflict {
    /// The forwarding exactly as `ssh -G` reports it.
    pub rule: String,
    pub bind: String,
    pub port: u16,
}

pub(crate) fn forwarding_conflicts(details: &HostDetails) -> Vec<ForwardingConflict> {
    let busy = busy_ports(&local_ports(&details.forwardings));
    let mut conflicts = Vec::new();
    for rule in &details.forwardings {
        let ports = local_ports(std::slice::from_ref(rule));
        let Some((bind, port)) = ports.first() else { continue };
        if busy.contains(&(bind.clone(), *port)) {
            conflicts.push(ForwardingConflict { rule: rule.clone(), bind: bind.clone(), port: *port });
        }
    }
    conflicts
}

/// Forwardings of `alias` whose local port is already taken. The session still opens:
/// OpenSSH reports the failed forwarding in the terminal and keeps the shell.
#[tauri::command]
pub async fn terminal_forwardings(
    lock: State<'_, crate::applock::AppLock>,
    alias: String,
) -> Result<Vec<ForwardingConflict>, String> {
    lock.guard(Instant::now())?;
    let document = crate::ssh_runner::document()?;
    // `ssh -G` and the test binds run off the UI thread: a conflict can only be
    // reported, never felt as a frozen window.
    tauri::async_runtime::spawn_blocking(move || {
        let _access = crate::backup::transaction::access()?;
        Ok::<_, String>(forwarding_conflicts(&details(&document, &alias)?))
    })
        .await
        .map_err(|e| e.to_string())?
}

/// Effective host details for many aliases (search). An unreadable alias never hides
/// the others: it simply gets no entry.
#[tauri::command]
pub async fn ssh_host_details(
    lock: State<'_, crate::applock::AppLock>,
    aliases: Vec<String>,
) -> Result<Vec<HostDetails>, String> {
    lock.guard(std::time::Instant::now())?;
    if aliases.len() > DETAILS_LIMIT {
        return Err("Слишком много серверов".into());
    }
    let document = crate::ssh_runner::document()?;
    let access = std::sync::Arc::new(crate::backup::transaction::access()?);
    let mut unique = aliases;
    unique.sort();
    unique.dedup();
    let mut result = Vec::with_capacity(unique.len());
    for alias in unique.into_iter().filter(|alias| valid_alias(alias)) {
        document.check()?;
        lock.guard(Instant::now())?;
        let current = document.clone();
        let lease = access.clone();
        if let Ok(Ok(details)) = tauri::async_runtime::spawn_blocking(move || {
            let _lease = lease;
            details(&current, &alias)
        }).await {
            result.push(details);
        }
    }
    document.check()?;
    lock.guard(Instant::now())?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "ssh-manager-config-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join(".ssh")).unwrap();
            Self(root)
        }
        fn put(&self, name: &str, text: &str) {
            fs::write(self.0.join(".ssh").join(name), text).unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn new_connections_follow_the_current_include_and_refuse_removed_hosts() {
        let f = Fixture::new();
        let config = f.0.join(".ssh/config");
        let included = f.0.join(".ssh/sites");
        f.put("config", &format!("Include {}\nHost *\n  ConnectTimeout 2\n", included.display()));
        let mut last_revision = String::new();
        for (address, port, identity, trust) in [
            ("first.invalid", 2201, "key-one", "trust-one"),
            ("second.invalid", 2202, "key-two", "trust-two"),
        ] {
            f.put("sites", &format!("Host lab\n HostName {address}\n Port {port}\n IdentityFile {}\n UserKnownHostsFile {}\n",
                f.0.join(identity).display(), f.0.join(trust).display()));
            let current = inventory(&f.0).unwrap();
            assert_eq!(current.aliases, ["lab"]);
            assert_ne!(current.revision, last_revision);
            last_revision = current.revision;
            require_configured_in(&f.0, &config, "lab").unwrap();
            #[cfg(unix)]
            {
                let output = std::process::Command::new("/usr/bin/ssh")
                    .args(["-G", "-F"]).arg(&config).args(["--", "lab"]).output().unwrap();
                assert!(output.status.success());
                let text = String::from_utf8(output.stdout).unwrap();
                for expected in [format!("hostname {address}"), format!("port {port}"),
                    format!("identityfile {}", f.0.join(identity).display()),
                    format!("userknownhostsfile {}", f.0.join(trust).display())] {
                    assert!(text.lines().any(|line| line == expected));
                }
            }
        }
        f.put("sites", "Host other\n");
        assert!(require_configured_in(&f.0, &config, "lab").is_err());
        assert_eq!(inventory(&f.0).unwrap().aliases, ["other"]);
    }

    #[test]
    fn effective_details_and_forwarding_ports_follow_ssh_g_output() {
        let d = parse_details(
            "demo",
            "user deploy\nhostname example.invalid\nport 2222\nlocalforward 8080 [localhost]:80\nlocalforward [127.0.0.1]:9443 [db.internal]:5432\ndynamicforward 1080\nremoteforward 9090 [localhost]:9090\n",
        );
        assert_eq!(d.hostname, "example.invalid");
        assert_eq!(d.port, Some(2222));
        assert_eq!(d.user.as_deref(), Some("deploy"));
        assert_eq!(d.forwardings.len(), 4);
        // Remote forwardings listen on the server: they are never a local conflict.
        assert_eq!(
            local_ports(&d.forwardings),
            vec![("127.0.0.1".to_string(), 8080), ("127.0.0.1".to_string(), 9443), ("127.0.0.1".to_string(), 1080)]
        );
        // A bare port and a wildcard bind both mean localhost.
        assert_eq!(local_ports(&["dynamicforward *:1081".into(), "localforward 1082 x:1".into()]),
            vec![("127.0.0.1".to_string(), 1081), ("127.0.0.1".to_string(), 1082)]);
        assert_eq!(local_ports(&["remoteforward 9090 [localhost]:9090".into()]), vec![]);
    }

    #[test]
    fn busy_local_port_is_reported_as_a_forwarding_conflict() {
        // Hold a listener so the port is genuinely taken.
        let held = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = held.local_addr().unwrap().port();
        let details = HostDetails {
            alias: "demo".into(),
            hostname: String::new(),
            port: None,
            user: None,
            forwardings: vec![format!("localforward [127.0.0.1]:{port} [target]:80"), "localforward 0 [target]:80".replace("localforward 0", "dynamicforward 1080")],
            password: false,
        };
        let conflicts = forwarding_conflicts(&details);
        assert_eq!(conflicts.len(), 1, "a free port is not a conflict");
        assert_eq!(conflicts[0].port, port);
        assert_eq!(conflicts[0].bind, "127.0.0.1");
        assert_eq!(conflicts[0].rule, format!("localforward [127.0.0.1]:{port} [target]:80"));
    }

    // Values as `ssh -G` prints them for an entry created by Fernruf and for a usual one.
    #[test]
    fn an_entry_that_allows_only_a_password_is_recognised() {
        let parsed = |preferred: &str| {
            parse_details(
                "demo",
                &format!("host demo\nhostname example.invalid\nport 22\npreferredauthentications {preferred}\n"),
            )
            .password
        };
        assert!(parsed("password,keyboard-interactive"));
        assert!(parsed("password"));
        assert!(!parsed("gssapi-with-mic,hostbased,publickey,keyboard-interactive,password"));
        assert!(!parsed("publickey,password"));
        assert!(!parse_details("demo", "host demo\nhostname example.invalid\n").password);
    }

    #[test]
    fn invalid_alias_is_rejected_before_running_ssh() {
        let document = crate::ssh_runner::document().unwrap();
        assert!(details(&document, "-oProxyCommand=x").is_err());
        assert!(details(&document, "").is_err());
    }

    #[test]
    fn conditional_includes_respect_target_and_restore_scope() {
        let f = Fixture::new();
        f.put("config", "Host prod-* !prod-bad\nInclude prod.conf\nMatch originalhost lab-*\nInclude lab.conf\nHost db-*\nHostname real-%h\nMatch host real-db-*\nInclude db.conf\nMatch exec \"false\"\nInclude dynamic.conf\nHost plain\n");
        f.put("prod.conf", "Host prod-good prod-bad outside\n");
        f.put("lab.conf", "Host lab-one prod-wrong\n");
        f.put("db.conf", "Host db-one other\n");
        f.put("dynamic.conf", "Host unsafe\n");
        assert_eq!(
            inventory(&f.0).unwrap().aliases,
            ["db-one", "lab-one", "plain", "prod-good"]
        );
    }

    #[test]
    fn traversal_and_bytes_are_bounded_before_parsing() {
        let f = Fixture::new();
        f.put("config", "Host example\n");
        let mut import = Import {
            entries: MAX_ENTRIES,
            ..Default::default()
        };
        assert!(import.paths(&f.0.join(".ssh/*")).is_err());
        let path = f.0.join(".ssh/config");
        let mut import = Import {
            bytes: TOTAL_BYTES - 4,
            ..Default::default()
        };
        assert!(
            import
                .load(&path, &f.0)
                .err()
                .unwrap()
                .contains("byte limit")
        );
        let mut import = Import {
            files: MAX_FILES,
            ..Default::default()
        };
        assert!(import.load(&path, &f.0).is_err());
        f.put("config", "Include config\n");
        assert!(inventory(&f.0).unwrap_err().contains("Recursive"));
    }

    #[test]
    fn literal_wildcard_and_explicit_file_order() {
        let f = Fixture::new();
        f.put(
            "config",
            "Include *.inc\nMatch host first\nInclude conditional\n",
        );
        f.put("a.inc", "Host server-*\nHostName first\n");
        f.put("z.inc", "Host server-*\nHostName second\n");
        f.put("conditional", "Host server-one hidden\nUser synthetic\n");
        assert_eq!(inventory(&f.0).unwrap().aliases, ["server-one"]);
        // Windows OpenSSH rejects config files whose inherited ACL contains a
        // foreign SID (the system %TEMP% ACL does). The `ssh -G` comparison is
        // therefore Unix-only here; Windows runtime coverage belongs to FR-011
        // against the real `%USERPROFILE%\.ssh\config`.
        #[cfg(unix)]
        {
            // Compare effective OpenSSH settings using absolute fixture Includes.
            let config = f.0.join(".ssh/config");
            fs::write(
                &config,
                format!(
                    "Include {}/*.inc\nMatch host first\nInclude {}/conditional\n",
                    f.0.join(".ssh").display(),
                    f.0.join(".ssh").display()
                ),
            )
            .unwrap();
            let out = std::process::Command::new(crate::platform::openssh::program("ssh").unwrap())
                .args(["-G", "-T", "-F"])
                .arg(config)
                .arg("server-one")
                .output()
                .unwrap();
            assert!(out.status.success());
            assert!(
                String::from_utf8(out.stdout)
                    .unwrap()
                    .lines()
                    .any(|s| s == "user synthetic")
            );
        }
    }
}
