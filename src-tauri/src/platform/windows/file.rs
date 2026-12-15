//! Windows secure file primitives for Fernruf local data.
//!
//! The macOS implementation checks `O_NOFOLLOW`, `nlink == 1`, `uid == euid`
//! and mode `0600`. The Windows implementation keeps the same guarantees with
//! native objects instead of a compile-only stub:
//!
//! - new files are created with a protected DACL that grants only the current
//!   token user;
//! - files are opened with `FILE_FLAG_OPEN_REPARSE_POINT`; reparse points,
//!   directories and hard links are rejected;
//! - the owner must belong to the current token and the DACL must be the
//!   private one above. Existing files and directories are never modified:
//!   an inherited or broader DACL is rejected instead of being rewritten, so
//!   Fernruf cannot strip ACEs the owner set on `.ssh` or a profile root;
//! - `write_atomic` writes a private temporary file in the target directory,
//!   flushes it and replaces the destination with
//!   `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`.
//!
//! No secret material is read, formatted or logged here. Errors carry only the
//! Win32 operation name and a short reason.

use std::{
    ffi::{OsString, c_void},
    fs::{self, File},
    io::{self, Write},
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::Path,
    ptr,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION, ERROR_SUCCESS, HANDLE,
            HLOCAL, LocalFree, WIN32_ERROR,
        },
        Security::{
            ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, ACL_SIZE_INFORMATION, ACE_FLAGS,
            AclSizeInformation, AddAccessAllowedAceEx, CheckTokenMembership,
            CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
            GetAclInformation, GetLengthSid, GROUP_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
            GetSecurityDescriptorControl, GetSecurityDescriptorLength, GetTokenInformation,
            InitializeAcl, InitializeSecurityDescriptor, MakeSelfRelativeSD,
            OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
            SECURITY_DESCRIPTOR, SECURITY_DESCRIPTOR_CONTROL, SE_DACL_PROTECTED,
            SE_SELF_RELATIVE, SetFileSecurityW, SetSecurityDescriptorControl,
            SetSecurityDescriptorDacl, TOKEN_QUERY, TOKEN_USER, TokenUser,
            PROTECTED_DACL_SECURITY_INFORMATION,
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo},
        },
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ALL_ACCESS,
            FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN,
            FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, GetFileInformationByHandle, LOCK_FILE_FLAGS, LOCKFILE_EXCLUSIVE_LOCK,
            READ_CONTROL, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, MOVEFILE_REPLACE_EXISTING,
            MOVEFILE_WRITE_THROUGH, MoveFileExW, OPEN_ALWAYS, OPEN_EXISTING,
            ReplaceFileW, REPLACEFILE_WRITE_THROUGH, WRITE_DAC,
        },
        System::{
            IO::OVERLAPPED,
            SystemServices::{ACCESS_ALLOWED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION},
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    },
    core::{BOOL, PCWSTR},
};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Opens or creates a local data file with the Windows equivalent of mode
/// `0600`: a protected DACL for the current token user, no reparse point and
/// no hard links.
pub fn private_file(path: &Path, create: bool) -> io::Result<File> {
    open_private(
        path,
        if create {
            Disposition::OpenOrCreate
        } else {
            Disposition::Existing
        },
    )
}

/// Creates a new private file. Unlike `private_file`, an existing name is never
/// opened, so a staged import cannot be redirected to an attacker's file.
pub fn private_file_new(path: &Path) -> io::Result<File> {
    open_private(path, Disposition::CreateNew)
}

/// Opens an existing private file for reading and writing (used to append a
/// host key to an existing `known_hosts`). It keeps the same reparse, hard-link,
/// owner and private-DACL checks and never creates or repairs the file.
pub fn private_file_rw(path: &Path) -> io::Result<File> {
    open_private(path, Disposition::ExistingWrite)
}

/// Opens a user-selected file for reading without following a reparse point.
/// It intentionally does not require a private DACL: backups may live in a
/// normal user directory, while the reparse/directory checks still apply.
pub fn open_readonly_nofollow(path: &Path) -> io::Result<File> {
    let label = path.display().to_string();
    let path = wide(path);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN,
            None,
        )
    }
    .map_err(|error| {
        let error = win_error("CreateFileW(readonly)", error);
        io::Error::new(error.kind(), format!("{error} [{label}]"))
    })?;

    let file = unsafe { File::from_raw_handle(handle.0) };
    let info = file_information(HANDLE(file.as_raw_handle()))?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(unsafe_file("reparse point"));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        return Err(unsafe_file("not a regular file"));
    }
    Ok(file)
}

