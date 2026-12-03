//! Owner-thread machine preparation for the product session ABI.
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

use od_machine::{
    FirmwareBoardConfig, FirmwareBoardError, FirmwareUnifiedExecutor, FirmwareUnifiedQuantum,
    FirmwareUnifiedStop, NvmeAttachError, NvmeConfig, load_firmware_image,
};

use crate::tools_media_abi_v1::MediaTransfer;

#[derive(Debug)]
pub(crate) enum CreateError {
    InvalidToolsSize,
    Board(FirmwareBoardError),
    Attach(NvmeAttachError),
    Worker,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum RunError {
    InvalidBudget,
    WorkerUnavailable,
}

enum Command {
    Run(u64, SyncSender<FirmwareUnifiedQuantum>),
    Destroy,
}

type SetupResult =
    Result<(FirmwareUnifiedStop, Option<MediaTransfer>), (CreateError, Option<MediaTransfer>)>;

/// The machine and executor never leave their owner thread. This is not yet a session registry.
pub(crate) struct Worker {
    commands: SyncSender<Command>,
    stop: FirmwareUnifiedStop,
    pending_media: Option<MediaTransfer>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub(crate) fn create(
        firmware: Vec<u8>,
        ram_bytes: u64,
        rtc_base_unix_seconds: u64,
        media: Option<MediaTransfer>,
    ) -> Result<Self, CreateError> {
        if let Some(media) = &media {
            let len = media.byte_len();
            if !(1024 * 1024..=128 * 1024 * 1024).contains(&len) || len % 512 != 0 {
                return Err(CreateError::InvalidToolsSize);
            }
        }
        let (commands, command_rx) = mpsc::sync_channel(0);
        let (ready_tx, ready_rx) = mpsc::sync_channel(0);
        #[cfg(test)]
        let gate = tests::take_gate();
        #[cfg(test)]
        let poll_gate = tests::take_poll_gate();
        #[cfg(feature = "s11-27-stop-fixture")]
        let fixture_poll_gate = stop_fixture::take();
        let thread = thread::Builder::new()
            .name("od-product-session".into())
            .spawn(move || {
                owner(
                    firmware,
                    ram_bytes,
                    rtc_base_unix_seconds,
                    media,
                    ready_tx,
                    command_rx,
                    #[cfg(test)]
                    gate,
                    #[cfg(test)]
                    poll_gate,
                    #[cfg(feature = "s11-27-stop-fixture")]
                    fixture_poll_gate,
                )
            })
            .map_err(|_| CreateError::Worker)?;
        match ready_rx.recv() {
            Ok(Ok((stop, pending_media))) => Ok(Self {
                commands,
                stop,
                pending_media,
                thread: Some(thread),
            }),
            Ok(Err((error, media))) => {
                thread.join().expect("product worker panicked during setup");
                drop(media);
                Err(error)
            }
            Err(_) => {
                thread.join().expect("product worker panicked during setup");
                // An owner that vanished without reporting setup violates the commit
                // protocol. It may already own an attached snapshot, so this must not
                // be returned as a recoverable refusal to the caller.
                panic!("product worker exited without reporting setup");
            }
        }
    }

    pub(crate) fn take_pending_media(&mut self) -> Option<MediaTransfer> {
        self.pending_media.take()
    }

    pub(crate) fn request_stop(&self) {
        self.stop.request();
    }

    pub(crate) fn stop_handle(&self) -> FirmwareUnifiedStop {
        self.stop.clone()
    }

    pub(crate) fn run(&self, budget: u64) -> Result<FirmwareUnifiedQuantum, RunError> {
        if !(1..=65_536).contains(&budget) {
            return Err(RunError::InvalidBudget);
        }
        let (tx, rx) = mpsc::sync_channel(0);
        self.commands
            .send(Command::Run(budget, tx))
            .map_err(|_| RunError::WorkerUnavailable)?;
        rx.recv().map_err(|_| RunError::WorkerUnavailable)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Destroy);
        if let Some(thread) = self.thread.take() {
            thread.join().expect("product worker panicked");
        }
    }
}

