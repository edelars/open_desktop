use GuestPhysicalAddress as G;
use od_machine::*;

struct Guest {
    bus: MachineBus,
    frame: Vec<u32>,
}

unsafe extern "C" {
    fn odfb_start(
        context: *mut std::ffi::c_void,
        read_reg: extern "C" fn(*mut std::ffi::c_void, u32) -> u32,
        write_reg: extern "C" fn(*mut std::ffi::c_void, u32, u32),
        barrier: extern "C" fn(*mut std::ffi::c_void),
        frame: *mut u32,
    ) -> i32;
    fn odfb_set_mode() -> i32;
    fn odfb_poll() -> i32;
    fn odfb_reset_pending() -> i32;
    fn odfb_present(pixels: *const u8) -> i32;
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
    if offset == 0x80 {
        // odfb.c writes its local BAR1 mapping first. Transfer the active 800×600
        // prefix to the MachineBus framebuffer before the real MMIO doorbell.
        for (index, word) in guest.frame[..480_000].iter().enumerate() {
            guest
                .bus
                .write_physical(
                    G::new(DISPLAY_FRAMEBUFFER_BASE + 4 * index as u64),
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

fn make_frame(pass: u8) -> (Vec<u8>, Vec<u8>) {
    let mut input = vec![0xcc; 3208 * 600];
    let mut expected = Vec::with_capacity(1_920_000);
    for y in 0..600usize {
        for x in 0..800usize {
            let byte = 3208 * y + 4 * x;
            input[byte..byte + 4].copy_from_slice(&[x as u8, y as u8, pass, 0xff]);
            expected.extend_from_slice(&[x as u8, y as u8, pass, 0]);
        }
    }
    (input, expected)
}

fn guest() -> (DisplayHandle, Guest) {
    let (device, handle) = DisplayDevice::new_with_handle();
    let region = |start, length, kind| {
        MemoryRegionSpec::new(
            GuestPhysicalRange::new(G::new(start), length).unwrap(),
            kind,
        )
    };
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
            frame: vec![0; DISPLAY_FRAMEBUFFER_BYTES as usize / 4],
        },
    )
}

#[test]
fn odfb_core_runs_against_machine_bus_and_recovers_without_stale_frame() {
    let (handle, mut machine) = guest();
    let frame_pointer = machine.frame.as_mut_ptr();
    let context = (&raw mut machine).cast::<std::ffi::c_void>();
    // SAFETY: callbacks run synchronously on this test thread, `machine` remains
    // alive and unmoved until odfb_stop, and the C shim has one serialized global device.
    unsafe {
        assert_eq!(
            odfb_start(context, read_reg, write_reg, barrier, frame_pointer),
            14
        );
        assert_eq!(odfb_set_mode(), 1);
        assert_eq!(
            (handle.current_mode().width, handle.current_mode().height),
            (800, 600)
        );

        for (width, height) in [(1024u32, 768u32), (800u32, 600u32)] {
            handle.post_mode_request(width, height, 1).unwrap();
            assert_eq!(odfb_poll(), 1);
            let expected = if width == 800 {
                ModeRequestOutcome::Accepted
            } else {
                ModeRequestOutcome::Rejected(DisplayRejectReason::Unsupported)
            };
            assert_eq!(handle.mode_request_state().unwrap().outcome, expected);
        }
        assert_eq!(odfb_cursor(), 1);
        let mut image = [0; 8];
        handle.read_cursor_image_into(&mut image).unwrap();
        assert_eq!(image, [4, 5, 6, 255, 7, 8, 9, 255]);
        let cursor = handle.cursor_state();
        assert_eq!((cursor.enabled, cursor.x, cursor.y), (true, 79, 91));

        let frames = [make_frame(1), make_frame(2)];
        for pass in 1..=2u8 {
            let (input, expected_frame) = &frames[(pass - 1) as usize];
            assert_eq!(odfb_present(input.as_ptr()), 1);
            let mut output = vec![0; 1_920_000];
            let frame = handle.read_frame_into(&machine.bus, &mut output).unwrap();
            assert_eq!(output, *expected_frame);
            assert_eq!(frame.generation, u64::from(pass));
            if pass == 1 {
                handle.reset();
                assert_eq!(odfb_poll(), 1);
                assert_eq!(
                    (handle.current_mode().width, handle.current_mode().height),
                    (800, 600)
                );
                assert_eq!(
                    handle.read_frame_into(&machine.bus, &mut output),
                    Err(DisplayReadError::NoFrame)
                );
                assert_eq!(odfb_reset_pending(), 1);
                assert_eq!(odfb_cursor(), 1);
                let cursor = handle.cursor_state();
                assert_eq!((cursor.enabled, cursor.x, cursor.y), (true, 79, 91));
                let mut image = [0; 8];
                handle.read_cursor_image_into(&mut image).unwrap();
                assert_eq!(image, [4, 5, 6, 255, 7, 8, 9, 255]);
            }
            if pass == 2 {
                assert_eq!(odfb_reset_pending(), 0);
            }
        }
        odfb_stop();
        assert_eq!(handle.driver_protocol(), 0);
    }
}
