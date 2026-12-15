//! Production ConPTY session: creation, streaming and bounded teardown.

use std::ffi::{OsStr, OsString, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
};
use windows::Win32::System::JobObjects::{AssignProcessToJobObject, IsProcessInJob};
use windows::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, EXTENDED_STARTUPINFO_PRESENT,
    GetExitCodeProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION,
    ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

use super::cmdline;
use super::handles::{AttributeList, OwnedHandle};
use super::io::{Reader, Writer};
use super::job::{Job, JobSnapshot};
use super::{Error, Result};

const STILL_ACTIVE_CODE: u32 = 259;

/// How the child is attached to its Job.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SpawnStrategy {
    /// Try `PROC_THREAD_ATTRIBUTE_JOB_LIST`, then the documented suspended
    /// fallback only if the attribute itself is unsupported.
    #[default]
    Auto,
    /// The preferred path: attach the Job in the process attribute list.
    AttributeJobList,
    /// `CREATE_SUSPENDED` -> `AssignProcessToJobObject` -> `ResumeThread`.
    /// The process is terminated before resume if assignment fails.
    SuspendedAssign,
}

/// A terminal to start. `program` is always an absolute path.
pub struct SpawnRequest {
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// Environment overrides; the rest is inherited from the host process.
    pub environment: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
}

/// One read from the ConPTY output pipe.
pub enum ReadOutcome {
    Data(Vec<u8>),
    Timeout,
    Closed,
}

/// Result of closing a session. `degraded` means at least one cleanup step
/// exceeded its deadline or could not be verified.
#[derive(Clone, Debug, Default)]
pub struct CloseOutcome {
    pub exit_code: Option<u32>,
    pub tree_empty: bool,
    pub active_processes: u32,
    pub pseudo_console_closed: bool,
    pub reader_joined: bool,
    pub writer_joined: bool,
    pub drained_bytes: usize,
    pub degraded: bool,
    pub strategy: SpawnStrategy,
    pub job: JobSnapshot,
    pub errors: Vec<String>,
}

/// An owned ConPTY session with its managed Job.
///
/// `ConPty` is shared between the output pump thread and command handlers.
/// Every handle is protected by its own mutex; the raw `HPCON` is not
/// `Send`, so the wrapper asserts it because all access is serialized and the
/// Win32 pseudoconsole API is thread-safe for resize/close.
pub struct ConPty {
    pid: u32,
    strategy: SpawnStrategy,
    process: Mutex<Option<OwnedHandle>>,
    job: Option<Job>,
    hpc: Mutex<Option<HPCON>>,
    reader: Mutex<Option<Reader>>,
    writer: Mutex<Option<Writer>>,
    close: Mutex<Option<CloseOutcome>>,
}

// SAFETY: `HPCON` is only touched under `hpc`/`close`, and `OwnedHandle`
// already documents its handle contract. The Job methods take `&self` and use
// their own synchronization.
unsafe impl Send for ConPty {}
unsafe impl Sync for ConPty {}

impl ConPty {
    pub fn spawn(request: &SpawnRequest) -> Result<Self> {
        if request.cols == 0 || request.rows == 0 || request.cols > 1000 || request.rows > 1000 {
            return Err(Error::Message(format!(
                "invalid terminal size {}x{}",
                request.cols, request.rows
            )));
        }

        match Self::spawn_with(request, SpawnStrategy::AttributeJobList) {
            Err(Error::UnsupportedAttribute(_)) => {
                Self::spawn_with(request, SpawnStrategy::SuspendedAssign)
            }
            other => other,
        }
    }

    /// Used by the native tests to prove the suspended fallback path.
    #[cfg(test)]
    pub(crate) fn spawn_for_test(request: &SpawnRequest, strategy: SpawnStrategy) -> Result<Self> {
        Self::spawn_with(request, strategy)
    }

