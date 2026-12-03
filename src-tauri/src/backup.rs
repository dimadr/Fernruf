use crate::ssh_runner::valid_alias;
use crate::sync::crypto;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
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
const SCHEMA_VERSION: u32 = 2;
const SCHEMA_V1: u32 = 1;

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
    /// Brings an older archive to the current schema in place. Schema 1 named groups
    /// by their display name; schema 2 gives each a stable id derived from that name,
    /// the same key synchronisation uses for groups created without an explicit id.
    fn upgrade(&mut self) {
        if self.schema_version >= SCHEMA_VERSION {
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
        self.schema_version = SCHEMA_VERSION;
    }

    fn validate(&self) -> Result<(), String> {
        if self.format != FORMAT || self.created_at < 0 || !(SCHEMA_V1..=SCHEMA_VERSION).contains(&self.schema_version) {
            return Err("Неподдерживаемый или повреждённый архив".into());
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
            if !valid_text(&group.name, 128) || !names.insert(group.name.as_str()) {
                return Err("Некорректная или повторяющаяся группа в архиве".into());
            }
            match &group.id {
                None if self.schema_version >= SCHEMA_VERSION => {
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
            if self.schema_version < SCHEMA_VERSION {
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
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| "HOME не задан".into())
}

fn open_nofollow(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(nix::libc::O_NOFOLLOW);
    }
    options.open(path)
}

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

fn collect_config(home: &Path) -> Result<Vec<ArchiveFile>, String> {
    let home = home.canonicalize().map_err(|error| error.to_string())?;
    let config = home.join(".ssh/config");
    match fs::symlink_metadata(&config) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {}
        Ok(_) => return Err("SSH config должен быть обычным файлом".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    }
    let mut files = Vec::new();
    let mut total = 0usize;
    for path in crate::ssh_config::config_files(&home)? {
        let relative = match path.strip_prefix(&home) {
            Ok(relative) => relative.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        if !relative.starts_with(".ssh/") {
            continue;
        }
        let raw = home.join(&relative);
        let metadata = fs::symlink_metadata(&raw).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            continue;
        }
        let data = read_limited(&raw, MAX_FILE)?;
        total = total
            .checked_add(data.len())
            .filter(|total| *total <= MAX_PLAIN)
            .ok_or("SSH config слишком велик")?;
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            let mode = metadata.permissions().mode() & 0o777;
            if mode & 0o022 == 0 { mode } else { 0o600 }
        };
        #[cfg(not(unix))]
        let mode = 0o600;
        files.push(ArchiveFile {
            path: relative,
            data,
            mode,
        });
    }
    Ok(files)
}

fn collect_keys(home: &Path, selected: &[String]) -> Result<Vec<ArchiveKey>, String> {
    if selected.len() > MAX_KEYS {
        return Err("Выбрано слишком много ключей".into());
    }
    let home = home.canonicalize().map_err(|error| error.to_string())?;
    let mut keys = Vec::new();
    let mut seen = BTreeSet::new();
    for relative in selected {
        let relative_path = safe_relative(relative)?;
        if !seen.insert(relative.clone()) {
            continue;
        }
        let path = home.join(&relative_path);
        let metadata = fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err("Выбранный SSH-ключ должен быть обычным файлом".into());
        }
        if metadata.len() > MAX_KEY as u64 {
            return Err("SSH-ключ слишком велик".into());
        }
        let private = read_limited(&path, MAX_KEY)?;
        if !is_private_key(&private) {
            return Err("Выбранный файл не является приватным SSH-ключом".into());
        }
        let public_path = format!("{relative}.pub");
        let public = match fs::symlink_metadata(home.join(&public_path)) {
            Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {
                Some(read_limited(&home.join(public_path), MAX_KEY)?)
            }
            Ok(_) => None,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.to_string()),
        };
        keys.push(ArchiveKey {
            path: relative.clone(),
            private,
            public,
        });
    }
    Ok(keys)
}

