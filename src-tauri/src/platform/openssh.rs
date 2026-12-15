//! Resolves and verifies the system OpenSSH tools.
//!
//! Fernruf must never execute an `ssh` found through a user-writable `PATH`
//! entry or a relative path. On macOS the system tools live in `/usr/bin`; on
//! Windows the OS ships them in `<GetSystemDirectoryW>\OpenSSH`. The Windows
//! resolver uses the OS API (not `%SystemRoot%` from the environment), rejects
//! reparse-point redirection, validates the Authenticode signature and the
//! expected Microsoft publisher, and re-checks the file identity on every
//! resolution so a replaced binary is never spawned.

use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, String>;

const WINDOWS_TOOLS: &[&str] = &["ssh", "ssh-add", "ssh-keygen"];

/// Absolute path of a trusted OpenSSH tool (`ssh`, `ssh-add`, `ssh-keygen`).
pub fn program(name: &str) -> Result<PathBuf> {
    #[cfg(windows)]
    {
        windows_program(name).map(|(path, _)| path)
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        Ok(PathBuf::from(format!("/usr/bin/{name}")))
    }
}

#[cfg(windows)]
pub(crate) struct PinnedTool {
    _directory: std::fs::File,
    _image: std::fs::File,
}

/// ProcessTree and ConPTY also launch ordinary shells. Only the OpenSSH
/// tools have a system-installation trust policy. Keep both handles until
/// CreateProcess returns, including during a ConPTY fallback attempt.
#[cfg(windows)]
pub(crate) fn pin_for_spawn(path: &std::path::Path) -> Result<Option<PinnedTool>> {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return Ok(None);
    };
    let Some(&name) = WINDOWS_TOOLS.iter().find(|name| name.eq_ignore_ascii_case(stem)) else {
        return Ok(None);
    };
    let (trusted, pin) = windows_program(name)?;
    if path.as_os_str() != trusted.as_os_str() {
        return Err(format!("Unexpected OpenSSH executable path ({name})"));
    }
    Ok(Some(pin))
}

#[cfg(windows)]
fn windows_program(name: &str) -> Result<(PathBuf, PinnedTool)> {
    use std::{
        collections::HashMap,
        fs,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
        sync::{LazyLock, Mutex},
    };

    static IDENTITIES: LazyLock<Mutex<HashMap<String, (u64, u64)>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    if !WINDOWS_TOOLS.contains(&name) {
        return Err(format!("Неподдерживаемая программа OpenSSH: {name}"));
    }
    let system = system_directory()?;
    if !system.is_absolute() {
        return Err("Системный каталог Windows не является абсолютным".into());
    }
    let openssh = system.join("OpenSSH");
    // Reject a junction/symlink that redirects the installation directory.
    let dir_meta = fs::symlink_metadata(&openssh)
        .map_err(|error| format!("Системный OpenSSH не найден: {error}"))?;
    if dir_meta.file_attributes() & 0x400 != 0 || !dir_meta.is_dir() {
        return Err("Системный каталог OpenSSH перенаправлен или не является каталогом".into());
    }
    let directory = crate::platform::windows::file::open_directory(&openssh)
        .map_err(|error| error.to_string())?;
    let candidate = openssh.join(format!("{name}.exe"));
    let meta = fs::symlink_metadata(&candidate)
        .map_err(|error| format!("Системный OpenSSH {name} не найден: {error}"))?;
    if meta.file_attributes() & 0x400 != 0 || !meta.is_file() || meta.len() == 0 {
        return Err(format!("Системный OpenSSH {name} не является обычным файлом"));
    }
    let canonical_dir = fs::canonicalize(&openssh)
        .map_err(|error| format!("Не удалось проверить каталог OpenSSH: {error}"))?;
    let canonical_parent = fs::canonicalize(candidate.parent().unwrap())
        .map_err(|error| format!("Не удалось проверить каталог OpenSSH: {error}"))?;
    if canonical_parent != canonical_dir {
        return Err(format!("Путь OpenSSH {name} перенаправлен"));
    }

    use windows::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
    let handle = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(&candidate)
        .map_err(|error| format!("Не удалось открыть OpenSSH {name}: {error}"))?;
    let pinned = handle.metadata().map_err(|e| e.to_string())?;
    if !pinned.is_file() || pinned.file_attributes() & 0x400 != 0 || pinned.len() == 0 {
        return Err(format!("Системный OpenSSH {name} не является обычным файлом"));
    }
    let identity = crate::platform::windows::file::file_identity(&handle)
        .map_err(|error| format!("Не удалось определить идентичность OpenSSH {name}: {error}"))?;
    verify_authenticode(&candidate, name)?;
    // Compare and publish the first trusted identity in one critical section.
    let mut known = IDENTITIES.lock().unwrap_or_else(|e| e.into_inner());
    if *known.entry(name.to_string()).or_insert(identity) != identity {
        return Err(format!("Исполняемый файл OpenSSH {name} изменился после проверки"));
    }
    Ok((candidate, PinnedTool { _directory: directory, _image: handle }))
}

