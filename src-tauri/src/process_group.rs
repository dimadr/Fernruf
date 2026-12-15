// The caller owns the unreaped leader. Its PID cannot be recycled before wait().
#[cfg(unix)]
pub fn kill_owned(id: Option<u32>) {
    use nix::{
        sys::signal::{Signal, killpg},
        unistd::{Pid, getpgid, getpgrp},
    };
    if let Some(id) = id.and_then(|n| i32::try_from(n).ok()).filter(|n| *n > 1) {
        let leader = Pid::from_raw(id);
        if leader != getpgrp() && getpgid(Some(leader)) == Ok(leader) {
            let _ = killpg(leader, Signal::SIGKILL);
        }
    }
}
#[cfg(not(unix))]
pub fn kill_owned(_: Option<u32>) {}

use std::io;
use std::ops::{Deref, DerefMut};
use std::process::ExitStatus;
use tokio::process::{Child, Command};

/// A spawned background process together with its tree owner.
///
/// Windows starts the child suspended, assigns it to a private Job Object
/// before its first instruction, and resumes it inside that Job. Descendants
/// such as ProxyJump/ProxyCommand children inherit the Job, so terminating or
/// dropping the tree kills the whole SSH process tree, not only the direct
/// child. On Unix the existing process-group owner is preserved.
pub struct ProcessTree {
    pub child: Child,
    #[cfg(windows)]
    job: JobHandle,
}

impl ProcessTree {
    pub fn spawn(command: Command) -> io::Result<Self> {
        Self::spawn_checked(command, || Ok(()))
    }

    pub fn spawn_checked(mut command: Command, admit: impl FnOnce() -> io::Result<()>) -> io::Result<Self> {
        #[cfg(windows)]
        {
            // CREATE_NO_WINDOW | CREATE_SUSPENDED: the child cannot execute
            // until AssignProcessToJobObject and ResumeThread succeed.
            command.creation_flags(0x0800_0000 | 0x0000_0004);
            let image = crate::platform::openssh::pin_for_spawn(
                std::path::Path::new(command.as_std().get_program()),
            ).map_err(io::Error::other)?;
            // Signature verification may have outlived the document.
            admit()?;
            let mut child = command.spawn()?;
            drop(image);
            let pid = child.id().ok_or_else(|| {
                io::Error::other("spawned process has no process id")
            })?;
            match JobHandle::contain(pid) {
                Ok(job) => Ok(Self { child, job }),
                Err(error) => {
                    let _ = child.start_kill();
                    Err(error)
                }
            }
        }
        #[cfg(not(windows))]
        {
            admit()?;
            Ok(Self {
                child: command.spawn()?,
            })
        }
    }

    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// Terminates the whole owned tree and starts killing the direct child.
    /// The caller still waits for the direct child so it is reaped.
    pub fn terminate(&mut self) {
        #[cfg(unix)]
        kill_owned(self.child.id());
        #[cfg(windows)]
        {
            let _ = self.job.terminate();
        }
        let _ = self.child.start_kill();
    }

    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait().await?;
        #[cfg(windows)]
        if self.job.active_processes()? != 0 {
            // A helper can outlive a normally exiting leader. Do not release
            // the caller's slot/lease while its job is still winding down.
            self.job.terminate()?;
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
            while self.job.active_processes()? != 0 {
                if tokio::time::Instant::now() >= deadline {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "Job teardown timed out"));
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
        Ok(status)
    }

    /// Number of processes currently in the Windows Job (the leader and every
    /// inherited descendant). On Unix only the direct child is known here.
    #[cfg(windows)]
    pub fn active_processes(&self) -> io::Result<u32> {
        self.job.active_processes()
    }
}

