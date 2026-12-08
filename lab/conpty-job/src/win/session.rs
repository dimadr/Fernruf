//! Session creation and bounded teardown.
//!
//! Guarantee under test: the child is a member of the managed Job before its
//! first instruction executes, breakaway is not permitted, and teardown never
//! waits forever on ConPTY, a pipe worker or the Job.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
};
use windows::Win32::System::JobObjects::{AssignProcessToJobObject, IsProcessInJob};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::LPPROC_THREAD_ATTRIBUTE_LIST;
use windows::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateProcessW, EXTENDED_STARTUPINFO_PRESENT,
    InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_JOB_LIST,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES,
    STARTUPINFOEXW, TerminateProcess,
};
use windows::core::{PCWSTR, PWSTR};

use super::handles::{AttributeList, OwnedHandle};
use super::io::{Reader, Writer};
use super::job::{Job, JobSnapshot};
use super::{Error, Result, cmdline};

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

#[derive(Clone, Debug)]
pub struct ShellCommand {
    pub application: PathBuf,
    pub arguments: Vec<String>,
}

pub struct SessionConfig {
    pub shell: ShellCommand,
    pub cols: u16,
    pub rows: u16,
    pub cwd: Option<PathBuf>,
    pub strategy: SpawnStrategy,
}

