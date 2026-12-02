use crate::ssh_runner::valid_alias;
use glob::{MatchOptions, Pattern};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};
use tauri::State;

const MAX_FILES: usize = 256;
const FILE_BYTES: usize = 1024 * 1024;
const TOTAL_BYTES: usize = 4 * FILE_BYTES;
const MAX_ENTRIES: usize = 4096;

#[derive(Default)]
struct Import {
    files: usize,
    bytes: usize,
    entries: usize,
    candidates: BTreeSet<String>,
    loaded: Vec<PathBuf>,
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
        self.bytes += text.len();
        self.loaded.push(path.clone());
        self.stack.push(path);
        let mut rules = Vec::new();
        let mut dynamic = false;
        for line in text.lines().map(str::trim) {
            let Some((key, rest)) = line.split_once(|c: char| c.is_whitespace() || c == '=') else {
                continue;
            };
            let key = key.to_ascii_lowercase();
            if !matches!(key.as_str(), "host" | "hostname" | "include" | "match") {
                continue;
            }
            let rest = rest
                .trim_start()
                .strip_prefix('=')
                .unwrap_or(rest)
                .trim_start();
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

// Files that OpenSSH would read for the top-level config, bounded by the same
// Include limits used for alias discovery. Paths are canonical and may repeat.
pub(crate) fn config_files(home: &Path) -> Result<Vec<PathBuf>, String> {
    let config = home.join(".ssh/config");
    if !config.try_exists().map_err(|e| e.to_string())? {
        return Ok(Vec::new());
    }
    let mut import = Import::default();
    import.load(&config, home)?;
    import.loaded.sort();
    import.loaded.dedup();
    Ok(import.loaded)
}

fn aliases(home: &Path) -> Result<Vec<String>, String> {
    let config = home.join(".ssh/config");
    if !config.try_exists().map_err(|e| e.to_string())? {
        return Ok(vec![]);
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
    Ok(result)
}

#[tauri::command]
pub async fn ssh_aliases(lock: State<'_, crate::applock::AppLock>) -> Result<Vec<String>, String> {
    lock.guard(std::time::Instant::now())?;
    tauri::async_runtime::spawn_blocking(|| {
        aliases(&PathBuf::from(
            std::env::var_os("HOME").ok_or("HOME not set")?,
        ))
    })
    .await
    .map_err(|e| e.to_string())?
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
    fn conditional_includes_respect_target_and_restore_scope() {
        let f = Fixture::new();
        f.put("config", "Host prod-* !prod-bad\nInclude prod.conf\nMatch originalhost lab-*\nInclude lab.conf\nHost db-*\nHostname real-%h\nMatch host real-db-*\nInclude db.conf\nMatch exec \"false\"\nInclude dynamic.conf\nHost plain\n");
        f.put("prod.conf", "Host prod-good prod-bad outside\n");
        f.put("lab.conf", "Host lab-one prod-wrong\n");
        f.put("db.conf", "Host db-one other\n");
        f.put("dynamic.conf", "Host unsafe\n");
        assert_eq!(
            aliases(&f.0).unwrap(),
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
        assert!(aliases(&f.0).unwrap_err().contains("Recursive"));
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
        assert_eq!(aliases(&f.0).unwrap(), ["server-one"]);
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
        let out = std::process::Command::new("/usr/bin/ssh")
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