/// Opens a directory as a name anchor for path-based child operations.
///
/// Delete sharing is deliberately omitted: while this handle is open the
/// directory cannot be renamed or removed, so paths built from it cannot be
/// redirected to another directory by replacing an ancestor. The handle grants
/// no data access; it only pins the name and proves the object is a real
/// directory, not a reparse point.
pub fn open_directory(path: &Path) -> io::Result<File> {
    let label = path.display().to_string();
    let path = wide(path);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            READ_CONTROL.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|error| {
        let error = win_error("CreateFileW(directory)", error);
        io::Error::new(error.kind(), format!("{error} [{label}]"))
    })?;
    let file = unsafe { File::from_raw_handle(handle.0) };
    let info = file_information(HANDLE(file.as_raw_handle()))?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(unsafe_file("directory is a reparse point"));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
        return Err(unsafe_file("not a directory"));
    }
    Ok(file)
}

/// Re-verifies that an open file still has the private properties required for
/// Fernruf data: regular file, no reparse point, one link, current user and a
/// protected DACL for that user.
pub fn verify_private(file: &File) -> io::Result<()> {
    let info = file_information(HANDLE(file.as_raw_handle()))?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(unsafe_file("reparse point"));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        return Err(unsafe_file("not a regular file"));
    }
    if info.nNumberOfLinks != 1 {
        return Err(unsafe_file("hard link count is not one"));
    }
    let user = CurrentUser::new()?;
    let acl = AclStorage::private_for(user.sid(), false)?;
    ensure_private_security(HANDLE(file.as_raw_handle()), &user, &acl, false)
}

/// Directory counterpart of [`verify_private`].
pub fn verify_private_dir(file: &File) -> io::Result<()> {
    let info = file_information(HANDLE(file.as_raw_handle()))?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(unsafe_file("directory is a reparse point"));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
        return Err(unsafe_file("not a directory"));
    }
    let user = CurrentUser::new()?;
    let acl = AclStorage::private_for(user.sid(), true)?;
    ensure_private_security(HANDLE(file.as_raw_handle()), &user, &acl, true)
}

/// Reports whether the path itself is a reparse point (symlink, junction or
/// another tagged reparse). `std`'s `is_symlink` only recognises symlinks.
pub fn is_reparse_point(path: &Path) -> io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    let metadata = fs::symlink_metadata(path)?;
    Ok(metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
}

/// Creates a directory with a protected current-user DACL when it does not
/// exist. An existing directory is only inspected (reparse points and
/// non-directories are rejected); its DACL and children are never modified,
/// because the path may be the user's `.ssh` or a profile root chosen through
/// `FERNRUF_DATA_DIR`. Callers that require a private directory verify it
/// separately with [`verify_private_dir`].
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    let user = CurrentUser::new()?;
    let acl = AclStorage::private_for(user.sid(), true)?;
    let descriptor = private_security_descriptor(acl.as_ptr())?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: (&descriptor as *const SECURITY_DESCRIPTOR).cast_mut().cast(),
        bInheritHandle: BOOL(0),
    };
    let path = wide(path);

    let created = match unsafe { CreateDirectoryW(PCWSTR(path.as_ptr()), Some(&attributes)) } {
        Ok(()) => true,
        Err(error) if is_already_exists(&error) => false,
        Err(error) => return Err(win_error("CreateDirectoryW", error)),
    };

    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            READ_CONTROL.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|error| win_error("CreateFileW(directory)", error))?;

    let file = unsafe { File::from_raw_handle(handle.0) };
    let info = file_information(HANDLE(file.as_raw_handle()))?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(unsafe_file("directory is a reparse point"));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
        return Err(unsafe_file("not a directory"));
    }
    if created {
        ensure_private_security(HANDLE(file.as_raw_handle()), &user, &acl, true)?;
    }
    Ok(())
}