#[derive(Serialize)]
pub struct KeyCandidate {
    pub path: String,
    pub bytes: u64,
    pub has_public: bool,
}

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
    #[serde(default)]
    pub include_config: bool,
    #[serde(default)]
    pub include_keys: bool,
    #[serde(default)]
    pub keys: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ExportResult {
    pub path: String,
    pub bytes: u64,
    pub profiles: usize,
    pub groups: usize,
    pub settings: usize,
    pub config_files: usize,
    pub keys: usize,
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
    if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        return Err("Нельзя записывать архив через символическую ссылку".into());
    }
    if fs::symlink_metadata(&path).is_ok_and(|metadata| !metadata.is_file()) {
        return Err("Путь архива не является файлом".into());
    }
    Ok(parent
        .canonicalize()
        .map_err(|error| error.to_string())?
        .join(name))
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
        config: if request.include_config {
            collect_config(home)?
        } else {
            Vec::new()
        },
        keys: if request.include_keys {
            collect_keys(home, &request.keys)?
        } else {
            Vec::new()
        },
    };
    let bytes = seal(&request.passphrase, &archive)?;
    let mut temp = path.clone();
    let name = temp
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("archive");
    temp.set_file_name(format!(".{name}.tmp-{}", Uuid::new_v4()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(|error| error.to_string())?;
        file.write_all(&bytes).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))
                .map_err(|error| error.to_string())?;
        }
        fs::rename(&temp, &path).map_err(|error| error.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result?;
    let bytes = fs::metadata(&path)
        .map_err(|error| error.to_string())?
        .len();
    Ok(ExportResult {
        path: path.to_string_lossy().into_owned(),
        bytes,
        profiles: archive.profiles.len(),
        groups: archive.groups.len(),
        settings: archive.settings.len(),
        config_files: archive.config.len(),
        keys: archive.keys.len(),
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
    pub groups: Vec<String>,
    pub settings: Vec<String>,
    pub config: Vec<PreviewFile>,
    pub keys: Vec<PreviewKey>,
}

fn target_state(home: &Path, relative: &str) -> Result<(bool, Option<String>), String> {
    let path = safe_relative(relative)?;
    let mut current = home.to_path_buf();
    let parts: Vec<_> = path.components().collect();
    for part in &parts[..parts.len().saturating_sub(1)] {
        let Component::Normal(name) = part else {
            return Err("Недопустимый путь в архиве".into());
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Ok((false, Some("Символическая ссылка в пути".into())));
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Ok((false, Some("Компонент пути не является каталогом".into())));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.to_string()),
        }
    }
    match fs::symlink_metadata(home.join(path)) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Ok((false, Some("Целевой файл — символическая ссылка".into())))
        }
        Ok(metadata) if !metadata.is_file() => {
            Ok((false, Some("Целевой путь не является файлом".into())))
        }
        Ok(_) => Ok((true, None)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok((false, None)),
        Err(error) => Err(error.to_string()),
    }
}

fn preview(home: &Path, archive: &Archive) -> Result<Preview, String> {
    archive.validate()?;
    let home = home.canonicalize().map_err(|error| error.to_string())?;
    let mut config = Vec::new();
    for file in &archive.config {
        let (exists, blocked) = target_state(&home, &file.path)?;
        config.push(PreviewFile {
            path: file.path.clone(),
            bytes: file.data.len() as u64,
            exists,
            blocked,
        });
    }
    let mut keys = Vec::new();
    for key in &archive.keys {
        let (exists, blocked) = target_state(&home, &key.path)?;
        let public_path = format!("{}.pub", key.path);
        let (public_exists, public_blocked) = if key.public.is_some() {
            target_state(&home, &public_path)?
        } else {
            (false, None)
        };
        keys.push(PreviewKey {
            path: key.path.clone(),
            bytes: key.private.len() as u64,
            has_public: key.public.is_some(),
            exists,
            public_exists,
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
        groups: archive
            .groups
            .iter()
            .map(|group| group.name.clone())
            .collect(),
        settings: archive.settings.keys().cloned().collect(),
        config,
        keys,
    })
}

#[derive(Deserialize, Default)]
pub struct ImportSelection {
    #[serde(default)]
    pub profiles: Vec<String>,
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default)]
    pub settings: Vec<String>,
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
    pub profiles: Vec<ProfileInput>,
    pub groups: Vec<GroupInput>,
    /// Favourites whose server is part of the imported selection.
    pub favourites: Vec<String>,
    pub settings: BTreeMap<String, Value>,
    pub written: Vec<String>,
    pub keys_written: Vec<String>,
    pub journal: Vec<ImportJournalEntry>,
}