#[cfg(windows)]
fn system_directory() -> Result<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buffer = vec![0u16; 260];
    loop {
        let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
        if length == 0 {
            return Err("GetSystemDirectoryW не вернул системный каталог".into());
        }
        if length < buffer.len() {
            buffer.truncate(length);
            return Ok(PathBuf::from(OsString::from_wide(&buffer)));
        }
        buffer.resize(length, 0);
    }
}

#[cfg(windows)]
fn verify_authenticode(path: &std::path::Path, name: &str) -> Result<()> {
    let embedded = verify_embedded(path, name);
    if embedded.is_ok() {
        return Ok(());
    }
    match verify_catalog(path, name) {
        Ok(()) => Ok(()),
        Err(catalog) => Err(format!(
            "Подпись OpenSSH {name} не прошла проверку ({}; {catalog})",
            embedded.err().unwrap_or_default()
        )),
    }
}

#[cfg(windows)]
fn wide0(path: &std::path::Path) -> Vec<u16> {
    std::os::windows::ffi::OsStrExt::encode_wide(path.as_os_str())
        .chain(Some(0))
        .collect()
}

#[cfg(windows)]
fn run_wintrust(
    mut data: windows::Win32::Security::WinTrust::WINTRUST_DATA,
    name: &str,
) -> Result<()> {
    use std::{ffi::c_void, ptr};
    use windows::{
        core::GUID,
        Win32::{
            Foundation::HWND,
            Security::WinTrust::{
                WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
                WINTRUST_ACTION_GENERIC_VERIFY_V2, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
            },
        },
    };
    let mut action: GUID = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    let status = unsafe {
        WinVerifyTrust(
            HWND(ptr::null_mut()),
            &mut action,
            &mut data as *mut _ as *mut c_void,
        )
    };
    let verdict = if status == 0 {
        unsafe {
            let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
            if provider.is_null() {
                Err("Не удалось получить данные подписи OpenSSH".to_string())
            } else {
                let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
                if signer.is_null()
                    || (*signer).csCertChain == 0
                    || (*signer).pasCertChain.is_null()
                {
                    Err("Не удалось получить сертификат подписанта OpenSSH".to_string())
                } else {
                    let cert = (*(*signer).pasCertChain).pCert;
                    if cert.is_null() {
                        Err("Не удалось получить сертификат подписанта OpenSSH".to_string())
                    } else {
                        check_publisher(cert, name)
                    }
                }
            }
        }
    } else {
        Err(format!("код WinVerifyTrust 0x{:08X}", status as u32))
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    let _ = unsafe {
        WinVerifyTrust(
            HWND(ptr::null_mut()),
            &mut action,
            &mut data as *mut _ as *mut c_void,
        )
    };
    verdict
}

#[cfg(windows)]
fn verify_embedded(path: &std::path::Path, name: &str) -> Result<()> {
    use std::{mem::size_of, ptr};
    use windows::{
        core::PCWSTR,
        Win32::Security::WinTrust::{
            WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOKE_NONE,
            WTD_UI_NONE,
        },
    };
    let wide = wide0(path);
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        hFile: Default::default(),
        pgKnownSubject: ptr::null_mut(),
    };
    let data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file_info },
        ..Default::default()
    };
    run_wintrust(data, name)
}