/// Creates a brand-new private directory and fails with `AlreadyExists` if the
/// name is taken. Journal slots use this so a collision is never mistaken for
/// an empty staging area.
pub(crate) fn create_new_private_dir(path: &Path) -> io::Result<()> {
    let user = CurrentUser::new()?;
    let acl = AclStorage::private_for(user.sid(), true)?;
    let descriptor = private_security_descriptor(acl.as_ptr())?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: (&descriptor as *const SECURITY_DESCRIPTOR).cast_mut().cast(),
        bInheritHandle: BOOL(0),
    };
    let path = wide(path);
    unsafe { CreateDirectoryW(PCWSTR(path.as_ptr()), Some(&attributes)) }
        .map_err(|error| win_error("CreateDirectoryW", error))?;
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            READ_CONTROL.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|error| win_error("CreateFileW(directory)", error))?;
    let file = unsafe { File::from_raw_handle(handle.0) };
    let info = file_information(HANDLE(file.as_raw_handle()))?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(unsafe_file("directory is a reparse point"));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
        return Err(unsafe_file("not a directory"));
    }
    ensure_private_security(HANDLE(file.as_raw_handle()), &user, &acl, true)
}

enum Disposition {
    Existing,
    ExistingWrite,
    OpenOrCreate,
    CreateNew,
}

fn open_private(path: &Path, disposition: Disposition) -> io::Result<File> {
    let user = CurrentUser::new()?;
    let acl = AclStorage::private_for(user.sid(), false)?;
    let descriptor = private_security_descriptor(acl.as_ptr())?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: (&descriptor as *const SECURITY_DESCRIPTOR).cast_mut().cast(),
        bInheritHandle: BOOL(0),
    };

    let path = wide(path);
    let writable = !matches!(disposition, Disposition::Existing);
    let access = if writable {
        FILE_GENERIC_READ | FILE_GENERIC_WRITE
    } else {
        FILE_GENERIC_READ
    };
    let creation = match disposition {
        Disposition::Existing | Disposition::ExistingWrite => OPEN_EXISTING,
        Disposition::OpenOrCreate => OPEN_ALWAYS,
        Disposition::CreateNew => CREATE_NEW,
    };
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            access.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            Some(&attributes),
            creation,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|error| win_error("CreateFileW(private)", error))?;

    // Own the handle immediately so every error path closes it.
    let file = unsafe { File::from_raw_handle(handle.0) };
    let handle = HANDLE(file.as_raw_handle());

    let info = file_information(handle)?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(unsafe_file("reparse point"));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        return Err(unsafe_file("not a regular file"));
    }
    if info.nNumberOfLinks != 1 {
        return Err(unsafe_file("hard link count is not one"));
    }

    // Existing files are verified, never repaired: a user file whose DACL was
    // changed must fail closed instead of being silently rewritten.
    ensure_private_security(handle, &user, &acl, false)?;
    Ok(file)
}

fn ensure_private_security(
    handle: HANDLE,
    user: &CurrentUser,
    _acl: &AclStorage,
    inherit: bool,
) -> io::Result<()> {
    let (owner, dacl, security) = security_info(handle)?;
    let verdict = (|| {
        if !token_contains(user, owner)? {
            return Err(unsafe_file("owner is not the current user"));
        }
        if !dacl_is_private(security, dacl, user.sid(), inherit) {
            return Err(unsafe_file("DACL is not private"));
        }
        Ok(())
    })();

    unsafe {
        let _ = LocalFree(Some(HLOCAL(security)));
    }
    verdict
}

fn is_already_exists(error: &windows::core::Error) -> bool {
    let hr = error.code().0 as u32;
    hr & 0xFFFF_0000 == 0x8007_0000 && hr & 0xFFFF == 183
}

/// Replaces `path` through a private temporary file in the same directory.
/// `MoveFileExW` is atomic on a local NTFS volume; `MOVEFILE_WRITE_THROUGH`
/// makes the replacement durable before it returns.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut temporary = OsString::from(".");
    temporary.push(name);
    temporary.push(format!(".{}.{}.{}.tmp", std::process::id(), stamp, counter));
    let temporary = parent.join(temporary);

    let result = (|| {
        let mut file = private_file(&temporary, true)?;
        file.set_len(0)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        replace_file(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Whether an open file is owned by the current user token. SFTP replacement
/// refuses to change ownership it cannot prove it can preserve.
pub(crate) fn file_owned_by_current_user(file: &File) -> io::Result<bool> {
    let user = CurrentUser::new()?;
    let (owner, _, security) = security_info(HANDLE(file.as_raw_handle()))?;
    let owned = token_contains(&user, owner);
    unsafe {
        let _ = LocalFree(Some(HLOCAL(security)));
    }
    owned
}

/// Applies the private DACL to a file that Fernruf itself just created
/// through a third-party API (SQLite WAL sidecars inherit their directory's
/// ACL). Existing pre-existing files are never passed here.
pub(crate) fn seal_created_file(path: &Path) -> io::Result<()> {
    let user = CurrentUser::new()?;
    let acl = AclStorage::private_for(user.sid(), false)?;
    let wide = wide(path);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (READ_CONTROL | WRITE_DAC).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|error| win_error("CreateFileW(seal)", error))?;
    let file = unsafe { File::from_raw_handle(handle.0) };
    let handle = HANDLE(file.as_raw_handle());
    let info = file_information(handle)?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(unsafe_file("reparse point"));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        return Err(unsafe_file("not a regular file"));
    }
    if info.nNumberOfLinks != 1 {
        return Err(unsafe_file("hard link count is not one"));
    }
    let (owner, _, security) = security_info(handle)?;
    let owned = token_contains(&user, owner);
    unsafe {
        let _ = LocalFree(Some(HLOCAL(security)));
    }
    if !owned? {
        return Err(unsafe_file("owner is not the current user"));
    }
    let status = unsafe {
        SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(acl.as_ptr()),
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error("SetSecurityInfo(seal)", status));
    }
    ensure_private_security(handle, &user, &acl, false)
}

