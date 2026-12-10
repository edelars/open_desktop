//! Display device framebuffer region seen through the CPU-facing bridges
//! (S10-03): data is RAM-like without committed-write callbacks, instruction
//! fetch and page-table structures are backend errors, never `#PF`.

use od_isa::execute::{PioU8Exit, RunExit};
use od_isa::memory::{AccessContext, AccessOrigin, InstructionMode, MemoryError, PrivilegeLevel};
use od_isa::{INTEGER_FLAGS, LongModeState, Register};
use od_machine::{
    AccessWidth, CursorReadError, CursorShapeInfo, CursorState, DISPLAY_FRAMEBUFFER_BASE,
    DISPLAY_FRAMEBUFFER_BYTES, DISPLAY_REGISTERS_BASE, DISPLAY_REGISTERS_BYTES,
    DISPLAY_SECOND_FRAMEBUFFER_BASE, DisplayDevice, DisplayHandle, DisplayReadError,
    DisplayRejectReason, DisplayRequestError, GuestPhysicalAddress, GuestPhysicalRange, MachineBus,
    MachineMemoryMap, MemoryAccessError, MemoryRegionKind, MemoryRegionSpec, MmioBinding,
    ModeRequestOutcome, RamLimits, TrackedAccessError, step_diagnostic_pio_u8, step_paged_mov,
    step_paged_pio_u8,
};

const CR0: u64 = 0x8001_0033;
const CR4: u64 = 1 << 5;
const EFER: u64 = (1 << 8) | (1 << 10) | (1 << 11);
const RAM_SIZE: u64 = 0x20_000;
const ROOT: u64 = 0x1000;
const CODE_LINEAR: u64 = 0x0040_0000;
const CODE_PHYSICAL: u64 = 0x7000;
const DATA_LINEAR: u64 = 0x0080_0000;
const FLAGS_DEFINED: u64 = INTEGER_FLAGS & !(1 << 4);

fn range(start: u64, len: u64) -> GuestPhysicalRange {
    GuestPhysicalRange::new(GuestPhysicalAddress::new(start), len).unwrap()
}

fn make_bus() -> (MachineBus, DisplayHandle) {
    make_bus_with_screens(false)
}

fn make_two_screen_bus() -> (MachineBus, DisplayHandle) {
    make_bus_with_screens(true)
}

fn make_bus_with_screens(second_screen: bool) -> (MachineBus, DisplayHandle) {
    let (device, handle) = if second_screen {
        DisplayDevice::new_two_screens_with_handle()
    } else {
        DisplayDevice::new_with_handle()
    };
    let mut regions = vec![
        MemoryRegionSpec::new(range(0, RAM_SIZE), MemoryRegionKind::Ram),
        MemoryRegionSpec::new(
            range(DISPLAY_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES),
            MemoryRegionKind::Framebuffer,
        ),
    ];
    if second_screen {
        regions.push(MemoryRegionSpec::new(
            range(DISPLAY_SECOND_FRAMEBUFFER_BASE, DISPLAY_FRAMEBUFFER_BYTES),
            MemoryRegionKind::Framebuffer,
        ));
    }
    regions.push(MemoryRegionSpec::new(
        range(DISPLAY_REGISTERS_BASE, DISPLAY_REGISTERS_BYTES),
        MemoryRegionKind::Mmio,
    ));
    let map = MachineMemoryMap::new(36, regions).unwrap();
    let bus = MachineBus::new(
        map,
        RamLimits::new(RAM_SIZE),
        vec![Box::new(device)],
        vec![MmioBinding {
            region_start: GuestPhysicalAddress::new(DISPLAY_REGISTERS_BASE),
            device_index: 0,
        }],
        vec![],
    )
    .unwrap();
    (bus, handle)
}

fn put(bus: &mut MachineBus, address: u64, width: AccessWidth, value: u64) {
    bus.write_physical(GuestPhysicalAddress::new(address), width, value, |_| {})
        .unwrap();
}

fn put_bytes(bus: &mut MachineBus, address: u64, bytes: &[u8]) {
    for (offset, byte) in bytes.iter().copied().enumerate() {
        put(
            bus,
            address + offset as u64,
            AccessWidth::Byte,
            u64::from(byte),
        );
    }
}

/// Maps `CODE_LINEAR` to `code_physical` and `DATA_LINEAR` to `data_physical`
/// through tables at `root` (all tables in RAM unless `root` says otherwise).
fn map_pages(bus: &mut MachineBus, root: u64, code_physical: u64, data_physical: u64) {
    put(bus, root, AccessWidth::Qword, root + 0x1007);
    put(bus, root + 0x1000, AccessWidth::Qword, root + 0x2007);
    put(bus, root + 0x2010, AccessWidth::Qword, root + 0x3007);
    put(bus, root + 0x3000, AccessWidth::Qword, code_physical | 7);
    put(bus, root + 0x2020, AccessWidth::Qword, root + 0x4007);
    put(bus, root + 0x4000, AccessWidth::Qword, data_physical | 7);
}