    fn spawn_with(request: &SpawnRequest, strategy: SpawnStrategy) -> Result<Self> {
        let job = Job::new()?;
        let (input_read, input_write) = create_pipe("input")?;
        let (output_read, output_write) = create_pipe("output")?;

        let size = COORD {
            X: request.cols as i16,
            Y: request.rows as i16,
        };
        let hpc = unsafe { CreatePseudoConsole(size, input_read.get(), output_write.get(), 0) }
            .map_err(|e| Error::windows("CreatePseudoConsole", e))?;
        let mut hpc_guard = HpcGuard(Some(hpc));

        let use_job_attribute = strategy == SpawnStrategy::AttributeJobList;
        let attributes = build_attributes(hpc, use_job_attribute.then_some(job.handle()))?;

        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        // Do not let the child inherit the host's redirected stdio handles.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
        startup.lpAttributeList = attributes.ptr();

        let application =
            cmdline::wide_path(&request.program).map_err(|e| Error::Message(e.to_string()))?;
        let mut command = cmdline::command_line(&request.program, &request.arguments)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>();
        let cwd = request
            .cwd
            .as_ref()
            .map(|path| cmdline::wide_path(path))
            .transpose()
            .map_err(|e| Error::Message(e.to_string()))?;
        let environment = environment_block(&request.environment);

        let mut creation_flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT;
        if strategy == SpawnStrategy::SuspendedAssign {
            creation_flags |= CREATE_SUSPENDED;
        }

        let mut process_info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let image = crate::platform::openssh::pin_for_spawn(&request.program)
            .map_err(Error::Message)?;
        let create_result = unsafe {
            CreateProcessW(
                PCWSTR(application.as_ptr()),
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                false,
                creation_flags,
                Some(environment.as_ptr().cast()),
                cwd.as_ref()
                    .map_or(PCWSTR::null(), |path| PCWSTR(path.as_ptr())),
                &startup.StartupInfo,
                &mut process_info,
            )
        };

        drop(image);
        if let Err(error) = create_result {
            if use_job_attribute && is_unsupported(error_win32_code(&error)) {
                return Err(Error::UnsupportedAttribute(format!(
                    "PROC_THREAD_ATTRIBUTE_JOB_LIST is unsupported: {error}"
                )));
            }
            return Err(Error::windows("CreateProcessW", error));
        }

        // Microsoft requires the pseudoconsole-side pipe ends to stay open
        // until CreateProcess has attached the child, then to be closed.
        drop(input_read);
        drop(output_write);

        let process = OwnedHandle::new(process_info.hProcess);
        let thread = OwnedHandle::new(process_info.hThread);

        if strategy == SpawnStrategy::AttributeJobList {
            if !process_in_job_or_terminate(process.get(), job.handle())? {
                unsafe {
                    let _ = TerminateProcess(process.get(), 1);
                }
                return Err(Error::Message(
                    "child was not attached to the managed Job; terminated".to_string(),
                ));
            }
        } else {
            if let Err(error) = unsafe { AssignProcessToJobObject(job.handle(), process.get()) } {
                unsafe {
                    let _ = TerminateProcess(process.get(), 1);
                }
                return Err(Error::windows("AssignProcessToJobObject", error));
            }

            if !process_in_job_or_terminate(process.get(), job.handle())? {
                unsafe {
                    let _ = TerminateProcess(process.get(), 1);
                }
                return Err(Error::Message(
                    "AssignProcessToJobObject did not attach the suspended child; terminated before resume"
                        .to_string(),
                ));
            }

            let previous = unsafe { ResumeThread(thread.get()) };
            if previous == u32::MAX {
                unsafe {
                    let _ = TerminateProcess(process.get(), 1);
                }
                return Err(Error::windows(
                    "ResumeThread",
                    windows::core::Error::from_thread(),
                ));
            }
            if previous != 1 {
                unsafe {
                    let _ = TerminateProcess(process.get(), 1);
                }
                return Err(Error::Message(format!(
                    "ResumeThread returned previous suspend count {previous}; expected 1, terminated"
                )));
            }
        }

        drop(thread);

        let reader = Reader::start(output_read)?;
        let writer = Writer::start(input_write)?;

        let hpc = hpc_guard.0.take();
        Ok(Self {
            pid: process_info.dwProcessId,
            strategy,
            process: Mutex::new(Some(process)),
            job: Some(job),
            hpc: Mutex::new(hpc),
            reader: Mutex::new(Some(reader)),
            writer: Mutex::new(Some(writer)),
            close: Mutex::new(None),
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn strategy(&self) -> SpawnStrategy {
        self.strategy
    }

    pub fn read(&self, timeout: Duration) -> ReadOutcome {
        let reader = lock(&self.reader);
        let Some(reader) = reader.as_ref() else {
            return ReadOutcome::Closed;
        };
        match reader.recv_timeout(timeout) {
            Ok(chunk) => ReadOutcome::Data(chunk),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => ReadOutcome::Timeout,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => ReadOutcome::Closed,
        }
    }

    /// Non-blocking exit check. ConPTY keeps its output pipe open after the
    /// child exits, so the pump polls the process handle instead of relying on
    /// EOF alone.
    pub fn try_exit_code(&self) -> Option<u32> {
        let process = lock(&self.process);
        let process = process.as_ref()?;
        let mut code = STILL_ACTIVE_CODE;
        unsafe { GetExitCodeProcess(process.get(), &mut code) }
            .ok()
            .filter(|_| code != STILL_ACTIVE_CODE)
            .map(|_| code)
    }

    pub fn write(&self, data: &[u8], timeout: Duration) -> std::io::Result<()> {
        let writer = lock(&self.writer);
        let Some(writer) = writer.as_ref() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "ConPTY writer is closed",
            ));
        };
        writer.write(data, timeout).map_err(std::io::Error::other)
    }

