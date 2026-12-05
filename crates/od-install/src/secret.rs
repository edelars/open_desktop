//! The guest account password: held by value, wiped on drop, never printed.

use std::fmt;

/// Why a password was refused. The messages never contain the password.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PasswordError {
    Empty,
    /// A line break or NUL; the answer file holds a single-line value.
    NotSingleLine,
    /// A control character (`char::is_control`: U+0000-U+001F, U+007F-U+009F),
    /// the tab included: it cannot be typed into a Windows logon field.
    ControlCharacter,
    /// A character that XML 1.0 cannot carry (U+FFFE, U+FFFF).
    NotXmlText,
    NotUtf8,
    /// More than [`MAX_PASSWORD_CHARS`] characters.
    TooLong,
}

impl fmt::Display for PasswordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "password must not be empty",
            Self::NotSingleLine => "password must be a single line",
            Self::ControlCharacter => {
                "password must not contain control characters (U+0000-U+001F, U+007F-U+009F, tab included)"
            }
            Self::NotXmlText => "password contains characters not allowed in XML 1.0 (U+FFFE, U+FFFF)",
            Self::NotUtf8 => "password must be UTF-8",
            Self::TooLong => "password must be at most 127 characters",
        })
    }
}

impl std::error::Error for PasswordError {}

/// The longest password in characters (`chars().count()`): the limit of a
/// Windows account password in the answer file, and 508 bytes in UTF-8.
pub const MAX_PASSWORD_CHARS: usize = 127;

/// The local user's password.
///
/// There is deliberately no `Debug`, `Display`, `Clone` or serialization: the
/// value may leave this type only through [`Password::expose`], which is used
/// to write the answer file. The bytes are overwritten with zeros on drop;
/// this is best effort (it cannot reach copies the caller made before handing
/// the `String` over, nor pages the operating system already swapped out).
pub struct Password(Vec<u8>);

impl Password {
    /// Takes the `String`'s buffer over, so the caller's copy is wiped too.
    pub fn new(text: String) -> Result<Self, PasswordError> {
        let mut bytes = text.into_bytes();
        match validate(&bytes) {
            Ok(()) => Ok(Self(bytes)),
            Err(error) => {
                wipe(&mut bytes);
                Err(error)
            }
        }
    }

    /// The bytes exactly as they are, with no line break dropped: what VMHost
    /// passes through a pipe up to EOF. The rules are those of [`Password::new`]
    /// (a line break is part of the value and is refused), and the buffer is
    /// wiped when it is refused.
    pub fn from_exact_bytes(bytes: Vec<u8>) -> Result<Self, PasswordError> {
        match String::from_utf8(bytes) {
            Ok(text) => Self::new(text),
            Err(error) => {
                wipe(&mut error.into_bytes());
                Err(PasswordError::NotUtf8)
            }
        }
    }

    /// The contents of a password file: UTF-8 with at most one trailing line
    /// break (`\n` or `\r\n`), which is removed.
    pub fn from_file_bytes(mut bytes: Vec<u8>) -> Result<Self, PasswordError> {
        if bytes.ends_with(b"\r\n") {
            bytes.truncate(bytes.len() - 2);
        } else if bytes.ends_with(b"\n") {
            bytes.truncate(bytes.len() - 1);
        }
        Self::from_exact_bytes(bytes)
    }

    /// Length in characters, for sizing the answer file's buffer in advance.
    pub(crate) fn char_count(&self) -> usize {
        self.expose().chars().count()
    }