fn context() -> AccessContext {
    AccessContext {
        mode: InstructionMode::Long64,
        privilege: PrivilegeLevel::Ring0,
        origin: AccessOrigin::DescriptorTable,
    }
}

fn cpu(rip: u64) -> LongModeState {
    LongModeState {
        rip,
        cr0: Some(CR0),
        xcr0: None,
        cr4: Some(CR4),
        ..LongModeState::default()
    }
}

fn unreadable_framebuffer(error: &TrackedAccessError) -> bool {
    matches!(
        error,
        TrackedAccessError::OperandPhysical {
            source: MemoryAccessError::UnreadableRegion(MemoryRegionKind::Framebuffer),
            ..
        }
    )
}

#[test]
fn paged_mov_reads_and_writes_framebuffer_data_without_operand_callbacks() {
    let (mut bus, _display) = make_bus();
    let pixel_physical = DISPLAY_FRAMEBUFFER_BASE + 0x1000;
    map_pages(&mut bus, ROOT, CODE_PHYSICAL, pixel_physical);
    put(
        &mut bus,
        pixel_physical,
        AccessWidth::Qword,
        0x0011_2233_4455_6677,
    );

    // mov rax, [rbx]; mov [rbx], rcx
    put_bytes(
        &mut bus,
        CODE_PHYSICAL,
        &[0x48, 0x8b, 0x03, 0x48, 0x89, 0x0b],
    );
    let mut state = cpu(CODE_LINEAR);
    state.gpr[Register::Rbx as usize] = DATA_LINEAR;
    state.gpr[Register::Rcx as usize] = 0xAABB_CCDD_EEFF_0011;
    state.rflags = 0x2d7;
    let mut callbacks = Vec::new();

    let read = step_paged_mov(
        &mut state,
        &mut bus,
        ROOT,
        EFER,
        context(),
        FLAGS_DEFINED,
        |written| callbacks.push(written),
    )
    .unwrap();
    assert_eq!(read.cpu.exit, RunExit::StopAddress);
    assert_eq!(read.memory_error, None);
    assert_eq!(state.gpr[Register::Rax as usize], 0x0011_2233_4455_6677);

    let write = step_paged_mov(
        &mut state,
        &mut bus,
        ROOT,
        EFER,
        context(),
        FLAGS_DEFINED,
        |written| callbacks.push(written),
    )
    .unwrap();
    assert_eq!(write.cpu.exit, RunExit::StopAddress);
    assert_eq!(write.memory_error, None);
    assert_eq!(
        bus.read_physical(
            GuestPhysicalAddress::new(pixel_physical),
            AccessWidth::Qword
        ),
        Ok(0xAABB_CCDD_EEFF_0011)
    );
    // Only page-table accessed/dirty bits (RAM) reach the callback.
    assert!(!callbacks.is_empty());
    for written in &callbacks {
        assert!(
            written.start().get() < RAM_SIZE,
            "callback outside RAM: {written:?}"
        );
    }
}

#[test]
fn paged_instruction_fetch_from_framebuffer_is_a_backend_error_not_a_page_fault() {
    let (mut bus, _display) = make_bus();
    map_pages(
        &mut bus,
        ROOT,
        DISPLAY_FRAMEBUFFER_BASE,
        DISPLAY_FRAMEBUFFER_BASE + 0x1000,
    );
    put_bytes(&mut bus, DISPLAY_FRAMEBUFFER_BASE, &[0xec]);
    let mut state = cpu(CODE_LINEAR);
    state.rflags = 0x2d7;
    let before = state.clone();
    let report = step_paged_pio_u8(
        &mut state,
        &mut bus,
        ROOT,
        EFER,
        context(),
        FLAGS_DEFINED,
        |_| {},
    )
    .unwrap();
    assert!(matches!(
        report.cpu.exit,
        PioU8Exit::MemoryError(MemoryError::Backend(_))
    ));
    assert_eq!(report.cpu.instructions_executed, 0);
    assert_eq!(report.page_fault, None);
    assert!(unreadable_framebuffer(
        report.memory_error.as_ref().unwrap()
    ));
    assert_eq!(state, before);
}

#[test]
fn page_tables_inside_framebuffer_are_a_backend_error_and_get_no_ad_writes() {
    let (mut bus, _display) = make_bus();
    // Valid-looking tables, but located in framebuffer memory.
    let root = DISPLAY_FRAMEBUFFER_BASE;
    map_pages(&mut bus, root, CODE_PHYSICAL, 0x9000);
    let snapshot = bus
        .read_physical(GuestPhysicalAddress::new(root), AccessWidth::Qword)
        .unwrap();
    put_bytes(&mut bus, CODE_PHYSICAL, &[0xec]);
    let mut state = cpu(CODE_LINEAR);
    let mut callbacks = Vec::new();
    let report = step_paged_pio_u8(
        &mut state,
        &mut bus,
        root,
        EFER,
        context(),
        FLAGS_DEFINED,
        |w| callbacks.push(w),
    )
    .unwrap();
    assert!(matches!(
        report.cpu.exit,
        PioU8Exit::MemoryError(MemoryError::Backend(_))
    ));
    assert_eq!(report.page_fault, None);
    assert!(matches!(
        report.memory_error,
        Some(TrackedAccessError::TableRead {
            source: MemoryAccessError::UnreadableRegion(MemoryRegionKind::Framebuffer),
            ..
        })
    ));
    assert!(callbacks.is_empty());
    assert_eq!(
        bus.read_physical(GuestPhysicalAddress::new(root), AccessWidth::Qword),
        Ok(snapshot)
    );
}

