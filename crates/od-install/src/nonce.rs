//! The per-installation nonce: 128 random bits as 32 lowercase hex digits.
//! The guest copies it into every marker it writes, so a marker from another
//! run (or an older payload disk) can never pass for this one.

use std::fmt;
use std::fs::File;
use std::io::{self, Read};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Nonce(String);

/// A string that is not 32 lowercase hexadecimal digits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NonceError;

impl fmt::Display for NonceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("nonce must be exactly 32 lowercase hex digits")
    }
}

impl std::error::Error for NonceError {}

impl Nonce {
    /// Draws a new nonce from the operating system's random source.
    pub fn generate() -> io::Result<Self> {
        let mut bytes = [0u8; 16];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        Ok(Self(crate::hex(bytes)))
    }

    pub fn parse(text: &str) -> Result<Self, NonceError> {
        if is_nonce(text.as_bytes()) {
            Ok(Self(text.to_owned()))
        } else {
            Err(NonceError)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Nonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// 32 lowercase hexadecimal digits.
pub(crate) fn is_nonce(text: &[u8]) -> bool {
    text.len() == 32 && text.iter().all(is_lower_hex)
}

pub(crate) fn is_lower_hex(byte: &u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_nonces_are_valid_and_differ() {
        let first = Nonce::generate().expect("urandom");
        let second = Nonce::generate().expect("urandom");
        assert_eq!(Nonce::parse(first.as_str()), Ok(first.clone()));
        assert_ne!(first, second);
    }

    #[test]
    fn parse_refuses_anything_but_32_lowercase_hex_digits() {
        for bad in [
            "",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdef0",
            "0123456789ABCDEF0123456789abcdef",
            "0123456789abcdeg0123456789abcdef",
            " 123456789abcdef0123456789abcdef",
        ] {
            assert_eq!(Nonce::parse(bad), Err(NonceError), "{bad:?}");
        }
        assert!(Nonce::parse("0123456789abcdef0123456789abcdef").is_ok());
    }
}