impl SessionConfig {
    pub fn for_default_shell() -> Result<Self> {
        Ok(Self {
            shell: super::detect_shell()?,
            cols: 100,
            rows: 30,
            cwd: None,
            strategy: SpawnStrategy::Auto,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct CloseReport {
    pub job_terminate_ok: bool,
    pub job_empty: bool,
    pub active_processes: u32,
    pub pseudo_console_closed: bool,
    pub reader_joined: bool,
    pub writer_joined: bool,
    pub drained_bytes: usize,
    pub elapsed: Duration,
    pub degraded: bool,
    pub job: JobSnapshot,
    pub errors: Vec<String>,
}

/// Public session facade. `close` consumes the session; dropping it performs a
/// best-effort hard stop but cannot report the result.
pub struct Session {
    inner: Option<Inner>,
    /// Bytes received past the last marker returned by `read_until`. They stay
    /// here so a following `read_until` or `read_available` cannot lose them.
    pending: RefCell<Vec<u8>>,
}

impl Session {
    pub fn spawn(config: &SessionConfig) -> Result<Self> {
        let inner = match config.strategy {
            SpawnStrategy::AttributeJobList => {
                Inner::spawn(config, SpawnStrategy::AttributeJobList)?
            }
            SpawnStrategy::SuspendedAssign => Inner::spawn(config, SpawnStrategy::SuspendedAssign)?,
            SpawnStrategy::Auto => match Inner::spawn(config, SpawnStrategy::AttributeJobList) {
                Ok(inner) => inner,
                Err(Error::UnsupportedAttribute(message)) => {
                    let _ = message;
                    Inner::spawn(config, SpawnStrategy::SuspendedAssign)?
                }
                Err(error) => return Err(error),
            },
        };
        Ok(Self {
            inner: Some(inner),
            pending: RefCell::new(Vec::new()),
        })
    }

    fn inner(&self) -> Result<&Inner> {
        self.inner
            .as_ref()
            .ok_or_else(|| Error::Message("session is closed".to_string()))
    }

    pub fn pid(&self) -> Result<u32> {
        Ok(self.inner()?.pid)
    }

    pub fn strategy(&self) -> Result<SpawnStrategy> {
        Ok(self.inner()?.strategy)
    }

    pub fn write(&self, data: &[u8]) -> Result<()> {
        self.inner()?
            .writer
            .as_ref()
            .ok_or_else(|| Error::Message("session has no input pipe".to_string()))?
            .write(data, Duration::from_secs(5))
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        if cols == 0 || rows == 0 || cols > 1000 || rows > 1000 {
            return Err(Error::Message(format!(
                "invalid terminal size {cols}x{rows}"
            )));
        }
        let inner = self.inner()?;
        let hpc = inner
            .hpc
            .ok_or_else(|| Error::Message("pseudoconsole is closed".to_string()))?;
        unsafe {
            ResizePseudoConsole(
                hpc,
                COORD {
                    X: cols as i16,
                    Y: rows as i16,
                },
            )
        }
        .map_err(|e| Error::windows("ResizePseudoConsole", e))
    }

    pub fn read_available(&self) -> Result<Vec<u8>> {
        let reader = self
            .inner()?
            .reader
            .as_ref()
            .ok_or_else(|| Error::Message("session has no output pipe".to_string()))?;
        let mut out = self.pending.borrow_mut().split_off(0);
        while let Some(chunk) = reader.try_recv() {
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    pub fn read_until(&self, needle: &[u8], timeout: Duration) -> Result<Vec<u8>> {
        let reader = self
            .inner()?
            .reader
            .as_ref()
            .ok_or_else(|| Error::Message("session has no output pipe".to_string()))?;
        let deadline = Instant::now() + timeout;
        let mut out = self.pending.borrow_mut().split_off(0);

        loop {
            if let Some(result) = take_through_marker(&mut out, needle) {
                *self.pending.borrow_mut() = out;
                return Ok(result);
            }

            let now = Instant::now();
            if now >= deadline {
                let received = out.len();
                *self.pending.borrow_mut() = out;
                return Err(Error::Timeout(format!(
                    "marker {:?} not found within {timeout:?}; received {received} bytes",
                    String::from_utf8_lossy(needle)
                )));
            }

            match reader.recv_timeout(deadline - now) {
                Ok(chunk) => out.extend_from_slice(&chunk),
                Err(RecvTimeoutError::Timeout) => {
                    // Check the marker one final time on the next iteration.
                }
                Err(RecvTimeoutError::Disconnected) => {
                    if let Some(result) = take_through_marker(&mut out, needle) {
                        *self.pending.borrow_mut() = out;
                        return Ok(result);
                    }
                    let received = out.len();
                    *self.pending.borrow_mut() = out;
                    return Err(Error::Message(format!(
                        "ConPTY output closed before marker {:?}; received {received} bytes",
                        String::from_utf8_lossy(needle)
                    )));
                }
            }
        }
    }

    pub fn terminate(&self) -> Result<()> {
        self.inner()?
            .job
            .as_ref()
            .ok_or_else(|| Error::Message("job is closed".to_string()))?
            .terminate()
    }

    pub fn wait_empty(&self, timeout: Duration) -> Result<()> {
        self.inner()?
            .job
            .as_ref()
            .ok_or_else(|| Error::Message("job is closed".to_string()))?
            .wait_empty(timeout)
    }

    pub fn active_processes(&self) -> Result<u32> {
        self.inner()?
            .job
            .as_ref()
            .ok_or_else(|| Error::Message("job is closed".to_string()))?
            .active_processes()
    }

    pub fn job_snapshot(&self) -> Result<JobSnapshot> {
        Ok(self
            .inner()?
            .job
            .as_ref()
            .ok_or_else(|| Error::Message("job is closed".to_string()))?
            .snapshot())
    }

    pub fn process_is_in_job(&self) -> Result<bool> {
        let inner = self.inner()?;
        let job = inner
            .job
            .as_ref()
            .ok_or_else(|| Error::Message("job is closed".to_string()))?;
        process_in_job(inner.process(), job.handle())
    }

    pub fn close(self, drain: Duration) -> CloseReport {
        let Self { inner, pending } = self;
        match inner {
            Some(inner) => {
                let mut report = inner.close(drain);
                report.drained_bytes += pending.into_inner().len();
                report
            }
            None => CloseReport::default(),
        }
    }
}

struct Inner {
    pid: u32,
    process: Option<OwnedHandle>,
    job: Option<Job>,
    hpc: Option<HPCON>,
    reader: Option<Reader>,
    writer: Option<Writer>,
    strategy: SpawnStrategy,
}

impl Inner {
    fn spawn(config: &SessionConfig, strategy: SpawnStrategy) -> Result<Self> {
        if config.cols == 0 || config.rows == 0 || config.cols > 1000 || config.rows > 1000 {
            return Err(Error::Message(format!(
                "invalid terminal size {}x{}",
                config.cols, config.rows
            )));
        }

        let job = Job::new()?;
        let (input_read, input_write) = create_pipe("input")?;
        let (output_read, output_write) = create_pipe("output")?;

        let size = COORD {
            X: config.cols as i16,
            Y: config.rows as i16,
        };
        let hpc = unsafe { CreatePseudoConsole(size, input_read.get(), output_write.get(), 0) }
            .map_err(|e| Error::windows("CreatePseudoConsole", e))?;
        let mut hpc_guard = HpcGuard(Some(hpc));

        let use_job_attribute = strategy == SpawnStrategy::AttributeJobList;
        let attributes = build_attributes(hpc, use_job_attribute.then_some(job.handle()))?;

        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        // Do not let the child inherit the host's redirected stdio handles.
        // The pseudoconsole supplies the child console; these invalid values
        // keep a daemonized/logging parent from leaking its own handles.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
        startup.lpAttributeList = attributes.ptr();

        let application = cmdline::wide_path(&config.shell.application)
            .map_err(|e| Error::Message(e.to_string()))?;
        let mut command = cmdline::command_line(&config.shell.application, &config.shell.arguments)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>();
        let cwd = config
            .cwd
            .as_ref()
            .map(|path| cmdline::wide_path(path))
            .transpose()
            .map_err(|e| Error::Message(e.to_string()))?;

        let mut creation_flags = EXTENDED_STARTUPINFO_PRESENT;
        if strategy == SpawnStrategy::SuspendedAssign {
            creation_flags |= CREATE_SUSPENDED;
        }

        let mut process_info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let create_result = unsafe {
            CreateProcessW(
                PCWSTR(application.as_ptr()),
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                false,
                creation_flags,
                None,
                cwd.as_ref()
                    .map_or(PCWSTR::null(), |path| PCWSTR(path.as_ptr())),
                &startup.StartupInfo,
                &mut process_info,
            )
        };

        if let Err(error) = create_result {
            if use_job_attribute && is_unsupported(error_win32_code(&error)) {
                return Err(Error::UnsupportedAttribute(format!(
                    "PROC_THREAD_ATTRIBUTE_JOB_LIST is unsupported: {error}"
                )));
            }
            return Err(Error::windows("CreateProcessW", error));
        }

        // Microsoft requires the pseudoconsole-side pipe ends to stay open
        // until CreateProcess has attached the child, then to be closed so the
        // reference count can drop when the pseudoconsole closes its copy.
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
            // The child is suspended and has executed no user code. Assign it
            // to the Job before the primary thread is resumed. If anything
            // fails, terminate it while it is still suspended.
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
            process: Some(process),
            job: Some(job),
            hpc,
            reader: Some(reader),
            writer: Some(writer),
            strategy,
        })
    }

    fn process(&self) -> HANDLE {
        self.process
            .as_ref()
            .map(OwnedHandle::get)
            .unwrap_or(HANDLE(std::ptr::null_mut()))
    }

    fn close(mut self, drain: Duration) -> CloseReport {
        let started = Instant::now();
        let deadline = started + drain;
        let mut report = CloseReport::default();

        let job = self.job.take();

        if let Some(job) = &job {
            match job.terminate() {
                Ok(()) => report.job_terminate_ok = true,
                Err(error) => report.errors.push(error.to_string()),
            }

            let remaining = deadline.saturating_duration_since(Instant::now());
            match job.wait_empty(remaining) {
                Ok(()) => report.job_empty = true,
                Err(error) => report.errors.push(error.to_string()),
            }

            report.active_processes = job.active_processes().unwrap_or(u32::MAX);
            report.job = job.snapshot();
        }

        if let Some(hpc) = self.hpc.take() {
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

        if let Some(writer) = self.writer.as_mut() {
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
            if let Some(reader) = self.reader.as_ref() {
                while let Some(chunk) = reader.try_recv() {
                    report.drained_bytes += chunk.len();
                }
                if reader.is_finished() {
                    if let Some(reader) = self.reader.as_mut() {
                        report.reader_joined = reader.join();
                    }
                    break;
                }
            } else {
                report.reader_joined = true;
                break;
            }

            if Instant::now() >= deadline {
                if let Some(reader) = self.reader.as_ref() {
                    reader.cancel();
                }
                if let Some(reader) = self.reader.as_mut() {
                    report.reader_joined = reader.stop(Duration::from_millis(500));
                }
                break;
            }

            thread::sleep(Duration::from_millis(5));
        }

        // Capture bytes queued before the final channel disconnect.
        if let Some(reader) = self.reader.as_ref() {
            while let Some(chunk) = reader.try_recv() {
                report.drained_bytes += chunk.len();
            }
        }

        self.reader.take();
        self.writer.take();
        self.process.take();
        drop(job);

        report.elapsed = started.elapsed();
        report.degraded = !(report.job_terminate_ok
            && report.job_empty
            && report.pseudo_console_closed
            && report.reader_joined
            && report.writer_joined);
        report
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
        if let Some(hpc) = self.hpc.take() {
            close_hpc_detached(hpc);
        }
        if let Some(reader) = self.reader.as_mut() {
            let _ = reader.stop(Duration::from_secs(1));
        }
        if let Some(writer) = self.writer.as_mut() {
            let _ = writer.stop(Duration::from_secs(1));
        }
        self.reader.take();
        self.writer.take();
        self.process.take();
        self.job.take();
    }
}

struct HpcGuard(Option<HPCON>);

impl Drop for HpcGuard {
    fn drop(&mut self) {
        if let Some(hpc) = self.0.take() {
            close_hpc_detached(hpc);
        }
    }
}

fn create_pipe(label: &str) -> Result<(OwnedHandle, OwnedHandle)> {
    let mut read = HANDLE::default();
    let mut write = HANDLE::default();
    unsafe { CreatePipe(&mut read, &mut write, None, 0) }
        .map_err(|e| Error::windows("CreatePipe", e))?;
    let _ = label;
    Ok((OwnedHandle::new(read), OwnedHandle::new(write)))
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

    // PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE is special: lpValue is the HPCON
    // handle value itself, not a pointer to a copy of it. Microsoft's sample
    // passes the handle directly, and the kernel reads it as the attribute
    // value. Passing a pointer to a boxed copy makes the child fail with
    // STATUS_DLL_INIT_FAILED (0xC0000142).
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

    // PROC_THREAD_ATTRIBUTE_JOB_LIST is different: lpValue must point to an
    // array of job handles. The boxed value stays alive until the attribute
    // list is deleted.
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

/// Queries attachment for a freshly created child. A failed query cannot prove
/// containment, so it terminates the child before returning the error.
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
    let (done_tx, done_rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("fernruf-conpty-close".to_string())
        .spawn(move || {
            unsafe { ClosePseudoConsole(hpc) };
            let _ = done_tx.send(());
        });
    done_rx.recv_timeout(timeout).is_ok()
}

fn close_hpc_detached(hpc: HPCON) {
    let _ = thread::Builder::new()
        .name("fernruf-conpty-close-detached".to_string())
        .spawn(move || unsafe { ClosePseudoConsole(hpc) });
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Removes and returns everything through the first marker, leaving any bytes
/// after it in `buffer` so they are not lost by a split read.
fn take_through_marker(buffer: &mut Vec<u8>, needle: &[u8]) -> Option<Vec<u8>> {
    let position = find_subslice(buffer, needle)?;
    let tail = buffer.split_off(position + needle.len());
    Some(std::mem::replace(buffer, tail))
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

#[cfg(test)]
mod tests {
    use super::take_through_marker;

    #[test]
    fn marker_leaves_trailing_bytes_in_the_buffer() {
        let mut buffer = b"alpha\r\nbravo\r\ntail".to_vec();
        let head = take_through_marker(&mut buffer, b"bravo").expect("marker");
        assert_eq!(head, b"alpha\r\nbravo");
        assert_eq!(buffer, b"\r\ntail");
    }

    #[test]
    fn missing_marker_does_not_consume_the_buffer() {
        let mut buffer = b"alpha\r\nbravo".to_vec();
        assert!(take_through_marker(&mut buffer, b"missing").is_none());
        assert_eq!(buffer, b"alpha\r\nbravo");
    }
}