#[test]
fn diagnostic_pio_fetch_from_framebuffer_is_rejected() {
    let (mut bus, _display) = make_bus();
    put_bytes(&mut bus, DISPLAY_FRAMEBUFFER_BASE, &[0xec]);
    let mut state = LongModeState {
        rip: DISPLAY_FRAMEBUFFER_BASE,
        ..LongModeState::default()
    };
    state.rflags = 0x202;
    let before = state.clone();
    let result = step_diagnostic_pio_u8(&mut state, &mut bus, context(), FLAGS_DEFINED);
    assert!(matches!(
        result.exit,
        PioU8Exit::MemoryError(MemoryError::Backend(_))
    ));
    assert_eq!(result.instructions_executed, 0);
    assert_eq!(state, before);
}

#[test]
fn guest_register_flow_and_host_frame_read_through_public_api() {
    let (mut bus, display) = make_bus();
    let reg = |offset: u64| GuestPhysicalAddress::new(DISPLAY_REGISTERS_BASE + offset);
    for (offset, value) in [(0x40, 2u64), (0x44, 2), (0x48, 1), (0x4C, 1)] {
        bus.write_physical(reg(offset), AccessWidth::Dword, value, |_| {})
            .unwrap();
    }
    let mut frame = vec![0u8; 16];
    assert_eq!(
        display.read_frame_into(&bus, &mut frame),
        Err(DisplayReadError::NoFrame)
    );
    for pixel in 0..4u64 {
        bus.write_physical(
            GuestPhysicalAddress::new(DISPLAY_FRAMEBUFFER_BASE + pixel * 4),
            AccessWidth::Dword,
            0xFF00_0000 | (pixel + 1) * 0x0101_01,
            |_| panic!("pixel stores must not reach the callback"),
        )
        .unwrap();
    }
    bus.write_physical(reg(0x80), AccessWidth::Dword, 1, |_| {})
        .unwrap();
    let info = display.read_frame_into(&bus, &mut frame).unwrap();
    assert_eq!((info.generation, info.mode_change_count), (1, 1));
    assert_eq!(
        (info.mode.width, info.mode.height, info.mode.stride),
        (2, 2, 8)
    );
    assert_eq!(&frame[..4], &[0x01, 0x01, 0x01, 0xFF]);
    assert_eq!(&frame[12..], &[0x04, 0x04, 0x04, 0xFF]);
}

fn reg_read(bus: &mut MachineBus, offset: u64) -> u32 {
    bus.read_physical(
        GuestPhysicalAddress::new(DISPLAY_REGISTERS_BASE + offset),
        AccessWidth::Dword,
    )
    .unwrap() as u32
}

fn reg_write(bus: &mut MachineBus, offset: u64, value: u32) {
    bus.write_physical(
        GuestPhysicalAddress::new(DISPLAY_REGISTERS_BASE + offset),
        AccessWidth::Dword,
        u64::from(value),
        |_| panic!("register writes must not reach the committed-write callback"),
    )
    .unwrap();
}

#[test]
fn version_1_guest_never_sees_events_and_keeps_the_frame_flow() {
    let (mut bus, display) = make_bus();
    // A version 1 guest does not read VERSION/CAPS and never writes
    // DRIVER_PROTOCOL; the host cannot queue anything for it.
    assert_eq!(
        display.post_mode_request(1280, 720, 1),
        Err(DisplayRequestError::NoDriver)
    );
    assert_eq!(reg_read(&mut bus, 0x140), 0);
    for (offset, value) in [(0x40, 64u32), (0x44, 48), (0x48, 1), (0x4C, 1)] {
        reg_write(&mut bus, offset, value);
    }
    reg_write(&mut bus, 0x80, 0);
    assert_eq!(reg_read(&mut bus, 0x70), 0b11);
    let mut frame = vec![0u8; 64 * 48 * 4];
    let info = display.read_frame_into(&bus, &mut frame).unwrap();
    assert_eq!((info.generation, info.mode.width), (1, 64));
    // Version 2 only adds values for the new registers; CAPS gained the
    // cursor bit (S10-14), which a guest that does not know it ignores.
    assert_eq!((reg_read(&mut bus, 0x04), reg_read(&mut bus, 0x08)), (2, 7));
    assert_eq!(display.cursor_state().cursor_seq, 0);
}

