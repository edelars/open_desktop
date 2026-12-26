use GuestPhysicalAddress as G;
use od_machine::*;

struct Guest {
    bus: MachineBus,
    primary_frame: Vec<u32>,
    secondary_frame: Vec<u32>,
}

unsafe extern "C" {
    fn odfb_start_single(
        context: *mut std::ffi::c_void,
        read_reg: extern "C" fn(*mut std::ffi::c_void, u32) -> u32,
        write_reg: extern "C" fn(*mut std::ffi::c_void, u32, u32),
        barrier: extern "C" fn(*mut std::ffi::c_void),
        frame: *mut u32,
    ) -> i32;
    fn odfb_start(
        context: *mut std::ffi::c_void,
        read_reg: extern "C" fn(*mut std::ffi::c_void, u32) -> u32,
        write_reg: extern "C" fn(*mut std::ffi::c_void, u32, u32),
        barrier: extern "C" fn(*mut std::ffi::c_void),
        primary_frame: *mut u32,
        secondary_frame: *mut u32,
    ) -> i32;
    fn odfb_set_mode(width: u32, height: u32) -> i32;
    fn odfb_set_second_mode(width: u32, height: u32) -> i32;
    fn odfb_poll() -> i32;
    fn odfb_pending_seq() -> u64;
    fn odfb_complete(seq: u64, reason: u32) -> i32;
    fn odfb_disable_second() -> i32;
    fn odfb_restore_second() -> i32;
    fn odfb_present_primary(pixels: *const u8, pitch: u32) -> i32;
    fn odfb_present_second(pixels: *const u8, pitch: u32) -> i32;
    fn odfb_cursor() -> i32;
    fn odfb_stop();
}

extern "C" fn read_reg(context: *mut std::ffi::c_void, offset: u32) -> u32 {
    let guest = unsafe { &mut *context.cast::<Guest>() };
    guest
        .bus
        .read_physical(
            G::new(DISPLAY_REGISTERS_BASE + offset as u64),
            AccessWidth::Dword,
        )
        .unwrap() as u32
}

extern "C" fn write_reg(context: *mut std::ffi::c_void, offset: u32, value: u32) {
    let guest = unsafe { &mut *context.cast::<Guest>() };
    if offset == 0x80 || offset == 0x380 {
        let (width_offset, height_offset, base, frame) = if offset == 0x80 {
            (0x60, 0x64, DISPLAY_FRAMEBUFFER_BASE, &guest.primary_frame)
        } else {
            (
                0x360,
                0x364,
                DISPLAY_SECOND_FRAMEBUFFER_BASE,
                &guest.secondary_frame,
            )
        };
        let width = guest
            .bus
            .read_physical(
                G::new(DISPLAY_REGISTERS_BASE + width_offset),
                AccessWidth::Dword,
            )
            .unwrap() as usize;
        let height = guest
            .bus
            .read_physical(
                G::new(DISPLAY_REGISTERS_BASE + height_offset),
                AccessWidth::Dword,
            )
            .unwrap() as usize;
        for (index, word) in frame[..width * height].iter().enumerate() {
            guest
                .bus
                .write_physical(
                    G::new(base + 4 * index as u64),
                    AccessWidth::Dword,
                    *word as u64,
                    |_| {},
                )
                .unwrap();
        }
    }
    guest
        .bus
        .write_physical(
            G::new(DISPLAY_REGISTERS_BASE + offset as u64),
            AccessWidth::Dword,
            value as u64,
            |_| {},
        )
        .unwrap();
}

extern "C" fn barrier(_context: *mut std::ffi::c_void) {
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
}

fn region(start: u64, length: u64, kind: MemoryRegionKind) -> MemoryRegionSpec {
    MemoryRegionSpec::new(
        GuestPhysicalRange::new(G::new(start), length).unwrap(),
        kind,
    )
}

fn guest() -> (DisplayHandle, Guest) {
    let (device, handle) = DisplayDevice::new_two_screens_with_handle();
    let memory_map = MachineMemoryMap::new(
        36,
        vec![
            region(0, 1_048_576, MemoryRegionKind::Ram),
            region(
                DISPLAY_SECOND_FRAMEBUFFER_BASE,
                DISPLAY_FRAMEBUFFER_BYTES,
                MemoryRegionKind::Framebuffer,
            ),
            region(
                DISPLAY_FRAMEBUFFER_BASE,
                DISPLAY_FRAMEBUFFER_BYTES,
                MemoryRegionKind::Framebuffer,
            ),
            region(
                DISPLAY_REGISTERS_BASE,
                DISPLAY_REGISTERS_BYTES,
                MemoryRegionKind::Mmio,
            ),
        ],
    )
    .unwrap();
    let bus = MachineBus::new(
        memory_map,
        RamLimits::new(1_048_576),
        vec![Box::new(device)],
        vec![MmioBinding {
            region_start: G::new(DISPLAY_REGISTERS_BASE),
            device_index: 0,
        }],
        vec![],
    )
    .unwrap();
    (
        handle,
        Guest {
            bus,
            primary_frame: vec![0; DISPLAY_FRAMEBUFFER_BYTES as usize / 4],
            secondary_frame: vec![0; DISPLAY_FRAMEBUFFER_BYTES as usize / 4],
        },
    )
}