struct StagedFile {
    path: String,
    target: PathBuf,
    temp: PathBuf,
    original: Option<Zeroizing<Vec<u8>>>,
    original_mode: u32,
    committed: bool,
}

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

fn ensure_parent(home: &Path, relative: &Path, created: &mut Vec<PathBuf>) -> Result<(), String> {
    let parent = relative.parent().ok_or("Некорректный путь в архиве")?;
    let mut current = home.to_path_buf();
    for part in parent.components() {
        let Component::Normal(name) = part else {
            return Err("Недопустимый путь в архиве".into());
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err("Символическая ссылка в целевом пути".into());
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err("Целевой путь не является каталогом".into());
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut builder = fs::DirBuilder::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    builder.mode(0o700);
                }
                builder
                    .create(&current)
                    .map_err(|error| error.to_string())?;
                created.push(current.clone());
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

fn temp_path(target: &Path) -> Result<PathBuf, String> {
    let parent = target.parent().ok_or("Некорректный путь в архиве")?;
    let name = target.file_name().ok_or("Некорректный путь в архиве")?;
    Ok(parent.join(format!(
        ".{}.fernruf-import-{}",
        name.to_string_lossy(),
        Uuid::new_v4()
    )))
}

fn create_temp(path: &Path, mode: u32) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode).custom_flags(nix::libc::O_NOFOLLOW);
    }
    let file = options.open(path).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|error| error.to_string())?;
    }
    Ok(file)
}

fn sync_parent(path: &Path) {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        let _ = File::open(parent).and_then(|file| file.sync_all());
    }
}