#[test]
fn version_2_request_exchange_through_public_api() {
    let (mut bus, display) = make_bus();
    assert_eq!(reg_read(&mut bus, 0x100), 2);
    reg_write(&mut bus, 0x104, 0);
    reg_write(&mut bus, 0x104, 1);
    assert_eq!(reg_read(&mut bus, 0x108) >> 16 & 0xFF, 0);
    assert_eq!(display.driver_protocol(), 1);

    let seq = display.post_mode_request(1920, 1080, 1).unwrap();
    assert_eq!(reg_read(&mut bus, 0x140), 1);
    reg_write(&mut bus, 0x148, 1);
    assert_eq!(reg_read(&mut bus, 0x108) & 0xFF, 0);
    assert_eq!(reg_read(&mut bus, 0x150), seq as u32);
    assert_eq!(reg_read(&mut bus, 0x158), 1);
    assert_eq!(
        [
            reg_read(&mut bus, 0x160),
            reg_read(&mut bus, 0x164),
            reg_read(&mut bus, 0x168),
            reg_read(&mut bus, 0x16C)
        ],
        [1920, 1080, 1, 0]
    );

    // The guest applies the mode with the version 1 path, then accepts.
    reg_write(&mut bus, 0x180, seq as u32);
    reg_write(&mut bus, 0x184, (seq >> 32) as u32);
    reg_write(&mut bus, 0x188, 1);
    assert_eq!(reg_read(&mut bus, 0x108) >> 8 & 0xFF, 0x0A, "MODE_MISMATCH");
    for (offset, value) in [(0x40, 1920u32), (0x44, 1080), (0x48, 1), (0x4C, 1)] {
        reg_write(&mut bus, offset, value);
    }
    reg_write(&mut bus, 0x188, 1);
    assert_eq!(reg_read(&mut bus, 0x108) >> 8 & 0xFF, 0);
    let state = display.mode_request_state().unwrap();
    assert_eq!(state.outcome, ModeRequestOutcome::Accepted);
    assert_eq!((state.width, state.height), (1920, 1080));
    assert_eq!(display.current_mode().width, 1920);

    // A new request, rejected with a reason.
    let next = display.post_mode_request(2560, 1440, 1).unwrap();
    assert!(next > seq);
    reg_write(&mut bus, 0x148, 1);
    reg_write(&mut bus, 0x180, next as u32);
    reg_write(&mut bus, 0x184, (next >> 32) as u32);
    reg_write(&mut bus, 0x188, 0x0000_0102);
    assert_eq!(
        display.mode_request_state().unwrap().outcome,
        ModeRequestOutcome::Rejected(DisplayRejectReason::Unsupported)
    );
    // The mode did not change on REJECT.
    assert_eq!(display.current_mode().width, 1920);

    // Reset turns the protocol off; a later request is refused.
    let open = display.post_mode_request(1280, 720, 1).unwrap();
    display.reset();
    assert_eq!(reg_read(&mut bus, 0x104), 0);
    assert_eq!(reg_read(&mut bus, 0x140), 0);
    assert_eq!(
        display.mode_request_state().unwrap().outcome,
        ModeRequestOutcome::Cancelled
    );
    assert_eq!(
        display.post_mode_request(1280, 720, 1),
        Err(DisplayRequestError::NoDriver)
    );
    reg_write(&mut bus, 0x104, 1);
    assert!(display.post_mode_request(1280, 720, 1).unwrap() > open);
}

