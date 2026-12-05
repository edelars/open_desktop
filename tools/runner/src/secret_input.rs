//! Secrets enter the runner only through an inherited descriptor or an owner-only file, never
//! through argv (CLI.md 9.3: `--password-fd N`, `--password-file FILE`). The bytes go straight
//! into an [`od_install::Password`], which validates them and wipes its buffer on drop; nothing
//! here prints, logs or formats the value, and the error texts never contain it.
//!
//! The first user is `windows-install prepare`; the module is checked on its own until then.

#![cfg_attr(not(test), allow(dead_code))]

use od_install::Password;
use od_install::secret::wipe;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

/// More than any accepted password (127 characters, 508 bytes of UTF-8) plus a line break and a
/// margin for a refused oversized one: a longer input is cut off and refused, never buffered whole.
const MAX_SECRET_BYTES: u64 = 1024;

/// The longest wait for the writer of a pipe to deliver the secret and close it (VMHost writes it
/// at once); a writer that stays silent is a refusal, not an eternal wait.
const READ_TIMEOUT_MS: i64 = 5000;

/// Where a secret comes from, as parsed from the command line. Parsing takes no secret: the
/// command line holds a descriptor number or a path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SecretSource {
    /// `--password-fd N`: the bytes up to EOF, as they are (the pipe VMHost passes).
    Fd(i32),
    /// `--password-file FILE`: a regular file only the owner can access; one trailing LF or CRLF
    /// is dropped.
    File(String),
}

impl SecretSource {
    /// `--password-fd` accepts a descriptor above the three standard ones.
    pub fn parse_fd(value: &str) -> Result<Self, String> {
        value
            .parse::<i32>()
            .ok()
            .filter(|fd| *fd > 2)
            .map(Self::Fd)
            .ok_or_else(|| format!("invalid descriptor '{value}'; expected a number above 2"))
    }

    /// Reads and validates the password; the error says why and never contains the value.
    pub fn read_password(&self) -> Result<Password, String> {
        match self {
            Self::Fd(fd) => read_password_fd(*fd),
            Self::File(path) => read_password_file(Path::new(path)),
        }
    }
}

/// Reads the bytes of an inherited descriptor up to EOF and takes ownership of (closes) it.
#[cfg(unix)]
pub fn read_password_fd(fd: i32) -> Result<Password, String> {
    use std::os::fd::FromRawFd;
    // SAFETY: `fcntl(F_GETFD)` only inspects the descriptor.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err(format!("descriptor {fd} is not open"));
    }
    // A terminal would echo what is typed and wait for ever.
    // SAFETY: `isatty` only inspects the descriptor.
    if unsafe { libc::isatty(fd) } == 1 {
        return Err(format!("descriptor {fd} is a terminal"));
    }
    // SAFETY: the descriptor is open, and by contract of the option the caller hands it over.
    let file = unsafe { File::from_raw_fd(fd) };
    let bytes = read_limited(file, READ_TIMEOUT_MS)
        .map_err(|error| format!("descriptor {fd}: {:?}", error.kind()))?;
    password_from_exact_bytes(bytes)
}

/// The descriptor's bytes as they are: a line break is part of the value and the password rules
/// refuse it (a pipe from VMHost carries the password without one).
fn password_from_exact_bytes(bytes: Vec<u8>) -> Result<Password, String> {
    Password::from_exact_bytes(bytes).map_err(|error| error.to_string())
}

#[cfg(not(unix))]
pub fn read_password_fd(_fd: i32) -> Result<Password, String> {
    Err("a password descriptor needs a Unix host".to_owned())
}

/// Reads a password file: a regular file (a link is refused) without group or other permission
/// bits; one trailing line break is dropped.
#[cfg(unix)]
pub fn read_password_file(path: &Path) -> Result<Password, String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let before =
        fs::symlink_metadata(path).map_err(|error| format!("password file: {:?}", error.kind()))?;
    if !before.is_file() {
        return Err("password file must be a regular file".to_owned());
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| format!("password file: {:?}", error.kind()))?;
    let after = file
        .metadata()
        .map_err(|error| format!("password file: {:?}", error.kind()))?;
    if !after.is_file() || (before.dev(), before.ino()) != (after.dev(), after.ino()) {
        return Err("password file changed while opening".to_owned());
    }
    if after.mode() & 0o077 != 0 {
        return Err("password file must be accessible only by its owner".to_owned());
    }
    // SAFETY: `geteuid` has no preconditions.
    if after.uid() != unsafe { libc::geteuid() } {
        return Err("password file must belong to the user running the runner".to_owned());
    }
    let bytes = read_limited(file, READ_TIMEOUT_MS)
        .map_err(|error| format!("password file: {:?}", error.kind()))?;
    Password::from_file_bytes(bytes).map_err(|error| error.to_string())
}

#[cfg(not(unix))]
pub fn read_password_file(_path: &Path) -> Result<Password, String> {
    Err("a password file needs a Unix host".to_owned())
}