#[cfg(windows)]
fn verify_catalog(path: &std::path::Path, name: &str) -> Result<()> {
    use std::{
        fs::File,
        mem::size_of,
        os::windows::io::AsRawHandle,
        ptr,
    };
    use windows::{
        core::PCWSTR,
        Win32::{
            Foundation::HANDLE,
            Security::{
                Cryptography::Catalog::{
                    CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2,
                    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
                    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext, CATALOG_INFO,
                },
                WinTrust::{
                    WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_DATA_0, WTD_CHOICE_CATALOG,
                    WTD_REVOKE_NONE, WTD_UI_NONE,
                },
            },
        },
    };
    let file = File::open(path).map_err(|error| format!("открытие файла: {error}"))?;
    let handle = HANDLE(file.as_raw_handle());
    let mut admin: isize = 0;
    unsafe { CryptCATAdminAcquireContext2(&mut admin, None, PCWSTR::null(), None, None) }
        .map_err(|error| format!("CryptCATAdminAcquireContext2: {error}"))?;
    let verdict = (|| -> Result<()> {
        let mut length: u32 = 0;
        unsafe {
            CryptCATAdminCalcHashFromFileHandle2(admin, handle, &mut length, None, None)
        }
        .map_err(|error| format!("CryptCATAdminCalcHashFromFileHandle2: {error}"))?;
        if length == 0 || length > 128 {
            return Err("некорректная длина хэша каталога".into());
        }
        let mut hash = vec![0u8; length as usize];
        unsafe {
            CryptCATAdminCalcHashFromFileHandle2(
                admin,
                handle,
                &mut length,
                Some(hash.as_mut_ptr()),
                None,
            )
        }
        .map_err(|error| format!("CryptCATAdminCalcHashFromFileHandle2: {error}"))?;
        let cat = unsafe { CryptCATAdminEnumCatalogFromHash(admin, &hash, None, None) };
        if cat == 0 {
            return Err("файл не найден в системном каталоге подписей".into());
        }
        let result = (|| -> Result<()> {
            let mut info = CATALOG_INFO {
                cbStruct: size_of::<CATALOG_INFO>() as u32,
                ..Default::default()
            };
            unsafe { CryptCATCatalogInfoFromContext(cat, &mut info, 0) }
                .map_err(|error| format!("CryptCATCatalogInfoFromContext: {error}"))?;
            let catalog: Vec<u16> = info
                .wszCatalogFile
                .iter()
                .copied()
                .take_while(|&unit| unit != 0)
                .chain(Some(0))
                .collect();
            let file_name = path
                .file_name()
                .ok_or_else(|| "некорректное имя файла".to_string())?;
            let member = wide0(std::path::Path::new(file_name));
            // Keep the member path wide string alive across WinVerifyTrust.
            let member_path = wide0(path);
            let mut catalog_info = WINTRUST_CATALOG_INFO {
                cbStruct: size_of::<WINTRUST_CATALOG_INFO>() as u32,
                dwCatalogVersion: 0,
                pcwszCatalogFilePath: PCWSTR(catalog.as_ptr()),
                pcwszMemberTag: PCWSTR(member.as_ptr()),
                pcwszMemberFilePath: PCWSTR(member_path.as_ptr()),
                hMemberFile: handle,
                pbCalculatedFileHash: hash.as_mut_ptr(),
                cbCalculatedFileHash: hash.len() as u32,
                pcCatalogContext: cat as *mut _,
                hCatAdmin: admin,
            };
            let data = WINTRUST_DATA {
                cbStruct: size_of::<WINTRUST_DATA>() as u32,
                dwUIChoice: WTD_UI_NONE,
                fdwRevocationChecks: WTD_REVOKE_NONE,
                dwUnionChoice: WTD_CHOICE_CATALOG,
                Anonymous: WINTRUST_DATA_0 { pCatalog: &mut catalog_info },
                ..Default::default()
            };
            run_wintrust(data, name)
        })();
        unsafe {
            CryptCATAdminReleaseCatalogContext(admin, cat, 0);
        }
        result
    })();
    unsafe {
        CryptCATAdminReleaseContext(admin, 0);
    }
    verdict
}

#[cfg(windows)]
unsafe fn check_publisher(cert: *const windows::Win32::Security::Cryptography::CERT_CONTEXT, name: &str) -> Result<()> {
    use windows::Win32::Security::Cryptography::{
        CertGetNameStringW, CERT_NAME_ATTR_TYPE, CERT_NAME_SIMPLE_DISPLAY_TYPE,
    };
    fn read_name(
        cert: *const windows::Win32::Security::Cryptography::CERT_CONTEXT,
        kind: u32,
        parameter: Option<*const std::ffi::c_void>,
    ) -> Result<String> {
        let mut buffer = vec![0u16; 512];
        let length = unsafe {
            CertGetNameStringW(cert, kind, 0, parameter, Some(&mut buffer))
        } as usize;
        if length == 0 || length > buffer.len() {
            return Err("Не удалось прочитать имя подписанта OpenSSH".into());
        }
        Ok(String::from_utf16_lossy(&buffer[..length - 1]))
    }
    let display = read_name(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, None)?;
    let oid = b"2.5.4.10\0";
    let organization = read_name(
        cert,
        CERT_NAME_ATTR_TYPE,
        Some(oid.as_ptr() as *const std::ffi::c_void),
    )?;
    if display != "Microsoft Windows" || organization != "Microsoft Corporation" {
        return Err(format!(
            "Неожиданный издатель OpenSSH {name}: {display} / {organization}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_resolves_an_absolute_program() {
        for name in ["ssh", "ssh-add", "ssh-keygen"] {
            let path = program(name).unwrap();
            assert!(path.is_absolute(), "{}", path.display());
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_rejects_unknown_tool_names() {
        assert!(program("cmd").is_err());
        assert!(program("../ssh").is_err());
        assert!(program("ssh;calc").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_uses_the_os_shipped_openssh_directory() {
        let path = program("ssh").unwrap();
        assert!(path.ends_with("OpenSSH\\ssh.exe"), "{}", path.display());
        assert!(path.is_absolute());
    }

    #[cfg(windows)]
    #[test]
    fn spawn_rejects_an_alternate_path_and_accepts_the_system_image() {
        let trusted = program("ssh").unwrap();
        assert!(pin_for_spawn(&trusted).unwrap().is_some());
        assert!(pin_for_spawn(&std::env::temp_dir().join("SSH.EXE")).is_err());
        assert!(pin_for_spawn(std::path::Path::new("ssh")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_ssh_binary_reports_a_version() {
        let output = std::process::Command::new(program("ssh").unwrap())
            .arg("-V")
            .output()
            .unwrap();
        assert!(output.status.success());
        let version = String::from_utf8_lossy(&output.stderr);
        assert!(version.contains("OpenSSH"), "{version}");
    }
}
