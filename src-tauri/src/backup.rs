#[cfg(unix)]
pub(crate) mod transaction;
#[cfg(windows)]
#[path = "backup/transaction_windows.rs"]
pub(crate) mod transaction;
use crate::workspace_snapshot::WorkspaceSnapshot;
use crate::ssh_runner::valid_alias;
use crate::sync::crypto;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(windows)]
use std::path::Component;
use tauri::State;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

const MAGIC: &[u8; 10] = b"FERNRUFBK1";
const FORMAT_VERSION: u8 = 1;
const KDF_ARGON2ID: u8 = 1;
const HEADER: usize = MAGIC.len() + 1 + 1 + 4 + 4 + 4 + crypto::SALT + crypto::NONCE;
const MAX_ARCHIVE: usize = 64 * 1024 * 1024;
const MAX_PLAIN: usize = 32 * 1024 * 1024;
const MAX_FILES: usize = 256;
const MAX_FILE: usize = 1024 * 1024;
const MAX_KEYS: usize = 32;
const MAX_KEY: usize = 64 * 1024;
const MAX_PASSPHRASE: usize = 1024;
const MIN_PASSPHRASE: usize = 20;
const PREVIEW_TTL: Duration = Duration::from_secs(300);
const FORMAT: &str = "fernruf-backup";
/// Schema 2 adds nested groups (ids and parents) and favourites. Archives written by
/// earlier builds (schema 1, groups identified by name) are still readable.
const SCHEMA_V1: u32 = 1;
const SCHEMA_V2: u32 = 2;
const SCHEMA_VERSION: u32 = 3;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs() as i64)
        .unwrap_or(0)
}

fn fail() -> String {
    "Неверная парольная фраза или повреждённый архив".into()
}