    pub fn resize(&self, cols: u16, rows: u16) -> std::io::Result<()> {
        if cols == 0 || rows == 0 || cols > 1000 || rows > 1000 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("invalid terminal size {cols}x{rows}"),
            ));
        }
        let hpc = lock(&self.hpc);
        let Some(hpc) = hpc.as_ref() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "pseudoconsole is closed",
            ));
        };
        unsafe {
            ResizePseudoConsole(
                *hpc,
                COORD {
                    X: cols as i16,
                    Y: rows as i16,
                },
            )
        }
        .map_err(|e| std::io::Error::other(format!("ResizePseudoConsole: {e}")))
    }

    /// Terminates the whole Job. Safe to call from any thread and more than
    /// once; `shutdown` still performs the bounded cleanup.
    pub fn terminate(&self) {
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
    }

    pub fn active_processes(&self) -> u32 {
        self.job
            .as_ref()
            .and_then(|job| job.active_processes().ok())
            .unwrap_or(u32::MAX)
    }

    /// Bounded teardown. The first caller performs the work; later callers get
    /// the same report.
    pub fn shutdown(&self, drain: Duration) -> CloseOutcome {
        let mut stored = lock(&self.close);
        if let Some(report) = stored.as_ref() {
            return report.clone();
        }

        let started = Instant::now();
        let deadline = started + drain;
        let mut report = CloseOutcome {
            strategy: self.strategy,
            ..CloseOutcome::default()
        };
        // Switch the reader to discard mode before terminating the tree so a
        // full bounded queue can never block ClosePseudoConsole.
        if let Some(reader) = lock(&self.reader).as_ref() {
            reader.begin_drain();
        }

        if let Some(job) = &self.job {
            // Do not force-terminate an already empty job: TerminateJobObject
            // would overwrite the root exit code the caller already observed.
            let empty = self.try_exit_code().is_some() && matches!(job.active_processes(), Ok(0));
            if !empty {
                match job.terminate() {
                    Ok(()) => {}
                    Err(error) => report.errors.push(error.to_string()),
                }
            }

            let remaining = deadline.saturating_duration_since(Instant::now());
            match job.wait_empty(remaining) {
                Ok(()) => report.tree_empty = true,
                Err(error) => report.errors.push(error.to_string()),
            }
            report.active_processes = job.active_processes().unwrap_or(u32::MAX);
            report.job = job.snapshot();
        }

        if let Some(hpc) = lock(&self.hpc).take() {
            let remaining = deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(50));
            report.pseudo_console_closed = close_hpc_bounded(hpc, remaining);
            if !report.pseudo_console_closed {
                report
                    .errors
                    .push("ClosePseudoConsole exceeded its deadline".to_string());
            }
        }

        if let Some(writer) = lock(&self.writer).as_mut() {
            let remaining = deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(50));
            report.writer_joined = writer.stop(remaining);
            if !report.writer_joined {
                report
                    .errors
                    .push("ConPTY writer could not be joined".to_string());
            }
        }

        // Keep draining until the reader observes EOF or the deadline expires.
        loop {
            let mut slot = lock(&self.reader);
            if let Some(reader) = slot.as_ref() {
                while let Some(chunk) = reader.try_recv() {
                    report.drained_bytes += chunk.len();
                }
                if reader.is_finished() {
                    if let Some(entry) = slot.as_mut() {
                        report.reader_joined = entry.join();
                    }
                    break;
                }
            } else {
                report.reader_joined = true;
                break;
            }

            if Instant::now() >= deadline {
                if let Some(entry) = slot.as_ref() {
                    entry.cancel();
                }
                if let Some(entry) = slot.as_mut() {
                    report.reader_joined = entry.stop(Duration::from_millis(500));
                }
                break;
            }
            drop(slot);
            std::thread::sleep(Duration::from_millis(5));
        }

        if let Some(reader) = lock(&self.reader).as_ref() {
            while let Some(chunk) = reader.try_recv() {
                report.drained_bytes += chunk.len();
            }
        }

        report.exit_code = self.exit_code(deadline);
        report.degraded = !(report.tree_empty
            && report.pseudo_console_closed
            && report.reader_joined
            && report.writer_joined
            && report.exit_code.is_some());

        *stored = Some(report.clone());
        report
    }

    fn exit_code(&self, deadline: Instant) -> Option<u32> {
        let process = lock(&self.process);
        let process = process.as_ref()?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let millis = remaining.as_millis().min(u32::MAX as u128) as u32;
        if unsafe { WaitForSingleObject(process.get(), millis) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = STILL_ACTIVE_CODE;
        unsafe { GetExitCodeProcess(process.get(), &mut code) }
            .ok()
            .filter(|_| code != STILL_ACTIVE_CODE)
            .map(|_| code)
    }
}