fn guest_single() -> (DisplayHandle, Guest) {
    let (device, handle) = DisplayDevice::new_with_handle();
    let memory_map = MachineMemoryMap::new(
        36,
        vec![
            region(0, 1_048_576, MemoryRegionKind::Ram),
            region(
                DISPLAY_FRAMEBUFFER_BASE,
                DISPLAY_FRAMEBUFFER_BYTES,
                MemoryRegionKind::Framebuffer,
            ),
            region(
                DISPLAY_REGISTERS_BASE,
                DISPLAY_REGISTERS_BYTES,
                MemoryRegionKind::Mmio,
            ),
        ],
    )
    .unwrap();
    let bus = MachineBus::new(
        memory_map,
        RamLimits::new(1_048_576),
        vec![Box::new(device)],
        vec![MmioBinding {
            region_start: G::new(DISPLAY_REGISTERS_BASE),
            device_index: 0,
        }],
        vec![],
    )
    .unwrap();
    (
        handle,
        Guest {
            bus,
            primary_frame: vec![0; DISPLAY_FRAMEBUFFER_BYTES as usize / 4],
            secondary_frame: vec![0; DISPLAY_FRAMEBUFFER_BYTES as usize / 4],
        },
    )
}

fn make_frame(width: usize, height: usize, pitch: usize, pass: u8) -> (Vec<u8>, Vec<u8>) {
    let mut input = vec![0xcc; pitch * height];
    let mut expected = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let byte = pitch * y + 4 * x;
            input[byte..byte + 4].copy_from_slice(&[x as u8, y as u8, pass, 0xff]);
            expected.extend_from_slice(&[x as u8, y as u8, pass, 0]);
        }
    }
    (input, expected)
}