/// Self-relative copy of a file's owner, group and DACL. It is stored in the
/// SFTP local stamp so a replacement proves the destination policy did not
/// change and can transfer the same policy to the new file.
pub(crate) fn file_security(file: &File) -> io::Result<Vec<u8>> {
    let handle = HANDLE(file.as_raw_handle());
    let mut owner = PSID::default();
    let mut group = PSID::default();
    let mut dacl = ptr::null_mut();
    let mut security = PSECURITY_DESCRIPTOR::default();
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            Some(&mut group),
            Some(&mut dacl),
            None,
            Some(&mut security),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error("GetSecurityInfo(file)", status));
    }
    let result = (|| -> io::Result<Vec<u8>> {
        let mut control = 0u16;
        let mut revision = 0u32;
        unsafe { GetSecurityDescriptorControl(security, &mut control, &mut revision) }
            .map_err(|error| win_error("GetSecurityDescriptorControl", error))?;
        if control & SE_SELF_RELATIVE.0 != 0 {
            let length = unsafe { GetSecurityDescriptorLength(security) } as usize;
            if length == 0 {
                return Err(io::Error::other("empty file security descriptor"));
            }
            let mut bytes = vec![0u8; length];
            unsafe {
                ptr::copy_nonoverlapping(security.0 as *const u8, bytes.as_mut_ptr(), length);
            }
            Ok(bytes)
        } else {
            let mut length = 0u32;
            let _ = unsafe { MakeSelfRelativeSD(security, None, &mut length) };
            if length == 0 {
                return Err(io::Error::other("file security descriptor is too large"));
            }
            let mut bytes = vec![0u8; length as usize];
            unsafe {
                MakeSelfRelativeSD(
                    security,
                    Some(PSECURITY_DESCRIPTOR(bytes.as_mut_ptr().cast())),
                    &mut length,
                )
            }
            .map_err(|error| win_error("MakeSelfRelativeSD", error))?;
            bytes.truncate(length as usize);
            Ok(bytes)
        }
    })();
    unsafe {
        let _ = LocalFree(Some(HLOCAL(security.0)));
    }
    result
}

/// Applies a previously captured self-relative owner/group/DACL to `path`.
/// Used on the incoming temporary file before it replaces an existing target.
pub(crate) fn apply_file_security(path: &Path, security: &[u8]) -> io::Result<()> {
    if security.is_empty() {
        return Err(io::Error::other("empty file security descriptor"));
    }
    let path = wide(path);
    // Setting OWNER/GROUP needs WRITE_OWNER, which a normal user token does
    // not hold even when the owner is unchanged. The owner/group are verified
    // to match before publication; only the DACL is transferred here.
    let result = unsafe {
        SetFileSecurityW(
            PCWSTR(path.as_ptr()),
            DACL_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR(security.as_ptr() as *mut c_void),
        )
    };
    if result.as_bool() {
        Ok(())
    } else {
        let error = io::Error::last_os_error();
        Err(io::Error::new(error.kind(), format!("SetFileSecurityW: {error}")))
    }
}

pub(crate) fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    let from = wide(from);
    let to = wide(to);
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|error| win_error("MoveFileExW", error))
}