    /// The only way out; keep the borrow short and never log it.
    pub(crate) fn expose(&self) -> &str {
        // The constructors validated UTF-8 and nothing mutates the bytes.
        std::str::from_utf8(&self.0).expect("password bytes are validated UTF-8")
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

fn validate(bytes: &[u8]) -> Result<(), PasswordError> {
    let text = std::str::from_utf8(bytes).map_err(|_| PasswordError::NotUtf8)?;
    if text.is_empty() {
        return Err(PasswordError::Empty);
    }
    if text.chars().count() > MAX_PASSWORD_CHARS {
        return Err(PasswordError::TooLong);
    }
    if text.chars().any(|ch| matches!(ch, '\r' | '\n' | '\0')) {
        return Err(PasswordError::NotSingleLine);
    }
    if text.chars().any(char::is_control) {
        return Err(PasswordError::ControlCharacter);
    }
    if !text.chars().all(is_xml10_char) {
        return Err(PasswordError::NotXmlText);
    }
    Ok(())
}

/// The XML 1.0 `Char` production.
fn is_xml10_char(ch: char) -> bool {
    matches!(ch,
        '\u{9}' | '\u{A}' | '\u{D}'
        | '\u{20}'..='\u{D7FF}'
        | '\u{E000}'..='\u{FFFD}'
        | '\u{10000}'..='\u{10FFFF}')
}

/// Overwrites `bytes` with zeros in a way the optimizer may not drop. Public so
/// that the callers that hold password bytes before they reach [`Password`]
/// (a buffer read from a pipe) wipe them the same way.
pub fn wipe(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        *byte = 0;
    }
    std::hint::black_box(&*bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_text_and_refuses_what_the_answer_file_cannot_hold() {
        assert!(Password::new("p\u{e4}ss w0rd\u{1F600}".to_owned()).is_ok());
        assert_eq!(
            Password::new(String::new()).err(),
            Some(PasswordError::Empty)
        );
        for bad in ["a\nb", "a\rb", "a\0b"] {
            assert_eq!(
                Password::new(bad.to_owned()).err(),
                Some(PasswordError::NotSingleLine)
            );
        }
        // Every control character is refused, the tab, DEL and the C1 range too.
        for bad in [
            "a\u{1}b", "a\tb", "a\u{7f}", "a\u{85}", "a\u{9b}", "a\u{9f}", "\u{1f}",
        ] {
            assert_eq!(
                Password::new(bad.to_owned()).err(),
                Some(PasswordError::ControlCharacter),
                "{bad:?}"
            );
        }
        // The first characters after the C1 range are fine.
        assert!(Password::new("\u{a0}\u{a1}".to_owned()).is_ok());
        assert_eq!(
            Password::new("a\u{FFFF}".to_owned()).err(),
            Some(PasswordError::NotXmlText)
        );
    }

    #[test]
    fn exact_bytes_keep_a_line_break_as_part_of_the_value_and_obey_the_same_rules() {
        // What a pipe carries is not trimmed: a trailing line break is refused,
        // where a password file's is dropped.
        assert!(Password::from_exact_bytes(b"secret".to_vec()).is_ok());
        for bad in [&b"secret\n"[..], b"secret\r\n", b"a\rb", b"a\0b"] {
            assert_eq!(
                Password::from_exact_bytes(bad.to_vec()).err(),
                Some(PasswordError::NotSingleLine),
                "{bad:?}"
            );
        }
        assert!(Password::from_file_bytes(b"secret\n".to_vec()).is_ok());
        assert_eq!(
            Password::from_exact_bytes(Vec::new()).err(),
            Some(PasswordError::Empty)
        );
        assert_eq!(
            Password::from_exact_bytes(vec![0xff, 0xfe]).err(),
            Some(PasswordError::NotUtf8)
        );
        assert_eq!(
            Password::from_exact_bytes(b"\x01".to_vec()).err(),
            Some(PasswordError::ControlCharacter)
        );
        assert_eq!(
            Password::from_exact_bytes("a".repeat(128).into_bytes()).err(),
            Some(PasswordError::TooLong)
        );
        assert_eq!(
            Password::from_exact_bytes("\u{1F600}".as_bytes().to_vec())
                .unwrap()
                .expose(),
            "\u{1F600}"
        );
    }

    #[test]
    fn the_limit_counts_characters_not_bytes() {
        let longest = "\u{1F600}".repeat(MAX_PASSWORD_CHARS);
        assert!(longest.len() > MAX_PASSWORD_CHARS * 3);
        assert!(Password::new(longest.clone()).is_ok());
        assert_eq!(
            Password::new(format!("{longest}x")).err(),
            Some(PasswordError::TooLong)
        );
        // A refused file's contents are wiped too, and the limit applies to them.
        assert_eq!(
            Password::from_file_bytes("a".repeat(128).into_bytes()).err(),
            Some(PasswordError::TooLong)
        );
        assert!(Password::from_file_bytes("a".repeat(127).into_bytes()).is_ok());
    }

    #[test]
    fn file_contents_lose_exactly_one_trailing_line_break() {
        for (input, expected) in [
            (&b"secret\n"[..], Some("secret")),
            (b"secret\r\n", Some("secret")),
            (b"secret", Some("secret")),
            (b"secret\n\n", None),
            (b"\n", None),
            (b"\xff\xfe", None),
        ] {
            let result = Password::from_file_bytes(input.to_vec());
            assert_eq!(result.as_ref().ok().map(Password::expose), expected);
        }
    }

    #[test]
    fn wipe_zeroes_every_byte() {
        let mut bytes = b"hunter2".to_vec();
        wipe(&mut bytes);
        assert_eq!(bytes, [0; 7]);
    }
}