#[test]
fn second_screen_driver_protocol_lifecycle_through_public_bus() {
    let (mut bus, display) = make_two_screen_bus();
    let s1_read = |bus: &mut MachineBus, offset| reg_read(bus, 0x300u64 + offset);
    let s1_write = |bus: &mut MachineBus, offset, value| reg_write(bus, 0x300u64 + offset, value);
    let write_pixels = |bus: &mut MachineBus, base: u64, pixels: &[u32]| {
        for (index, pixel) in pixels.iter().copied().enumerate() {
            put(
                bus,
                base + u64::try_from(index).unwrap() * 4,
                AccessWidth::Dword,
                u64::from(pixel),
            );
        }
    };
    let event_registers = |bus: &mut MachineBus| {
        [
            0x108, 0x140, 0x150, 0x154, 0x158, 0x15C, 0x160, 0x164, 0x168,
        ]
        .map(|offset| reg_read(bus, offset))
    };
    let reset_interrupt_aperture_is_polling_only = |bus: &mut MachineBus| {
        assert_eq!(
            [0x0C0, 0x0C4, 0x0C8].map(|offset| reg_read(bus, offset)),
            [0; 3]
        );
    };
    let primary_pixels = [0xFF00_0001, 0xFF00_0002, 0xFF00_0003, 0xFF00_0004];
    let screen1_pixels = [0xFF10_0001, 0xFF10_0002, 0xFF10_0003, 0xFF10_0004];

    // Driver discovery must precede any access to the optional 0x300 block.
    assert_eq!(reg_read(&mut bus, 0x000), 0x4246_444F);
    assert_eq!(reg_read(&mut bus, 0x004), 2);
    let caps = reg_read(&mut bus, 0x008);
    assert_ne!(caps & (1 << 3), 0, "CAPS advertises SECOND_SCREEN");
    assert_eq!(s1_read(&mut bus, 0x00C), 4096);
    assert_eq!(s1_read(&mut bus, 0x010), 2304);
    assert_eq!(s1_read(&mut bus, 0x014), 2);
    assert_eq!(
        s1_read(&mut bus, 0x018),
        DISPLAY_SECOND_FRAMEBUFFER_BASE as u32
    );
    assert_eq!(s1_read(&mut bus, 0x01C), 0);
    assert_eq!(s1_read(&mut bus, 0x020), DISPLAY_FRAMEBUFFER_BYTES as u32);

    // Driver v1 discovery handshake, then initialize screen 0 and leave one host request open.
    assert_eq!(reg_read(&mut bus, 0x100), 2);
    reg_write(&mut bus, 0x104, 0);
    reg_write(&mut bus, 0x104, 1);
    assert_eq!(reg_read(&mut bus, 0x104), 1);
    assert_eq!(reg_read(&mut bus, 0x108) >> 16 & 0xFF, 0);
    for (offset, value) in [(0x40, 2), (0x44, 2), (0x48, 1), (0x4C, 1)] {
        reg_write(&mut bus, offset, value);
    }
    write_pixels(&mut bus, DISPLAY_FRAMEBUFFER_BASE, &primary_pixels);
    reg_write(&mut bus, 0x080, 1);
    let mut primary_frame = [0u8; 16];
    display.read_frame_into(&bus, &mut primary_frame).unwrap();
    assert_eq!(display.current_mode().width, 2);
    assert_eq!(display.frame_generation(), 1);

    // Give the primary screen a nontrivial cursor state to guard while screen 1 changes.
    for (offset, value) in [(0x210, 1), (0x214, 1), (0x218, 2), (0x224, 0xFF12_3456)] {
        reg_write(&mut bus, offset, value);
    }
    reg_write(&mut bus, 0x228, 1);
    reg_write(&mut bus, 0x230, (1 << 16) | 1);
    reg_write(&mut bus, 0x234, 1);
    let primary_cursor = display.cursor_state();
    assert!(primary_cursor.enabled);

    let primary_request = display.post_mode_request(1920, 1080, 1).unwrap();
    assert_eq!(
        display.mode_request_state().unwrap(),
        od_machine::ModeRequestState {
            seq: primary_request,
            width: 1920,
            height: 1080,
            format: 1,
            outcome: ModeRequestOutcome::Pending,
        }
    );
    let primary_event_state = event_registers(&mut bus);
    assert_eq!(
        primary_event_state[1], 1,
        "one polled primary event is queued"
    );
    reset_interrupt_aperture_is_polling_only(&mut bus);
    let primary_mode = display.current_mode();
    let primary_generation = display.frame_generation();
    let primary_mode_changes = display.mode_change_count();

    // Screen 1 is configured by the guest's mirrored registers; the framebuffer is guest-writable.
    for (offset, value) in [(0x40, 2), (0x44, 2), (0x48, 1), (0x4C, 1)] {
        s1_write(&mut bus, offset, value);
    }
    let active_status = s1_read(&mut bus, 0x070);
    assert_eq!(active_status & 1, 1);
    assert_eq!((s1_read(&mut bus, 0x060), s1_read(&mut bus, 0x064)), (2, 2));
    assert_eq!(s1_read(&mut bus, 0x06C), 8);
    write_pixels(&mut bus, DISPLAY_SECOND_FRAMEBUFFER_BASE, &screen1_pixels);
    s1_write(&mut bus, 0x080, 1);
    let mut screen1_frame = [0u8; 16];
    let first_info = display
        .read_second_frame_into(&bus, &mut screen1_frame)
        .unwrap();
    assert_eq!((first_info.mode.width, first_info.mode.height), (2, 2));
    assert_eq!(first_info.generation, 1);
    assert_eq!(
        screen1_frame,
        [1, 0, 16, 255, 2, 0, 16, 255, 3, 0, 16, 255, 4, 0, 16, 255]
    );

    // An invalid screen-1 commit changes only S1_STATUS.COMMIT_ERROR, not its active mode/frame.
    let active_screen1 = display.second_screen_state().unwrap();
    let primary_status = reg_read(&mut bus, 0x070);
    s1_write(&mut bus, 0x048, 0);
    s1_write(&mut bus, 0x04C, 1);
    let invalid_status = s1_read(&mut bus, 0x070);
    assert_eq!((invalid_status >> 8) & 0xFF, 3, "UNSUPPORTED_FORMAT");
    assert_eq!(invalid_status & 1, 1, "active mode is preserved");
    assert_eq!(reg_read(&mut bus, 0x070), primary_status);
    assert_eq!(display.second_screen_state().unwrap(), active_screen1);
    assert_eq!(
        display
            .read_second_frame_into(&bus, &mut screen1_frame)
            .unwrap(),
        first_info
    );
    assert_eq!(
        screen1_frame,
        [1, 0, 16, 255, 2, 0, 16, 255, 3, 0, 16, 255, 4, 0, 16, 255]
    );

    let generation_before_disable = display.second_screen_state().unwrap().generation;
    s1_write(&mut bus, 0x04C, 2);
    let disabled_count = display.second_screen_state().unwrap().mode_change_count;
    let disabled_status = s1_read(&mut bus, 0x070);
    assert_eq!(disabled_status & 1, 0);
    assert_eq!(disabled_status & 4, 4, "DISABLED");
    assert_eq!(
        display.read_second_frame_into(&bus, &mut screen1_frame),
        Err(DisplayReadError::NoActiveMode)
    );
    s1_write(&mut bus, 0x080, 0);
    assert_eq!(
        (s1_read(&mut bus, 0x070) >> 16) & 0xFF,
        5,
        "rejected doorbell reports NO_ACTIVE_MODE"
    );
    assert_eq!(
        display.second_screen_state().unwrap().generation,
        generation_before_disable
    );
    s1_write(&mut bus, 0x04C, 2);
    assert_eq!(
        display.second_screen_state().unwrap().mode_change_count,
        disabled_count,
        "disabling an already disabled screen is idempotent"
    );

    // Re-enable only via a successful commit, then publish the next generation.
    for (offset, value) in [(0x40, 2), (0x44, 2), (0x48, 1), (0x4C, 1)] {
        s1_write(&mut bus, offset, value);
    }
    assert_eq!(display.second_screen_state().unwrap().generation, 1);
    assert_eq!(
        display.read_second_frame_into(&bus, &mut screen1_frame),
        Err(DisplayReadError::NoFrame)
    );
    write_pixels(&mut bus, DISPLAY_SECOND_FRAMEBUFFER_BASE, &screen1_pixels);
    s1_write(&mut bus, 0x080, 1);
    assert_eq!(display.second_screen_state().unwrap().generation, 2);

    // Screen-1 operations did not touch the primary mode, cursor, frame, request, or event latch.
    assert_eq!(display.current_mode(), primary_mode);
    assert_eq!(display.frame_generation(), primary_generation);
    assert_eq!(display.mode_change_count(), primary_mode_changes);
    assert_eq!(display.cursor_state(), primary_cursor);
    assert_eq!(
        display.mode_request_state().unwrap().outcome,
        ModeRequestOutcome::Pending
    );
    assert_eq!(event_registers(&mut bus), primary_event_state);
    let mut frame_after = [0u8; 16];
    display.read_frame_into(&bus, &mut frame_after).unwrap();
    assert_eq!(frame_after, primary_frame);
    reset_interrupt_aperture_is_polling_only(&mut bus);

    let first_reset_generation = display.second_screen_state().unwrap().generation;
    let first_reset_pixel = bus
        .read_physical(
            GuestPhysicalAddress::new(DISPLAY_SECOND_FRAMEBUFFER_BASE),
            AccessWidth::Dword,
        )
        .unwrap();
    // A reset while screen 1 is active cancels the primary request and clears the shared session.
    display.reset();
    assert_eq!(display.driver_protocol(), 0);
    assert_eq!(reg_read(&mut bus, 0x104), 0);
    assert_eq!(reg_read(&mut bus, 0x140), 0);
    assert_eq!(
        reg_read(&mut bus, 0x158),
        0,
        "primary event latch is cleared"
    );
    assert_eq!(
        display.mode_request_state().unwrap().outcome,
        ModeRequestOutcome::Cancelled
    );
    assert_eq!(display.current_mode(), od_machine::DisplayMode::NONE);
    assert_eq!(
        display.second_screen_state().unwrap().mode,
        od_machine::DisplayMode::NONE
    );
    assert!(!display.second_screen_state().unwrap().disabled);
    assert_eq!(
        display.second_screen_state().unwrap().generation,
        first_reset_generation
    );
    assert_eq!(
        bus.read_physical(
            GuestPhysicalAddress::new(DISPLAY_SECOND_FRAMEBUFFER_BASE),
            AccessWidth::Dword,
        )
        .unwrap(),
        first_reset_pixel,
        "screen-1 framebuffer memory survives device reset"
    );
    assert!(!display.cursor_state().enabled);
    assert_eq!(display.cursor_state().shape, None);

    // Repeat discovery handshake and mode setup. This time reset begins from DISABLED.
    reg_write(&mut bus, 0x104, 0);
    reg_write(&mut bus, 0x104, 1);
    assert_eq!(reg_read(&mut bus, 0x108) >> 16 & 0xFF, 0);
    for (offset, value) in [(0x40, 2), (0x44, 2), (0x48, 1), (0x4C, 1)] {
        reg_write(&mut bus, offset, value);
    }
    write_pixels(&mut bus, DISPLAY_FRAMEBUFFER_BASE, &primary_pixels);
    reg_write(&mut bus, 0x080, 1);
    for (offset, value) in [(0x40, 2), (0x44, 2), (0x48, 1), (0x4C, 1)] {
        s1_write(&mut bus, offset, value);
    }
    write_pixels(&mut bus, DISPLAY_SECOND_FRAMEBUFFER_BASE, &screen1_pixels);
    s1_write(&mut bus, 0x080, 1);
    s1_write(&mut bus, 0x04C, 2);
    assert_eq!(s1_read(&mut bus, 0x070) & 4, 4);
    let disabled_reset_generation = display.second_screen_state().unwrap().generation;
    let disabled_reset_pixel = bus
        .read_physical(
            GuestPhysicalAddress::new(DISPLAY_SECOND_FRAMEBUFFER_BASE),
            AccessWidth::Dword,
        )
        .unwrap();
    let second_request = display.post_mode_request(1280, 720, 1).unwrap();
    assert_eq!(display.mode_request_state().unwrap().seq, second_request);
    display.reset();
    assert_eq!(display.driver_protocol(), 0);
    assert_eq!(
        display.mode_request_state().unwrap().outcome,
        ModeRequestOutcome::Cancelled
    );
    assert_eq!(display.current_mode(), od_machine::DisplayMode::NONE);
    let after_disabled_reset = display.second_screen_state().unwrap();
    assert_eq!(after_disabled_reset.mode, od_machine::DisplayMode::NONE);
    assert!(!after_disabled_reset.disabled);
    assert_eq!(after_disabled_reset.generation, disabled_reset_generation);
    assert_eq!(
        bus.read_physical(
            GuestPhysicalAddress::new(DISPLAY_SECOND_FRAMEBUFFER_BASE),
            AccessWidth::Dword,
        )
        .unwrap(),
        disabled_reset_pixel
    );
    assert_eq!(reg_read(&mut bus, 0x140), 0);
    assert_eq!(reg_read(&mut bus, 0x158), 0);

    // Final re-handshake/re-init restores the OS's intentional screen-1-off state.
    reg_write(&mut bus, 0x104, 0);
    reg_write(&mut bus, 0x104, 1);
    for (offset, value) in [(0x40, 2), (0x44, 2), (0x48, 1), (0x4C, 1)] {
        reg_write(&mut bus, offset, value);
    }
    for (offset, value) in [(0x40, 2), (0x44, 2), (0x48, 1), (0x4C, 1)] {
        s1_write(&mut bus, offset, value);
    }
    write_pixels(&mut bus, DISPLAY_SECOND_FRAMEBUFFER_BASE, &screen1_pixels);
    s1_write(&mut bus, 0x080, 1);
    s1_write(&mut bus, 0x04C, 2);
    let final_state = display.second_screen_state().unwrap();
    assert!(final_state.disabled);
    assert_eq!(final_state.mode, od_machine::DisplayMode::NONE);
    assert_eq!(final_state.generation, disabled_reset_generation + 1);
    assert_eq!(display.driver_protocol(), 1);
    reset_interrupt_aperture_is_polling_only(&mut bus);
}

