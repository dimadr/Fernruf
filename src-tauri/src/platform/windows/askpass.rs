//! Local OpenSSH askpass. No formatted strings or buffered stdout copies.
use windows::{
    Win32::{
        Foundation::ERROR_SUCCESS,
        Security::Credentials::{
            CREDUI_FLAGS_ALWAYS_SHOW_UI, CREDUI_FLAGS_DO_NOT_PERSIST,
            CREDUI_FLAGS_GENERIC_CREDENTIALS, CREDUI_FLAGS_PASSWORD_ONLY_OK,
            CredUIPromptForCredentialsW,
        },
        Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType, WriteFile},
        System::Console::{GetStdHandle, STD_OUTPUT_HANDLE},
    },
    core::w,
};
use zeroize::Zeroize;

const CAPACITY: usize = 512;

struct Buffers {
    user: [u16; 64],
    password: [u16; CAPACITY],
    // At most three UTF-8 bytes per UTF-16 code unit, plus the line ending.
    reply: [u8; CAPACITY * 3 + 1],
}

impl Buffers {
    fn new() -> Self {
        Self {
            user: [0; 64],
            password: [0; CAPACITY],
            reply: [0; CAPACITY * 3 + 1],
        }
    }

    fn wipe(&mut self) {
        self.user.zeroize();
        self.password.zeroize();
        self.reply.zeroize();
    }

    fn run(
        &mut self,
        prompt: impl FnOnce(&mut [u16], &mut [u16]) -> bool,
        send: impl FnOnce(&[u8]) -> bool,
    ) -> bool {
        for (slot, unit) in self.user.iter_mut().zip("SSH key".encode_utf16()) {
            *slot = unit;
        }
        let ok = prompt(&mut self.user, &mut self.password)
            && self.encode().is_some_and(|len| send(&self.reply[..len]));
        self.wipe();
        ok
    }

    fn encode(&mut self) -> Option<usize> {
        let end = self.password.iter().position(|&unit| unit == 0)?;
        let mut used = 0;
        for value in char::decode_utf16(self.password[..end].iter().copied()) {
            let ch = value.ok()?;
            if matches!(ch, '\r' | '\n') {
                return None;
            }
            used += ch.encode_utf8(&mut self.reply[used..]).len();
        }
        self.reply[used] = b'\n';
        Some(used + 1)
    }
}

impl Drop for Buffers {
    fn drop(&mut self) {
        self.wipe();
    }
}

pub fn windows_askpass() -> bool {
    let Ok(pipe) = (unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }) else {
        return false;
    };
    if unsafe { GetFileType(pipe) } != FILE_TYPE_PIPE {
        return false;
    }
    Buffers::new().run(
        |user, password| unsafe {
            CredUIPromptForCredentialsW(
                None,
                w!("Fernruf SSH key"),
                None,
                0,
                user,
                password,
                None,
                CREDUI_FLAGS_ALWAYS_SHOW_UI
                    | CREDUI_FLAGS_GENERIC_CREDENTIALS
                    | CREDUI_FLAGS_PASSWORD_ONLY_OK
                    | CREDUI_FLAGS_DO_NOT_PERSIST,
            ) == ERROR_SUCCESS
        },
        |reply| {
            let mut written = 0;
            unsafe { WriteFile(pipe, Some(reply), Some(&mut written), None) }.is_ok()
                && written as usize == reply.len()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn askpass_wipes_on_success_cancel_invalid_input_and_pipe_failure() {
        for (accepted, invalid, writable) in [
            (true, false, true),
            (false, false, true),
            (true, true, true),
            (true, false, false),
        ] {
            let mut buffers = Buffers::new();
            let mut sent = false;
            let ok = buffers.run(
                |_, password| {
                    for (dst, unit) in password.iter_mut().zip("test-Ж🔑".encode_utf16()) {
                        *dst = unit;
                    }
                    if invalid {
                        password[1] = 0xd800;
                    }
                    accepted
                },
                |reply| {
                    sent = true;
                    assert_eq!(reply, "test-Ж🔑\n".as_bytes());
                    writable
                },
            );
            assert_eq!(sent, accepted && !invalid);
            assert_eq!(ok, sent && writable);
            assert!(buffers.user.iter().all(|&b| b == 0));
            assert!(buffers.password.iter().all(|&b| b == 0));
            assert!(buffers.reply.iter().all(|&b| b == 0));
        }
    }
}
