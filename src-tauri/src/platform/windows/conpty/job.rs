//! Job Object ownership and accounting.
//!
//! The job is created before the child exists and is associated with an I/O
//! completion port while it is still empty. The child is attached through
//! `PROC_THREAD_ATTRIBUTE_JOB_LIST` (or the suspended fallback), never through
//! a best-effort post-spawn assignment alone.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::IO::{
    CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED, PostQueuedCompletionStatus,
};
use windows::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectAssociateCompletionPortInformation, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows::Win32::System::SystemServices::{
    JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS, JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO,
    JOB_OBJECT_MSG_EXIT_PROCESS, JOB_OBJECT_MSG_NEW_PROCESS,
};
use windows::Win32::System::Threading::INFINITE;

use super::handles::OwnedHandle;
use super::{Error, Result};

const SHUTDOWN_KEY: usize = usize::MAX;

/// Snapshot of completion-port notifications. Notifications are hints; the
/// authoritative tree state is always `ActiveProcesses` from
/// `QueryInformationJobObject`.
#[derive(Clone, Copy, Debug, Default)]
pub struct JobSnapshot {
    pub new_processes: u64,
    pub exit_processes: u64,
    pub abnormal_exits: u64,
    pub active_zero_messages: u64,
    pub last_message: u32,
}

#[derive(Default)]
struct JobStats {
    new_processes: AtomicU64,
    exit_processes: AtomicU64,
    abnormal_exits: AtomicU64,
    active_zero: AtomicU64,
    last_message: AtomicU32,
}

pub(crate) struct Job {
    handle: OwnedHandle,
    port: OwnedHandle,
    worker: Option<JoinHandle<()>>,
    stats: Arc<JobStats>,
}

impl Job {
    pub(crate) fn new() -> Result<Self> {
        let handle = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }
            .map_err(|e| Error::windows("CreateJobObjectW", e))?;
        let handle = OwnedHandle::new(handle);

        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        unsafe {
            SetInformationJobObject(
                handle.get(),
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const c_void,
                std::mem::size_of_val(&limits) as u32,
            )
        }
        .map_err(|e| Error::windows("SetInformationJobObject(KILL_ON_JOB_CLOSE)", e))?;

        let port = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, None, 0, 1) }
            .map_err(|e| Error::windows("CreateIoCompletionPort", e))?;
        let port = OwnedHandle::new(port);

        let association = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: std::ptr::null_mut(),
            CompletionPort: port.get(),
        };
        unsafe {
            SetInformationJobObject(
                handle.get(),
                JobObjectAssociateCompletionPortInformation,
                &association as *const _ as *const c_void,
                std::mem::size_of_val(&association) as u32,
            )
        }
        .map_err(|e| Error::windows("SetInformationJobObject(completion port)", e))?;

        let stats = Arc::new(JobStats::default());
        let worker_stats = Arc::clone(&stats);
        let port_value = port.get().0 as usize;
        let worker = thread::Builder::new()
            .name("fernruf-job-iocp".to_string())
            .spawn(move || job_worker(port_value, worker_stats))
            .map_err(|e| Error::io("spawn job notification worker", e))?;

        Ok(Self {
            handle,
            port,
            worker: Some(worker),
            stats,
        })
    }

    pub(crate) fn handle(&self) -> HANDLE {
        self.handle.get()
    }

    pub(crate) fn snapshot(&self) -> JobSnapshot {
        JobSnapshot {
            new_processes: self.stats.new_processes.load(Ordering::Relaxed),
            exit_processes: self.stats.exit_processes.load(Ordering::Relaxed),
            abnormal_exits: self.stats.abnormal_exits.load(Ordering::Relaxed),
            active_zero_messages: self.stats.active_zero.load(Ordering::Relaxed),
            last_message: self.stats.last_message.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn accounting(&self) -> Result<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        unsafe {
            QueryInformationJobObject(
                Some(self.handle.get()),
                JobObjectBasicAccountingInformation,
                &mut info as *mut _ as *mut c_void,
                std::mem::size_of_val(&info) as u32,
                None,
            )
        }
        .map_err(|e| Error::windows("QueryInformationJobObject", e))?;
        Ok(info)
    }

    pub(crate) fn active_processes(&self) -> Result<u32> {
        Ok(self.accounting()?.ActiveProcesses)
    }

    /// Waits until the job has contained at least one process and then has no
    /// active members. Completion-port notifications alone are not accepted as
    /// proof.
    pub(crate) fn wait_empty(&self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        let mut seen_any = false;
        loop {
            let info = self.accounting()?;
            if info.TotalProcesses > 0 {
                seen_any = true;
            }
            if seen_any && info.ActiveProcesses == 0 {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(Error::Timeout(format!(
                    "job still has {} active process(es) after {:?}",
                    info.ActiveProcesses, timeout
                )));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub(crate) fn terminate(&self) -> Result<()> {
        unsafe { TerminateJobObject(self.handle.get(), 1) }
            .map_err(|e| Error::windows("TerminateJobObject", e))
    }

    fn stop_worker(&mut self) {
        let Some(worker) = self.worker.take() else {
            return;
        };

        unsafe {
            let _ = PostQueuedCompletionStatus(self.port.get(), 0, SHUTDOWN_KEY, None);
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        while !worker.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        if worker.is_finished() {
            let _ = worker.join();
        }
        // If the worker is still blocked, detaching is safer than closing the
        // port under it. This is reported as degraded by the caller only when
        // the whole session close exceeds its deadline.
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

fn job_worker(port_value: usize, stats: Arc<JobStats>) {
    let port = HANDLE(port_value as *mut c_void);
    loop {
        let mut bytes = 0u32;
        let mut key = 0usize;
        let mut overlapped: *mut OVERLAPPED = std::ptr::null_mut();

        let result = unsafe {
            GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut overlapped, INFINITE)
        };

        if result.is_err() {
            break;
        }
        if key == SHUTDOWN_KEY {
            break;
        }

        stats.last_message.store(bytes, Ordering::Relaxed);
        match bytes {
            JOB_OBJECT_MSG_NEW_PROCESS => {
                stats.new_processes.fetch_add(1, Ordering::Relaxed);
            }
            JOB_OBJECT_MSG_EXIT_PROCESS => {
                stats.exit_processes.fetch_add(1, Ordering::Relaxed);
            }
            JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS => {
                stats.abnormal_exits.fetch_add(1, Ordering::Relaxed);
            }
            JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO => {
                stats.active_zero.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}