/// The whole input up to [`MAX_SECRET_BYTES`] + 1 bytes (one byte more than allowed is how an
/// oversized input is noticed); the buffer is allocated once, so no copy is left by growth, and a
/// failed read wipes what was read. Waits for the writer at most `timeout_ms` per read (a
/// descriptor shared with others is never made non-blocking).
#[cfg(unix)]
fn read_limited(mut file: File, timeout_ms: i64) -> std::io::Result<Vec<u8>> {
    use std::io::ErrorKind;
    use std::os::fd::AsRawFd;
    let limit = MAX_SECRET_BYTES as usize + 1;
    let mut bytes = vec![0u8; limit];
    let mut filled = 0;
    let result = loop {
        if filled == limit {
            break Ok(());
        }
        let mut poll = libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid `pollfd`.
        let ready = unsafe { libc::poll(&mut poll, 1, timeout_ms as i32) };
        if ready == 0 {
            break Err(std::io::Error::new(ErrorKind::TimedOut, "no data"));
        }
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == ErrorKind::Interrupted {
                continue;
            }
            break Err(error);
        }
        match file.read(&mut bytes[filled..]) {
            Ok(0) => break Ok(()),
            Ok(count) => filled += count,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => break Err(error),
        }
    };
    match result {
        Ok(()) => {
            bytes.truncate(filled);
            Ok(bytes)
        }
        Err(error) => {
            wipe(&mut bytes);
            Err(error)
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::IntoRawFd;
    use std::os::unix::fs::PermissionsExt;

    /// The read end of a pipe that already holds `bytes` and has no writer left.
    fn pipe_with(bytes: &[u8]) -> i32 {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(bytes).unwrap();
        drop(writer);
        reader.into_raw_fd()
    }

    #[test]
    fn descriptor_numbers_are_parsed_and_bad_ones_refused() {
        assert_eq!(SecretSource::parse_fd("3"), Ok(SecretSource::Fd(3)));
        for bad in ["", "x", "-1", "0", "2", "3.5", "99999999999"] {
            assert!(SecretSource::parse_fd(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_pipe_is_read_to_eof_as_it_is() {
        let fd = pipe_with("pässword 1".as_bytes());
        assert!(SecretSource::Fd(fd).read_password().is_ok());
        // A line break is part of the value and refused (the pipe is not a text file).
        let fd = pipe_with(b"secret\n");
        let error = SecretSource::Fd(fd).read_password().err().unwrap();
        assert!(!error.contains("secret"), "{error}");
        // Empty, not UTF-8 and oversized inputs are refused, and the text never has the value.
        for bytes in [&b""[..], b"\xff\xfe", &[b'a'; 4000][..]] {
            let fd = pipe_with(bytes);
            let error = SecretSource::Fd(fd).read_password().err().unwrap();
            assert!(!error.contains("aaaa"), "{error}");
        }
        // The descriptor was handed over (closed): reading it again fails cleanly.
        let fd = pipe_with(b"x");
        assert!(SecretSource::Fd(fd).read_password().is_ok());
        assert!(SecretSource::Fd(fd).read_password().is_err());
        assert!(SecretSource::Fd(9999).read_password().is_err());
    }

    #[test]
    fn a_silent_writer_times_out_and_a_terminal_is_refused() {
        use std::os::fd::IntoRawFd;
        // The writer keeps its end open and says nothing: a refusal after the timeout.
        let (reader, writer) = std::io::pipe().unwrap();
        let started = std::time::Instant::now();
        let file = File::from(std::os::fd::OwnedFd::from(reader));
        let error = read_limited(file, 100).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        drop(writer);
        // A partial secret then silence is refused too (the buffer is wiped inside).
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"half").unwrap();
        let file = File::from(std::os::fd::OwnedFd::from(reader));
        assert!(read_limited(file, 100).is_err());
        // A pty is a terminal.
        let mut master = 0;
        let mut slave = 0;
        // SAFETY: `openpty` fills two descriptors; nulls are allowed for the optional arguments.
        let opened = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if opened == 0 {
            let error = read_password_fd(slave).err().unwrap();
            assert!(error.contains("terminal"), "{error}");
            // SAFETY: closes the master opened above (the slave went with the refused read).
            unsafe { libc::close(master) };
        }
        let _ = std::fs::File::open("/dev/null").map(IntoRawFd::into_raw_fd);
    }

    #[test]
    fn a_password_file_must_be_a_private_regular_file() {
        let dir = std::env::temp_dir().join(format!("od-secret-input-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("password");
        fs::write(&file, "secret\n").unwrap();
        for (mode, ok) in [
            (0o600, true),
            (0o400, true),
            (0o640, false),
            (0o604, false),
            (0o644, false),
        ] {
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
            let source = SecretSource::File(file.to_str().unwrap().to_owned());
            assert_eq!(source.read_password().is_ok(), ok, "mode {mode:o}");
        }
        // One trailing LF or CRLF goes; two do not.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        for (content, ok) in [
            (&b"secret"[..], true),
            (b"secret\r\n", true),
            (b"secret\n\n", false),
        ] {
            fs::write(&file, content).unwrap();
            let source = SecretSource::File(file.to_str().unwrap().to_owned());
            let result = source.read_password();
            assert_eq!(result.is_ok(), ok, "{content:?}");
            if let Err(error) = result {
                assert!(!error.contains("secret"), "{error}");
            }
        }
        // A link, a directory and a missing path are refused.
        let link = dir.join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        for path in [&link, &dir, &dir.join("absent")] {
            let source = SecretSource::File(path.to_str().unwrap().to_owned());
            assert!(source.read_password().is_err(), "{path:?}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
