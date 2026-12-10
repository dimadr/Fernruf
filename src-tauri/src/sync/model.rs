use crate::workspace_snapshot::WorkspaceSnapshot;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const SCHEMA_V1: u32 = 1;
pub const SCHEMA_VERSION: u32 = 2;
const WORKSPACES: &str = "workspaces";
pub const MAX_RECORDS: usize = 4096;
pub const MAX_RECORD_BYTES: usize = 64 * 1024;
pub const MAX_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;
pub const ALLOWED_SETTINGS: [&str; 3] = ["monitor_enabled", "monitor_interval", "theme"];

// Stable identifiers make independently imported profiles and settings converge.
// They contain no device-specific information.
const NAMESPACE: Uuid = Uuid::from_u128(0x3d0f7a52_19a7_5f3e_9a1e_2f5b7c9d4e21);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub kind: String,
    pub version: u64,
    pub updated_at: i64,
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Clone, Debug)]
pub struct LocalRecord {
    pub record: Record,
    pub base: Option<String>,
    pub managed: bool,
}

#[derive(Clone, Debug)]
pub struct Conflict {
    pub local: Record,
    pub remote: Record,
    pub base: Option<String>,
    pub detected_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Payload {
    pub schema_version: u32,
    pub revision: u64,
    pub generated_at: i64,
    pub writer: String,
    pub records: Vec<Record>,
}

#[derive(Deserialize)]
pub struct LocalStateInput {
    /// Set only after the client has finished discovering its complete profile list.
    /// Without it, absent profiles are not interpreted as deletions.
    #[serde(default)]
    pub authoritative: bool,
    #[serde(default)]
    pub profiles: Vec<ProfileInput>,
    #[serde(default)]
    pub groups: Option<Vec<GroupInput>>,
    #[serde(default)]
    pub discovered: BTreeSet<String>,
    /// Aliases marked as favourites: a complete user-managed set, like profiles.
    #[serde(default)]
    pub favourites: Vec<String>,
    #[serde(default)]
    pub settings: BTreeMap<String, Value>,
    pub workspaces: Option<WorkspaceSnapshot>,
}

#[derive(Deserialize)]
pub struct ProfileInput {
    pub alias: String,
    // Missing preserves a legacy client's unknown assignment; JSON null clears it.
    #[serde(default, deserialize_with = "present_group")]
    pub group: Option<Option<String>>,
}

fn present_group<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
pub struct GroupInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    /// Parent group id; `None` is the root.
    #[serde(default)]
    pub parent: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SyncedProfile {
    pub id: String,
    pub alias: String,
    /// Group id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SyncedGroup {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[derive(Default, Debug, Serialize)]
pub struct SyncedState {
    pub profiles: Vec<SyncedProfile>,
    pub groups: Vec<SyncedGroup>,
    pub favourites: Vec<String>,
    pub settings: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspaces: Option<WorkspaceSnapshot>,
}

#[derive(Debug, Serialize)]
pub struct ConflictView {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub local: Option<Value>,
    pub remote: Option<Value>,
    pub local_deleted: bool,
    pub remote_deleted: bool,
    pub detected_at: i64,
}

pub fn stable_id(kind: &str, name: &str) -> String {
    Uuid::new_v5(&NAMESPACE, format!("{kind}:{name}").as_bytes()).to_string()
}

pub fn valid_id(id: &str) -> bool {
    Uuid::parse_str(id).is_ok()
}

fn valid_kind(kind: &str) -> bool {
    !kind.is_empty()
        && kind.len() <= 64
        && kind
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn valid_text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

pub fn canonical(record: &Record) -> String {
    let data = if record.deleted {
        Value::Null
    } else {
        record.data.clone().unwrap_or(Value::Null)
    };
    // serde_json's default Map is ordered, so this is a canonical comparison form.
    serde_json::to_string(&json!({
        "data": data,
        "deleted": record.deleted,
        "id": record.id,
        "kind": record.kind,
    }))
    .expect("JSON object serialization is infallible")
}

fn workspaces_id() -> String {
    stable_id(WORKSPACES, "layout")
}

fn read_workspaces(value: &Value) -> Option<WorkspaceSnapshot> {
    let snapshot: WorkspaceSnapshot = serde_json::from_value(value.clone()).ok()?;
    snapshot.validate().ok()?;
    Some(snapshot)
}

fn valid_record_data(r: &Record) -> bool {
    if r.kind == WORKSPACES {
        return r.id == workspaces_id()
            && !r.deleted
            && r.data.as_ref().and_then(read_workspaces).is_some();
    }
    if r.id == workspaces_id() {
        return false;
    }
    if !matches!(r.kind.as_str(), "profile" | "group" | "favourite" | "setting") {
        return false;
    }
    if r.deleted {
        return r.data.is_none();
    }
    let Some(data) = r.data.as_ref().and_then(Value::as_object) else {
        return false;
    };
    let text = |key| data.get(key).and_then(Value::as_str);
    match r.kind.as_str() {
        "profile" => {
            text("alias").is_some_and(|alias| {
                crate::ssh_runner::valid_alias(alias) && stable_id("profile", alias) == r.id
            }) && data.keys().all(|k| matches!(k.as_str(), "alias" | "group"))
                && data
                    .get("group")
                    .is_none_or(|v| v.as_str().is_some_and(|g| valid_text(g, 128)))
        }
        "group" => {
            (data.len() == 1 || (data.len() == 2 && data.contains_key("parent")))
                && text("name").is_some_and(|s| valid_text(s, 128))
                && data
                    .get("parent")
                    .is_none_or(|v| v.as_str().is_some_and(valid_id))
        }
        "favourite" => {
            data.len() == 1
                && text("alias").is_some_and(|alias| {
                    crate::ssh_runner::valid_alias(alias) && stable_id("favourite", alias) == r.id
                })
        }
        "setting" => {
            data.len() == 2
                && text("key").is_some_and(|key| {
                    let Some(v) = data.get("value") else {
                        return false;
                    };
                    stable_id("setting", key) == r.id
                        && match key {
                            "theme" => matches!(v.as_str(), Some("light" | "dark")),
                            "monitor_interval" => matches!(v.as_u64(), Some(15 | 30 | 60 | 120)),
                            "monitor_enabled" => v.as_array().is_some_and(|a| {
                                a.len() <= 2048
                                    && a.iter().all(|s| {
                                        s.as_str().is_some_and(crate::ssh_runner::valid_alias)
                                    })
                            }),
                            _ => false,
                        }
                })
        }
        _ => false,
    }
}

fn next_version(version: u64) -> Result<u64, String> {
    (version < i64::MAX as u64)
        .then(|| version + 1)
        .ok_or_else(|| "Исчерпан номер версии".into())
}

fn record_bytes(record: &Record) -> Result<usize, String> {
    serde_json::to_vec(record)
        .map(|bytes| bytes.len())
        .map_err(|_| "Некорректная запись синхронизации".into())
}

impl Payload {
    pub fn new(
        revision: u64,
        now: i64,
        writer: &str,
        records: impl IntoIterator<Item = Record>,
    ) -> Self {
        let mut records: Vec<_> = records.into_iter().collect();
        records.sort_by(|a, b| a.id.cmp(&b.id));
        Self {
            schema_version: if records.iter().any(|r| r.kind == WORKSPACES) {
                SCHEMA_VERSION
            } else {
                SCHEMA_V1
            },
            revision,
            generated_at: now,
            writer: writer.to_owned(),
            records,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(SCHEMA_V1..=SCHEMA_VERSION).contains(&self.schema_version) {
            return Err(format!(
                "Неподдерживаемая версия формата данных: {}",
                self.schema_version
            ));
        }
        if self.revision == 0 || self.revision > i64::MAX as u64 || !valid_id(&self.writer) {
            return Err("Повреждённый контейнер синхронизации".into());
        }
        if self.records.len() > MAX_RECORDS {
            return Err("Слишком много записей синхронизации".into());
        }
        let mut ids = BTreeSet::new();
        let mut total = 0usize;
        for record in &self.records {
            if !valid_id(&record.id)
                || !valid_kind(&record.kind)
                || (self.schema_version == SCHEMA_V1 && record.kind == WORKSPACES)
                || !valid_record_data(record)
                || record.version > i64::MAX as u64
                || record.version == 0
                || record.updated_at < 0
                || (record.deleted && record.data.is_some())
                || (!record.deleted && record.data.as_ref().is_none_or(|d| !d.is_object()))
            {
                return Err("Повреждённая запись синхронизации".into());
            }
            let size = record_bytes(record)?;
            if size > MAX_RECORD_BYTES {
                return Err("Запись синхронизации слишком велика".into());
            }
            total += size;
            if total > MAX_PAYLOAD_BYTES {
                return Err("Контейнер синхронизации слишком велик".into());
            }
            if !ids.insert(&record.id) {
                return Err("Повторяющийся идентификатор записи".into());
            }
        }
        Ok(())
    }

    pub fn records(&self) -> BTreeMap<String, Record> {
        self.records
            .iter()
            .cloned()
            .map(|r| (r.id.clone(), r))
            .collect()
    }
}

fn upsert(
    records: &mut BTreeMap<String, LocalRecord>,
    id: String,
    kind: &str,
    data: Value,
    now: i64,
) -> Result<(), String> {
    let Some(existing) = records.get_mut(&id) else {
        records.insert(
            id.clone(),
            LocalRecord {
                record: Record {
                    id,
                    kind: kind.into(),
                    version: 1,
                    updated_at: now,
                    deleted: false,
                    data: Some(data),
                },
                base: None,
                managed: true,
            },
        );
        return Ok(());
    };
    if existing.record.kind != kind {
        return Err("Конфликт идентификаторов разных типов".into());
    }
    existing.managed = true;
    let changed = existing.record.deleted
        || canonical(&existing.record)
            != canonical(&Record {
                id: existing.record.id.clone(),
                kind: kind.into(),
                version: 0,
                updated_at: now,
                deleted: false,
                data: Some(data.clone()),
            });
    if changed {
        existing.record.deleted = false;
        existing.record.data = Some(data);
        existing.record.version = next_version(existing.record.version)?;
        existing.record.updated_at = now;
    }
    Ok(())
}

pub fn import_local(
    records: &mut BTreeMap<String, LocalRecord>,
    input: LocalStateInput,
    now: i64,
) -> Result<(), String> {
    if input.profiles.len() + input.favourites.len() + input.groups.as_ref().map_or(0, Vec::len) + input.settings.len() + usize::from(input.workspaces.is_some()) > MAX_RECORDS {
        return Err("sync_record_limit".into());
    }
    if let Some(snapshot) = input.workspaces {
        snapshot.validate()?;
        let data = serde_json::to_value(snapshot).map_err(|error| error.to_string())?;
        upsert(records, workspaces_id(), WORKSPACES, data, now)?;
    }
    let authoritative = input.authoritative;
    let group_editor = input.groups.is_some();
    let mut seen = BTreeSet::new();
    for profile in input.profiles {
        let alias = profile.alias.trim();
        if !crate::ssh_runner::valid_alias(alias) {
            continue;
        }
        if let Some(Some(group)) = &profile.group {
            if !valid_text(group, 128) {
                return Err("Некорректная группа профиля".into());
            }
        }
        let id = stable_id("profile", alias);
        seen.insert(id.clone());
        if input.discovered.contains(alias) && records.get(&id).is_some_and(|r| r.record.deleted) {
            continue;
        }
        // A remote group assignment is retained when this client has no group editor.
        let group = profile.group.unwrap_or_else(|| {
            records
                .get(&id)
                .and_then(|r| r.record.data.as_ref())
                .and_then(|d| d.get("group"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        let mut data = Map::new();
        data.insert("alias".into(), Value::String(alias.into()));
        if let Some(group) = group {
            data.insert("group".into(), Value::String(group));
        }
        upsert(records, id, "profile", Value::Object(data), now)?;
    }
    for group in input.groups.unwrap_or_default() {
        let name = group.name.trim();
        if !valid_text(name, 128) {
            return Err("Некорректная группа".into());
        }
        let id = match group.id {
            Some(id) if valid_id(&id) => id,
            Some(_) => return Err("Некорректный идентификатор группы".into()),
            None => stable_id("group", name),
        };
        seen.insert(id.clone());
        let mut data = Map::new();
        data.insert("name".into(), Value::String(name.into()));
        match group.parent.as_deref().filter(|p| !p.is_empty()) {
            None => {}
            Some(parent) if valid_id(parent) => {
                data.insert("parent".into(), Value::String(parent.to_owned()));
            }
            Some(_) => return Err("Некорректный идентификатор родительской группы".into()),
        }
        upsert(records, id, "group", Value::Object(data), now)?;
    }
    for alias in input.favourites {
        let alias = alias.trim();
        if !crate::ssh_runner::valid_alias(alias) {
            continue;
        }
        let id = stable_id("favourite", alias);
        seen.insert(id.clone());
        upsert(records, id, "favourite", json!({"alias": alias}), now)?;
    }
    for (key, value) in input.settings {
        if !ALLOWED_SETTINGS.contains(&key.as_str()) {
            continue;
        }
        let value = match key.as_str() {
            "theme" if matches!(value.as_str(), Some("light" | "dark")) => value,
            "monitor_interval" if matches!(value.as_u64(), Some(15 | 30 | 60 | 120)) => value,
            "monitor_enabled" => {
                let Some(values) = value.as_array() else {
                    continue;
                };
                let mut aliases = BTreeSet::new();
                for value in values {
                    if let Some(alias) =
                        value.as_str().filter(|a| crate::ssh_runner::valid_alias(a))
                    {
                        aliases.insert(alias.to_owned());
                    }
                    if aliases.len() > 2048 {
                        return Err("Слишком много отслеживаемых серверов".into());
                    }
                }
                Value::Array(aliases.into_iter().map(Value::String).collect())
            }
            _ => continue,
        };
        let id = stable_id("setting", &key);
        upsert(
            records,
            id,
            "setting",
            json!({"key": key, "value": value}),
            now,
        )?;
    }
    // Profiles and groups are a complete user-managed set: anything previously supplied by
    // this client and now absent becomes an explicit tombstone. Settings are independent keys.
    for record in records.values_mut() {
        let user_set = record.record.kind == "profile"
            || record.record.kind == "favourite"
            || (group_editor && record.record.kind == "group");
        if authoritative && record.managed && user_set && !seen.contains(&record.record.id) && !record.record.deleted {
            record.record.deleted = true;
            record.record.data = None;
            record.record.version = next_version(record.record.version)?;
            record.record.updated_at = now;
            record.managed = false;
        }
    }
    Ok(())
}

pub struct MergeResult {
    pub records: BTreeMap<String, LocalRecord>,
    pub conflicts: BTreeMap<String, Conflict>,
    pub output: BTreeMap<String, Record>,
    pub publish: bool,
    pub revision: u64,
}

pub fn merge(
    local: &BTreeMap<String, LocalRecord>,
    remote: Option<&Payload>,
    now: i64,
) -> MergeResult {
    let remote_records = remote.map(Payload::records).unwrap_or_default();
    let mut records = local.clone();
    let mut conflicts = BTreeMap::new();
    let mut output = remote_records.clone();

    for (id, current) in local {
        let lc = canonical(&current.record);
        let Some(remote_record) = remote_records.get(id) else {
            // Explicit tombstones represent deletion. A missing remote record is not treated as
            // deletion, so a reset or restored server cannot silently erase local data.
            output.insert(id.clone(), current.record.clone());
            continue;
        };
        let rc = canonical(remote_record);
        let local_changed = current.base.as_deref().is_none_or(|base| base != lc);
        let remote_changed = current.base.as_deref().is_none_or(|base| base != rc);
        if lc == rc {
            records.insert(
                id.clone(),
                LocalRecord {
                    record: remote_record.clone(),
                    base: Some(lc),
                    managed: current.managed,
                },
            );
        } else if !local_changed && remote_changed {
            records.insert(
                id.clone(),
                LocalRecord {
                    record: remote_record.clone(),
                    base: Some(rc),
                    managed: current.managed,
                },
            );
        } else if local_changed && !remote_changed {
            // Local edits are published, but the base advances only after a successful write.
            output.insert(id.clone(), current.record.clone());
        } else {
            // Both sides changed independently. Keep the local value active, preserve the remote
            // value for an explicit choice, and never overwrite the remote copy silently.
            conflicts.insert(
                id.clone(),
                Conflict {
                    local: current.record.clone(),
                    remote: remote_record.clone(),
                    base: current.base.clone(),
                    detected_at: now,
                },
            );
            output.insert(id.clone(), remote_record.clone());
        }
    }
    for (id, record) in &remote_records {
        if !local.contains_key(id) {
            records.insert(
                id.clone(),
                LocalRecord {
                    record: record.clone(),
                    base: Some(canonical(record)),
                    managed: matches!(record.kind.as_str(), "profile" | "favourite") && !record.deleted,
                },
            );
        }
    }

    let publish = match remote {
        None => true,
        Some(_) => {
            output.len() != remote_records.len()
                || output.iter().any(|(id, record)| {
                    remote_records
                        .get(id)
                        .is_none_or(|remote| canonical(record) != canonical(remote))
                })
        }
    };
    let revision = remote.map_or(1, |payload| payload.revision.saturating_add(1));
    MergeResult {
        records,
        conflicts,
        output,
        publish,
        revision,
    }
}

pub fn conflict_view(conflict: &Conflict) -> ConflictView {
    let record = &conflict.local;
    let title = record
        .data
        .as_ref()
        .and_then(|data| {
            data.get("alias")
                .or_else(|| data.get("name"))
                .or_else(|| data.get("key"))
                .and_then(Value::as_str)
        })
        .unwrap_or(&record.id)
        .to_owned();
    ConflictView {
        id: record.id.clone(),
        kind: record.kind.clone(),
        title,
        local: conflict.local.data.clone(),
        remote: conflict.remote.data.clone(),
        local_deleted: conflict.local.deleted,
        remote_deleted: conflict.remote.deleted,
        detected_at: conflict.detected_at,
    }
}

pub fn synced_state(records: &BTreeMap<String, LocalRecord>) -> SyncedState {
    let mut state = SyncedState::default();
    for local in records.values() {
        let record = &local.record;
        if record.deleted {
            continue;
        }
        let Some(data) = &record.data else {
            continue;
        };
        match record.kind.as_str() {
            "profile" => {
                if let Some(alias) = data.get("alias").and_then(Value::as_str) {
                    if crate::ssh_runner::valid_alias(alias) {
                        state.profiles.push(SyncedProfile {
                            id: record.id.clone(),
                            alias: alias.into(),
                            group: data.get("group").and_then(Value::as_str).map(str::to_owned),
                        });
                    }
                }
            }
            "group" => {
                if let Some(name) = data.get("name").and_then(Value::as_str) {
                    state.groups.push(SyncedGroup {
                        id: record.id.clone(),
                        name: name.into(),
                        parent: data
                            .get("parent")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    });
                }
            }
            "favourite" => {
                if let Some(alias) = data.get("alias").and_then(Value::as_str) {
                    if crate::ssh_runner::valid_alias(alias) {
                        state.favourites.push(alias.into());
                    }
                }
            }
            WORKSPACES => state.workspaces = read_workspaces(data),
            "setting" => {
                if let (Some(key), Some(value)) =
                    (data.get("key").and_then(Value::as_str), data.get("value"))
                {
                    if ALLOWED_SETTINGS.contains(&key) {
                        state.settings.insert(key.into(), value.clone());
                    }
                }
            }
            _ => {}
        }
    }
    state.profiles.sort_by(|a, b| a.alias.cmp(&b.alias));
    state.groups.sort_by(|a, b| a.name.cmp(&b.name));
    state.favourites.sort();
    state
}
