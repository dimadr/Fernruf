//! Synchronous ConPTY pipe workers.
//!
//! Microsoft requires synchronous communication channels for ConPTY. Each
//! direction therefore has a dedicated thread and an explicit cancellation
//! path (`CancelSynchronousIo`); shutdown never joins a blocked worker without
//! a deadline.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows::Win32::System::IO::CancelSynchronousIo;
use windows::Win32::System::Threading::{GetCurrentThreadId, OpenThread, THREAD_TERMINATE};

use super::handles::{OwnedHandle, ThreadHandleSlot};
use super::{Error, Result};

fn publish_thread_handle(slot: &ThreadHandleSlot) {
    let thread_id = unsafe { GetCurrentThreadId() };
    let handle = unsafe { OpenThread(THREAD_TERMINATE, false, thread_id) }
        .ok()
        .map(OwnedHandle::new);
    if let Ok(mut stored) = slot.lock() {
        *stored = handle;
    }
}

fn cancel_thread(slot: &ThreadHandleSlot) {
    if let Ok(stored) = slot.lock() {
        if let Some(handle) = stored.as_ref() {
            unsafe {
                let _ = CancelSynchronousIo(handle.get());
            }
        }
    }
}

fn wait_join(join: &mut Option<JoinHandle<()>>, timeout: Duration) -> bool {
    let Some(handle) = join.as_mut() else {
        return true;
    };
    let deadline = Instant::now() + timeout;
    while !handle.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    if handle.is_finished() {
        let _ = join.take().map(|h| h.join());
        true
    } else {
        false
    }
}

/// Reads the ConPTY output pipe into an unbounded channel.
///
/// The channel is unbounded so that `ClosePseudoConsole` can never deadlock on
/// a reader that is blocked trying to enqueue. Memory is bounded by the close
/// deadline, not by the channel: the caller drains continuously.
pub(crate) struct Reader {
    pub(crate) rx: Receiver<Vec<u8>>,
    thread_handle: ThreadHandleSlot,
    join: Option<JoinHandle<()>>,
}

impl Reader {
    pub(crate) fn start(pipe: OwnedHandle) -> Result<Self> {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let thread_handle: ThreadHandleSlot = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&thread_handle);

        let join = thread::Builder::new()
            .name("fernruf-conpty-reader".to_string())
            .spawn(move || {
                publish_thread_handle(&slot);
                let mut buffer = [0u8; 8192];
                loop {
                    let mut read = 0u32;
                    let result = unsafe {
                        ReadFile(pipe.get(), Some(&mut buffer[..]), Some(&mut read), None)
                    };
                    if result.is_err() || read == 0 {
                        break;
                    }
                    if tx.send(buffer[..read as usize].to_vec()).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| Error::io("spawn ConPTY reader", e))?;

        Ok(Self {
            rx,
            thread_handle,
            join: Some(join),
        })
    }

    pub(crate) fn try_recv(&self) -> Option<Vec<u8>> {
        self.rx.try_recv().ok()
    }

    pub(crate) fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> std::result::Result<Vec<u8>, RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.join.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub(crate) fn cancel(&self) {
        cancel_thread(&self.thread_handle);
    }

    pub(crate) fn join(&mut self) -> bool {
        wait_join(&mut self.join, Duration::ZERO)
    }

    /// Stops the reader with a deadline. A reader that does not react to
    /// cancellation is detached and the caller reports degraded cleanup.
    pub(crate) fn stop(&mut self, timeout: Duration) -> bool {
        if self.is_finished() {
            return self.join();
        }
        self.cancel();
        wait_join(&mut self.join, timeout)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if !self.stop(Duration::from_millis(500)) {
            // The thread is detached. Its pipe handle stays open until the
            // thread eventually returns; the session close report is marked
            // degraded by the caller.
        }
    }
}

pub(crate) enum WriterCommand {
    Write {
        data: Vec<u8>,
        ack: mpsc::Sender<std::result::Result<(), String>>,
    },
}

/// Writes terminal input on its own thread so a full input pipe cannot block
/// the caller or the close path indefinitely.
pub(crate) struct Writer {
    tx: Option<SyncSender<WriterCommand>>,
    thread_handle: ThreadHandleSlot,
    join: Option<JoinHandle<()>>,
}

impl Writer {
    pub(crate) fn start(pipe: OwnedHandle) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<WriterCommand>(64);
        let thread_handle: ThreadHandleSlot = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&thread_handle);

        let join = thread::Builder::new()
            .name("fernruf-conpty-writer".to_string())
            .spawn(move || {
                publish_thread_handle(&slot);
                while let Ok(command) = rx.recv() {
                    match command {
                        WriterCommand::Write { data, ack } => {
                            let result = write_all(pipe.get(), &data);
                            let failed = result.is_err();
                            let _ = ack.send(result);
                            if failed {
                                break;
                            }
                        }
                    }
                }
            })
            .map_err(|e| Error::io("spawn ConPTY writer", e))?;

        Ok(Self {
            tx: Some(tx),
            thread_handle,
            join: Some(join),
        })
    }

    pub(crate) fn write(&self, data: &[u8], timeout: Duration) -> Result<()> {
        let Some(tx) = self.tx.as_ref() else {
            return Err(Error::Message("ConPTY writer is closed".to_string()));
        };

        let (ack_tx, ack_rx) = mpsc::channel();
        tx.try_send(WriterCommand::Write {
            data: data.to_vec(),
            ack: ack_tx,
        })
        .map_err(|e| match e {
            TrySendError::Full(_) => Error::Message("ConPTY input queue is full".to_string()),
            TrySendError::Disconnected(_) => {
                Error::Message("ConPTY writer has stopped".to_string())
            }
        })?;

        match ack_rx.recv_timeout(timeout) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(message)) => Err(Error::Message(message)),
            Err(RecvTimeoutError::Timeout) => Err(Error::Timeout(format!(
                "ConPTY write did not complete in {timeout:?}"
            ))),
            Err(RecvTimeoutError::Disconnected) => Err(Error::Message(
                "ConPTY writer stopped before ack".to_string(),
            )),
        }
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.join.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub(crate) fn cancel(&self) {
        cancel_thread(&self.thread_handle);
    }

    pub(crate) fn stop(&mut self, timeout: Duration) -> bool {
        // Dropping the sender asks the worker to finish after the current
        // command. A blocked WriteFile is cancelled explicitly.
        self.tx.take();
        if self.is_finished() {
            return wait_join(&mut self.join, Duration::ZERO);
        }
        self.cancel();
        wait_join(&mut self.join, timeout)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if !self.stop(Duration::from_millis(500)) {
            // Detached; see Reader::drop.
        }
    }
}

fn write_all(pipe: HANDLE, data: &[u8]) -> std::result::Result<(), String> {
    let mut offset = 0usize;
    while offset < data.len() {
        let mut written = 0u32;
        unsafe { WriteFile(pipe, Some(&data[offset..]), Some(&mut written), None) }
            .map_err(|e| format!("WriteFile: {e}"))?;
        if written == 0 {
            return Err("WriteFile wrote zero bytes".to_string());
        }
        offset += written as usize;
    }
    Ok(())
}