impl Deref for ProcessTree {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.child
    }
}
impl DerefMut for ProcessTree {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

#[cfg(windows)]
impl Drop for ProcessTree {
    fn drop(&mut self) {
        // KILL_ON_JOB_CLOSE is the backstop; explicit termination also covers
        // a descendant that re-opened handles after the leader exited.
        let _ = self.job.terminate();
    }
}

#[cfg(windows)]
struct JobHandle {
    handle: windows::Win32::Foundation::HANDLE,
}
#[cfg(windows)]
unsafe impl Send for JobHandle {}
#[cfg(windows)]
unsafe impl Sync for JobHandle {}

#[cfg(windows)]
impl JobHandle {
    fn new() -> io::Result<Self> {
        use std::ffi::c_void;
        use std::mem::size_of;
        use windows::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        let handle = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }
            .map_err(|error| io::Error::other(format!("CreateJobObjectW: {error}")))?;
        let job = Self { handle };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let status = unsafe {
            SetInformationJobObject(
                job.handle,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const c_void,
                size_of_val(&limits) as u32,
            )
        };
        if let Err(error) = status {
            return Err(io::Error::other(format!(
                "SetInformationJobObject(KILL_ON_JOB_CLOSE): {error}"
            )));
        }
        Ok(job)
    }

    fn contain(pid: u32) -> io::Result<Self> {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::JobObjects::AssignProcessToJobObject;
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };
        let job = Self::new()?;
        let process = unsafe {
            OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid)
        }
        .map_err(|error| io::Error::other(format!("OpenProcess({pid}): {error}")))?;
        let assigned = unsafe { AssignProcessToJobObject(job.handle, process) };
        unsafe {
            let _ = CloseHandle(process);
        }
        assigned
            .map_err(|error| io::Error::other(format!("AssignProcessToJobObject: {error}")))?;
        resume_process(pid)?;
        Ok(job)
    }

    fn terminate(&self) -> io::Result<()> {
        use windows::Win32::System::JobObjects::TerminateJobObject;
        unsafe { TerminateJobObject(self.handle, 1) }
            .map_err(|error| io::Error::other(format!("TerminateJobObject: {error}")))
    }

    fn active_processes(&self) -> io::Result<u32> {
        use std::ffi::c_void;
        use std::mem::size_of;
        use windows::Win32::System::JobObjects::{
            JobObjectBasicAccountingInformation, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
            QueryInformationJobObject,
        };
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        unsafe {
            QueryInformationJobObject(
                Some(self.handle),
                JobObjectBasicAccountingInformation,
                &mut info as *mut _ as *mut c_void,
                size_of_val(&info) as u32,
                None,
            )
        }
        .map_err(|error| io::Error::other(format!("QueryInformationJobObject: {error}")))?;
        Ok(info.ActiveProcesses)
    }
}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(windows)]
fn resume_process(pid: u32) -> io::Result<()> {
    use std::mem::size_of;
    use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }
        .map_err(|error| io::Error::other(format!("CreateToolhelp32Snapshot: {error}")))?;
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut resumed = 0u32;
    let mut first = unsafe { Thread32First(snapshot, &mut entry) };
    let result = (|| -> io::Result<()> {
        while first.is_ok() {
            if entry.th32OwnerProcessID == pid {
                let thread = unsafe {
                    OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID)
                }
                .map_err(|error| io::Error::other(format!("OpenThread: {error}")))?;
                let previous = unsafe { ResumeThread(thread) };
                unsafe {
                    let _ = CloseHandle(thread);
                }
                if previous == u32::MAX {
                    return Err(io::Error::other("ResumeThread failed"));
                }
                if previous > 0 {
                    resumed += 1;
                }
            }
            first = unsafe { Thread32Next(snapshot, &mut entry) };
        }
        if resumed == 0 {
            return Err(io::Error::other("No suspended thread found for child"));
        }
        Ok(())
    })();
    unsafe {
        let _ = CloseHandle(snapshot);
    }
    result
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn job_object_owns_and_terminates_the_descendant_tree() {
        verify_teardown(false);
    }

    #[test]
    fn wait_reaps_helpers_after_leader_exits() {
        verify_teardown(true);
    }

    fn verify_teardown(leader_only: bool) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut command = Command::new(
                std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                    .join("System32")
                    .join("cmd.exe"),
            );
            command.args([
                "/c",
                "powershell -NoProfile -Command \"Start-Sleep -Seconds 30\"",
            ]);
            let mut tree = ProcessTree::spawn(command).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                let active = tree.active_processes().unwrap();
                if active >= 2 {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "child tree did not start: active={active}"
                );
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            if leader_only {
                tree.child.start_kill().unwrap();
            } else {
                tree.terminate();
            }
            tree.wait().await.unwrap();
            assert_eq!(tree.active_processes().unwrap(), 0, "wait returned before job teardown");
        });
    }
}