fn owner(
    firmware: Vec<u8>,
    ram_bytes: u64,
    rtc: u64,
    media: Option<MediaTransfer>,
    ready: SyncSender<SetupResult>,
    commands: Receiver<Command>,
    #[cfg(test)] gate: Option<tests::OwnerGate>,
    #[cfg(test)] poll_gate: Option<tests::OwnerGate>,
    #[cfg(feature = "s11-27-stop-fixture")] fixture_poll_gate: Option<stop_fixture::OwnerGate>,
) {
    #[cfg(feature = "s11-27-stop-fixture")]
    if let Some(gate) = fixture_poll_gate {
        let mut calls = 0;
        od_machine::set_stop_poll_observer_for_test(Some(Box::new(move || {
            calls += 1;
            if calls == 3 {
                gate.enter();
            }
        })));
    }
    #[cfg(test)]
    if let Some(gate) = poll_gate {
        let mut calls = 0;
        od_machine::set_stop_poll_observer_for_test(Some(Box::new(move || {
            calls += 1;
            if calls == 3 {
                gate.enter();
            }
        })));
    }
    let tools_nvme_empty = media.as_ref().map(|media| {
        let mut identity = NvmeConfig::default();
        identity.namespace_sectors = media.byte_len() / 512;
        identity.serial[0] = b'T';
        identity.namespace_uuid[0] ^= 1;
        identity.subsystem_uuid[0] ^= 1;
        identity
    });
    let config = FirmwareBoardConfig {
        ram_bytes,
        rtc_base_unix_seconds: Some(rtc),
        nvme_pci: tools_nvme_empty.is_some(),
        tools_nvme_empty,
        pci_ecam: true,
        acpi_pm: true,
        acpi_tables: true,
        linux_profile: true,
        ..FirmwareBoardConfig::default()
    };
    let board = match load_firmware_image(&firmware, &config) {
        Ok(board) => board,
        Err(error) => {
            let _ = ready.send(Err((CreateError::Board(error), media)));
            return;
        }
    };
    let executor = FirmwareUnifiedExecutor::new(board);
    let mut executor = match executor {
        Ok(executor) => executor,
        Err(error) => {
            let _ = ready.send(Err((CreateError::Board(error), media)));
            return;
        }
    };
    let pending_media = if let Some(media) = media {
        let handle = executor
            .board()
            .tools_nvme()
            .expect("configured tools endpoint");
        match media.try_attach_deferred(&handle) {
            Ok(media) => Some(media),
            Err((error, media)) => {
                drop(handle);
                drop(executor);
                let _ = ready.send(Err((CreateError::Attach(error), Some(media))));
                return;
            }
        }
    } else {
        None
    };
    // Attachment sealed ownership. The receipt retains the media reservation until
    // session publication; losing it is fatal, never a recoverable refusal.
    ready
        .send(Ok((executor.stop_handle(), pending_media)))
        .expect("product worker lost its creator after media commit");
    while let Ok(command) = commands.recv() {
        match command {
            Command::Run(budget, reply) => {
                #[cfg(test)]
                if let Some(gate) = &gate {
                    gate.enter();
                }
                let _ = reply.send(executor.run_quantum(budget));
            }
            Command::Destroy => break,
        }
    }
}

