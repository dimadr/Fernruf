use crate::ssh_runner;
use std::{
    env,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;

struct Unlock {
    keys: Vec<String>,
    constraints: Vec<String>,
    socket: Option<PathBuf>,
}

fn policy(value: &str) -> Result<Vec<String>, String> {
    let words: Vec<_> = value.split_whitespace().collect();
    let mut args = Vec::new();
    let lifetime = match words.as_slice() {
        ["false" | "no"] => return Err("AddKeysToAgent=no запрещает добавление ключа".into()),
        ["true" | "yes" | "ask"] => None,
        ["confirm", rest @ ..] => {
            args.push("-c".into());
            match rest {
                [] => None,
                [time] => Some(*time),
                _ => return Err("Unknown AddKeysToAgent policy".into()),
            }
        }
        ["ask", time] | [time] => Some(*time),
        _ => return Err("Unknown AddKeysToAgent policy".into()),
    };
    if let Some(time) = lifetime {
        if !time.parse::<u32>().is_ok_and(|n| n > 0) {
            return Err("Unsupported agent lifetime".into());
        }
        args.extend(["-t".into(), time.into()]);
    }
    Ok(args)
}

fn value<'a>(config: &'a str, name: &str) -> Option<&'a str> {
    config
        .lines()
        .filter_map(|s| s.split_once(' '))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

fn identity_path(raw: &str, config: &str, host: &str, home: &Path) -> Option<PathBuf> {
    let mut path = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            path.push_str(match chars.next()? {
                '%' => "%",
                'n' => host,
                'h' => value(config, "hostname")?,
                'p' => value(config, "port")?,
                'r' => value(config, "user")?,
                'd' => home.to_str()?,
                _ => return None,
            });
        } else if c == '$' && chars.as_str().starts_with('{') {
            chars.next();
            let (name, rest) = chars.as_str().split_once('}')?;
            path.push_str(&env::var(name).ok()?);
            chars = rest.chars();
        } else {
            path.push(c);
        }
    }
    if let Some(rest) = path.strip_prefix("~/") {
        Some(home.join(rest))
    } else if path.starts_with('~') || path == "none" {
        None
    } else {
        Some(std::path::absolute(path).ok()?)
    }
}

async fn plan(document: &ssh_runner::Document, host: &str) -> Result<Unlock, String> {
    crate::ssh_config::require_configured(host)?;
    let mut command = Command::new(crate::platform::openssh::program("ssh")?);
    command.args([
        "-G",
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        host,
    ]);
    let result = ssh_runner::bounded_in(document, command, Duration::from_secs(20)).await?;
    if !result.status.success() {
        return Err("OpenSSH не смог прочитать конфигурацию".into());
    }
    let config = std::str::from_utf8(&result.stdout).map_err(|e| e.to_string())?;
    let constraints = policy(value(config, "addkeystoagent").unwrap_or("no"))?;
    let home = crate::platform::paths::home_dir()?;
    #[cfg(windows)]
    let socket = {
        let mut socket: Option<PathBuf> = None;
        if let Some(agent) = value(config, "identityagent") {
            if agent.eq_ignore_ascii_case("none") {
                return Err("SSH Agent отключён для этого хоста".into());
            }
            if agent == "SSH_AUTH_SOCK" || agent == "$SSH_AUTH_SOCK" {
                let raw = env::var_os("SSH_AUTH_SOCK").ok_or("SSH Agent недоступен")?;
                let path = PathBuf::from(raw);
                let text = path.to_string_lossy();
                if !text.starts_with(r"\\.\pipe\") && !path.is_absolute() {
                    return Err("SSH_AUTH_SOCK must be absolute".into());
                }
                socket = Some(path);
            } else if !agent.eq_ignore_ascii_case(r"\\.\pipe\openssh-ssh-agent")
                && !agent.eq_ignore_ascii_case("//./pipe/openssh-ssh-agent")
            {
                return Err(
                    "Для этого хоста настроен другой SSH Agent. Разблокируйте ключ в его интерфейсе."
                        .into(),
                );
            }
        }
        match crate::platform::windows::agent::status_in(document).await {
            crate::platform::windows::agent::Status::Unavailable(_) => {
                return Err("SSH Agent недоступен".into());
            }
            _ => {}
        }
        socket
    };
    #[cfg(not(windows))]
    let socket = {
        let socket = PathBuf::from(env::var_os("SSH_AUTH_SOCK").ok_or("SSH Agent недоступен")?);
        if !socket.is_absolute() {
            return Err("SSH_AUTH_SOCK must be absolute".into());
        }
        if let Some(agent) = value(config, "identityagent") {
            if agent != "SSH_AUTH_SOCK"
                && agent != "$SSH_AUTH_SOCK"
                && identity_path(agent, config, host, &home).as_deref() != Some(socket.as_path())
            {
                return Err(
                    "Для этого хоста настроен другой SSH Agent. Разблокируйте ключ в его интерфейсе."
                        .into(),
                );
            }
        }
        Some(socket)
    };
    let keys: Vec<_> = config
        .lines()
        .filter_map(|s| s.strip_prefix("identityfile "))
        .filter_map(|s| identity_path(s, config, host, &home))
        .filter(|p| p.is_file() && p.extension().is_none_or(|ext| ext != "pub"))
        .filter_map(|p| p.into_os_string().into_string().ok())
        .collect();
    if keys.is_empty() {
        return Err("Доступные файловые IdentityFile не найдены".into());
    }
    Ok(Unlock {
        keys,
        constraints,
        socket,
    })
}