fn valid_text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn valid_relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && !path.chars().any(char::is_control)
        && path.starts_with(".ssh/")
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn safe_relative(path: &str) -> Result<PathBuf, String> {
    if !valid_relative(path) {
        return Err("Недопустимый путь в архиве".into());
    }
    let mut result = PathBuf::new();
    for part in path.split('/') {
        result.push(part);
    }
    Ok(result)
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ProfileInput {
    pub alias: String,
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct GroupInput {
    pub name: String,
    /// Stable group id; absent in schema-1 archives, where the name is the identity.
    #[serde(default)]
    pub id: Option<String>,
    /// Parent group id for nesting.
    #[serde(default)]
    pub parent: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct ArchiveFile {
    path: String,
    data: String,
    mode: u32,
}

#[derive(Clone, Serialize, Deserialize)]
struct ArchiveKey {
    path: String,
    private: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    public: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Archive {
    format: String,
    schema_version: u32,
    created_at: i64,
    app_version: String,
    profiles: Vec<ProfileInput>,
    groups: Vec<GroupInput>,
    /// Favourite aliases (schema 2).
    #[serde(default)]
    favourites: Vec<String>,
    settings: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspaces: Option<WorkspaceSnapshot>,
    config: Vec<ArchiveFile>,
    keys: Vec<ArchiveKey>,
}

impl Drop for Archive {
    fn drop(&mut self) {
        for file in &mut self.config {
            file.data.zeroize();
        }
        for key in &mut self.keys {
            key.private.zeroize();
            if let Some(public) = &mut key.public {
                public.zeroize();
            }
        }
    }
}

impl Archive {
    /// Normalizes legacy group references in place. Schema 1 named groups
    /// by their display name; schema 2 gives each a stable id derived from that name,
    /// the same key synchronisation uses for groups created without an explicit id.
    fn upgrade(&mut self) {
        if self.schema_version != SCHEMA_V1 {
            return;
        }
        use crate::sync::model::stable_id;
        for group in &mut self.groups {
            if group.id.is_none() {
                group.id = Some(stable_id("group", &group.name));
            }
        }
        for profile in &mut self.profiles {
            if let Some(name) = profile.group.take() {
                profile.group = self
                    .groups
                    .iter()
                    .find(|g| g.name == name)
                    .and_then(|g| g.id.clone());
            }
        }
        self.schema_version = SCHEMA_V2;
    }

    fn validate(&self) -> Result<(), String> {
        if self.format != FORMAT || self.created_at < 0 || !(SCHEMA_V1..=SCHEMA_VERSION).contains(&self.schema_version) {
            return Err("Неподдерживаемый или повреждённый архив".into());
        }
        if self.schema_version == SCHEMA_VERSION {
            if !self.config.is_empty() || !self.keys.is_empty() {
                return Err("Текущий формат архива содержит только данные приложения".into());
            }
            if let Some(snapshot) = &self.workspaces {
                snapshot.validate()?;
            }
        } else if self.workspaces.is_some() {
            return Err("Компоновка недоступна в архиве этой версии".into());
        }
        if self.profiles.len() > 2048 || self.groups.len() > 1024 || self.favourites.len() > 2048 {
            return Err("Слишком много записей в архиве".into());
        }
        let mut aliases = BTreeSet::new();
        for profile in &self.profiles {
            if !valid_alias(&profile.alias) {
                return Err("Некорректный SSH-алиас в архиве".into());
            }
            if let Some(group) = &profile.group {
                if !valid_text(group, 128) {
                    return Err("Некорректная группа в архиве".into());
                }
            }
            if !aliases.insert(&profile.alias) {
                return Err("Повторяющийся SSH-алиас в архиве".into());
            }
        }
        // Schema 1 identified groups by name and referenced them by name. Schema 2 uses
        // stable ids; both are validated here and schema-1 archives are upgraded on read.
        let mut names = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for group in &self.groups {
            if !valid_text(&group.name, 128)
                || (self.schema_version == SCHEMA_V1 && !names.insert(group.name.as_str())) {
                return Err("Некорректная или повторяющаяся группа в архиве".into());
            }
            match &group.id {
                None if self.schema_version >= SCHEMA_V2 => {
                    return Err("В группе архива нет идентификатора".into());
                }
                Some(id) => {
                    if !crate::sync::model::valid_id(id) || !ids.insert(id.as_str()) {
                        return Err("Некорректный или повторяющийся идентификатор группы".into());
                    }
                }
                None => {}
            }
        }
        for group in &self.groups {
            if let Some(parent) = &group.parent {
                if !ids.contains(parent.as_str()) || parent == group.id.as_deref().unwrap_or("") {
                    return Err("Некорректная родительская группа в архиве".into());
                }
            }
        }
        for profile in &self.profiles {
            let Some(group) = &profile.group else { continue };
            let known = if self.schema_version == SCHEMA_V1 {
                names.contains(group.as_str())
            } else {
                ids.contains(group.as_str())
            };
            if !known {
                return Err("Профиль ссылается на неизвестную группу".into());
            }
        }
        let mut favourites = BTreeSet::new();
        for alias in &self.favourites {
            if self.schema_version == SCHEMA_V1 {
                return Err("Избранное недоступно в архиве этой версии".into());
            }
            if !valid_alias(alias) || !favourites.insert(alias.as_str()) {
                return Err("Некорректное избранное в архиве".into());
            }
        }
        if self.settings.len() > 64 {
            return Err("Слишком много настроек в архиве".into());
        }
        for (key, value) in &self.settings {
            if !valid_setting(key, value) {
                return Err("Некорректная настройка в архиве".into());
            }
        }
        if self.config.len() > MAX_FILES || self.keys.len() > MAX_KEYS {
            return Err("Слишком много файлов в архиве".into());
        }
        let mut paths = BTreeSet::new();
        let mut total = 0usize;
        for file in &self.config {
            if !valid_relative(&file.path) || file.data.len() > MAX_FILE {
                return Err("Некорректный файл конфигурации в архиве".into());
            }
            total = total
                .checked_add(file.data.len())
                .filter(|total| *total <= MAX_PLAIN)
                .ok_or("Архив слишком велик")?;
            if !paths.insert(file.path.clone()) {
                return Err("Повторяющийся путь в архиве".into());
            }
        }
        for key in &self.keys {
            if !valid_relative(&key.path)
                || key.private.len() > MAX_KEY
                || !is_private_key(&key.private)
                || key.public.as_ref().is_some_and(|p| p.len() > MAX_KEY)
                || key.path.ends_with(".pub")
            {
                return Err("Некорректный SSH-ключ в архиве".into());
            }
            total = total
                .checked_add(key.private.len())
                .and_then(|total| total.checked_add(key.public.as_ref().map_or(0, String::len)))
                .filter(|total| *total <= MAX_PLAIN)
                .ok_or("Архив слишком велик")?;
            if !paths.insert(key.path.clone()) {
                return Err("Повторяющийся путь в архиве".into());
            }
            let public_path = format!("{}.pub", key.path);
            if !paths.insert(public_path) {
                return Err("Повторяющийся путь в архиве".into());
            }
        }
        Ok(())
    }
}

fn valid_setting(key: &str, value: &Value) -> bool {
    match key {
        "theme" => matches!(value.as_str(), Some("light" | "dark")),
        "monitor_interval" => matches!(value.as_u64(), Some(15 | 30 | 60 | 120)),
        "monitor_enabled" => value.as_array().is_some_and(|items| {
            items.len() <= 2048
                && items
                    .iter()
                    .all(|item| item.as_str().is_some_and(valid_alias))
        }),
        _ => false,
    }
}

fn normalize_settings(input: BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    let mut output = BTreeMap::new();
    for (key, value) in input {
        let value = match key.as_str() {
            "theme" if matches!(value.as_str(), Some("light" | "dark")) => value,
            "monitor_interval" if matches!(value.as_u64(), Some(15 | 30 | 60 | 120)) => value,
            "monitor_enabled" => {
                let Some(items) = value.as_array() else {
                    continue;
                };
                let mut aliases = BTreeSet::new();
                for item in items {
                    if let Some(alias) = item.as_str().filter(|alias| valid_alias(alias)) {
                        aliases.insert(alias.to_owned());
                    }
                }
                Value::Array(aliases.into_iter().map(Value::String).collect())
            }
            _ => continue,
        };
        output.insert(key, value);
    }
    output
}

fn is_private_key(text: &str) -> bool {
    text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----") && text.len() <= MAX_KEY
}

fn header(m: u32, t: u32, p: u32, salt: &[u8], nonce: &[u8]) -> Vec<u8> {
    let mut header = Vec::with_capacity(HEADER);
    header.extend_from_slice(MAGIC);
    header.push(FORMAT_VERSION);
    header.push(KDF_ARGON2ID);
    header.extend_from_slice(&m.to_le_bytes());
    header.extend_from_slice(&t.to_le_bytes());
    header.extend_from_slice(&p.to_le_bytes());
    header.extend_from_slice(salt);
    header.extend_from_slice(nonce);
    header
}

fn seal(passphrase: &str, archive: &Archive) -> Result<Zeroizing<Vec<u8>>, String> {
    archive.validate()?;
    let plaintext = Zeroizing::new(
        serde_json::to_vec(archive).map_err(|_| "Не удалось сериализовать архив".to_string())?,
    );
    if plaintext.len() > MAX_PLAIN {
        return Err("Архив слишком велик".into());
    }
    let salt = crypto::random::<{ crypto::SALT }>()?;
    let nonce = crypto::random::<{ crypto::NONCE }>()?;
    let header = header(
        crypto::M_COST,
        crypto::T_COST,
        crypto::P_COST,
        &salt,
        &nonce,
    );
    let key = crypto::derive(
        passphrase.as_bytes(),
        &salt,
        crypto::M_COST,
        crypto::T_COST,
        crypto::P_COST,
    )?;
    let ciphertext = crypto::encrypt(&key[..], &nonce, &header, &plaintext)?;
    if ciphertext.len() + HEADER > MAX_ARCHIVE {
        return Err("Архив слишком велик".into());
    }
    let mut output = Zeroizing::new(header);
    output.extend_from_slice(&ciphertext);
    Ok(output)
}

fn open(passphrase: &str, bytes: &[u8]) -> Result<Archive, String> {
    if bytes.len() > MAX_ARCHIVE || bytes.len() < HEADER + 16 {
        return Err(fail());
    }
    if &bytes[..MAGIC.len()] != MAGIC {
        return Err("Повреждённый или неподдерживаемый архив".into());
    }
    let mut offset = MAGIC.len();
    let version = bytes[offset];
    offset += 1;
    let kdf = bytes[offset];
    offset += 1;
    if version != FORMAT_VERSION {
        return Err(format!(
            "Неподдерживаемая версия архива: {version}. Обновите приложение."
        ));
    }
    if kdf != KDF_ARGON2ID {
        return Err("Неподдерживаемый алгоритм получения ключа".into());
    }
    let u32_at = |offset: usize| {
        u32::from_le_bytes(
            bytes[offset..offset + 4]
                .try_into()
                .expect("checked archive length"),
        )
    };
    let m_cost = u32_at(offset);
    offset += 4;
    let t_cost = u32_at(offset);
    offset += 4;
    let p_cost = u32_at(offset);
    offset += 4;
    let salt = &bytes[offset..offset + crypto::SALT];
    offset += crypto::SALT;
    let nonce = &bytes[offset..offset + crypto::NONCE];
    offset += crypto::NONCE;
    if offset != HEADER {
        return Err(fail());
    }
    let key = crypto::derive(passphrase.as_bytes(), salt, m_cost, t_cost, p_cost)?;
    let plaintext =
        crypto::decrypt(&key[..], nonce, &bytes[..HEADER], &bytes[HEADER..]).map_err(|_| fail())?;
    if plaintext.len() > MAX_PLAIN {
        return Err("Архив слишком велик".into());
    }
    let mut archive: Archive = serde_json::from_slice(&plaintext).map_err(|_| fail())?;
    archive.validate()?;
    archive.upgrade();
    Ok(archive)
}

fn home() -> Result<PathBuf, String> {
    crate::platform::paths::home_dir().map_err(|_| "Домашний каталог недоступен".into())
}

fn open_nofollow(path: &Path) -> std::io::Result<File> {
    #[cfg(windows)]
    {
        crate::platform::windows::file::open_readonly_nofollow(path)
    }
    #[cfg(unix)]
    {
        let mut options = OpenOptions::new();
        options.read(true);
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
        options.open(path)
    }
}

#[cfg_attr(windows, allow(dead_code))] // used by host setup once it is ported
#[cfg(windows)]
fn read_limited(path: &Path, limit: usize) -> Result<String, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("Некорректный файл".into());
    }
    if metadata.len() > limit as u64 {
        return Err("Файл слишком велик".into());
    }
    let file = open_nofollow(path).map_err(|error| error.to_string())?;
    let mut text = String::new();
    file.take(limit as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|error| error.to_string())?;
    if text.len() > limit {
        return Err("Файл слишком велик".into());
    }
    Ok(text)
}

#[derive(Serialize)]
pub struct KeyCandidate {
    pub path: String,
    pub bytes: u64,
    pub has_public: bool,
}

#[cfg_attr(windows, allow(dead_code))] // used by host setup once it is ported
#[cfg(unix)]
pub(crate) fn candidates(home: &Path) -> Result<Vec<KeyCandidate>, String> {
    use nix::{dir::Dir, fcntl::{openat, AtFlags, OFlag}, sys::stat::{fstatat, Mode, SFlag}};
    use std::os::fd::{AsRawFd, FromRawFd};
    let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let mut entries = match Dir::open(&home.join(".ssh"), flags, Mode::empty()) {
        Ok(dir) => dir,
        Err(nix::errno::Errno::ENOENT) => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let fd = entries.as_raw_fd();
    let mut result = Vec::new();
    for entry in entries.iter().take(MAX_FILES + 2) {
        let entry = entry.map_err(|error| error.to_string())?;
        let Ok(name) = entry.file_name().to_str() else {continue};
        if matches!(name, "." | "..") || name.ends_with(".pub") || !valid_text(name,255) {continue;}
        let Ok(raw) = openat(Some(fd), entry.file_name(), OFlag::O_RDONLY | OFlag::O_NOFOLLOW |
            OFlag::O_NONBLOCK | OFlag::O_CLOEXEC, Mode::empty()) else {continue};
        let mut file = unsafe { File::from_raw_fd(raw) };
        let meta = file.metadata().map_err(|error|error.to_string())?;
        if !meta.is_file() || meta.len() > MAX_KEY as u64 {continue;}
        // Identify the envelope without loading the encoded private key body.
        let mut prefix = [0;11];
        if file.read_exact(&mut prefix).is_err() || &prefix != b"-----BEGIN " {continue;}
        let mut marker = Vec::new();
        for byte in file.take(64).bytes() {
            let Ok(byte) = byte else {break};
            if matches!(byte, b'\r' | b'\n') {break;}
            marker.push(byte);
        }
        if !marker.ends_with(b"PRIVATE KEY-----") {continue;}
        let public = format!("{name}.pub");
        let has_public = fstatat(Some(fd), public.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW)
            .is_ok_and(|s| SFlag::from_bits_truncate(s.st_mode) & SFlag::S_IFMT == SFlag::S_IFREG);
        result.push(KeyCandidate {path: format!(".ssh/{name}"), bytes:meta.len(), has_public});
    }
    result.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(result)
}

#[cfg(windows)]
pub(crate) fn candidates(home: &Path) -> Result<Vec<KeyCandidate>, String> {
    let home = home.canonicalize().map_err(|error| error.to_string())?;
    let dir = home.join(".ssh");
    let mut result = Vec::new();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(result),
        Err(error) => return Err(error.to_string()),
    };
    for entry in entries.take(MAX_FILES) {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = match entry.file_name().into_string() {
            Ok(name) if !name.ends_with(".pub") && valid_text(&name, 255) => name,
            _ => continue,
        };
        let path = entry.path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => metadata,
            _ => continue,
        };
        if metadata.len() > MAX_KEY as u64 {
            continue;
        }
        let private = match read_limited(&path, MAX_KEY) {
            Ok(text) if is_private_key(&text) => text,
            _ => continue,
        };
        drop(private);
        result.push(KeyCandidate {
            path: format!(".ssh/{name}"),
            bytes: metadata.len(),
            has_public: home.join(format!(".ssh/{name}.pub")).is_file(),
        });
    }
    result.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(result)
}

#[derive(Deserialize)]
pub struct ExportRequest {
    pub path: String,
    pub passphrase: String,
    pub confirmation: String,
    #[serde(default)]
    pub profiles: Vec<ProfileInput>,
    #[serde(default)]
    pub groups: Vec<GroupInput>,
    #[serde(default)]
    pub favourites: Vec<String>,
    #[serde(default)]
    pub settings: BTreeMap<String, Value>,
    pub workspaces: Option<WorkspaceSnapshot>,
}

#[derive(Debug, Serialize)]
pub struct ExportResult {
    pub path: String,
    pub bytes: u64,
    pub profiles: usize,
    pub groups: usize,
    pub settings: usize,
}

fn valid_passphrase(passphrase: &str) -> Result<(), String> {
    if passphrase.chars().count() < MIN_PASSPHRASE {
        return Err(format!(
            "Парольная фраза должна содержать не менее {MIN_PASSPHRASE} символов"
        ));
    }
    if passphrase.len() > MAX_PASSPHRASE {
        return Err("Парольная фраза слишком длинная".into());
    }
    Ok(())
}

fn output_path(home: &Path, raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains('\0') {
        return Err("Укажите путь для архива".into());
    }
    let path = if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    };
    if !path.is_absolute() {
        return Err("Путь архива должен быть абсолютным".into());
    }
    let name = path.file_name().ok_or("Некорректный путь архива")?;
    let parent = path.parent().ok_or("Некорректный путь архива")?;
    if !parent.is_dir() {
        return Err("Каталог для архива не существует".into());
    }
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err("Нельзя записывать архив через символическую ссылку".into());
        }
        Ok(meta) if !meta.is_file() => return Err("Путь архива не является файлом".into()),
        Ok(_) => return Err("Архив с таким именем уже существует".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    #[cfg(windows)]
    {
        Ok(parent.join(name))
    }
    #[cfg(unix)]
    {
        Ok(parent
            .canonicalize()
            .map_err(|error| error.to_string())?
            .join(name))
    }
}

