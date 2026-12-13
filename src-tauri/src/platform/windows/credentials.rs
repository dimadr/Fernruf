//! Per-user Windows secret storage for Fernruf.
//!
//! The macOS build keeps the SFTP recovery key and the App Lock record in the
//! login Keychain. The Windows counterpart uses the Credential Manager, which
//! stores a generic credential encrypted for the current user profile and only
//! exposes it after that user has logged on. Target names are derived from the
//! same service identifiers as the Keychain items, so recovery data keeps its
//! stable name on both platforms.
//!
//! Secrets never appear in error messages, logs or `Debug` output.

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use windows::{
    Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
        CredReadW, CredWriteW,
    },
    core::{PCWSTR, PWSTR},
};
use zeroize::Zeroizing;

/// Stores a secret under a caller-chosen target name. An existing value for
/// the same target is replaced, mirroring `SecKeychainItem::set_password`.
pub fn store(target: &str, secret: &[u8]) -> Result<(), String> {
    let target = wide(target);
    let user = wide(&user_name());
    let mut credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_ptr().cast_mut()),
        UserName: PWSTR(user.as_ptr().cast_mut()),
        CredentialBlobSize: secret.len() as u32,
        CredentialBlob: secret.as_ptr().cast_mut(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    // Generic credentials are limited to 5 * 512 bytes by the Credential
    // Manager; the recovery key and App Lock records are far below it.
    if secret.len() > 5 * 512 {
        return Err("Секрет слишком велик для хранилища Windows".into());
    }
    unsafe { CredWriteW(&mut credential, 0) }
        .map_err(|error| format!("Не удалось сохранить секрет в Credential Manager: {error}"))
}

/// Loads a secret. `Ok(None)` means the credential does not exist.
pub fn load(target: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    let target = wide(target);
    let mut credential = std::ptr::null_mut();
    match unsafe { CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut credential) } {
        Ok(()) => {}
        Err(error) if is_not_found(&error) => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Не удалось прочитать секрет из Credential Manager: {error}"
            ));
        }
    }
    if credential.is_null() {
        return Err("Credential Manager вернул пустую запись".into());
    }
    let result = (|| {
        let credential = unsafe { &*credential };
        let size = credential.CredentialBlobSize as usize;
        if size == 0 || credential.CredentialBlob.is_null() {
            return Err("Данные в Credential Manager повреждены".into());
        }
        // Copy before CredFree; the returned bytes are wiped on drop.
        let bytes = unsafe {
            std::slice::from_raw_parts(credential.CredentialBlob, size).to_vec()
        };
        Ok(Some(Zeroizing::new(bytes)))
    })();
    unsafe { CredFree(credential.cast::<c_void>()) };
    result
}

/// Deletes a secret. A missing credential is not an error.
pub fn delete(target: &str) -> Result<(), String> {
    let target = wide(target);
    match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) } {
        Ok(()) => Ok(()),
        Err(error) if is_not_found(&error) => Ok(()),
        Err(error) => Err(format!(
            "Не удалось удалить секрет из Credential Manager: {error}"
        )),
    }
}

fn is_not_found(error: &windows::core::Error) -> bool {
    let code = error.code().0 as u32;
    code & 0xffff_0000 == 0x8007_0000 && code & 0xffff == 1168
}

fn user_name() -> String {
    std::env::var("USERNAME").unwrap_or_else(|_| "fernruf".into())
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value).encode_wide().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_deletes_a_generic_credential() {
        let target = format!(
            "com.dimadr.fernruf.test/{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        );
        let secret = b"0123456789abcdef0123456789abcdef";
        store(&target, secret).unwrap();
        let loaded = load(&target).unwrap().unwrap();
        assert_eq!(&loaded[..], secret);
        delete(&target).unwrap();
        assert!(load(&target).unwrap().is_none());
        delete(&target).unwrap();
    }

    #[test]
    fn rejects_oversized_secrets_without_touching_the_store() {
        let target = "com.dimadr.fernruf.test/oversized";
        assert!(store(target, &[0u8; 5 * 512 + 1]).is_err());
        assert!(load(target).unwrap().is_none());
    }
}