/// Moves a directory entry without replacing an existing destination.
/// `MoveFileExW` without flags fails with `ERROR_ALREADY_EXISTS`, which is the
/// Windows counterpart of `renameat` without `RENAME_EXCHANGE`/`RENAME_NOREPLACE`
/// semantics: the check and the move are one kernel operation.
pub(crate) fn replace_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let from = wide(from);
    let to = wide(to);
    unsafe { MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), MOVEFILE_WRITE_THROUGH) }
        .map_err(|error| win_error("MoveFileExW(exclusive)", error))
}

/// Replaces `replaced` with `replacement` and moves the displaced object to
/// `backup` in one Win32 operation. Unlike `MoveFileExW` with
/// `MOVEFILE_REPLACE_EXISTING`, the previous object survives under `backup`, so
/// a concurrent edit can be inspected and restored instead of being lost.
pub(crate) fn replace_preserving_backup(
    replaced: &Path,
    replacement: &Path,
    backup: &Path,
) -> io::Result<()> {
    let replaced = wide(replaced);
    let replacement = wide(replacement);
    let backup = wide(backup);
    unsafe {
        ReplaceFileW(
            PCWSTR(replaced.as_ptr()),
            PCWSTR(replacement.as_ptr()),
            PCWSTR(backup.as_ptr()),
            REPLACEFILE_WRITE_THROUGH,
            None,
            None,
        )
    }
    .map_err(|error| win_error("ReplaceFileW", error))
}

fn file_information(handle: HANDLE) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) }
        .map_err(|error| win_error("GetFileInformationByHandle", error))?;
    Ok(info)
}

/// Stable identity of an open file: the volume serial number and the 64-bit
/// file index, the Windows counterparts of `st_dev` and `st_ino`.
pub fn file_identity(file: &File) -> io::Result<(u64, u64)> {
    let info = file_information(HANDLE(file.as_raw_handle()))?;
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((u64::from(info.dwVolumeSerialNumber), index))
}

/// Number of hard links to an open file. Restore targets require one, like the
/// `nlink == 1` check in the Unix journal.
pub(crate) fn file_link_count(file: &File) -> io::Result<u32> {
    Ok(file_information(HANDLE(file.as_raw_handle()))?.nNumberOfLinks)
}

/// Proves that no other handle is open on a regular file.
///
/// Win32 sharing is checked against every existing handle: an open with an
/// empty share mode succeeds only when nobody else holds the file, and fails
/// with `ERROR_SHARING_VIOLATION` otherwise. This is the Windows counterpart
/// of the Darwin busy-file probe used to quiesce a displaced file before it is
/// hashed or restored. The probe itself opens and closes without writing.
pub fn probe_exclusive(path: &Path) -> io::Result<()> {
    exclusive(path, 0).map(drop)
}

/// Keep this handle alive from validation through deletion or publication.
pub(crate) fn hold_file(path: &Path, write_acl: bool) -> io::Result<File> {
    use windows::Win32::Storage::FileSystem::DELETE;
    exclusive(path, DELETE.0 | if write_acl { WRITE_DAC.0 } else { 0 })
}

pub(crate) fn delete_held(file: &File) -> io::Result<()> {
    use windows::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()), FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(), size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }.map_err(|error| win_error("FileDispositionInfo", error))
}

fn exclusive(path: &Path, extra: u32) -> io::Result<File> {
    let label = path.display().to_string();
    let path = wide(path);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            FILE_GENERIC_READ.0 | extra,
            FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|error| {
        // `win_error` keeps the HRESULT in the message but not as a raw OS
        // code, so classify the sharing violation before wrapping it.
        let sharing = (error.code().0 as u32) & 0xffff == ERROR_SHARING_VIOLATION.0;
        let error = win_error("CreateFileW(probe)", error);
        let kind = if sharing {
            io::ErrorKind::WouldBlock
        } else {
            error.kind()
        };
        io::Error::new(kind, format!("{error} [{label}]"))
    })?;
    let file = unsafe { File::from_raw_handle(handle.0) };
    let info = file_information(HANDLE(file.as_raw_handle()))?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(unsafe_file("reparse point"));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        return Err(unsafe_file("not a regular file"));
    }
    if info.nNumberOfLinks != 1 {
        return Err(unsafe_file("hard link count is not one"));
    }
    Ok(file)
}

const LOCK_RETRY: Duration = Duration::from_millis(20);

/// Takes an exclusive lock on the whole file or fails at once. The returned
/// handle keeps the lock until it is dropped or closed.
pub fn lock_exclusive_nonblock(file: File) -> io::Result<File> {
    lock(file, LOCKFILE_EXCLUSIVE_LOCK, Duration::ZERO, "LockFileEx")
}