/// Cursor registers through the public API (DISPLAY_DEVICE.md, section 15).
mod cursor {
    use super::*;

    const CURSOR_WIDTH: u64 = 0x210;
    const CURSOR_HEIGHT: u64 = 0x214;
    const CURSOR_FORMAT: u64 = 0x218;
    const CURSOR_HOTSPOT: u64 = 0x21C;
    const CURSOR_IMAGE_INDEX: u64 = 0x220;
    const CURSOR_IMAGE_DATA: u64 = 0x224;
    const CURSOR_IMAGE_COMMIT: u64 = 0x228;
    const CURSOR_STATUS: u64 = 0x20C;
    const CURSOR_POSITION: u64 = 0x230;
    const CURSOR_ENABLE: u64 = 0x234;

    #[test]
    fn caps_advertise_the_cursor_and_the_block_exists() {
        let (mut bus, display) = make_bus();
        assert_eq!(reg_read(&mut bus, 0x004), 2);
        assert_eq!(reg_read(&mut bus, 0x008), 0x7);
        assert_eq!(reg_read(&mut bus, 0x200), 64);
        assert_eq!(reg_read(&mut bus, 0x204), 64);
        assert_eq!(reg_read(&mut bus, 0x208), 4);
        assert_eq!(
            display.cursor_state(),
            CursorState {
                cursor_seq: 0,
                enabled: false,
                x: 0,
                y: 0,
                shape: None
            }
        );
        assert_eq!(
            display.read_cursor_image_into(&mut [0u8; 4]),
            Err(CursorReadError::NoShape)
        );
    }