fn write_atomic(path: &Path, data: &[u8], mode: u32) -> Result<(), String> {
    let temp = temp_path(path)?;
    let result = (|| {
        let mut file = create_temp(&temp, mode)?;
        file.write_all(data).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        drop(file);
        fs::rename(&temp, path).map_err(|error| error.to_string())?;
        sync_parent(path);
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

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
        Ok(metadata) => {
            #[cfg(unix)]
            let original_mode = {
                use std::os::unix::fs::PermissionsExt;
                metadata.permissions().mode() & 0o777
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

fn commit_staged(staged: &mut [StagedFile], fail_after: Option<usize>) -> Result<(), String> {
    for (index, entry) in staged.iter_mut().enumerate() {
        if fail_after == Some(index) {
            return Err(format!("Не удалось записать {}", entry.path));
        }
        if fs::symlink_metadata(&entry.target)
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(format!("{}: символическая ссылка", entry.path));
        }
        fs::rename(&entry.temp, &entry.target)
            .map_err(|error| format!("{}: {error}", entry.path))?;
        entry.committed = true;
        sync_parent(&entry.target);
    }
    Ok(())
}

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

fn rollback_error(error: String, failures: &[String]) -> String {
    if failures.is_empty() {
        format!("{error}. Изменения откатаны")
    } else {
        format!("{error}. Откат неполный: {}", failures.join("; "))
    }
}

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
        None,
    )
}

fn import_inner(
    home: &Path,
    archive: &Archive,
    selection: &ImportSelection,
    overwrite_config: bool,
    overwrite_keys: bool,
    fail_after: Option<usize>,
) -> Result<ImportResult, String> {
    archive.validate()?;
    let home = home.canonicalize().map_err(|error| error.to_string())?;
    let profile_names: BTreeSet<_> = archive.profiles.iter().map(|p| &p.alias).collect();
    let group_names: BTreeSet<_> = archive.groups.iter().map(|g| &g.name).collect();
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

    let mut conflicts = BTreeSet::new();
    for file in archive
        .config
        .iter()
        .filter(|file| selection.config.contains(&file.path))
    {
        let (exists, blocked) = target_state(&home, &file.path)?;
        if let Some(reason) = blocked {
            return Err(format!("{}: {reason}", file.path));
        }
        if exists && !overwrite_config {
            conflicts.insert(file.path.clone());
        }
    }
    for key in archive
        .keys
        .iter()
        .filter(|key| selection.keys.contains(&key.path))
    {
        let (exists, blocked) = target_state(&home, &key.path)?;
        if let Some(reason) = blocked {
            return Err(format!("{}: {reason}", key.path));
        }
        if exists && !overwrite_keys {
            conflicts.insert(key.path.clone());
        }
        if key.public.is_some() {
            let public = format!("{}.pub", key.path);
            let (exists, blocked) = target_state(&home, &public)?;
            if let Some(reason) = blocked {
                return Err(format!("{public}: {reason}"));
            }
            if exists && !overwrite_keys {
                conflicts.insert(public);
            }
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
    if let Err(error) = commit_staged(&mut staged, fail_after) {
        let failures = rollback(&mut staged, &created);
        return Err(rollback_error(error, &failures));
    }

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
    let journal = staged
        .iter()
        .map(|entry| ImportJournalEntry {
            path: entry.path.clone(),
            action: "restored",
        })
        .collect();

    let selected_profiles = archive
        .profiles
        .iter()
        .filter(|profile| selection.profiles.contains(&profile.alias))
        .cloned()
        .collect();
    let selected_groups = archive
        .groups
        .iter()
        .filter(|group| selection.groups.contains(&group.name))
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
        profiles: selected_profiles,
        groups: selected_groups,
        favourites,
        settings: selected_settings,
        written,
        keys_written,
        journal,
    })
}

struct Pending {
    token: String,
    at: Instant,
    archive: Archive,
}

#[derive(Default)]
pub struct Backup {
    pending: Mutex<Option<Pending>>,
}

impl Backup {
    pub fn clear(&self) {
        if let Ok(mut pending) = self.pending.lock() {
            *pending = None;
        }
    }
}

#[tauri::command]
pub async fn backup_key_candidates(
    lock: State<'_, crate::applock::AppLock>,
) -> Result<Vec<KeyCandidate>, String> {
    lock.guard(Instant::now())?;
    tokio::task::spawn_blocking(|| candidates(&home()?))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn backup_export(
    request: ExportRequest,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<ExportResult, String> {
    lock.guard(Instant::now())?;
    let home = home()?;
    tokio::task::spawn_blocking(move || export(&home, request))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn backup_preview(
    state: State<'_, Backup>,
    path: String,
    passphrase: String,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<Preview, String> {
    lock.guard(Instant::now())?;
    valid_passphrase(&passphrase)?;
    let bytes = {
        let raw = path.trim();
        let path = if let Some(rest) = raw.strip_prefix("~/") {
            home()?.join(rest)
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
        bytes
    };
    let archive = tokio::task::spawn_blocking(move || open(&passphrase, &bytes))
        .await
        .map_err(|error| error.to_string())??;
    let home = home()?;
    let mut preview = preview(&home, &archive)?;
    let token = Uuid::new_v4().to_string();
    preview.token = token.clone();
    *state
        .pending
        .lock()
        .map_err(|_| "Состояние архива недоступно")? = Some(Pending {
        token,
        at: Instant::now(),
        archive,
    });
    Ok(preview)
}

#[tauri::command]
pub async fn backup_import(
    state: State<'_, Backup>,
    token: String,
    selection: ImportSelection,
    overwrite_config: bool,
    overwrite_keys: bool,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<ImportResult, String> {
    lock.guard(Instant::now())?;
    let home = home()?;
    let mut pending = state
        .pending
        .lock()
        .map_err(|_| "Состояние архива недоступно")?;
    let current = pending
        .as_ref()
        .ok_or("Сначала выберите и проверьте архив")?;
    if current.token != token || current.at.elapsed() > PREVIEW_TTL {
        return Err("Предпросмотр архива устарел. Выберите архив снова".into());
    }
    let result = import(
        &home,
        &current.archive,
        &selection,
        overwrite_config,
        overwrite_keys,
    )?;
    *pending = None;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn request(path: &Path, include_config: bool, include_keys: bool) -> ExportRequest {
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
            include_config,
            include_keys,
            keys: vec![".ssh/id_test".into()],
        }
    }

    fn sample(home: &Temp) -> ExportResult {
        home.write(".ssh/config", "Host alpha\n  HostName alpha.example\n");
        home.write(".ssh/extra", "Host beta\n  HostName beta.example\n");
        home.write(".ssh/id_test", KEY);
        home.write(".ssh/id_test.pub", "ssh-ed25519 SYNTHETIC\n");
        export(
            home.path(),
            request(&home.path().join("backup.fernbackup"), true, true),
        )
        .unwrap()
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
            config: Vec::new(),
            keys: Vec::new(),
        };
        // The schema-1 rules accept a group referenced by name.
        legacy.validate().unwrap();
        let bytes = seal(PASS, &legacy).unwrap();
        let opened = open(PASS, &bytes).unwrap();
        assert_eq!(opened.schema_version, SCHEMA_VERSION, "upgraded on read");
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
        let mut req = request(&path, false, false);
        req.profiles.push(ProfileInput { alias: "beta".into(), group: Some(child.clone()) });
        req.profiles[0].group = Some(parent.clone());
        req.groups = vec![
            GroupInput { name: "prod".into(), id: Some(parent.clone()), parent: None },
            GroupInput { name: "api".into(), id: Some(child.clone()), parent: Some(parent.clone()) },
        ];
        req.favourites = vec!["beta".into(), "ghost".into()];
        export(home.path(), req).unwrap();
        let opened = open(PASS, &fs::read(&path).unwrap()).unwrap();
        assert_eq!(opened.groups.len(), 2);
        // Groups are stored sorted by id, so look the nested one up by name.
        let api = opened.groups.iter().find(|g| g.name == "api").unwrap();
        assert_eq!(api.id.as_deref(), Some(child.as_str()));
        assert_eq!(api.parent.as_deref(), Some(parent.as_str()));
        let beta = opened.profiles.iter().find(|p| p.alias == "beta").unwrap();
        assert_eq!(beta.group.as_deref(), Some(child.as_str()));
        // A favourite without its server in the archive is dropped rather than dangling.
        assert_eq!(opened.favourites, vec!["beta".to_string()]);
    }

    #[test]
    fn schema_2_rejects_groups_without_ids_and_dangling_parents() {
        let mut archive = Archive {
            format: FORMAT.into(),
            schema_version: SCHEMA_VERSION,
            created_at: 1,
            app_version: "0.7.0".into(),
            profiles: Vec::new(),
            groups: vec![GroupInput { name: "a".into(), id: None, parent: None }],
            favourites: Vec::new(),
            settings: BTreeMap::new(),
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
        let result = sample(&source);
        assert_eq!(result.profiles, 1);
        assert_eq!(result.groups, 1);
        assert_eq!(result.settings, 1);
        assert_eq!(result.config_files, 1);
        assert_eq!(result.keys, 1);

        let bytes = fs::read(source.path().join("backup.fernbackup")).unwrap();
        assert_eq!(&bytes[..10], b"FERNRUFBK1");
        assert!(!bytes.windows(KEY.len()).any(|w| w == KEY.as_bytes()));
        assert_eq!(
            fs::metadata(source.path().join("backup.fernbackup"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        let archive = open(PASS, &bytes).unwrap();
        assert_eq!(archive.profiles[0].alias, "alpha");
        assert_eq!(archive.keys.len(), 1);

        let target = Temp::new();
        let selection = ImportSelection {
            profiles: vec!["alpha".into()],
            groups: vec!["work".into()],
            settings: vec!["theme".into()],
            config: vec![".ssh/config".into()],
            keys: vec![".ssh/id_test".into()],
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

    #[test]
    fn passphrase_policy_is_enforced_before_writing() {
        let source = Temp::new();
        let path = source.path().join("policy.fernbackup");
        let mut short = request(&path, false, false);
        short.passphrase = "too short".into();
        short.confirmation = short.passphrase.clone();
        assert!(export(source.path(), short).unwrap_err().contains("20"));
        let mut mismatch = request(&path, false, false);
        mismatch.confirmation = "another correct horse battery staple".into();
        assert!(
            export(source.path(), mismatch)
                .unwrap_err()
                .contains("не совпадают")
        );
        assert!(!path.exists());
    }

    #[test]
    fn export_accepts_unicode_spaces_and_nested_directories() {
        let source = Temp::new();
        let directory = source
            .path()
            .join("Внешний диск")
            .join("Резервные копии с пробелами");
        fs::create_dir_all(&directory).unwrap();
        source.write(".ssh/config", "Host alpha\n");
        source.write(".ssh/id_test", KEY);
        source.write(".ssh/id_test.pub", "ssh-ed25519 SYNTHETIC\n");
        let path = directory.join("архив 2026.fernbackup");
        let result = export(source.path(), request(&path, true, true)).unwrap();
        assert_eq!(result.bytes, fs::metadata(&path).unwrap().len());
        assert!(path.is_file());
        assert!(result.keys == 1 && result.config_files == 1);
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
    fn keys_and_config_are_excluded_unless_selected() {
        let source = Temp::new();
        sample(&source);
        let path = source.path().join("minimal.fernbackup");
        let result = export(source.path(), request(&path, false, false)).unwrap();
        assert_eq!(result.config_files, 0);
        assert_eq!(result.keys, 0);
        let archive = open(PASS, &fs::read(path).unwrap()).unwrap();
        assert!(archive.config.is_empty());
        assert!(archive.keys.is_empty());
    }

    #[test]
    fn validates_against_path_traversal() {
        let archive = Archive {
            format: FORMAT.into(),
            schema_version: SCHEMA_VERSION,
            created_at: 1,
            app_version: "test".into(),
            profiles: Vec::new(),
            groups: Vec::new(),
            favourites: Vec::new(),
            settings: BTreeMap::new(),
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
            config: vec![".ssh/config".into()],
            keys: Vec::new(),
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
        std::os::unix::fs::symlink(&outside, target.path().join(".ssh/id_test")).unwrap();
        let selection = ImportSelection {
            profiles: Vec::new(),
            groups: Vec::new(),
            settings: Vec::new(),
            config: Vec::new(),
            keys: vec![".ssh/id_test".into()],
        };
        let error = import(target.path(), &archive, &selection, false, true).unwrap_err();
        assert!(error.contains("символическая ссылка"));
        assert_eq!(fs::read_to_string(outside).unwrap(), "do not touch");

        let home = std::env::temp_dir().join(format!("fernruf-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink(target.path().join(".ssh"), home.join(".ssh")).unwrap();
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
            config: vec![".ssh/config".into()],
            keys: vec![".ssh/id_test".into()],
        };
        // Config and the private key commit, then the public key fails.
        let error =
            import_inner(target.path(), &archive, &selection, true, true, Some(2)).unwrap_err();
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
        let source = Temp::new();
        source.write(".ssh/config", "Include extra\n");
        source.write(".ssh/extra", "Host beta\n");
        let path = source.path().join("selective.fernbackup");
        export(source.path(), request(&path, true, false)).unwrap();
        let archive = open(PASS, &fs::read(path).unwrap()).unwrap();
        assert_eq!(archive.config.len(), 2);
        let target = Temp::new();
        let selection = ImportSelection {
            profiles: Vec::new(),
            groups: Vec::new(),
            settings: Vec::new(),
            config: vec![".ssh/extra".into()],
            keys: Vec::new(),
        };
        let imported = import(target.path(), &archive, &selection, false, false).unwrap();
        assert_eq!(imported.written, vec![".ssh/extra"]);
        assert!(target.path().join(".ssh/extra").is_file());
        assert!(!target.path().join(".ssh/config").exists());
    }
}
