//! C ABI for one display session over `od-machine` (S10-04).
//!
//! Contract: `docs/specs/DISPLAY_HOST_ABI_V1.md`; declarations:
//! `include/open_desktop/display_abi_v1.h`. This is the first production use of
//! `od-machine` from `od-host`.
//!
//! A handle is an opaque, never-reused identifier registered in a process-wide
//! table; it is not a dereferenceable pointer. Every call resolves the handle
//! through that table, so a stale, forged or already destroyed handle yields
//! `INVALID_HANDLE` instead of undefined behavior. Handle use is still a
//! single-caller protocol: overlapping calls on one handle are detected and
//! answered with `BUSY`.

use crate::agent_abi_v1::{
    OdAgentChannel, invalidate_session_agent_channels, register_session_agent_channel,
};
use od_machine::{
    AccessWidth, AgentChannel, CursorReadError, DISPLAY_FORMAT_BGRX8888, DISPLAY_FRAMEBUFFER_BASE,
    DISPLAY_FRAMEBUFFER_BYTES, DISPLAY_REGISTERS_BASE, DISPLAY_REGISTERS_BYTES,
    DISPLAY_SECOND_FRAMEBUFFER_BASE, DisplayDevice, DisplayHandle, DisplayReadError,
    GuestPhysicalAddress, GuestPhysicalRange, LoadedStage10DisplayProbe, MachineBus,
    MachineMemoryMap, MemoryRegionKind, MemoryRegionSpec, MmioBinding, RamLimits,
    Stage10ProbeOutcome, load_stage10_display_probe, load_stage10_display_probe_with_agent_channel,
    load_stage10_display_probe_with_second_screen,
};
use std::cell::UnsafeCell;
use std::collections::BTreeMap;
use std::mem::{align_of, size_of};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

pub(crate) const ABI_VERSION: u32 = 0x0001_0000;
/// Identifier of the cursor extension (S10-14): the structs and functions added
/// after v1. Existing v1 symbols keep `ABI_VERSION`.
const ABI_VERSION_V2: u32 = 0x0002_0000;

const STATUS_OK: u32 = 0;
pub(crate) const STATUS_INVALID_ARGUMENT: u32 = 1;
pub(crate) const STATUS_ABI_MISMATCH: u32 = 2;
const STATUS_UNSUPPORTED_PROFILE: u32 = 3;
const STATUS_INVALID_HANDLE: u32 = 4;
const STATUS_BUSY: u32 = 5;
const STATUS_NO_ACTIVE_MODE: u32 = 6;
const STATUS_NO_FRAME: u32 = 7;
pub(crate) const STATUS_BUFFER_LENGTH: u32 = 8;
const STATUS_MODE_CHANGED: u32 = 9;
pub(crate) const STATUS_MEMORY_ERROR: u32 = 10;
pub(crate) const STATUS_INTERNAL_ERROR: u32 = 11;
const STATUS_NO_CURSOR_SHAPE: u32 = 12;
const STATUS_CURSOR_BUFFER_LENGTH: u32 = 13;
const STATUS_NO_SUCH_SCREEN: u32 = 14;
const STATUS_NO_AGENT_CHANNEL: u32 = 15;

const CURSOR_FLAG_ENABLED: u32 = 1;
const CURSOR_FLAG_HAS_SHAPE: u32 = 2;

const PROFILE_TEST_PATTERN: u32 = 1;
/// The guest probe of S10-08: own x86-64 code on the firmware board draws `bars` 64 x 48
/// through the registers and the framebuffer memory of the device.
const PROFILE_STAGE10_PROBE: u32 = 2;
/// Test-only: two screens, screen 0 bars and screen 1 checker (DISPLAY_DEVICE.md 16.2,
/// DISPLAY_HOST_ABI_V1.md rule 0 and section 10).
const PROFILE_TWO_SCREENS_TEST: u32 = 4;
/// Test-only S11-22 session with the Stage 10 probe image and an attached COM2 channel.
const PROFILE_STAGE11_AGENT_SESSION_TEST: u32 = 8;
/// Test-only S11-23 profile with the real HELLO/CAPABILITIES guest fixture and COM2.
const PROFILE_STAGE11_AGENT_PROBE_TEST: u32 = 32;
/// Test-only S10-15: the existing freestanding probe programs both screens.
const PROFILE_STAGE10_TWO_SCREEN_PROBE_TEST: u32 = 16;
const MODE_FLAG_DISABLED: u32 = 4;
/// Screen 1 of profile 4: `checker`, seed 0x204080, as in `tools/build/display_pattern.py` and
/// `tests/fixtures/guest/stage10/checker_80x60_seed0x204080.raw` (stride 320, 19 200 bytes).
const SECOND_SCREEN_TEST_WIDTH: u32 = 80;
const SECOND_SCREEN_TEST_HEIGHT: u32 = 60;
const CHECKER_CELL: u32 = 8;
/// The non-black checker color as (B, G, R): `0xFF ^ (seed >> 16 & 0xFF)`, `0xFF ^ (seed >> 8 & 0xFF)`,
/// `0xFF ^ (seed & 0xFF)` for seed 0x204080 (R = 0x7F, G = 0xBF, B = 0xDF).
const CHECKER_LIGHT_BGR: [u8; 3] = [0xDF, 0xBF, 0x7F];

/// Port of the `checker` pattern of `tools/build/display_pattern.py`: BGRX bytes of pixel (x, y).
fn checker_pixel(x: u32, y: u32) -> [u8; 4] {
    if (x / CHECKER_CELL + y / CHECKER_CELL) & 1 == 0 {
        [0, 0, 0, 0]
    } else {
        let [b, g, r] = CHECKER_LIGHT_BGR;
        [b, g, r, 0]
    }
}

/// Mode and pattern programmed by profile 1 at create: `bars`, seed 0, as in
/// `tools/build/display_pattern.py` and
/// `tests/fixtures/guest/stage10/bars_64x48_seed0.raw`.
const TEST_PATTERN_WIDTH: u32 = 64;
const TEST_PATTERN_HEIGHT: u32 = 48;
/// Bar colors as (B, G, R), left to right (white, yellow, cyan, green,
/// magenta, red, blue, black).
const BARS_BGR: [[u8; 3]; 8] = [
    [0xFF, 0xFF, 0xFF],
    [0x00, 0xFF, 0xFF],
    [0xFF, 0xFF, 0x00],
    [0x00, 0xFF, 0x00],
    [0xFF, 0x00, 0xFF],
    [0x00, 0x00, 0xFF],
    [0xFF, 0x00, 0x00],
    [0x00, 0x00, 0x00],
];

const STEP_NOTHING_TO_EXECUTE: u32 = 1;
const STEP_BUDGET_EXHAUSTED: u32 = 2;
const STEP_HALTED: u32 = 3;
const STEP_FAILED: u32 = 4;

/// Profile 2 image: `tools/build/build_stage10_display_probe.py --width 64 --height 48 --seed 0`,
/// manifest next to it. The reference frame is `bars_64x48_seed0.raw`.
const STAGE10_PROBE_IMAGE: &[u8] =
    include_bytes!("../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0.img");
const STAGE10_TWO_SCREEN_PROBE_IMAGE: &[u8] = include_bytes!(
    "../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_two_screen.img"
);
/// Same display probe, declaring the merged v1.19 COM2 handoff minor for the opt-in channel session.
const STAGE11_AGENT_PROBE_IMAGE: &[u8] = include_bytes!(
    "../../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_handoff_minor_19.img"
);
/// S11-23 real guest PIO probe in an ODFWIMG1 wrapper declaring handoff v1.17.
const STAGE11_AGENT_PROBE_TEST_IMAGE: &[u8] =
    include_bytes!("../../../tests/fixtures/guest/stage11/agent_pio_probe/agent_pio_probe.img");

pub(crate) const MODE_FLAG_ACTIVE: u32 = 1;
pub(crate) const MODE_FLAG_HAS_FRAME: u32 = 2;

/// Opaque type behind `od_display_session *`; never dereferenced.
#[repr(C)]
pub struct OdDisplaySession {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdDisplaySessionConfig {
    pub abi_version: u32,
    pub struct_size: u32,
    pub profile: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdDisplayMode {
    pub abi_version: u32,
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
    pub flags: u32,
    pub reserved: u32,
    pub generation: u64,
    pub mode_change_count: u64,
}

/// Mode and counters of one screen (DISPLAY_DEVICE.md 16.10). 48 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdDisplayScreenMode {
    pub abi_version: u32,
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
    /// `MODE_FLAG_ACTIVE`, `MODE_FLAG_HAS_FRAME`, `MODE_FLAG_DISABLED`.
    pub flags: u32,
    pub reserved: u32,
    pub generation: u64,
    pub mode_change_count: u64,
}

const _: () = assert!(size_of::<OdDisplayScreenMode>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdDisplayFrameInfo {
    pub abi_version: u32,
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
    pub reserved0: u32,
    pub reserved1: u32,
    pub generation: u64,
    pub mode_change_count: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdDisplayStepReport {
    pub abi_version: u32,
    pub struct_size: u32,
    pub outcome: u32,
    pub reserved: u32,
    pub instructions_executed: u64,
}

/// Test-only evidence captured by the S11-23 freestanding COM2 fixture.
///
/// This is deliberately not part of `display_abi_v1.h`: only the VMHost test
/// fixture imports the private declaration in `VMHostABI.h`. The data is a
/// read-only snapshot of bytes the profile-32 guest already wrote to its own
/// RAM; it does not expose arbitrary guest memory or exist for another profile.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct OdStage11AgentProbeSnapshot {
    pub evidence_flags: u32,
    pub capabilities_selected_version: u16,
    pub capabilities_reserved: u16,
    pub capabilities_enabled_bits: u32,
    pub capabilities_max_payload: u32,
    pub capabilities_time_sync_period_s: u32,
    pub time_sync_reason: u32,
    pub time_sync_reserved: u32,
    pub time_sync_ack_status: u32,
    pub time_sync_ack_reserved: u32,
    pub shutdown_timeout_ms: u32,
    pub capabilities_host_session_id: u64,
    pub time_sync_utc_ns: i64,
    pub time_sync_mono_ns: u64,
    pub time_sync_ack_offset_ns: i64,
}

const _: () = assert!(size_of::<OdStage11AgentProbeSnapshot>() == 72);

/// Cursor state (ABI v2, DISPLAY_DEVICE.md 15.10): one read of the device's
/// cursor view. Without a published shape, `shape_seq`, `width`, `height`,
/// `format`, `hot_x` and `hot_y` are zero and `HAS_SHAPE` is clear.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdDisplayCursorState {
    pub abi_version: u32,
    pub struct_size: u32,
    pub cursor_seq: u64,
    pub shape_seq: u64,
    pub flags: u32,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub pos_x: u32,
    pub pos_y: u32,
    pub reserved0: u32,
    pub reserved1: u32,
}

const _: () = {
    use std::mem::offset_of;
    // Size, alignment and field offsets are checked against the numbers in
    // include/open_desktop/display_abi_v1.h. Status codes, profiles, flags and
    // outcomes below are duplicated by hand and are not compared automatically.
    assert!(size_of::<OdDisplaySessionConfig>() == 16);
    assert!(align_of::<OdDisplaySessionConfig>() == 4);
    assert!(offset_of!(OdDisplaySessionConfig, abi_version) == 0);
    assert!(offset_of!(OdDisplaySessionConfig, struct_size) == 4);
    assert!(offset_of!(OdDisplaySessionConfig, profile) == 8);
    assert!(offset_of!(OdDisplaySessionConfig, reserved) == 12);

    assert!(size_of::<OdDisplayMode>() == 48);
    assert!(align_of::<OdDisplayMode>() == 8);
    assert!(offset_of!(OdDisplayMode, abi_version) == 0);
    assert!(offset_of!(OdDisplayMode, struct_size) == 4);
    assert!(offset_of!(OdDisplayMode, width) == 8);
    assert!(offset_of!(OdDisplayMode, height) == 12);
    assert!(offset_of!(OdDisplayMode, stride) == 16);
    assert!(offset_of!(OdDisplayMode, format) == 20);
    assert!(offset_of!(OdDisplayMode, flags) == 24);
    assert!(offset_of!(OdDisplayMode, reserved) == 28);
    assert!(offset_of!(OdDisplayMode, generation) == 32);
    assert!(offset_of!(OdDisplayMode, mode_change_count) == 40);

    assert!(size_of::<OdDisplayFrameInfo>() == 48);
    assert!(align_of::<OdDisplayFrameInfo>() == 8);
    assert!(offset_of!(OdDisplayFrameInfo, abi_version) == 0);
    assert!(offset_of!(OdDisplayFrameInfo, struct_size) == 4);
    assert!(offset_of!(OdDisplayFrameInfo, width) == 8);
    assert!(offset_of!(OdDisplayFrameInfo, height) == 12);
    assert!(offset_of!(OdDisplayFrameInfo, stride) == 16);
    assert!(offset_of!(OdDisplayFrameInfo, format) == 20);
    assert!(offset_of!(OdDisplayFrameInfo, reserved0) == 24);
    assert!(offset_of!(OdDisplayFrameInfo, reserved1) == 28);
    assert!(offset_of!(OdDisplayFrameInfo, generation) == 32);
    assert!(offset_of!(OdDisplayFrameInfo, mode_change_count) == 40);

    assert!(size_of::<OdDisplayStepReport>() == 24);
    assert!(align_of::<OdDisplayStepReport>() == 8);
    assert!(offset_of!(OdDisplayStepReport, abi_version) == 0);
    assert!(offset_of!(OdDisplayStepReport, struct_size) == 4);
    assert!(offset_of!(OdDisplayStepReport, outcome) == 8);
    assert!(offset_of!(OdDisplayStepReport, reserved) == 12);
    assert!(offset_of!(OdDisplayStepReport, instructions_executed) == 16);

    assert!(size_of::<OdDisplayCursorState>() == 64);
    assert!(align_of::<OdDisplayCursorState>() == 8);
    assert!(offset_of!(OdDisplayCursorState, abi_version) == 0);
    assert!(offset_of!(OdDisplayCursorState, struct_size) == 4);
    assert!(offset_of!(OdDisplayCursorState, cursor_seq) == 8);
    assert!(offset_of!(OdDisplayCursorState, shape_seq) == 16);
    assert!(offset_of!(OdDisplayCursorState, flags) == 24);
    assert!(offset_of!(OdDisplayCursorState, width) == 28);
    assert!(offset_of!(OdDisplayCursorState, height) == 32);
    assert!(offset_of!(OdDisplayCursorState, format) == 36);
    assert!(offset_of!(OdDisplayCursorState, hot_x) == 40);
    assert!(offset_of!(OdDisplayCursorState, hot_y) == 44);
    assert!(offset_of!(OdDisplayCursorState, pos_x) == 48);
    assert!(offset_of!(OdDisplayCursorState, pos_y) == 52);
    assert!(offset_of!(OdDisplayCursorState, reserved0) == 56);
    assert!(offset_of!(OdDisplayCursorState, reserved1) == 60);
};

/// What runs behind a handle.
enum Machine {
    /// Profiles 1 and 4: a display device on a bare `MachineBus`, no guest code.
    Bare(MachineBus),
    /// Profile 2: the Stage 10 guest probe on the firmware board (S10-08).
    Probe(Box<LoadedStage10DisplayProbe>),
}

impl Machine {
    fn bus(&self) -> &MachineBus {
        match self {
            Machine::Bare(bus) => bus,
            Machine::Probe(probe) => probe.bus(),
        }
    }