impl Drop for ConPty {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
        if let Some(hpc) = lock(&self.hpc).take() {
            close_hpc_detached(hpc);
        }
        if let Some(reader) = lock(&self.reader).as_mut() {
            let _ = reader.stop(Duration::from_secs(1));
        }
        if let Some(writer) = lock(&self.writer).as_mut() {
            let _ = writer.stop(Duration::from_secs(1));
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct HpcGuard(Option<HPCON>);

impl Drop for HpcGuard {
    fn drop(&mut self) {
        if let Some(hpc) = self.0.take() {
            close_hpc_detached(hpc);
        }
    }
}

fn create_pipe(_label: &str) -> Result<(OwnedHandle, OwnedHandle)> {
    let mut read = HANDLE::default();
    let mut write = HANDLE::default();
    unsafe { windows::Win32::System::Pipes::CreatePipe(&mut read, &mut write, None, 0) }
        .map_err(|e| Error::windows("CreatePipe", e))?;
    Ok((OwnedHandle::new(read), OwnedHandle::new(write)))
}

fn environment_block(overrides: &[(String, String)]) -> Vec<u16> {
    let mut vars: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    for (key, value) in overrides {
        vars.retain(|(existing, _)| !existing.eq_ignore_ascii_case(OsStr::new(key)));
        vars.push((OsString::from(key), OsString::from(value)));
    }
    vars.sort_by(|a, b| {
        a.0.to_string_lossy()
            .to_uppercase()
            .cmp(&b.0.to_string_lossy().to_uppercase())
    });

    let mut block = Vec::new();
    for (key, value) in vars {
        let mut pair = key;
        pair.push("=");
        pair.push(value);
        block.extend(pair.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

fn build_attributes(hpc: HPCON, job: Option<HANDLE>) -> Result<AttributeList> {
    let count = if job.is_some() { 2 } else { 1 };
    let mut size = 0usize;
    unsafe {
        let _ = InitializeProcThreadAttributeList(None, count, None, &mut size);
    }
    if size == 0 {
        return Err(Error::Message(
            "InitializeProcThreadAttributeList returned zero size".to_string(),
        ));
    }

    let words = size.div_ceil(std::mem::size_of::<usize>());
    let mut storage = vec![0usize; words];
    let ptr = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr() as *mut c_void);

    unsafe { InitializeProcThreadAttributeList(Some(ptr), count, None, &mut size) }
        .map_err(|e| Error::windows("InitializeProcThreadAttributeList", e))?;

    let mut list = AttributeList::new(storage, ptr);

    // PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE expects the HPCON value itself.
    let hpc_value = hpc.0 as *const c_void;
    unsafe {
        update_proc_thread_attribute(
            list.ptr(),
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            hpc_value,
            std::mem::size_of::<HPCON>(),
        )
    }
    .map_err(|e| Error::windows("UpdateProcThreadAttribute(PSEUDOCONSOLE)", e))?;

    // PROC_THREAD_ATTRIBUTE_JOB_LIST expects a pointer to an array of handles.
    if let Some(job) = job {
        let job_value: Box<[usize]> = Box::new([job.0 as usize]);
        unsafe {
            update_proc_thread_attribute(
                list.ptr(),
                PROC_THREAD_ATTRIBUTE_JOB_LIST,
                job_value.as_ptr() as *const c_void,
                std::mem::size_of::<HANDLE>(),
            )
        }
        .map_err(|e| {
            let error = Error::windows("UpdateProcThreadAttribute(JOB_LIST)", e);
            if is_unsupported(error_win32_code_of(&error)) {
                Error::UnsupportedAttribute(format!(
                    "PROC_THREAD_ATTRIBUTE_JOB_LIST rejected: {error}"
                ))
            } else {
                error
            }
        })?;
        list.push_value(job_value);
    }

    Ok(list)
}

unsafe fn update_proc_thread_attribute(
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
    attribute: u32,
    value: *const c_void,
    size: usize,
) -> windows::core::Result<()> {
    unsafe {
        windows::Win32::System::Threading::UpdateProcThreadAttribute(
            list,
            0,
            attribute as usize,
            Some(value),
            size,
            None,
            None,
        )
    }
}

fn process_in_job(process: HANDLE, job: HANDLE) -> Result<bool> {
    let mut is_in_job = windows::core::BOOL(0);
    unsafe { IsProcessInJob(process, Some(job), &mut is_in_job) }
        .map_err(|e| Error::windows("IsProcessInJob", e))?;
    Ok(is_in_job.as_bool())
}

/// A failed query cannot prove containment, so it terminates the child.
fn process_in_job_or_terminate(process: HANDLE, job: HANDLE) -> Result<bool> {
    match process_in_job(process, job) {
        Ok(attached) => Ok(attached),
        Err(error) => {
            unsafe {
                let _ = TerminateProcess(process, 1);
            }
            Err(error)
        }
    }
}

fn close_hpc_bounded(hpc: HPCON, timeout: Duration) -> bool {
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("fernruf-conpty-close".to_string())
        .spawn(move || {
            unsafe { ClosePseudoConsole(hpc) };
            let _ = done_tx.send(());
        });
    done_rx.recv_timeout(timeout).is_ok()
}

fn close_hpc_detached(hpc: HPCON) {
    let _ = std::thread::Builder::new()
        .name("fernruf-conpty-close-detached".to_string())
        .spawn(move || unsafe { ClosePseudoConsole(hpc) });
}

fn error_win32_code(error: &windows::core::Error) -> i32 {
    // windows-rs stores Win32 failures as HRESULT_FROM_WIN32.
    let hr = error.code().0;
    if (hr as u32 & 0xFFFF_0000) == 0x8007_0000 {
        (hr as u32 & 0xFFFF) as i32
    } else {
        hr
    }
}

fn error_win32_code_of(error: &Error) -> i32 {
    match error {
        Error::Windows { source, .. } => error_win32_code(source),
        _ => 0,
    }
}

fn is_unsupported(code: i32) -> bool {
    matches!(code, 50 | 87 | 120) // NOT_SUPPORTED, INVALID_PARAMETER, CALL_NOT_IMPLEMENTED
}
