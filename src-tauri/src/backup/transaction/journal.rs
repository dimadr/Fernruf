use super::fs::{Dir, Result, Stamp, error};
use crate::sync::crypto;
use serde::{Deserialize, Serialize};
use std::io::Read;
use zeroize::Zeroizing;

pub type Key = Zeroizing<[u8; crypto::KEY]>;
const AAD: &[u8] = b"Fernruf SSH restore journal v1";
pub const HEAD: &str = "journal";
const MAX_JOURNAL: usize = 8 * 1024 * 1024;

#[cfg(all(target_os = "macos", not(test)))]
pub fn key(create: bool) -> Result<Key> {
    use security_framework::{
        os::macos::keychain::SecKeychain,
        passwords::{PasswordOptions, generic_password},
    };
    const SERVICE: &str = "com.dimadr.fernruf.ssh-restore";
    const ACCOUNT: &str = "journal-v1";
    match generic_password(PasswordOptions::new_generic_password(SERVICE, ACCOUNT)) {
        Ok(data) => {
            let mut k = Zeroizing::new([0; crypto::KEY]);
            if data.len() != k.len() {
                return Err(error("Invalid restore key in Keychain"));
            }
            k.copy_from_slice(&data);
            Ok(k)
        }
        Err(e) if create && e.code() == -25300 => {
            let k = Zeroizing::new(crypto::random().map_err(error)?);
            match SecKeychain::default()
                .and_then(|kc| kc.add_generic_password(SERVICE, ACCOUNT, &k[..]))
            {
                Ok(()) => Ok(k),
                Err(e) if e.code() == -25299 => key(false),
                Err(e) => Err(error(format!("Restore Keychain: {e}"))),
            }
        }
        Err(e) => Err(error(format!("Restore Keychain: {e}"))),
    }
}
#[cfg(test)]
pub fn key(_: bool) -> Result<Key> {
    if std::env::var_os("FERNRUF_TEST_RESTORE_CHILD").is_some() {
        return Ok(Zeroizing::new([0x42; crypto::KEY]));
    }
    // Fixture processes never access the user's Keychain.
    static KEY: std::sync::OnceLock<[u8; crypto::KEY]> = std::sync::OnceLock::new();
    if KEY.get().is_none() {
        let _ = KEY.set(crypto::random().map_err(error)?);
    }
    Ok(Zeroizing::new(*KEY.get().unwrap()))
}
#[cfg(all(target_os = "linux", not(test)))]
pub fn key(create: bool) -> Result<Key> {
    use crate::secrets_linux::{self, SecretError};
    const SERVICE: &str = "com.dimadr.fernruf.ssh-restore";
    const ACCOUNT: &str = "journal-v1";
    fn parse(data: &[u8]) -> Result<Key> {
        if data.len() != crypto::KEY {
            return Err(error("Invalid restore key in Secret Service"));
        }
        let mut k = Zeroizing::new([0; crypto::KEY]);
        k.copy_from_slice(data);
        Ok(k)
    }
    match secrets_linux::lookup(SERVICE, ACCOUNT) {
        Ok(Some(data)) => parse(&data),
        Ok(None) if !create => Err(error("Restore key is missing in Secret Service")),
        Ok(None) => {
            let k = Zeroizing::new(crypto::random().map_err(error)?);
            match secrets_linux::create_exclusive(
                SERVICE, ACCOUNT, &k[..], "Fernruf SSH restore journal key",
            ) {
                Ok(()) => Ok(k),
                Err(SecretError::Duplicate { .. }) => match secrets_linux::lookup(SERVICE, ACCOUNT) {
                    Ok(Some(data)) => parse(&data),
                    Ok(None) => Err(error("Restore key disappeared from Secret Service")),
                    Err(e) => Err(error(format!("Restore Secret Service: {e}"))),
                },
                Err(e) => Err(error(format!("Restore Secret Service: {e}"))),
            }
        }
        Err(e) => Err(error(format!("Restore Secret Service: {e}"))),
    }
}
#[cfg(all(not(any(target_os = "macos", target_os = "linux")), not(test)))]
pub fn key(_: bool) -> Result<Key> {
    Err(error("Restore requires a supported secret store"))
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum State {
    Prepared,
    Applying,
    Committed,
    RollingBack,
    RolledBack,
    Conflict,
}

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub path: String,
    pub original: Option<Stamp>,
    pub incoming: Option<Stamp>,
    pub new_digest: [u8; 32],
    pub mode: u32,
    pub parent: Option<(u64, u64)>,
}
#[derive(Serialize, Deserialize)]
pub struct Journal {
    pub id: String,
    pub state: State,
    pub files: Vec<Entry>,
    // Number of completed publications, plus an optional durable intent at this index.
    pub done: usize,
    pub intent: bool,
    pub reason: Option<String>,
}
pub fn sealed(key: &Key, aad: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let nonce = crypto::random::<{ crypto::NONCE }>().map_err(error)?;
    let ciphertext = crypto::encrypt(&key[..], &nonce, aad, data).map_err(error)?;
    let mut result = Vec::with_capacity(nonce.len() + ciphertext.len());
    result.extend_from_slice(&nonce);
    result.extend(ciphertext);
    Ok(result)
}
impl Journal {
    pub fn save(&self, root: &Dir, key: &Key) -> Result<()> {
        let json = Zeroizing::new(serde_json::to_vec(self)?);
        if json.len() + crypto::NONCE + 16 > MAX_JOURNAL {
            return Err(error("Restore journal too large"));
        }
        let encrypted = sealed(key, AAD, &json)?;
        root.discard("journal.next", false)?;
        root.write("journal.next", &encrypted, 0o600)?;
        root.replace_private("journal.next", HEAD)
    }
    pub fn load(root: &Dir, key: &Key) -> Result<Self> {
        let mut bytes = Vec::new();
        root.file(HEAD)?
            .take(MAX_JOURNAL as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() < crypto::NONCE + 16 || bytes.len() > MAX_JOURNAL {
            return Err(error("Invalid encrypted restore journal"));
        }
        let (nonce, body) = bytes.split_at(crypto::NONCE);
        let json = crypto::decrypt(&key[..], nonce, AAD, body).map_err(error)?;
        let j: Self = serde_json::from_slice(&json)?;
        if uuid::Uuid::parse_str(&j.id)
            .ok()
            .is_none_or(|u| u.to_string() != j.id)
            || j.done > j.files.len()
            || (j.intent && j.done == j.files.len())
            || j.files
                .iter()
                .any(|e| !super::super::valid_relative(&e.path))
        {
            return Err(error("Invalid restore journal structure"));
        }
        Ok(j)
    }
    pub fn snapshot_aad(&self, i: usize) -> Vec<u8> {
        format!("Fernruf SSH restore original v1/{}/{i}", self.id).into_bytes()
    }
    pub fn check_snapshot(&self, stage: &Dir, i: usize, key: &Key) -> Result<()> {
        use sha2::{Digest, Sha256};
        let Some(old) = &self.files[i].original else {
            return Ok(());
        };
        let mut bytes = Vec::new();
        stage
            .file(&format!("original-{i}"))?
            .take(super::super::MAX_PLAIN as u64 + 41)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 != old.version.size + 40 {
            return Err(error("Invalid encrypted original"));
        }
        let (nonce, body) = bytes.split_at(crypto::NONCE);
        let data = crypto::decrypt(&key[..], nonce, &self.snapshot_aad(i), body).map_err(error)?;
        if <[u8; 32]>::from(Sha256::digest(&*data)) != old.digest {
            return Err(error("Invalid original checksum"));
        }
        Ok(())
    }
}