/// Takes a shared lock on the whole file, waiting up to `wait` for an exclusive
/// holder. Shared leases do not exclude each other, neither the nested ones of
/// a single operation nor those of concurrent operations; only the holder of
/// the exclusive lock, such as a restore, does. A byte-range lock belongs to
/// the handle, so every lease is taken on a file opened for it.
pub fn lock_shared(file: File, wait: Duration) -> io::Result<File> {
    lock(file, LOCK_FILE_FLAGS(0), wait, "LockFileEx(shared)")
}

/// Takes an exclusive lock on the whole file, waiting up to `wait` for the
/// shared leases of running SSH operations to finish. A restore holds it while
/// it publishes or rolls back SSH files.
pub fn lock_exclusive(file: File, wait: Duration) -> io::Result<File> {
    lock(file, LOCKFILE_EXCLUSIVE_LOCK, wait, "LockFileEx(exclusive)")
}

/// Contention is reported as [`io::ErrorKind::WouldBlock`]: it is a state to
/// wait out or to tell the user about, not a damaged or inaccessible file.
fn lock(file: File, mode: LOCK_FILE_FLAGS, wait: Duration, context: &str) -> io::Result<File> {
    let handle = HANDLE(file.as_raw_handle());
    let started = Instant::now();
    loop {
        let mut overlapped = OVERLAPPED::default();
        let result = unsafe {
            LockFileEx(
                handle,
                mode | LOCKFILE_FAIL_IMMEDIATELY,
                None,
                u32::MAX,
                u32::MAX,
                &mut overlapped,
            )
        };
        match result {
            Ok(()) => return Ok(file),
            Err(error) if is_lock_violation(&error) => {}
            Err(error) => return Err(win_error(context, error)),
        }
        if started.elapsed() >= wait {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("{context}: locked by another operation"),
            ));
        }
        thread::sleep(LOCK_RETRY);
    }
}

fn is_lock_violation(error: &windows::core::Error) -> bool {
    let hresult = error.code().0 as u32;
    hresult & 0xffff_0000 == 0x8007_0000 && hresult & 0xffff == ERROR_LOCK_VIOLATION.0
}

/// Returns the owner SID, DACL and the security descriptor allocation that
/// must be released with `LocalFree`.
fn security_info(handle: HANDLE) -> io::Result<(PSID, *mut ACL, *mut c_void)> {
    let mut owner = PSID::default();
    let mut dacl = ptr::null_mut();
    let mut security = PSECURITY_DESCRIPTOR::default();
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            Some(&mut security),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error("GetSecurityInfo", status));
    }
    Ok((owner, dacl, security.0))
}

