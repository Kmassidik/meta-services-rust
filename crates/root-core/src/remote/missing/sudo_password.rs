//! The sudo password of the person, for one install. It prints as `<hidden>` whatever is done
//! with it, goes to the other computer only as the first line of an ssh standard input, and is
//! overwritten when the install is over (and when it is dropped).

use std::fmt;
use std::sync::Mutex;
use zeroize::Zeroize;

const MASKED: &str = "***";
const LINE_END: u8 = b'\n';

pub struct SudoPassword {
    bytes: Mutex<Vec<u8>>,
}

impl SudoPassword {
    pub const HIDDEN_TEXT: &'static str = "<hidden>";

    pub fn new(text: &str) -> Self {
        Self { bytes: Mutex::new(text.as_bytes().to_vec()) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<u8>> {
        self.bytes.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// What sudo reads with `-S`: the password and a line end. Nothing at all for an empty password.
    pub fn standard_input(&self) -> Vec<u8> {
        let bytes = self.lock();
        if bytes.is_empty() {
            return Vec::new();
        }
        let mut input = bytes.clone();
        input.push(LINE_END);
        input
    }

    /// `text` with every copy of the password blanked out.
    pub fn redacted(&self, text: &str) -> String {
        let secret = String::from_utf8_lossy(&self.lock()).into_owned();
        if secret.is_empty() {
            return text.to_string();
        }
        text.replace(&secret, MASKED)
    }

    pub fn wipe(&self) {
        let mut bytes = self.lock();
        bytes.zeroize();
        bytes.clear();
    }
}

impl Drop for SudoPassword {
    fn drop(&mut self) {
        self.wipe();
    }
}

impl fmt::Display for SudoPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(Self::HIDDEN_TEXT)
    }
}

impl fmt::Debug for SudoPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(Self::HIDDEN_TEXT)
    }
}

#[cfg(test)]
#[path = "sudo_password_tests.rs"]
mod tests;
