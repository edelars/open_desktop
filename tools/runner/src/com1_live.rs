//! `--com1-live FILE`: the guest's COM1 output streamed into a new file while the guest runs
//! (`--com1-out` is written once, when a boot ends). A smoke or a host that has to know that the
//! guest reached a point reads this file; VMHost can use it as the live journal.
//!
//! The board's COM1 observer runs on a vCPU worker under the transcript lock and must not block, so
//! it only sends the byte into an unbounded channel; a writer thread appends what has arrived, in
//! batches. The file spans every board of a `--reset-restarts` run (one continuous transcript).
//! Dropping the value ends the thread after it wrote everything that was sent.

use std::fs::OpenOptions;
use std::io::Write;
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;

pub struct Com1Live {
    sender: Option<Sender<u8>>,
    writer: Option<JoinHandle<std::io::Result<()>>>,
}

impl Com1Live {
    /// Creates `path` (an existing file is refused) and starts the writer.
    pub fn create(path: &str) -> Result<Self, String> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|error| format!("{path}: {error}"))?;
        let (sender, receiver) = channel::<u8>();
        let writer = std::thread::spawn(move || -> std::io::Result<()> {
            let mut batch = Vec::with_capacity(4096);
            while let Ok(byte) = receiver.recv() {
                batch.push(byte);
                while batch.len() < 4096 {
                    match receiver.try_recv() {
                        Ok(byte) => batch.push(byte),
                        Err(_) => break,
                    }
                }
                if let Err(error) = file.write_all(&batch) {
                    // Said once; the transcript of the run goes on without this file (the sender
                    // outlives the thread: its sends are simply not read any more).
                    use std::io::Write as _;
                    let _ = writeln!(std::io::stderr(), "--com1-live: {error}");
                    return Err(error);
                }
                batch.clear();
            }
            file.flush()
        });
        Ok(Self {
            sender: Some(sender),
            writer: Some(writer),
        })
    }

    /// The observer to give each new board (`LoadedFirmwareBoard::set_com1_observer`).
    pub fn observer(&self) -> impl FnMut(u8) + Send + 'static {
        let sender = self.sender.clone().expect("the sender lives until drop");
        move |byte| {
            let _ = sender.send(byte);
        }
    }
}

impl Drop for Com1Live {
    fn drop(&mut self) {
        // Every clone of the sender must be gone for the thread to end: the boards (and their
        // observers) are dropped before the diagnostics that own this value.
        self.sender = None;
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_reach_the_file_in_order_and_an_existing_file_is_refused() {
        let path = std::env::temp_dir().join(format!("od-com1-live-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let name = path.to_str().unwrap();
        let live = Com1Live::create(name).unwrap();
        assert!(Com1Live::create(name).is_err());
        let mut first = live.observer();
        let mut second = live.observer();
        for byte in b"hello " {
            first(*byte);
        }
        for byte in b"world" {
            second(*byte);
        }
        drop(first);
        drop(second);
        drop(live);
        assert_eq!(std::fs::read(&path).unwrap(), b"hello world");
        std::fs::remove_file(&path).unwrap();
    }
}