#[tauri::command]
pub async fn ssh_unlock_keys(
    host: String,
    lock: tauri::State<'_, crate::applock::AppLock>,
) -> Result<Vec<String>, String> {
    lock.guard(std::time::Instant::now())?;
    let _access = crate::backup::transaction::access()?;
    let document = ssh_runner::document()?;
    let keys = plan(&document, &host).await?.keys;
    document.check()?;
    Ok(keys)
}

#[tauri::command]
pub async fn ssh_unlock(
    host: String,
    key: String,
    lock: tauri::State<'_, crate::applock::AppLock>,
) -> Result<(), crate::host_error::HostError> {
    lock.guard(std::time::Instant::now())?;
    let _access = crate::backup::transaction::access()?;
    let document = ssh_runner::document()?;
    let plan = plan(&document, &host).await?;
    if !plan.keys.contains(&key) {
        return Err("IdentityFile изменился".into());
    }
    let mut command = Command::new(crate::platform::openssh::program("ssh-add")?);
    #[cfg(target_os = "macos")]
    command
        .env(
            "SSH_ASKPASS",
            env::current_exe().map_err(|e| e.to_string())?,
        )
        .env("SSH_MANAGER_LOCAL_ASKPASS", "1")
        .env("APPLE_SSH_ADD_BEHAVIOR", "openssh");
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let helper = [
            "/usr/lib/openssh/gnome-ssh-askpass",
            "/usr/bin/ssh-askpass",
            "/usr/libexec/openssh/ssh-askpass",
        ]
        .into_iter()
        .find(|p| Path::new(p).is_file())
        .ok_or("Установите системный ssh-askpass")?;
        command.env("SSH_ASKPASS", helper);
    }
    #[cfg(windows)]
    command
        .env(
            "SSH_ASKPASS",
            env::current_exe().map_err(|e| e.to_string())?,
        )
        .env("SSH_MANAGER_LOCAL_ASKPASS", "1");
    command.env("SSH_ASKPASS_REQUIRE", "force");
    if let Some(socket) = plan.socket {
        command.env("SSH_AUTH_SOCK", socket);
    } else {
        command.env_remove("SSH_AUTH_SOCK");
    }
    command
        .args(plan.constraints)
        .arg("--")
        .arg(key);
    let result =
        ssh_runner::bounded_in(&document, command, Duration::from_secs(120)).await?;
    if !result.status.success() {
        return Err("Локальная разблокировка отменена или не удалась".into());
    }
    crate::probe(&document, host, false).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_agent_constraints() {
        assert!(policy("false").is_err());
        assert!(policy("ask").unwrap().is_empty());
        assert_eq!(policy("confirm 3600").unwrap(), ["-c", "-t", "3600"]);
        assert_eq!(policy("120").unwrap(), ["-t", "120"]);
        assert!(policy("unexpected").is_err());
    }
    #[test]
    fn identity_tokens_are_not_shell_expanded() {
        assert_eq!(
            identity_path("~/%n-%r", "user me", "lab", Path::new("/home/me")).unwrap(),
            Path::new("/home/me/lab-me")
        );
        assert!(identity_path("~/%Z", "", "", Path::new("/")).is_none());
    }
}