    /// The writable bus of a bare machine. The probe machine has none: its memory is written
    /// only by the guest, so the host cannot store into it by accident.
    fn bare_bus_mut(&mut self) -> Option<&mut MachineBus> {
        match self {
            Machine::Bare(bus) => Some(bus),
            Machine::Probe(_) => None,
        }
    }

    /// Mutable access is needed because the bus models device reads as mutable.
    /// It remains private to the bounded profile-32 fixture snapshot below.
    fn stage11_probe_bus_mut(&mut self) -> &mut MachineBus {
        match self {
            Machine::Bare(bus) => bus,
            Machine::Probe(probe) => probe.bus_mut(),
        }
    }

    #[cfg(test)]
    fn bus_mut_for_test(&mut self) -> &mut MachineBus {
        self.stage11_probe_bus_mut()
    }

    fn agent_channel(&self) -> Option<AgentChannel> {
        match self {
            Machine::Bare(_) => None,
            Machine::Probe(probe) => probe.agent_channel(),
        }
    }
}

/// Machine behind one handle: a display device and the bus that owns it.
struct Session {
    /// Selects the stepping rule (`od_display_session_step`).
    profile: u32,
    machine: Machine,
    display: DisplayHandle,
}

struct Entry {
    /// Held for the duration of every call; exclusive access to `session`.
    busy: AtomicBool,
    /// Set by destroy while `busy` is held; later callers see INVALID_HANDLE.
    dead: AtomicBool,
    /// Set after a caught panic; only destroy is still accepted.
    failed: AtomicBool,
    session: UnsafeCell<Session>,
}

// SAFETY: `session` is only accessed while `busy` is held (acquire/release), so
// accesses are serialized and ordered across threads. `Session` contains only
// `DisplayDevice` (state behind `Arc<Mutex<_>>`), `DisplayHandle` and the
// `MachineBus` that owns that device: plain owned data without thread-local
// state or `Rc`. It may therefore be moved to and dropped on any thread. The same holds for
// the profile-2 `LoadedStage10DisplayProbe` (a firmware board); a test in `od-machine` pins
// that it is `Send`.
unsafe impl Send for Entry {}
// SAFETY: see `Send`; shared references only reach the atomics and, through
// `Guard`, the `UnsafeCell` under the `busy` flag.
unsafe impl Sync for Entry {}

struct Guard<'a>(&'a Entry);

impl Entry {
    fn enter(&self) -> Option<Guard<'_>> {
        self.busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| Guard(self))
    }
}

impl Guard<'_> {
    fn session(&mut self) -> &mut Session {
        // SAFETY: `busy` is held by this guard, so no other reference exists.
        unsafe { &mut *self.0.session.get() }
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

struct Registry {
    /// Identifiers are never reused; zero is never issued (NULL).
    next_id: usize,
    entries: BTreeMap<usize, Arc<Entry>>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    next_id: 1,
    entries: BTreeMap::new(),
});

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(PoisonError::into_inner)
}

fn handle_to_id(handle: *mut OdDisplaySession) -> usize {
    handle.addr()
}

fn id_to_handle(id: usize) -> *mut OdDisplaySession {
    std::ptr::without_provenance_mut(id)
}

fn allocate_display_id(registry: &mut Registry) -> Option<usize> {
    let id = registry.next_id;
    // Keep opaque display IDs below the tagged input-owner token range.
    if id as u64 >= crate::firmware_input_owner::INPUT_TOKEN_DOMAIN {
        return None;
    }
    registry.next_id = id.checked_add(1)?;
    Some(id)
}

fn lookup(handle: *mut OdDisplaySession) -> Option<Arc<Entry>> {
    registry().entries.get(&handle_to_id(handle)).cloned()
}

fn range(start: u64, len: u64) -> Option<GuestPhysicalRange> {
    GuestPhysicalRange::new(GuestPhysicalAddress::new(start), len).ok()
}

/// Read the fixed S11-23 fixture evidence area without opening a general RAM
/// inspection API. The caller has already checked the profile before using it.
fn stage11_probe_read_u32(session: &mut Session, address: u64) -> Option<u32> {
    let mut value = 0u32;
    for index in 0..4 {
        let byte = session
            .machine
            .stage11_probe_bus_mut()
            .read_physical(
                GuestPhysicalAddress::new(address + index),
                AccessWidth::Byte,
            )
            .ok()? as u8;
        value |= u32::from(byte) << (index * 8);
    }
    Some(value)
}

fn stage11_probe_read_u64(session: &mut Session, address: u64) -> Option<u64> {
    let mut value = 0u64;
    for index in 0..8 {
        let byte = session
            .machine
            .stage11_probe_bus_mut()
            .read_physical(
                GuestPhysicalAddress::new(address + index),
                AccessWidth::Byte,
            )
            .ok()? as u8;
        value |= u64::from(byte) << (index * 8);
    }
    Some(value)
}

/// Profile 1: a small RAM region, the display registers and the framebuffer
/// region; no guest code. The built-in `bars` frame is drawn at create.
fn build_test_pattern_session() -> Option<Session> {
    const RAM_BYTES: u64 = 0x1_0000;
    let (device, display) = DisplayDevice::new_with_handle();
    let map = MachineMemoryMap::new(
        36,
        vec![
            MemoryRegionSpec::new(range(0, RAM_BYTES)?, MemoryRegionKind::Ram),
            MemoryRegionSpec::new(
                range(DISPLAY_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES)?,
                MemoryRegionKind::Framebuffer,
            ),
            MemoryRegionSpec::new(
                range(DISPLAY_REGISTERS_BASE, DISPLAY_REGISTERS_BYTES)?,
                MemoryRegionKind::Mmio,
            ),
        ],
    )
    .ok()?;
    let bus = MachineBus::new(
        map,
        RamLimits::new(RAM_BYTES),
        vec![Box::new(device)],
        vec![MmioBinding {
            region_start: GuestPhysicalAddress::new(DISPLAY_REGISTERS_BASE),
            device_index: 0,
        }],
        vec![],
    )
    .ok()?;
    let mut session = Session {
        profile: PROFILE_TEST_PATTERN,
        machine: Machine::Bare(bus),
        display,
    };
    program_test_pattern(&mut session)?;
    Some(session)
}

/// Does what a guest would: programs the mode through the registers, stores
/// the pixels into framebuffer memory and rings the `FRAME_GENERATION`
/// doorbell. Nothing bypasses the device.
fn program_test_pattern(session: &mut Session) -> Option<()> {
    const WIDTH: u64 = DISPLAY_REGISTERS_BASE + 0x040;
    const HEIGHT: u64 = DISPLAY_REGISTERS_BASE + 0x044;
    const FORMAT: u64 = DISPLAY_REGISTERS_BASE + 0x048;
    const MODE_COMMIT: u64 = DISPLAY_REGISTERS_BASE + 0x04C;
    const FRAME_GENERATION: u64 = DISPLAY_REGISTERS_BASE + 0x080;
    let bus = session.machine.bare_bus_mut()?;
    let mut store = |address: u64, value: u32| {
        bus.write_physical(
            GuestPhysicalAddress::new(address),
            AccessWidth::Dword,
            u64::from(value),
            |_| {},
        )
        .ok()
    };
    store(WIDTH, TEST_PATTERN_WIDTH)?;
    store(HEIGHT, TEST_PATTERN_HEIGHT)?;
    store(FORMAT, DISPLAY_FORMAT_BGRX8888)?;
    store(MODE_COMMIT, 1)?;
    let bar_count = BARS_BGR.len() as u32;
    for y in 0..TEST_PATTERN_HEIGHT {
        for x in 0..TEST_PATTERN_WIDTH {
            let [b, g, r] = BARS_BGR[(x * bar_count / TEST_PATTERN_WIDTH) as usize];
            let offset = u64::from(y * TEST_PATTERN_WIDTH * 4 + x * 4);
            store(
                DISPLAY_FRAMEBUFFER_BASE + offset,
                u32::from_le_bytes([b, g, r, 0]),
            )?;
        }
    }
    store(FRAME_GENERATION, 1)?;
    let mode = session.display.current_mode();
    (mode.width == TEST_PATTERN_WIDTH
        && mode.height == TEST_PATTERN_HEIGHT
        && session.display.has_current_frame())
    .then_some(())
}

/// Profile 2: the probe image on the firmware board. Nothing is programmed here: the display
/// has no mode and no frame until the guest runs (`od_display_session_step`).
fn build_stage10_probe_session() -> Option<Session> {
    let probe = load_stage10_display_probe(STAGE10_PROBE_IMAGE).ok()?;
    let display = probe.display();
    Some(Session {
        profile: PROFILE_STAGE10_PROBE,
        machine: Machine::Probe(Box::new(probe)),
        display,
    })
}

/// Test-only session to prove that an agent handle references COM2 on the same live firmware
/// board as the display probe. The ordinary S10-09 profile remains unchanged.
fn build_stage11_agent_session() -> Option<Session> {
    let probe = load_stage10_display_probe_with_agent_channel(STAGE11_AGENT_PROBE_IMAGE).ok()?;
    let display = probe.display();
    Some(Session {
        profile: PROFILE_STAGE11_AGENT_SESSION_TEST,
        machine: Machine::Probe(Box::new(probe)),
        display,
    })
}

/// Test-only S11-23 profile: the freestanding HELLO/CAPABILITIES probe on COM2.
fn build_stage11_agent_probe_session() -> Option<Session> {
    let probe =
        load_stage10_display_probe_with_agent_channel(STAGE11_AGENT_PROBE_TEST_IMAGE).ok()?;
    let display = probe.display();
    Some(Session {
        profile: PROFILE_STAGE11_AGENT_PROBE_TEST,
        machine: Machine::Probe(Box::new(probe)),
        display,
    })
}

/// Test-only S10-15 profile: the existing two-screen freestanding probe image on a board with screen 1 enabled.
/// Create only loads the image; neither display has a mode or frame until `od_display_session_step` runs the guest.
fn build_stage10_two_screen_probe_session() -> Option<Session> {
    let probe =
        load_stage10_display_probe_with_second_screen(STAGE10_TWO_SCREEN_PROBE_IMAGE, true).ok()?;
    let display = probe.display();
    Some(Session {
        profile: PROFILE_STAGE10_TWO_SCREEN_PROBE_TEST,
        machine: Machine::Probe(Box::new(probe)),
        display,
    })
}

/// Profile 4 (test-only): two screens. Screen 0 is the profile-1 bars frame;
/// screen 1 gets the checker pattern programmed through its mirror registers
/// (DISPLAY_DEVICE.md 16.4) and stored into its own framebuffer region.
fn build_two_screen_session() -> Option<Session> {
    const RAM_BYTES: u64 = 0x1_0000;
    let (device, display) = DisplayDevice::new_two_screens_with_handle();
    let map = MachineMemoryMap::new(
        36,
        vec![
            MemoryRegionSpec::new(range(0, RAM_BYTES)?, MemoryRegionKind::Ram),
            MemoryRegionSpec::new(
                range(DISPLAY_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES)?,
                MemoryRegionKind::Framebuffer,
            ),
            MemoryRegionSpec::new(
                range(DISPLAY_SECOND_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES)?,
                MemoryRegionKind::Framebuffer,
            ),
            MemoryRegionSpec::new(
                range(DISPLAY_REGISTERS_BASE, DISPLAY_REGISTERS_BYTES)?,
                MemoryRegionKind::Mmio,
            ),
        ],
    )
    .ok()?;
    let bus = MachineBus::new(
        map,
        RamLimits::new(RAM_BYTES),
        vec![Box::new(device)],
        vec![MmioBinding {
            region_start: GuestPhysicalAddress::new(DISPLAY_REGISTERS_BASE),
            device_index: 0,
        }],
        vec![],
    )
    .ok()?;
    let mut session = Session {
        profile: PROFILE_TWO_SCREENS_TEST,
        machine: Machine::Bare(bus),
        display,
    };
    program_test_pattern(&mut session)?;
    program_second_screen_checker(&mut session)?;
    Some(session)
}

/// Screen 1 through its mirror registers (`0x300 + offset`) and its own
/// framebuffer: the 80 x 60 `checker` pattern, seed 0x204080 (reference file
/// `checker_80x60_seed0x204080.raw`).
fn program_second_screen_checker(session: &mut Session) -> Option<()> {
    const BASE: u64 = DISPLAY_REGISTERS_BASE + 0x300;
    const WIDTH: u64 = BASE + 0x040;
    const HEIGHT: u64 = BASE + 0x044;
    const FORMAT: u64 = BASE + 0x048;
    const MODE_COMMIT: u64 = BASE + 0x04C;
    const FRAME_GENERATION: u64 = BASE + 0x080;
    let bus = session.machine.bare_bus_mut()?;
    let mut store = |address: u64, value: u32| {
        bus.write_physical(
            GuestPhysicalAddress::new(address),
            AccessWidth::Dword,
            u64::from(value),
            |_| {},
        )
        .ok()
    };
    store(WIDTH, SECOND_SCREEN_TEST_WIDTH)?;
    store(HEIGHT, SECOND_SCREEN_TEST_HEIGHT)?;
    store(FORMAT, DISPLAY_FORMAT_BGRX8888)?;
    store(MODE_COMMIT, 1)?;
    for y in 0..SECOND_SCREEN_TEST_HEIGHT {
        for x in 0..SECOND_SCREEN_TEST_WIDTH {
            let offset = u64::from(y * SECOND_SCREEN_TEST_WIDTH * 4 + x * 4);
            store(
                DISPLAY_SECOND_FRAMEBUFFER_BASE + offset,
                u32::from_le_bytes(checker_pixel(x, y)),
            )?;
        }
    }
    store(FRAME_GENERATION, 1)?;
    let second = session.display.second_screen_state()?;
    (second.mode.width == SECOND_SCREEN_TEST_WIDTH && second.has_current_frame()).then_some(())
}

/// Runs `body` so that a Rust panic never crosses the C boundary.
fn guarded(body: impl FnOnce() -> u32) -> u32 {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(STATUS_INTERNAL_ERROR)
}

