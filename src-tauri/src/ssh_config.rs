use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

fn valid_alias(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn scan(
    file: &Path,
    home: &Path,
    aliases: &mut BTreeSet<String>,
    visited: &mut HashSet<PathBuf>,
    depth: usize,
) -> Result<(), String> {
    if depth > 16 {
        return Err("SSH Include depth limit exceeded".into());
    }

    let path = fs::canonicalize(file).map_err(|e| e.to_string())?;

    if visited.contains(&path) {
        return Ok(());
    }

    if visited.len() >= 256 {
        return Err("SSH Include file limit exceeded".into());
    }

    visited.insert(path.clone());

    let mut content = String::new();

    fs::File::open(&path)
        .map_err(|e| e.to_string())?
        .take(1_048_577)
        .read_to_string(&mut content)
        .map_err(|e| e.to_string())?;

    if content.len() > 1_048_576 {
        return Err("SSH config exceeds size limit".into());
    }

    for line in content.lines() {
        let line = line.trim();

        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let Some(pos) = line.find(|c: char| c.is_whitespace() || c == '=') else {
            continue;
        };

        let directive = line[..pos].to_ascii_lowercase();

        if directive != "host" && directive != "include" {
            continue;
        }

        let value = line[pos..].trim_start();
        let value = value.strip_prefix('=').unwrap_or(value).trim_start();

        let words = shell_words::split(value).map_err(|e| e.to_string())?;

        for word in words {
            if word.starts_with('#') {
                break;
            }

            match directive.as_str() {
                "host" => {
                    if valid_alias(&word) {
                        aliases.insert(word);
                    }
                }
                "include" => {
                    let pattern = if let Some(rest) = word.strip_prefix("~/") {
                        home.join(rest)
                    } else if Path::new(&word).is_absolute() {
                        PathBuf::from(&word)
                    } else {
                        home.join(".ssh").join(&word)
                    };

                    let pattern = pattern.to_str().ok_or("Invalid Include path")?;

                    let mut files = Vec::new();

                    for entry in glob::glob(pattern).map_err(|e| e.to_string())? {
                        files.push(entry.map_err(|e| e.to_string())?);
                    }

                    files.sort();

                    for file in files {
                        if file.is_file() {
                            scan(&file, home, aliases, visited, depth + 1)?;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    Ok(())
}

#[tauri::command]
pub async fn ssh_aliases() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME not set")?);

        let config = home.join(".ssh/config");

        if !config.exists() {
            return Ok(Vec::new());
        }

        let mut aliases = BTreeSet::new();
        let mut visited = HashSet::new();

        scan(&config, &home, &mut aliases, &mut visited, 0)?;

        Ok(aliases.into_iter().collect())
    })
    .await
    .map_err(|e| e.to_string())?
}
