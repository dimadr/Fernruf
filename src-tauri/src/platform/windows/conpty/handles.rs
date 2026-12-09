//! RAII wrappers for the Win32 handles used by the PoC.
//!
//! Raw handles are not exposed outside this module. Every handle that reaches
//! a worker thread is moved into an `OwnedHandle`, so a panic cannot leave the
//! handle open by accident.

use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    DeleteProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
};

/// An owned kernel handle. `HANDLE` is a process-wide reference; closing it is
/// thread-safe, so the wrapper is deliberately `Send + Sync`.
pub(crate) struct OwnedHandle(HANDLE);

impl OwnedHandle {
    pub(crate) fn new(handle: HANDLE) -> Self {
        Self(handle)
    }

    pub(crate) fn get(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

/// A thread handle opened by the worker itself and published to the session.
///
/// The handle is used with `CancelSynchronousIo` on shutdown. Keeping the
/// handle, instead of a thread id, avoids cancelling a different thread after
/// thread-id reuse.
pub(crate) type ThreadHandleSlot = Arc<Mutex<Option<OwnedHandle>>>;

/// Storage for `InitializeProcThreadAttributeList`.
///
/// Windows requires pointer-aligned storage, so the allocation is a `Vec<usize>`
/// rather than a `Vec<u8>`. `_values` keeps the attribute values pointer-stable
/// until `DeleteProcThreadAttributeList`, as required by
/// `UpdateProcThreadAttribute`.
pub(crate) struct AttributeList {
    _storage: Vec<usize>,
    _values: Vec<Box<[usize]>>,
    ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl AttributeList {
    pub(crate) fn new(storage: Vec<usize>, ptr: LPPROC_THREAD_ATTRIBUTE_LIST) -> Self {
        Self {
            _storage: storage,
            _values: Vec::new(),
            ptr,
        }
    }

    pub(crate) fn push_value(&mut self, value: Box<[usize]>) {
        self._values.push(value);
    }

    pub(crate) fn ptr(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.ptr
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        if !self.ptr.is_invalid() {
            unsafe {
                DeleteProcThreadAttributeList(self.ptr);
            }
        }
    }
}