fn export(home: &Path, request: ExportRequest) -> Result<ExportResult, String> {
    valid_passphrase(&request.passphrase)?;
    if request.passphrase != request.confirmation {
        return Err("Парольные фразы не совпадают".into());
    }
    let path = output_path(home, &request.path)?;
    let mut profiles = request.profiles;
    for profile in &mut profiles {
        profile.alias = profile.alias.trim().to_owned();
    }
    profiles.retain(|profile| valid_alias(&profile.alias));
    profiles.sort_by(|a, b| a.alias.cmp(&b.alias));
    profiles.dedup_by(|a, b| a.alias == b.alias);
    let mut groups = request.groups;
    for group in &mut groups {
        group.name = group.name.trim().to_owned();
    }
    // Groups are identified by id so that same-named groups may nest in different
    // parents; a group supplied without an id gets one derived from its name.
    groups.retain(|group| valid_text(&group.name, 128));
    for group in &mut groups {
        group.id.get_or_insert_with(|| crate::sync::model::stable_id("group", &group.name));
    }
    // A profile may reference its group by id (the UI) or, for a group supplied without
    // an id, by the name the caller used. Resolve names to the ids assigned above.
    for profile in &mut profiles {
        if let Some(group) = &profile.group {
            if !groups.iter().any(|g| g.id.as_deref() == Some(group.as_str())) {
                profile.group = groups
                    .iter()
                    .find(|g| g.name == *group)
                    .and_then(|g| g.id.clone());
            }
        }
    }
    groups.sort_by(|a, b| a.id.cmp(&b.id));
    groups.dedup_by(|a, b| a.id == b.id);
    let mut favourites: Vec<String> = request
        .favourites
        .into_iter()
        .filter(|alias| valid_alias(alias) && profiles.iter().any(|p| &p.alias == alias))
        .collect();
    favourites.sort();
    favourites.dedup();
    let archive = Archive {
        format: FORMAT.into(),
        schema_version: SCHEMA_VERSION,
        created_at: now(),
        app_version: env!("CARGO_PKG_VERSION").into(),
        profiles,
        groups,
        favourites,
        settings: normalize_settings(request.settings),
        workspaces: request.workspaces,
        config: Vec::new(),
        keys: Vec::new(),
    };
    let bytes = seal(&request.passphrase, &archive)?;
    let mut temp = path.clone();
    let name = temp
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("archive");
    temp.set_file_name(format!(".{name}.tmp-{}", Uuid::new_v4()));
    let result = (|| {
        let mut file = create_temp(&temp, 0o600)?;
        file.write_all(&bytes).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        #[cfg(windows)]
        {
            drop(file);
            replace_temp(&temp, &path)
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))
                .map_err(|error| error.to_string())?;
            crate::local::rename_exclusive(nix::libc::AT_FDCWD, temp.as_os_str(), path.as_os_str()).map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    "Архив с таким именем уже существует".into()
                } else {
                    error.to_string()
                }
            })
        }
    })();
    let _ = fs::remove_file(&temp);
    result?;
    sync_parent(&path);
    let bytes = fs::metadata(&path)
        .map_err(|error| error.to_string())?
        .len();
    Ok(ExportResult {
        path: path.to_string_lossy().into_owned(),
        bytes,
        profiles: archive.profiles.len(),
        groups: archive.groups.len(),
        settings: archive.settings.len(),
    })
}

#[derive(Serialize)]
pub struct PreviewFile {
    pub path: String,
    pub bytes: u64,
    pub exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
}

#[derive(Serialize)]
pub struct PreviewKey {
    pub path: String,
    pub bytes: u64,
    pub has_public: bool,
    pub exists: bool,
    pub public_exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
}

#[derive(Serialize)]
pub struct Preview {
    pub token: String,
    pub created_at: i64,
    pub app_version: String,
    pub profiles: Vec<String>,
    pub groups: Vec<GroupInput>,
    pub settings: Vec<String>,
    pub workspaces: Option<Vec<Option<String>>>,
    pub config: Vec<PreviewFile>,
    pub keys: Vec<PreviewKey>,
    #[serde(skip)]
    targets: TargetVersions,
}

#[cfg(unix)]
fn target_state(home: &Path, relative: &str) -> Result<(Option<FileVersion>, Option<String>), String> {
    transaction::preview_target(home, relative)
}

#[cfg(unix)]
fn preview(home: &Path, archive: &Archive) -> Result<Preview, String> {
    archive.validate()?;
    let home = home.canonicalize().map_err(|error| error.to_string())?;
    let mut targets = TargetVersions::new();
    let mut config = Vec::new();
    for file in &archive.config {
        let (version, blocked) = target_state(&home, &file.path)?;
        if blocked.is_none() {
            targets.insert(file.path.clone(), version);
        }
        config.push(PreviewFile {
            path: file.path.clone(),
            bytes: file.data.len() as u64,
            exists: version.is_some(),
            blocked,
        });
    }
    let mut keys = Vec::new();
    for key in &archive.keys {
        let (version, blocked) = target_state(&home, &key.path)?;
        let public_path = format!("{}.pub", key.path);
        let (public_version, public_blocked) = if key.public.is_some() {
            target_state(&home, &public_path)?
        } else {
            (None, None)
        };
        if blocked.is_none() {
            targets.insert(key.path.clone(), version);
        }
        if key.public.is_some() && public_blocked.is_none() {
            targets.insert(public_path.clone(), public_version);
        }
        keys.push(PreviewKey {
            path: key.path.clone(),
            bytes: key.private.len() as u64,
            has_public: key.public.is_some(),
            exists: version.is_some(),
            public_exists: public_version.is_some(),
            blocked: blocked.or(public_blocked),
        });
    }
    Ok(Preview {
        token: String::new(),
        created_at: archive.created_at,
        app_version: archive.app_version.clone(),
        profiles: archive
            .profiles
            .iter()
            .map(|profile| profile.alias.clone())
            .collect(),
        groups: archive.groups.clone(),
        settings: archive.settings.keys().cloned().collect(),
        workspaces: archive
            .workspaces
            .as_ref()
            .map(|snapshot| snapshot.names().map(|name| name.map(str::to_owned)).collect()),
        config,
        keys,
        targets,
    })
}

#[cfg(windows)]
fn file_version(path: &Path) -> std::io::Result<Option<FileVersion>> {
    use std::io::ErrorKind;
    use std::time::UNIX_EPOCH;
    let file = match crate::platform::windows::file::open_readonly_nofollow(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let (device, inode) = crate::platform::windows::file::file_identity(&file)?;
    let stamp = |time: std::io::Result<SystemTime>| {
        time.ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|d| (d.as_secs() as i64, d.subsec_nanos() as i64))
            .unwrap_or_default()
    };
    Ok(Some(FileVersion {
        device,
        inode,
        size: metadata.len(),
        mode: 0,
        modified: stamp(metadata.modified()),
        changed: stamp(metadata.created()),
    }))
}

#[cfg(windows)]
fn target_state(
    home: &Path,
    relative: &str,
) -> Result<(Option<FileVersion>, Option<String>), String> {
    use crate::platform::windows::file::is_reparse_point;
    let path = safe_relative(relative)?;
    let mut current = home.to_path_buf();
    let parts: Vec<_> = path.components().collect();
    for part in &parts[..parts.len().saturating_sub(1)] {
        let Component::Normal(name) = part else {
            return Err("Недопустимый путь в архиве".into());
        };
        current.push(name);
        match is_reparse_point(&current) {
            Ok(true) => {
                return Ok((None, Some("Символическая ссылка в пути".into())));
            }
            Ok(false) if !current.is_dir() => {
                return Ok((
                    None,
                    Some("Компонент пути не является каталогом".into()),
                ));
            }
            Ok(false) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.to_string()),
        }
    }
    let target = home.join(path);
    match is_reparse_point(&target) {
        Ok(true) => Ok((
            None,
            Some("Целевой файл — символическая ссылка".into()),
        )),
        Ok(false) => match file_version(&target) {
            Ok(version) => Ok((version, None)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok((None, None)),
            Err(_) if target.exists() => Ok((
                None,
                Some("Целевой путь не является обычным файлом".into()),
            )),
            Err(_) => Ok((None, None)),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok((None, None)),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(windows)]
fn preview(home: &Path, archive: &Archive) -> Result<Preview, String> {
    archive.validate()?;
    let home = home.canonicalize().map_err(|error| error.to_string())?;
    let mut targets = TargetVersions::new();
    let mut config = Vec::new();
    for file in &archive.config {
        let (version, blocked) = target_state(&home, &file.path)?;
        if blocked.is_none() {
            targets.insert(file.path.clone(), version);
        }
        config.push(PreviewFile {
            path: file.path.clone(),
            bytes: file.data.len() as u64,
            exists: version.is_some(),
            blocked,
        });
    }
    let mut keys = Vec::new();
    for key in &archive.keys {
        let (version, blocked) = target_state(&home, &key.path)?;
        let public_path = format!("{}.pub", key.path);
        let (public_version, public_blocked) = if key.public.is_some() {
            target_state(&home, &public_path)?
        } else {
            (None, None)
        };
        if blocked.is_none() {
            targets.insert(key.path.clone(), version);
        }
        if key.public.is_some() && public_blocked.is_none() {
            targets.insert(public_path.clone(), public_version);
        }
        keys.push(PreviewKey {
            path: key.path.clone(),
            bytes: key.private.len() as u64,
            has_public: key.public.is_some(),
            exists: version.is_some(),
            public_exists: public_version.is_some(),
            blocked: blocked.or(public_blocked),
        });
    }
    Ok(Preview {
        token: String::new(),
        created_at: archive.created_at,
        app_version: archive.app_version.clone(),
        profiles: archive
            .profiles
            .iter()
            .map(|profile| profile.alias.clone())
            .collect(),
        groups: archive.groups.clone(),
        settings: archive.settings.keys().cloned().collect(),
        workspaces: archive
            .workspaces
            .as_ref()
            .map(|snapshot| snapshot.names().map(|name| name.map(str::to_owned)).collect()),
        config,
        keys,
        targets,
    })
}

#[derive(Deserialize, Default)]
pub struct ImportSelection {
    #[serde(default)]
    pub profiles: Vec<String>,
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default)]
    pub group_ids: Vec<String>,
    #[serde(skip)]
    targets: Option<TargetVersions>,
    #[serde(default)]
    pub settings: Vec<String>,
    #[serde(default)]
    pub workspaces: bool,
    #[serde(default)]
    pub config: Vec<String>,
    #[serde(default)]
    pub keys: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ImportJournalEntry {
    pub path: String,
    pub action: &'static str,
}

#[derive(Debug, Serialize)]
pub struct ImportResult {
    pub cleanup_pending: bool,
    pub profiles: Vec<ProfileInput>,
    pub groups: Vec<GroupInput>,
    /// Favourites whose server is part of the imported selection.
    pub favourites: Vec<String>,
    pub settings: BTreeMap<String, Value>,
    pub workspaces: Option<WorkspaceSnapshot>,
    pub written: Vec<String>,
    pub keys_written: Vec<String>,
    pub journal: Vec<ImportJournalEntry>,
}

type TargetVersions = BTreeMap<String, Option<FileVersion>>;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct FileVersion {
    device: u64,
    inode: u64,
    size: u64,
    mode: u32,
    modified: (i64, i64),
    changed: (i64, i64),
}

#[cfg(windows)]
struct StagedFile {
    path: String,
    target: PathBuf,
    temp: PathBuf,
    original: Option<Zeroizing<Vec<u8>>>,
    original_mode: u32,
    committed: bool,
}

#[cfg(windows)]
fn read_bytes(path: &Path, limit: usize) -> Result<Zeroizing<Vec<u8>>, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("Целевой путь не является обычным файлом".into());
    }
    if metadata.len() > limit as u64 {
        return Err("Целевой файл слишком велик".into());
    }
    let file = open_nofollow(path).map_err(|error| error.to_string())?;
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > limit {
        return Err("Целевой файл слишком велик".into());
    }
    Ok(bytes)
}