    #[test]
    fn guest_uploads_a_shape_and_moves_it_without_publishing_a_frame() {
        let (mut bus, display) = make_bus();
        for (offset, value) in [(0x40, 8), (0x44, 8), (0x48, 1), (0x4C, 1)] {
            reg_write(&mut bus, offset, value);
        }
        for pixel in 0..64u64 {
            bus.write_physical(
                GuestPhysicalAddress::new(DISPLAY_FRAMEBUFFER_BASE + pixel * 4),
                AccessWidth::Dword,
                0xFF00_0000 | pixel,
                |_| panic!("pixel stores must not reach the callback"),
            )
            .unwrap();
        }
        reg_write(&mut bus, 0x80, 0);
        let mut frame_before = vec![0u8; 8 * 8 * 4];
        display.read_frame_into(&bus, &mut frame_before).unwrap();
        let generation = display.frame_generation();
        let changes = display.mode_change_count();

        // 2 x 2 shape, hotspot (1, 0), upload, commit, show.
        reg_write(&mut bus, CURSOR_WIDTH, 2);
        reg_write(&mut bus, CURSOR_HEIGHT, 2);
        reg_write(&mut bus, CURSOR_FORMAT, 2);
        reg_write(&mut bus, CURSOR_HOTSPOT, 1);
        reg_write(&mut bus, CURSOR_IMAGE_INDEX, 0);
        for word in [0xFF00_00FFu32, 0xFF00_FF00, 0x8000_0080, 0x0000_0000] {
            reg_write(&mut bus, CURSOR_IMAGE_DATA, word);
        }
        // Nothing is visible to the host before the commit.
        assert_eq!(display.cursor_state().shape, None);
        reg_write(&mut bus, CURSOR_IMAGE_COMMIT, 1);
        reg_write(&mut bus, CURSOR_POSITION, 3 << 16 | 5);
        reg_write(&mut bus, CURSOR_ENABLE, 1);
        assert_eq!(reg_read(&mut bus, CURSOR_STATUS), 0);

        let state = display.cursor_state();
        assert_eq!(
            (state.cursor_seq, state.enabled, state.x, state.y),
            (3, true, 5, 3)
        );
        assert_eq!(
            state.shape,
            Some(CursorShapeInfo {
                shape_seq: 1,
                width: 2,
                height: 2,
                format: 2,
                hot_x: 1,
                hot_y: 0
            })
        );
        let mut image = [0u8; 16];
        assert_eq!(
            display.read_cursor_image_into(&mut image),
            Ok(state.shape.unwrap())
        );
        assert_eq!(
            &image[..8],
            &[0xFF, 0x00, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF]
        );
        assert_eq!(
            display.read_cursor_image_into(&mut [0u8; 15]),
            Err(CursorReadError::BufferLength {
                expected: 16,
                actual: 15
            })
        );

        // The frame is untouched; movement is one register write each.
        for step in 0..100u32 {
            reg_write(&mut bus, CURSOR_POSITION, (step % 8) << 16 | (step % 8));
        }
        assert_eq!(display.frame_generation(), generation);
        assert_eq!(display.mode_change_count(), changes);
        assert!(display.has_current_frame());
        let mut frame_after = vec![0u8; 8 * 8 * 4];
        display.read_frame_into(&bus, &mut frame_after).unwrap();
        assert_eq!(frame_after, frame_before);
        assert_eq!(reg_read(&mut bus, 0x070), 0x0000_0003);
        assert_eq!(display.cursor_state().shape, state.shape);
    }