/// Resolves `handle`, takes exclusive use and runs `body` on its session.
/// A panic inside `body` marks the session failed.
fn with_session(handle: *mut OdDisplaySession, body: impl FnOnce(&mut Session) -> u32) -> u32 {
    if handle.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let Some(entry) = lookup(handle) else {
        return STATUS_INVALID_HANDLE;
    };
    let Some(mut guard) = entry.enter() else {
        return STATUS_BUSY;
    };
    if entry.dead.load(Ordering::Acquire) {
        return STATUS_INVALID_HANDLE;
    }
    if entry.failed.load(Ordering::Acquire) {
        return STATUS_INTERNAL_ERROR;
    }
    let status = catch_unwind(AssertUnwindSafe(|| body(guard.session())));
    match status {
        Ok(status) => status,
        Err(_) => {
            entry.failed.store(true, Ordering::Release);
            STATUS_INTERNAL_ERROR
        }
    }
}

/// Non-null, aligned `T` pointer.
fn valid_ptr<T>(pointer: *const T) -> bool {
    !pointer.is_null() && pointer.is_aligned()
}

fn overlaps(a: *const u8, a_len: usize, b: *const u8, b_len: usize) -> bool {
    let (a, b) = (a.addr(), b.addr());
    a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_display_session_create(
    config: *const OdDisplaySessionConfig,
    out_session: *mut *mut OdDisplaySession,
) -> u32 {
    guarded(|| {
        if !valid_ptr(config) || !valid_ptr(out_session) {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: pointer shape checked; accessibility and lifetime are caller
        // obligations of the ABI. The slot is read, not written, until success.
        if unsafe { !(*out_session).is_null() } {
            return STATUS_INVALID_ARGUMENT;
        }
        if overlaps(
            config.cast(),
            size_of::<OdDisplaySessionConfig>(),
            out_session.cast(),
            size_of::<*mut OdDisplaySession>(),
        ) {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: as above.
        let config = unsafe { *config };
        if config.abi_version != ABI_VERSION
            || config.struct_size as usize != size_of::<OdDisplaySessionConfig>()
        {
            return STATUS_ABI_MISMATCH;
        }
        if config.reserved != 0 {
            return STATUS_INVALID_ARGUMENT;
        }
        let session = match config.profile {
            PROFILE_TEST_PATTERN => match build_test_pattern_session() {
                Some(session) => session,
                None => return STATUS_INTERNAL_ERROR,
            },
            PROFILE_STAGE10_PROBE => match build_stage10_probe_session() {
                Some(session) => session,
                None => return STATUS_INTERNAL_ERROR,
            },
            PROFILE_STAGE11_AGENT_SESSION_TEST => match build_stage11_agent_session() {
                Some(session) => session,
                None => return STATUS_INTERNAL_ERROR,
            },
            PROFILE_STAGE11_AGENT_PROBE_TEST => match build_stage11_agent_probe_session() {
                Some(session) => session,
                None => return STATUS_INTERNAL_ERROR,
            },
            PROFILE_STAGE10_TWO_SCREEN_PROBE_TEST => match build_stage10_two_screen_probe_session()
            {
                Some(session) => session,
                None => return STATUS_INTERNAL_ERROR,
            },
            PROFILE_TWO_SCREENS_TEST => match build_two_screen_session() {
                Some(session) => session,
                None => return STATUS_INTERNAL_ERROR,
            },
            _ => return STATUS_UNSUPPORTED_PROFILE,
        };
        let entry = Arc::new(Entry {
            busy: AtomicBool::new(false),
            dead: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            session: UnsafeCell::new(session),
        });
        let id = {
            let mut registry = registry();
            let Some(id) = allocate_display_id(&mut registry) else {
                return STATUS_INTERNAL_ERROR;
            };
            registry.entries.insert(id, entry);
            id
        };
        // SAFETY: pointer shape checked above; success transfers the handle.
        unsafe { out_session.write(id_to_handle(id)) };
        STATUS_OK
    })
}

/// Returns an owned host reference to COM2 on this session, if the profile enabled it.
///
/// The getter is additive to the display-session ABI. Repeated successful calls return independent
/// handles to the same channel. Destroying the session invalidates every handle returned by this
/// function; in-flight channel calls may finish.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_display_session_agent_channel_v1(
    handle: *mut OdDisplaySession,
    out_channel: *mut *mut OdAgentChannel,
) -> u32 {
    guarded(|| {
        if !valid_ptr(out_channel) {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: shape checked; as with create, the slot is not written until success.
        if unsafe { !(*out_channel).is_null() } {
            return STATUS_INVALID_ARGUMENT;
        }
        with_session(handle, |session| {
            let Some(channel) = session.machine.agent_channel() else {
                return STATUS_NO_AGENT_CHANNEL;
            };
            let channel_handle = register_session_agent_channel(channel, handle_to_id(handle));
            if channel_handle.is_null() {
                return STATUS_INTERNAL_ERROR;
            }
            // SAFETY: pointer shape checked above; success transfers the owned host reference.
            unsafe { out_channel.write(channel_handle) };
            STATUS_OK
        })
    })
}

/// Test-only S11-23 fixture evidence. This deliberately accepts only profile
/// 32 and returns the seven fixed records written by that guest at known RAM
/// offsets after it validated host frames. It is private to the VMHost target;
/// production consumers have no declaration for this symbol.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_display_session_stage11_agent_probe_snapshot_for_test(
    handle: *mut OdDisplaySession,
    out_snapshot: *mut OdStage11AgentProbeSnapshot,
) -> u32 {
    guarded(|| {
        if !valid_ptr(out_snapshot) {
            return STATUS_INVALID_ARGUMENT;
        }
        with_session(handle, |session| {
            if session.profile != PROFILE_STAGE11_AGENT_PROBE_TEST {
                return STATUS_UNSUPPORTED_PROFILE;
            }
            let Some(evidence_flags) = stage11_probe_read_u32(session, 0x0080_0080) else {
                return STATUS_MEMORY_ERROR;
            };
            let Some(capabilities_word0) = stage11_probe_read_u64(session, 0x0080_0090) else {
                return STATUS_MEMORY_ERROR;
            };
            let Some(capabilities_word1) = stage11_probe_read_u64(session, 0x0080_0098) else {
                return STATUS_MEMORY_ERROR;
            };
            let Some(capabilities_host_session_id) = stage11_probe_read_u64(session, 0x0080_00a0)
            else {
                return STATUS_MEMORY_ERROR;
            };
            let Some(time_sync_utc_ns) = stage11_probe_read_u64(session, 0x0080_00b0) else {
                return STATUS_MEMORY_ERROR;
            };
            let Some(time_sync_mono_ns) = stage11_probe_read_u64(session, 0x0080_00b8) else {
                return STATUS_MEMORY_ERROR;
            };
            let Some(time_sync_reason) = stage11_probe_read_u32(session, 0x0080_00c0) else {
                return STATUS_MEMORY_ERROR;
            };
            let Some(time_sync_reserved) = stage11_probe_read_u32(session, 0x0080_00c4) else {
                return STATUS_MEMORY_ERROR;
            };
            let Some(time_sync_ack_status) = stage11_probe_read_u32(session, 0x0080_00d0) else {
                return STATUS_MEMORY_ERROR;
            };
            let Some(time_sync_ack_reserved) = stage11_probe_read_u32(session, 0x0080_00d4) else {
                return STATUS_MEMORY_ERROR;
            };
            let Some(time_sync_ack_offset_ns) = stage11_probe_read_u64(session, 0x0080_00d8) else {
                return STATUS_MEMORY_ERROR;
            };
            let Some(shutdown_timeout_ms) = stage11_probe_read_u32(session, 0x0080_00e0) else {
                return STATUS_MEMORY_ERROR;
            };
            let snapshot = OdStage11AgentProbeSnapshot {
                evidence_flags,
                capabilities_selected_version: capabilities_word0 as u16,
                capabilities_reserved: (capabilities_word0 >> 16) as u16,
                capabilities_enabled_bits: (capabilities_word0 >> 32) as u32,
                capabilities_max_payload: capabilities_word1 as u32,
                capabilities_time_sync_period_s: (capabilities_word1 >> 32) as u32,
                time_sync_reason,
                time_sync_reserved,
                time_sync_ack_status,
                time_sync_ack_reserved,
                shutdown_timeout_ms,
                capabilities_host_session_id,
                time_sync_utc_ns: time_sync_utc_ns as i64,
                time_sync_mono_ns,
                time_sync_ack_offset_ns: time_sync_ack_offset_ns as i64,
            };
            // SAFETY: shape was checked and all fields were collected before
            // the write, so errors leave the caller's output untouched.
            unsafe { out_snapshot.write(snapshot) };
            STATUS_OK
        })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_display_session_destroy(handle: *mut OdDisplaySession) -> u32 {
    guarded(|| {
        if handle.is_null() {
            return STATUS_INVALID_ARGUMENT;
        }
        let id = handle_to_id(handle);
        let removed = {
            let mut registry = registry();
            let Some(entry) = registry.entries.get(&id) else {
                return STATUS_INVALID_HANDLE;
            };
            // An in-flight call on this handle keeps it alive: BUSY.
            let Some(guard) = entry.enter() else {
                return STATUS_BUSY;
            };
            entry.dead.store(true, Ordering::Release);
            drop(guard);
            registry.entries.remove(&id)
        };
        // Invalidate host channel handles before dropping the board that owns COM2. This takes the
        // agent registry lock only after releasing the display registry; no agent operation takes
        // the display registry lock in the reverse order.
        invalidate_session_agent_channels(id);
        // The machine (36 MiB framebuffer) is released outside the registry
        // lock, when the last reference is dropped.
        drop(removed);
        STATUS_OK
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_display_session_mode(
    handle: *mut OdDisplaySession,
    out_mode: *mut OdDisplayMode,
) -> u32 {
    guarded(|| {
        if !valid_ptr(out_mode) {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: pointer shape checked; header fields are read before any write.
        let (abi_version, struct_size) =
            unsafe { ((*out_mode).abi_version, (*out_mode).struct_size) };
        if abi_version != ABI_VERSION || struct_size as usize != size_of::<OdDisplayMode>() {
            return STATUS_ABI_MISMATCH;
        }
        with_session(handle, |session| {
            let mode = session.display.current_mode();
            let mut flags = 0;
            if mode.is_active() {
                flags |= MODE_FLAG_ACTIVE;
            }
            if session.display.has_current_frame() {
                flags |= MODE_FLAG_HAS_FRAME;
            }
            // SAFETY: pointer shape checked above; success writes the whole struct.
            unsafe {
                out_mode.write(OdDisplayMode {
                    abi_version: ABI_VERSION,
                    struct_size: size_of::<OdDisplayMode>() as u32,
                    width: mode.width,
                    height: mode.height,
                    stride: mode.stride,
                    format: mode.format,
                    flags,
                    reserved: 0,
                    generation: session.display.frame_generation(),
                    mode_change_count: session.display.mode_change_count(),
                });
            }
            STATUS_OK
        })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_display_session_read_frame(
    handle: *mut OdDisplaySession,
    buffer: *mut u8,
    buffer_len: usize,
    out_info: *mut OdDisplayFrameInfo,
) -> u32 {
    guarded(|| {
        if buffer.is_null() || !valid_ptr(out_info) {
            return STATUS_INVALID_ARGUMENT;
        }
        if overlaps(
            buffer,
            buffer_len,
            out_info.cast(),
            size_of::<OdDisplayFrameInfo>(),
        ) {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: pointer shape checked; header fields are read before any write.
        let (abi_version, struct_size) =
            unsafe { ((*out_info).abi_version, (*out_info).struct_size) };
        if abi_version != ABI_VERSION || struct_size as usize != size_of::<OdDisplayFrameInfo>() {
            return STATUS_ABI_MISMATCH;
        }
        with_session(handle, |session| {
            let mode = session.display.current_mode();
            if !mode.is_active() {
                return STATUS_NO_ACTIVE_MODE;
            }
            if !session.display.has_current_frame() {
                return STATUS_NO_FRAME;
            }
            // The caller's buffer is not turned into a slice, and not touched,
            // unless its length equals the frame size exactly.
            if u64::try_from(buffer_len) != Ok(mode.frame_bytes()) {
                return STATUS_BUFFER_LENGTH;
            }
            // SAFETY: non-null, `buffer_len` equals the frame size and the
            // caller guarantees `buffer_len` writable bytes exclusive to this
            // call (checked non-overlapping with `out_info`).
            let output = unsafe { std::slice::from_raw_parts_mut(buffer, buffer_len) };
            match session
                .display
                .read_frame_into(session.machine.bus(), output)
            {
                Ok(info) => {
                    // SAFETY: pointer shape checked above.
                    unsafe {
                        out_info.write(OdDisplayFrameInfo {
                            abi_version: ABI_VERSION,
                            struct_size: size_of::<OdDisplayFrameInfo>() as u32,
                            width: info.mode.width,
                            height: info.mode.height,
                            stride: info.mode.stride,
                            format: info.mode.format,
                            reserved0: 0,
                            reserved1: 0,
                            generation: info.generation,
                            mode_change_count: info.mode_change_count,
                        });
                    }
                    STATUS_OK
                }
                Err(DisplayReadError::NoSuchScreen) => STATUS_NO_SUCH_SCREEN,
                Err(DisplayReadError::NoActiveMode) => STATUS_NO_ACTIVE_MODE,
                Err(DisplayReadError::NoFrame) => STATUS_NO_FRAME,
                Err(DisplayReadError::BufferLength { .. }) => STATUS_BUFFER_LENGTH,
                Err(DisplayReadError::ModeChanged) => STATUS_MODE_CHANGED,
                Err(DisplayReadError::Memory(_)) => STATUS_MEMORY_ERROR,
            }
        })
    })
}

/// Number of screens of the machine: 1 or 2 (DISPLAY_DEVICE.md 16.10).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_display_session_screen_count(
    handle: *mut OdDisplaySession,
    out_count: *mut u32,
) -> u32 {
    guarded(|| {
        if !valid_ptr(out_count) {
            return STATUS_INVALID_ARGUMENT;
        }
        with_session(handle, |session| {
            let count = if session.display.second_screen_state().is_some() {
                2
            } else {
                1
            };
            // SAFETY: pointer shape checked above.
            unsafe { out_count.write(count) };
            STATUS_OK
        })
    })
}

/// Mode, flags and counters of screen `screen` (0 or 1). Screen 0 is the
/// same data as `od_display_session_mode`, with the flag `DISABLED` never set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_display_session_screen_mode(
    handle: *mut OdDisplaySession,
    screen: u32,
    out_mode: *mut OdDisplayScreenMode,
) -> u32 {
    guarded(|| {
        if !valid_ptr(out_mode) {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: pointer shape checked; header fields are read before any write.
        let (abi_version, struct_size) =
            unsafe { ((*out_mode).abi_version, (*out_mode).struct_size) };
        if abi_version != ABI_VERSION || struct_size as usize != size_of::<OdDisplayScreenMode>() {
            return STATUS_ABI_MISMATCH;
        }
        with_session(handle, |session| {
            let fields = match screen {
                0 => {
                    let mode = session.display.current_mode();
                    let mut flags = 0;
                    if mode.is_active() {
                        flags |= MODE_FLAG_ACTIVE;
                    }
                    if session.display.has_current_frame() {
                        flags |= MODE_FLAG_HAS_FRAME;
                    }
                    (
                        mode,
                        flags,
                        session.display.frame_generation(),
                        session.display.mode_change_count(),
                    )
                }
                1 => {
                    let Some(second) = session.display.second_screen_state() else {
                        return STATUS_NO_SUCH_SCREEN;
                    };
                    let mut flags = 0;
                    if second.mode.is_active() {
                        flags |= MODE_FLAG_ACTIVE;
                    }
                    if second.has_current_frame() {
                        flags |= MODE_FLAG_HAS_FRAME;
                    }
                    if second.disabled {
                        flags |= MODE_FLAG_DISABLED;
                    }
                    (
                        second.mode,
                        flags,
                        second.generation,
                        second.mode_change_count,
                    )
                }
                _ => return STATUS_NO_SUCH_SCREEN,
            };
            let (mode, flags, generation, mode_change_count) = fields;
            // SAFETY: pointer shape checked above; success writes the whole struct.
            unsafe {
                out_mode.write(OdDisplayScreenMode {
                    abi_version: ABI_VERSION,
                    struct_size: size_of::<OdDisplayScreenMode>() as u32,
                    width: mode.width,
                    height: mode.height,
                    stride: mode.stride,
                    format: mode.format,
                    flags,
                    reserved: 0,
                    generation,
                    mode_change_count,
                });
            }
            STATUS_OK
        })
    })
}

/// Current frame of screen `screen` (0 or 1). Same rules and statuses as
/// `od_display_session_read_frame`, which is the screen-0 form of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_display_session_read_screen_frame(
    handle: *mut OdDisplaySession,
    screen: u32,
    buffer: *mut u8,
    buffer_len: usize,
    out_info: *mut OdDisplayFrameInfo,
) -> u32 {
    guarded(|| {
        if buffer.is_null() || !valid_ptr(out_info) {
            return STATUS_INVALID_ARGUMENT;
        }
        if overlaps(
            buffer,
            buffer_len,
            out_info.cast(),
            size_of::<OdDisplayFrameInfo>(),
        ) {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: pointer shape checked; header fields are read before any write.
        let (abi_version, struct_size) =
            unsafe { ((*out_info).abi_version, (*out_info).struct_size) };
        if abi_version != ABI_VERSION || struct_size as usize != size_of::<OdDisplayFrameInfo>() {
            return STATUS_ABI_MISMATCH;
        }
        with_session(handle, |session| {
            let (_, frame_bytes) = match screen {
                0 => {
                    let mode = session.display.current_mode();
                    if !mode.is_active() {
                        return STATUS_NO_ACTIVE_MODE;
                    }
                    if !session.display.has_current_frame() {
                        return STATUS_NO_FRAME;
                    }
                    (mode, mode.frame_bytes())
                }
                1 => {
                    let Some(second) = session.display.second_screen_state() else {
                        return STATUS_NO_SUCH_SCREEN;
                    };
                    if !second.mode.is_active() {
                        return STATUS_NO_ACTIVE_MODE;
                    }
                    if !second.has_current_frame() {
                        return STATUS_NO_FRAME;
                    }
                    (second.mode, second.mode.frame_bytes())
                }
                _ => return STATUS_NO_SUCH_SCREEN,
            };
            if u64::try_from(buffer_len) != Ok(frame_bytes) {
                return STATUS_BUFFER_LENGTH;
            }
            // SAFETY: as in `od_display_session_read_frame`.
            let output = unsafe { std::slice::from_raw_parts_mut(buffer, buffer_len) };
            let result = if screen == 0 {
                session
                    .display
                    .read_frame_into(session.machine.bus(), output)
            } else {
                session
                    .display
                    .read_second_frame_into(session.machine.bus(), output)
            };
            match result {
                Ok(info) => {
                    // SAFETY: pointer shape checked above.
                    unsafe {
                        out_info.write(OdDisplayFrameInfo {
                            abi_version: ABI_VERSION,
                            struct_size: size_of::<OdDisplayFrameInfo>() as u32,
                            width: info.mode.width,
                            height: info.mode.height,
                            stride: info.mode.stride,
                            format: info.mode.format,
                            reserved0: 0,
                            reserved1: 0,
                            generation: info.generation,
                            mode_change_count: info.mode_change_count,
                        });
                    }
                    STATUS_OK
                }
                Err(DisplayReadError::NoSuchScreen) => STATUS_NO_SUCH_SCREEN,
                Err(DisplayReadError::NoActiveMode) => STATUS_NO_ACTIVE_MODE,
                Err(DisplayReadError::NoFrame) => STATUS_NO_FRAME,
                Err(DisplayReadError::BufferLength { .. }) => STATUS_BUFFER_LENGTH,
                Err(DisplayReadError::ModeChanged) => STATUS_MODE_CHANGED,
                Err(DisplayReadError::Memory(_)) => STATUS_MEMORY_ERROR,
            }
        })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_display_session_step(
    handle: *mut OdDisplaySession,
    budget: u64,
    out_report: *mut OdDisplayStepReport,
) -> u32 {
    guarded(|| {
        if !valid_ptr(out_report) {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: pointer shape checked; header fields are read before any write.
        let (abi_version, struct_size) =
            unsafe { ((*out_report).abi_version, (*out_report).struct_size) };
        if abi_version != ABI_VERSION || struct_size as usize != size_of::<OdDisplayStepReport>() {
            return STATUS_ABI_MISMATCH;
        }
        with_session(handle, |session| {
            let (outcome, instructions_executed) = match (session.profile, &mut session.machine) {
                // Profiles 1 and 4 have no guest: any budget, including zero, executes nothing.
                (PROFILE_TEST_PATTERN | PROFILE_TWO_SCREENS_TEST, _) => {
                    (STEP_NOTHING_TO_EXECUTE, 0)
                }
                (
                    PROFILE_STAGE10_PROBE
                    | PROFILE_STAGE11_AGENT_SESSION_TEST
                    | PROFILE_STAGE11_AGENT_PROBE_TEST
                    | PROFILE_STAGE10_TWO_SCREEN_PROBE_TEST,
                    Machine::Probe(probe),
                ) => match probe.step(budget) {
                    Ok(step) => {
                        let outcome = match step.outcome {
                            Stage10ProbeOutcome::BudgetExhausted => STEP_BUDGET_EXHAUSTED,
                            Stage10ProbeOutcome::Halted => STEP_HALTED,
                            Stage10ProbeOutcome::Failed => STEP_FAILED,
                        };
                        (outcome, step.retired)
                    }
                    Err(_) => return STATUS_INTERNAL_ERROR,
                },
                _ => return STATUS_INTERNAL_ERROR,
            };
            // SAFETY: pointer shape checked above.
            unsafe {
                out_report.write(OdDisplayStepReport {
                    abi_version: ABI_VERSION,
                    struct_size: size_of::<OdDisplayStepReport>() as u32,
                    outcome,
                    reserved: 0,
                    instructions_executed,
                });
            }
            STATUS_OK
        })
    })
}

fn cursor_state_struct(state: &od_machine::CursorState) -> OdDisplayCursorState {
    let mut flags = 0;
    if state.enabled {
        flags |= CURSOR_FLAG_ENABLED;
    }
    let mut out = OdDisplayCursorState {
        abi_version: ABI_VERSION_V2,
        struct_size: size_of::<OdDisplayCursorState>() as u32,
        cursor_seq: state.cursor_seq,
        shape_seq: 0,
        flags,
        width: 0,
        height: 0,
        format: 0,
        hot_x: 0,
        hot_y: 0,
        pos_x: state.x,
        pos_y: state.y,
        reserved0: 0,
        reserved1: 0,
    };
    if let Some(shape) = state.shape {
        out.flags |= CURSOR_FLAG_HAS_SHAPE;
        out.shape_seq = shape.shape_seq;
        out.width = shape.width;
        out.height = shape.height;
        out.format = shape.format;
        out.hot_x = shape.hot_x;
        out.hot_y = shape.hot_y;
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_display_session_cursor_state(
    handle: *mut OdDisplaySession,
    out_state: *mut OdDisplayCursorState,
) -> u32 {
    guarded(|| {
        if !valid_ptr(out_state) {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: pointer shape checked; header fields are read before any write.
        let (abi_version, struct_size) =
            unsafe { ((*out_state).abi_version, (*out_state).struct_size) };
        if abi_version != ABI_VERSION_V2
            || struct_size as usize != size_of::<OdDisplayCursorState>()
        {
            return STATUS_ABI_MISMATCH;
        }
        with_session(handle, |session| {
            let out = cursor_state_struct(&session.display.cursor_state());
            // SAFETY: pointer shape checked above; success writes the whole struct.
            unsafe { out_state.write(out) };
            STATUS_OK
        })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_display_session_read_cursor_image(
    handle: *mut OdDisplaySession,
    buffer: *mut u8,
    buffer_len: usize,
    out_state: *mut OdDisplayCursorState,
) -> u32 {
    guarded(|| {
        if buffer.is_null() || !valid_ptr(out_state) {
            return STATUS_INVALID_ARGUMENT;
        }
        if overlaps(
            buffer,
            buffer_len,
            out_state.cast(),
            size_of::<OdDisplayCursorState>(),
        ) {
            return STATUS_INVALID_ARGUMENT;
        }
        // SAFETY: pointer shape checked; header fields are read before any write.
        let (abi_version, struct_size) =
            unsafe { ((*out_state).abi_version, (*out_state).struct_size) };
        if abi_version != ABI_VERSION_V2
            || struct_size as usize != size_of::<OdDisplayCursorState>()
        {
            return STATUS_ABI_MISMATCH;
        }
        with_session(handle, |session| {
            let state = session.display.cursor_state();
            let Some(shape) = state.shape else {
                return STATUS_NO_CURSOR_SHAPE;
            };
            // The caller's buffer is not turned into a slice, and not touched,
            // unless its length equals the image size exactly.
            let expected = u64::from(shape.width) * u64::from(shape.height) * 4;
            if u64::try_from(buffer_len) != Ok(expected) {
                return STATUS_CURSOR_BUFFER_LENGTH;
            }
            // SAFETY: non-null, `buffer_len` equals the image size and the
            // caller guarantees `buffer_len` writable bytes exclusive to this
            // call (checked non-overlapping with `out_state`).
            let output = unsafe { std::slice::from_raw_parts_mut(buffer, buffer_len) };
            match session.display.read_cursor_image_into(output) {
                Ok(copied) => {
                    let mut out = cursor_state_struct(&state);
                    // The copy reports the shape it copied; no quantum ran
                    // between the two reads, so both describe one state.
                    out.shape_seq = copied.shape_seq;
                    out.width = copied.width;
                    out.height = copied.height;
                    out.format = copied.format;
                    out.hot_x = copied.hot_x;
                    out.hot_y = copied.hot_y;
                    // SAFETY: pointer shape checked above.
                    unsafe { out_state.write(out) };
                    STATUS_OK
                }
                Err(CursorReadError::NoShape) => STATUS_NO_CURSOR_SHAPE,
                Err(CursorReadError::BufferLength { .. }) => STATUS_CURSOR_BUFFER_LENGTH,
            }
        })
    })
}

/// Test-only access to the machine behind a handle, for the host tests that
/// stand in for the guest. This is not part of the ABI.
#[cfg(test)]
fn with_machine_for_test<R>(
    handle: *mut OdDisplaySession,
    body: impl FnOnce(&mut MachineBus, &DisplayHandle) -> R,
) -> R {
    let entry = lookup(handle).expect("live handle");
    let mut guard = entry.enter().expect("not busy");
    let session = guard.session();
    body(
        session.machine.bare_bus_mut().expect("bare machine"),
        &session.display,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::ptr::{null, null_mut};

    const WIDTH_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x040;
    const HEIGHT_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x044;
    const FORMAT_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x048;
    const MODE_COMMIT_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x04C;
    const FRAME_GENERATION_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x080;

    fn config(profile: u32) -> OdDisplaySessionConfig {
        OdDisplaySessionConfig {
            abi_version: ABI_VERSION,
            struct_size: size_of::<OdDisplaySessionConfig>() as u32,
            profile,
            reserved: 0,
        }
    }

    #[test]
    fn display_id_allocator_stops_before_the_input_token_domain() {
        let mut local = Registry {
            next_id: crate::firmware_input_owner::INPUT_TOKEN_DOMAIN as usize - 1,
            entries: BTreeMap::new(),
        };
        assert_eq!(
            allocate_display_id(&mut local),
            Some(crate::firmware_input_owner::INPUT_TOKEN_DOMAIN as usize - 1)
        );
        assert_eq!(
            allocate_display_id(&mut local),
            None,
            "display ids must never enter the tagged input token range"
        );
    }

    fn mode_out() -> OdDisplayMode {
        OdDisplayMode {
            abi_version: ABI_VERSION,
            struct_size: size_of::<OdDisplayMode>() as u32,
            width: 0xAAAA_AAAA,
            height: 0xAAAA_AAAA,
            stride: 0xAAAA_AAAA,
            format: 0xAAAA_AAAA,
            flags: 0xAAAA_AAAA,
            reserved: 0xAAAA_AAAA,
            generation: u64::MAX,
            mode_change_count: u64::MAX,
        }
    }

    fn info_out() -> OdDisplayFrameInfo {
        OdDisplayFrameInfo {
            abi_version: ABI_VERSION,
            struct_size: size_of::<OdDisplayFrameInfo>() as u32,
            width: 0xAAAA_AAAA,
            height: 0xAAAA_AAAA,
            stride: 0xAAAA_AAAA,
            format: 0xAAAA_AAAA,
            reserved0: 0xAAAA_AAAA,
            reserved1: 0xAAAA_AAAA,
            generation: u64::MAX,
            mode_change_count: u64::MAX,
        }
    }

    fn report_out() -> OdDisplayStepReport {
        OdDisplayStepReport {
            abi_version: ABI_VERSION,
            struct_size: size_of::<OdDisplayStepReport>() as u32,
            outcome: 0xAAAA_AAAA,
            reserved: 0xAAAA_AAAA,
            instructions_executed: u64::MAX,
        }
    }

    fn create() -> *mut OdDisplaySession {
        let mut handle = null_mut();
        let status = unsafe { od_display_session_create(&config(1), &mut handle) };
        assert_eq!(status, STATUS_OK);
        assert!(!handle.is_null());
        handle
    }

    fn create_agent_probe() -> *mut OdDisplaySession {
        let mut handle = null_mut();
        let status = unsafe {
            od_display_session_create(&config(PROFILE_STAGE11_AGENT_SESSION_TEST), &mut handle)
        };
        assert_eq!(status, STATUS_OK);
        assert!(!handle.is_null());
        handle
    }

    #[test]
    fn stage11_agent_probe_profile_completes_caps_time_sync_and_shutdown_over_com2() {
        const HELLO: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x17, 0x00,
            0x00, 0x00, 0x84, 0xa3, 0xa0, 0x7f, 0xe5, 0x63, 0xdd, 0xc3, 0x01, 0x00, 0x01, 0x00,
            0x0f, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00, 0x00, 0x02, 0x00, 0x07, 0x00, 0x70, 0x72,
            0x6f, 0x62, 0x65, 0x2d, 0x31,
        ];
        const CAPABILITIES: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 0x18, 0x00,
            0x00, 0x00, 0x39, 0xed, 0x3c, 0xd0, 0x70, 0x19, 0x1d, 0x68, 0x01, 0x00, 0x00, 0x00,
            0x0c, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00, 0x88, 0x77,
            0x66, 0x55, 0x44, 0x33, 0x22, 0x11,
        ];
        const INVALID_CAPABILITIES: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 0x18, 0x00,
            0x00, 0x00, 0x1c, 0x46, 0xfa, 0x30, 0x4d, 0x66, 0x76, 0x17, 0x01, 0x00, 0x00, 0x00,
            0x1c, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00, 0x88, 0x77,
            0x66, 0x55, 0x44, 0x33, 0x22, 0x11,
        ];
        const TIME_SYNC: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x10, 0x00, 0x01, 0x00, 0x00, 0x00, 0x18, 0x00,
            0x00, 0x00, 0xc3, 0xde, 0xb7, 0xec, 0xbc, 0x71, 0x2f, 0xd7, 0x00, 0x00, 0x2a, 0x36,
            0xfe, 0x9c, 0x97, 0x17, 0x00, 0xca, 0x9a, 0x3b, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        const TIME_SYNC_ACK: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x11, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00,
            0x00, 0x00, 0x08, 0xf5, 0xca, 0x92, 0xf9, 0x10, 0xbd, 0x21, 0x02, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x80, 0x4d, 0x19, 0xf1, 0xff, 0xff, 0xff, 0xff,
        ];
        const SHUTDOWN_REQUEST: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x20, 0x00, 0x02, 0x00, 0x00, 0x00, 0x08, 0x00,
            0x00, 0x00, 0x63, 0x21, 0x63, 0x54, 0x9e, 0xc0, 0xc1, 0xa4, 0x90, 0x5f, 0x01, 0x00,
            0x00, 0x00, 0x00, 0x00,
        ];
        const SHUTDOWN_ACK: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x21, 0x00, 0x02, 0x00, 0x00, 0x00, 0x08, 0x00,
            0x00, 0x00, 0x69, 0xdf, 0x22, 0x65, 0x28, 0xe1, 0x95, 0x51, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00,
        ];
        const SHUTDOWN_DONE: &[u8] = &[
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x22, 0x00, 0x02, 0x00, 0x00, 0x00, 0x08, 0x00,
            0x00, 0x00, 0xf7, 0xdf, 0x88, 0xa9, 0x9c, 0x88, 0x51, 0xb6, 0x01, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00,
        ];

        let mut bad_crc_capabilities = CAPABILITIES.to_vec();
        bad_crc_capabilities[28] ^= 1;
        let mut incoming = Vec::new();
        incoming.extend_from_slice(&bad_crc_capabilities);
        incoming.extend_from_slice(INVALID_CAPABILITIES);
        incoming.extend_from_slice(CAPABILITIES);
        incoming.extend_from_slice(TIME_SYNC);
        incoming.extend_from_slice(SHUTDOWN_REQUEST);

        let mut session = null_mut();
        assert_eq!(
            unsafe {
                od_display_session_create(&config(PROFILE_STAGE11_AGENT_PROBE_TEST), &mut session)
            },
            STATUS_OK
        );
        assert!(!session.is_null());
        let mut channel = null_mut();
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(session, &mut channel) },
            STATUS_OK
        );
        assert!(!channel.is_null());

        let mut hello = Vec::new();
        let mut report = report_out();
        for _ in 0..128 {
            assert_eq!(
                unsafe { od_display_session_step(session, 64, &mut report) },
                STATUS_OK
            );
            assert_eq!(report.outcome, STEP_BUDGET_EXHAUSTED);
            let mut bytes = [0u8; 64];
            let mut read = usize::MAX;
            assert_eq!(
                unsafe {
                    crate::agent_abi_v1::od_agent_channel_read_v1(
                        channel,
                        bytes.as_mut_ptr(),
                        bytes.len(),
                        &mut read,
                    )
                },
                0
            );
            hello.extend_from_slice(&bytes[..read]);
            if hello.len() >= HELLO.len() {
                break;
            }
        }
        assert_eq!(hello, HELLO, "guest must transmit the exact HELLO frame");

        let mut written = usize::MAX;
        assert_eq!(
            unsafe {
                crate::agent_abi_v1::od_agent_channel_write_v1(
                    channel,
                    incoming.as_ptr(),
                    incoming.len(),
                    &mut written,
                )
            },
            0
        );
        assert_eq!(written, incoming.len());

        let mut halted = false;
        let mut guest_output = Vec::new();
        for _ in 0..512 {
            assert_eq!(
                unsafe { od_display_session_step(session, 64, &mut report) },
                STATUS_OK
            );
            if report.outcome == STEP_HALTED {
                halted = true;
            } else {
                assert_eq!(report.outcome, STEP_BUDGET_EXHAUSTED);
            }
            let mut bytes = [0u8; 64];
            let mut read = usize::MAX;
            assert_eq!(
                unsafe {
                    crate::agent_abi_v1::od_agent_channel_read_v1(
                        channel,
                        bytes.as_mut_ptr(),
                        bytes.len(),
                        &mut read,
                    )
                },
                0
            );
            guest_output.extend_from_slice(&bytes[..read]);
            if halted {
                break;
            }
        }
        assert!(
            halted,
            "guest did not complete CAPS, TIME_SYNC, and SHUTDOWN dialogue"
        );
        let mut expected_guest_output = TIME_SYNC_ACK.to_vec();
        expected_guest_output.extend_from_slice(SHUTDOWN_ACK);
        expected_guest_output.extend_from_slice(SHUTDOWN_DONE);
        assert_eq!(
            guest_output, expected_guest_output,
            "guest must emit normative ACK, then DONE"
        );
        assert_eq!(
            unsafe { od_display_session_step(session, 64, &mut report) },
            STATUS_OK
        );
        assert_eq!(report.outcome, STEP_HALTED, "HLT is terminal");
        let mut trailing = [0u8; 64];
        let mut trailing_len = usize::MAX;
        assert_eq!(
            unsafe {
                crate::agent_abi_v1::od_agent_channel_read_v1(
                    channel,
                    trailing.as_mut_ptr(),
                    trailing.len(),
                    &mut trailing_len,
                )
            },
            0
        );
        assert_eq!(trailing_len, 0, "halted guest must not emit stale bytes");

        let mut ram = [0u8; 0x68];
        assert_eq!(
            with_session(session, |session| {
                for (index, byte) in ram.iter_mut().enumerate() {
                    *byte = session
                        .machine
                        .bus_mut_for_test()
                        .read_physical(
                            GuestPhysicalAddress::new(0x0080_0080 + index as u64),
                            AccessWidth::Byte,
                        )
                        .unwrap() as u8;
                }
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(
            &ram[..4],
            &7u32.to_le_bytes(),
            "bad CRC, invalid CAPS, valid CAPS"
        );
        assert_eq!(
            &ram[0x10..0x28],
            &CAPABILITIES[24..48],
            "validated CAPS fields are stored at GPA 0x00800090"
        );
        assert_eq!(
            &ram[0x30..0x48],
            &TIME_SYNC[24..48],
            "host clock data is stored at GPA 0x008000b0 without setting OS time"
        );
        assert_eq!(&ram[0x50..0x60], &TIME_SYNC_ACK[24..40]);
        assert_eq!(
            &ram[0x60..0x68],
            &SHUTDOWN_REQUEST[24..32],
            "validated SHUTDOWN_REQUEST timeout and reserved fields are retained"
        );

        let mut snapshot = OdStage11AgentProbeSnapshot::default();
        assert_eq!(
            unsafe {
                od_display_session_stage11_agent_probe_snapshot_for_test(session, &mut snapshot)
            },
            STATUS_OK
        );
        assert_eq!(snapshot.evidence_flags, 7);
        assert_eq!(snapshot.capabilities_selected_version, 1);
        assert_eq!(snapshot.capabilities_reserved, 0);
        assert_eq!(snapshot.capabilities_enabled_bits, 12);
        assert_eq!(snapshot.capabilities_max_payload, 0xf000);
        assert_eq!(snapshot.capabilities_time_sync_period_s, 60);
        assert_eq!(snapshot.capabilities_host_session_id, 0x1122_3344_5566_7788);
        assert_eq!(
            snapshot.time_sync_utc_ns,
            i64::from_le_bytes(TIME_SYNC[24..32].try_into().unwrap())
        );
        assert_eq!(
            snapshot.time_sync_mono_ns,
            u64::from_le_bytes(TIME_SYNC[32..40].try_into().unwrap())
        );
        assert_eq!(snapshot.time_sync_reason, 1);
        assert_eq!(snapshot.time_sync_reserved, 0);
        assert_eq!(snapshot.time_sync_ack_status, 2);
        assert_eq!(snapshot.time_sync_ack_reserved, 0);
        assert_eq!(snapshot.time_sync_ack_offset_ns, -250_000_000);
        assert_eq!(snapshot.shutdown_timeout_ms, 90_000);

        assert_eq!(
            unsafe { crate::agent_abi_v1::od_agent_channel_release_v1(channel) },
            0
        );
        assert_eq!(unsafe { od_display_session_destroy(session) }, STATUS_OK);
    }

    #[test]
    fn stage11_agent_probe_snapshot_is_rejected_outside_profile_32() {
        let session = create();
        let mut snapshot = OdStage11AgentProbeSnapshot::default();
        assert_eq!(
            unsafe {
                od_display_session_stage11_agent_probe_snapshot_for_test(session, &mut snapshot)
            },
            STATUS_UNSUPPORTED_PROFILE
        );
        assert_eq!(
            unsafe {
                od_display_session_stage11_agent_probe_snapshot_for_test(null_mut(), &mut snapshot)
            },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(unsafe { od_display_session_destroy(session) }, STATUS_OK);
    }

    #[test]
    fn opt_in_agent_profile_returns_session_owned_references_and_invalidates_them_on_destroy() {
        let mut session = null_mut();
        assert_eq!(
            unsafe {
                od_display_session_create(&config(PROFILE_STAGE11_AGENT_SESSION_TEST), &mut session)
            },
            STATUS_OK
        );
        assert!(!session.is_null());

        let mut first = null_mut();
        let mut second = null_mut();
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(session, &mut first) },
            STATUS_OK
        );
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(session, &mut second) },
            STATUS_OK
        );
        assert!(!first.is_null());
        assert!(!second.is_null());
        assert_ne!(
            first, second,
            "each successful getter yields its own host ref"
        );

        let payload = [0x48, 0x49];
        let mut written = usize::MAX;
        assert_eq!(
            unsafe {
                crate::agent_abi_v1::od_agent_channel_write_v1(
                    first,
                    payload.as_ptr(),
                    payload.len(),
                    &mut written,
                )
            },
            0
        );
        assert_eq!(written, payload.len());
        let mut stats = crate::agent_abi_v1::OdAgentChannelStats {
            abi_version: 0x0001_0000,
            struct_size: 88,
            ..Default::default()
        };
        assert_eq!(
            unsafe { crate::agent_abi_v1::od_agent_channel_stats_v1(second, &mut stats) },
            0
        );
        assert_eq!(stats.rx_bytes_accepted, payload.len() as u64);

        assert_eq!(
            unsafe { crate::agent_abi_v1::od_agent_channel_release_v1(first) },
            0
        );
        assert_eq!(
            unsafe { crate::agent_abi_v1::od_agent_channel_stats_v1(first, &mut stats) },
            3
        );
        assert_eq!(
            unsafe { crate::agent_abi_v1::od_agent_channel_stats_v1(second, &mut stats) },
            0,
            "releasing one host reference does not invalidate another"
        );

        assert_eq!(unsafe { od_display_session_destroy(session) }, STATUS_OK);
        assert_eq!(
            unsafe { crate::agent_abi_v1::od_agent_channel_stats_v1(second, &mut stats) },
            3,
            "destroying the board invalidates session-owned handles"
        );
    }

    #[test]
    fn sessions_without_com2_return_an_explicit_status_and_leave_the_slot_untouched() {
        let mut session = null_mut();
        assert_eq!(
            unsafe { od_display_session_create(&config(PROFILE_STAGE10_PROBE), &mut session) },
            STATUS_OK
        );
        let mut channel = null_mut();
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(session, &mut channel) },
            STATUS_NO_AGENT_CHANNEL
        );
        assert!(channel.is_null());
        assert_eq!(unsafe { od_display_session_destroy(session) }, STATUS_OK);
    }

    #[test]
    fn agent_channel_getter_checks_pointer_and_session_boundaries() {
        let session = create_agent_probe();
        let mut channel = null_mut();
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(session, null_mut()) },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(null_mut(), &mut channel) },
            STATUS_INVALID_ARGUMENT
        );
        assert!(channel.is_null());

        let mut unaligned_storage = [0usize; 2];
        let storage_bytes = unaligned_storage.as_mut_ptr().cast::<u8>();
        let unaligned = unsafe { storage_bytes.add(1) }.cast::<*mut OdAgentChannel>();
        assert_eq!(
            (storage_bytes as usize) % align_of::<*mut OdAgentChannel>(),
            0,
            "usize backing provides an aligned base"
        );
        assert_ne!(
            (unaligned as usize) % align_of::<*mut OdAgentChannel>(),
            0,
            "base + 1 is explicitly misaligned"
        );
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(session, unaligned) },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            unaligned_storage, [0; 2],
            "the rejected slot stays untouched"
        );

        let sentinel = 0x7777usize as *mut OdAgentChannel;
        channel = sentinel;
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(session, &mut channel) },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(channel, sentinel, "a nonempty output slot stays untouched");

        let mut forged_out = null_mut();
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(id_to_handle(0x7777), &mut forged_out) },
            STATUS_INVALID_HANDLE
        );
        assert!(forged_out.is_null());

        assert_eq!(unsafe { od_display_session_destroy(session) }, STATUS_OK);
        let mut after_destroy = null_mut();
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(session, &mut after_destroy) },
            STATUS_INVALID_HANDLE
        );
        assert!(after_destroy.is_null());
    }

    #[test]
    fn agent_channel_getter_obeys_busy_failed_and_destroy_serialization() {
        let session = create_agent_probe();
        let entry = lookup(session).unwrap();
        let guard = entry.enter().unwrap();
        let mut channel = null_mut();
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(session, &mut channel) },
            STATUS_BUSY
        );
        assert!(channel.is_null());
        assert_eq!(unsafe { od_display_session_destroy(session) }, STATUS_BUSY);
        drop(guard);

        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(session, &mut channel) },
            STATUS_OK
        );
        let channel = channel;
        assert_eq!(unsafe { od_display_session_destroy(session) }, STATUS_OK);
        let mut stats = crate::agent_abi_v1::OdAgentChannelStats {
            abi_version: 0x0001_0000,
            struct_size: 88,
            ..Default::default()
        };
        assert_eq!(
            unsafe { crate::agent_abi_v1::od_agent_channel_stats_v1(channel, &mut stats) },
            3
        );

        let failed = create_agent_probe();
        assert_eq!(
            with_session(failed, |_| panic!("fault the session")),
            STATUS_INTERNAL_ERROR
        );
        let mut failed_output = null_mut();
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(failed, &mut failed_output) },
            STATUS_INTERNAL_ERROR
        );
        assert!(failed_output.is_null());
        assert_eq!(unsafe { od_display_session_destroy(failed) }, STATUS_OK);
    }

    #[test]
    fn agent_channel_references_are_isolated_between_sessions() {
        let first_session = create_agent_probe();
        let second_session = create_agent_probe();
        let mut first_channel = null_mut();
        let mut second_channel = null_mut();
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(first_session, &mut first_channel) },
            STATUS_OK
        );
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(second_session, &mut second_channel) },
            STATUS_OK
        );
        assert_ne!(first_channel, second_channel);

        let payload = [0x41, 0x42, 0x43];
        let mut written = usize::MAX;
        assert_eq!(
            unsafe {
                crate::agent_abi_v1::od_agent_channel_write_v1(
                    first_channel,
                    payload.as_ptr(),
                    payload.len(),
                    &mut written,
                )
            },
            0
        );
        assert_eq!(written, payload.len());
        let mut first_stats = crate::agent_abi_v1::OdAgentChannelStats {
            abi_version: 0x0001_0000,
            struct_size: 88,
            ..Default::default()
        };
        let mut second_stats = first_stats;
        assert_eq!(
            unsafe {
                crate::agent_abi_v1::od_agent_channel_stats_v1(first_channel, &mut first_stats)
            },
            0
        );
        assert_eq!(
            unsafe {
                crate::agent_abi_v1::od_agent_channel_stats_v1(second_channel, &mut second_stats)
            },
            0
        );
        assert_eq!(first_stats.rx_bytes_accepted, payload.len() as u64);
        assert_eq!(second_stats.rx_bytes_accepted, 0);

        assert_eq!(
            unsafe { od_display_session_destroy(first_session) },
            STATUS_OK
        );
        assert_eq!(
            unsafe {
                crate::agent_abi_v1::od_agent_channel_stats_v1(first_channel, &mut first_stats)
            },
            3
        );
        assert_eq!(
            unsafe {
                crate::agent_abi_v1::od_agent_channel_write_v1(
                    second_channel,
                    payload.as_ptr(),
                    payload.len(),
                    &mut written,
                )
            },
            0,
            "destroying one session does not invalidate another session's channel"
        );
        assert_eq!(
            unsafe { od_display_session_destroy(second_session) },
            STATUS_OK
        );
    }

    fn put(bus: &mut MachineBus, address: u64, width: AccessWidth, value: u64) {
        bus.write_physical(GuestPhysicalAddress::new(address), width, value, |_| {})
            .unwrap();
    }

    fn commit_mode(bus: &mut MachineBus, width: u32, height: u32) {
        put(bus, WIDTH_REGISTER, AccessWidth::Dword, u64::from(width));
        put(bus, HEIGHT_REGISTER, AccessWidth::Dword, u64::from(height));
        put(
            bus,
            FORMAT_REGISTER,
            AccessWidth::Dword,
            u64::from(DISPLAY_FORMAT_BGRX8888),
        );
        put(bus, MODE_COMMIT_REGISTER, AccessWidth::Dword, 1);
    }

    fn pattern_pixel(x: u32, y: u32) -> [u8; 4] {
        [(x * 4) as u8, (y * 8) as u8, (x ^ y) as u8, 0xA5]
    }

    fn write_pattern(bus: &mut MachineBus, width: u32, height: u32) {
        for y in 0..height {
            for x in 0..width {
                let address = DISPLAY_FRAMEBUFFER_BASE + u64::from(y * width * 4 + x * 4);
                let value = u32::from_le_bytes(pattern_pixel(x, y));
                put(bus, address, AccessWidth::Dword, u64::from(value));
            }
        }
    }

    fn expected_pattern(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        for y in 0..height {
            for x in 0..width {
                bytes.extend_from_slice(&pattern_pixel(x, y));
            }
        }
        bytes
    }

    fn read_frame(
        handle: *mut OdDisplaySession,
        buffer: &mut [u8],
        info: &mut OdDisplayFrameInfo,
    ) -> u32 {
        unsafe { od_display_session_read_frame(handle, buffer.as_mut_ptr(), buffer.len(), info) }
    }

    /// `checker`, seed 0x204080, 80 x 60: screen 1 of profile 4
    /// (`tools/build/display_pattern.py`, SHA-256 in tests/fixtures/guest/stage10/README.md).
    const FIXTURE_CHECKER_80X60: &[u8] =
        include_bytes!("../../../tests/fixtures/guest/stage10/checker_80x60_seed0x204080.raw");

    #[test]
    fn checker_port_matches_the_reference_file_byte_for_byte() {
        assert_eq!(FIXTURE_CHECKER_80X60.len(), 80 * 60 * 4);
        let mut port = Vec::with_capacity(FIXTURE_CHECKER_80X60.len());
        for y in 0..SECOND_SCREEN_TEST_HEIGHT {
            for x in 0..SECOND_SCREEN_TEST_WIDTH {
                port.extend_from_slice(&checker_pixel(x, y));
            }
        }
        assert_eq!(port.as_slice(), FIXTURE_CHECKER_80X60);
    }

    const FIXTURE_BARS_64X48: &[u8] =
        include_bytes!("../../../tests/fixtures/guest/stage10/bars_64x48_seed0.raw");

    #[test]
    fn test_pattern_profile_draws_the_bars_reference_frame_at_create() {
        assert_eq!(FIXTURE_BARS_64X48.len(), 64 * 48 * 4);
        let handle = create();

        let mut mode = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode) },
            STATUS_OK
        );
        assert_eq!(
            (mode.width, mode.height, mode.stride, mode.format),
            (64, 48, 256, DISPLAY_FORMAT_BGRX8888)
        );
        assert_eq!(mode.flags, MODE_FLAG_ACTIVE | MODE_FLAG_HAS_FRAME);
        assert_eq!((mode.generation, mode.mode_change_count), (1, 1));
        assert_eq!(mode.reserved, 0);

        let mut buffer = vec![0xEE; FIXTURE_BARS_64X48.len()];
        let mut info = info_out();
        assert_eq!(read_frame(handle, &mut buffer, &mut info), STATUS_OK);
        assert_eq!(buffer, FIXTURE_BARS_64X48);
        assert_eq!(
            (info.width, info.height, info.stride, info.format),
            (64, 48, 256, DISPLAY_FORMAT_BGRX8888)
        );
        assert_eq!((info.reserved0, info.reserved1), (0, 0));
        assert_eq!((info.generation, info.mode_change_count), (1, 1));

        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn pattern_written_to_device_memory_is_read_back_byte_for_byte() {
        const W: u32 = 64;
        const H: u32 = 32;
        let handle = create();

        with_machine_for_test(handle, |bus, _| {
            commit_mode(bus, W, H);
            write_pattern(bus, W, H);
            put(bus, FRAME_GENERATION_REGISTER, AccessWidth::Dword, 1);
        });

        let mut mode = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode) },
            STATUS_OK
        );
        assert_eq!(
            (mode.width, mode.height, mode.stride, mode.format),
            (W, H, W * 4, DISPLAY_FORMAT_BGRX8888)
        );
        assert_eq!(mode.flags, MODE_FLAG_ACTIVE | MODE_FLAG_HAS_FRAME);
        assert_eq!((mode.generation, mode.mode_change_count), (2, 2));

        let mut buffer = vec![0xEE; (W * H * 4) as usize];
        let mut info = info_out();
        assert_eq!(read_frame(handle, &mut buffer, &mut info), STATUS_OK);
        assert_eq!(buffer, expected_pattern(W, H));
        assert_eq!((info.generation, info.mode_change_count), (2, 2));

        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn read_before_mode_and_before_frame_report_distinct_statuses() {
        let handle = create();
        let mut buffer = vec![0xEE; 16];
        let mut info = info_out();
        // Profile 1 starts with a mode and a frame; a device reset removes both.
        with_machine_for_test(handle, |_, display| display.reset());
        assert_eq!(
            read_frame(handle, &mut buffer, &mut info),
            STATUS_NO_ACTIVE_MODE
        );
        let mut mode = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode) },
            STATUS_OK
        );
        assert_eq!((mode.width, mode.flags), (0, 0));
        with_machine_for_test(handle, |bus, _| commit_mode(bus, 2, 2));
        assert_eq!(read_frame(handle, &mut buffer, &mut info), STATUS_NO_FRAME);
        assert!(buffer.iter().all(|byte| *byte == 0xEE));
        assert_eq!(info.generation, u64::MAX);

        let mut mode = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode) },
            STATUS_OK
        );
        assert_eq!(mode.flags, MODE_FLAG_ACTIVE);
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn wrong_buffer_length_is_rejected_without_touching_buffer_or_info() {
        let handle = create();
        with_machine_for_test(handle, |bus, _| {
            commit_mode(bus, 4, 2);
            write_pattern(bus, 4, 2);
            put(bus, FRAME_GENERATION_REGISTER, AccessWidth::Dword, 1);
        });
        let frame_bytes = 4 * 2 * 4;
        for wrong in [1, frame_bytes - 1, frame_bytes + 1, frame_bytes * 2] {
            let mut buffer = vec![0xEE; wrong];
            let mut info = info_out();
            assert_eq!(
                read_frame(handle, &mut buffer, &mut info),
                STATUS_BUFFER_LENGTH,
                "length {wrong}"
            );
            assert!(buffer.iter().all(|byte| *byte == 0xEE));
            assert_eq!(info.generation, u64::MAX);
        }
        let mut info = info_out();
        assert_eq!(
            unsafe { od_display_session_read_frame(handle, [0u8; 1].as_mut_ptr(), 0, &mut info) },
            STATUS_BUFFER_LENGTH
        );
        let mut buffer = vec![0u8; frame_bytes];
        assert_eq!(read_frame(handle, &mut buffer, &mut info), STATUS_OK);
        assert_eq!(buffer, expected_pattern(4, 2));
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn mode_change_after_a_frame_requires_a_new_frame() {
        let handle = create();
        with_machine_for_test(handle, |bus, _| {
            commit_mode(bus, 2, 2);
            put(bus, FRAME_GENERATION_REGISTER, AccessWidth::Dword, 1);
            commit_mode(bus, 4, 1);
        });
        let mut mode = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode) },
            STATUS_OK
        );
        // Initial built-in mode is change 1, then 2x2, then 4x1.
        assert_eq!((mode.width, mode.height, mode.mode_change_count), (4, 1, 3));
        assert_eq!(mode.generation, 2);
        let mut buffer = vec![0u8; 16];
        let mut info = info_out();
        assert_eq!(read_frame(handle, &mut buffer, &mut info), STATUS_NO_FRAME);
        with_machine_for_test(handle, |bus, _| {
            put(bus, FRAME_GENERATION_REGISTER, AccessWidth::Dword, 1);
        });
        assert_eq!(read_frame(handle, &mut buffer, &mut info), STATUS_OK);
        assert_eq!((info.generation, info.mode_change_count), (3, 3));
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn step_has_nothing_to_execute_for_the_test_pattern_profile() {
        let handle = create();
        for budget in [0, 1, u64::MAX] {
            let mut report = report_out();
            assert_eq!(
                unsafe { od_display_session_step(handle, budget, &mut report) },
                STATUS_OK
            );
            assert_eq!(report.outcome, STEP_NOTHING_TO_EXECUTE);
            assert_eq!(report.instructions_executed, 0);
            assert_eq!(report.reserved, 0);
            assert_eq!(report.abi_version, ABI_VERSION);
        }
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    fn create_probe() -> *mut OdDisplaySession {
        let mut handle = null_mut();
        let status =
            unsafe { od_display_session_create(&config(PROFILE_STAGE10_PROBE), &mut handle) };
        assert_eq!(status, STATUS_OK);
        assert!(!handle.is_null());
        handle
    }

    fn step(handle: *mut OdDisplaySession, budget: u64) -> OdDisplayStepReport {
        let mut report = report_out();
        assert_eq!(
            unsafe { od_display_session_step(handle, budget, &mut report) },
            STATUS_OK
        );
        assert_eq!(report.reserved, 0);
        report
    }

    #[test]
    fn stage10_probe_profile_has_no_frame_until_the_guest_runs() {
        let handle = create_probe();
        let mut mode = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode) },
            STATUS_OK
        );
        assert_eq!((mode.width, mode.flags, mode.generation), (0, 0, 0));
        let mut frame = [0u8; 64 * 48 * 4];
        let mut info = info_out();
        assert_eq!(
            unsafe {
                od_display_session_read_frame(handle, frame.as_mut_ptr(), frame.len(), &mut info)
            },
            STATUS_NO_ACTIVE_MODE
        );
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn stage10_probe_profile_steps_the_guest_to_the_reference_frame() {
        const REFERENCE: &[u8] =
            include_bytes!("../../../tests/fixtures/guest/stage10/bars_64x48_seed0.raw");
        let handle = create_probe();
        assert_eq!(step(handle, 0).outcome, STEP_BUDGET_EXHAUSTED);
        let mut total = 0;
        let mut quanta = 0;
        loop {
            let report = step(handle, 5000);
            total += report.instructions_executed;
            quanta += 1;
            assert!(quanta < 100, "the probe must reach HLT");
            if report.outcome == STEP_HALTED {
                break;
            }
            assert_eq!(report.outcome, STEP_BUDGET_EXHAUSTED);
            assert_eq!(report.instructions_executed, 5000);
        }
        assert!(quanta > 1);
        assert_eq!(total, 25983, "expected_retired of the manifest");
        // HLT is final.
        let again = step(handle, 5000);
        assert_eq!(
            (again.outcome, again.instructions_executed),
            (STEP_HALTED, 0)
        );

        let mut mode = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode) },
            STATUS_OK
        );
        assert_eq!(
            (mode.width, mode.height, mode.stride, mode.format),
            (64, 48, 256, 1)
        );
        assert_eq!(mode.flags, MODE_FLAG_ACTIVE | MODE_FLAG_HAS_FRAME);
        assert_eq!(mode.generation, 1);
        let mut frame = vec![0u8; REFERENCE.len()];
        let mut info = info_out();
        assert_eq!(
            unsafe {
                od_display_session_read_frame(handle, frame.as_mut_ptr(), frame.len(), &mut info)
            },
            STATUS_OK
        );
        assert_eq!(frame, REFERENCE);
        assert_eq!(info.generation, 1);
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn stage10_two_screen_probe_profile_starts_empty_and_steps_both_guest_frames() {
        const SCREEN0: &[u8] =
            include_bytes!("../../../tests/fixtures/guest/stage10/bars_64x48_seed0.raw");
        const SCREEN1: &[u8] =
            include_bytes!("../../../tests/fixtures/guest/stage10/checker_80x60_seed0x204080.raw");
        let mut handle = null_mut();
        assert_eq!(
            unsafe {
                od_display_session_create(
                    &config(PROFILE_STAGE10_TWO_SCREEN_PROBE_TEST),
                    &mut handle,
                )
            },
            STATUS_OK
        );
        let mut count = 0;
        assert_eq!(
            unsafe { od_display_session_screen_count(handle, &mut count) },
            STATUS_OK
        );
        assert_eq!(count, 2);
        for screen in 0..2 {
            let (status, mode) = screen_mode(handle, screen);
            assert_eq!(status, STATUS_OK);
            assert_eq!(
                (mode.flags, mode.width, mode.height, mode.generation),
                (0, 0, 0, 0)
            );
            let mut frame = [0u8; 4];
            let mut info = info_out();
            assert_eq!(
                unsafe {
                    od_display_session_read_screen_frame(
                        handle,
                        screen,
                        frame.as_mut_ptr(),
                        frame.len(),
                        &mut info,
                    )
                },
                STATUS_NO_ACTIVE_MODE
            );
        }

        let report = step(handle, 146_588);
        assert_eq!(
            (report.outcome, report.instructions_executed),
            (STEP_HALTED, 73_294)
        );
        for (screen, expected, width, height, stride) in
            [(0, SCREEN0, 64, 48, 256), (1, SCREEN1, 80, 60, 320)]
        {
            let mut mode = screen_out();
            assert_eq!(
                unsafe { od_display_session_screen_mode(handle, screen, &mut mode) },
                STATUS_OK
            );
            assert_eq!(
                (mode.width, mode.height, mode.stride),
                (width, height, stride)
            );
            assert_eq!(
                (mode.flags, mode.generation, mode.mode_change_count),
                (MODE_FLAG_ACTIVE | MODE_FLAG_HAS_FRAME, 1, 1)
            );
            let mut frame = vec![0u8; expected.len()];
            let mut info = info_out();
            assert_eq!(
                unsafe {
                    od_display_session_read_screen_frame(
                        handle,
                        screen,
                        frame.as_mut_ptr(),
                        frame.len(),
                        &mut info,
                    )
                },
                STATUS_OK
            );
            assert_eq!(frame.as_slice(), expected);
            assert_eq!(
                (info.width, info.height, info.stride, info.generation),
                (width, height, stride, 1)
            );
        }
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn agent_profile_steps_guest_to_golden_frame_and_keeps_channel_valid_at_hlt() {
        let handle = create_agent_probe();
        let mut channel = null_mut();
        assert_eq!(
            unsafe { od_display_session_agent_channel_v1(handle, &mut channel) },
            STATUS_OK
        );
        assert_ne!(channel, null_mut());
        const REFERENCE: &[u8] =
            include_bytes!("../../../tests/fixtures/guest/stage10/bars_64x48_seed0.raw");

        let mut total = 0;
        let mut quanta = 0;
        loop {
            let report = step(handle, 5000);
            total += report.instructions_executed;
            quanta += 1;
            assert!(quanta < 100, "the profile-8 probe must reach HLT");
            if report.outcome == STEP_HALTED {
                break;
            }
            assert_eq!(report.outcome, STEP_BUDGET_EXHAUSTED);
            assert_eq!(report.instructions_executed, 5000);
        }
        assert_eq!(total, 25_983);
        assert_eq!(
            (
                step(handle, 5000).outcome,
                step(handle, 0).instructions_executed
            ),
            (STEP_HALTED, 0)
        );

        let mut frame = vec![0u8; REFERENCE.len()];
        let mut info = info_out();
        assert_eq!(read_frame(handle, &mut frame, &mut info), STATUS_OK);
        assert_eq!(frame.as_slice(), REFERENCE);
        assert_eq!((info.width, info.height, info.stride), (64, 48, 256));
        assert_eq!(info.generation, 1);

        let mut stats = crate::agent_abi_v1::OdAgentChannelStats {
            abi_version: 0x0001_0000,
            struct_size: 88,
            ..Default::default()
        };
        assert_eq!(
            unsafe { crate::agent_abi_v1::od_agent_channel_stats_v1(channel, &mut stats) },
            0,
            "the same board channel reference stays valid while the display guest runs"
        );
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
        assert_eq!(
            unsafe { crate::agent_abi_v1::od_agent_channel_stats_v1(channel, &mut stats) },
            3
        );
    }

    #[test]
    fn destroying_twice_and_using_a_destroyed_handle_are_rejected() {
        let handle = create();
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
        assert_eq!(
            unsafe { od_display_session_destroy(handle) },
            STATUS_INVALID_HANDLE
        );
        let mut mode = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode) },
            STATUS_INVALID_HANDLE
        );
        assert_eq!(mode.width, 0xAAAA_AAAA);
        let mut buffer = [0u8; 4];
        let mut info = info_out();
        assert_eq!(
            read_frame(handle, &mut buffer, &mut info),
            STATUS_INVALID_HANDLE
        );
        let mut report = report_out();
        assert_eq!(
            unsafe { od_display_session_step(handle, 1, &mut report) },
            STATUS_INVALID_HANDLE
        );
        // A later session never receives the destroyed handle's identity.
        let next = create();
        assert_ne!(next, handle);
        assert_eq!(
            unsafe { od_display_session_destroy(handle) },
            STATUS_INVALID_HANDLE
        );
        assert_eq!(unsafe { od_display_session_destroy(next) }, STATUS_OK);
    }

    #[test]
    fn null_and_unknown_handles_are_rejected() {
        let mut mode = mode_out();
        let mut info = info_out();
        let mut report = report_out();
        let mut buffer = [0u8; 4];
        assert_eq!(
            unsafe { od_display_session_destroy(null_mut()) },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            unsafe { od_display_session_mode(null_mut(), &mut mode) },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            read_frame(null_mut(), &mut buffer, &mut info),
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            unsafe { od_display_session_step(null_mut(), 1, &mut report) },
            STATUS_INVALID_ARGUMENT
        );
        let forged = std::ptr::without_provenance_mut::<OdDisplaySession>(0x1000);
        assert_eq!(
            unsafe { od_display_session_destroy(forged) },
            STATUS_INVALID_HANDLE
        );
        assert_eq!(mode.width, 0xAAAA_AAAA);
    }

    #[test]
    fn create_validates_arguments_and_leaves_the_handle_slot_on_failure() {
        let mut handle = null_mut();
        assert_eq!(
            unsafe { od_display_session_create(null(), &mut handle) },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            unsafe { od_display_session_create(&config(1), null_mut()) },
            STATUS_INVALID_ARGUMENT
        );
        for profile in [0, 3, 99, u32::MAX] {
            assert_eq!(
                unsafe { od_display_session_create(&config(profile), &mut handle) },
                STATUS_UNSUPPORTED_PROFILE,
                "profile {profile}"
            );
            assert!(handle.is_null());
        }
        let mut wrong_version = config(1);
        wrong_version.abi_version = ABI_VERSION + 1;
        assert_eq!(
            unsafe { od_display_session_create(&wrong_version, &mut handle) },
            STATUS_ABI_MISMATCH
        );
        let mut wrong_size = config(1);
        wrong_size.struct_size += 4;
        assert_eq!(
            unsafe { od_display_session_create(&wrong_size, &mut handle) },
            STATUS_ABI_MISMATCH
        );
        let mut reserved = config(1);
        reserved.reserved = 1;
        assert_eq!(
            unsafe { od_display_session_create(&reserved, &mut handle) },
            STATUS_INVALID_ARGUMENT
        );
        assert!(handle.is_null());

        let live = create();
        let mut occupied = live;
        assert_eq!(
            unsafe { od_display_session_create(&config(1), &mut occupied) },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(occupied, live);
        assert_eq!(unsafe { od_display_session_destroy(live) }, STATUS_OK);
    }

    #[test]
    fn output_structs_with_wrong_abi_header_are_rejected_untouched() {
        let handle = create();
        let mut mode = mode_out();
        mode.abi_version = 0;
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode) },
            STATUS_ABI_MISMATCH
        );
        assert_eq!(mode.width, 0xAAAA_AAAA);
        let mut info = info_out();
        info.struct_size = 0;
        let mut buffer = [0u8; 4];
        assert_eq!(
            read_frame(handle, &mut buffer, &mut info),
            STATUS_ABI_MISMATCH
        );
        let mut report = report_out();
        report.struct_size += 8;
        assert_eq!(
            unsafe { od_display_session_step(handle, 1, &mut report) },
            STATUS_ABI_MISMATCH
        );
        assert_eq!(report.outcome, 0xAAAA_AAAA);
        let mut good = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut good) },
            STATUS_OK
        );
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn overlapping_use_of_one_handle_is_busy_not_undefined() {
        let handle = create();
        let entry = lookup(handle).unwrap();
        let guard = entry.enter().unwrap();
        let mut mode = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode) },
            STATUS_BUSY
        );
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_BUSY);
        drop(guard);
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn panic_inside_a_call_becomes_internal_error_and_fails_the_session() {
        let handle = create();
        let status = with_session(handle, |_| panic!("test panic"));
        assert_eq!(status, STATUS_INTERNAL_ERROR);
        let mut mode = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode) },
            STATUS_INTERNAL_ERROR
        );
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    const CURSOR_WIDTH_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x210;
    const CURSOR_HEIGHT_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x214;
    const CURSOR_FORMAT_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x218;
    const CURSOR_HOTSPOT_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x21C;
    const CURSOR_IMAGE_INDEX_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x220;
    const CURSOR_IMAGE_DATA_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x224;
    const CURSOR_IMAGE_COMMIT_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x228;
    const CURSOR_POSITION_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x230;
    const CURSOR_ENABLE_REGISTER: u64 = DISPLAY_REGISTERS_BASE + 0x234;

    fn cursor_out() -> OdDisplayCursorState {
        OdDisplayCursorState {
            abi_version: ABI_VERSION_V2,
            struct_size: size_of::<OdDisplayCursorState>() as u32,
            cursor_seq: u64::MAX,
            shape_seq: u64::MAX,
            flags: 0xAAAA_AAAA,
            width: 0xAAAA_AAAA,
            height: 0xAAAA_AAAA,
            format: 0xAAAA_AAAA,
            hot_x: 0xAAAA_AAAA,
            hot_y: 0xAAAA_AAAA,
            pos_x: 0xAAAA_AAAA,
            pos_y: 0xAAAA_AAAA,
            reserved0: 0xAAAA_AAAA,
            reserved1: 0xAAAA_AAAA,
        }
    }

    fn cursor_pixel(x: u32, y: u32) -> [u8; 4] {
        // Premultiplied BGRA with a mix of alpha 0, 255 and a middle value.
        let a = [0u8, 255, 128][((x + y) % 3) as usize];
        [(x * 16) as u8 & a, (y * 16) as u8 & a, 0x40 & a, a]
    }

    fn expected_cursor(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        for y in 0..height {
            for x in 0..width {
                bytes.extend_from_slice(&cursor_pixel(x, y));
            }
        }
        bytes
    }

    /// What a guest driver does: shape through the registers, then position
    /// and visibility. No frame register is touched.
    fn guest_sets_cursor(bus: &mut MachineBus, width: u32, height: u32, hot: (u32, u32)) {
        put(
            bus,
            CURSOR_WIDTH_REGISTER,
            AccessWidth::Dword,
            u64::from(width),
        );
        put(
            bus,
            CURSOR_HEIGHT_REGISTER,
            AccessWidth::Dword,
            u64::from(height),
        );
        put(bus, CURSOR_FORMAT_REGISTER, AccessWidth::Dword, 2);
        put(
            bus,
            CURSOR_HOTSPOT_REGISTER,
            AccessWidth::Dword,
            u64::from(hot.0 | (hot.1 << 16)),
        );
        put(bus, CURSOR_IMAGE_INDEX_REGISTER, AccessWidth::Dword, 0);
        for y in 0..height {
            for x in 0..width {
                let word = u32::from_le_bytes(cursor_pixel(x, y));
                put(
                    bus,
                    CURSOR_IMAGE_DATA_REGISTER,
                    AccessWidth::Dword,
                    u64::from(word),
                );
            }
        }
        put(bus, CURSOR_IMAGE_COMMIT_REGISTER, AccessWidth::Dword, 1);
    }

    fn cursor_state_of(handle: *mut OdDisplaySession) -> OdDisplayCursorState {
        let mut state = cursor_out();
        assert_eq!(
            unsafe { od_display_session_cursor_state(handle, &mut state) },
            STATUS_OK
        );
        state
    }

    fn read_cursor(
        handle: *mut OdDisplaySession,
        buffer: &mut [u8],
        state: &mut OdDisplayCursorState,
    ) -> u32 {
        unsafe {
            od_display_session_read_cursor_image(handle, buffer.as_mut_ptr(), buffer.len(), state)
        }
    }

    #[test]
    fn cursor_state_is_empty_after_create_and_reads_back_a_guest_shape() {
        let handle = create();
        let state = cursor_state_of(handle);
        assert_eq!(state.cursor_seq, 0);
        assert_eq!((state.flags, state.shape_seq), (0, 0));
        assert_eq!(
            (
                state.width,
                state.height,
                state.format,
                state.hot_x,
                state.hot_y
            ),
            (0, 0, 0, 0, 0)
        );
        assert_eq!((state.pos_x, state.pos_y), (0, 0));
        assert_eq!((state.reserved0, state.reserved1), (0, 0));
        let mut buffer = vec![0xEE; 4];
        let mut state = cursor_out();
        assert_eq!(
            read_cursor(handle, &mut buffer, &mut state),
            STATUS_NO_CURSOR_SHAPE
        );
        assert_eq!(buffer, [0xEE; 4]);
        assert_eq!(state.cursor_seq, u64::MAX);

        with_machine_for_test(handle, |bus, _| {
            guest_sets_cursor(bus, 16, 16, (1, 2));
            put(
                bus,
                CURSOR_POSITION_REGISTER,
                AccessWidth::Dword,
                20 | (12 << 16),
            );
            put(bus, CURSOR_ENABLE_REGISTER, AccessWidth::Dword, 1);
        });
        let state = cursor_state_of(handle);
        assert_eq!(state.cursor_seq, 3);
        assert_eq!(state.flags, CURSOR_FLAG_ENABLED | CURSOR_FLAG_HAS_SHAPE);
        assert_eq!(state.shape_seq, 1);
        assert_eq!((state.width, state.height, state.format), (16, 16, 2));
        assert_eq!((state.hot_x, state.hot_y), (1, 2));
        assert_eq!((state.pos_x, state.pos_y), (20, 12));
        assert_eq!(state.abi_version, ABI_VERSION_V2);
        assert_eq!(
            state.struct_size as usize,
            size_of::<OdDisplayCursorState>()
        );

        let mut buffer = vec![0xEE; 16 * 16 * 4];
        let mut copied = cursor_out();
        assert_eq!(read_cursor(handle, &mut buffer, &mut copied), STATUS_OK);
        assert_eq!(buffer, expected_cursor(16, 16));
        assert_eq!(copied.shape_seq, state.shape_seq);
        assert_eq!(copied.cursor_seq, state.cursor_seq);
        assert_eq!(copied.flags, CURSOR_FLAG_ENABLED | CURSOR_FLAG_HAS_SHAPE);
        assert_eq!((copied.width, copied.height, copied.format), (16, 16, 2));
        // Read-only (ABI section 9): the state read after the image copy is the same, nothing counted.
        let again = cursor_state_of(handle);
        assert_eq!(
            (
                again.cursor_seq,
                again.shape_seq,
                again.flags,
                again.pos_x,
                again.pos_y
            ),
            (state.cursor_seq, state.shape_seq, state.flags, 20, 12)
        );
        assert_eq!(cursor_state_of(handle).cursor_seq, state.cursor_seq);
        assert_eq!((copied.pos_x, copied.pos_y), (20, 12));
        assert_eq!((copied.hot_x, copied.hot_y), (1, 2));
        assert_eq!((copied.reserved0, copied.reserved1), (0, 0));
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn largest_cursor_image_fits_one_16_kib_slot() {
        let handle = create();
        with_machine_for_test(handle, |bus, _| guest_sets_cursor(bus, 64, 64, (63, 63)));
        let state = cursor_state_of(handle);
        assert_eq!((state.width, state.height), (64, 64));
        let mut buffer = vec![0u8; 16384];
        let mut copied = cursor_out();
        assert_eq!(read_cursor(handle, &mut buffer, &mut copied), STATUS_OK);
        assert_eq!(buffer, expected_cursor(64, 64));
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn cursor_move_changes_cursor_seq_only_and_not_the_frame() {
        let handle = create();
        with_machine_for_test(handle, |bus, _| {
            guest_sets_cursor(bus, 4, 4, (0, 0));
            put(bus, CURSOR_POSITION_REGISTER, AccessWidth::Dword, 5);
        });
        let before = cursor_state_of(handle);
        let mut mode_before = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode_before) },
            STATUS_OK
        );
        with_machine_for_test(handle, |bus, _| {
            put(
                bus,
                CURSOR_POSITION_REGISTER,
                AccessWidth::Dword,
                6 | (7 << 16),
            );
        });
        let after = cursor_state_of(handle);
        assert!(after.cursor_seq > before.cursor_seq);
        assert_eq!(after.shape_seq, before.shape_seq);
        assert_eq!((after.pos_x, after.pos_y), (6, 7));
        let mut mode_after = mode_out();
        assert_eq!(
            unsafe { od_display_session_mode(handle, &mut mode_after) },
            STATUS_OK
        );
        assert_eq!(mode_after.generation, mode_before.generation);
        assert_eq!(mode_after.mode_change_count, mode_before.mode_change_count);
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn wrong_cursor_buffer_length_is_rejected_without_touching_buffer_or_state() {
        let handle = create();
        with_machine_for_test(handle, |bus, _| guest_sets_cursor(bus, 4, 2, (0, 0)));
        let size = 4 * 2 * 4;
        for wrong in [1, size - 1, size + 1, size * 2] {
            let mut buffer = vec![0xEE; wrong];
            let mut state = cursor_out();
            assert_eq!(
                read_cursor(handle, &mut buffer, &mut state),
                STATUS_CURSOR_BUFFER_LENGTH,
                "length {wrong}"
            );
            assert!(buffer.iter().all(|byte| *byte == 0xEE));
            assert_eq!(state.cursor_seq, u64::MAX);
        }
        let mut buffer = vec![0xEE; size];
        let mut state = cursor_out();
        assert_eq!(read_cursor(handle, &mut buffer, &mut state), STATUS_OK);
        assert_eq!(buffer, expected_cursor(4, 2));
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn device_reset_removes_the_cursor_shape() {
        let handle = create();
        with_machine_for_test(handle, |bus, _| {
            guest_sets_cursor(bus, 4, 4, (1, 1));
            put(
                bus,
                CURSOR_POSITION_REGISTER,
                AccessWidth::Dword,
                3 | (3 << 16),
            );
            put(bus, CURSOR_ENABLE_REGISTER, AccessWidth::Dword, 1);
        });
        let before = cursor_state_of(handle);
        assert_eq!(before.flags, CURSOR_FLAG_ENABLED | CURSOR_FLAG_HAS_SHAPE);
        with_machine_for_test(handle, |_, display| display.reset());
        let after = cursor_state_of(handle);
        assert_eq!(after.flags, 0);
        assert_eq!(after.shape_seq, 0);
        assert_eq!(after.cursor_seq, before.cursor_seq + 1);
        assert_eq!((after.pos_x, after.pos_y), (0, 0));
        let mut buffer = vec![0xEE; 64];
        let mut state = cursor_out();
        assert_eq!(
            read_cursor(handle, &mut buffer, &mut state),
            STATUS_NO_CURSOR_SHAPE
        );
        assert!(buffer.iter().all(|byte| *byte == 0xEE));
        assert_eq!(state.cursor_seq, u64::MAX);
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn cursor_calls_validate_arguments_header_and_handle() {
        let handle = create();
        let mut state = cursor_out();
        let mut buffer = vec![0xEE; 64];
        assert_eq!(
            unsafe { od_display_session_cursor_state(handle, null_mut()) },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            unsafe { od_display_session_cursor_state(null_mut(), &mut state) },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            unsafe { od_display_session_cursor_state(id_to_handle(0x7777), &mut state) },
            STATUS_INVALID_HANDLE
        );
        for (version, size) in [
            (ABI_VERSION, size_of::<OdDisplayCursorState>() as u32),
            (ABI_VERSION_V2, 48),
            (0, 0),
        ] {
            let mut bad = cursor_out();
            bad.abi_version = version;
            bad.struct_size = size;
            assert_eq!(
                unsafe { od_display_session_cursor_state(handle, &mut bad) },
                STATUS_ABI_MISMATCH
            );
            assert_eq!(bad.cursor_seq, u64::MAX);
            assert_eq!(
                read_cursor(handle, &mut buffer, &mut bad),
                STATUS_ABI_MISMATCH
            );
        }
        assert_eq!(
            unsafe { od_display_session_read_cursor_image(handle, null_mut(), 0, &mut state) },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            unsafe {
                od_display_session_read_cursor_image(
                    handle,
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    null_mut(),
                )
            },
            STATUS_INVALID_ARGUMENT
        );
        // Misaligned output struct: INVALID_ARGUMENT before anything is touched.
        let mut raw = vec![0u64; 16];
        let misaligned =
            unsafe { raw.as_mut_ptr().cast::<u8>().add(1) }.cast::<OdDisplayCursorState>();
        assert_eq!(
            unsafe { od_display_session_cursor_state(handle, misaligned) },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            unsafe {
                od_display_session_read_cursor_image(
                    handle,
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    misaligned,
                )
            },
            STATUS_INVALID_ARGUMENT
        );
        assert!(buffer.iter().all(|byte| *byte == 0xEE));
        // Buffer overlapping the output struct.
        let mut overlap = vec![0u8; 128];
        let state_ptr = overlap.as_mut_ptr().cast::<OdDisplayCursorState>();
        assert_eq!(overlap.as_ptr().align_offset(8), 0);
        unsafe { state_ptr.write(cursor_out()) };
        assert_eq!(
            unsafe {
                od_display_session_read_cursor_image(
                    handle,
                    overlap.as_mut_ptr(),
                    overlap.len(),
                    state_ptr,
                )
            },
            STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            read_cursor(id_to_handle(0x7777), &mut buffer, &mut state),
            STATUS_INVALID_HANDLE
        );
        let entry = lookup(handle).unwrap();
        let guard = entry.enter().unwrap();
        assert_eq!(
            unsafe { od_display_session_cursor_state(handle, &mut state) },
            STATUS_BUSY
        );
        assert_eq!(read_cursor(handle, &mut buffer, &mut state), STATUS_BUSY);
        drop(guard);
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
        assert_eq!(
            unsafe { od_display_session_cursor_state(handle, &mut state) },
            STATUS_INVALID_HANDLE
        );
        assert_eq!(state.cursor_seq, u64::MAX);
    }

    fn screen_out() -> OdDisplayScreenMode {
        OdDisplayScreenMode {
            abi_version: ABI_VERSION,
            struct_size: size_of::<OdDisplayScreenMode>() as u32,
            width: 0xAAAA_AAAA,
            height: 0xAAAA_AAAA,
            stride: 0xAAAA_AAAA,
            format: 0xAAAA_AAAA,
            flags: 0xAAAA_AAAA,
            reserved: 0xAAAA_AAAA,
            generation: u64::MAX,
            mode_change_count: u64::MAX,
        }
    }

    fn screen_mode(handle: *mut OdDisplaySession, screen: u32) -> (u32, OdDisplayScreenMode) {
        let mut out = screen_out();
        let status = unsafe { od_display_session_screen_mode(handle, screen, &mut out) };
        (status, out)
    }

    #[test]
    fn two_screen_profile_exposes_both_screens_and_keeps_screen_0_unchanged() {
        let mut handle = null_mut();
        assert_eq!(
            unsafe { od_display_session_create(&config(PROFILE_TWO_SCREENS_TEST), &mut handle) },
            STATUS_OK
        );
        let mut count = 0u32;
        assert_eq!(
            unsafe { od_display_session_screen_count(handle, &mut count) },
            STATUS_OK
        );
        assert_eq!(count, 2);

        let (status, first) = screen_mode(handle, 0);
        assert_eq!(status, STATUS_OK);
        assert_eq!(
            (first.width, first.height),
            (TEST_PATTERN_WIDTH, TEST_PATTERN_HEIGHT)
        );
        assert_eq!(first.flags, MODE_FLAG_ACTIVE | MODE_FLAG_HAS_FRAME);
        assert_eq!(first.generation, 1);

        let (status, second) = screen_mode(handle, 1);
        assert_eq!(status, STATUS_OK);
        assert_eq!(
            (second.width, second.height),
            (SECOND_SCREEN_TEST_WIDTH, SECOND_SCREEN_TEST_HEIGHT)
        );
        assert_eq!(second.flags, MODE_FLAG_ACTIVE | MODE_FLAG_HAS_FRAME);
        assert_eq!(second.generation, 1);
        assert_eq!(second.mode_change_count, 1);

        // Screen 0's counters are its own.
        assert_eq!(first.mode_change_count, 1);
        assert_eq!(first.abi_version, ABI_VERSION);
        assert_eq!(first.struct_size as usize, size_of::<OdDisplayScreenMode>());

        // Screen 2 does not exist.
        assert_eq!(screen_mode(handle, 2).0, STATUS_NO_SUCH_SCREEN);
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn second_screen_frame_is_the_checker_reference_and_matches_its_own_mode() {
        let mut handle = null_mut();
        assert_eq!(
            unsafe { od_display_session_create(&config(PROFILE_TWO_SCREENS_TEST), &mut handle) },
            STATUS_OK
        );
        let frame_len = (SECOND_SCREEN_TEST_WIDTH * SECOND_SCREEN_TEST_HEIGHT * 4) as usize;
        let mut buffer = vec![0u8; frame_len];
        let mut info = info_out();
        let status = unsafe {
            od_display_session_read_screen_frame(
                handle,
                1,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut info,
            )
        };
        assert_eq!(status, STATUS_OK);
        assert_eq!(info.width, SECOND_SCREEN_TEST_WIDTH);
        assert_eq!(info.height, SECOND_SCREEN_TEST_HEIGHT);
        assert_eq!(info.stride, SECOND_SCREEN_TEST_WIDTH * 4);
        // Byte for byte the reference file of the generator (cell (0,0) black).
        assert_eq!(buffer.as_slice(), FIXTURE_CHECKER_80X60);
        // A wrong length is refused before any copy.
        let mut short = vec![0u8; frame_len - 1];
        assert_eq!(
            unsafe {
                od_display_session_read_screen_frame(
                    handle,
                    1,
                    short.as_mut_ptr(),
                    short.len(),
                    &mut info,
                )
            },
            STATUS_BUFFER_LENGTH
        );
        // Screen 0 read through the screen-indexed call equals the old call.
        let mut first = vec![0u8; (TEST_PATTERN_WIDTH * TEST_PATTERN_HEIGHT * 4) as usize];
        assert_eq!(
            unsafe {
                od_display_session_read_screen_frame(
                    handle,
                    0,
                    first.as_mut_ptr(),
                    first.len(),
                    &mut info,
                )
            },
            STATUS_OK
        );
        assert_eq!(first.as_slice(), FIXTURE_BARS_64X48);
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }

    #[test]
    fn one_screen_profile_reports_one_screen_and_no_second_one() {
        let handle = create();
        let mut count = 0u32;
        assert_eq!(
            unsafe { od_display_session_screen_count(handle, &mut count) },
            STATUS_OK
        );
        assert_eq!(count, 1);
        assert_eq!(screen_mode(handle, 1).0, STATUS_NO_SUCH_SCREEN);
        assert_eq!(unsafe { od_display_session_destroy(handle) }, STATUS_OK);
    }
}
