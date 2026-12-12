use super::super::{FileVersion, MAX_PLAIN, safe_relative};
use nix::libc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::Path,
};
use zeroize::Zeroizing;

pub type Result<T> = io::Result<T>;
pub fn error(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn name(s: &str) -> Result<CString> {
    if s.is_empty() || matches!(s, "." | "..") || s.contains('/') {
        return Err(error("Invalid restore component"));
    }
    Ok(CString::new(s)?)
}
fn status(rc: i32) -> Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
pub fn optional<T>(r: Result<T>) -> Result<Option<T>> {
    match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}
pub struct Dir(pub(crate) File);
impl Dir {
    pub fn home(path: &Path) -> Result<Self> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(path)
            .map(Self)
    }
    fn open(&self, n: &str, flags: i32) -> Result<File> {
        let n = name(n)?;
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                n.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_fd(fd) })
        }
    }
    pub fn dir(&self, n: &str) -> Result<Self> {
        self.open(n, libc::O_RDONLY | libc::O_DIRECTORY).map(Self)
    }
    pub fn mkdir(&self, n: &str) -> Result<()> {
        status(unsafe { libc::mkdirat(self.0.as_raw_fd(), name(n)?.as_ptr(), 0o700) })?;
        self.sync()
    }
    pub fn ensure(&self, n: &str) -> Result<Self> {
        if let Some(dir) = optional(self.dir(n))? {
            return Ok(dir);
        }
        match self.mkdir(n) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            other => other?,
        }
        let dir = self.dir(n)?;
        self.sync()?;
        Ok(dir)
    }
    pub fn private(&self) -> Result<()> {
        let m = self.0.metadata()?;
        if m.mode() & 0o7777 != 0o700 || m.uid() != unsafe { libc::geteuid() } {
            return Err(error("Unsafe restore directory permissions or owner"));
        }
        Ok(())
    }
    pub fn lock(&self, exclusive: bool) -> Result<()> {
        let op = if exclusive {
            libc::LOCK_EX
        } else {
            libc::LOCK_SH
        };
        status(unsafe { libc::flock(self.0.as_raw_fd(), op | libc::LOCK_NB) })
            .map_err(|e| error(format!("Restore directory lock: {e}")))
    }
    pub fn id(&self) -> Result<(u64, u64)> {
        let m = self.0.metadata()?;
        Ok((m.dev(), m.ino()))
    }
    pub fn sync(&self) -> Result<()> {
        self.0.sync_all()
    }
    pub fn parent(&self, path: &str, create: bool) -> Result<(Self, String)> {
        safe_relative(path).map_err(error)?;
        let mut dir = Self(self.0.try_clone()?);
        let mut parts = path.split('/').peekable();
        while let Some(p) = parts.next() {
            if parts.peek().is_none() {
                return Ok((dir, p.to_string()));
            }
            dir = if create { dir.ensure(p)? } else { dir.dir(p)? };
        }
        Err(error("Empty restore path"))
    }
    pub fn file(&self, n: &str) -> Result<File> {
        let f = self.open(n, libc::O_RDONLY)?;
        if !f.metadata()?.is_file() {
            return Err(error("Restore requires a regular file"));
        }
        Ok(f)
    }
    pub fn write(&self, n: &str, bytes: &[u8], mode: u32) -> Result<()> {
        let mut f = self.open(n, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)?;
        f.write_all(bytes)?;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        f.sync_all()?;
        self.sync()
    }
    // A public writer can keep the displaced inode open across RENAME_SWAP.
    // Probe the kernel's busy-file check using a second private name for that
    // same inode. No bytes are copied. Removing this name never removes the
    // data. Once it succeeds there are no old public descriptors; now hash
    // the private inode, including any last write made just before close.
    #[cfg(target_vendor = "apple")]
    pub fn quiesce(&self, slot: &str, witness: &str) -> Result<()> {
        // Darwin <sys/fcntl.h>. Older kernels/filesystems must fail closed.
        const AT_NODELETEBUSY: i32 = 0x4000;
        let Some(file) = optional(self.file(slot))? else {
            return if optional(self.file(witness))?.is_none() {
                Ok(())
            } else {
                Err(error("Restore cleanup witness has no corresponding file"))
            };
        };
        let fd = self.0.as_raw_fd();
        let a = name(slot)?;
        let b = name(witness)?;
        match status(unsafe { libc::linkat(fd, a.as_ptr(), fd, b.as_ptr(), 0) }) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            r => r?,
        }
        let m = file.metadata()?;
        let witness_meta = self.file(witness)?.metadata()?;
        if (m.dev(), m.ino()) != (witness_meta.dev(), witness_meta.ino()) || m.nlink() != 2 {
            return Err(error("Unexpected links on displaced restore file"));
        }
        let remove_if_idle = || status(unsafe { libc::unlinkat(fd, b.as_ptr(), AT_NODELETEBUSY) });
        match remove_if_idle() {
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => (),
            Err(e) => return Err(e),
            Ok(()) => return Err(error("Filesystem lacks busy-file protection")),
        }
        drop(file);
        remove_if_idle()
            .map_err(|e| error(format!("Restore cleanup deferred; close open files: {e}")))?;
        self.sync()
    }
    #[cfg(not(target_vendor = "apple"))]
    pub fn quiesce(&self, _: &str, _: &str) -> Result<()> {
        if cfg!(test) {
            Ok(())
        } else {
            Err(error("Busy-file protection unavailable"))
        }
    }
    // Only private transaction names are ever unlinked.
    pub fn discard(&self, n: &str, dir: bool) -> Result<()> {
        #[cfg(test)]
        if dir && n.starts_with(".fernruf-config-recovery-") {
            crate::astra_fault::check("rmdir")?;
        }
        optional(status(unsafe {
            libc::unlinkat(
                self.0.as_raw_fd(),
                name(n)?.as_ptr(),
                if dir { libc::AT_REMOVEDIR } else { 0 },
            )
        }))?;
        #[cfg(test)]
        if n == "config" {
            crate::astra_fault::check("unlink_sync")?;
        }
        self.sync()
    }
    pub fn replace_private(&self, from: &str, to: &str) -> Result<()> {
        status(unsafe {
            libc::renameat(
                self.0.as_raw_fd(),
                name(from)?.as_ptr(),
                self.0.as_raw_fd(),
                name(to)?.as_ptr(),
            )
        })?;
        self.sync()
    }
    // A successful syscall can precede a failed directory sync. Recovery examines both names.
    pub fn publish(&self, from: &str, dest: &Self, to: &str, exchange: bool) -> Result<()> {
        let (a, b) = (name(from)?, name(to)?);
        #[cfg(target_vendor = "apple")]
        let rc = unsafe {
            libc::renameatx_np(
                self.0.as_raw_fd(),
                a.as_ptr(),
                dest.0.as_raw_fd(),
                b.as_ptr(),
                if exchange {
                    libc::RENAME_SWAP
                } else {
                    libc::RENAME_EXCL
                },
            )
        };
        #[cfg(target_os = "linux")]
        let rc = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                self.0.as_raw_fd(),
                a.as_ptr(),
                dest.0.as_raw_fd(),
                b.as_ptr(),
                if exchange {
                    libc::RENAME_EXCHANGE
                } else {
                    libc::RENAME_NOREPLACE
                },
            )
        } as i32;
        #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
        let rc = return Err(error("Atomic restore unsupported on this filesystem"));
        status(rc)?;
        dest.sync()?;
        self.sync()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub version: FileVersion,
    pub digest: [u8; 32],
}
impl Stamp {
    // rename changes ctime; inode, mode, size, mtime and content must still match.
    pub fn matches(&self, other: &Self) -> bool {
        let mut version = other.version;
        version.changed = self.version.changed;
        self.version == version && self.digest == other.digest
    }
}
pub fn capture(dir: &Dir, n: &str) -> Result<(Stamp, Zeroizing<Vec<u8>>)> {
    let file = dir.file(n)?;
    let m = file.metadata()?;
    if m.nlink() != 1 || m.mode() & 0o7000 != 0 || m.len() > MAX_PLAIN as u64 {
        return Err(error("Unsupported restore target size, mode or link count"));
    }
    let version = FileVersion::from(&m);
    let mut data = Zeroizing::new(Vec::new());
    (&file).take(MAX_PLAIN as u64 + 1).read_to_end(&mut data)?;
    if data.len() as u64 != version.size || version != FileVersion::from(&file.metadata()?) {
        return Err(error("Restore target changed while being read"));
    }
    let digest = Sha256::digest(&*data).into();
    Ok((Stamp { version, digest }, data))
}
pub fn stamp(dir: &Dir, n: &str) -> Result<Option<Stamp>> {
    optional(capture(dir, n)).map(|r| r.map(|(s, _)| s))
}