    #[test]
    fn host_reset_hides_the_cursor_and_the_guest_sees_the_power_on_block() {
        let (mut bus, display) = make_bus();
        for (offset, value) in [(0x40, 8), (0x44, 8), (0x48, 1), (0x4C, 1)] {
            reg_write(&mut bus, offset, value);
        }
        reg_write(&mut bus, CURSOR_WIDTH, 1);
        reg_write(&mut bus, CURSOR_HEIGHT, 1);
        reg_write(&mut bus, CURSOR_FORMAT, 2);
        reg_write(&mut bus, CURSOR_IMAGE_COMMIT, 1);
        reg_write(&mut bus, CURSOR_ENABLE, 1);
        let seq = display.cursor_state().cursor_seq;
        display.reset();
        let state = display.cursor_state();
        assert_eq!(
            (state.cursor_seq, state.enabled, state.shape),
            (seq + 1, false, None)
        );
        for offset in [
            CURSOR_WIDTH,
            CURSOR_HEIGHT,
            CURSOR_FORMAT,
            CURSOR_HOTSPOT,
            CURSOR_IMAGE_INDEX,
            CURSOR_STATUS,
            CURSOR_POSITION,
            CURSOR_ENABLE,
        ] {
            assert_eq!(reg_read(&mut bus, offset), 0, "offset {offset:#x}");
        }
        assert_eq!(reg_read(&mut bus, 0x008), 0x7);
        assert_eq!(reg_read(&mut bus, 0x200), 64);
    }
}