#[test]
fn odfb_core_runs_against_two_screen_machine_bus() {
    let (handle, mut machine) = guest();
    let primary_pointer = machine.primary_frame.as_mut_ptr();
    let secondary_pointer = machine.secondary_frame.as_mut_ptr();
    let context = (&raw mut machine).cast::<std::ffi::c_void>();
    // SAFETY: callbacks are synchronous and serialized; machine and both frame maps
    // stay alive and unmoved until the shim is stopped. This is the only test using
    // the C shim's static device state.
    unsafe {
        assert_eq!(
            odfb_start(
                context,
                read_reg,
                write_reg,
                barrier,
                primary_pointer,
                secondary_pointer
            ),
            14
        );
        assert_eq!(odfb_set_mode(800, 600), 1);
        assert_eq!(odfb_set_second_mode(640, 480), 1);
        assert_eq!(odfb_cursor(), 1);
        let cursor_state = handle.cursor_state();
        assert_eq!(
            (cursor_state.enabled, cursor_state.x, cursor_state.y),
            (true, 79, 91)
        );
        let mut cursor_image = [0; 8];
        handle.read_cursor_image_into(&mut cursor_image).unwrap();
        assert_eq!(cursor_image, [4, 5, 6, 255, 7, 8, 9, 255]);

        let old_seq = handle.post_mode_request(901, 611, 1).unwrap();
        assert_eq!(odfb_poll(), 1);
        assert_eq!(odfb_pending_seq(), old_seq);
        assert_eq!(
            handle.mode_request_state().unwrap().outcome,
            ModeRequestOutcome::Pending
        );
        let new_seq = handle.post_mode_request(1024, 700, 1).unwrap();
        assert_ne!(old_seq, new_seq);
        // The host has superseded the request already held by the driver; this late
        // response must be stale, then polling captures the replacement sequence.
        assert_eq!(odfb_complete(old_seq, 2), 1);
        assert_eq!(odfb_poll(), 1);
        assert_eq!(odfb_pending_seq(), new_seq);
        assert_eq!(odfb_complete(old_seq, 0), 0);
        assert_eq!(odfb_set_mode(1024, 700), 1);
        assert_eq!(odfb_complete(new_seq, 0), 1);
        assert_eq!(
            handle.mode_request_state().unwrap().outcome,
            ModeRequestOutcome::Accepted
        );
        assert_eq!(
            (handle.current_mode().width, handle.current_mode().height),
            (1024, 700)
        );
        handle.reset();
        assert_eq!(odfb_poll(), 1);
        assert_eq!(
            (handle.current_mode().width, handle.current_mode().height),
            (1024, 700)
        );
        let mut reset_output = vec![0; 1024 * 700 * 4];
        assert_eq!(
            handle.read_frame_into(&machine.bus, &mut reset_output),
            Err(DisplayReadError::NoFrame)
        );

        let declined = handle.post_mode_request(1100, 710, 1).unwrap();
        assert_eq!(odfb_poll(), 1);
        assert_eq!(odfb_complete(declined, 2), 1);
        assert_eq!(
            handle.mode_request_state().unwrap().outcome,
            ModeRequestOutcome::Rejected(DisplayRejectReason::Declined)
        );
        let failed = handle.post_mode_request(1110, 720, 1).unwrap();
        assert_eq!(odfb_poll(), 1);
        assert_eq!(odfb_complete(failed, 3), 1);
        assert_eq!(
            handle.mode_request_state().unwrap().outcome,
            ModeRequestOutcome::Rejected(DisplayRejectReason::Failed)
        );

        assert_eq!(odfb_set_mode(640, 480), 1);
        assert_eq!(odfb_set_second_mode(800, 600), 1);
        let primary = make_frame(640, 480, 640 * 4 + 8, 0x35);
        let second = make_frame(800, 600, 800 * 4 + 12, 0xa7);
        assert_eq!(
            odfb_present_primary(primary.0.as_ptr(), (640 * 4 + 8) as u32),
            1
        );
        assert_eq!(
            odfb_present_second(second.0.as_ptr(), (800 * 4 + 12) as u32),
            1
        );
        let mut output0 = vec![0; primary.1.len()];
        let mut output1 = vec![0; second.1.len()];
        let info0 = handle.read_frame_into(&machine.bus, &mut output0).unwrap();
        let info1 = handle
            .read_second_frame_into(&machine.bus, &mut output1)
            .unwrap();
        assert_eq!(output0, primary.1);
        assert_eq!(output1, second.1);
        assert_eq!((info0.mode.width, info0.mode.height), (640, 480));
        assert_eq!((info1.mode.width, info1.mode.height), (800, 600));
        assert_eq!(info0.generation, 1);
        assert_eq!(info1.generation, 1);
        assert_ne!(output0[2], output1[2]);

        handle.reset();
        assert_eq!(odfb_poll(), 1);
        assert_eq!(odfb_restore_second(), 1);
        assert_eq!(
            handle.read_frame_into(&machine.bus, &mut output0),
            Err(DisplayReadError::NoFrame)
        );
        assert_eq!(
            handle.read_second_frame_into(&machine.bus, &mut output1),
            Err(DisplayReadError::NoFrame)
        );
        assert_eq!(
            odfb_present_primary(primary.0.as_ptr(), (640 * 4 + 8) as u32),
            1
        );
        assert_eq!(
            odfb_present_second(second.0.as_ptr(), (800 * 4 + 12) as u32),
            1
        );
        assert_eq!(
            handle
                .read_frame_into(&machine.bus, &mut output0)
                .unwrap()
                .generation,
            2
        );
        assert_eq!(
            handle
                .read_second_frame_into(&machine.bus, &mut output1)
                .unwrap()
                .generation,
            2
        );
        assert_eq!(output0, primary.1);
        assert_eq!(output1, second.1);
        assert_eq!(odfb_cursor(), 1);

        assert_eq!(odfb_disable_second(), 1);
        assert!(handle.second_screen_state().unwrap().disabled);
        handle.reset();
        assert_eq!(odfb_poll(), 1);
        assert_eq!(odfb_restore_second(), 1);
        assert!(handle.second_screen_state().unwrap().disabled);
        assert_eq!(handle.second_screen_state().unwrap().generation, 2);
        assert_eq!(
            handle.read_second_frame_into(&machine.bus, &mut output1),
            Err(DisplayReadError::NoActiveMode)
        );
        assert_eq!(odfb_set_second_mode(800, 600), 1);
        assert_eq!(
            odfb_present_second(second.0.as_ptr(), (800 * 4 + 12) as u32),
            1
        );
        assert_eq!(
            handle
                .read_second_frame_into(&machine.bus, &mut output1)
                .unwrap()
                .generation,
            3
        );
        assert_eq!(output1, second.1);
        assert_eq!(handle.frame_generation(), 2);

        odfb_stop();
        assert_eq!(handle.driver_protocol(), 0);

        // Retain the existing one-screen profile and cursor path in the same
        // serialized test, using a fresh MachineBus and the non-secondary entry.
        let (single_handle, mut single) = guest_single();
        let single_pointer = single.primary_frame.as_mut_ptr();
        let single_context = (&raw mut single).cast::<std::ffi::c_void>();
        assert_eq!(
            odfb_start_single(single_context, read_reg, write_reg, barrier, single_pointer),
            14
        );
        assert_eq!(odfb_cursor(), 1);
        let cursor_state = single_handle.cursor_state();
        assert_eq!(
            (cursor_state.enabled, cursor_state.x, cursor_state.y),
            (true, 79, 91)
        );
        let frame = make_frame(640, 480, 640 * 4 + 8, 0x63);
        assert_eq!(
            odfb_present_primary(frame.0.as_ptr(), (640 * 4 + 8) as u32),
            1
        );
        let mut single_output = vec![0; frame.1.len()];
        assert_eq!(
            single_handle
                .read_frame_into(&single.bus, &mut single_output)
                .unwrap()
                .generation,
            1
        );
        assert_eq!(single_output, frame.1);
        odfb_stop();
        assert_eq!(single_handle.driver_protocol(), 0);
    }
}