#[cfg(windows)]
fn ensure_parent(home: &Path, relative: &Path, created: &mut Vec<PathBuf>) -> Result<(), String> {
    let parent = relative.parent().ok_or("Некорректный путь в архиве")?;
    let mut current = home.to_path_buf();
    for part in parent.components() {
        let Component::Normal(name) = part else {
            return Err("Недопустимый путь в архиве".into());
        };
        current.push(name);
        #[cfg(windows)]
        {
            use crate::platform::windows::file::{create_private_dir, is_reparse_point};
            match is_reparse_point(&current) {
                Ok(true) => return Err("Символическая ссылка в целевом пути".into()),
                Ok(false) => create_private_dir(&current).map_err(|error| error.to_string())?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    create_private_dir(&current).map_err(|error| error.to_string())?;
                    created.push(current.clone());
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        #[cfg(unix)]
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err("Символическая ссылка в целевом пути".into());
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err("Целевой путь не является каталогом".into());
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&current)
                    .map_err(|error| error.to_string())?;
                created.push(current.clone());
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

#[cfg(windows)]
fn temp_path(target: &Path) -> Result<PathBuf, String> {
    let parent = target.parent().ok_or("Некорректный путь в архиве")?;
    let name = target.file_name().ok_or("Некорректный путь в архиве")?;
    Ok(parent.join(format!(
        ".{}.fernruf-import-{}",
        name.to_string_lossy(),
        Uuid::new_v4()
    )))
}

#[cfg(windows)]
fn create_temp(path: &Path, _mode: u32) -> Result<File, String> {
    crate::platform::windows::file::private_file_new(path).map_err(|error| error.to_string())
}

#[cfg(unix)]
fn create_temp(path: &Path, mode: u32) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(mode).custom_flags(nix::libc::O_NOFOLLOW);
    let file = options.open(path).map_err(|error| error.to_string())?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|error| error.to_string())?;
    Ok(file)
}

#[cfg(unix)]
impl From<&fs::Metadata> for FileVersion {
    fn from(meta: &fs::Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            mode: meta.mode() & 0o777,
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

/// Replaces `path` with `temp`. Windows distinguishes an atomic replacement
/// from a plain rename that refuses an existing destination.
#[cfg(windows)]
fn replace_temp(temp: &Path, path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        // MoveFileExW replaces the directory entry. Still reject a reparse
        // point first so a staged import can never write through a link.
        match crate::platform::windows::file::open_readonly_nofollow(path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        crate::platform::windows::file::replace_file(temp, path).map_err(|error| error.to_string())
    }
    #[cfg(not(windows))]
    {
        fs::rename(temp, path).map_err(|error| error.to_string())
    }
}

fn sync_parent(path: &Path) {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        let _ = File::open(parent).and_then(|file| file.sync_all());
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(windows)]
fn write_atomic(path: &Path, data: &[u8], mode: u32) -> Result<(), String> {
    let temp = temp_path(path)?;
    let result = (|| {
        let mut file = create_temp(&temp, mode)?;
        file.write_all(data).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        drop(file);
        replace_temp(&temp, path)?;
        sync_parent(path);
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(windows)]
fn stage_relative(
    home: &Path,
    relative: &str,
    data: &[u8],
    mode: u32,
    staged: &mut Vec<StagedFile>,
    created: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let relative = safe_relative(relative)?;
    ensure_parent(home, &relative, created)?;
    let target = home.join(&relative);
    let (original, original_mode) = match fs::symlink_metadata(&target) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err("Целевой файл — символическая ссылка".into());
        }
        Ok(metadata) if !metadata.is_file() => {
            return Err("Целевой путь не является обычным файлом".into());
        }
        Ok(_metadata) => {
            #[cfg(unix)]
            let original_mode = {
                use std::os::unix::fs::PermissionsExt;
                _metadata.permissions().mode() & 0o777
            };
            #[cfg(not(unix))]
            let original_mode = 0o600;
            (Some(read_bytes(&target, MAX_PLAIN)?), original_mode)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (None, 0o600),
        Err(error) => return Err(error.to_string()),
    };
    let temp = temp_path(&target)?;
    let stage_result = (|| {
        let mut file = create_temp(&temp, mode)?;
        file.write_all(data).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        Ok(())
    })();
    if let Err(error) = stage_result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    staged.push(StagedFile {
        path: relative.to_string_lossy().replace('\\', "/"),
        target,
        temp,
        original,
        original_mode,
        committed: false,
    });
    Ok(())
}

#[cfg(windows)]
fn commit_staged(
    staged: &mut [StagedFile],
    captured: &BTreeMap<String, Option<FileVersion>>,
    home: &Path,
    mut should_fail: impl FnMut(usize) -> bool,
) -> Result<(), String> {
    for (index, entry) in staged.iter_mut().enumerate() {
        if should_fail(index) {
            return Err(format!("Не удалось записать {}", entry.path));
        }
        // Recheck right before publication: the file may have changed after the
        // preview or while the other entries were being staged.
        let (current, blocked) = target_state(home, &entry.path)?;
        if let Some(reason) = blocked {
            return Err(format!("{}: {reason}", entry.path));
        }
        if captured.get(&entry.path) != Some(&current) {
            return Err("Целевой файл изменился после предпросмотра".into());
        }
        if fs::symlink_metadata(&entry.target)
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err("Целевой файл — символическая ссылка".into());
        }
        replace_temp(&entry.temp, &entry.target)
            .map_err(|error| format!("{}: {error}", entry.path))?;
        entry.committed = true;
        sync_parent(&entry.target);
    }
    if should_fail(staged.len()) {
        return Err("Восстановление прервано".into());
    }
    Ok(())
}

#[cfg(windows)]
fn rollback(staged: &mut [StagedFile], created: &[PathBuf]) -> Vec<String> {
    let mut failures = Vec::new();
    for entry in staged.iter_mut().rev() {
        if entry.committed {
            let restored = match &entry.original {
                Some(original) => write_atomic(&entry.target, original, entry.original_mode),
                None => match fs::remove_file(&entry.target) {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(error) => Err(error.to_string()),
                },
            };
            match restored {
                Ok(()) => entry.committed = false,
                Err(error) => failures.push(format!("{}: {error}", entry.path)),
            }
        }
        let _ = fs::remove_file(&entry.temp);
    }
    for directory in created.iter().rev() {
        let _ = fs::remove_dir(directory);
    }
    failures
}

#[cfg(windows)]
fn rollback_error(error: String, failures: &[String]) -> String {
    if failures.is_empty() {
        format!("{error}. Изменения откатаны")
    } else {
        format!("{error}. Откат неполный: {}", failures.join("; "))
    }
}

#[cfg(test)]
fn import(
    home: &Path,
    archive: &Archive,
    selection: &ImportSelection,
    overwrite_config: bool,
    overwrite_keys: bool,
) -> Result<ImportResult, String> {
    import_inner(
        home,
        archive,
        selection,
        overwrite_config,
        overwrite_keys,
        |_| false,
    )
}

fn import_inner(
    home: &Path,
    archive: &Archive,
    selection: &ImportSelection,
    overwrite_config: bool,
    overwrite_keys: bool,
    should_fail: impl FnMut(usize) -> bool,
) -> Result<ImportResult, String> {
    archive.validate()?;
    let workspaces = if selection.workspaces {
        Some(archive.workspaces.clone().ok_or("В архиве отсутствует компоновка")?)
    } else {
        None
    };
    let profile_names: BTreeSet<_> = archive.profiles.iter().map(|p| &p.alias).collect();
    let group_names: BTreeSet<_> = archive.groups.iter().map(|g| &g.name).collect();
    let group_ids: BTreeSet<_> = archive.groups.iter().filter_map(|g| g.id.as_ref()).collect();
    if selection.group_ids.iter().any(|id| !group_ids.contains(id)) {
        return Err("Выбранная группа отсутствует в архиве".into());
    }
    let settings: BTreeSet<_> = archive.settings.keys().collect();
    let config_paths: BTreeSet<_> = archive.config.iter().map(|f| &f.path).collect();
    let key_paths: BTreeSet<_> = archive.keys.iter().map(|k| &k.path).collect();
    for name in &selection.profiles {
        if !profile_names.contains(name) {
            return Err("Выбранный профиль отсутствует в архиве".into());
        }
    }
    for name in &selection.groups {
        if !group_names.contains(name) {
            return Err("Выбранная группа отсутствует в архиве".into());
        }
    }
    for key in &selection.settings {
        if !settings.contains(key) {
            return Err("Выбранная настройка отсутствует в архиве".into());
        }
    }
    for path in &selection.config {
        if !config_paths.contains(path) {
            return Err("Выбранный файл конфигурации отсутствует в архиве".into());
        }
    }
    for path in &selection.keys {
        if !key_paths.contains(path) {
            return Err("Выбранный ключ отсутствует в архиве".into());
        }
    }

    #[cfg(unix)]
    let journal: Vec<ImportJournalEntry> = {
        let mut files = Vec::new();
        for file in archive.config.iter().filter(|file| selection.config.contains(&file.path)) {
            let mode = if file.mode == 0 || file.mode & 0o022 != 0 { 0o600 } else { file.mode & 0o777 };
            files.push(transaction::Input::new(file.path.clone(), file.data.as_bytes(), mode, overwrite_config));
        }
        for key in archive.keys.iter().filter(|key| selection.keys.contains(&key.path)) {
            files.push(transaction::Input::new(key.path.clone(), key.private.as_bytes(), 0o600, overwrite_keys));
            if let Some(public) = &key.public {
                files.push(transaction::Input::new(format!("{}.pub", key.path), public.as_bytes(), 0o644, overwrite_keys));
            }
        }
        if !files.is_empty() {
            transaction::restore(home, &files, selection.targets.as_ref(), should_fail)?;
        }
        files
            .iter()
            .map(|entry| ImportJournalEntry {
                path: entry.path.clone(),
                action: "restored",
            })
            .collect()
    };

    #[cfg(windows)]
    let journal: Vec<ImportJournalEntry> = {
        let home = home.canonicalize().map_err(|error| error.to_string())?;
        let mut conflicts = BTreeSet::new();
        let mut captured: BTreeMap<String, Option<FileVersion>> = BTreeMap::new();
        let mut check = |path: &str, overwrite: bool| -> Result<(), String> {
            let (version, blocked) = target_state(&home, path)?;
            if let Some(reason) = blocked {
                return Err(format!("{path}: {reason}"));
            }
            if let Some(preview) = &selection.targets {
                if preview.get(path) != Some(&version) {
                    return Err("Целевой файл изменился после предпросмотра".into());
                }
            }
            if version.is_some() && !overwrite {
                conflicts.insert(path.to_string());
            }
            captured.insert(path.to_string(), version);
            Ok(())
        };
        for file in archive
            .config
            .iter()
            .filter(|file| selection.config.contains(&file.path))
        {
            check(&file.path, overwrite_config)?;
        }
        for key in archive
            .keys
            .iter()
            .filter(|key| selection.keys.contains(&key.path))
        {
            check(&key.path, overwrite_keys)?;
            if key.public.is_some() {
                check(&format!("{}.pub", key.path), overwrite_keys)?;
            }
        }
        if !conflicts.is_empty() {
            return Err(format!(
                "Требуется подтверждение перезаписи: {}",
                conflicts.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }

        let mut staged = Vec::new();
        let mut created = Vec::new();
        let stage_result = (|| {
            for file in archive
                .config
                .iter()
                .filter(|file| selection.config.contains(&file.path))
            {
                let mode = if file.mode == 0 || file.mode & 0o022 != 0 {
                    0o600
                } else {
                    file.mode & 0o777
                };
                stage_relative(
                    &home,
                    &file.path,
                    file.data.as_bytes(),
                    mode,
                    &mut staged,
                    &mut created,
                )?;
            }
            for key in archive
                .keys
                .iter()
                .filter(|key| selection.keys.contains(&key.path))
            {
                stage_relative(
                    &home,
                    &key.path,
                    key.private.as_bytes(),
                    0o600,
                    &mut staged,
                    &mut created,
                )?;
                if let Some(public) = &key.public {
                    let public_path = format!("{}.pub", key.path);
                    stage_relative(
                        &home,
                        &public_path,
                        public.as_bytes(),
                        0o644,
                        &mut staged,
                        &mut created,
                    )?;
                }
            }
            Ok(())
        })();
        if let Err(error) = stage_result {
            let failures = rollback(&mut staged, &created);
            return Err(rollback_error(error, &failures));
        }
        if let Err(error) = commit_staged(&mut staged, &captured, &home, should_fail) {
            let failures = rollback(&mut staged, &created);
            return Err(rollback_error(error, &failures));
        }
        staged
            .iter()
            .map(|entry| ImportJournalEntry {
                path: entry.path.clone(),
                action: "restored",
            })
            .collect()
    };

    let written = archive
        .config
        .iter()
        .filter(|file| selection.config.contains(&file.path))
        .map(|file| file.path.clone())
        .collect();
    let mut keys_written = Vec::new();
    for key in archive
        .keys
        .iter()
        .filter(|key| selection.keys.contains(&key.path))
    {
        keys_written.push(key.path.clone());
        if key.public.is_some() {
            keys_written.push(format!("{}.pub", key.path));
        }
    }

    let selected_profiles = archive
        .profiles
        .iter()
        .filter(|profile| selection.profiles.contains(&profile.alias))
        .cloned()
        .collect();
    let selected_groups = archive
        .groups
        .iter()
        .filter(|group| selection.groups.contains(&group.name)
            || group.id.as_ref().is_some_and(|id| selection.group_ids.contains(id)))
        .cloned()
        .collect();
    let selected_settings = archive
        .settings
        .iter()
        .filter(|(key, _)| selection.settings.contains(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let favourites = archive
        .favourites
        .iter()
        .filter(|alias| selection.profiles.contains(alias))
        .cloned()
        .collect();
    Ok(ImportResult {
        cleanup_pending: false,
        profiles: selected_profiles,
        groups: selected_groups,
        favourites,
        settings: selected_settings,
        workspaces,
        written,
        keys_written,
        journal,
    })
}

const CLOSED: u64 = 1 << 63;
const REVOKED_PREVIEW: &str = "Предпросмотр архива устарел. Выберите архив снова";

struct Pending {
    generation: u64,
    token: String,
    at: Instant,
    archive: Archive,
    targets: TargetVersions,
}

#[derive(Default, Clone)]
pub struct Backup(Arc<BackupState>);

struct BackupState {
    generation: AtomicU64,
    pending: Mutex<Option<Pending>>,
    writes: tokio::sync::Semaphore,
}

impl Default for BackupState {
    fn default() -> Self {
        Self {
            generation: AtomicU64::default(),
            pending: Mutex::default(),
            writes: tokio::sync::Semaphore::new(1),
        }
    }
}

impl Backup {
    pub fn clear(&self) {
        self.invalidate(false);
    }

    pub fn invalidate(&self, closing: bool) {
        if closing {
            self.0.generation.fetch_or(CLOSED, Ordering::AcqRel);
        } else {
            self.0.generation.fetch_add(1, Ordering::AcqRel);
        }
        let state = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            // Moving out the archive keeps zeroization outside the state mutex.
            let revoked = state.0.pending.lock().ok().and_then(|mut pending| {
                let current = state.0.generation.load(Ordering::Acquire);
                if pending.as_ref().is_some_and(|p| p.generation != current) {
                    return pending.take();
                }
                None
            });
            drop(revoked);
        });
    }

    pub async fn drain(&self) {
        let _writes = self.0.writes.acquire().await;
    }

    fn generation(&self) -> Result<u64, String> {
        let generation = self.0.generation.load(Ordering::Acquire);
        if generation & CLOSED != 0 {
            return Err(REVOKED_PREVIEW.into());
        }
        Ok(generation)
    }

    fn check(&self, generation: u64) -> Result<(), String> {
        if self.0.generation.load(Ordering::Acquire) != generation {
            return Err(REVOKED_PREVIEW.into());
        }
        Ok(())
    }

    fn publish(
        &self,
        generation: u64,
        archive: Archive,
        mut preview: Preview,
    ) -> Result<Preview, String> {
        let token = Uuid::new_v4().to_string();
        preview.token = token.clone();
        let previous = {
            let mut pending = self
                .0
                .pending
                .lock()
                .map_err(|_| "Состояние архива недоступно")?;
            self.check(generation)?;
            pending.replace(Pending {
                generation,
                token,
                at: Instant::now(),
                archive,
                targets: std::mem::take(&mut preview.targets),
            })
        };
        drop(previous);
        self.check(generation)?;
        Ok(preview)
    }

    fn discard_preview(&self, token: &str) -> Result<(), String> {
        let removed = {
            let mut slot = self
                .0
                .pending
                .lock()
                .map_err(|_| "Состояние архива недоступно")?;
            if slot.as_ref().is_some_and(|p| p.token == token) {
                slot.take()
            } else {
                None
            }
        };
        drop(removed);
        Ok(())
    }

    fn take(&self, generation: u64, token: &str) -> Result<Pending, String> {
        let mut pending = self
            .0
            .pending
            .lock()
            .map_err(|_| "Состояние архива недоступно")?;
        self.check(generation)?;
        let current = pending
            .as_ref()
            .ok_or("Сначала выберите и проверьте архив")?;
        if current.generation != generation
            || current.token != token
            || current.at.elapsed() > PREVIEW_TTL
        {
            return Err(REVOKED_PREVIEW.into());
        }
        Ok(pending.take().expect("checked pending archive"))
    }

    fn restore(&self, previous: Pending) {
        if let Ok(mut pending) = self.0.pending.lock() {
            if pending.is_none() && self.check(previous.generation).is_ok() {
                *pending = Some(previous);
            }
        }
    }

    async fn prepare_preview(
        &self,
        generation: u64,
        read: impl FnOnce() -> Result<(Archive, Preview), String> + Send + 'static,
    ) -> Result<Preview, String> {
        let (archive, preview) = tokio::task::spawn_blocking(read)
            .await
            .map_err(|error| error.to_string())??;
        self.publish(generation, archive, preview)
    }

    async fn import(
        &self,
        generation: u64,
        token: String,
        work: impl FnOnce(&Archive, &TargetVersions) -> Result<ImportResult, String> + Send + 'static,
    ) -> Result<ImportResult, String> {
        let state = self.clone();
        // Keep ownership through commit or rollback even if IPC is dropped.
        tauri::async_runtime::spawn(async move {
            let _slot = state.0.writes.acquire().await.map_err(|e| e.to_string())?;
            let pending = state.take(generation, &token)?;
            let (pending, result) = tokio::task::spawn_blocking(move || {
                let result = work(&pending.archive, &pending.targets);
                (pending, result)
            })
            .await
            .map_err(|e| e.to_string())?;
            if result.is_err() {
                state.restore(pending);
            }
            state.check(generation)?;
            result
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

#[tauri::command]
pub async fn backup_export(
    state: State<'_, Backup>,
    request: ExportRequest,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<ExportResult, String> {
    let generation = state.generation()?;
    lock.guard(Instant::now())?;
    let home = home()?;
    let state = (*state).clone();
    tauri::async_runtime::spawn(async move {
        let _slot = state.0.writes.acquire().await.map_err(|e| e.to_string())?;
        state.check(generation)?;
        let result = tokio::task::spawn_blocking(move || {
            let _access = transaction::access()?;
            export(&home, request)
        })
            .await
            .map_err(|error| error.to_string())?;
        state.check(generation)?;
        result
    })
    .await
    .map_err(|e| e.to_string())?
}

fn read_preview(home: &Path, path: &str, passphrase: &str) -> Result<(Archive, Preview), String> {
    let raw = path.trim();
    let path = if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    };
    if !path.is_absolute() {
        return Err("Укажите абсолютный путь к архиву".into());
    }
    let metadata = fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("Архив должен быть обычным файлом".into());
    }
    if metadata.len() > MAX_ARCHIVE as u64 {
        return Err("Архив слишком велик".into());
    }
    let file = open_nofollow(&path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_ARCHIVE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_ARCHIVE {
        return Err("Архив слишком велик".into());
    }
    let archive = open(passphrase, &bytes)?;
    let result = preview(home, &archive)?;
    Ok((archive, result))
}

#[tauri::command]
pub async fn backup_preview(
    state: State<'_, Backup>,
    path: String,
    passphrase: String,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<Preview, String> {
    let generation = state.generation()?;
    lock.guard(Instant::now())?;
    valid_passphrase(&passphrase)?;
    state
        .prepare_preview(generation, move || {
            let _access = transaction::access()?;
            read_preview(&home()?, &path, &passphrase)
        })
        .await
}

#[tauri::command]
pub async fn backup_discard_preview(
    state: State<'_, Backup>,
    token: String,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<(), String> {
    lock.guard(Instant::now())?;
    state.discard_preview(&token)
}

#[tauri::command]
pub async fn backup_import(
    state: State<'_, Backup>,
    token: String,
    mut selection: ImportSelection,
    overwrite_config: bool,
    overwrite_keys: bool,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<ImportResult, String> {
    let generation = state.generation()?;
    lock.guard(Instant::now())?;
    let home = home()?;
    let current = (*state).clone();
    state
        .import(generation, token, move |archive, targets| {
            selection.targets = Some(targets.clone());
            import_inner(&home, archive, &selection, overwrite_config, overwrite_keys, |_| current.check(generation).is_err())
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    const PASS: &str = "correct horse battery staple 123";

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("fernruf-test-{}", Uuid::new_v4()));
            fs::create_dir_all(path.join(".ssh")).unwrap();
            Temp(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, relative: &str, text: &str) {
            fs::write(self.0.join(relative), text).unwrap();
        }

        fn read(&self, relative: &str) -> String {
            fs::read_to_string(self.0.join(relative)).unwrap()
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const KEY: &str =
        "-----BEGIN OPENSSH PRIVATE KEY-----\nsynthetic\n-----END OPENSSH PRIVATE KEY-----\n";

    fn request(path: &Path) -> ExportRequest {
        ExportRequest {
            path: path.to_string_lossy().into_owned(),
            passphrase: PASS.into(),
            confirmation: PASS.into(),
            profiles: vec![
                ProfileInput {
                    alias: "alpha".into(),
                    group: Some("work".into()),
                },
                ProfileInput {
                    alias: "../bad".into(),
                    group: None,
                },
            ],
            groups: vec![GroupInput {
                name: "work".into(),
                id: None,
                parent: None,
            }],
            favourites: vec!["alpha".into()],
            settings: BTreeMap::from([
                ("theme".into(), Value::String("light".into())),
                ("unknown".into(), Value::String("ignored".into())),
            ]),
            workspaces: None,
        }
    }

    fn legacy_archive(config: &[(&str, &str)], with_key: bool) -> Archive {
        let group = crate::sync::model::stable_id("group", "work");
        Archive {
            format: FORMAT.into(),
            schema_version: SCHEMA_V2,
            created_at: 1,
            app_version: "0.7.2".into(),
            profiles: vec![ProfileInput { alias: "alpha".into(), group: Some(group.clone()) }],
            groups: vec![GroupInput { name: "work".into(), id: Some(group), parent: None }],
            favourites: vec!["alpha".into()],
            settings: BTreeMap::from([("theme".into(), Value::String("light".into()))]),
            workspaces: None,
            config: config.iter().map(|(path, data)| ArchiveFile {
                path: (*path).into(), data: (*data).into(), mode: 0o600,
            }).collect(),
            keys: if with_key {
                vec![ArchiveKey {
                    path: ".ssh/id_test".into(),
                    private: KEY.into(),
                    public: Some("ssh-ed25519 SYNTHETIC\n".into()),
                }]
            } else {
                Vec::new()
            },
        }
    }

    #[test]
    fn clear_and_page_reload_revoke_previews_that_finish_late() {
        let home = Temp::new();
        let state = Backup::default();
        for clear in [Backup::clear, |state: &Backup| state.invalidate(false)] {
            let generation = state.generation().unwrap();
            let archive = legacy_archive(&[], false);
            let output = preview(home.path(), &archive).unwrap();
            let blocked = state.0.pending.lock().unwrap();
            let started = Instant::now();
            clear(&state);
            assert!(started.elapsed() < Duration::from_millis(150));
            drop(blocked);
            assert!(state.publish(generation, archive, output).is_err());
            assert!(state.0.pending.lock().unwrap().is_none());
        }
        let generation = state.generation().unwrap();
        let archive = legacy_archive(&[], false);
        let output = preview(home.path(), &archive).unwrap();
        let token = state.publish(generation, archive, output).unwrap().token;
        state.invalidate(true);
        assert!(state.generation().is_err());
        assert!(state.take(generation, &token).is_err());
    }

    #[test]
    fn import_keeps_retry_and_does_not_restore_after_revocation() {
        tauri::async_runtime::block_on(async {
            let home = Temp::new();
            let state = Backup::default();
            let generation = state.generation().unwrap();
            let archive = legacy_archive(&[], false);
            let output = preview(home.path(), &archive).unwrap();
            let token = state.publish(generation, archive, output).unwrap().token;
            let error = state
                .import(
                    generation,
                    token.clone(),
                    |_, _| Err("fixture rollback".into()),
                )
                .await
                .err()
                .unwrap();
            assert_eq!(error, "fixture rollback");
            assert!(state.0.pending.lock().unwrap().is_some());

            let (entered, waiting) = tokio::sync::oneshot::channel();
            let (resume, paused) = std::sync::mpsc::channel();
            let worker = state.clone();
            let operation = tokio::spawn(async move {
                worker
                    .import(generation, token, move |_, _| {
                        entered.send(()).unwrap();
                        paused.recv().unwrap();
                        Err("fixture rollback".into())
                    })
                    .await
            });
            tokio::time::timeout(Duration::from_secs(2), waiting)
                .await
                .unwrap()
                .unwrap();
            let started = Instant::now();
            state.clear();
            assert!(started.elapsed() < Duration::from_millis(150));
            assert!(
                tokio::time::timeout(Duration::from_millis(25), state.drain())
                    .await
                    .is_err()
            );
            resume.send(()).unwrap();
            assert_eq!(operation.await.unwrap().err().unwrap(), REVOKED_PREVIEW);
            assert!(state.0.pending.lock().unwrap().is_none());
            tokio::time::timeout(Duration::from_secs(2), state.drain())
                .await
                .unwrap();
        });
    }

    #[test]
    fn in_flight_archive_reads_and_decryption_cannot_republish_a_revoked_preview() {
        tauri::async_runtime::block_on(async {
            let home = Temp::new();
            let path = home.path().join("archive.fernbackup");
            fs::write(
                &path,
                seal(PASS, &legacy_archive(&[], false)).unwrap().as_slice(),
            )
            .unwrap();
            let state = Backup::default();
            for before_read in [true, false] {
                let generation = state.generation().unwrap();
                let (entered, waiting) = tokio::sync::oneshot::channel();
                let (resume, paused) = std::sync::mpsc::channel();
                let worker = state.clone();
                let root = home.path().to_path_buf();
                let filename = path.to_string_lossy().into_owned();
                let task = tokio::spawn(async move {
                    worker
                        .prepare_preview(generation, move || {
                            let pause = || {
                                entered.send(()).unwrap();
                                paused.recv_timeout(Duration::from_secs(8)).unwrap();
                            };
                            if before_read {
                                pause();
                                read_preview(&root, &filename, PASS)
                            } else {
                                let archive = read_preview(&root, &filename, PASS)?;
                                pause();
                                Ok(archive)
                            }
                        })
                        .await
                });
                tokio::time::timeout(Duration::from_secs(12), waiting)
                    .await
                    .unwrap()
                    .unwrap();
                if before_read {
                    state.invalidate(false);
                } else {
                    state.clear();
                }
                resume.send(()).unwrap();
                assert_eq!(task.await.unwrap().err().unwrap(), REVOKED_PREVIEW);
                assert!(state.0.pending.lock().unwrap().is_none());
            }
            // Once the App Lock guard admits another operation, it captures the new generation.
            let generation = state.generation().unwrap();
            let root = home.path().to_path_buf();
            let filename = path.to_string_lossy().into_owned();
            let result = state
                .prepare_preview(generation, move || read_preview(&root, &filename, PASS))
                .await
                .unwrap();
            assert!(state.take(generation, &result.token).is_ok());
        });
    }

    #[test]
    fn rollback_retains_writer_ownership_during_revocation() {
        tauri::async_runtime::block_on(async {
            let home = Temp::new();
            home.write(".ssh/config", "Host first\n");
            let state = Backup::default();
            let generation = state.generation().unwrap();
            let archive = legacy_archive(&[(".ssh/config", "Host second\n")], true);
            let output = preview(home.path(), &archive).unwrap();
            let token = state.publish(generation, archive, output).unwrap().token;
            let (entered_commit, waiting_commit) = tokio::sync::oneshot::channel();
            let (finish_commit, paused_commit) = std::sync::mpsc::channel();
            let (entered_rollback, waiting_rollback) = tokio::sync::oneshot::channel();
            let (finish_rollback, paused_rollback) = std::sync::mpsc::channel();
            let worker = state.clone();
            let root = home.path().to_path_buf();
            let mut commit = Some(entered_commit);
            let mut rollback = Some(entered_rollback);
            let first = tokio::spawn(async move {
                worker
                    .import(generation, token, move |archive, _| {
                        let selection = ImportSelection {
                            profiles: vec![],
                            groups: vec![],
                            settings: vec![],
                            workspaces: false,
                            config: vec![".ssh/config".into()],
                            keys: vec![".ssh/id_test".into()],
                            ..Default::default()
                        };
                        import_inner(&root, archive, &selection, true, true, |index| {
                            if index == 0 {
                                commit.take().unwrap().send(()).unwrap();
                                paused_commit.recv_timeout(Duration::from_secs(8)).unwrap();
                            }
                            if index == 2 {
                                rollback.take().unwrap().send(()).unwrap();
                                paused_rollback
                                    .recv_timeout(Duration::from_secs(8))
                                    .unwrap();
                                return true;
                            }
                            false
                        })
                    })
                    .await
            });
            tokio::time::timeout(Duration::from_secs(4), waiting_commit)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(home.read(".ssh/config"), "Host first\n");
            finish_commit.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(4), waiting_rollback)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(home.read(".ssh/config"), "Host second\n");

            state.clear();
            let generation = state.generation().unwrap();
            let archive = legacy_archive(&[], false);
            let output = preview(home.path(), &archive).unwrap();
            let token = state.publish(generation, archive, output).unwrap().token;
            let (entered_second, mut waiting_second) = tokio::sync::oneshot::channel();
            let worker = state.clone();
            let root = home.path().to_path_buf();
            let second = tokio::spawn(async move {
                worker
                    .import(generation, token, move |_, _| {
                        entered_second.send(()).unwrap();
                        assert_eq!(
                            fs::read_to_string(root.join(".ssh/config")).unwrap(),
                            "Host first\n"
                        );
                        Err("fixture retry".into())
                    })
                    .await
            });
            assert!(
                tokio::time::timeout(Duration::from_millis(50), &mut waiting_second)
                    .await
                    .is_err()
            );
            finish_rollback.send(()).unwrap();
            assert_eq!(first.await.unwrap().err().unwrap(), REVOKED_PREVIEW);
            tokio::time::timeout(Duration::from_secs(4), waiting_second)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(second.await.unwrap().err().unwrap(), "fixture retry");
            assert!(state.0.pending.lock().unwrap().is_some());
            assert!(!home.path().join(".ssh/id_test").exists());
        });
    }

    fn sample(home: &Temp) {
        let archive = legacy_archive(&[(".ssh/config", "Host alpha\n  HostName alpha.example\n")], true);
        let path = home.path().join("backup.fernbackup");
        let bytes = seal(PASS, &archive).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            OpenOptions::new().create_new(true).write(true).mode(0o600).open(path)
                .unwrap().write_all(&bytes).unwrap();
        }
        #[cfg(windows)]
        {
            let mut file = crate::platform::windows::file::private_file_new(&path).unwrap();
            file.write_all(&bytes).unwrap();
        }
    }

    #[test]
    fn legacy_schema_1_archive_still_opens_and_is_upgraded() {
        // An archive written by an earlier build: groups identified by name, no ids,
        // no nesting, no favourites. It must open and become schema 2 on read.
        let legacy = Archive {
            format: FORMAT.into(),
            schema_version: SCHEMA_V1,
            created_at: 1,
            app_version: "0.6.3".into(),
            profiles: vec![ProfileInput { alias: "alpha".into(), group: Some("work".into()) }],
            groups: vec![GroupInput { name: "work".into(), id: None, parent: None }],
            favourites: Vec::new(),
            settings: BTreeMap::from([("theme".into(), Value::String("dark".into()))]),
            workspaces: None,
            config: Vec::new(),
            keys: Vec::new(),
        };
        // The schema-1 rules accept a group referenced by name.
        legacy.validate().unwrap();
        let bytes = seal(PASS, &legacy).unwrap();
        let opened = open(PASS, &bytes).unwrap();
        assert_eq!(opened.schema_version, SCHEMA_V2, "upgraded on read");
        let work = &opened.groups[0];
        assert_eq!(work.name, "work");
        let id = work.id.clone().expect("legacy group gets a stable id");
        assert_eq!(id, crate::sync::model::stable_id("group", "work"));
        assert_eq!(opened.profiles[0].group.as_deref(), Some(id.as_str()), "profile now references the id");
        opened.validate().unwrap();
        assert!(opened.favourites.is_empty());
    }

    #[test]
    fn nested_groups_and_favourites_survive_a_round_trip() {
        let home = Temp::new();
        home.write(".ssh/config", "Host alpha\n  HostName alpha.example\nHost beta\n  HostName beta.example\n");
        let parent = crate::sync::model::stable_id("group", "prod");
        let child = Uuid::new_v4().to_string();
        let path = home.path().join("backup.fernbackup");
        let mut req = request(&path);
        req.profiles.push(ProfileInput { alias: "beta".into(), group: Some(child.clone()) });
        req.profiles[0].group = Some(parent.clone());
        req.groups = vec![
            GroupInput { name: "prod".into(), id: Some(parent.clone()), parent: None },
            GroupInput { name: "prod".into(), id: Some(child.clone()), parent: Some(parent.clone()) },
        ];
        req.favourites = vec!["beta".into(), "ghost".into()];
        export(home.path(), req).unwrap();
        let opened = open(PASS, &fs::read(&path).unwrap()).unwrap();
        assert_eq!(opened.groups.len(), 2);
        let api = opened.groups.iter().find(|g| g.id.as_ref() == Some(&child)).unwrap();
        assert_eq!(api.id.as_deref(), Some(child.as_str()));
        assert_eq!(api.parent.as_deref(), Some(parent.as_str()));
        let beta = opened.profiles.iter().find(|p| p.alias == "beta").unwrap();
        assert_eq!(beta.group.as_deref(), Some(child.as_str()));
        let target = Temp::new();
        let selection = ImportSelection {
            group_ids: vec![child.clone()],
            profiles: vec!["beta".into()],
            ..Default::default()
        };
        let imported = import(target.path(), &opened, &selection, false, false).unwrap();
        assert_eq!(imported.groups.len(), 1);
        assert_eq!(imported.groups[0].id.as_ref(), Some(&child));
        assert_eq!(imported.profiles[0].group.as_ref(), Some(&child));
        // A favourite without its server in the archive is dropped rather than dangling.
        assert_eq!(opened.favourites, vec!["beta".to_string()]);
    }

    #[test]
    fn schema_2_rejects_groups_without_ids_and_dangling_parents() {
        let mut archive = Archive {
            format: FORMAT.into(),
            schema_version: SCHEMA_V2,
            created_at: 1,
            app_version: "0.7.0".into(),
            profiles: Vec::new(),
            groups: vec![GroupInput { name: "a".into(), id: None, parent: None }],
            favourites: Vec::new(),
            settings: BTreeMap::new(),
            workspaces: None,
            config: Vec::new(),
            keys: Vec::new(),
        };
        assert!(archive.validate().is_err(), "schema 2 requires group ids");
        let id = Uuid::new_v4().to_string();
        archive.groups[0].id = Some(id.clone());
        archive.groups[0].parent = Some(id.clone());
        assert!(archive.validate().is_err(), "a group is its own parent");
        archive.groups[0].parent = Some(Uuid::new_v4().to_string());
        assert!(archive.validate().is_err(), "parent must exist");
        archive.groups[0].parent = None;
        archive.profiles.push(ProfileInput { alias: "x".into(), group: Some("by-name".into()) });
        assert!(archive.validate().is_err(), "schema 2 references groups by id");
    }

    #[test]
    fn encrypted_archive_round_trips_and_restores_permissions() {
        let source = Temp::new();
        sample(&source);

        let bytes = fs::read(source.path().join("backup.fernbackup")).unwrap();
        assert_eq!(&bytes[..10], b"FERNRUFBK1");
        assert!(!bytes.windows(KEY.len()).any(|w| w == KEY.as_bytes()));
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(source.path().join("backup.fernbackup"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        #[cfg(windows)]
        crate::platform::windows::file::private_file(
            &source.path().join("backup.fernbackup"),
            false,
        )
        .unwrap();

        let archive = open(PASS, &bytes).unwrap();
        assert_eq!(archive.profiles[0].alias, "alpha");
        assert_eq!(archive.keys.len(), 1);

        let target = Temp::new();
        let selection = ImportSelection {
            profiles: vec!["alpha".into()],
            groups: vec!["work".into()],
            settings: vec!["theme".into()],
            workspaces: false,
            config: vec![".ssh/config".into()],
            keys: vec![".ssh/id_test".into()],
            ..Default::default()
        };
        let imported = import(target.path(), &archive, &selection, false, false).unwrap();
        assert_eq!(imported.profiles.len(), 1);
        assert_eq!(imported.written, vec![".ssh/config"]);
        assert_eq!(
            imported.keys_written,
            vec![".ssh/id_test", ".ssh/id_test.pub"]
        );
        assert_eq!(
            imported
                .journal
                .iter()
                .map(|entry| entry.path.as_str())
                .collect::<Vec<_>>(),
            vec![".ssh/config", ".ssh/id_test", ".ssh/id_test.pub"]
        );
        assert_eq!(target.read(".ssh/id_test"), KEY);
        assert_eq!(target.read(".ssh/id_test.pub"), "ssh-ed25519 SYNTHETIC\n");
        #[cfg(unix)]
        {
            assert_eq!(
                fs::metadata(target.path().join(".ssh/id_test"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(target.path().join(".ssh/id_test.pub"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o644
            );
        }
        #[cfg(windows)]
        {
            for name in [".ssh/id_test", ".ssh/id_test.pub"] {
                crate::platform::windows::file::private_file(
                    &target.path().join(name),
                    false,
                )
                .unwrap();
            }
        }
    }

    #[test]
    fn passphrase_policy_is_enforced_before_writing() {
        let source = Temp::new();
        let path = source.path().join("policy.fernbackup");
        let mut short = request(&path);
        short.passphrase = "too short".into();
        short.confirmation = short.passphrase.clone();
        assert!(export(source.path(), short).unwrap_err().contains("20"));
        let mut mismatch = request(&path);
        mismatch.confirmation = "another correct horse battery staple".into();
        assert!(
            export(source.path(), mismatch)
                .unwrap_err()
                .contains("не совпадают")
        );
        assert!(!path.exists());
    }

    #[test]
    fn backup_preserves_existing_archive_and_confirms_preview_version() {
        let target = Temp::new();
        let path = target.path().join("existing.fernbackup");
        fs::write(&path, "original archive").unwrap();
        assert!(export(target.path(), request(&path)).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "original archive");

        let archive = legacy_archive(&[(".ssh/config", "Host incoming\n")], false);
        target.write(".ssh/config", "Host previous\n");
        let preview = preview(target.path(), &archive).unwrap();
        target.write(".ssh/config", "Host latest-edit\n");
        let selection = ImportSelection {
            config: vec![".ssh/config".into()],
            targets: Some(preview.targets),
            ..Default::default()
        };
        assert!(import(target.path(), &archive, &selection, true, false).is_err());
        assert_eq!(target.read(".ssh/config"), "Host latest-edit\n");
    }

    #[test]
    fn newly_created_restore_target_is_kept_without_overwrite_consent() {
        let target = Temp::new();
        let archive = legacy_archive(&[(".ssh/config", "Host incoming\n")], false);
        let selection = ImportSelection { config: vec![".ssh/config".into()], ..Default::default() };
        let result = import_inner(target.path(), &archive, &selection, false, false, |_| {
            target.write(".ssh/config", "Host newer\n");
            false
        });
        assert!(result.is_err());
        assert_eq!(target.read(".ssh/config"), "Host newer\n");
    }

    #[test]
    fn export_accepts_unicode_spaces_and_nested_directories() {
        let source = Temp::new();
        let directory = source
            .path()
            .join("Внешний диск")
            .join("Резервные копии с пробелами");
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("архив 2026.fernbackup");
        let result = export(source.path(), request(&path)).unwrap();
        assert_eq!(result.bytes, fs::metadata(&path).unwrap().len());
        assert!(path.is_file());
    }

    #[test]
    fn wrong_passphrase_and_corruption_are_rejected() {
        let source = Temp::new();
        sample(&source);
        let bytes = fs::read(source.path().join("backup.fernbackup")).unwrap();
        assert!(open("this passphrase is not correct", &bytes).is_err());
        let mut broken = bytes.clone();
        let last = broken.len() - 1;
        broken[last] ^= 0xff;
        assert!(open(PASS, &broken).is_err());
        assert!(open(PASS, b"FERNRUFBK1short").is_err());
    }

    #[test]
    fn new_backup_only_exports_app_data_and_restores_layout_on_selection() {
        let source = Temp::new();
        source.write(".ssh/config", "Host alpha\n ProxyCommand synthetic-password\n");
        source.write(".ssh/id_test", KEY);
        let path = source.path().join("workspaces.fernbackup");
        let snapshot = crate::workspace_snapshot::example();
        let mut req = request(&path);
        req.workspaces = Some(snapshot.clone());
        let result = export(source.path(), req).unwrap();
        assert_eq!(result.profiles, 1);
        let bytes = fs::read(path).unwrap();
        assert!(!bytes.windows(b"sync-fixture-host".len()).any(|w| w == b"sync-fixture-host"));
        let archive = open(PASS, &bytes).unwrap();
        assert_eq!(archive.schema_version, SCHEMA_VERSION);
        assert!(archive.config.is_empty());
        assert!(archive.keys.is_empty());

        let target = Temp::new();
        assert_eq!(preview(target.path(), &archive).unwrap().workspaces,
            Some(vec![None, Some("Команда".into())]));
        let mut selection = ImportSelection::default();
        assert!(import(target.path(), &archive, &selection, false, false).unwrap().workspaces.is_none());
        selection.workspaces = true;
        let result = import(target.path(), &archive, &selection, false, false).unwrap();
        assert_eq!(result.workspaces, Some(snapshot));
        assert!(result.journal.is_empty());
        assert!(fs::read_dir(target.path().join(".ssh")).unwrap().next().is_none());
    }

    #[test]
    fn validates_against_path_traversal() {
        let archive = Archive {
            format: FORMAT.into(),
            schema_version: SCHEMA_V2,
            created_at: 1,
            app_version: "test".into(),
            profiles: Vec::new(),
            groups: Vec::new(),
            favourites: Vec::new(),
            settings: BTreeMap::new(),
            workspaces: None,
            config: vec![ArchiveFile {
                path: ".ssh/../../escape".into(),
                data: "x".into(),
                mode: 0o600,
            }],
            keys: Vec::new(),
        };
        assert!(archive.validate().is_err());
        let mut absolute = archive;
        absolute.config[0].path = "/etc/passwd".into();
        assert!(absolute.validate().is_err());
        let mut valid = absolute;
        valid.config.clear();
        valid.keys.push(ArchiveKey {
            path: ".ssh/../../id_rsa".into(),
            private: KEY.into(),
            public: None,
        });
        assert!(valid.validate().is_err());
    }

    #[test]
    fn refuses_overwrite_without_confirmation_and_preserves_existing_file() {
        let source = Temp::new();
        sample(&source);
        let archive = open(
            PASS,
            &fs::read(source.path().join("backup.fernbackup")).unwrap(),
        )
        .unwrap();
        let target = Temp::new();
        target.write(".ssh/config", "Host existing\n");
        let selection = ImportSelection {
            profiles: Vec::new(),
            groups: Vec::new(),
            settings: Vec::new(),
            workspaces: false,
            config: vec![".ssh/config".into()],
            keys: Vec::new(),
            ..Default::default()
        };
        let error = import(target.path(), &archive, &selection, false, false).unwrap_err();
        assert!(error.contains("Требуется подтверждение"));
        assert_eq!(target.read(".ssh/config"), "Host existing\n");
        import(target.path(), &archive, &selection, true, false).unwrap();
        assert_eq!(
            target.read(".ssh/config"),
            "Host alpha\n  HostName alpha.example\n"
        );
    }

    #[test]
    fn refuses_symlinked_destinations() {
        let source = Temp::new();
        sample(&source);
        let archive = open(
            PASS,
            &fs::read(source.path().join("backup.fernbackup")).unwrap(),
        )
        .unwrap();
        let target = Temp::new();
        let outside = target.path().join("outside");
        fs::write(&outside, "do not touch").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, target.path().join(".ssh/id_test")).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_file(&outside, target.path().join(".ssh/id_test")).is_err() {
            // Creating symlinks needs developer mode or SeCreateSymbolicLinkPrivilege.
            return;
        }
        let selection = ImportSelection {
            profiles: Vec::new(),
            groups: Vec::new(),
            settings: Vec::new(),
            workspaces: false,
            config: Vec::new(),
            keys: vec![".ssh/id_test".into()],
            ..Default::default()
        };
        let error = import(target.path(), &archive, &selection, false, true).unwrap_err();
        assert!(error.contains("символическая ссылка"));
        assert_eq!(fs::read_to_string(outside).unwrap(), "do not touch");

        let home = std::env::temp_dir().join(format!("fernruf-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&home).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(target.path().join(".ssh"), home.join(".ssh")).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir(target.path().join(".ssh"), home.join(".ssh")).is_err() {
            let _ = fs::remove_dir_all(home);
            return;
        }
        let error = import(&home, &archive, &selection, false, true).unwrap_err();
        assert!(error.contains("Символическая ссылка"));
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn failed_commit_rolls_back_all_files_without_plaintext_backups() {
        let source = Temp::new();
        sample(&source);
        let archive = open(
            PASS,
            &fs::read(source.path().join("backup.fernbackup")).unwrap(),
        )
        .unwrap();
        let target = Temp::new();
        let old_key = "-----BEGIN OPENSSH PRIVATE KEY-----\nsynthetic-old\n-----END OPENSSH PRIVATE KEY-----\n";
        target.write(".ssh/config", "Host existing\n");
        target.write(".ssh/id_test", old_key);
        let selection = ImportSelection {
            profiles: Vec::new(),
            groups: Vec::new(),
            settings: Vec::new(),
            workspaces: false,
            config: vec![".ssh/config".into()],
            keys: vec![".ssh/id_test".into()],
            ..Default::default()
        };
        // Config and the private key commit, then the public key fails.
        let error =
            import_inner(target.path(), &archive, &selection, true, true, |index| index == 2).unwrap_err();
        assert!(error.contains("Изменения откатаны"));
        assert_eq!(target.read(".ssh/config"), "Host existing\n");
        assert_eq!(target.read(".ssh/id_test"), old_key);
        assert!(!target.path().join(".ssh/id_test.pub").exists());
        let names: Vec<_> = fs::read_dir(target.path().join(".ssh"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names
                .iter()
                .all(|name| !name.contains("fernruf-import") && !name.ends_with(".bak")),
            "{names:?}"
        );
    }

    #[test]
    fn selective_import_writes_only_requested_files() {
        let legacy = legacy_archive(
            &[(".ssh/config", "Include extra\n"), (".ssh/extra", "Host beta\n")],
            false,
        );
        let archive = open(PASS, &seal(PASS, &legacy).unwrap()).unwrap();
        assert_eq!(archive.config.len(), 2);
        let target = Temp::new();
        let selection = ImportSelection {
            profiles: Vec::new(),
            groups: Vec::new(),
            settings: Vec::new(),
            workspaces: false,
            config: vec![".ssh/extra".into()],
            keys: Vec::new(),
            ..Default::default()
        };
        let imported = import(target.path(), &archive, &selection, false, false).unwrap();
        assert_eq!(imported.written, vec![".ssh/extra"]);
        assert!(target.path().join(".ssh/extra").is_file());
        assert!(!target.path().join(".ssh/config").exists());
    }
}