// Private bridge for the separately linked Swift host fixture, never in a normal staticlib.
#[cfg(feature = "s11-27-stop-fixture")]
mod stop_fixture {
    use std::{
        cell::RefCell,
        sync::{Mutex, mpsc},
        time::Duration,
    };
    pub(super) struct OwnerGate(mpsc::Sender<()>, mpsc::Receiver<()>);
    impl OwnerGate {
        pub(super) fn enter(&self) {
            let _ = self.0.send(());
            let _ = self.1.recv();
        }
    }
    thread_local! { static NEXT: RefCell<Option<OwnerGate>> = const { RefCell::new(None) }; }
    static GATE: Mutex<Option<(mpsc::Receiver<()>, mpsc::Sender<()>)>> = Mutex::new(None);
    pub(super) fn take() -> Option<OwnerGate> {
        NEXT.with(|slot| slot.borrow_mut().take())
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn od_s11_27_fixture_install() -> u32 {
        let mut state = GATE.lock().unwrap();
        if state.is_some() {
            return 1;
        }
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        NEXT.with(|slot| *slot.borrow_mut() = Some(OwnerGate(entered_tx, release_rx)));
        *state = Some((entered_rx, release_tx));
        0
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn od_s11_27_fixture_wait() -> u32 {
        let state = GATE.lock().unwrap();
        match state.as_ref() {
            Some((entered, _)) if entered.recv_timeout(Duration::from_secs(10)).is_ok() => 0,
            _ => 1,
        }
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn od_s11_27_fixture_release() {
        if let Some((_, release)) = GATE.lock().unwrap().take() {
            let _ = release.send(());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use od_machine::{FirmwareRunReport, PagedProbeExit};
    use std::cell::RefCell;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

    thread_local! { static NEXT_GATE: RefCell<Option<OwnerGate>> = const { RefCell::new(None) }; }
    thread_local! { static NEXT_POLL_GATE: RefCell<Option<OwnerGate>> = const { RefCell::new(None) }; }
    pub(crate) struct OwnerGate {
        accepted: mpsc::Sender<()>,
        release: Receiver<()>,
        count: Arc<AtomicUsize>,
    }
    impl OwnerGate {
        pub(super) fn enter(&self) {
            self.count.fetch_add(1, Ordering::SeqCst);
            let _ = self.accepted.send(());
            let _ = self.release.recv();
        }
    }
    pub(crate) struct RunGate {
        accepted: Receiver<()>,
        release: Option<mpsc::Sender<()>>,
        pub(crate) count: Arc<AtomicUsize>,
    }
    impl RunGate {
        pub(crate) fn install() -> Self {
            Self::install_inner(false)
        }
        pub(crate) fn install_poll() -> Self {
            Self::install_inner(true)
        }
        fn install_inner(poll: bool) -> Self {
            let (accepted_tx, accepted) = mpsc::channel();
            let (release, release_rx) = mpsc::channel();
            let count = Arc::new(AtomicUsize::new(0));
            let slot = if poll { &NEXT_POLL_GATE } else { &NEXT_GATE };
            slot.with(|slot| {
                assert!(
                    slot.borrow_mut()
                        .replace(OwnerGate {
                            accepted: accepted_tx,
                            release: release_rx,
                            count: count.clone(),
                        })
                        .is_none()
                )
            });
            Self {
                accepted,
                release: Some(release),
                count,
            }
        }
        pub(crate) fn wait(&self) {
            self.accepted
                .recv_timeout(Duration::from_secs(10))
                .expect("owner did not accept Run");
        }
        pub(crate) fn release(&mut self) {
            self.release.take();
        }
    }
    impl Drop for RunGate {
        fn drop(&mut self) {
            self.release();
            NEXT_GATE.with(|slot| {
                slot.borrow_mut().take();
            });
            NEXT_POLL_GATE.with(|slot| {
                slot.borrow_mut().take();
            });
        }
    }
    pub(super) fn take_gate() -> Option<OwnerGate> {
        NEXT_GATE.with(|slot| slot.borrow_mut().take())
    }

    pub(super) fn take_poll_gate() -> Option<OwnerGate> {
        NEXT_POLL_GATE.with(|slot| slot.borrow_mut().take())
    }

    pub(crate) fn image() -> Vec<u8> {
        image_with_code(&[0x90, 0xf4])
    }

    pub(crate) fn image_with_code(code: &[u8]) -> Vec<u8> {
        let mut image = vec![0u8; 4 * 1024 * 1024];
        image[..8].copy_from_slice(b"ODFWIMG1");
        image[8..12].copy_from_slice(&1u32.to_le_bytes());
        image[12..16].copy_from_slice(&64u32.to_le_bytes());
        image[16..24].copy_from_slice(&(4 * 1024 * 1024u64).to_le_bytes());
        image[24..32].copy_from_slice(&0x20_0000u64.to_le_bytes());
        image[32..40].copy_from_slice(&64u64.to_le_bytes());
        image[40..42].copy_from_slice(&1u16.to_le_bytes());
        image[42..44].copy_from_slice(&17u16.to_le_bytes());
        image[64..64 + code.len()].copy_from_slice(code);
        let mut crc = !0u32;
        for &byte in &image {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
            }
        }
        image[48..52].copy_from_slice(&(!crc).to_le_bytes());
        image
    }

    #[test]
    fn worker_executes_only_on_command_and_preserves_state() {
        let worker = Worker::create(image(), 128 * 1024 * 1024, 0, None).unwrap();
        assert!(matches!(
            worker.run(1),
            Ok(FirmwareUnifiedQuantum::Run(FirmwareRunReport {
                exit: PagedProbeExit::BudgetExhausted,
                retired: 1,
                ..
            }))
        ));
        assert!(matches!(
            worker.run(1),
            Ok(FirmwareUnifiedQuantum::Run(FirmwareRunReport {
                exit: PagedProbeExit::Halted,
                ..
            }))
        ));
        drop(worker);
        let worker = Worker::create(image(), 128 * 1024 * 1024, 0, None).unwrap();
        assert!(matches!(worker.run(1), Ok(FirmwareUnifiedQuantum::Run(_))));
        worker.request_stop();
        assert!(matches!(
            worker.run(1),
            Ok(FirmwareUnifiedQuantum::HostStopped {
                retired: 0,
                virtual_ns: 1
            })
        ));
        drop(worker);
        let worker = Worker::create(image(), 128 * 1024 * 1024, 0, None).unwrap();
        worker.request_stop();
        assert!(matches!(
            worker.run(1),
            Ok(FirmwareUnifiedQuantum::HostStopped {
                retired: 0,
                virtual_ns: 0
            })
        ));
    }
}