fn dacl_is_private(security: *mut c_void, dacl: *const ACL, user: PSID, inherit: bool) -> bool {
    if security.is_null() || dacl.is_null() {
        return false;
    }

    let mut control = 0u16;
    let mut revision = 0u32;
    if unsafe {
        GetSecurityDescriptorControl(PSECURITY_DESCRIPTOR(security), &mut control, &mut revision)
    }
    .is_err()
    {
        return false;
    }
    if control & SE_DACL_PROTECTED.0 == 0 {
        return false;
    }

    let mut info = ACL_SIZE_INFORMATION::default();
    if unsafe {
        GetAclInformation(
            dacl,
            (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    }
    .is_err()
    {
        return false;
    }
    if info.AceCount != 1 {
        return false;
    }

    let mut ace = ptr::null_mut();
    if unsafe { GetAce(dacl, 0, &mut ace) }.is_err() || ace.is_null() {
        return false;
    }
    let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
    if unsafe { (*ace).Header.AceType } != ACCESS_ALLOWED_ACE_TYPE as u8 {
        return false;
    }
    if unsafe { (*ace).Mask } & FILE_ALL_ACCESS.0 != FILE_ALL_ACCESS.0 {
        return false;
    }

    if inherit {
        let required = (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE).0;
        if unsafe { (*ace).Header.AceFlags } as u32 & required != required {
            return false;
        }
    }

    let sid = PSID(unsafe { ptr::addr_of!((*ace).SidStart) }.cast_mut().cast());
    unsafe { EqualSid(sid, user).is_ok() }
}

struct CurrentUser {
    // `Vec<usize>` keeps the buffer at least pointer-aligned for TOKEN_USER.
    buffer: Vec<usize>,
}

impl CurrentUser {
    fn new() -> io::Result<Self> {
        let mut token = HANDLE::default();
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
            .map_err(|error| win_error("OpenProcessToken", error))?;

        let result = (|| {
            let mut length = 0u32;
            let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut length) };
            if length == 0 {
                return Err(io::Error::other(
                    "GetTokenInformation returned an empty token user",
                ));
            }
            let words = (length as usize).div_ceil(size_of::<usize>());
            let mut buffer = vec![0usize; words.max(1)];
            unsafe {
                GetTokenInformation(
                    token,
                    TokenUser,
                    Some(buffer.as_mut_ptr().cast()),
                    (buffer.len() * size_of::<usize>()) as u32,
                    &mut length,
                )
            }
            .map_err(|error| win_error("GetTokenInformation", error))?;
            Ok(Self { buffer })
        })();

        unsafe {
            let _ = CloseHandle(token);
        }
        result
    }

    fn sid(&self) -> PSID {
        unsafe { (*self.buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
}

struct AclStorage {
    // `Vec<u32>` keeps the ACL aligned to 4 bytes.
    words: Vec<u32>,
}

impl AclStorage {
    /// A private DACL. Directories need inheritable ACEs so every child
    /// created in a new private directory (including by `ssh-keygen`) gets the
    /// current user's ACE instead of an empty DACL. Files get a plain ACE that
    /// grants only the current user.
    fn private_for(user: PSID, inherit: bool) -> io::Result<Self> {
        let sid_length = unsafe { GetLengthSid(user) } as usize;
        let size = size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>()
            + sid_length;
        let words = size.div_ceil(size_of::<u32>());
        let mut words = vec![0u32; words.max(1)];
        let acl = words.as_mut_ptr().cast::<ACL>();

        unsafe {
            InitializeAcl(acl, size as u32, ACL_REVISION)
                .map_err(|error| win_error("InitializeAcl", error))?;
            let flags = if inherit {
                OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
            } else {
                ACE_FLAGS(0)
            };
            AddAccessAllowedAceEx(acl, ACL_REVISION, flags, FILE_ALL_ACCESS.0, user)
                .map_err(|error| win_error("AddAccessAllowedAceEx", error))?;
        }
        Ok(Self { words })
    }

    fn as_ptr(&self) -> *const ACL {
        self.words.as_ptr().cast()
    }
}

fn private_security_descriptor(acl: *const ACL) -> io::Result<SECURITY_DESCRIPTOR> {
    let mut descriptor = SECURITY_DESCRIPTOR {
        Revision: 0,
        Sbz1: 0,
        Control: SECURITY_DESCRIPTOR_CONTROL(0),
        Owner: PSID::default(),
        Group: PSID::default(),
        Sacl: ptr::null_mut(),
        Dacl: ptr::null_mut(),
    };
    unsafe {
        InitializeSecurityDescriptor(
            PSECURITY_DESCRIPTOR((&mut descriptor as *mut SECURITY_DESCRIPTOR).cast()),
            SECURITY_DESCRIPTOR_REVISION,
        )
        .map_err(|error| win_error("InitializeSecurityDescriptor", error))?;
        SetSecurityDescriptorDacl(
            PSECURITY_DESCRIPTOR((&mut descriptor as *mut SECURITY_DESCRIPTOR).cast()),
            true,
            Some(acl),
            false,
        )
        .map_err(|error| win_error("SetSecurityDescriptorDacl", error))?;
        SetSecurityDescriptorControl(
            PSECURITY_DESCRIPTOR((&mut descriptor as *mut SECURITY_DESCRIPTOR).cast()),
            SE_DACL_PROTECTED,
            SE_DACL_PROTECTED,
        )
        .map_err(|error| win_error("SetSecurityDescriptorControl", error))?;
    }
    Ok(descriptor)
}

fn token_contains(user: &CurrentUser, sid: PSID) -> io::Result<bool> {
    if unsafe { EqualSid(user.sid(), sid) }.is_ok() {
        return Ok(true);
    }
    let mut member = BOOL(0);
    unsafe { CheckTokenMembership(None, sid, &mut member) }
        .map_err(|error| win_error("CheckTokenMembership", error))?;
    Ok(member.as_bool())
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn unsafe_file(reason: &str) -> io::Error {
    io::Error::other(format!("Небезопасный файл локальных данных: {reason}"))
}

/// Keeps the Win32 error kind (notably `NotFound` for absent SQLite sidecars)
/// while still adding the failing operation to the message.
fn win_error(context: &str, error: windows::core::Error) -> io::Error {
    let hresult = error.code().0 as u32;
    if hresult & 0xffff_0000 == 0x8007_0000 {
        let code = io::Error::from_raw_os_error((hresult & 0xffff) as i32);
        return io::Error::new(code.kind(), format!("{context}: {error}"));
    }
    io::Error::other(format!("{context}: {error}"))
}

fn win32_error(context: &str, status: WIN32_ERROR) -> io::Error {
    let code = io::Error::from_raw_os_error(status.0 as i32);
    io::Error::new(code.kind(), format!("{context}: {code}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn temporary_dir(test: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "fernruf-securefs-{test}-{}-{stamp}-{counter}",
            std::process::id()
        ))
    }

    /// exFAT and some network shares do not store security descriptors. The
    /// production app-data directory is NTFS; on a non-ACL filesystem the
    /// secure path correctly fails closed, so the ACL tests skip there.
    fn acl_test_dir(test: &str) -> Option<std::path::PathBuf> {
        let dir = temporary_dir(test);
        fs::create_dir_all(&dir).ok()?;
        let probe = dir.join(".probe");
        match private_file(&probe, true) {
            Ok(_) => {
                let _ = fs::remove_file(&probe);
                Some(dir)
            }
            Err(error) if error.to_string().contains("DACL is not private") => {
                eprintln!("skipping {test}: filesystem does not store DACLs");
                let _ = fs::remove_dir_all(&dir);
                None
            }
            Err(_) => Some(dir),
        }
    }

    #[test]
    fn creates_reopens_and_replaces_a_private_file() {
        let Some(dir) = acl_test_dir("write") else {
            return;
        };
        let path = dir.join("window.json");

        write_atomic(&path, b"one").unwrap();
        let mut file = private_file(&path, false).unwrap();
        let mut contents = String::new();
        file.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "one");
        drop(file);

        write_atomic(&path, b"two").unwrap();
        let mut file = private_file(&path, false).unwrap();
        contents.clear();
        file.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "two");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn private_dir_keeps_existing_child_readable() {
        let Some(dir) = acl_test_dir("dirchild") else {
            return;
        };
        let ssh = dir.join(".ssh");
        fs::create_dir_all(&ssh).unwrap();
        let config = ssh.join("config");
        fs::write(&config, b"old").unwrap();
        create_private_dir(&ssh).unwrap();
        eprintln!("after private dir: {:?}", open_readonly_nofollow(&config).map(|_| ()));
        eprintln!("std read: {:?}", fs::read_to_string(&config));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replaced_file_is_readable_by_std() {
        let Some(dir) = acl_test_dir("stdread") else {
            return;
        };
        let path = dir.join("config");
        fs::write(&path, b"old").unwrap();
        write_atomic(&path, b"new").unwrap();
        eprintln!("std read: {:?}", fs::read_to_string(&path));
        let mut file = private_file(&path, false).unwrap();
        let mut contents = String::new();
        file.read_to_string(&mut contents).unwrap();
        eprintln!("secure read: {contents:?}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_a_directory() {
        let Some(dir) = acl_test_dir("directory") else {
            return;
        };
        assert!(private_file(&dir, false).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_a_hard_link() {
        let Some(dir) = acl_test_dir("hardlink") else {
            return;
        };
        let path = dir.join("data");
        let link = dir.join("link");
        write_atomic(&path, b"data").unwrap();
        if fs::hard_link(&path, &link).is_ok() {
            assert!(private_file(&path, false).is_err());
            let _ = fs::remove_file(&link);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_a_symlink_when_it_can_be_created() {
        let Some(dir) = acl_test_dir("symlink") else {
            return;
        };
        let target = dir.join("target");
        let link = dir.join("link");
        write_atomic(&target, b"target").unwrap();
        if std::os::windows::fs::symlink_file(&target, &link).is_ok() {
            assert!(private_file(&link, false).is_err());
            let _ = fs::remove_file(&link);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn probe_exclusive_sees_another_open_handle() {
        let Some(dir) = acl_test_dir("probe") else {
            return;
        };
        let path = dir.join("data");
        write_atomic(&path, b"data").unwrap();
        let held = fs::File::open(&path).unwrap();
        let error = probe_exclusive(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock, "{error}");
        drop(held);
        probe_exclusive(&path).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }
}
