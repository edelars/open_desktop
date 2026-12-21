//! Differential tests of the turbo engine (experiment, branch `exp/turbo-jit`).
//!
//! Every case builds the same machine twice (RAM, four-level tables with 4 KiB and 2 MiB pages,
//! code, data, stack, a long-mode CPL0 state) and runs it
//!
//! - through the general interpreter step only: the set loop without a turbo hook (the reference
//!   semantics), see [`run_reference`], and
//! - through the turbo engine: the set loop with a turbo hook, as the board's turbo quantum runs
//!   it, see [`run_turbo`];
//!
//! then compares everything guest-visible: the whole `LongModeState` (GPRs, RIP, selectors, CR3,
//! ...) with RFLAGS compared under the definedness mask both runs report (the masks must be equal
//! too), the whole RAM byte for byte (page tables with their accessed/dirty bits included), the
//! state of the MMIO device, the RDTSC reads, the interrupt acknowledgements (when the case has a
//! source), the exit of the loop, the retired count and the other report fields.
//!
//! The programs are hand-encoded x86-64 templates (every operation form `jit::plan` admits, plus
//! a few the general path keeps), randomized by a small xorshift generator, and random
//! straight-line sequences of templates in which flag consumers only read flags the producers
//! before them define. A test checks that every template variant declared for generated code is
//! admitted by `jit::plan`, and the template tests that each such variant ran in generated code.
//!
//! Known differences have ignored tests of their own (`#[ignore = "turbo mismatch: ..."]`); their
//! templates are kept out of the other tests (`KNOWN_MISMATCHES`).

#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use super::TurboEngine;
use crate::paged_memory_adapter::{PagedCpl0SetExit, PagedCpl0SetReport};
use crate::{
    AccessWidth, BusDevice, DeviceAccess, DeviceError, GuestPhysicalAddress, GuestPhysicalRange,
    MachineBus, MachineMemoryMap, MemoryRegionKind, MemoryRegionSpec, MmioBinding, PortAddress,
    PortRange, PortRegionBinding, RamLimits,
};
use od_isa::execute::{
    ControlRegisterPolicy, Cpl0ProfileSet, GuestFpState, MovCr3Long64V1, REP_ITERATION_WORK_LIMIT,
    RunExit,
};
use od_isa::memory::PrivilegeLevel;
use od_isa::memory::{AccessContext, AccessOrigin, GuestMemory, InstructionMode, MemoryError};
use od_isa::state::{CodeSegmentDescriptorCache, StackSegmentDescriptorCache};
use od_isa::{
    ARITHMETIC_FLAGS, CliProfile, CpuActivity, HaltProfile, INTEGER_FLAGS, LongModeState, Register,
    StiProfile, StiShadow,
};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};

// ---- machine layout ------------------------------------------------------------------------------

const RAM_LEN: u64 = 0x10_0000;
const MMIO_PHYS: u64 = 0x0100_0000;
/// S7-32: a page of ROM (the firmware flash of the board).
const ROM_PHYS: u64 = 0x0110_0000;

const PML4_A: u64 = 0x1000;
const PDPT_A: u64 = 0x2000;
const PD_A: u64 = 0x3000;
const PT_A: u64 = 0x4000;
const PML4_B: u64 = 0x6000;
const PDPT_B: u64 = 0x7000;
const PD_B: u64 = 0x8000;
const PT_B: u64 = 0x9000;

/// Code: 8 pages, linear = physical.
const CODE: u64 = 0x10000;
const CODE_PAGES: u64 = 8;
/// Data: 8 pages, linear = physical in space A; in space B the same linear pages map `ALT`.
const DATA: u64 = 0x20000;
const DATA_PAGES: u64 = 8;
/// The data pointer of the programs (RBX): data pages on both sides of it.
const DATA_PTR: u64 = DATA + 0x2000;
/// The GS base: inside the data pages.
const GS_BASE: u64 = DATA + 0x5000;
/// Stack: 4 pages, RSP starts in the middle.
const STACK: u64 = 0x30000;
const STACK_TOP: u64 = STACK + 0x2000;
const IDT: u64 = 0x38000;
const HANDLER: u64 = 0x39000;
const GDT: u64 = 0x3A000;
/// Alternative frames: space B's data, remap targets.
const ALT: u64 = 0x40000;
/// The linear page that maps the MMIO page.
const MMIO_LINEAR: u64 = 0x50000;
/// A linear page whose PTE is not present.
const UNMAPPED: u64 = 0x60000;
/// The linear page that maps the ROM page.
const ROM_LINEAR: u64 = 0x63000;
/// A read-only linear page (ALT + 0x9000), followed by a writable one (ALT + 0xA000).
const READ_ONLY: u64 = 0x61000;
const AFTER_READ_ONLY: u64 = 0x62000;
/// ADR-0023 slice C5a, the CPL3 machine ([`Machine::user`]): a supervisor page (U = 0 at its PTE,
/// linear = physical in both spaces), its bytes `(i * 0x6B) ^ 0xA5`.
const SUPERVISOR: u64 = 0x64000;
/// The TSS of the CPL3 machine (its RSP0 is `KSTACK_TOP`) and the kernel stack of deliveries
/// from CPL3.
const TSS: u64 = 0x3B000;
const KSTACK: u64 = 0x3C000;
const KSTACK_TOP: u64 = KSTACK + 0x1000;
/// Linear windows onto the leaf table and the directory of space A.
const PT_WINDOW: u64 = 0x70000;
const PD_WINDOW: u64 = 0x71000;
/// PD_A[1]: a 2 MiB page over physical frame 0 (the RAM is its first MiB); the second pointer of
/// the programs, RBP, is in it, over physical `BIG_DATA`.
const BIG: u64 = 0x20_0000;
const BIG_DATA: u64 = 0x9_0000;
const BIG_PTR: u64 = BIG + BIG_DATA;
/// PML4_A[511]: a high alias of the whole low 512 GiB (the same PDPT).
const HIGH: u64 = 0xFFFF_FF80_0000_0000;

const P: u64 = 1;
const RW: u64 = 2;
/// U/S (ADR-0023 slice C5a).
const US: u64 = 4;
const PS: u64 = 1 << 7;
const NX: u64 = 1 << 63;

const CR0: u64 = 0x8001_0033;
const CR4: u64 = 0x20;
/// CR4.OSFXSR: the SSE forms of the FP member run (S7-32).
const CR4_OSFXSR: u64 = 1 << 9;
const EFER: u64 = (1 << 8) | (1 << 10) | (1 << 11);

const CF: u64 = 1;
const PF: u64 = 1 << 2;
const AF: u64 = 1 << 4;
const ZF: u64 = 1 << 6;
const SF: u64 = 1 << 7;
const OF: u64 = 1 << 11;
const IF: u64 = 1 << 9;
const DF: u64 = 1 << 10;

fn at(address: u64) -> GuestPhysicalAddress {
    GuestPhysicalAddress::new(address)
}

fn context() -> AccessContext {
    AccessContext {
        mode: InstructionMode::Long64,
        privilege: PrivilegeLevel::Ring0,
        origin: AccessOrigin::Explicit,
    }
}

// ---- the MMIO device -----------------------------------------------------------------------------

/// A page of device registers that behave like memory, with a log of every access.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MmioState {
    bytes: Vec<u8>,
    log: Vec<(bool, u64, u64, u64)>,
    /// The device's writes leave no work for the board (`BusDevice::write_needs_board_service`
    /// answers `false`, as NVRAM's); `false`: the default answer.
    quiet_writes: bool,
    /// Every access of the guest to the device is quiet (`BusDevice::quiet_accesses` answers
    /// `true`, as NVRAM's): a case that sets it does not use the interrupt line of the device
    /// ([`DeviceLine`]), which a quiet device must not have.
    quiet: bool,
}

struct MmioDevice(Arc<Mutex<MmioState>>);

fn width_bytes(width: AccessWidth) -> usize {
    match width {
        AccessWidth::Byte => 1,
        AccessWidth::Word => 2,
        AccessWidth::Dword => 4,
        AccessWidth::Qword => 8,
    }
}

/// S7-32: device registers that refuse every access (logged with the value 0).
const REFUSING: std::ops::Range<u64> = 0xFE0..0xFF0;

impl BusDevice for MmioDevice {
    fn write_needs_board_service(&self) -> bool {
        !self.0.lock().unwrap().quiet_writes
    }

    fn quiet_accesses(&self) -> bool {
        self.0.lock().unwrap().quiet
    }

    fn read(&mut self, access: DeviceAccess) -> Result<u64, DeviceError> {
        let mut state = self.0.lock().unwrap();
        let len = width_bytes(access.width);
        if REFUSING.contains(&access.offset) {
            state.log.push((false, access.offset, len as u64, 0));
            return Err(DeviceError::ReadOnly);
        }
        let offset = access.offset as usize;
        let mut value = [0u8; 8];
        value[..len].copy_from_slice(&state.bytes[offset..offset + len]);
        let value = u64::from_le_bytes(value);
        state.log.push((false, access.offset, len as u64, value));
        Ok(value)
    }

    fn write(&mut self, access: DeviceAccess, value: u64) -> Result<(), DeviceError> {
        let mut state = self.0.lock().unwrap();
        let len = width_bytes(access.width);
        if REFUSING.contains(&access.offset) {
            state.log.push((true, access.offset, len as u64, 0));
            return Err(DeviceError::ReadOnly);
        }
        let offset = access.offset as usize;
        state.bytes[offset..offset + len].copy_from_slice(&value.to_le_bytes()[..len]);
        state.log.push((true, access.offset, len as u64, value));
        Ok(())
    }
}

// ---- the deterministic generator -----------------------------------------------------------------

#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    /// A register value: often a boundary value, otherwise random bits of a random width.
    fn value(&mut self) -> u64 {
        const SPECIAL: [u64; 14] = [
            0,
            1,
            2,
            u64::MAX,
            u64::MAX - 1,
            0x7F,
            0x80,
            0xFF,
            0x7FFF,
            0x8000,
            0x7FFF_FFFF,
            0x8000_0000,
            0x7FFF_FFFF_FFFF_FFFF,
            0x8000_0000_0000_0000,
        ];
        match self.below(4) {
            0 => self.pick(&SPECIAL),
            1 => self.next() & 0xFFFF_FFFF,
            2 => self.next() & 0xFF,
            _ => self.next(),
        }
    }
}

// ---- the machine ---------------------------------------------------------------------------------

/// REG-PIN stage 10: the first port of the test device (`MmioDevice` behind ports; 16 of them).
const PORT_TEST: u16 = 0x30;

struct Machine {
    bus: MachineBus,
    state: LongModeState,
    cr3: u64,
    efer: u64,
    defined: u64,
    mmio: Arc<Mutex<MmioState>>,
    rdtsc: u64,
    /// The interrupt source of the board's hook (a source without a vector unless the case
    /// arms one; `None`: no hook).
    irq: Option<TestIrq>,
    /// The device-access count of the bus (the board hands it to its interrupt hook).
    device_accesses: Arc<std::sync::atomic::AtomicU64>,
    /// S7-32: the FP member of the set and its state (the board's Windows set has it); `None`:
    /// the set has no FP member.
    fp: Option<GuestFpState>,
    fp_sse_declared: bool,
    count_cpuid: bool,
    /// ADR-0023 slice C5a: the set has the user-mode member (the CPL3 entry), see
    /// [`Machine::user`].
    user: bool,
    /// ADR-0023 slice C5b: the set has the SYSCALL member and these MSR cells, see
    /// [`Machine::syscall`].
    msrs: Option<Msrs>,
    /// S7-32 J1c: the set has the CR8 member bound to the TPR of this local APIC, which is the
    /// interrupt source of the hook, see [`Machine::cr8`].
    lapic: Option<CaseLapic>,
    /// S7-32 J1-B: the turbo run has the board's fast transition between RDTSC quanta (an RDTSC
    /// ends the quantum, the next one gets the rest of the call's budget; the reference runs the
    /// call as one quantum), see [`run_turbo`].
    fast_quantum: bool,
    /// REG-PIN stage 10: the set has the byte port member (`with_pio_u8`): `IN AL, DX` /
    /// `OUT DX, AL` / `IN AL, imm8` / `OUT imm8, AL` reach the bus's ports instead of being
    /// refused by the general step.
    pio: bool,
}

/// S7-32 J1c: the local APIC of a machine whose set has the CR8 member (the board's Windows set):
/// the hook asks it (`LapicIrqSource`) and links the member's cell to its TPR (`Cr8TprLink`, made
/// for every call from the TPR, and flushed after the call), as the board does.
struct CaseLapic {
    apic: crate::LocalApic,
    source: crate::lapic_irq_source::LapicIrqSource,
    counters: crate::irq_source::IrqCounters,
}

impl CaseLapic {
    /// The guest-visible state of the APIC (TPR, IRR, ISR and the rest).
    fn local(&self) -> crate::local_apic::State {
        self.apic.handle().0.lock().unwrap().cpus[0].local.clone()
    }
}

/// ADR-0023 slice C5b: the guest MSR cells of the SYSCALL member (EFER, STAR, LSTAR, FMASK) and
/// IA32_KERNEL_GS_BASE (`SWAPGS` exchanges it with the GS base), carried between calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Msrs {
    efer: u64,
    star: u64,
    lstar: u64,
    mask: u64,
    kernel_gs_base: u64,
}

/// The cells of [`Msrs`] for one call of the set loop.
struct MsrCells {
    efer: std::cell::Cell<u64>,
    star: std::cell::Cell<u64>,
    lstar: std::cell::Cell<u64>,
    mask: std::cell::Cell<u64>,
    kernel_gs_base: std::cell::Cell<u64>,
}

impl MsrCells {
    fn new(msrs: Msrs) -> Self {
        Self {
            efer: msrs.efer.into(),
            star: msrs.star.into(),
            lstar: msrs.lstar.into(),
            mask: msrs.mask.into(),
            kernel_gs_base: msrs.kernel_gs_base.into(),
        }
    }

    fn values(&self) -> Msrs {
        Msrs {
            efer: self.efer.get(),
            star: self.star.get(),
            lstar: self.lstar.get(),
            mask: self.mask.get(),
            kernel_gs_base: self.kernel_gs_base.get(),
        }
    }
}

/// The interrupt source of a case and the counters of its hook.
#[derive(Debug, PartialEq, Eq)]
struct TestIrq {
    source: TestSource,
    counters: crate::irq_source::IrqCounters,
}

/// One vector pending until it is acknowledged (the loop asks at every boundary it polls; both
/// runs see the same answers).
#[derive(Debug, PartialEq, Eq)]
struct TestSource {
    pending: Option<u8>,
    acknowledged: Vec<u8>,
    /// S7-32: an interrupt line of the MMIO device (see [`DeviceLine`]).
    line: DeviceLine,
}

/// S7-32: with the device state, the source also has the vector the guest wrote into device
/// register `LINE_REGISTER` pending (0: none), until it is acknowledged: the answer of the source
/// changes by a device access, as an interrupt controller's does.
#[derive(Debug, Default)]
struct DeviceLine(Option<Arc<Mutex<MmioState>>>);

impl PartialEq for DeviceLine {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for DeviceLine {}

/// The device register of [`DeviceLine`].
const LINE_REGISTER: usize = 0xFF0;

impl crate::irq_source::BoardIrqSource for TestSource {
    // The fixture changes pending vectors only between runs, on guest device
    // accesses, or on acknowledgement; it has no asynchronous writer.
    fn stable_between_device_accesses(&self) -> bool {
        true
    }

    fn pending_vector(&self) -> Option<u8> {
        self.pending.or_else(|| {
            let device = self.line.0.as_ref()?;
            let vector = device.lock().unwrap().bytes[LINE_REGISTER];
            (vector != 0).then_some(vector)
        })
    }

    fn acknowledge(&mut self, vector: u8) {
        self.acknowledged.push(vector);
        self.pending = None;
        if let Some(device) = self.line.0.as_ref() {
            device.lock().unwrap().bytes[LINE_REGISTER] = 0;
        }
    }

    fn next_deadline_ns(&self) -> Option<u64> {
        None
    }
}

fn put(bus: &MachineBus, address: u64, bytes: &[u8]) {
    bus.physical_memory()
        .store_bytes(at(address), bytes, |_| {})
        .unwrap();
}

fn put_qword(bus: &MachineBus, address: u64, value: u64) {
    put(bus, address, &value.to_le_bytes());
}

fn get_qword(bus: &MachineBus, address: u64) -> u64 {
    let mut bytes = [0u8; 8];
    bus.physical_memory()
        .load_bytes(at(address), &mut bytes)
        .unwrap();
    u64::from_le_bytes(bytes)
}

/// The leaf entries of space A and B: the same pages except data, which B maps to `ALT`.
fn leaf_entries(space_b: bool) -> Vec<(u64, u64)> {
    let mut entries = Vec::new();
    for page in 0..CODE_PAGES {
        entries.push((CODE + page * 0x1000, CODE + page * 0x1000 | P | RW));
    }
    for page in 0..DATA_PAGES {
        let frame = if space_b { ALT } else { DATA } + page * 0x1000;
        entries.push((DATA + page * 0x1000, frame | P | RW | NX));
    }
    for page in 0..4 {
        entries.push((STACK + page * 0x1000, STACK + page * 0x1000 | P | RW | NX));
    }
    for page in [IDT, HANDLER, GDT] {
        entries.push((page, page | P | RW));
    }
    entries.push((MMIO_LINEAR, MMIO_PHYS | P | RW | NX));
    entries.push((ROM_LINEAR, ROM_PHYS | P | RW | NX));
    entries.push((READ_ONLY, (ALT + 0x9000) | P | NX));
    entries.push((AFTER_READ_ONLY, (ALT + 0xA000) | P | RW | NX));
    entries.push((PT_WINDOW, PT_A | P | RW | NX));
    entries.push((PD_WINDOW, PD_A | P | RW | NX));
    // Linear ALT pages map ALT itself (a remap target the program can also read directly).
    for page in 0..8 {
        entries.push((ALT + page * 0x1000, ALT + page * 0x1000 | P | RW | NX));
    }
    entries
}

impl Machine {
    /// The base machine: tables of both spaces, GDT, data filled from `seed`, the state at `CODE`.
    fn new(seed: u64) -> Self {
        let mmio = Arc::new(Mutex::new(MmioState {
            bytes: (0..0x1000u64)
                .map(|i| (i.wrapping_mul(0x3B) ^ (i >> 3)) as u8)
                .collect(),
            log: Vec::new(),
            quiet_writes: false,
            quiet: false,
        }));
        let regions = vec![
            MemoryRegionSpec::new(
                GuestPhysicalRange::new(at(0), RAM_LEN).unwrap(),
                MemoryRegionKind::Ram,
            ),
            MemoryRegionSpec::new(
                GuestPhysicalRange::new(at(MMIO_PHYS), 0x1000).unwrap(),
                MemoryRegionKind::Mmio,
            ),
            MemoryRegionSpec::new(
                GuestPhysicalRange::new(at(ROM_PHYS), 0x1000).unwrap(),
                MemoryRegionKind::Rom,
            ),
        ];
        let mut bus = MachineBus::new(
            MachineMemoryMap::new(36, regions).unwrap(),
            RamLimits::new(RAM_LEN),
            vec![Box::new(MmioDevice(Arc::clone(&mmio)))],
            vec![MmioBinding {
                region_start: at(MMIO_PHYS),
                device_index: 0,
            }],
            // REG-PIN stage 10: the same test device behind a port range, so the byte port
            // forms of generated code reach a device (they would be refused otherwise).
            vec![PortRegionBinding {
                range: PortRange::new(PortAddress::new(PORT_TEST), 16).unwrap(),
                device_index: 0,
            }],
        )
        .unwrap();
        // The set loop reaches the device, as it reaches the firmware's devices on the board.
        bus.serve_firmware_set_windows(&[(MMIO_PHYS, 0x1000)]);
        let rom: Vec<u8> = (0..0x1000u64)
            .map(|i| (i.wrapping_mul(0x9D) ^ (i >> 5) ^ 0x5A) as u8)
            .collect();
        bus.load_rom_bytes(at(ROM_PHYS), &rom).unwrap();
        // Tables: every entry starts with A = D = 0.
        put_qword(&bus, PML4_A, PDPT_A | P | RW);
        put_qword(&bus, PML4_A + 511 * 8, PDPT_A | P | RW);
        put_qword(&bus, PDPT_A, PD_A | P | RW);
        put_qword(&bus, PD_A, PT_A | P | RW);
        put_qword(&bus, PD_A + 8, P | RW | PS);
        put_qword(&bus, PML4_B, PDPT_B | P | RW);
        put_qword(&bus, PML4_B + 511 * 8, PDPT_B | P | RW);
        put_qword(&bus, PDPT_B, PD_B | P | RW);
        put_qword(&bus, PD_B, PT_B | P | RW);
        put_qword(&bus, PD_B + 8, P | RW | PS);
        for (linear, entry) in leaf_entries(false) {
            put_qword(&bus, PT_A + (linear >> 12) * 8, entry);
        }
        for (linear, entry) in leaf_entries(true) {
            put_qword(&bus, PT_B + (linear >> 12) * 8, entry);
        }
        // GDT: null, 64-bit ring 0 code (0x08), ring 0 data (0x10).
        put_qword(&bus, GDT + 8, 0x00AF_9B00_0000_FFFF);
        put_qword(&bus, GDT + 16, 0x00CF_9300_0000_FFFF);
        // Data: deterministic bytes in the data, ALT and big-page areas (written through the host
        // pages: byte stores of this size are slow in a debug build).
        let mut rng = Rng::new(seed ^ 0xDA7A);
        for (start, len) in [
            (DATA, DATA_PAGES * 0x1000),
            (ALT, 0x8000),
            (BIG_DATA - 0x1_0000, 0x2_0000),
        ] {
            for page in (start..start + len).step_by(0x1000) {
                let host = bus
                    .physical_memory()
                    .ram_page_host_ptr(at(page))
                    .expect("a RAM page");
                // SAFETY: the host address of a 4 KiB page of plain RAM; nothing else uses the
                // memory yet.
                let bytes = unsafe { std::slice::from_raw_parts_mut(host.cast::<u64>(), 0x200) };
                for word in bytes {
                    *word = rng.next();
                }
            }
        }
        let mut state = LongModeState {
            rip: CODE,
            rflags: 2,
            cr0: Some(CR0),
            xcr0: None,
            cr4: Some(CR4),
            cr3: Some(PML4_A),
            cs_selector: Some(0x08),
            cs_cache: Some(CodeSegmentDescriptorCache {
                base: 0,
                limit: u32::MAX,
                access: 0x9B,
                flags: 2,
            }),
            ss_selector: Some(0x10),
            ss_cache: Some(StackSegmentDescriptorCache {
                base: 0,
                limit: u32::MAX,
                access: 0x93,
                flags: 0,
            }),
            ds_selector: 0x10,
            es_selector: 0x10,
            gs_base: GS_BASE,
            gdtr: Some(od_isa::state::Gdtr {
                base: GDT,
                limit: 0x17,
            }),
            sti_shadow: Some(StiShadow::Clear),
            activity: Some(CpuActivity::Running),
            ..LongModeState::default()
        };
        state.gpr[Register::Rsp as usize] = STACK_TOP;
        state.gpr[Register::Rbx as usize] = DATA_PTR;
        state.gpr[Register::Rbp as usize] = BIG_PTR;
        let device_accesses = bus.device_access_counter();
        Self {
            bus,
            state,
            cr3: PML4_A,
            efer: EFER,
            defined: INTEGER_FLAGS,
            mmio,
            rdtsc: 0x1234_5678_9000,
            irq: Some(TestIrq {
                source: TestSource {
                    pending: None,
                    acknowledged: Vec::new(),
                    line: DeviceLine::default(),
                },
                counters: Default::default(),
            }),
            device_accesses,
            fp: None,
            fp_sse_declared: false,
            count_cpuid: false,
            user: false,
            msrs: None,
            lapic: None,
            fast_quantum: false,
            pio: false,
        }
    }

    /// S7-32 J1c: the set gets the CR8 member bound to the TPR of a software-enabled local APIC
    /// (SVR = 0x1FF) with TPR `tpr`, which is the interrupt source of the hook (instead of the
    /// test source); `request` vectors wait in its IRR.
    fn cr8(&mut self, tpr: u8, request: &[u8]) {
        let apic = crate::LocalApic::new();
        let handle = apic.handle();
        handle.set_global_enabled(true).unwrap();
        {
            let mut pair = handle.0.lock().unwrap();
            pair.cpus[0].local.svr = 0x1ff;
            pair.cpus[0].local.tpr = tpr;
        }
        for &vector in request {
            handle.request_fixed_edge(vector).unwrap();
        }
        self.irq = None;
        self.lapic = Some(CaseLapic {
            // This fixture has no asynchronous APIC writer during a run.
            source: crate::lapic_irq_source::LapicIrqSource::new(handle)
                .with_epoch(Arc::new(std::sync::atomic::AtomicU64::new(0))),
            apic,
            counters: Default::default(),
        });
    }

    /// ADR-0023 slice C5b: the set gets the SYSCALL member with its cells: EFER.SCE (also in the
    /// walker's EFER), STAR (`SYSCALL` to CS `0x08`/SS `0x10`, `SYSRETQ` to CS `0x33`/SS `0x2b`),
    /// LSTAR `lstar`, FMASK TF | IF | DF | NT (as Windows), and IA32_KERNEL_GS_BASE
    /// `kernel_gs_base` (`SWAPGS`).
    fn syscall(&mut self, lstar: u64, kernel_gs_base: u64) {
        const SCE: u64 = 1;
        self.efer |= SCE;
        self.msrs = Some(Msrs {
            efer: self.efer,
            star: (0x20 << 48) | (0x08 << 32),
            lstar,
            mask: 0x4700,
            kernel_gs_base,
        });
    }

    /// ADR-0023 slice C5a: the machine of `new` at CPL3. U = 1 in every present entry of both
    /// spaces (PML4, PDPT, PD, PT, the 2 MiB leaf) except the PTE of `SUPERVISOR`; a DPL3 data
    /// (`0x2b`) and 64-bit code (`0x33`) descriptor and a 64-bit TSS (`0x40`, RSP0 = `KSTACK_TOP`)
    /// in the GDT, the task register over it; CS `0x33`, SS/DS/ES `0x2b`; the IDT of [`Self::idt`]
    /// (an exception from CPL3 is delivered through RSP0 to `HANDLER` at CPL0, whose `HLT` ends
    /// the call); the set gets the user-mode member.
    fn user(seed: u64) -> Self {
        let mut machine = Self::new(seed);
        let bus = &machine.bus;
        for (linear, entry) in [(TSS, TSS | P | RW | NX), (KSTACK, KSTACK | P | RW | NX)] {
            put_qword(bus, PT_A + (linear >> 12) * 8, entry);
            put_qword(bus, PT_B + (linear >> 12) * 8, entry);
        }
        for table in [PML4_A, PDPT_A, PD_A, PT_A, PML4_B, PDPT_B, PD_B, PT_B] {
            let host = bus
                .physical_memory()
                .ram_page_host_ptr(at(table))
                .expect("a RAM page");
            // SAFETY: the host address of a 4 KiB page of plain RAM; nothing else uses the memory
            // yet.
            let entries = unsafe { std::slice::from_raw_parts_mut(host.cast::<u64>(), 512) };
            for entry in entries.iter_mut().filter(|entry| **entry & P != 0) {
                *entry |= US;
            }
        }
        for table in [PT_A, PT_B] {
            put_qword(
                bus,
                table + (SUPERVISOR >> 12) * 8,
                SUPERVISOR | P | RW | NX,
            );
        }
        let host = bus
            .physical_memory()
            .ram_page_host_ptr(at(SUPERVISOR))
            .expect("a RAM page");
        // SAFETY: as above.
        let bytes = unsafe { std::slice::from_raw_parts_mut(host, 0x1000) };
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = (i.wrapping_mul(0x6B) as u8) ^ 0xA5;
        }
        // GDT: user data (0x28, selector 0x2b), 64-bit user code (0x30, selector 0x33), a 64-bit
        // available TSS (0x40, 16 bytes).
        put_qword(bus, GDT + 0x28, 0x00CF_F300_0000_FFFF);
        put_qword(bus, GDT + 0x30, 0x00AF_FB00_0000_FFFF);
        let tss_low =
            0x67 | ((TSS & 0xFF_FFFF) << 16) | (0x8B << 40) | (((TSS >> 24) & 0xFF) << 56);
        put_qword(bus, GDT + 0x40, tss_low);
        put_qword(bus, GDT + 0x48, TSS >> 32);
        put_qword(bus, TSS + 4, KSTACK_TOP);
        machine.state.gdtr = Some(od_isa::state::Gdtr {
            base: GDT,
            limit: 0x4F,
        });
        machine.state.tr = Some(od_isa::TaskRegisterCache {
            selector: 0x40,
            base: TSS,
            limit: 0x67,
            access: 0x8B,
            flags: 0,
        });
        ring3(&mut machine.state);
        machine.idt();
        machine.user = true;
        machine
    }

    /// S7-32: the set gets the FP member (with a CPUID profile that declares FPU and FXSR), XMM
    /// registers random from `seed`, and CR4.OSFXSR (the SSE forms run).
    fn sse(&mut self, seed: u64) {
        let mut rng = Rng::new(seed ^ 0x55E);
        let mut fp = GuestFpState::initial();
        for xmm in &mut fp.sse.xmm {
            for half in xmm.chunks_mut(8) {
                half.copy_from_slice(&rng.value().to_le_bytes());
            }
        }
        self.fp = Some(fp);
        // TURBO_AVX A6: OSXSAVE set so VEX forms run in both paths of the harness.
        self.state.cr4 = self.state.cr4.map(|cr4| cr4 | CR4_OSFXSR | (1 << 18));
    }

    fn code(&mut self, address: u64, bytes: &[u8]) {
        put(&self.bus, address, bytes);
    }

    /// An IDT whose gates 0..64 lead to `HANDLER`, which is a `HLT`.
    fn idt(&mut self) {
        for vector in 0..64u64 {
            let mut gate = [0u8; 16];
            gate[0..2].copy_from_slice(&(HANDLER as u16).to_le_bytes());
            gate[2..4].copy_from_slice(&0x08u16.to_le_bytes());
            gate[5] = 0x8E;
            gate[6..8].copy_from_slice(&((HANDLER >> 16) as u16).to_le_bytes());
            put(&self.bus, IDT + vector * 16, &gate);
        }
        put(&self.bus, HANDLER, &[0xF4]);
        self.state.idtr = Some(od_isa::state::Idtr {
            base: IDT,
            limit: 64 * 16 - 1,
        });
    }

    /// The whole RAM (read through the host pages: `load_bytes` of all of it is slow in a debug
    /// build).
    fn ram(&self) -> Vec<u8> {
        let memory = self.bus.physical_memory();
        let mut image = Vec::with_capacity(RAM_LEN as usize);
        for page in 0..RAM_LEN >> 12 {
            let host = memory
                .ram_page_host_ptr(at(page << 12))
                .expect("a RAM page");
            // SAFETY: the host address of a 4 KiB page of plain RAM, alive with `memory`; nothing
            // writes the RAM while the test reads it (the loop has returned).
            image.extend_from_slice(unsafe { std::slice::from_raw_parts(host, 0x1000) });
        }
        image
    }
}

/// The CPU profile of a set with the FP member (it declares FPU and FXSR, which the member needs).
const FP_CPUID: od_isa::cpuid::CpuidProfile = od_isa::cpuid::CpuidProfile::X8664V1Stage4A;

/// The CPL0 set of the tests: the members the board's unified loop has for these programs, the FP
/// member over `fp` when given, with `user` the user-mode member (the CPL3 entry, ADR-0023 slice
/// C5a), with `msrs` the SYSCALL member and its cells (slice C5b).
fn with_set<R>(
    fp: Option<(&RefCell<GuestFpState>, bool)>,
    fp_sse_declared: bool,
    user: bool,
    msrs: Option<&MsrCells>,
    cr8: Option<&std::cell::Cell<u8>>,
    pio: bool,
    f: impl FnOnce(&Cpl0ProfileSet<'_>) -> R,
) -> R {
    let (cli, sti, halt) = (
        CliProfile::NonPviLong64V1,
        StiProfile::NonPviLong64V1,
        HaltProfile::Long64V1,
    );
    let set = Cpl0ProfileSet::new(ControlRegisterPolicy::Cpl0BaseLong64V1)
        .with_cli(&cli)
        .with_sti(&sti)
        .with_halt(&halt)
        .with_cpu_owned_cr3(MovCr3Long64V1)
        .with_rdtsc()
        .with_popf_cpl0();
    let set = match fp {
        Some((cell, count_cpuid)) => set
            .with_cpuid(if count_cpuid {
                &od_isa::cpuid::CpuidProfile::OdX8664V2Windows
            } else if fp_sse_declared {
                &od_isa::cpuid::CpuidProfile::X8664V1Stage4AExt2
            } else {
                &FP_CPUID
            })
            .with_fp_state(cell),
        None => set,
    };
    let set = if user { set.with_user_mode() } else { set };
    let set = match msrs {
        Some(cells) => set
            .with_syscall()
            .with_msr_efer_write(&cells.efer)
            .with_msr_star_write(&cells.star)
            .with_msr_lstar_write(&cells.lstar)
            .with_msr_syscall_mask_write(&cells.mask)
            .with_msr_kernel_gs_base_write(&cells.kernel_gs_base),
        None => set,
    };
    let set = match cr8 {
        Some(cell) => set.with_cr8_tpr(cell),
        None => set,
    };
    // REG-PIN stage 10: the byte port member, when a case reaches a device through ports.
    let set = if pio { set.with_pio_u8() } else { set };
    f(&set)
}

// ---- the two loop entries (keep every call of them here) ---------------------------------------

/// The interrupt hook of a machine with a source, in the board's form (the device-access count of
/// the bus, nothing polled yet); with the local APIC of [`Machine::cr8`] its source and the CR8
/// link `cr8`.
fn irq_hook<'a>(
    irq: &'a mut Option<TestIrq>,
    lapic: &'a mut Option<CaseLapic>,
    cr8: Option<&'a crate::irq_source::Cr8TprLink<'a>>,
    device_accesses: &'a std::sync::atomic::AtomicU64,
) -> Option<crate::irq_source::IrqBoundaryHook<'a>> {
    if let Some(lapic) = lapic.as_mut() {
        return Some(crate::irq_source::IrqBoundaryHook {
            source: &mut lapic.source,
            counters: &mut lapic.counters,
            delivered_mirror: None,
            boundary_flags: crate::irq_source::boundary_flags(false, cr8),
            device_accesses: Some(device_accesses),
            polled: None,
            observation_policy: crate::irq_source::IrqObservationPolicy::CacheableOnly,
            cr8,
        });
    }
    irq.as_mut().map(|irq| crate::irq_source::IrqBoundaryHook {
        source: &mut irq.source,
        counters: &mut irq.counters,
        delivered_mirror: None,
        boundary_flags: 0,
        device_accesses: Some(device_accesses),
        polled: None,
        observation_policy: crate::irq_source::IrqObservationPolicy::CacheableOnly,
        cr8: None,
    })
}

/// S7-32 J1c: the CR8 cell of one call and its link to the TPR of the machine's local APIC (the
/// cell starts at TPR[7:4], as the board's link makes it for each call).
fn cr8_link<'c>(
    machine: &Machine,
    cell: &'c std::cell::Cell<u8>,
) -> Option<crate::irq_source::Cr8TprLink<'c>> {
    machine
        .lapic
        .as_ref()
        .map(|lapic| crate::irq_source::Cr8TprLink::new(cell, lapic.apic.handle()))
}

/// One call of the set loop without a turbo hook: the general step only (the reference).
fn run_reference(machine: &mut Machine, budget: u64) -> PagedCpl0SetReport {
    let mut tsc = machine.rdtsc;
    let fp = machine.fp.take().map(RefCell::new);
    let msrs = machine.msrs.map(MsrCells::new);
    let cell = std::cell::Cell::new(0);
    let link = cr8_link(machine, &cell);
    let cr8 = link.as_ref().map(|_| &cell);
    let report = with_set(
        fp.as_ref().map(|cell| (cell, machine.count_cpuid)),
        machine.fp_sse_declared,
        machine.user,
        msrs.as_ref(),
        cr8,
        machine.pio,
        |set| {
            let mut source = || {
                tsc += 1000;
                tsc
            };
            crate::paged_memory_adapter::run_cpl0_set_paged_2m_ram_with_cpuid_boundary(
                &mut machine.state,
                &mut machine.bus,
                machine.cr3,
                machine.efer,
                context(),
                budget,
                machine.defined,
                set,
                Some(&mut source),
                || false,
                |_| {},
                false,
                false,
                irq_hook(
                    &mut machine.irq,
                    &mut machine.lapic,
                    link.as_ref(),
                    &machine.device_accesses,
                ),
            )
        },
    );
    // A CR8 write retired as the last instruction reaches the TPR after the call (the board).
    if let Some(link) = &link {
        link.flush();
    }
    machine.rdtsc = tsc;
    machine.fp = fp.map(RefCell::into_inner);
    machine.msrs = msrs.as_ref().map(MsrCells::values);
    report
}

/// One call of the set loop with a turbo hook (the board's turbo quantum; with
/// [`Machine::fast_quantum`] the fast transition between RDTSC quanta: every RDTSC of generated code
/// ends a quantum and the next one gets the rest of the call's budget, so the call retires what the
/// reference's one quantum retires; the report counts every quantum of the call).
fn run_turbo(machine: &mut Machine, engine: &mut TurboEngine, budget: u64) -> PagedCpl0SetReport {
    run_turbo_with_stop(machine, engine, budget, None)
}

fn run_turbo_with_stop(
    machine: &mut Machine,
    engine: &mut TurboEngine,
    budget: u64,
    native_stop: Option<&std::sync::atomic::AtomicU8>,
) -> PagedCpl0SetReport {
    let mut tsc = machine.rdtsc;
    let fp = machine.fp.take().map(RefCell::new);
    let msrs = machine.msrs.map(MsrCells::new);
    let cell = std::cell::Cell::new(0);
    let link = cr8_link(machine, &cell);
    let cr8 = link.as_ref().map(|_| &cell);
    // The instructions of the quanta before the current one.
    let mut used = 0u64;
    let mut fast = |end: super::FastQuantumEnd,
                    _: Option<&dyn crate::irq_source::BoardIrqSource>|
     -> Option<super::FastQuantumStart> {
        let total = used + end.retired;
        if total >= budget {
            return None;
        }
        used = total;
        Some(super::FastQuantumStart {
            budget: budget - used,
            cut_by_deadline: false,
            fresh_source: false,
            tsc: 0,
        })
    };
    let fast_quantum = machine.fast_quantum;
    let mut report = with_set(
        fp.as_ref().map(|cell| (cell, machine.count_cpuid)),
        machine.fp_sse_declared,
        machine.user,
        msrs.as_ref(),
        cr8,
        machine.pio,
        |set| {
            let mut source = || {
                tsc += 1000;
                tsc
            };
            crate::paged_memory_adapter::run_cpl0_set_paged_turbo(
                &mut machine.state,
                &mut machine.bus,
                machine.cr3,
                machine.efer,
                context(),
                budget,
                machine.defined,
                set,
                Some(&mut source),
                || false,
                |_| {},
                irq_hook(
                    &mut machine.irq,
                    &mut machine.lapic,
                    link.as_ref(),
                    &machine.device_accesses,
                ),
                super::TurboHook {
                    engine,
                    exact_irq_poll: false,
                    short_quantum: false,
                    tick: None,
                    fast_quantum: if fast_quantum { Some(&mut fast) } else { None },
                    native_stop,
                    kick_peer: None,
                },
                None,
            )
        },
    );
    // The report counts the instructions of the last quantum.
    report.instructions_executed += used;
    // A CR8 write retired as the last instruction reaches the TPR after the call (the board).
    if let Some(link) = &link {
        link.flush();
    }
    machine.rdtsc = tsc;
    machine.fp = fp.map(RefCell::into_inner);
    machine.msrs = msrs.as_ref().map(MsrCells::values);
    report
}

fn scalar_helper_env<'a>(
    machine: &'a Machine,
    quantum_base: &mut u64,
    instruction_budget: &mut u64,
) -> super::RunEnv<'a> {
    let paging = crate::page_walk::Long64ProbeConfig::new(CR0, machine.cr3, CR4, machine.efer)
        .expect("test paging configuration");
    super::RunEnv {
        ram: machine.bus.physical_memory(),
        paging,
        context: context(),
        engine: std::ptr::null_mut(),
        rdtsc: None,
        parallel_rdtsc: None,
        fast: None,
        irq: None,
        executed_at_start: 0,
        quantum_base,
        instruction_budget,
        cpl: 0,
        mode: super::CodeMode::Supervisor,
        tick: None,
        tsc_next: None,
        fp: None,
        fp_sse_declared: false,
        mmio: None,
        port: None,
        cr8: None,
        native_stop: None,
        kick_peer: None,
        privileged: None,
    }
}

/// Call the production scalar memory helper with a reusable `RunEnv`, keeping only helper and
/// table-watch/TLB-fill work in repeated measurement batches.
fn call_scalar_mem_helper(
    engine: &mut TurboEngine,
    env: &mut super::RunEnv<'_>,
    address: u64,
    write: bool,
    value: u64,
) -> (u64, u64) {
    env.engine = engine as *mut _;
    engine.ctx.env = (env as *mut super::RunEnv<'_>).cast();
    let op = 8 | if write { super::OP_WRITE } else { 0 };
    // SAFETY: the context and RunEnv pointers remain valid for this synchronous helper call;
    // the helper's engine pointer is set to the same uniquely borrowed engine.
    let result = unsafe { super::mem_helper(&mut *engine.ctx, address, op, value, CODE) };
    (result.value, result.status)
}

/// One-shot convenience wrapper for focused scalar memory behavior tests.
fn run_scalar_mem_helper(
    machine: &Machine,
    engine: &mut TurboEngine,
    address: u64,
    write: bool,
    value: u64,
) -> (u64, u64) {
    let mut quantum_base = 0;
    let mut instruction_budget = 1;
    let mut env = scalar_helper_env(machine, &mut quantum_base, &mut instruction_budget);
    call_scalar_mem_helper(engine, &mut env, address, write, value)
}

// ---- engines -------------------------------------------------------------------------------------

/// Engines are reused (one code arena each, never unmapped): a test takes one, resets it for its
/// memory and gives it back.
static POOL: Mutex<Vec<Box<TurboEngine>>> = Mutex::new(Vec::new());

struct Engine {
    engine: Option<Box<TurboEngine>>,
    reusable: bool,
}

impl Engine {
    fn take(machine: &Machine) -> Self {
        Self::take_order(machine, super::MemoryOrder::Relaxed)
    }

    fn take_order(machine: &Machine, order: super::MemoryOrder) -> Self {
        let reusable = order == super::MemoryOrder::Relaxed;
        let pooled = reusable.then(|| POOL.lock().unwrap().pop()).flatten();
        let mut engine = pooled.unwrap_or_else(|| {
            let arena = super::test_arena().expect("test arena");
            if reusable {
                TurboEngine::new(arena).expect("turbo engine")
            } else {
                TurboEngine::new_for_vcpu_order(0, order, arena).expect("turbo engine")
            }
        });
        engine.reset(machine.bus.physical_memory());
        engine.stats = super::TurboStats::default();
        Self {
            engine: Some(engine),
            reusable,
        }
    }

    /// A new engine (it goes to the pool afterwards).
    fn fresh(machine: &Machine, order: super::MemoryOrder) -> Self {
        let arena = super::test_arena().expect("test arena");
        let mut engine = if order == super::MemoryOrder::Relaxed {
            TurboEngine::new(arena).expect("turbo engine")
        } else {
            TurboEngine::new_for_vcpu_order(0, order, arena).expect("turbo engine")
        };
        engine.reset(machine.bus.physical_memory());
        // Match `take_order`: report the work of the case, not engine initialization.
        engine.stats = super::TurboStats::default();
        Self {
            engine: Some(engine),
            reusable: order == super::MemoryOrder::Relaxed,
        }
    }

    fn get(&mut self) -> &mut TurboEngine {
        self.engine.as_deref_mut().unwrap()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(mut engine) = self.engine.take() {
            // RIP-hit diagnostics are opt-in per test/run; never return that runtime state to the
            // shared test-engine pool where an unrelated case could inherit it.
            engine.clear_guest_rip_hits_for_test();
            if self.reusable {
                if let Ok(mut pool) = POOL.lock() {
                    pool.push(engine);
                }
            }
        }
    }
}

#[test]
fn case_check_runs_against_both_memory_orders() {
    let program = [0x48, 0xB8, 7, 0, 0, 0, 0, 0, 0, 0, 0xF4]; // mov rax, 7; hlt
    let prepare = |machine: &mut Machine| machine.code(CODE, &program);
    let (relaxed, tso) = Case::new("both memory orders", 0x2c, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.state.activity, Some(CpuActivity::Halted));
        assert_eq!(outcome.state.gpr[usize::from(RAX)], 7);
        assert!(outcome.stats.compiled_instructions > 0);
    }
}

#[test]
fn relaxed_turbo_words_match_two_way_baselines() {
    fn signature(program: &[u8], sse: bool, explicit_relaxed: bool) -> (usize, u64) {
        let mut machine = Machine::new(0x2c);
        machine.code(CODE, program);
        if sse {
            machine.sse(0x33);
        }
        let mut engine = if explicit_relaxed {
            TurboEngine::new_for_vcpu_order(
                0,
                super::MemoryOrder::Relaxed,
                super::test_arena().expect("test arena"),
            )
        } else {
            TurboEngine::new(super::test_arena().expect("test arena"))
        }
        .expect("turbo engine");
        let report = run_turbo(&mut machine, &mut engine, 64);
        assert!(report.instructions_executed > 0);
        assert!(engine.stats.compiled_instructions > 0);
        assert_eq!(engine.memory_order(), super::MemoryOrder::Relaxed);
        let words = engine.arena.used / std::mem::size_of::<u32>();
        // SAFETY: the engine owns this executable mapping and `used` covers initialized words.
        let words_ref =
            unsafe { std::slice::from_raw_parts(engine.arena.base as *const u32, words) };
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for word in words_ref {
            for byte in word.to_le_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
            }
        }
        (words, hash)
    }

    // FNV-1a over initialized AArch64 words. Compared with pre-M1c HEAD 63ee40f,
    // the two-way lookup stub adds four words and changes the whole-arena hash.
    // The blocks cover scalar, SSE, LOCK/CMPXCHG16B fallback, and a backward branch.
    // Branch `perf-exp` changed only the "branch" words (same count): its JNZ and the
    // fall-through to the HLT are jumps to blocks of the same code page (link sites); once a
    // target block is translated, the first word of the site's lookup path is patched into a
    // direct branch to it (`TurboEngine::patch_link`), so the arena's words differ. The other
    // programs end in HLT without a direct jump: their words are unchanged.
    // REG-PIN stage 7 added the crossing path of a 16-byte SSE access (`SseForm::Move128`): the
    // "sse" words grow by the crossing check and the helper call of both directions (their
    // comparison against the general step is in `sse_accesses_across_*` tests).
    // The pinned guest registers (`jit::PIN`) changed every baseline: the entry trampoline loads
    // and `exit_common` stores the pinned registers, the lookup stubs load the table pointer from
    // the context, the exits pass their RIP in x16, every helper call (the memory slow stubs of
    // every block) stores and loads the pinned registers around the call, and the templates read
    // and write pinned registers in place. The build with feature `turbo-frame-pointer` leaves R9
    // unpinned and has baselines of its own (the second pair). On a change, the failure message
    // lists the signatures of the build under test in the order of the cases.
    // The 4096-entry data TLB changes the index UBFX in memory templates without changing
    // their length or the branch-only program.
    // Deferred FPSR adds six stub words (entry clear and exit restore), plus five
    // before each helper BLR; arena commits round each generated region to 16 bytes.
    let cases: [(&str, &[u8], bool, (usize, u64), (usize, u64)); 4] = [
        (
            "scalar",
            &[
                0x48, 0xbe, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, // mov rsi, DATA
                0x48, 0x8b, 0x06, // mov rax, [rsi]
                0x48, 0x83, 0xc0, 0x01, // add rax, 1
                0x48, 0x89, 0x06, // mov [rsi], rax
                0xf4,
            ],
            false,
            (244, 0x5190_9474_9de5_57dd),
            (236, 0xc366_e8bb_ce2e_5d14),
        ),
        (
            "sse",
            &[
                0x48, 0xbe, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, // mov rsi, DATA
                0xf3, 0x0f, 0x6f, 0x06, // movdqu xmm0, [rsi]
                0xf3, 0x0f, 0x7f, 0x06, // movdqu [rsi], xmm0
                0xf4,
            ],
            true,
            (312, 0x8766_d98d_d9d6_53c0),
            (300, 0x5e3d_5135_cc63_9d1c),
        ),
        (
            "locked",
            &[
                0x48, 0xbe, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, // mov rsi, DATA
                0x48, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // mov rax, 1
                0xf0, 0x48, 0x01, 0x06, // lock add [rsi], rax
                0xf0, 0x48, 0x0f, 0xc7, 0x0e, // lock cmpxchg16b [rsi]
                0xf4,
            ],
            false,
            (244, 0xff3f_5bd4_dc40_afb6),
            (236, 0x2bd4_5485_1d5d_d7ed),
        ),
        (
            "branch",
            &[0xb9, 0x02, 0x00, 0x00, 0x00, 0xff, 0xc9, 0x75, 0xfc, 0xf4],
            false,
            (140, 0x6aff_803c_2bed_15c5),
            (136, 0x47d1_d86a_1aa5_57e6),
        ),
    ];
    let mut actual = Vec::new();
    let mut expected = Vec::new();
    for (name, program, sse, default_build, frame_pointer_build) in cases {
        let default = signature(program, sse, false);
        let explicit = signature(program, sse, true);
        assert_eq!(default, explicit, "default order differs for {name}");
        actual.push((name, default.0, format!("{:#018x}", default.1)));
        let (words, hash) = if cfg!(feature = "turbo-frame-pointer") {
            frame_pointer_build
        } else {
            default_build
        };
        expected.push((name, words, format!("{hash:#018x}")));
    }
    assert_eq!(
        actual, expected,
        "the generated words changed (word count, FNV-1a hash per case)"
    );
}

#[test]
fn tso_scalar_sse_and_fence_templates_emit_expected_barriers() {
    let program = [
        0x48, 0xbe, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, // mov rsi, DATA
        0x48, 0x8b, 0x06, // mov rax, [rsi]
        0x48, 0x89, 0x06, // mov [rsi], rax
        0xf3, 0x0f, 0x6f, 0x06, // movdqu xmm0, [rsi]
        0xf3, 0x0f, 0x7f, 0x06, // movdqu [rsi], xmm0
        0x0f, 0xae, 0xf0, // mfence
        0x0f, 0xae, 0xf8, // sfence
        0x0f, 0xae, 0xe8, // lfence
        0xf4, // hlt
    ];
    let mut machine = Machine::new(0x2c);
    machine.code(CODE, &program);
    machine.sse(0x33);
    let mut engine = TurboEngine::new_for_vcpu_order(
        0,
        super::MemoryOrder::Tso,
        super::test_arena().expect("test arena"),
    )
    .expect("turbo engine");

    let report = run_turbo(&mut machine, &mut engine, 64);
    assert!(report.instructions_executed > 0);
    assert!(engine.stats.compiled_instructions > 0);
    let words_count = engine.arena.used / std::mem::size_of::<u32>();
    // SAFETY: the engine owns this executable mapping and `used` covers initialized words.
    let words = unsafe { std::slice::from_raw_parts(engine.arena.base as *const u32, words_count) };

    // The scalar MOVs load straight into and store straight from RAX's pinned host register
    // (`jit::PIN`); the SSE forms below still go through x9/x10.
    let rax = super::jit::PIN[Register::Rax as usize];
    assert_ne!(rax, 0, "RAX is pinned");
    let ldapr_rax_x13 = 0xF8BF_C000 | (13 << 5) | rax;
    let stlr_rax_x13 = 0xC89F_FC00 | (13 << 5) | rax;
    let ordinary_load = od_jit::arm64::a64::ldr_reg(8, rax, 12, 14);
    let ordinary_store = od_jit::arm64::a64::str_reg(8, rax, 12, 14);
    assert!(
        words.contains(&ldapr_rax_x13),
        "missing LDAPR X{rax} (RAX), [X13]"
    );
    assert!(
        words.contains(&stlr_rax_x13),
        "missing STLR X{rax} (RAX), [X13]"
    );
    assert!(
        words
            .windows(2)
            .any(|pair| pair == [ordinary_load, 0xD503_39BF]),
        "unaligned load fallback lacks ISHLD"
    );
    assert!(
        words
            .windows(2)
            .any(|pair| pair == [0xD503_3ABF, ordinary_store]),
        "unaligned store fallback lacks ISHST"
    );
    assert!(
        words
            .windows(2)
            .any(|pair| { pair == [od_jit::arm64::a64::ldp(9, 10, 13, 0), 0xD503_39BF] }),
        "SSE load lacks ISHLD"
    );
    assert!(
        words
            .windows(2)
            .any(|pair| { pair == [0xD503_3ABF, od_jit::arm64::a64::stp(9, 10, 13, 0)] }),
        "SSE store lacks ISHST"
    );
    assert_eq!(words.iter().filter(|&&word| word == 0xD503_3BBF).count(), 2);
    assert!(words.contains(&0xD503_39BF), "LFENCE lacks ISHLD");
    assert!(words.contains(&od_jit::arm64::a64::and_imm(true, 15, 13, 7).unwrap()));
    assert!(words.iter().any(|word| word & 0xFF00_001F == 0xB500_000F));
}

#[test]
fn tso_lfence_alone_emits_exactly_one_ishld_barrier() {
    let program = [0x0f, 0xae, 0xe8, 0xf4]; // lfence; hlt
    let mut machine = Machine::new(0x2c);
    machine.code(CODE, &program);
    let mut engine = TurboEngine::new_for_vcpu_order(
        0,
        super::MemoryOrder::Tso,
        super::test_arena().expect("test arena"),
    )
    .expect("turbo engine");

    let report = run_turbo(&mut machine, &mut engine, 8);
    assert!(report.instructions_executed > 0);
    assert_eq!(engine.stats.compiled_instructions, 1);
    let words_count = engine.arena.used / std::mem::size_of::<u32>();
    // SAFETY: the engine owns this executable mapping and `used` covers initialized words.
    let words = unsafe { std::slice::from_raw_parts(engine.arena.base as *const u32, words_count) };
    assert_eq!(words.iter().filter(|&&word| word == 0xD503_39BF).count(), 1);
    assert!(!words.contains(&0xD503_3ABF));
    assert!(!words.contains(&0xD503_3BBF));
}

#[test]
fn xmm_dirty_home_is_spilled_before_atomic_tlb_retry() {
    use od_jit::arm64::a64;

    // xorps xmm0,xmm0; xchg [rbx],rax; movups [rbx+16],xmm0; hlt.
    // Only compile these guest bytes: no generated code or guest is executed.
    let mut page = [0u8; 4096];
    page[..11].copy_from_slice(&[
        0x0f, 0x57, 0xc0, 0x48, 0x87, 0x03, 0x0f, 0x11, 0x43, 0x10, 0xf4,
    ]);
    let mut engine = TurboEngine::new_for_vcpu_order(
        0,
        super::MemoryOrder::Tso,
        super::test_arena().expect("test arena"),
    )
    .expect("turbo engine");
    match super::jit::compile_limited(
        &mut engine,
        CODE,
        CODE >> 12,
        page.as_ptr(),
        context(),
        super::CodeMode::Supervisor,
        3,
        None,
    ) {
        super::jit::Compiled::Block(_, count, _) => assert_eq!(count, 3),
        _ => panic!("expected one three-instruction block"),
    }
    let count = engine.arena.used / std::mem::size_of::<u32>();
    // SAFETY: the engine owns this mapping, and `used` covers initialized words.
    let words = unsafe { std::slice::from_raw_parts(engine.arena.base as *const u32, count) };
    let check = words
        .iter()
        .position(|&w| w == a64::ubfx(true, 14, 12, 12, super::TLB_BITS))
        .expect("atomic TLB check");
    let spill = a64::str_q(16, 16, 0);
    let spill_at = words[..check]
        .iter()
        .rposition(|&w| w == spill)
        .expect("dirty XMM0 must be spilled before atomic TLB check");
    assert!(
        words.iter().enumerate().any(|(i, &word)| {
            if word & 0xfc00_0000 != 0x1400_0000 {
                return false;
            }
            let offset = ((word << 6) as i32 >> 6) as isize;
            let target = i as isize + offset;
            offset < 0 && target > spill_at as isize && target <= check as isize
        }),
        "atomic retry must target after the spill and no later than the TLB check"
    );
}

#[test]
fn tso_locked_templates_match_general_step_and_emit_ordered_lse() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, DATA + 16);
    // Cover narrow and wide locked ALU operations with negative displacements. The byte form is
    // deliberately unaligned and must exit before the instruction to the general LOCK gate.
    for (size, displacement, value) in [(1, -1, 1), (2, -2, 3), (4, -4, 5), (8, -8, 7)] {
        asm.op(
            &[0xF0],
            size,
            &[if size == 1 { 0x80 } else { 0x81 }],
            0,
            Rm::M(RSI, displacement),
            &imm(if size == 8 { 4 } else { size }, value),
        );
    }
    // Every wider width also takes the pre-instruction split-lock fallback when unaligned.
    for size in [2, 4, 8] {
        asm.op(
            &[0xF0],
            size,
            &[0x81],
            0,
            Rm::M(RSI, -1),
            &imm(if size == 8 { 4 } else { size }, 1),
        );
    }
    // A cross-page locked operand also exits before execution and uses the general split-lock
    // path. Both pages are mapped RAM in this fixture.
    asm.mov_imm(RSI, DATA + 0xFFF);
    asm.op(&[0xF0], 8, &[0x81], 0, Rm::M(RSI, 0), &imm(4, 1));
    asm.mov_imm(RSI, DATA + 16);
    asm.mov_imm(RCX, 5);
    asm.op(&[0xF0], 8, &[0x0F, 0xAB], RCX, Rm::M(RSI, -8), &[]); // lock bts => LDSETAL
    asm.op(&[], 1, &[0x0F, 0x92], 0, Rm::R(R12), &[]); // setc immediately
    asm.op(&[0xF0], 8, &[0x0F, 0xBA], 6, Rm::M(RSI, -8), &[5]); // lock btr => LDCLRAL
    asm.mov_imm(RCX, u64::MAX);
    asm.op(&[0xF0], 8, &[0x0F, 0xAB], RCX, Rm::M(RSI, -8), &[]); // negative bit offset
    asm.op(&[0xF0], 8, &[0x0F, 0xBB], RCX, Rm::M(RSI, -8), &[]); // lock btc => LDEORAL
    asm.mov_imm(RBX, 0x1122_3344_5566_7788);
    asm.op(&[0xF0], 8, &[0x0F, 0xC1], RBX, Rm::M(RSI, -8), &[]); // lock xadd
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(RSI, -8), &[]);
    asm.mov_imm(RBX, 0x8877_6655_4433_2211);
    asm.op(&[0xF0], 8, &[0x0F, 0xB1], RBX, Rm::M(RSI, -8), &[]); // cmpxchg success
    asm.op(&[], 2, &[0x31], RAX, Rm::R(RAX), &[]); // force cmpxchg failure
    asm.op(&[0xF0], 8, &[0x0F, 0xB1], RBX, Rm::M(RSI, -8), &[]);
    asm.op(&[], 8, &[0x89], RAX, Rm::R(R13), &[]); // save observed old value before RAX reuse
    asm.op(&[], 1, &[0x0F, 0x95], 0, Rm::R(RDI), &[]); // setnz immediately
    asm.op(&[], 8, &[0x87], RBX, Rm::M(RSI, -8), &[]); // xchg (implicitly locked)
    // Narrow CMPXCHG failure cases save returned AL/AX/EAX before later instructions reuse RAX.
    asm.mov_imm(RSI, DATA + 0x90);
    for (size, disp, initial, saved) in [
        (1, -1, 0x55, R8),
        (2, -2, 0x1234, R9),
        (4, -4, 0x1234_5678, R10),
    ] {
        asm.mov_imm(RBX, initial);
        asm.op(
            &[],
            size,
            &[if size == 1 { 0x88 } else { 0x89 }],
            RBX,
            Rm::M(RSI, disp),
            &[],
        );
        asm.mov_imm(RAX, 0);
        asm.op(
            &[0xF0],
            size,
            &[0x0F, if size == 1 { 0xB0 } else { 0xB1 }],
            RBX,
            Rm::M(RSI, disp),
            &[],
        );
        asm.op(&[], 1, &[0x0F, 0x95], 0, Rm::R(R14), &[]);
        asm.op(&[], 8, &[0x89], RAX, Rm::R(saved), &[]);
    }
    asm.mov_imm(RSI, DATA + 16);
    // Aligned CMPXCHG16B, with an unequal expected pair.
    asm.mov_imm(RAX, 0xdead_beef);
    asm.mov_imm(RDX, 0x0123_4567);
    asm.mov_imm(RBX, 0xaaaa_bbbb_cccc_dddd);
    asm.mov_imm(RCX, 0xeeee_ffff_0000_1111);
    asm.op(&[0xF0], 8, &[0x0F, 0xC7], 1, Rm::M(RSI, 0), &[]);
    // Successful CMPXCHG16B at a second aligned pair.
    asm.mov_imm(RSI, DATA + 0x200);
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(RSI, 0), &[]);
    asm.op(&[], 8, &[0x8B], RDX, Rm::M(RSI, 8), &[]);
    asm.mov_imm(RBX, 0x0102_0304_0506_0708);
    asm.mov_imm(RCX, 0x1112_1314_1516_1718);
    asm.op(&[0xF0], 8, &[0x0F, 0xC7], 1, Rm::M(RSI, 0), &[]);
    asm.op(&[], 1, &[0x0F, 0x94], 0, Rm::R(R11), &[]); // setz immediately
    // Make PF and ZF both one, then ensure LOCK NOT preserves both for immediate SETcc readers.
    asm.mov_imm(RAX, 0);
    asm.op(&[], 8, &[0x39], RAX, Rm::R(RAX), &[]);
    asm.op(&[0xF0], 8, &[0xF7], 2, Rm::M(RSI, -8), &[]);
    asm.op(&[], 1, &[0x0F, 0x94], 0, Rm::R(R14), &[]); // setz
    asm.op(&[], 1, &[0x0F, 0x9A], 0, Rm::R(R15), &[]); // setp
    asm.hlt();
    let program = asm.bytes;

    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let mut reference = Machine::new(0x2c);
        let mut turbo = Machine::new(0x2c);
        reference.code(CODE, &program);
        turbo.code(CODE, &program);
        let mut engine =
            TurboEngine::new_for_vcpu_order(0, order, super::test_arena().expect("test arena"))
                .expect("turbo engine");
        let left = run_reference(&mut reference, 256);
        let right = run_turbo(&mut turbo, &mut engine, 256);
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None,
            "order {order:?}"
        );
        assert_eq!(left.instructions_executed, right.instructions_executed);
        assert_eq!(
            reference.state.activity,
            Some(CpuActivity::Halted),
            "order {order:?}, reference rip {:#x}, rsi {:#x}, report {left:?} / {right:?}",
            reference.state.rip,
            reference.state.gpr[usize::from(RSI)]
        );
        if order == super::MemoryOrder::Tso {
            let words_count = engine.arena.used / std::mem::size_of::<u32>();
            // SAFETY: the engine owns this mapping and `used` spans initialized words.
            let words =
                unsafe { std::slice::from_raw_parts(engine.arena.base as *const u32, words_count) };
            let swpal_x9_x10_x12 =
                0x3820_8000 | (3 << 30) | (1 << 23) | (1 << 22) | (10 << 16) | (12 << 5) | 9;
            assert!(words.contains(&swpal_x9_x10_x12), "missing ordered SWPAL");
            let ldaddal_x9_x10_x12 =
                0x3820_0000 | (3 << 30) | (1 << 23) | (1 << 22) | (10 << 16) | (12 << 5) | 9;
            assert!(
                words.contains(&ldaddal_x9_x10_x12),
                "missing ordered LDADDAL"
            );
            assert!(
                words.iter().any(|word| {
                    (*word & 0x3F00_F000) == (0x3820_3000 & 0x3F00_F000)
                        && word & (3 << 22) == 3 << 22
                }),
                "missing ordered LDSETAL"
            );
            assert!(
                words.iter().any(|word| {
                    (*word & 0x3F00_F000) == (0x3820_1000 & 0x3F00_F000)
                        && word & (3 << 22) == 3 << 22
                }),
                "missing ordered LDCLRAL"
            );
            assert!(
                words.iter().any(|word| {
                    (*word & 0x3F00_F000) == (0x3820_2000 & 0x3F00_F000)
                        && word & (3 << 22) == 3 << 22
                }),
                "missing ordered LDEORAL"
            );
            let casal_x14_x10_x12 =
                0x08A0_7C00 | (3 << 30) | (1 << 22) | (1 << 15) | (14 << 16) | (12 << 5) | 10;
            assert!(words.contains(&casal_x14_x10_x12), "missing ordered CASAL");
            assert!(words.contains(&0xD503_3BBF), "CMPXCHG16B lacks DMB ISH");
            assert_eq!(
                turbo.state.gpr[usize::from(R14)] & 0xff,
                1,
                "LOCK NOT clobbered ZF"
            );
            assert_eq!(
                turbo.state.gpr[usize::from(R15)] & 0xff,
                1,
                "LOCK NOT clobbered PF"
            );
            assert_eq!(
                turbo.state.gpr[usize::from(R13)],
                0x8877_6655_4433_2211,
                "failed CMPXCHG did not load the observed value into RAX"
            );
            assert_eq!(
                turbo.state.gpr[usize::from(R12)] & 0xff,
                reference.state.gpr[usize::from(R12)] & 0xff
            );
            assert_eq!(
                turbo.state.gpr[usize::from(RDI)] & 0xff,
                1,
                "failed CMPXCHG ZF"
            );
            assert_eq!(
                turbo.state.gpr[usize::from(R8)],
                0x55,
                "byte CMPXCHG old value"
            );
            assert_eq!(
                turbo.state.gpr[usize::from(R9)],
                0x1234,
                "word CMPXCHG old value"
            );
            assert_eq!(
                turbo.state.gpr[usize::from(R10)],
                0x1234_5678,
                "dword CMPXCHG old value"
            );
            assert_eq!(
                turbo.state.gpr[usize::from(R11)] & 0xff,
                1,
                "CMPXCHG16B success ZF"
            );
        }
    }

    // CMPXCHG must request write permission even when its comparison will fail.
    let mut fault_program = Asm::new(CODE);
    fault_program.mov_imm(RSI, READ_ONLY + 0x10);
    fault_program.mov_imm(RAX, 0);
    fault_program.mov_imm(RBX, 1);
    fault_program.op(&[0xF0], 8, &[0x0F, 0xB1], RBX, Rm::M(RSI, 0), &[]);
    fault_program.hlt();
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let mut reference = Machine::new(0x2c);
        let mut turbo = Machine::new(0x2c);
        reference.code(CODE, &fault_program.bytes);
        turbo.code(CODE, &fault_program.bytes);
        let mut engine =
            TurboEngine::new_for_vcpu_order(0, order, super::test_arena().expect("test arena"))
                .expect("turbo engine");
        let left = run_reference(&mut reference, 64);
        let right = run_turbo(&mut turbo, &mut engine, 64);
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None,
            "read-only CMPXCHG order {order:?}"
        );
        assert!(
            left.page_fault.is_some(),
            "CMPXCHG did not fault on write rights"
        );
    }
}

#[test]
fn tso_locked_casal_fallback_matrix_matches_general_step() {
    let operations: [(&str, u8, Option<u8>, bool); 9] = [
        ("OR", 0x09, None, false),
        ("AND", 0x21, None, false),
        ("XOR", 0x31, None, false),
        ("SUB", 0x29, None, false),
        ("INC", 0xFF, Some(0), true),
        ("DEC", 0xFF, Some(1), true),
        ("NEG", 0xF7, Some(3), false),
        ("ADC", 0x11, None, true),
        ("SBB", 0x19, None, true),
    ];
    for (name, opcode, group, carry) in operations {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RSI, DATA + 0x48);
        asm.mov_imm(RBX, 0x1234_5678_9abc_def0);
        if carry {
            asm.raw(&[0xF9]); // stc; INC/DEC must preserve CF, ADC/SBB must consume it.
        }
        if let Some(group) = group {
            asm.op(&[0xF0], 8, &[opcode], group, Rm::M(RSI, -8), &[]);
        } else {
            asm.op(&[0xF0], 8, &[opcode], RBX, Rm::M(RSI, -8), &[]);
        }
        // This per-operation program retains separate parity, carry and zero observations, so no
        // later LOCK instruction can hide one of the operation's flags.
        for (condition, destination) in [(0x9A, R8), (0x92, R9), (0x94, R10)] {
            asm.op(&[], 1, &[0x0F, condition], 0, Rm::R(destination), &[]);
        }
        asm.hlt();
        let program = asm.bytes;

        for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
            let mut reference = Machine::new(0x2c);
            let mut turbo = Machine::new(0x2c);
            reference.code(CODE, &program);
            turbo.code(CODE, &program);
            let mut engine =
                TurboEngine::new_for_vcpu_order(0, order, super::test_arena().expect("test arena"))
                    .expect("turbo engine");
            let left = run_reference(&mut reference, 64);
            let right = run_turbo(&mut turbo, &mut engine, 64);
            assert_eq!(
                difference(&reference, &turbo, &view(&left), &view(&right)),
                None,
                "{name}, order {order:?}"
            );
            assert_eq!(left.instructions_executed, right.instructions_executed);
            assert_eq!(reference.state.activity, Some(CpuActivity::Halted));
            if order == super::MemoryOrder::Tso {
                assert!(
                    engine.stats.compiled_instructions > 0,
                    "{name} was not compiled"
                );
            }
        }
    }
}

#[test]
fn tso_narrow_locked_atomic_results_survive_and_match_general_step() {
    let compare = |program: &[u8], order: super::MemoryOrder, case: &str, address: u64| {
        let mut reference = Machine::new(0x2c);
        let mut turbo = Machine::new(0x2c);
        let initial = get_qword(&reference.bus, address);
        reference.code(CODE, program);
        turbo.code(CODE, program);
        let mut engine =
            TurboEngine::new_for_vcpu_order(0, order, super::test_arena().expect("test arena"))
                .expect("turbo engine");
        let left = run_reference(&mut reference, 64);
        let right = run_turbo(&mut turbo, &mut engine, 64);
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None,
            "{case}, order {order:?}"
        );
        assert_eq!(left.instructions_executed, right.instructions_executed);
        assert_eq!(reference.state.activity, Some(CpuActivity::Halted));
        (reference.state.gpr, turbo.state.gpr, initial)
    };

    for (size, displacement) in [(1, -1), (2, -2), (4, -4)] {
        for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
            let address = DATA + 0x90 - u64::from(size);
            let mut xadd = Asm::new(CODE);
            xadd.mov_imm(RSI, DATA + 0x90);
            xadd.mov_imm(RBX, 0x1020_3040_5060_7080);
            xadd.op(
                &[0xF0],
                size,
                &[0x0F, if size == 1 { 0xC0 } else { 0xC1 }],
                RBX,
                Rm::M(RSI, displacement),
                &[],
            );
            xadd.op(&[], 8, &[0x89], RBX, Rm::R(R8), &[]);
            xadd.hlt();
            let (gpr, _, old) = compare(&xadd.bytes, order, &format!("XADD {size} bytes"), address);
            let mask = (1u64 << (size * 8)) - 1;
            let source = 0x1020_3040_5060_7080u64;
            let expected = if size == 4 {
                old & mask
            } else {
                (source & !mask) | (old & mask)
            };
            assert_eq!(
                gpr[usize::from(R8)],
                expected,
                "XADD source result for {size}"
            );

            let mut xchg = Asm::new(CODE);
            xchg.mov_imm(RSI, DATA + 0x90);
            xchg.mov_imm(RBX, 0x8877_6655_4433_2211);
            xchg.op(
                &[],
                size,
                &[if size == 1 { 0x86 } else { 0x87 }],
                RBX,
                Rm::M(RSI, displacement),
                &[],
            );
            xchg.op(&[], 8, &[0x89], RBX, Rm::R(R8), &[]);
            xchg.hlt();
            let (gpr, _, old) = compare(&xchg.bytes, order, &format!("XCHG {size} bytes"), address);
            let source = 0x8877_6655_4433_2211u64;
            let expected = if size == 4 {
                old & mask
            } else {
                (source & !mask) | (old & mask)
            };
            assert_eq!(
                gpr[usize::from(R8)],
                expected,
                "XCHG register result for {size}"
            );

            let mut cmpxchg = Asm::new(CODE);
            cmpxchg.mov_imm(RSI, DATA + 0x90);
            cmpxchg.mov_imm(RBX, 0x55aa_1234);
            cmpxchg.op(
                &[],
                size,
                &[if size == 1 { 0x88 } else { 0x89 }],
                RBX,
                Rm::M(RSI, displacement),
                &[],
            );
            cmpxchg.mov_imm(RAX, 0);
            cmpxchg.mov_imm(RBX, 0x1122_3344);
            cmpxchg.op(
                &[0xF0],
                size,
                &[0x0F, if size == 1 { 0xB0 } else { 0xB1 }],
                RBX,
                Rm::M(RSI, displacement),
                &[],
            );
            cmpxchg.op(&[], 1, &[0x0F, 0x95], 0, Rm::R(R9), &[]);
            cmpxchg.op(&[], 8, &[0x89], RAX, Rm::R(R8), &[]);
            cmpxchg.hlt();
            let (expected, _, _) = compare(
                &cmpxchg.bytes,
                order,
                &format!("CMPXCHG {size} bytes"),
                address,
            );
            let old = match size {
                1 => 0x34,
                2 => 0x1234,
                _ => 0x55aa_1234,
            };
            assert_eq!(
                expected[usize::from(R8)],
                old,
                "CMPXCHG old value for {size}"
            );
            // `R9` is a guest register and the comparison failed, so SETNZ is one.
            assert_eq!(
                expected[usize::from(R9)] & 0xff,
                1,
                "CMPXCHG failure for {size}"
            );
        }
    }
}

#[test]
fn tso_inc_dec_memory_matches_general_and_preserves_dirty_xmm() {
    for (bytes, prefix) in [
        (1usize, &[][..]),
        (2, &[0x66][..]),
        (4, &[][..]),
        (8, &[0x48][..]),
    ] {
        let mask = if bytes == 8 {
            u64::MAX
        } else {
            (1u64 << (8 * bytes)) - 1
        };
        let sign = 1u64 << (8 * bytes - 1);
        for decrement in [false, true] {
            for wrap in [false, true] {
                for carry in [0u64, 1] {
                    let initial = match (decrement, wrap) {
                        (false, false) => sign - 1,
                        (true, false) => sign,
                        (false, true) => mask,
                        (true, true) => 0,
                    };
                    let expected = if decrement {
                        initial.wrapping_sub(1)
                    } else {
                        initial.wrapping_add(1)
                    } & mask;
                    let flags = carry
                        | (1 << 4)
                        | if wrap {
                            if decrement { 0 } else { 1 << 6 }
                        } else {
                            1 << 11
                        };
                    for address in [DATA_PTR, DATA_PTR + 1] {
                        if bytes == 1 && address != DATA_PTR {
                            continue;
                        }
                        let mut code = vec![0x8a, 0x03, 0x88, 0x03, 0x0f, 0x57, 0xc0];
                        // Warm read and write translations, then dirty xmm0 immediately before RMW.
                        code.extend_from_slice(prefix);
                        code.push(if bytes == 1 { 0xfe } else { 0xff });
                        code.push(if decrement { 0x0b } else { 0x03 });
                        let prepare = |machine: &mut Machine| {
                            machine.code(CODE, &code);
                            machine.sse(29);
                            machine.fp_sse_declared = true;
                            machine.fp.as_mut().unwrap().sse.xmm[0] = [0xa5; 16];
                            machine.state.gpr[Register::Rbx as usize] = address;
                            machine.state.rflags = (machine.state.rflags & !1) | carry;
                            put_qword(&machine.bus, address, initial);
                        };
                        let out = Case::new("TSO INC/DEC", 0x291, &prepare)
                            .program(&code)
                            .budget(4)
                            .calls(1)
                            .fresh()
                            .memory_order(super::MemoryOrder::Tso)
                            .check();
                        assert_eq!(
                            get_qword(&out.turbo.bus, address) & mask,
                            expected,
                            "width={bytes} dec={decrement} wrap={wrap} addr={address:#x}"
                        );
                        assert_eq!(
                            out.state.rflags & (1 | (1 << 4) | (1 << 6) | (1 << 11)),
                            flags
                        );
                        assert_eq!(out.turbo.fp.as_ref().unwrap().sse.xmm[0], [0; 16]);
                        assert_eq!(out.stats.retired, 4);
                        assert_eq!(out.stats.general_steps, 0);
                    }
                }
            }
            let mut code = vec![0x0f, 0x57, 0xc0];
            code.extend_from_slice(prefix);
            code.push(if bytes == 1 { 0xfe } else { 0xff });
            code.push(if decrement { 0x0b } else { 0x03 });
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.sse(29);
                machine.fp_sse_declared = true;
                machine.fp.as_mut().unwrap().sse.xmm[0] = [0xa5; 16];
                machine.idt();
                machine.state.gpr[Register::Rbx as usize] = READ_ONLY + 0x20;
                put_qword(&machine.bus, ALT + 0x9020, 0x1122_3344_5566_7788);
            };
            let out = Case::new("TSO INC/DEC read-only", 0x292, &prepare)
                .program(&code)
                .budget(100)
                .calls(1)
                .fresh()
                .memory_order(super::MemoryOrder::Tso)
                .check();
            assert_eq!(out.report.delivered.1, 1);
            assert_eq!(
                delivered_page_fault(&out),
                (3, CODE + 3, Some(READ_ONLY + 0x20))
            );
            assert_eq!(
                get_qword(&out.turbo.bus, ALT + 0x9020),
                0x1122_3344_5566_7788
            );
            assert_eq!(out.turbo.fp.as_ref().unwrap().sse.xmm[0], [0; 16]);
        }
    }
}

#[test]
fn warmed_tso_unaligned_scalar_accesses_preserve_flags_and_match_general_step() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, DATA + 15); // 16-byte boundary; every 2/4/8-byte access is unaligned.
    asm.mov_imm(RAX, 0x1234_5678_9abc_def0);
    let cmp = |asm: &mut Asm| {
        asm.op(&[], 8, &[0x39], RAX, Rm::R(RAX), &[]); // cmp rax, rax: ZF=1
    };
    let setcc = |cc: u8, dst: u8, asm: &mut Asm| {
        asm.op(&[], 1, &[0x0f, cc], 0, Rm::R(dst), &[]);
    };
    // Each memory operation is followed immediately by SETcc to consume the live guest ZF.
    cmp(&mut asm);
    asm.op(&[], 2, &[0x8b], RCX, Rm::M(RSI, 0), &[]); // mov cx, word [rsi]
    setcc(0x95, 8, &mut asm); // setnz r8b => 0
    cmp(&mut asm);
    asm.op(&[], 2, &[0x89], RAX, Rm::M(RSI, 0), &[]); // mov word [rsi], ax
    setcc(0x94, 9, &mut asm); // setz r9b => 1
    cmp(&mut asm);
    asm.op(&[], 4, &[0x8b], RCX, Rm::M(RSI, 0), &[]); // mov ecx, [rsi]
    setcc(0x95, R10, &mut asm); // setnz r10b => 0
    cmp(&mut asm);
    asm.op(&[], 4, &[0x89], RCX, Rm::M(RSI, 0), &[]); // mov [rsi], ecx
    setcc(0x94, R11, &mut asm); // setz r11b => 1
    cmp(&mut asm);
    asm.op(&[], 8, &[0x8b], RCX, Rm::M(RSI, 0), &[]); // mov rcx, [rsi]
    setcc(0x95, R12, &mut asm); // setnz r12b => 0
    cmp(&mut asm);
    asm.op(&[], 8, &[0x89], RCX, Rm::M(RSI, 0), &[]); // mov [rsi], rcx
    setcc(0x94, R13, &mut asm); // setz r13b => 1
    asm.hlt();
    let program = asm.bytes;

    let mut reference = Machine::new(0x2c);
    let mut turbo = Machine::new(0x2c);
    reference.code(CODE, &program);
    turbo.code(CODE, &program);
    let mut engine = TurboEngine::new_for_vcpu_order(
        0,
        super::MemoryOrder::Tso,
        super::test_arena().expect("test arena"),
    )
    .expect("turbo engine");

    // The first pass populates code and data translations; the second executes the same TSO
    // block with warmed code and TLB entries.
    let mut warm_counts = None;
    for pass in 0..2 {
        let left = run_reference(&mut reference, 128);
        let right = run_turbo(&mut turbo, &mut engine, 128);
        assert_eq!(
            reference.state.activity,
            Some(CpuActivity::Halted),
            "reference pass {pass} retired {} and stopped at {:#x}",
            left.instructions_executed,
            reference.state.rip
        );
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None,
            "pass {pass}"
        );
        assert_eq!(left.instructions_executed, right.instructions_executed);
        carry(&mut reference, &left);
        carry(&mut turbo, &right);
        if pass == 0 {
            assert!(engine.stats.compiled_instructions > 0);
            assert!(engine.stats.tlb_fills > 0);
            warm_counts = Some((engine.stats.compiled_instructions, engine.stats.tlb_fills));
            reference.state.rip = CODE;
            turbo.state.rip = CODE;
            reference.state.activity = Some(CpuActivity::Running);
            turbo.state.activity = Some(CpuActivity::Running);
        } else {
            assert_eq!(
                (engine.stats.compiled_instructions, engine.stats.tlb_fills),
                warm_counts.unwrap(),
                "second pass should reuse the compiled TSO block and warmed translations"
            );
        }
    }
    for (register, expected) in [(8, 0), (9, 1), (10, 0), (11, 1), (12, 0), (13, 1)] {
        assert_eq!(
            turbo.state.gpr[register] & 0xff,
            expected,
            "r{register}b; all gprs {:x?}",
            &turbo.state.gpr
        );
    }
}

// ---- comparison ----------------------------------------------------------------------------------

/// The report fields both runs must agree on (the walk counters and cache statistics are
/// measurements of the path, not guest-visible).
#[derive(Debug, PartialEq, Eq)]
struct ReportView {
    exit: String,
    instructions_executed: u64,
    rflags_defined: u64,
    page_fault: String,
    memory_error: String,
    translation_context_changes: String,
    cr3: u64,
    efer: u64,
    delivered: (u64, u64, u64),
    /// ADR-0023 slice C5a: the retirements at CPL3.
    cpl3_retired: u64,
    pit_written: bool,
    port_accessed: bool,
    mmio_written: bool,
    last_instruction_rip: Option<u64>,
}

fn view(report: &PagedCpl0SetReport) -> ReportView {
    ReportView {
        exit: format!("{:?}", report.exit),
        instructions_executed: report.instructions_executed,
        rflags_defined: report.rflags_defined,
        page_fault: format!("{:?}", report.page_fault),
        memory_error: format!("{:?}", report.memory_error),
        translation_context_changes: format!("{:?}", report.translation_context_changes),
        cr3: report.cr3,
        efer: report.efer,
        delivered: (
            report.delivered_exceptions,
            report.delivered_page_faults,
            report.delivered_general_protection_faults,
        ),
        cpl3_retired: report.cpl3_retired,
        pit_written: report.pit_written,
        port_accessed: report.port_accessed,
        mmio_written: report.mmio_written,
        last_instruction_rip: report.last_instruction_rip,
    }
}

/// After a call: the next call starts from the CR3 and EFER this one left and, as the board's
/// quanta do, with every integer flag counted as defined.
fn carry(machine: &mut Machine, report: &PagedCpl0SetReport) {
    machine.cr3 = report.cr3;
    machine.efer = report.efer;
    machine.defined = INTEGER_FLAGS;
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The state with the arithmetic flags outside `defined` cleared (undefined values are no
/// promise of either side).
fn masked_state(state: &LongModeState, defined: u64) -> LongModeState {
    let mut state = state.clone();
    state.rflags &= !ARITHMETIC_FLAGS | defined;
    state
}

/// The first difference of the two machines after a call, or `None`.
fn difference(
    reference: &Machine,
    turbo: &Machine,
    left: &ReportView,
    right: &ReportView,
) -> Option<String> {
    if left != right {
        return Some(format!(
            "report:\n  reference {left:x?} (rip {:#x})\n  turbo     {right:x?} (rip {:#x})",
            reference.state.rip, turbo.state.rip
        ));
    }
    let defined = left.rflags_defined & ARITHMETIC_FLAGS;
    let (a, b) = (
        masked_state(&reference.state, defined),
        masked_state(&turbo.state, defined),
    );
    if a != b {
        let mut lines = Vec::new();
        for index in 0..16 {
            if a.gpr[index] != b.gpr[index] {
                lines.push(format!(
                    "  gpr[{index}]: reference {:#x} turbo {:#x}",
                    a.gpr[index], b.gpr[index]
                ));
            }
        }
        if a.rip != b.rip {
            lines.push(format!("  rip: reference {:#x} turbo {:#x}", a.rip, b.rip));
        }
        if a.rflags != b.rflags {
            lines.push(format!(
                "  rflags (defined {defined:#x}): reference {:#x} turbo {:#x}",
                a.rflags, b.rflags
            ));
        }
        if lines.is_empty() {
            lines.push(format!("  reference {a:x?}\n  turbo     {b:x?}"));
        }
        return Some(format!("state:\n{}", lines.join("\n")));
    }
    let (ram_a, ram_b) = (reference.ram(), turbo.ram());
    if ram_a != ram_b {
        let diffs: Vec<String> = ram_a
            .iter()
            .zip(&ram_b)
            .enumerate()
            .filter(|(_, (x, y))| x != y)
            .take(16)
            .map(|(i, (x, y))| format!("  [{i:#x}] reference {x:02x} turbo {y:02x}"))
            .collect();
        return Some(format!("ram:\n{}", diffs.join("\n")));
    }
    let (mmio_a, mmio_b) = (
        reference.mmio.lock().unwrap().clone(),
        turbo.mmio.lock().unwrap().clone(),
    );
    if mmio_a != mmio_b {
        return Some(format!(
            "mmio log:\n  reference {:x?}\n  turbo     {:x?}",
            mmio_a.log, mmio_b.log
        ));
    }
    // S7-32: the FP member's state (XMM, MXCSR, x87).
    if reference.fp != turbo.fp {
        let lines: Vec<String> = match (&reference.fp, &turbo.fp) {
            (Some(a), Some(b)) => (0..16)
                .filter(|&index| a.sse.xmm[index] != b.sse.xmm[index])
                .map(|index| {
                    format!(
                        "  xmm{index}: reference {} turbo {}",
                        hex(&a.sse.xmm[index]),
                        hex(&b.sse.xmm[index])
                    )
                })
                .collect(),
            _ => Vec::new(),
        };
        return Some(format!(
            "fp state:\n{}",
            if lines.is_empty() {
                format!(
                    "  reference {:x?}\n  turbo     {:x?}",
                    reference.fp, turbo.fp
                )
            } else {
                lines.join("\n")
            }
        ));
    }
    // The source's acknowledgements and every counter of the hook (S7-32 J1-B, plan contract 4.1:
    // deliveries and the refusals at IF = 0 and in the STI shadow; they are fields of the runner's
    // report).
    let irq = |machine: &Machine| {
        machine
            .irq
            .as_ref()
            .map(|irq| (irq.source.acknowledged.clone(), irq.counters))
    };
    if irq(reference) != irq(turbo) {
        return Some(format!(
            "interrupts (acknowledged, counters): reference {:?} turbo {:?}",
            irq(reference),
            irq(turbo)
        ));
    }
    if reference.rdtsc != turbo.rdtsc {
        return Some(format!(
            "rdtsc reads: reference {:#x} turbo {:#x}",
            reference.rdtsc, turbo.rdtsc
        ));
    }
    // ADR-0023 slice C5b: the MSR cells (`SWAPGS` writes IA32_KERNEL_GS_BASE).
    if reference.msrs != turbo.msrs {
        return Some(format!(
            "msr cells: reference {:x?} turbo {:x?}",
            reference.msrs, turbo.msrs
        ));
    }
    // S7-32 J1c: with the CR8 member, every counter of the hook (refusals at IF = 0 and in the
    // STI shadow included) and the guest-visible state of the local APIC (TPR, IRR, ISR).
    let lapic = |machine: &Machine| {
        machine
            .lapic
            .as_ref()
            .map(|lapic| (lapic.counters, lapic.local()))
    };
    if lapic(reference) != lapic(turbo) {
        return Some(format!(
            "local APIC (hook counters, state):\n  reference {:x?}\n  turbo     {:x?}",
            lapic(reference),
            lapic(turbo)
        ));
    }
    None
}

/// What a differential case gives back for extra checks.
struct Outcome {
    /// The report of the last call.
    report: ReportView,
    /// The instructions retired over all calls.
    retired: u64,
    reference_rip: u64,
    state: LongModeState,
    stats: super::TurboStats,
    /// The vectors the interrupt source saw acknowledged.
    acknowledged: Vec<u8>,
    /// The turbo machine after the last call (its RAM for checks of what the program wrote).
    turbo: Machine,
}

/// A case: two machines prepared alike, run call after call (a call that ends at the REP
/// iteration limit is followed by another, as the board does) until `calls` calls or an exit
/// other than that limit; compared after every call.
struct Case<'a> {
    name: String,
    seed: u64,
    prepare: &'a dyn Fn(&mut Machine),
    /// The program bytes (for the message of a difference).
    program: Vec<u8>,
    budget: u64,
    calls: usize,
    /// Between two calls (the same on both machines).
    between: Option<&'a dyn Fn(&mut Machine, usize)>,
    /// A new engine instead of a reset one from the pool.
    fresh: bool,
    /// ADR-0023 slice C5a: the machines are [`Machine::user`] ones.
    user: bool,
    /// REG-PIN stage 10: the set has the byte port member (the machines reach the bus's ports).
    pio: bool,
    /// The code-generation memory order under test.
    memory_order: super::MemoryOrder,
}

impl<'a> Case<'a> {
    fn new(name: impl Into<String>, seed: u64, prepare: &'a dyn Fn(&mut Machine)) -> Self {
        Self {
            name: name.into(),
            seed,
            prepare,
            program: Vec::new(),
            budget: 100_000,
            calls: 8,
            between: None,
            fresh: false,
            user: false,
            pio: false,
            memory_order: super::MemoryOrder::Relaxed,
        }
    }

    fn fresh(mut self) -> Self {
        self.fresh = true;
        self
    }

    /// The case runs on [`Machine::user`] machines.
    fn user(mut self) -> Self {
        self.user = true;
        self
    }

    /// REG-PIN stage 10: the set has the byte port member, so the port forms reach a device.
    fn pio(mut self) -> Self {
        self.pio = true;
        self
    }

    fn memory_order(mut self, order: super::MemoryOrder) -> Self {
        self.memory_order = order;
        self
    }

    fn with_order(&self, order: super::MemoryOrder) -> Self {
        Self {
            name: format!("{} ({order:?})", self.name),
            seed: self.seed,
            prepare: self.prepare,
            program: self.program.clone(),
            budget: self.budget,
            calls: self.calls,
            between: self.between,
            fresh: self.fresh,
            user: self.user,
            pio: self.pio,
            memory_order: order,
        }
    }

    /// A machine of the case before `prepare`.
    fn machine(&self) -> Machine {
        let mut machine = if self.user {
            Machine::user(self.seed)
        } else {
            Machine::new(self.seed)
        };
        machine.pio = self.pio;
        machine
    }

    fn program(mut self, program: &[u8]) -> Self {
        self.program = program.to_vec();
        self
    }

    fn budget(mut self, budget: u64) -> Self {
        self.budget = budget;
        self
    }

    fn calls(mut self, calls: usize) -> Self {
        self.calls = calls;
        self
    }

    fn between(mut self, between: &'a dyn Fn(&mut Machine, usize)) -> Self {
        self.between = Some(between);
        self
    }

    /// Run the case; `Err` describes the first difference (and, for a case without work between
    /// calls, the first instruction after which the machines differ).
    fn run(&self) -> Result<Outcome, String> {
        self.run_once().map_err(|message| {
            if self.between.is_none() {
                format!("{message}\n  {}", self.locate())
            } else {
                message
            }
        })
    }

    /// The smallest budget with a difference, and the instruction it ended at.
    fn locate(&self) -> String {
        // The program as prepared (before anything ran): its bytes at the instruction found.
        let mut initial = self.machine();
        (self.prepare)(&mut initial);
        let mut before = initial.state.rip;
        for budget in 1..=self.budget.min(5_000) {
            let case = Case {
                name: self.name.clone(),
                seed: self.seed,
                prepare: self.prepare,
                program: Vec::new(),
                budget,
                calls: self.calls,
                between: None,
                fresh: self.fresh,
                user: self.user,
                pio: self.pio,
                memory_order: self.memory_order,
            };
            match case.run_once() {
                Ok(outcome) => {
                    if outcome.report.exit != "Run(InstructionBudgetExhausted)" {
                        return format!("no difference with any budget up to {budget}");
                    }
                    before = outcome.reference_rip;
                }
                Err(message) => {
                    let physical = if before >= HIGH {
                        before - HIGH
                    } else {
                        before
                    };
                    let mut bytes = [0u8; 15];
                    initial
                        .bus
                        .physical_memory()
                        .load_bytes(at(physical), &mut bytes)
                        .ok();
                    let decoded = od_isa::long_decode::decode(
                        &mut Bytes {
                            at: before,
                            bytes: &bytes,
                        },
                        before,
                        context(),
                    )
                    .map(|instruction| {
                        format!(
                            "{} = {:?}",
                            hex(&bytes[..instruction.length as usize]),
                            instruction.operation
                        )
                    })
                    .unwrap_or_else(|error| format!("{} ({error:?})", hex(&bytes)));
                    let detail = message.split("\n  program").next().unwrap_or("").to_owned();
                    return format!(
                        "first difference with budget {budget}: the instruction at {before:#x}: {decoded}\n  {detail}"
                    );
                }
            }
        }
        "no smaller budget found".to_owned()
    }

    fn run_once(&self) -> Result<Outcome, String> {
        let mut reference = self.machine();
        let mut turbo = self.machine();
        (self.prepare)(&mut reference);
        (self.prepare)(&mut turbo);
        let initial = reference.state.clone();
        let mut engine = if self.fresh {
            Engine::fresh(&turbo, self.memory_order)
        } else {
            Engine::take_order(&turbo, self.memory_order)
        };
        let mut last = None;
        let mut retired = 0;
        for call in 0..self.calls {
            if call > 0
                && let Some(between) = self.between
            {
                between(&mut reference, call);
                between(&mut turbo, call);
            }
            let left = run_reference(&mut reference, self.budget);
            let right = run_turbo(&mut turbo, engine.get(), self.budget);
            let (left_view, right_view) = (view(&left), view(&right));
            if let Some(difference) = difference(&reference, &turbo, &left_view, &right_view) {
                return Err(format!(
                    "{} (seed {:#x}), call {call}: {difference}\n  program {}\n  initial state {initial:x?}",
                    self.name,
                    self.seed,
                    hex(&self.program)
                ));
            }
            carry(&mut reference, &left);
            carry(&mut turbo, &right);
            let partial = left.exit == PagedCpl0SetExit::Run(RunExit::RepIterationBudgetExhausted);
            retired += left.instructions_executed;
            last = Some(left_view);
            if !partial && self.between.is_none() {
                break;
            }
        }
        Ok(Outcome {
            report: last.unwrap(),
            retired,
            reference_rip: reference.state.rip,
            state: turbo.state.clone(),
            stats: engine.get().stats,
            acknowledged: turbo
                .irq
                .as_ref()
                .map(|irq| irq.source.acknowledged.clone())
                .unwrap_or_default(),
            turbo,
        })
    }

    #[track_caller]
    fn check(&self) -> Outcome {
        match self.run() {
            Ok(outcome) => outcome,
            Err(message) => panic!("turbo mismatch: {message}"),
        }
    }

    fn check_both_orders(&self) -> (Outcome, Outcome) {
        (
            self.with_order(super::MemoryOrder::Relaxed).check(),
            self.with_order(super::MemoryOrder::Tso).check(),
        )
    }
}

// ---- the encoder ---------------------------------------------------------------------------------

const RAX: u8 = 0;
const RCX: u8 = 1;
const RDX: u8 = 2;
const RBX: u8 = 3;
const RSP: u8 = 4;
const RBP: u8 = 5;
const RSI: u8 = 6;
const RDI: u8 = 7;
const R8: u8 = 8;
const R9: u8 = 9;
const R10: u8 = 10;
const R11: u8 = 11;
const R12: u8 = 12;
const R13: u8 = 13;
const R14: u8 = 14;
const R15: u8 = 15;

/// Registers the programs may change freely (RBX and RBP are the data pointers, RSP the stack).
const FREE: [u8; 13] = [RAX, RCX, RDX, RSI, RDI, 8, 9, R10, R11, R12, R13, R14, R15];

/// A ModRM operand.
#[derive(Clone, Copy, Debug)]
enum Rm {
    R(u8),
    /// `[base + disp]`.
    M(u8, i32),
    /// `[base + index * (1 << scale) + disp]`.
    Sib(u8, u8, u8, i32),
    /// `[disp32]` (SIB without base and index).
    Abs(i32),
    /// `[rip + disp32]` that reaches this linear address.
    Rip(u64),
}

struct Asm {
    at: u64,
    bytes: Vec<u8>,
}

fn disp_mode(disp: i32, base: u8) -> (u8, Vec<u8>) {
    if disp == 0 && base & 7 != 5 {
        (0, Vec::new())
    } else if (-128..128).contains(&disp) {
        (1, vec![disp as i8 as u8])
    } else {
        (2, disp.to_le_bytes().to_vec())
    }
}

/// The immediate of an operation of `size` bytes (imm32 for 64-bit operations).
fn imm(size: u8, value: u64) -> Vec<u8> {
    match size {
        1 => vec![value as u8],
        2 => (value as u16).to_le_bytes().to_vec(),
        _ => (value as u32).to_le_bytes().to_vec(),
    }
}

/// The byte (`size` 1) or wide form of an opcode whose low bit selects the width.
fn wide(opcode: u8, size: u8) -> u8 {
    if size == 1 { opcode } else { opcode + 1 }
}

impl Asm {
    fn new(at: u64) -> Self {
        Self {
            at,
            bytes: Vec::new(),
        }
    }

    fn pc(&self) -> u64 {
        self.at + self.bytes.len() as u64
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// One instruction: legacy prefixes, REX (W from `w`, forced for byte registers), opcode,
    /// ModRM (`reg`, `rm`), immediate.
    #[allow(clippy::too_many_arguments)]
    fn enc(
        &mut self,
        prefixes: &[u8],
        w: bool,
        force_rex: bool,
        opcode: &[u8],
        reg: u8,
        rm: Rm,
        imm: &[u8],
    ) {
        let (b, x) = match rm {
            Rm::R(r) | Rm::M(r, _) => (r >> 3, 0),
            Rm::Sib(base, index, _, _) => (base >> 3, index >> 3),
            Rm::Abs(_) | Rm::Rip(_) => (0, 0),
        };
        let rex = 0x40 | (u8::from(w) << 3) | ((reg >> 3) & 1) << 2 | (x & 1) << 1 | (b & 1);
        let mut out = prefixes.to_vec();
        if rex != 0x40 || force_rex {
            out.push(rex);
        }
        out.extend_from_slice(opcode);
        let reg3 = (reg & 7) << 3;
        match rm {
            Rm::R(r) => out.push(0xC0 | reg3 | (r & 7)),
            Rm::M(base, disp) => {
                let (mode, bytes) = disp_mode(disp, base);
                out.push(mode << 6 | reg3 | if base & 7 == 4 { 4 } else { base & 7 });
                if base & 7 == 4 {
                    out.push(0x24);
                }
                out.extend(bytes);
            }
            Rm::Sib(base, index, scale, disp) => {
                assert_ne!(index, RSP, "RSP is no index");
                let (mode, bytes) = disp_mode(disp, base);
                out.push(mode << 6 | reg3 | 4);
                out.push(scale << 6 | (index & 7) << 3 | (base & 7));
                out.extend(bytes);
            }
            Rm::Abs(disp) => {
                out.push(reg3 | 4);
                out.push(0x25);
                out.extend(disp.to_le_bytes());
            }
            Rm::Rip(target) => {
                out.push(reg3 | 5);
                let end = self.pc() + out.len() as u64 + 4 + imm.len() as u64;
                out.extend((target.wrapping_sub(end) as i32).to_le_bytes());
            }
        }
        out.extend_from_slice(imm);
        self.bytes.extend(out);
    }

    /// TURBO_AVX A1/A6: a 2-byte VEX form (`C5`, map 0F, W=0): `pp` from the legacy
    /// prefix set (none=0, 66=1, F3=2, F2=3), `src1` the vvvv register, `l` 256-bit.
    /// Bytes match `enc`'s ModRM/SIB/displacement encoding for `rm`.
    fn enc_vex(
        &mut self,
        pp_prefix: &[u8],
        l256: bool,
        opcode: u8,
        reg: u8,
        src1: u8,
        rm: Rm,
        imm: &[u8],
    ) {
        let pp: u8 = match pp_prefix {
            [] => 0,
            [0x66] => 1,
            [0xf3] => 2,
            [0xf2] => 3,
            _ => panic!("enc_vex pp"),
        };
        let (b, x) = match rm {
            Rm::R(r) | Rm::M(r, _) => (r >> 3, 0),
            Rm::Sib(base, index, _, _) => (base >> 3, index >> 3),
            Rm::Abs(_) | Rm::Rip(_) => (0, 0),
        };
        let re = if reg >= 8 { 0 } else { 0x80 };
        let mut out = vec![0xc5, re | ((!src1 & 0xf) << 3) | (u8::from(l256) << 2) | pp];
        out.push(opcode);
        let reg3 = (reg & 7) << 3;
        match rm {
            Rm::R(r) => out.push(0xC0 | reg3 | (r & 7)),
            Rm::M(base, disp) => {
                let _ = x;
                let (mode, bytes) = disp_mode(disp, base);
                out.push(mode << 6 | reg3 | if base & 7 == 4 { 4 } else { base & 7 });
                if base & 7 == 4 {
                    out.push(0x24);
                }
                out.extend(bytes);
            }
            Rm::Sib(base, index, scale, disp) => {
                let (mode, bytes) = disp_mode(disp, base);
                out.push(mode << 6 | reg3 | 4);
                out.push(scale << 6 | (index & 7) << 3 | (base & 7));
                out.extend(bytes);
            }
            Rm::Abs(disp) => {
                out.push(reg3 | 4);
                out.push(0x25);
                out.extend(disp.to_le_bytes());
            }
            Rm::Rip(target) => {
                out.push(reg3 | 5);
                let end = self.pc() + out.len() as u64 + 4 + imm.len() as u64;
                out.extend((target.wrapping_sub(end) as i32).to_le_bytes());
            }
        }
        out.extend_from_slice(imm);
        self.bytes.extend(out);
    }

    /// Like [`Self::enc_vex`] but the three-byte C4 form (map 2, 0F38; W=0):
    /// VPABS* and the other 0F38 VEX forms have no two-byte encoding.
    #[allow(clippy::too_many_arguments)]
    fn enc_vex38(
        &mut self,
        pp_prefix: &[u8],
        l256: bool,
        opcode: u8,
        reg: u8,
        src1: u8,
        rm: Rm,
        imm: &[u8],
    ) {
        let pp: u8 = match pp_prefix {
            [] => 0,
            [0x66] => 1,
            [0xf3] => 2,
            [0xf2] => 3,
            _ => panic!("enc_vex38 pp"),
        };
        let (b, x) = match rm {
            Rm::R(r) | Rm::M(r, _) => (r >> 3, 0),
            Rm::Sib(base, index, _, _) => (base >> 3, index >> 3),
            Rm::Abs(_) | Rm::Rip(_) => (0, 0),
        };
        let re = if reg >= 8 { 0 } else { 0x80 };
        let xe = if x == 0 { 0x40 } else { 0 };
        let be = if b == 0 { 0x20 } else { 0 };
        let mut out = vec![
            0xc4,
            re | xe | be | 2,
            ((!src1 & 0xf) << 3) | (u8::from(l256) << 2) | pp,
        ];
        out.push(opcode);
        let reg3 = (reg & 7) << 3;
        match rm {
            Rm::R(r) => out.push(0xC0 | reg3 | (r & 7)),
            Rm::M(base, disp) => {
                let (mode, bytes) = disp_mode(disp, base);
                out.push(mode << 6 | reg3 | if base & 7 == 4 { 4 } else { base & 7 });
                if base & 7 == 4 {
                    out.push(0x24);
                }
                out.extend(bytes);
            }
            Rm::Sib(base, index, scale, disp) => {
                let (mode, bytes) = disp_mode(disp, base);
                out.push(mode << 6 | reg3 | 4);
                out.push(scale << 6 | (index & 7) << 3 | (base & 7));
                out.extend(bytes);
            }
            Rm::Abs(disp) => {
                out.push(reg3 | 4);
                out.push(0x25);
                out.extend(disp.to_le_bytes());
            }
            Rm::Rip(target) => {
                out.push(reg3 | 5);
                let end = self.pc() + out.len() as u64 + 4 + imm.len() as u64;
                out.extend((target.wrapping_sub(end) as i32).to_le_bytes());
            }
        }
        out.extend_from_slice(imm);
        self.bytes.extend(out);
    }

    /// TURBO_NEON_DIRECT N1: a three-byte VEX form with explicit map (2 or 3), pp code and
    /// W bit, L=0 (BMI GPR forms; `enc_vex38` is map 2/W=0 only).
    #[allow(clippy::too_many_arguments)]
    fn enc_vex3w(
        &mut self,
        map: u8,
        pp: u8,
        w: bool,
        opcode: u8,
        reg: u8,
        src1: u8,
        rm: Rm,
        imm: &[u8],
    ) {
        self.enc_vex3wl(map, pp, w, false, opcode, reg, src1, rm, imm);
    }

    /// TURBO_NEON_DIRECT N2: `enc_vex3w` with an explicit VEX.L bit.
    #[allow(clippy::too_many_arguments)]
    fn enc_vex3wl(
        &mut self,
        map: u8,
        pp: u8,
        w: bool,
        l256: bool,
        opcode: u8,
        reg: u8,
        src1: u8,
        rm: Rm,
        imm: &[u8],
    ) {
        let (b, x) = match rm {
            Rm::R(r) | Rm::M(r, _) => (r >> 3, 0),
            Rm::Sib(base, index, _, _) => (base >> 3, index >> 3),
            Rm::Abs(_) | Rm::Rip(_) => (0, 0),
        };
        let re = if reg >= 8 { 0 } else { 0x80 };
        let xe = if x == 0 { 0x40 } else { 0 };
        let be = if b == 0 { 0x20 } else { 0 };
        let mut out = vec![
            0xc4,
            re | xe | be | map,
            (u8::from(w) << 7) | ((!src1 & 0xf) << 3) | (u8::from(l256) << 2) | pp,
            opcode,
        ];
        let reg3 = (reg & 7) << 3;
        match rm {
            Rm::R(r) => out.push(0xC0 | reg3 | (r & 7)),
            Rm::M(base, disp) => {
                let _ = x;
                let (mode, bytes) = disp_mode(disp, base);
                out.push(mode << 6 | reg3 | if base & 7 == 4 { 4 } else { base & 7 });
                if base & 7 == 4 {
                    out.push(0x24);
                }
                out.extend(bytes);
            }
            Rm::Sib(base, index, scale, disp) => {
                let (mode, bytes) = disp_mode(disp, base);
                out.push(mode << 6 | reg3 | 4);
                out.push(scale << 6 | (index & 7) << 3 | (base & 7));
                out.extend(bytes);
            }
            Rm::Abs(disp) => {
                out.push(reg3 | 4);
                out.push(0x25);
                out.extend(disp.to_le_bytes());
            }
            Rm::Rip(target) => {
                out.push(reg3 | 5);
                let end = self.pc() + out.len() as u64 + 4 + imm.len() as u64;
                out.extend((target.wrapping_sub(end) as i32).to_le_bytes());
            }
        }
        out.extend_from_slice(imm);
        self.bytes.extend(out);
    }

    /// TURBO_EVEX E2: an EVEX-encoded instruction (aaa=0, no broadcast): the
    /// ModRM/SIB/disp encoding mirrors `enc_vex3wl`, with `disp8` pre-divided by
    /// the EVEX displacement factor where it fits (the decoder scales it back);
    /// a small disp that is not divisible passes through and is scaled by the
    /// decoder anyway — both engines see the same bytes, so the comparison is
    /// unaffected, only the effective address differs from `mem()`'s intent.
    #[allow(clippy::too_many_arguments)]
    fn enc_evex(
        &mut self,
        map: u8,
        pp: u8,
        w: bool,
        l256: bool,
        opcode: u8,
        reg: u8,
        src1: u8,
        rm: Rm,
        imm: &[u8],
    ) {
        let (b, x) = match rm {
            Rm::R(r) | Rm::M(r, _) => (r >> 3, 0),
            Rm::Sib(base, index, _, _) => (base >> 3, index >> 3),
            Rm::Abs(_) | Rm::Rip(_) => (0, 0),
        };
        let re = if reg >= 8 { 0 } else { 0x80 };
        let xe = if x == 0 { 0x40 } else { 0 };
        let be = if b == 0 { 0x20 } else { 0 };
        let factor: i32 = if l256 { 32 } else { 16 };
        let scale_disp = |disp: i32| -> i32 {
            if disp % factor == 0 && (-128..128).contains(&(disp / factor)) {
                disp / factor
            } else {
                disp
            }
        };
        let mut out = vec![
            0x62,
            re | xe | be | 0x10 | map,
            (u8::from(w) << 7) | ((!src1 & 0xf) << 3) | 0x04 | pp,
            (u8::from(l256) << 5) | 0x08,
            opcode,
        ];
        let reg3 = (reg & 7) << 3;
        match rm {
            Rm::R(r) => out.push(0xC0 | reg3 | (r & 7)),
            Rm::M(base, disp) => {
                let _ = x;
                let (mode, bytes) = disp_mode(scale_disp(disp), base);
                out.push(mode << 6 | reg3 | if base & 7 == 4 { 4 } else { base & 7 });
                if base & 7 == 4 {
                    out.push(0x24);
                }
                out.extend(bytes);
            }
            Rm::Sib(base, index, scale, disp) => {
                let (mode, bytes) = disp_mode(scale_disp(disp), base);
                out.push(mode << 6 | reg3 | 4);
                out.push(scale << 6 | (index & 7) << 3 | (base & 7));
                out.extend(bytes);
            }
            Rm::Abs(disp) => {
                out.push(reg3 | 4);
                out.push(0x25);
                out.extend(disp.to_le_bytes());
            }
            Rm::Rip(target) => {
                out.push(reg3 | 5);
                let end = self.pc() + out.len() as u64 + 4 + imm.len() as u64;
                out.extend((target.wrapping_sub(end) as i32).to_le_bytes());
            }
        }
        out.extend_from_slice(imm);
        self.bytes.extend(out);
    }

    /// An operation of `size` bytes: `extra` prefixes, then 66 for a word; REX.W for a qword.
    fn op(&mut self, extra: &[u8], size: u8, opcode: &[u8], reg: u8, rm: Rm, imm: &[u8]) {
        let mut prefixes = extra.to_vec();
        if size == 2 {
            prefixes.push(0x66);
        }
        self.enc(&prefixes, size == 8, size == 1, opcode, reg, rm, imm);
    }

    /// `MOV r64, imm64`.
    fn mov_imm(&mut self, reg: u8, value: u64) {
        self.raw(&[0x48 | (reg >> 3), 0xB8 + (reg & 7)]);
        self.raw(&value.to_le_bytes());
    }

    /// `MOV r32, imm32` (zero-extending).
    fn mov_imm32(&mut self, reg: u8, value: u32) {
        if reg >= 8 {
            self.raw(&[0x41]);
        }
        self.raw(&[0xB8 + (reg & 7)]);
        self.raw(&value.to_le_bytes());
    }

    fn hlt(&mut self) {
        self.raw(&[0xF4]);
    }

    /// `LEA reg, [reg + 1]` (changes no flag): the filler of the branch templates.
    fn bump(&mut self, reg: u8) {
        self.enc(&[], true, false, &[0x8D], reg, Rm::M(reg, 1), &[]);
    }
}

/// The bytes of `LEA reg, [reg + 1]` (4 or 5 bytes).
fn filler(reg: u8) -> Vec<u8> {
    let mut asm = Asm::new(0);
    asm.bump(reg);
    asm.bytes
}

fn free(rng: &mut Rng) -> u8 {
    rng.pick(&FREE)
}

/// Two different free registers.
fn two(rng: &mut Rng) -> (u8, u8) {
    let a = free(rng);
    loop {
        let b = free(rng);
        if b != a {
            return (a, b);
        }
    }
}

/// A data operand of `size` bytes in mapped RAM: around RBX (4 KiB pages) or RBP (the 2 MiB
/// page), sometimes misaligned, sometimes crossing a page.
fn mem(rng: &mut Rng, size: u8) -> Rm {
    let size = i32::from(size);
    let disp = match rng.below(6) {
        0 => (rng.below(0x200) as i32) * size,
        1 => -(rng.below(0x100) as i32 + 1) * size,
        2 => 0x1000 - size + 1 + rng.below(size.max(2) as u64 - 1) as i32,
        3 => rng.below(0x5000) as i32 - 0x1000,
        _ => (rng.below(0x80) as i32) * 8,
    };
    match rng.below(4) {
        0 => Rm::M(RBP, disp),
        _ => Rm::M(RBX, disp),
    }
}

// ---- instruction decoding of the templates -------------------------------------------------------

struct Bytes<'a> {
    at: u64,
    bytes: &'a [u8],
}

impl GuestMemory for Bytes<'_> {
    fn fetch(&mut self, address: u64, _: AccessContext) -> Result<u8, MemoryError> {
        address
            .checked_sub(self.at)
            .and_then(|offset| self.bytes.get(offset as usize))
            .copied()
            .ok_or_else(|| MemoryError::Backend("past the template".into()))
    }
    fn read(&mut self, _: u64, _: AccessContext, _: &mut [u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("no data".into()))
    }
    fn write(&mut self, _: u64, _: AccessContext, _: &[u8]) -> Result<(), MemoryError> {
        Err(MemoryError::Backend("no data".into()))
    }
    fn mfence(&mut self, _: AccessContext) -> Result<(), MemoryError> {
        Ok(())
    }
}

/// The instructions of straight-line bytes at linear `at`.
fn decode_all(at: u64, bytes: &[u8]) -> Result<Vec<od_isa::long_decode::Instruction>, String> {
    let mut memory = Bytes { at, bytes };
    let mut rip = at;
    let mut out = Vec::new();
    while rip < at + bytes.len() as u64 {
        let instruction = od_isa::long_decode::decode(&mut memory, rip, context())
            .map_err(|error| format!("decode at +{:#x}: {error:?}", rip - at))?;
        rip += u64::from(instruction.length);
        out.push(instruction);
    }
    Ok(out)
}

#[test]
fn j2d_rdsspq_rdx_is_the_only_new_cet_nop_template() {
    let bytes = [0xf3, 0x48, 0x0f, 0x1e, 0xca];
    let instruction = decode_all(CODE, &bytes).unwrap()[0];
    assert_eq!(instruction.length, 5);
    for mode in [super::CodeMode::Supervisor, super::CodeMode::User] {
        assert!(super::jit::admitted(&instruction, mode));
        for other in [
            &[0xf3, 0x48, 0x0f, 0x1e, 0xc9][..],
            &[0xf3, 0x48, 0x0f, 0x1e, 0xcb][..],
            &[0xf3, 0x0f, 0x1e, 0xca][..],
            &[0xf3, 0x49, 0x0f, 0x1e, 0xca][..],
        ] {
            let other = decode_all(CODE, other).unwrap()[0];
            assert!(!super::jit::admitted(&other, mode), "{other:?}");
        }
    }
    assert!(!super::jit::admitted(
        &instruction,
        super::CodeMode::UserNoCode
    ));

    for user in [false, true] {
        for seed in 0..8 {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &bytes);
                machine.state.rip = CODE;
                randomize(machine, &mut Rng::new(seed ^ 0x5eed));
                machine.state.gpr[2] = 0x1234_5678_9abc_def0;
                machine.sse(seed);
            };
            let mut initial = if user {
                Machine::user(seed)
            } else {
                Machine::new(seed)
            };
            prepare(&mut initial);
            let mut expected = initial.state.clone();
            expected.rip += 5;
            let mut case = Case::new("rdsspq rdx", seed, &prepare)
                .program(&bytes)
                .budget(1)
                .calls(1);
            if user {
                case = case.user();
            }
            let outcome = case.run().unwrap();
            assert_eq!(outcome.state, expected);
            assert_eq!(outcome.retired, 1);
            assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
            assert_eq!(outcome.stats.retired, 1, "{:?}", outcome.stats);
            if user {
                assert_eq!(outcome.stats.cpl3_retired, 1);
            }
        }
    }
}

/// The definedness of the arithmetic flags after the instructions (a register-count shift
/// counts as leaving every flag undefined: the generator does not track CL).
fn defined_after(instructions: &[od_isa::long_decode::Instruction], mut defined: u64) -> u64 {
    use od_isa::long_decode::{Operand, Operation};
    for instruction in instructions {
        defined = match instruction.operation {
            Operation::BitScan { .. } if instruction.prefixes.group1 == Some(0xf3) => CF | ZF,
            Operation::Shift {
                count: Operand::Immediate(count),
                ..
            } => instruction
                .flag_effects_for_count(count as u8)
                .apply(defined),
            Operation::Shift { .. } => 0,
            _ => instruction.flag_effects().apply(defined),
        } & ARITHMETIC_FLAGS;
    }
    defined
}

/// The arithmetic flags condition `cc` (the low four bits of a Jcc/SETcc/CMOVcc opcode) reads.
fn cc_reads(cc: u8) -> u64 {
    match cc & 0xF {
        0 | 1 => OF,
        2 | 3 => CF,
        4 | 5 => ZF,
        6 | 7 => CF | ZF,
        8 | 9 => SF,
        0xA | 0xB => PF,
        0xC | 0xD => SF | OF,
        _ => ZF | SF | OF,
    }
}

/// The arithmetic flags an instruction reads.
fn reads_of(instruction: &od_isa::long_decode::Instruction) -> u64 {
    use od_isa::long_decode::{ArithmeticKind, Operation, ShiftKind};
    match instruction.operation {
        Operation::Branch { condition, .. }
        | Operation::SetCondition { condition, .. }
        | Operation::ConditionalMove { condition, .. } => cc_reads(condition as u8),
        Operation::Arithmetic {
            kind: ArithmeticKind::Adc | ArithmeticKind::Sbb,
            ..
        } => CF,
        Operation::Shift {
            kind: ShiftKind::Rcl | ShiftKind::Rcr,
            ..
        } => CF,
        Operation::PushFlags => ARITHMETIC_FLAGS,
        _ => 0,
    }
}

/// Whether every flag the instructions read is defined when they read it.
fn reads_defined(instructions: &[od_isa::long_decode::Instruction], mut defined: u64) -> bool {
    for instruction in instructions {
        if reads_of(instruction) & !defined != 0 {
            return false;
        }
        defined = defined_after(std::slice::from_ref(instruction), defined);
    }
    true
}

// ---- templates -----------------------------------------------------------------------------------

const SIZES: [u8; 4] = [1, 2, 4, 8];

/// One family of hand-encoded instruction forms. `variant` selects the form (every variant is
/// run by the template tests); the generator randomizes registers, immediates and addresses.
/// A template is stack-neutral, keeps RBX/RBP/RSP and falls through to its end.
struct Template {
    name: &'static str,
    variants: u64,
    /// Whether every instruction of `variant` is one `jit::plan` admits (checked by a test).
    jit: fn(u64) -> bool,
    emit: fn(&mut Asm, &mut Rng, u64),
}

fn yes(_: u64) -> bool {
    true
}

fn no(_: u64) -> bool {
    false
}

/// Every ALU form is a template (ADC/SBB of 8 or 16 bits since REG-PIN stage 4).
fn alu_jit(_variant: u64) -> bool {
    true
}

/// `stack_slow` variant 1 (PUSH imm32; POPF) is admitted since the POPFQ template (T9);
/// variant 0 (memory PUSH/POP) stays on the general path.
fn stack_slow_jit(variant: u64) -> bool {
    variant == 1
}

fn alu_rr(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let kind = (v % 8) as u8;
    let size = SIZES[(v / 8 % 4) as usize];
    let direction = (v / 32 % 2) as u8;
    let (a, b) = two(rng);
    let b = if rng.chance(10) { a } else { b };
    asm.op(
        &[],
        size,
        &[wide(kind * 8 + direction * 2, size)],
        b,
        Rm::R(a),
        &[],
    );
}

fn alu_ri(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let kind = (v % 8) as u8;
    let size = SIZES[(v / 8 % 4) as usize];
    let value = rng.value();
    match v / 32 % 3 {
        0 => asm.op(
            &[],
            size,
            &[wide(0x80, size)],
            kind,
            Rm::R(free(rng)),
            &imm(size, value),
        ),
        1 if size > 1 => asm.op(&[], size, &[0x83], kind, Rm::R(free(rng)), &[value as u8]),
        1 => asm.op(&[], 1, &[0x80], kind, Rm::R(free(rng)), &[value as u8]),
        // The accumulator form.
        _ => {
            let mut prefixes = Vec::new();
            if size == 2 {
                prefixes.push(0x66);
            }
            if size == 8 {
                prefixes.push(0x48);
            }
            prefixes.push(wide(kind * 8 + 4, size));
            asm.raw(&prefixes);
            asm.raw(&imm(size, value));
        }
    }
}

fn alu_rm(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let kind = (v % 8) as u8;
    let size = SIZES[(v / 8 % 4) as usize];
    let operand = mem(rng, size);
    asm.op(
        &[],
        size,
        &[wide(kind * 8 + 2, size)],
        free(rng),
        operand,
        &[],
    );
}

fn alu_mr(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let kind = (v % 8) as u8;
    let size = SIZES[(v / 8 % 4) as usize];
    let operand = mem(rng, size);
    asm.op(&[], size, &[wide(kind * 8, size)], free(rng), operand, &[]);
}

fn alu_mi(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let kind = (v % 8) as u8;
    let size = SIZES[(v / 8 % 4) as usize];
    let operand = mem(rng, size);
    let value = rng.value();
    if v / 32 % 2 == 1 && size > 1 {
        asm.op(&[], size, &[0x83], kind, operand, &[value as u8]);
    } else {
        asm.op(
            &[],
            size,
            &[wide(0x80, size)],
            kind,
            operand,
            &imm(size, value),
        );
    }
}

/// INC/DEC, NEG/NOT of a register or memory.
fn unary(asm: &mut Asm, rng: &mut Rng, v: u64) {
    // 0 INC, 1 DEC (FE/FF), 2 NOT, 3 NEG (F6/F7).
    let kind = v % 4;
    let size = SIZES[(v / 4 % 4) as usize];
    let operand = if v / 16 % 2 == 0 {
        Rm::R(free(rng))
    } else {
        mem(rng, size)
    };
    let (opcode, reg) = match kind {
        0 => (0xFE, 0),
        1 => (0xFE, 1),
        2 => (0xF6, 2),
        _ => (0xF6, 3),
    };
    asm.op(&[], size, &[wide(opcode, size)], reg, operand, &[]);
}

fn test_op(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = SIZES[(v % 4) as usize];
    let value = rng.value();
    match v / 4 % 5 {
        0 => {
            let (a, b) = two(rng);
            asm.op(&[], size, &[wide(0x84, size)], b, Rm::R(a), &[]);
        }
        1 => {
            let mut bytes = Vec::new();
            if size == 2 {
                bytes.push(0x66);
            }
            if size == 8 {
                bytes.push(0x48);
            }
            bytes.push(wide(0xA8, size));
            bytes.extend(imm(size, value));
            asm.raw(&bytes);
        }
        2 => asm.op(
            &[],
            size,
            &[wide(0xF6, size)],
            0,
            Rm::R(free(rng)),
            &imm(size, value),
        ),
        3 => {
            let operand = mem(rng, size);
            asm.op(&[], size, &[wide(0x84, size)], free(rng), operand, &[]);
        }
        _ => {
            let operand = mem(rng, size);
            asm.op(
                &[],
                size,
                &[wide(0xF6, size)],
                0,
                operand,
                &imm(size, value),
            );
        }
    }
}

const SHIFT_KINDS: [u8; 7] = [0, 1, 2, 3, 4, 5, 7];

fn shift_count(rng: &mut Rng, width: u64, index: u64) -> u8 {
    match index {
        0 => 0,
        1 => 1,
        2 => (width - 1) as u8,
        3 => width as u8,
        4 => (width + 1) as u8,
        5 => 31,
        6 => 63,
        _ => rng.below(256) as u8,
    }
}

fn shift_imm_jit(v: u64) -> bool {
    let kind = SHIFT_KINDS[(v % 7) as usize];
    let size = SIZES[(v / 7 % 4) as usize];
    let width = u32::from(size) * 8;
    // REG-PIN stage 4: ROL/ROR of 8 and 16 bits by any immediate too (`shift_any`); RCL/RCR
    // of every width by any immediate likewise (the through-carry loop).
    if width >= 32 || matches!(kind, 0 | 1 | 2 | 3) {
        return true;
    }
    // 8/16 bits: SHL/SHR/SAR by an immediate below the width; the random count is decided in
    // the generator (kept below the width there).
    let index = v / 28 % 8;
    let count = match index {
        0 => 0,
        1 => 1,
        2 => width - 1,
        3 => width,
        4 => width + 1,
        5 => 31,
        6 => 63,
        _ => 0,
    } & 0x1F;
    matches!(kind, 4 | 5 | 7) && count < width
}

fn shift_imm(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let kind = SHIFT_KINDS[(v % 7) as usize];
    let size = SIZES[(v / 7 % 4) as usize];
    let width = u64::from(size) * 8;
    let index = v / 28 % 8;
    let mut count = shift_count(rng, width, index);
    if index == 7 && width < 32 {
        count = rng.below(width) as u8;
    }
    let dst = Rm::R(free(rng));
    if count == 1 && rng.chance(50) {
        asm.op(&[], size, &[wide(0xD0, size)], kind, dst, &[]);
    } else {
        asm.op(&[], size, &[wide(0xC0, size)], kind, dst, &[count]);
    }
}

/// SHL/SHR/SAR/ROL/ROR/RCL by CL (CL set first).
const CL_KINDS: [u8; 6] = [4, 5, 7, 0, 1, 2];

/// The counts of [`shift_cl`] (the categories of [`shift_count`]: 0, 1, width - 1, width,
/// width + 1, 31, random).
const CL_COUNTS: [u64; 7] = [0, 1, 2, 3, 4, 5, 7];

/// SHL/SHR/SAR and ROL/ROR at every width are templates (the 8/16-bit rotates since REG-PIN
/// stage 4, `shift_any`); RCL is the general step's. An 8/16-bit shift whose masked count is the
/// width or more leaves for the general step at run time ([`shift_cl_slow`]).
fn shift_cl_jit(v: u64) -> bool {
    let kind = CL_KINDS[(v % 6) as usize];
    matches!(kind, 4 | 5 | 7 | 0 | 1 | 2)
}

/// S7-32 J1d: the variants of [`shift_cl`] that the plan admits but that run on the general step:
/// 8/16-bit SHL/SHR/SAR by the width, the width + 1 and 31 (a masked count of the width or more),
/// and 8/16-bit RCL by the width + 1 (a whole turn of the carry ring: CF's definedness is the
/// general step's there).
fn shift_cl_slow() -> Vec<String> {
    (0..6 * 4 * CL_COUNTS.len() as u64)
        .filter(|v| {
            let kind = CL_KINDS[(v % 6) as usize];
            let size = SIZES[(v / 6 % 4) as usize];
            let index = CL_COUNTS[(v / 24 % 7) as usize];
            (size <= 2 && matches!(kind, 4 | 5 | 7) && matches!(index, 3 | 4 | 5))
                || (size <= 2 && kind == 2 && index == 4)
        })
        .map(|v| format!("shift_cl {v}"))
        .collect()
}

fn shift_cl(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let kind = CL_KINDS[(v % 6) as usize];
    let size = SIZES[(v / 6 % 4) as usize];
    let width = u64::from(size) * 8;
    let index = CL_COUNTS[(v / 24 % 7) as usize];
    let mut count = shift_count(rng, width, index);
    if index == 7 && width < 32 && matches!(kind, 4 | 5 | 7) {
        // S7-32 J1d: a random 8/16-bit shift count below the width (bits 7:5 random: masked off).
        count = (count & 0xE0) | rng.below(width) as u8;
    }
    // MOV ECX, count with random upper garbage in the low byte's neighbours.
    let garbage = (rng.next() as u32) & 0xFFFF_FF00;
    asm.mov_imm32(RCX, garbage | u32::from(count));
    asm.op(&[], size, &[wide(0xD2, size)], kind, Rm::R(free(rng)), &[]);
}

fn shift_mem(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = SIZES[(v % 4) as usize];
    let operand = mem(rng, size);
    asm.op(
        &[],
        size,
        &[wide(0xC0, size)],
        4 + (v / 4 % 2) as u8,
        operand,
        &[rng.below(8) as u8],
    );
}

/// REG-PIN stage 4: the number of [`shift_any`] variants: 180 memory forms, then 28 SHLD/SHRD by CL.
pub(super) const SHIFT_ANY_VARIANTS: u64 = 180 + 28;

/// REG-PIN stage 4: SHL/SHR/SAR/ROL/ROR of memory at 8 to 64 bits (variants 0..180: by CL with
/// the counts of [`CL_COUNTS`], by 1 with `D0`/`D1`, by an immediate, the operand sometimes across
/// a page), then SHLD/SHRD r32/r64, r, CL (180..208; the destination or the source sometimes
/// RCX itself).
fn shift_any(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let garbage = (rng.next() as u32) & 0xFFFF_FF00;
    if v >= 180 {
        let v = v - 180;
        let opcode = if v % 2 == 0 { 0xA5 } else { 0xAD };
        let size = [4u8, 8][(v / 2 % 2) as usize];
        let count = shift_count(rng, u64::from(size) * 8, CL_COUNTS[(v / 4 % 7) as usize]);
        let (mut a, mut b) = two(rng);
        match rng.below(4) {
            0 => a = RCX,
            1 => b = RCX,
            _ => {}
        }
        if a == b {
            b = if a == R14 { R15 } else { R14 };
        }
        asm.mov_imm32(RCX, garbage | u32::from(count));
        asm.op(&[], size, &[0x0F, opcode], b, Rm::R(a), &[]);
        return;
    }
    let kind = [0u8, 1, 4, 5, 7][(v % 5) as usize];
    let size = SIZES[(v / 5 % 4) as usize];
    let width = u64::from(size) * 8;
    let mode = v / 20 % 9;
    let operand = mem(rng, size);
    match mode {
        0..7 => {
            let count = shift_count(rng, width, CL_COUNTS[mode as usize]);
            asm.mov_imm32(RCX, garbage | u32::from(count));
            asm.op(&[], size, &[wide(0xD2, size)], kind, operand, &[]);
        }
        7 => asm.op(&[], size, &[wide(0xD0, size)], kind, operand, &[]),
        _ => {
            let rotate = matches!(kind, 0 | 1);
            let count = match rng.below(4) {
                0 => 0,
                1 => 1,
                2 => width - 1,
                _ if rotate => rng.below(256),
                _ => rng.below(width) | (rng.below(8) << 5) & if width == 64 { 0xC0 } else { 0xE0 },
            } as u8;
            asm.op(&[], size, &[wide(0xC0, size)], kind, operand, &[count]);
        }
    }
}

/// REG-PIN stage 4: the variants of [`shift_any`] that the plan admits but that run on the
/// general step: 8/16-bit SHL/SHR/SAR of memory by CL of the width, the width + 1 and 31.
pub(super) fn shift_any_slow() -> Vec<String> {
    (0..180u64)
        .filter(|v| {
            let kind = [0u8, 1, 4, 5, 7][(v % 5) as usize];
            let size = SIZES[(v / 5 % 4) as usize];
            let mode = v / 20 % 9;
            size <= 2
                && matches!(kind, 4 | 5 | 7)
                && mode < 7
                && matches!(CL_COUNTS[mode as usize], 3 | 4 | 5)
        })
        .map(|v| format!("shift_any {v}"))
        .collect()
}

fn shld(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let opcode = if v % 2 == 0 { 0xA4 } else { 0xAC };
    let size = [4u8, 8][(v / 2 % 2) as usize];
    let width = u64::from(size) * 8;
    let count = shift_count(rng, width, [0, 1, 2, 3, 4, 7][(v / 4 % 6) as usize]);
    let (a, b) = two(rng);
    asm.op(&[], size, &[0x0F, opcode], b, Rm::R(a), &[count]);
}

/// REG-PIN stage 4: SHLD/SHRD by CL at 32 and 64 bits are templates (`shift_any`); the 16-bit
/// forms stay the general step's.
fn shld_slow_jit(v: u64) -> bool {
    v % 3 != 0 && v / 3 % 2 == 0
}

/// SHLD/SHRD by CL, and the 16-bit forms.
fn shld_slow(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = [2u8, 4, 8][(v % 3) as usize];
    let (a, b) = two(rng);
    let (a, b) = (
        if a == RCX { R14 } else { a },
        if b == RCX { R15 } else { b },
    );
    if v / 3 % 2 == 0 {
        asm.mov_imm32(RCX, rng.below(u64::from(size) * 8) as u32);
        asm.op(
            &[],
            size,
            &[0x0F, if v / 6 % 2 == 0 { 0xA5 } else { 0xAD }],
            b,
            Rm::R(a),
            &[],
        );
    } else {
        let count = rng.below(16) as u8;
        asm.op(
            &[],
            2,
            &[0x0F, if v / 6 % 2 == 0 { 0xA4 } else { 0xAC }],
            b,
            Rm::R(a),
            &[count],
        );
    }
}

/// BT/BTS/BTR/BTC: register and memory destinations, register and immediate offsets (memory
/// register offsets negative and beyond the operand, with garbage above the operand size).
fn bit(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let kind = (v % 4) as u8;
    let size = [2u8, 4, 8][(v / 4 % 3) as usize];
    let register_opcode = [0xA3, 0xAB, 0xB3, 0xBB][kind as usize];
    match v / 12 % 4 {
        0 => {
            let (a, b) = two(rng);
            asm.op(&[], size, &[0x0F, register_opcode], b, Rm::R(a), &[]);
        }
        1 => asm.op(
            &[],
            size,
            &[0x0F, 0xBA],
            4 + kind,
            Rm::R(free(rng)),
            &[rng.below(256) as u8],
        ),
        2 => {
            let offset_register = rng.pick(&[RAX, RCX, RDX, RSI, RDI, R8, R13]);
            let bits: i64 = match rng.below(3) {
                0 => rng.below(64) as i64,
                1 => -(rng.below(0x8000) as i64) - 1,
                _ => rng.below(0x10000) as i64,
            };
            let value = match size {
                2 => (bits as u16 as u64) | (rng.next() << 16),
                4 => (bits as u32 as u64) | (rng.next() << 32),
                _ => bits as u64,
            };
            asm.mov_imm(offset_register, value);
            let base = if rng.chance(50) { RBX } else { RBP };
            let disp = rng.below(0x100) as i32;
            asm.op(
                &[],
                size,
                &[0x0F, register_opcode],
                offset_register,
                Rm::M(base, disp),
                &[],
            );
        }
        _ => {
            let operand = mem(rng, size);
            asm.op(
                &[],
                size,
                &[0x0F, 0xBA],
                4 + kind,
                operand,
                &[rng.below(256) as u8],
            );
        }
    }
}

fn bitscan(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (prefixes, opcode): (&[u8], u8) = match v % 3 {
        0 => (&[], 0xBC),
        1 => (&[], 0xBD),
        _ => (&[0xF3], 0xBC),
    };
    let size = [4u8, 8][(v / 3 % 2) as usize];
    let (dst, src) = two(rng);
    if v / 6 % 2 == 0 {
        if rng.chance(25) {
            asm.op(&[], 8, &[0x31], src, Rm::R(src), &[]);
        }
        asm.op(prefixes, size, &[0x0F, opcode], dst, Rm::R(src), &[]);
    } else {
        let operand = mem(rng, size);
        asm.op(prefixes, size, &[0x0F, opcode], dst, operand, &[]);
    }
}

/// MUL, one-operand IMUL, IMUL r, r/m, IMUL r, r/m, imm.
fn mul(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = [4u8, 8][(v / 4 % 2) as usize];
    let operand = if v / 8 % 2 == 0 {
        Rm::R(free(rng))
    } else {
        mem(rng, size)
    };
    match v % 4 {
        0 => asm.op(&[], size, &[0xF7], 4, operand, &[]),
        1 => asm.op(&[], size, &[0xF7], 5, operand, &[]),
        2 => asm.op(&[], size, &[0x0F, 0xAF], free(rng), operand, &[]),
        _ => {
            if rng.chance(50) {
                asm.op(&[], size, &[0x6B], free(rng), operand, &[rng.next() as u8]);
            } else {
                asm.op(&[], size, &[0x69], free(rng), operand, &imm(4, rng.value()));
            }
        }
    }
}

fn mul_narrow(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = [1u8, 2][(v % 2) as usize];
    let operand = if v / 2 % 2 == 0 {
        Rm::R(free(rng))
    } else {
        mem(rng, size)
    };
    asm.op(
        &[],
        size,
        &[wide(0xF6, size)],
        4 + (v / 4 % 2) as u8,
        operand,
        &[],
    );
}

/// DIV/IDIV that do not fault: RDX below the divisor (DIV) or the sign of RAX (IDIV).
fn divide(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let signed = v % 2 == 1;
    let size = [4u8, 8][(v / 2 % 2) as usize];
    let divisor = rng.pick(&[RCX, RSI, RDI, R8, R13, R15]);
    let top = if size == 8 { 1u64 << 63 } else { 1u64 << 31 };
    let mask = if size == 8 { u64::MAX } else { 0xFFFF_FFFF };
    if signed {
        let mut value = rng.value() & mask;
        if value == 0 || value == mask {
            value = 7;
        }
        if rng.chance(30) {
            value = 1;
        }
        asm.mov_imm(divisor, value | (rng.next() & !mask));
        // CDQ / CQO.
        asm.raw(if size == 8 { &[0x48, 0x99] } else { &[0x99] });
    } else {
        let value = (rng.value() | top) & mask;
        asm.mov_imm(divisor, value | (rng.next() & !mask));
        asm.mov_imm(RDX, rng.below(value) | (rng.next() & !mask));
    }
    if v / 4 % 2 == 0 {
        asm.op(
            &[],
            size,
            &[0xF7],
            if signed { 7 } else { 6 },
            Rm::R(divisor),
            &[],
        );
    } else {
        let operand = Rm::M(RBX, (rng.below(0x200) * 8) as i32);
        asm.op(&[], size, &[0x89], divisor, operand, &[]);
        asm.op(&[], size, &[0xF7], if signed { 7 } else { 6 }, operand, &[]);
    }
}

fn cmov(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let cc = (v % 16) as u8;
    let size = [2u8, 4, 8][(v / 16 % 3) as usize];
    let operand = if v / 48 % 2 == 0 {
        Rm::R(free(rng))
    } else {
        mem(rng, size)
    };
    asm.op(&[], size, &[0x0F, 0x40 + cc], free(rng), operand, &[]);
}

fn setcc(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let cc = (v % 16) as u8;
    match v / 16 % 3 {
        0 => asm.op(&[], 1, &[0x0F, 0x90 + cc], 0, Rm::R(free(rng)), &[]),
        // AH, CH or DH (no REX).
        1 => asm.enc(
            &[],
            false,
            false,
            &[0x0F, 0x90 + cc],
            0,
            Rm::R(4 + rng.below(3) as u8),
            &[],
        ),
        _ => {
            let operand = mem(rng, 1);
            asm.op(&[], 1, &[0x0F, 0x90 + cc], 0, operand, &[]);
        }
    }
}

/// Jcc over a filler that changes no flag.
fn jcc(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let cc = (v % 16) as u8;
    let body = filler(free(rng));
    if v / 16 % 2 == 0 {
        asm.raw(&[0x70 + cc, body.len() as u8]);
    } else {
        asm.raw(&[0x0F, 0x80 + cc]);
        asm.raw(&(body.len() as i32).to_le_bytes());
    }
    asm.raw(&body);
}

/// JMP short/near over a filler.
fn jmp(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let body = filler(free(rng));
    if v % 2 == 0 {
        asm.raw(&[0xEB, body.len() as u8]);
    } else {
        asm.raw(&[0xE9]);
        asm.raw(&(body.len() as i32).to_le_bytes());
    }
    asm.raw(&body);
}

fn push_reg(asm: &mut Asm, reg: u8, word: bool) {
    if word {
        asm.raw(&[0x66]);
    }
    if reg >= 8 {
        asm.raw(&[0x41]);
    }
    asm.raw(&[0x50 + (reg & 7)]);
}

fn pop_reg(asm: &mut Asm, reg: u8, word: bool) {
    if word {
        asm.raw(&[0x66]);
    }
    if reg >= 8 {
        asm.raw(&[0x41]);
    }
    asm.raw(&[0x58 + (reg & 7)]);
}

/// `LEA reg, [rip + target]`.
fn lea_rip(asm: &mut Asm, reg: u8, target: u64) {
    asm.enc(&[], true, false, &[0x8D], reg, Rm::Rip(target), &[]);
}

/// Stack forms: PUSH/POP, PUSH imm, PUSHF, CALL/RET (also RET imm16), indirect CALL/JMP through
/// a register and memory, LEAVE. Every form leaves RSP as it found it.
fn stack(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (a, b) = two(rng);
    match v {
        0 => {
            push_reg(asm, a, false);
            pop_reg(asm, b, false);
        }
        1 => {
            push_reg(asm, a, true);
            pop_reg(asm, b, true);
        }
        2 => {
            asm.raw(&[0x6A, rng.next() as u8]);
            pop_reg(asm, b, false);
        }
        3 => {
            asm.raw(&[0x68]);
            asm.raw(&(rng.next() as u32).to_le_bytes());
            pop_reg(asm, b, false);
        }
        4 => {
            asm.raw(&[0x9C]);
            pop_reg(asm, b, false);
        }
        5 | 6 => {
            // [push a]; call sub; jmp end; sub: bump b; ret [8]; end:
            if v == 6 {
                push_reg(asm, a, false);
            }
            let body = filler(b);
            let ret: &[u8] = if v == 6 { &[0xC2, 8, 0] } else { &[0xC3] };
            asm.raw(&[0xE8]);
            asm.raw(&2i32.to_le_bytes());
            asm.raw(&[0xEB, (body.len() + ret.len()) as u8]);
            asm.raw(&body);
            asm.raw(ret);
        }
        7 | 8 | 12 => {
            // lea r, [rip + sub]; [mov [rbx + d], r]; call r / call [rbx + d]; jmp end;
            // sub: bump b; ret; end:
            let reg = if v == 12 { RAX } else { R11 };
            let b = if b == reg { R14 } else { b };
            let disp = (rng.below(0x100) * 8) as i32;
            let body = filler(b);
            let call = |asm: &mut Asm, sub: u64| {
                lea_rip(asm, reg, sub);
                if v == 8 {
                    asm.op(&[], 8, &[0x89], reg, Rm::M(RBX, disp), &[]);
                    asm.raw(&[0xFF, 0x93]);
                    asm.raw(&disp.to_le_bytes());
                } else if reg >= 8 {
                    asm.raw(&[0x41, 0xFF, 0xD0 + (reg & 7)]);
                } else {
                    asm.raw(&[0xFF, 0xD0 + reg]);
                }
                asm.raw(&[0xEB, body.len() as u8 + 1]);
            };
            let mut probe = Asm::new(asm.pc());
            call(&mut probe, 0);
            let sub = probe.pc();
            call(asm, sub);
            asm.raw(&body);
            asm.raw(&[0xC3]);
        }
        9 | 10 => {
            // lea r11, [rip + target]; [mov [rbx + d], r11]; jmp r11 / jmp [rbx + d]; bump; target:
            let disp = (rng.below(0x100) * 8) as i32;
            let tail = |asm: &mut Asm| {
                if v == 10 {
                    asm.op(&[], 8, &[0x89], R11, Rm::M(RBX, disp), &[]);
                    asm.raw(&[0xFF, 0xA3]);
                    asm.raw(&disp.to_le_bytes());
                } else {
                    asm.raw(&[0x41, 0xFF, 0xE3]);
                }
            };
            let body = filler(if b == R11 { R14 } else { b });
            let mut probe = Asm::new(asm.pc());
            lea_rip(&mut probe, R11, 0);
            tail(&mut probe);
            let target = probe.pc() + body.len() as u64;
            lea_rip(asm, R11, target);
            tail(asm);
            asm.raw(&body);
        }
        11 => {
            // push rbp; mov rbp, rsp; sub rsp, n; mov [rbp - 8], a; leave
            push_reg(asm, RBP, false);
            asm.op(&[], 8, &[0x89], RSP, Rm::R(RBP), &[]);
            asm.op(&[], 8, &[0x83], 5, Rm::R(RSP), &[0x20]);
            asm.op(&[], 8, &[0x89], a, Rm::M(RBP, -8), &[]);
            asm.raw(&[0xC9]);
        }
        _ => {
            push_reg(asm, a, false);
            push_reg(asm, b, false);
            pop_reg(asm, a, false);
            pop_reg(asm, b, false);
        }
    }
}

/// PUSH/POP of memory (variant 0, the general path) and PUSH imm32; POPF (variant 1, the
/// POPFQ template since T9).
fn stack_slow(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let operand = Rm::M(RBX, (rng.below(0x200) * 8) as i32);
    match v {
        0 => {
            asm.enc(&[], false, false, &[0xFF], 6, operand, &[]);
            asm.enc(&[], false, false, &[0x8F], 0, operand, &[]);
        }
        _ => {
            // PUSH imm32 of random arithmetic flags (DF clear); POPF.
            let flags = (rng.next() & ARITHMETIC_FLAGS) | 2;
            asm.raw(&[0x68]);
            asm.raw(&(flags as u32).to_le_bytes());
            asm.raw(&[0x9D]);
        }
    }
}

/// LEA with base, base + index * scale, RIP-relative, 32-bit destination, 32-bit address size.
fn lea(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let dst = free(rng);
    let base = rng.below(16) as u8;
    let index = loop {
        let index = rng.below(16) as u8;
        if index != RSP {
            break index;
        }
    };
    let disp = rng.next() as i32 >> rng.below(32);
    let scale = rng.below(4) as u8;
    match v {
        0 => asm.op(&[], 8, &[0x8D], dst, Rm::M(base, disp), &[]),
        1 => asm.op(&[], 8, &[0x8D], dst, Rm::Sib(base, index, scale, disp), &[]),
        2 => {
            let target = asm.pc().wrapping_add(disp as i64 as u64);
            asm.op(&[], 8, &[0x8D], dst, Rm::Rip(target), &[]);
        }
        3 => asm.op(&[], 4, &[0x8D], dst, Rm::Sib(base, index, scale, disp), &[]),
        4 => asm.op(
            &[0x67],
            8,
            &[0x8D],
            dst,
            Rm::Sib(base, index, scale, disp),
            &[],
        ),
        _ => asm.op(&[], 2, &[0x8D], dst, Rm::M(base, disp), &[]),
    }
}

/// A data address for a RIP-relative operand (in the same half as the code).
fn data_target(asm: &Asm, rng: &mut Rng, size: u8) -> u64 {
    (asm.pc() & HIGH) + DATA + rng.below(0x8000 - u64::from(size))
}

fn mov(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = SIZES[(v % 4) as usize];
    let (a, b) = two(rng);
    let value = rng.value();
    match v / 4 % 12 {
        0 => asm.op(&[], size, &[wide(0x88, size)], b, Rm::R(a), &[]),
        1 => asm.op(&[], size, &[wide(0x8A, size)], b, Rm::R(a), &[]),
        2 => match size {
            8 => asm.mov_imm(a, value),
            1 => asm.raw(&[0x40 | (a >> 3), 0xB0 + (a & 7), value as u8]),
            _ => {
                let mut bytes = Vec::new();
                if size == 2 {
                    bytes.push(0x66);
                }
                if a >= 8 {
                    bytes.push(0x41);
                }
                bytes.push(0xB8 + (a & 7));
                bytes.extend(imm(size, value));
                asm.raw(&bytes);
            }
        },
        3 => asm.op(
            &[],
            size,
            &[wide(0xC6, size)],
            0,
            Rm::R(a),
            &imm(size, value),
        ),
        4 => {
            let operand = mem(rng, size);
            asm.op(&[], size, &[wide(0x8A, size)], b, operand, &[]);
        }
        5 => {
            let operand = mem(rng, size);
            asm.op(&[], size, &[wide(0x88, size)], b, operand, &[]);
        }
        6 => {
            let operand = mem(rng, size);
            asm.op(
                &[],
                size,
                &[wide(0xC6, size)],
                0,
                operand,
                &imm(size, value),
            );
        }
        7 | 8 => {
            let index = rng.pick(&[RSI, RDI, R8, R13]);
            let b = if b == index { R14 } else { b };
            let scale = rng.below(4) as u8;
            asm.mov_imm32(index, rng.below(0x400) as u32);
            let operand = Rm::Sib(RBX, index, scale, rng.below(0x100) as i32 - 0x80);
            let opcode = if v / 4 % 12 == 7 { 0x8A } else { 0x88 };
            asm.op(&[], size, &[wide(opcode, size)], b, operand, &[]);
        }
        9 => {
            let address = (DATA + rng.below(0x8000 - u64::from(size))) as i32;
            asm.op(&[], size, &[wide(0x8A, size)], b, Rm::Abs(address), &[]);
        }
        10 => {
            let target = data_target(asm, rng, size);
            asm.op(&[], size, &[wide(0x8A, size)], b, Rm::Rip(target), &[]);
        }
        _ => {
            let target = data_target(asm, rng, size);
            asm.op(&[], size, &[wide(0x88, size)], b, Rm::Rip(target), &[]);
        }
    }
}

/// MOVZX/MOVSX of a byte or word, MOVSXD; register and memory sources.
fn movx(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let kind = v % 5;
    // The decoder has no MOVZX/MOVSX r16, r/m16.
    let size = if kind == 4 {
        8
    } else if matches!(kind, 1 | 3) {
        [4u8, 4, 8][(v / 5 % 3) as usize]
    } else {
        [2u8, 4, 8][(v / 5 % 3) as usize]
    };
    let source_size = match kind {
        0 | 2 => 1,
        1 | 3 => 2,
        _ => 4,
    };
    let (dst, src) = two(rng);
    let operand = if v / 15 % 2 == 0 {
        Rm::R(src)
    } else {
        mem(rng, source_size)
    };
    let opcode: &[u8] = match kind {
        0 => &[0x0F, 0xB6],
        1 => &[0x0F, 0xB7],
        2 => &[0x0F, 0xBE],
        3 => &[0x0F, 0xBF],
        _ => &[0x63],
    };
    // A byte source register needs REX for SIL/DIL and R8B-R15B (the low byte of every register).
    let mut prefixes = Vec::new();
    if size == 2 {
        prefixes.push(0x66);
    }
    asm.enc(
        &prefixes,
        size == 8,
        source_size == 1,
        opcode,
        dst,
        operand,
        &[],
    );
}

/// XCHG r, r (the general path) and XCHG m, r (S7-32 J1b: a template, `XchgMemory`).
fn xchg(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (a, b) = two(rng);
    let size = [4u8, 8][(v / 2 % 2) as usize];
    if v % 2 == 0 {
        asm.op(&[], size, &[0x87], b, Rm::R(a), &[]);
    } else {
        let operand = Rm::M(RBX, (rng.below(0x200) * 8) as i32);
        asm.op(&[], size, &[0x87], b, operand, &[]);
    }
}

/// S7-32 J1b: both forms of [`xchg`] now have a template (the memory form since J1b, the
/// register form since TURBO_GEEKBENCH T8).

/// CMPXCHG m32/m64 with LOCK, without a prefix and with a DS prefix, the accumulator equal to the
/// memory (loaded first) or not.
/// Equal accumulator: variants 0..6 of `cmpxchg_any`.
fn cmpxchg(asm: &mut Asm, rng: &mut Rng, v: u64) {
    cmpxchg_any(asm, rng, v % 6);
}

/// Unequal accumulator: variants 6..12 of `cmpxchg_any` (a known mismatch, see
/// `cmpxchg_with_an_unequal_accumulator_loads_the_old_memory_value`).
fn cmpxchg_unequal(asm: &mut Asm, rng: &mut Rng, v: u64) {
    cmpxchg_any(asm, rng, 6 + v % 6);
}

fn cmpxchg_any(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let prefix: &[u8] = [&[0xF0u8][..], &[], &[0x3E]][(v % 3) as usize];
    let size = [4u8, 8][(v / 3 % 2) as usize];
    let operand = Rm::M(RBX, (rng.below(0x400) * u64::from(size)) as i32 - 0x400);
    if v / 6 % 2 == 0 {
        asm.op(&[], size, &[0x8B], RAX, operand, &[]);
    }
    let source = loop {
        let source = free(rng);
        if source != RAX {
            break source;
        }
    };
    asm.op(prefix, size, &[0x0F, 0xB1], source, operand, &[]);
}

fn xadd(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let prefix: &[u8] = [&[0xF0u8][..], &[], &[0x3E]][(v % 3) as usize];
    let size = [4u8, 8][(v / 3 % 2) as usize];
    let operand = Rm::M(RBX, (rng.below(0x400) * u64::from(size)) as i32 - 0x400);
    asm.op(prefix, size, &[0x0F, 0xC1], free(rng), operand, &[]);
}

/// CWDE, CDQE, CDQ, CQO; then CBW, CWD (the general path).
fn signext(asm: &mut Asm, _: &mut Rng, v: u64) {
    asm.raw(match v {
        0 => &[0x98],
        1 => &[0x48, 0x98],
        2 => &[0x99],
        3 => &[0x48, 0x99],
        4 => &[0x66, 0x98],
        _ => &[0x66, 0x99],
    });
}

fn signext_jit(v: u64) -> bool {
    v < 4
}

fn bswap(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let reg = free(rng);
    let rex = 0x40 | if v == 1 { 8 } else { 0 } | (reg >> 3);
    if rex != 0x40 {
        asm.raw(&[rex]);
    }
    asm.raw(&[0x0F, 0xC8 + (reg & 7)]);
}

/// CLD, STD + CLD, NOP, NOP r/m, PAUSE, ENDBR64, LFENCE, INVLPG, CLI, STI, CLI + STI.
fn misc(asm: &mut Asm, rng: &mut Rng, v: u64) {
    match v {
        0 => asm.raw(&[0xFC]),
        1 => asm.raw(&[0xFD, 0xFC]),
        2 => asm.raw(&[0x90]),
        3 => asm.raw(if rng.chance(50) {
            &[0x0F, 0x1F, 0x40, 0x00]
        } else {
            &[0x0F, 0x1F, 0x44, 0x00, 0x00]
        }),
        4 => asm.raw(&[0xF3, 0x90]),
        5 => asm.raw(&[0xF3, 0x0F, 0x1E, 0xFA]),
        6 => asm.raw(&[0x0F, 0xAE, 0xE8]),
        7 => {
            let operand = mem(rng, 1);
            asm.enc(&[], false, false, &[0x0F, 0x01], 7, operand, &[]);
        }
        8 => asm.raw(&[0xFA]),
        // STI, then NOP in its shadow (the general path refuses an STI in the shadow of STI, see
        // `an_sti_in_the_shadow_of_sti_is_refused_by_the_general_step`).
        9 => asm.raw(&[0xFB, 0x90]),
        _ => asm.raw(&[0xFA, 0xFB, 0x90]),
    }
}

/// REP MOVS/STOS of every size: counts 0, 1, small, crossing pages, above the iteration limit,
/// an overlapping forward copy (MOVS) and DF = 1 (STOS, the general path).
fn rep(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let movs = v % 2 == 0;
    let size = SIZES[(v / 2 % 4) as usize];
    let case = v / 8 % 6;
    let count = match case {
        0 => 0,
        1 => 1,
        2 => 2 + rng.below(30),
        3 => 0x1000 / u64::from(size) + rng.below(50),
        4 => REP_ITERATION_WORK_LIMIT + 1 + rng.below(200),
        _ => 3 + rng.below(100),
    };
    // Aligned elements (the helper's case) or not (a crossing element sends REP to the general
    // path).
    let align = if rng.chance(50) {
        !(u64::from(size) - 1)
    } else {
        u64::MAX
    };
    let rdi = (DATA + 0x20 + rng.below(0x800)) & align;
    let rsi = if movs && case == 5 {
        // Forward copy onto itself a few bytes ahead.
        rdi - 1 - rng.below(16)
    } else {
        (BIG_PTR - 0x8000 + rng.below(0x8000)) & align
    };
    asm.mov_imm(RCX, count);
    asm.mov_imm(RDI, rdi);
    asm.mov_imm(RSI, rsi);
    asm.mov_imm(RAX, rng.next());
    let std = !movs && case == 5;
    if std {
        asm.raw(&[0xFD]);
    }
    let mut bytes = vec![0xF3];
    if size == 2 {
        bytes.push(0x66);
    }
    if size == 8 {
        bytes.push(0x48);
    }
    bytes.push(wide(if movs { 0xA4 } else { 0xAA }, size));
    asm.raw(&bytes);
    if std {
        asm.raw(&[0xFC]);
    }
}

/// S7-32: REPE CMPS of every size over a copied region (REP MOVSB first): counts 0 and 1, a
/// mismatch inside, equal to the end, more than the iteration limit, elements crossing a page
/// (the general path), and DF = 1 (the general path).
fn cmps(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = SIZES[(v % 4) as usize];
    let case = v / 4 % 7;
    let elements = match case {
        0 => 0,
        1 => 1,
        2 => 2 + rng.below(60),
        // Equal to the end, sometimes over exactly the iteration limit (it retires).
        3 if rng.chance(40) => REP_ITERATION_WORK_LIMIT,
        3 => 2 + rng.below(60),
        4 => REP_ITERATION_WORK_LIMIT + 1 + rng.below(100),
        _ => 3 + rng.below(40),
    };
    let bytes = elements * u64::from(size);
    // Aligned elements, or in case 5 elements across the end of a page.
    let (src, dst) = if case == 5 {
        let src = BIG_PTR - 0x1000 - bytes / 2 - 1;
        (src, DATA + 0x1000 - bytes / 2 - 3)
    } else {
        let align = !(u64::from(size) - 1);
        (
            (BIG_PTR - 0x8000 + rng.below(0x4000)) & align,
            (DATA + 0x20 + rng.below(0x800)) & align,
        )
    };
    if case != 1 {
        // The destination region a copy of the source (in qwords: a few calls for the longest).
        asm.mov_imm(RSI, src);
        asm.mov_imm(RDI, dst);
        asm.mov_imm(RCX, bytes.div_ceil(8));
        asm.raw(&[0xF3, 0x48, 0xA5]);
    }
    if case == 2 && bytes > 0 {
        // One byte different somewhere (NOT changes no flag).
        asm.mov_imm(RDX, dst + rng.below(bytes));
        asm.enc(&[], false, false, &[0xF6], 2, Rm::M(RDX, 0), &[]);
    }
    asm.mov_imm(RSI, src);
    asm.mov_imm(RDI, dst);
    asm.mov_imm(RCX, elements);
    let std = case == 6;
    if std {
        asm.raw(&[0xFD]);
    }
    let mut encoding = vec![0xF3];
    if size == 2 {
        encoding.push(0x66);
    }
    if size == 8 {
        encoding.push(0x48);
    }
    encoding.push(wide(0xA6, size));
    asm.raw(&encoding);
    if std {
        asm.raw(&[0xFC]);
    }
}

/// REPNE CMPS of every size over a copied region (REP MOVSB first): counts 0 and 1, an equal
/// pair inside, unequal to the end, more than the iteration limit, elements crossing a page
/// (the general path), and DF = 1 (the general path).
fn repne_cmps(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = SIZES[(v % 4) as usize];
    let case = v / 4 % 7;
    let elements = match case {
        0 => 0,
        1 => 1,
        2 => 2 + rng.below(60),
        // Equal to the end, sometimes over exactly the iteration limit (it retires).
        3 if rng.chance(40) => REP_ITERATION_WORK_LIMIT,
        3 => 2 + rng.below(60),
        4 => REP_ITERATION_WORK_LIMIT + 1 + rng.below(100),
        _ => 3 + rng.below(40),
    };
    let bytes = elements * u64::from(size);
    // Aligned elements, or in case 5 elements across the end of a page.
    let (src, dst) = if case == 5 {
        let src = BIG_PTR - 0x1000 - bytes / 2 - 1;
        (src, DATA + 0x1000 - bytes / 2 - 3)
    } else {
        let align = !(u64::from(size) - 1);
        (
            (BIG_PTR - 0x8000 + rng.below(0x4000)) & align,
            (DATA + 0x20 + rng.below(0x800)) & align,
        )
    };
    if case != 1 {
        // The destination region a copy of the source (in qwords: a few calls for the longest).
        asm.mov_imm(RSI, src);
        asm.mov_imm(RDI, dst);
        asm.mov_imm(RCX, bytes.div_ceil(8));
        asm.raw(&[0xF3, 0x48, 0xA5]);
    }
    if case == 2 && bytes > 0 {
        // One byte different somewhere (NOT changes no flag).
        asm.mov_imm(RDX, dst + rng.below(bytes));
        asm.enc(&[], false, false, &[0xF6], 2, Rm::M(RDX, 0), &[]);
    }
    asm.mov_imm(RSI, src);
    asm.mov_imm(RDI, dst);
    asm.mov_imm(RCX, elements);
    let std = case == 6;
    if std {
        asm.raw(&[0xFD]);
    }
    let mut encoding = vec![0xF2];
    if size == 2 {
        encoding.push(0x66);
    }
    if size == 8 {
        encoding.push(0x48);
    }
    encoding.push(wide(0xA6, size));
    asm.raw(&encoding);
    if std {
        asm.raw(&[0xFC]);
    }
}

/// REG-PIN stage 5: REPE SCAS at width `SIZES[v % 4]`, with or without `67` (`v / 4 % 2`), over a
/// zero count, a few elements or more than `REP_ITERATION_WORK_LIMIT` elements (`v / 8 % 3`). The
/// scanned region is zeroed in generated code (REP STOSQ) and the accumulator is 0, so the scan ends
/// at the first element (ZF = 1) — or the bytes `01` of the width, which no zeroed element has, so
/// it runs to the count (a zero count keeps every flag, the limit is the partial boundary).
fn scas(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = SIZES[(v % 4) as usize];
    let address32 = v / 4 % 2 == 1;
    let case = v / 8 % 3;
    let elements = match case {
        0 => 0,
        1 => 1 + rng.below(60),
        _ => REP_ITERATION_WORK_LIMIT + 1 + rng.below(60),
    };
    let align = !(u64::from(size) - 1);
    let start = (DATA + 0x20 + rng.below(0x400)) & align;
    if elements > 0 {
        // Zero the scanned elements first (REP STOSQ over the bytes they cover).
        asm.mov_imm(RDI, start);
        asm.mov_imm(RCX, (elements * u64::from(size)).div_ceil(8));
        asm.mov_imm(RAX, 0);
        asm.raw(&[0xF3, 0x48, 0xAB]);
    }
    asm.mov_imm(RDI, start);
    asm.mov_imm(RCX, elements);
    // Every element equals the accumulator (the region is zero): the scan runs to the count and,
    // past `REP_ITERATION_WORK_LIMIT` elements, to the limit of the loop (the partial boundary).
    // A zero count keeps the value of every flag (the accumulator does not matter there).
    asm.mov_imm(RAX, 0);
    let mut encoding = vec![0xF3];
    if address32 {
        encoding.push(0x67);
    }
    if size == 2 {
        encoding.push(0x66);
    }
    if size == 8 {
        encoding.push(0x48);
    }
    encoding.push(wide(0xAE, size));
    asm.raw(&encoding);
}

/// S7-32 slice S: REPNE SCAS at width `SIZES[v % 4]`, with or without `67` (`v / 4 % 2`), DF 0 or 1
/// (`v / 8 % 2`, restored after), over 0, a few or more than `REP_ITERATION_WORK_LIMIT` elements of
/// the data pages (`v / 16 % 3`); the scanned value is that of an element in the middle when the
/// random choice says so.
fn repne_scas(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = SIZES[(v % 4) as usize];
    let address32 = v / 4 % 2 == 1;
    let std = v / 8 % 2 == 1;
    let elements = match v / 16 % 3 {
        0 => 0,
        1 => 1 + rng.below(60),
        _ => REP_ITERATION_WORK_LIMIT + 1 + rng.below(60),
    };
    let align = !(u64::from(size) - 1);
    let start = if std {
        (DATA + 0x7ff8 - rng.below(0x100)) & align
    } else {
        (DATA + 0x800 + rng.below(0x100)) & align
    };
    asm.mov_imm(RDI, start);
    asm.mov_imm(RCX, elements);
    if rng.chance(50) && elements > 2 {
        // The value of an element in the middle: the scan ends there (ZF = 1).
        let offset = elements / 2 * u64::from(size);
        let at = if std { start - offset } else { start + offset };
        asm.mov_imm(RSI, at);
        asm.raw(&[0x48, 0x8B, 0x06]); // mov rax, [rsi]
    } else {
        asm.mov_imm(RAX, rng.next());
    }
    if std {
        asm.raw(&[0xFD]);
    }
    let mut encoding = vec![0xF2];
    if address32 {
        encoding.push(0x67);
    }
    if size == 2 {
        encoding.push(0x66);
    }
    if size == 8 {
        encoding.push(0x48);
    }
    encoding.push(wide(0xAE, size));
    asm.raw(&encoding);
    if std {
        asm.raw(&[0xFC]);
    }
}

/// REP LODS at width `SIZES[v % 4]`, with or without `67` (`v / 4 % 2`), DF 0 or 1 (`v / 8 % 2`,
/// restored after), over 0, a few or more than `REP_ITERATION_WORK_LIMIT` elements of the data
/// pages (`v / 16 % 3`); the accumulator starts from a random value so the width's preserve /
/// zero-extend semantics are observable.
fn rep_lods(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = SIZES[(v % 4) as usize];
    let address32 = v / 4 % 2 == 1;
    let std = v / 8 % 2 == 1;
    let elements = match v / 16 % 3 {
        0 => 0,
        1 => 1 + rng.below(60),
        _ => REP_ITERATION_WORK_LIMIT + 1 + rng.below(60),
    };
    let align = !(u64::from(size) - 1);
    let start = if std {
        (DATA + 0x7ff8 - rng.below(0x100)) & align
    } else {
        (DATA + 0x800 + rng.below(0x100)) & align
    };
    asm.mov_imm(RSI, start);
    asm.mov_imm(RCX, elements);
    asm.mov_imm(RAX, rng.next());
    if std {
        asm.raw(&[0xFD]);
    }
    let mut encoding = vec![0xF3];
    if address32 {
        encoding.push(0x67);
    }
    if size == 2 {
        encoding.push(0x66);
    }
    if size == 8 {
        encoding.push(0x48);
    }
    encoding.push(wide(0xAC, size));
    asm.raw(&encoding);
    if std {
        asm.raw(&[0xFC]);
    }
}

/// S7-32 slice S: LOOPNE/LOOPE/LOOP/JRCXZ (`E0 + v % 4`), with or without `67` (`v / 4 % 2`). The
/// loops run a two-instruction body the turbo compiles (`add rax, 1; xor rdx, rax`) for a count of
/// 1 or 2..9 (`v / 8 % 2`); JRCXZ jumps over two NOPs with a count of 0 or not with a nonzero one.
fn loop_family(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let opcode = 0xE0 + (v % 4) as u8;
    let address32 = v / 4 % 2 == 1;
    let second = v / 8 % 2 == 1;
    let prefix: &[u8] = if address32 { &[0x67] } else { &[] };
    if opcode == 0xE3 {
        let count = if second { 1 + rng.below(1000) } else { 0 };
        // Upper bits that JECXZ ignores.
        asm.mov_imm(RCX, count | (rng.below(2) << 32));
        asm.raw(prefix);
        asm.raw(&[0xE3, 0x02, 0x90, 0x90]);
        return;
    }
    let count = if second { 2 + rng.below(8) } else { 1 };
    asm.mov_imm(RCX, count);
    let body: [u8; 7] = [0x48, 0x83, 0xC0, 0x01, 0x48, 0x31, 0xC2];
    asm.raw(&body);
    let length = (body.len() + prefix.len() + 2) as i8;
    asm.raw(prefix);
    asm.raw(&[opcode, (-length) as u8]);
}

/// The GS-relative forms `jit::plan` admits.
fn gs(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let wide64 = rng.chance(50);
    let size = if wide64 { 8 } else { 4 };
    // `gs:[disp32]` (per-CPU style) or `gs:[rbx + disp]`: inside the data or ALT pages.
    let operand = if rng.chance(60) {
        Rm::Abs(rng.below(0x2FF0) as i32 & !(i32::from(size) - 1))
    } else {
        Rm::M(RBX, (rng.below(0x7F0)) as i32 & !(i32::from(size) - 1))
    };
    let reg = free(rng);
    let value = rng.value();
    let g: &[u8] = &[0x65];
    match v {
        0 => asm.op(g, 8, &[0x89], reg, operand, &[]),
        1 => asm.op(g, 4, &[0x89], reg, operand, &[]),
        2 => asm.op(g, 2, &[0x89], reg, operand, &[]),
        3 => asm.op(g, 8, &[0x8B], reg, operand, &[]),
        4 => asm.op(g, 4, &[0x8B], reg, operand, &[]),
        5 => asm.enc(g, wide64, false, &[0x0F, 0xB7], reg, operand, &[]),
        6 => asm.enc(g, wide64, false, &[0x0F, 0xB6], reg, operand, &[]),
        7 => asm.enc(g, wide64, false, &[0x0F, 0xBE], reg, operand, &[]),
        8 => asm.op(g, 8, &[0x63], reg, operand, &[]),
        9 => asm.enc(g, false, false, &[0xC6], 0, operand, &[value as u8]),
        10 => asm.op(g, size, &[0xC7], 0, operand, &imm(4, value)),
        11 => asm.enc(g, false, false, &[0xF6], 0, operand, &[value as u8]),
        12 => asm.op(g, 2, &[0xF7], 0, operand, &imm(2, value)),
        13 => asm.op(g, size, &[0xF7], 0, operand, &imm(4, value)),
        14 => asm.op(g, size, &[0xFF], rng.below(2) as u8, operand, &[]),
        15 => asm.op(g, 8, &[0x2B], reg, operand, &[]),
        16 => asm.op(g, size, &[0x03], reg, operand, &[]),
        17 => asm.op(g, size, &[0x3B], reg, operand, &[]),
        18 => asm.op(g, size, &[rng.pick(&[0x0B, 0x23, 0x33])], reg, operand, &[]),
        19 => asm.op(g, size, &[0x39], reg, operand, &[]),
        20 => asm.op(g, size, &[0x01], reg, operand, &[]),
        21 => asm.op(g, size, &[0x83], 7, operand, &[value as u8]),
        22 => asm.op(g, size, &[0x81], 0, operand, &imm(4, value)),
        23 => asm.op(g, size, &[0x81], rng.pick(&[4, 6]), operand, &imm(4, value)),
        _ => asm.op(g, size, &[0x81], 5, operand, &imm(4, value)),
    }
}

fn fs(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let wide64 = rng.chance(50);
    let size = if wide64 { 8 } else { 4 };
    // `gs:[disp32]` (per-CPU style) or `gs:[rbx + disp]`: inside the data or ALT pages.
    let operand = if rng.chance(60) {
        Rm::Abs(rng.below(0x2FF0) as i32 & !(i32::from(size) - 1))
    } else {
        Rm::M(RBX, (rng.below(0x7F0)) as i32 & !(i32::from(size) - 1))
    };
    let reg = free(rng);
    let value = rng.value();
    let g: &[u8] = &[0x64];
    match v {
        0 => asm.op(g, 8, &[0x89], reg, operand, &[]),
        1 => asm.op(g, 4, &[0x89], reg, operand, &[]),
        2 => asm.op(g, 2, &[0x89], reg, operand, &[]),
        3 => asm.op(g, 8, &[0x8B], reg, operand, &[]),
        4 => asm.op(g, 4, &[0x8B], reg, operand, &[]),
        5 => asm.enc(g, wide64, false, &[0x0F, 0xB7], reg, operand, &[]),
        6 => asm.enc(g, wide64, false, &[0x0F, 0xB6], reg, operand, &[]),
        7 => asm.enc(g, wide64, false, &[0x0F, 0xBE], reg, operand, &[]),
        8 => asm.op(g, 8, &[0x63], reg, operand, &[]),
        9 => asm.enc(g, false, false, &[0xC6], 0, operand, &[value as u8]),
        10 => asm.op(g, size, &[0xC7], 0, operand, &imm(4, value)),
        11 => asm.enc(g, false, false, &[0xF6], 0, operand, &[value as u8]),
        12 => asm.op(g, 2, &[0xF7], 0, operand, &imm(2, value)),
        13 => asm.op(g, size, &[0xF7], 0, operand, &imm(4, value)),
        14 => asm.op(g, size, &[0xFF], rng.below(2) as u8, operand, &[]),
        15 => asm.op(g, 8, &[0x2B], reg, operand, &[]),
        16 => asm.op(g, size, &[0x03], reg, operand, &[]),
        17 => asm.op(g, size, &[0x3B], reg, operand, &[]),
        18 => asm.op(g, size, &[rng.pick(&[0x0B, 0x23, 0x33])], reg, operand, &[]),
        19 => asm.op(g, size, &[0x39], reg, operand, &[]),
        20 => asm.op(g, size, &[0x01], reg, operand, &[]),
        21 => asm.op(g, size, &[0x83], 7, operand, &[value as u8]),
        22 => asm.op(g, size, &[0x81], 0, operand, &imm(4, value)),
        23 => asm.op(g, size, &[0x81], rng.pick(&[4, 6]), operand, &imm(4, value)),
        _ => asm.op(g, size, &[0x81], 5, operand, &imm(4, value)),
    }
}

/// The LOCK forms `jit::plan` admits (`LOCK SUB m32, imm8` is variant 10, exercised by its own
/// template below).
fn lock(asm: &mut Asm, rng: &mut Rng, v: u64) {
    lock_any(asm, rng, if v >= 10 { v + 1 } else { v });
}

fn lock_sub_dword_imm8(asm: &mut Asm, rng: &mut Rng, _: u64) {
    lock_any(asm, rng, 10);
}

/// The LOCK forms `jit::plan` admits (aligned operands).
fn lock_any(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = if rng.chance(50) { 8 } else { 4 };
    let base = if rng.chance(30) { RBP } else { RBX };
    let operand = Rm::M(base, (rng.below(0x400) * 8) as i32 - 0x800);
    let reg = free(rng);
    let value = rng.value();
    let l: &[u8] = &[0xF0];
    match v {
        0 => asm.op(l, size, &[0xFF], 0, operand, &[]),
        1 => asm.op(l, size, &[0xFF], 1, operand, &[]),
        2 => asm.op(l, 1, &[0x80], 1, operand, &[value as u8]),
        3 => asm.op(l, size, &[0x81], 1, operand, &imm(4, value)),
        4 => asm.op(l, size, &[0x83], 1, operand, &[value as u8]),
        5 => asm.op(l, 1, &[0x80], 0, operand, &[value as u8]),
        6 => asm.op(l, size, &[0x81], 0, operand, &imm(4, value)),
        7 => asm.op(l, size, &[0x83], 0, operand, &[value as u8]),
        8 => asm.op(l, size, &[0x81], 5, operand, &imm(4, value)),
        9 => asm.op(l, 8, &[0x83], 5, operand, &[value as u8]),
        10 => asm.op(l, 4, &[0x83], 5, operand, &[value as u8]),
        11 => asm.op(l, size, &[0x01], reg, operand, &[]),
        12 => asm.op(l, size, &[0x29], reg, operand, &[]),
        13 => asm.op(l, 1, &[0x80], 4, operand, &[value as u8]),
        14 => asm.op(l, 8, &[0x83], 4, operand, &[value as u8]),
        15 => asm.op(l, 1, &[0x80], 6, operand, &[value as u8]),
        16 => asm.op(l, 8, &[0x21], reg, operand, &[]),
        // LOCK XOR m8, r8 decodes without REX only (AL, CL, DL).
        _ => asm.enc(l, false, false, &[0x30], rng.below(3) as u8, operand, &[]),
    }
}

/// MOV r, Sreg (ES, CS, SS, DS, FS, GS) into a 32- and 64-bit register (the decoder has no 16-bit
/// register form; `MOV RAX, FS/GS` is a separate operation of the general path), and
/// `MOV m16, Sreg` through the flat DS (REG-PIN stage 8), sometimes the last bytes of a page
/// (into the next one).
fn sreg(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let segment = (v % 6) as u8;
    if v >= 18 {
        let base = if rng.chance(30) { RBP } else { RBX };
        let disp = if rng.chance(6) {
            0x1000 - 1 - rng.below(2) as i32
        } else {
            (rng.below(0x400) * 2) as i32 - 0x400
        };
        asm.enc(&[], false, false, &[0x8C], segment, Rm::M(base, disp), &[]);
        return;
    }
    let size = [4u8, 8, 4][(v / 6 % 3) as usize];
    let mut dst = free(rng);
    if dst == RAX && size == 8 && segment >= 4 {
        dst = R13;
    }
    asm.op(&[], size, &[0x8C], segment, Rm::R(dst), &[]);
}

fn rdtsc(asm: &mut Asm, _: &mut Rng, _: u64) {
    asm.raw(&[0x0F, 0x31]);
}

/// S7-32: a 16-byte operand in the data pages (`aligned`: a multiple of 16), by RBX, RBP, an
/// absolute address or RIP; sometimes the last bytes of a page (crossing into the next one) when
/// not aligned.
fn mem128(rng: &mut Rng, aligned: bool) -> Rm {
    let disp = if aligned {
        (rng.below(0x300) as i32 - 0x100) * 16
    } else if rng.chance(15) {
        0x1000 - 1 - rng.below(15) as i32
    } else {
        rng.below(0x3000) as i32 - 0x1000
    };
    match rng.below(5) {
        0 => Rm::M(RBP, disp),
        1 => Rm::Abs((DATA_PTR as i32).wrapping_add(disp)),
        2 => Rm::Rip(DATA_PTR.wrapping_add_signed(i64::from(disp))),
        _ => Rm::M(RBX, disp),
    }
}

/// S7-32: the SSE memory forms with a template: the raw 16-byte moves (aligned and unaligned
/// kinds, MOVNT*), ANDPS/XORPD with an m128 source, MOVD/MOVQ xmm, m32/m64.
fn sse_mem(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let xmm = rng.below(16) as u8;
    // (mandatory prefix, opcode, aligned)
    let (prefix, opcode, aligned): (&[u8], u8, bool) = match v {
        0 => (&[], 0x10, false),
        1 => (&[], 0x11, false),
        2 => (&[], 0x28, true),
        3 => (&[], 0x29, true),
        4 => (&[0x66], 0x6F, true),
        5 => (&[0x66], 0x7F, true),
        6 => (&[0xF3], 0x6F, false),
        7 => (&[0xF3], 0x7F, false),
        8 => (&[0x66], 0x10, false),
        9 => (&[0x66], 0x11, false),
        10 => (&[0x66], 0x28, true),
        11 => (&[0x66], 0x29, true),
        12 => (&[], 0x2B, true),
        13 => (&[0x66], 0x2B, true),
        14 => (&[0x66], 0xE7, true),
        15 => (&[], 0x54, true),
        16 => (&[0x66], 0x57, true),
        _ => (&[0x66], 0x6E, false),
    };
    if v >= 17 {
        // MOVD xmm, m32 / MOVQ xmm, m64.
        let wide = v == 18;
        let operand = mem(rng, if wide { 8 } else { 4 });
        asm.enc(&[0x66], wide, false, &[0x0F, 0x6E], xmm, operand, &[]);
        return;
    }
    let operand = mem128(rng, aligned);
    asm.enc(prefix, false, false, &[0x0F, opcode], xmm, operand, &[]);
}

/// S7-32: the SSE register forms with a template: the XMM moves, the bitwise operations, PADDD,
/// PADDQ, PUNPCKLDQ, PUNPCKLQDQ, PSHUFD, MOVD/MOVQ xmm, r32/r64.
fn sse_reg(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = (rng.below(16) as u8, rng.below(16) as u8);
    let (prefix, opcode): (&[u8], u8) = match v {
        0 => (&[], 0x28),
        1 => (&[], 0x29),
        2 => (&[], 0x10),
        3 => (&[], 0x11),
        4 => (&[0x66], 0x6F),
        5 => (&[0x66], 0x28),
        6 => (&[0x66], 0x29),
        7 => (&[0x66], 0x10),
        8 => (&[0x66], 0x11),
        9 => (&[0x66], 0xDB),
        10 => (&[0x66], 0xDF),
        11 => (&[0x66], 0xEB),
        12 => (&[0x66], 0xEF),
        13 => (&[], 0x54),
        14 => (&[], 0x55),
        15 => (&[], 0x56),
        16 => (&[], 0x57),
        17 => (&[0x66], 0x54),
        18 => (&[0x66], 0x55),
        19 => (&[0x66], 0x56),
        20 => (&[0x66], 0x57),
        21 => (&[0x66], 0xFE),
        22 => (&[0x66], 0xD4),
        23 => (&[0x66], 0x62),
        24 => (&[0x66], 0x6C),
        25 => (&[0x66], 0x70),
        _ => (&[0x66], 0x6E),
    };
    match v {
        25 => {
            let control = rng.next() as u8;
            asm.enc(
                prefix,
                false,
                false,
                &[0x0F, opcode],
                dst,
                Rm::R(src),
                &[control],
            );
        }
        26 | 27 => {
            let gpr = rng.pick(&FREE);
            asm.enc(
                prefix,
                v == 27,
                false,
                &[0x0F, opcode],
                dst,
                Rm::R(gpr),
                &[],
            );
        }
        _ => asm.enc(prefix, false, false, &[0x0F, opcode], dst, Rm::R(src), &[]),
    }
}

/// The SSE floating-point ADD/MUL/SUB in the four shapes (PS, PD, SS, SD) with an XMM or a
/// memory source (packed operands 16-byte aligned, scalar ones 4 or 8 bytes, unaligned).
fn sse_fp(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = (rng.below(16) as u8, rng.below(16) as u8);
    let kind = v / 4 % 3;
    let shape = v % 4;
    let memory = v >= 12;
    let prefix: &[u8] = match shape {
        0 => &[],
        1 => &[0x66],
        2 => &[0xF3],
        _ => &[0xF2],
    };
    let opcode = [0x58u8, 0x59, 0x5C][kind as usize];
    let rm = if memory {
        match shape {
            0 | 1 => mem128(rng, true),
            2 => mem(rng, 4),
            _ => mem(rng, 8),
        }
    } else {
        Rm::R(src)
    };
    asm.enc(prefix, false, false, &[0x0F, opcode], dst, rm, &[]);
}

/// The SSE floating-point MIN/MAX/SQRT/CMP of S2 in the four shapes, register or memory
/// source (packed operands 16-byte aligned, scalar ones 4 or 8 bytes): group `v / 8` selects
/// MIN (0F 5D), MAX (0F 5F), SQRT (0F 51, of the source alone) or CMP (0F C2, imm8 from the
/// run's rng in 0..8), `v % 4` the shape like [`sse_fp`], `v / 4 % 2` the memory source.
fn sse_fp2(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = (rng.below(16) as u8, rng.below(16) as u8);
    let shape = v % 4;
    let memory = v / 4 % 2 == 1;
    let prefix: &[u8] = match shape {
        0 => &[],
        1 => &[0x66],
        2 => &[0xF3],
        _ => &[0xF2],
    };
    let rm = if memory {
        match shape {
            0 | 1 => mem128(rng, true),
            2 => mem(rng, 4),
            _ => mem(rng, 8),
        }
    } else {
        Rm::R(src)
    };
    match v / 8 {
        0 => asm.enc(prefix, false, false, &[0x0F, 0x5D], dst, rm, &[]),
        1 => asm.enc(prefix, false, false, &[0x0F, 0x5F], dst, rm, &[]),
        2 => asm.enc(prefix, false, false, &[0x0F, 0x51], dst, rm, &[]),
        _ => {
            let predicate = rng.below(8) as u8;
            asm.enc(prefix, false, false, &[0x0F, 0xC2], dst, rm, &[predicate]);
        }
    }
}

/// TURBO_AVX A6: VEX.128 FP forms (ADD/SUB/MUL/MIN/MAX/SQRT/CMP): kind `v / 8`, shape
/// `v % 4`, memory source with `v / 4 % 2`, L=0 always (256-bit stays general).
fn sse_vex128(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src1, src) = (
        rng.below(16) as u8,
        rng.below(16) as u8,
        rng.below(16) as u8,
    );
    let shape = v % 4;
    let memory = v / 4 % 2 == 1;
    let prefix: &[u8] = match shape {
        0 => &[],
        1 => &[0x66],
        2 => &[0xF3],
        _ => &[0xF2],
    };
    let rm = if memory {
        match shape {
            0 | 1 => mem128(rng, true),
            2 => mem(rng, 4),
            _ => mem(rng, 8),
        }
    } else {
        Rm::R(src)
    };
    match v / 8 {
        0 => asm.enc_vex(prefix, false, 0x58, dst, src1, rm, &[]),
        1 => asm.enc_vex(prefix, false, 0x59, dst, src1, rm, &[]),
        2 => asm.enc_vex(prefix, false, 0x5c, dst, src1, rm, &[]),
        3 => asm.enc_vex(prefix, false, 0x5d, dst, src1, rm, &[]),
        4 => asm.enc_vex(prefix, false, 0x5f, dst, src1, rm, &[]),
        // Packed SQRT is unary (reserved vvvv = 1111b); scalar SQRT merges src1.
        5 => asm.enc_vex(
            prefix,
            false,
            0x51,
            dst,
            if shape < 2 { 0 } else { src1 },
            rm,
            &[],
        ),
        _ => {
            let predicate = rng.below(8) as u8;
            asm.enc_vex(prefix, false, 0xc2, dst, src1, rm, &[predicate]);
        }
    }
}

/// VEX.128 VPINSRD must remain on the general step until a measured template
/// is added; vary register and memory r/m operands, including extended GPRs.
fn vex_pinsrd(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let dst = rng.below(16) as u8;
    let src1 = rng.below(16) as u8;
    let source = if v & 1 == 0 {
        Rm::R(rng.below(16) as u8)
    } else {
        mem(rng, 4)
    };
    asm.enc_vex3w(3, 1, false, 0x22, dst, src1, source, &[rng.value() as u8]);
}

/// A 32-byte-aligned memory operand for the VEX.256 forms (the interpreter
/// requires 32-byte alignment for packed 256-bit memory operands).
fn mem256(rng: &mut Rng) -> Rm {
    let disp = (rng.below(0x300) as i32 - 0x100) * 32;
    match rng.below(3) {
        0 => Rm::M(RBP, disp),
        1 => Rm::Abs((DATA_PTR as i32).wrapping_add(disp)),
        _ => Rm::M(RBX, disp),
    }
}

/// TURBO_AVX A6 (256-bit): packed VEX FP forms (ADD/SUB/MUL/MIN/MAX/SQRT/CMP) at
/// L=1: kind `v / 4`, shape PS/PD by `v % 2`, memory source with `v / 2 % 2`
/// (32-byte aligned). 28 variants.
fn sse_vex256(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src1, src) = (
        rng.below(16) as u8,
        rng.below(16) as u8,
        rng.below(16) as u8,
    );
    let prefix: &[u8] = if v % 2 == 0 { &[] } else { &[0x66] };
    let rm = if v / 2 % 2 == 1 {
        mem256(rng)
    } else {
        Rm::R(src)
    };
    match v / 4 {
        0 => asm.enc_vex(prefix, true, 0x58, dst, src1, rm, &[]),
        1 => asm.enc_vex(prefix, true, 0x59, dst, src1, rm, &[]),
        2 => asm.enc_vex(prefix, true, 0x5c, dst, src1, rm, &[]),
        3 => asm.enc_vex(prefix, true, 0x5d, dst, src1, rm, &[]),
        4 => asm.enc_vex(prefix, true, 0x5f, dst, src1, rm, &[]),
        5 => asm.enc_vex(prefix, true, 0x51, dst, 0, rm, &[]), // packed SQRT: reserved vvvv
        _ => {
            let predicate = rng.below(8) as u8;
            asm.enc_vex(prefix, true, 0xc2, dst, src1, rm, &[predicate]);
        }
    }
}

/// TURBO_AVX (moves): VEX packed moves and the scalar merge. Kind `v / 2`:
/// 0 load128 DQA, 1 load128 DQU, 2 store128 DQU, 3 load256 DQA, 4 load256 DQU,
/// 5 store256 DQA, 6 store256 DQU, 7 VMOVSS/SD register merge (`v % 2` = SD).
/// 16 variants.
fn sse_vexmove(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let xmm = rng.below(16) as u8;
    match v / 2 {
        0 => asm.enc_vex(&[0x66], false, 0x6f, xmm, 0, mem128(rng, true), &[]),
        1 => asm.enc_vex(&[0xf3], false, 0x6f, xmm, 0, mem128(rng, false), &[]),
        2 => asm.enc_vex(&[0xf3], false, 0x7f, xmm, 0, mem128(rng, false), &[]),
        3 => asm.enc_vex(&[0x66], true, 0x6f, xmm, 0, mem256(rng), &[]),
        4 => asm.enc_vex(&[0xf3], true, 0x6f, xmm, 0, mem128(rng, false), &[]),
        5 => asm.enc_vex(&[0x66], true, 0x7f, xmm, 0, mem256(rng), &[]),
        6 => asm.enc_vex(&[0xf3], true, 0x7f, xmm, 0, mem128(rng, false), &[]),
        _ => {
            let (dst, src1, src) = (
                rng.below(16) as u8,
                rng.below(16) as u8,
                rng.below(16) as u8,
            );
            let pfx: &[u8] = if v % 2 == 0 { &[0xf3] } else { &[0xf2] };
            asm.enc_vex(pfx, false, 0x10, dst, src1, Rm::R(src), &[]);
        }
    }
}

/// TURBO_AVX (shift-imm): VEX shifts by imm8. Kind `v % 10` (opcode, ModRM.reg
/// digit): PSRLW/PSRAW/PSLLW, PSRLD/PSRAD/PSLLD, PSRLQ/PSRLDQ/PSLLQ/PSLLDQ; form
/// `v / 10`: 0 = 128 register, 1 = 256 register, 2 = 128 memory, 3 = 256 memory.
/// Counts include the saturation edges (0, widths, 255). 40 variants.
fn sse_vexshift(asm: &mut Asm, rng: &mut Rng, v: u64) {
    const KINDS: [(u8, u8); 10] = [
        (0x71, 2),
        (0x71, 4),
        (0x71, 6),
        (0x72, 2),
        (0x72, 4),
        (0x72, 6),
        (0x73, 2),
        (0x73, 3),
        (0x73, 6),
        (0x73, 7),
    ];
    let (opcode, digit) = KINDS[(v % 10) as usize];
    let dst = rng.below(16) as u8;
    let count = [0u8, 1, 3, 15, 16, 31, 32, 63, 64, 255][rng.below(10) as usize];
    let (l256, rm) = match v / 10 {
        0 => (false, Rm::R(rng.below(16) as u8)),
        1 => (true, Rm::R(rng.below(16) as u8)),
        2 => (false, mem128(rng, true)),
        _ => (true, mem256(rng)),
    };
    asm.enc_vex(&[0x66], l256, opcode, digit, dst, rm, &[count]);
}

/// TURBO_AVX (VPABS): VPABSB/W/D lane-wise. Kind `v % 3`; form `v / 3` as in
/// `sse_vexshift`. 12 variants.
fn sse_vexpabs(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let opcode = [0x1c, 0x1d, 0x1e][(v % 3) as usize];
    let dst = rng.below(16) as u8;
    let (l256, rm) = match v / 3 {
        0 => (false, Rm::R(rng.below(16) as u8)),
        1 => (true, Rm::R(rng.below(16) as u8)),
        2 => (false, mem128(rng, true)),
        _ => (true, mem256(rng)),
    };
    asm.enc_vex38(&[0x66], l256, opcode, dst, 0, rm, &[]);
}

/// TURBO_AVX (SSE2-int): lane-local VEX integer forms by category `v % 12`
/// (NEON binary, the GP scalar multiplies/sums, PSHUFD, PACKSSWB at 128 bits
/// only — at 256 bits the variant substitutes VPADDQ because PACK-256 is
/// cross-lane and stays general — and shifts by an XMM count); form `v / 12`:
/// 128 register, 256 register, 128 memory, 256 memory. 48 variants.
fn sse_vexint(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src1) = (rng.below(16) as u8, rng.below(16) as u8);
    let l256 = v / 12 % 2 == 1;
    let rm = if v / 24 == 0 {
        Rm::R(rng.below(16) as u8)
    } else if l256 {
        mem256(rng)
    } else {
        mem128(rng, true)
    };
    let (opcode, imm): (u8, &[u8]) = match v % 12 {
        0 => (0xfe, &[]),                         // VPADDD
        1 => (0xd4, &[]),                         // VPADDQ
        2 => (0xdc, &[]),                         // VPADDUSB
        3 => (0xdb, &[]),                         // VPAND
        4 => (0x66, &[]),                         // VPCMPGTD
        5 => (0xe5, &[]),                         // VPMULHW
        6 => (0xf5, &[]),                         // VPMADDWD
        7 => (0xf4, &[]),                         // VPMULUDQ
        8 => (0xf6, &[]),                         // VPSADBW
        9 => (0x70, &[rng.below(256) as u8][..]), // VPSHUFD imm8 (leak-free: boxed below)
        10 => {
            if l256 {
                (0xfe, &[]) // VPADDQ substitute (PACK-256 stays general)
            } else {
                (0x63, &[]) // VPACKSSWB (128 only)
            }
        }
        _ => ([0xd1, 0xf2, 0xe2][rng.below(3) as usize], &[]), // VPSRLW/VPSLLD/VPSRAD by count
    };
    let _ = imm;
    if v % 12 == 9 {
        // VPSHUFD is unary (dest, src, imm8): reserved vvvv = 1111b.
        let control = rng.below(256) as u8;
        asm.enc_vex(&[0x66], l256, opcode, dst, 0, rm, &[control]);
    } else {
        asm.enc_vex(&[0x66], l256, opcode, dst, src1, rm, &[]);
    }
}

/// The XMM conversions of S2 (CVTPS2PD, CVTPD2PS, CVTSS2SD, CVTSD2SS, CVTDQ2PS, CVTPS2DQ,
/// CVTTPS2DQ): kind `v / 2`, a memory source with odd `v` (8 bytes for CVTPS2PD, the element
/// for the scalar forms, a 16-byte aligned operand for the packed ones).
fn sse_cvt(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = (rng.below(16) as u8, rng.below(16) as u8);
    let (prefix, opcode): (&[u8], u8) = match v / 2 {
        0 => (&[], 0x5A),
        1 => (&[0x66], 0x5A),
        2 => (&[0xF3], 0x5A),
        3 => (&[0xF2], 0x5A),
        4 => (&[], 0x5B),
        5 => (&[0x66], 0x5B),
        _ => (&[0xF3], 0x5B),
    };
    let rm = if v % 2 == 1 {
        match v / 2 {
            0 => mem(rng, 8),
            2 => mem(rng, 4),
            3 => mem(rng, 8),
            _ => mem128(rng, true),
        }
    } else {
        Rm::R(src)
    };
    asm.enc(prefix, false, false, &[0x0F, opcode], dst, rm, &[]);
}

/// TURBO_SSE S2b: COMISS/UCOMISS/COMISD/UCOMISD (`0F 2F/2E`, `66 0F 2F/2E`): kind `v / 2`
/// (COMISS, UCOMISS, COMISD, UCOMISD), a memory source of the element width with odd `v`.
/// The flags it defines are read by the consumers after it.
fn sse_comi(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = (rng.below(16) as u8, rng.below(16) as u8);
    let (prefix, opcode): (&[u8], u8) = match v / 2 {
        0 => (&[], 0x2F),
        1 => (&[], 0x2E),
        2 => (&[0x66], 0x2F),
        _ => (&[0x66], 0x2E),
    };
    let rm = if v % 2 == 1 {
        mem(rng, if v / 2 >= 2 { 8 } else { 4 })
    } else {
        Rm::R(src)
    };
    asm.enc(prefix, false, false, &[0x0F, opcode], dst, rm, &[]);
}

/// TURBO_SSE S2b: RCPPS/RCPSS/RSQRTPS/RSQRTSS: kind `v / 2`, a memory source with odd `v`
/// (16-byte aligned packed, the element scalar).
fn sse_rcp(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = (rng.below(16) as u8, rng.below(16) as u8);
    let (prefix, opcode): (&[u8], u8) = match v / 2 {
        0 => (&[], 0x53),
        1 => (&[0xF3], 0x53),
        2 => (&[], 0x52),
        _ => (&[0xF3], 0x52),
    };
    let rm = if v % 2 == 1 {
        if v / 2 % 2 == 0 {
            mem128(rng, true)
        } else {
            mem(rng, 4)
        }
    } else {
        Rm::R(src)
    };
    asm.enc(prefix, false, false, &[0x0F, opcode], dst, rm, &[]);
}

/// TURBO_SSE S2b: CVTDQ2PD (`F3 0F E6`, m64 source), CVTPD2DQ (`F2 0F E6`) and CVTTPD2DQ
/// (`66 0F E6`): kind `v / 2`, a memory source with odd `v`.
fn sse_mixed_cvt(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = (rng.below(16) as u8, rng.below(16) as u8);
    let prefix: &[u8] = match v / 2 {
        0 => &[0xF3],
        1 => &[0xF2],
        _ => &[0x66],
    };
    let rm = if v % 2 == 1 {
        if v / 2 == 0 {
            mem(rng, 8)
        } else {
            mem128(rng, true)
        }
    } else {
        Rm::R(src)
    };
    asm.enc(prefix, false, false, &[0x0F, 0xE6], dst, rm, &[]);
}

/// TURBO_SSE S2b: CVTSS2SI/CVTTSS2SI/CVTSD2SI/CVTTSD2SI into a general register: kind
/// `v / 4`, REX.W with `v % 4 >= 2`, a memory source of the element width with odd `v`.
fn sse_cvt_to_si(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = (free(rng), rng.below(16) as u8);
    let (prefix, opcode): (&[u8], u8) = match v / 4 {
        0 => (&[0xF3], 0x2D),
        1 => (&[0xF3], 0x2C),
        2 => (&[0xF2], 0x2D),
        _ => (&[0xF2], 0x2C),
    };
    let rm = if v % 2 == 1 {
        mem(rng, if v / 4 >= 2 { 8 } else { 4 })
    } else {
        Rm::R(src)
    };
    asm.enc(prefix, v % 4 >= 2, false, &[0x0F, opcode], dst, rm, &[]);
}

/// TURBO_SSE S2b: CVTSI2SS/CVTSI2SD from a general register: kind `v / 4` (SS, SD),
/// REX.W with `v % 4 >= 2`, a memory source of the integer width with odd `v`.
fn sse_cvt_from_si(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = (rng.below(16) as u8, free(rng));
    let prefix: &[u8] = if v / 4 == 0 { &[0xF3] } else { &[0xF2] };
    let rm = if v % 2 == 1 {
        mem(rng, if v % 4 >= 2 { 8 } else { 4 })
    } else {
        Rm::R(src)
    };
    asm.enc(prefix, v % 4 >= 2, false, &[0x0F, 0x2A], dst, rm, &[]);
}

/// CRC32 (`F2 [REX.W] 0F 38 F0/F1 /r`): source width by `v % 4` (1, 2, 4, 8 bytes; the word
/// form carries the `66` prefix, the qword form REX.W), a register source for `v < 4`, a memory
/// source of that width otherwise.
fn crc32(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = [1u8, 2, 4, 8][(v % 4) as usize];
    let dst = free(rng);
    let src = if v < 4 {
        Rm::R(free(rng))
    } else {
        mem(rng, size)
    };
    let (prefix, rex_w, last): (&[u8], bool, u8) = match size {
        1 => (&[0xF2], false, 0xF0),
        2 => (&[0xF2, 0x66], false, 0xF1),
        4 => (&[0xF2], false, 0xF1),
        _ => (&[0xF2], true, 0xF1),
    };
    asm.enc(prefix, rex_w, false, &[0x0F, 0x38, last], dst, src, &[]);
}

/// SSSE3 PSHUFB (`66 0F 38 00 /r`) with an XMM register source (even `v`) or a 16-byte aligned
/// memory source (odd `v`).
fn sse_pshufb(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = (rng.below(16) as u8, rng.below(16) as u8);
    let rm = if v % 2 == 1 {
        mem128(rng, true)
    } else {
        Rm::R(src)
    };
    asm.enc(&[0x66], false, false, &[0x0F, 0x38, 0x00], dst, rm, &[]);
}

/// The saturating narrows PACKSSWB/PACKUSWB/PACKSSDW (`66 0F 63/67/6B /r`): kind `v / 2`, a
/// memory source with odd `v`.
fn sse_pack(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = (rng.below(16) as u8, rng.below(16) as u8);
    let rm = if v % 2 == 1 {
        mem128(rng, true)
    } else {
        Rm::R(src)
    };
    let opcode = [0x63u8, 0x67, 0x6B][(v / 2) as usize];
    asm.enc(&[0x66], false, false, &[0x0F, opcode], dst, rm, &[]);
}

/// PINSRW (`66 0F C4 /r ib`): lane `v % 8`, a memory source for `v >= 8` (12 bits of immediate
/// are the lane; the generator uses the bare lane).
fn sse_pinsrw(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let dst = rng.below(16) as u8;
    let rm = if v >= 8 {
        mem(rng, 2)
    } else {
        Rm::R(free(rng))
    };
    // Variants 12..16 carry REX.W, which the profile decoder refuses: they decode through the
    // fallback `Sse2Int` form (whose memory operand is stamped Qword, not the m16 width).
    asm.enc(
        &[0x66],
        v >= 12,
        false,
        &[0x0F, 0xC4],
        dst,
        rm,
        &[(v % 8) as u8],
    );
}

/// XCHG reg, reg (`87 /r` register form): operand size by `v % 3` (2, 4, 8 bytes).
fn xchg_reg(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = [2u8, 4, 8][(v % 3) as usize];
    asm.op(&[], size, &[0x87], free(rng), Rm::R(free(rng)), &[]);
}

/// S7-32 J1a: an 8- or 4-byte operand of the scalar and half moves: `[rax]` (RAX loaded before
/// it), `[rbp - 24]`, RIP-relative (the forms the profile decoder of MOVSD/MOVSS returns) or the
/// operands of [`mem`] (around RBX and RBP, sometimes crossing a page).
fn part_mem(asm: &mut Asm, rng: &mut Rng, size: u8) -> Rm {
    match rng.below(4) {
        0 => {
            let target = data_target(asm, rng, size);
            asm.mov_imm(RAX, target);
            Rm::M(RAX, 0)
        }
        1 => Rm::M(RBP, -24),
        2 => Rm::Rip(DATA_PTR.wrapping_add(rng.below(0x800) * 8)),
        _ => mem(rng, size),
    }
}

/// S7-32 J1a: MOVLHPS, MOVHLPS and the loads and stores of MOVLPS/MOVLPD/MOVHPS/MOVHPD m64 (the
/// loads of MOVHPS/MOVHPD also with REX.W).
fn sse_half(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = (rng.below(16) as u8, rng.below(16) as u8);
    match v {
        0 => asm.enc(&[], false, false, &[0x0F, 0x16], dst, Rm::R(src), &[]),
        1 => asm.enc(&[], false, false, &[0x0F, 0x12], dst, Rm::R(src), &[]),
        _ => {
            let (prefix, opcode): (&[u8], u8) = match v {
                2 => (&[], 0x12),
                3 => (&[0x66], 0x12),
                4 | 10 => (&[], 0x16),
                5 | 11 => (&[0x66], 0x16),
                6 => (&[], 0x13),
                7 => (&[0x66], 0x13),
                8 => (&[], 0x17),
                _ => (&[0x66], 0x17),
            };
            let operand = part_mem(asm, rng, 8);
            // Review A2: with REX.W (10, 11: MOVHPS/MOVHPD m64 with REX.W) the general decoder's
            // `Sse2Int` `MovhLoad` (REX.W does not change these forms).
            asm.enc(prefix, v >= 10, false, &[0x0F, opcode], dst, operand, &[]);
        }
    }
}

/// S7-32 J1a: MOVSD and MOVSS: loads, stores, and both register forms (`0F 10` and `0F 11`).
fn sse_scalar(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (xmm, other) = (rng.below(16) as u8, rng.below(16) as u8);
    let prefix: &[u8] = if v % 2 == 0 { &[0xF2] } else { &[0xF3] };
    let size = if v % 2 == 0 { 8 } else { 4 };
    let opcode = if v / 2 % 2 == 0 { 0x10 } else { 0x11 };
    let operand = if v < 4 {
        part_mem(asm, rng, size)
    } else {
        Rm::R(other)
    };
    asm.enc(prefix, false, false, &[0x0F, opcode], xmm, operand, &[]);
}

/// S7-32 J1a: MOVD/MOVQ r/m32/r/m64, xmm (`66 [REX.W] 0F 7E`), MOVQ xmm, xmm/m64 (`F3 0F 7E`) and
/// MOVQ xmm/m64, xmm (`66 0F D6`).
fn sse_gpr(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let xmm = rng.below(16) as u8;
    match v {
        0 | 1 => asm.enc(
            &[0x66],
            v == 1,
            false,
            &[0x0F, 0x7E],
            xmm,
            Rm::R(free(rng)),
            &[],
        ),
        2 | 3 => {
            let operand = part_mem(asm, rng, if v == 3 { 8 } else { 4 });
            asm.enc(&[0x66], v == 3, false, &[0x0F, 0x7E], xmm, operand, &[]);
        }
        4 => {
            let operand = part_mem(asm, rng, 8);
            asm.enc(&[0xF3], false, false, &[0x0F, 0x7E], xmm, operand, &[]);
        }
        5 => asm.enc(
            &[0xF3],
            false,
            false,
            &[0x0F, 0x7E],
            xmm,
            Rm::R(rng.below(16) as u8),
            &[],
        ),
        6 => {
            let operand = part_mem(asm, rng, 8);
            asm.enc(&[0x66], false, false, &[0x0F, 0xD6], xmm, operand, &[]);
        }
        7 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0xD6],
            xmm,
            Rm::R(rng.below(16) as u8),
            &[],
        ),
        // With REX.W (ignored by these two): the general decoder's `Sse2Int` forms.
        8 => {
            let operand = part_mem(asm, rng, 8);
            asm.enc(&[0xF3], true, false, &[0x0F, 0x7E], xmm, operand, &[]);
        }
        9 => {
            let operand = part_mem(asm, rng, 8);
            asm.enc(&[0x66], true, false, &[0x0F, 0xD6], xmm, operand, &[]);
        }
        // MOVDQU/MOVDQA register forms (`F3 0F 6F`, `F3 0F 7F`, `66 0F 7F`).
        10..=12 => {
            let (prefix, opcode): (&[u8], u8) = match v {
                10 => (&[0xF3], 0x6F),
                11 => (&[0xF3], 0x7F),
                _ => (&[0x66], 0x7F),
            };
            asm.enc(
                prefix,
                false,
                false,
                &[0x0F, opcode],
                xmm,
                Rm::R(rng.below(16) as u8),
                &[],
            );
        }
        _ => unreachable!("sse_gpr has 13 variants"),
    }
}

/// S7-32 J1a: the counts of [`sse_shift_imm`] (the element widths, their neighbours, 255).
const XMM_SHIFT_COUNTS: [u8; 11] = [0, 1, 7, 8, 15, 16, 31, 32, 63, 64, 255];

/// S7-32 J1a: the shifts of an XMM register by an immediate: PSRLW, PSRAW, PSLLW (`66 0F 71`),
/// PSRLD, PSRAD, PSLLD (`66 0F 72`), PSRLQ, PSRLDQ, PSLLQ, PSLLDQ (`66 0F 73`), each with every
/// count of [`XMM_SHIFT_COUNTS`].
fn sse_shift_imm(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (opcode, selector) = [
        (0x71, 2),
        (0x71, 4),
        (0x71, 6),
        (0x72, 2),
        (0x72, 4),
        (0x72, 6),
        (0x73, 2),
        (0x73, 3),
        (0x73, 6),
        (0x73, 7),
    ][(v % 10) as usize];
    let count = XMM_SHIFT_COUNTS[(v / 10) as usize];
    let xmm = rng.below(16) as u8;
    asm.enc(
        &[0x66],
        false,
        false,
        &[0x0F, opcode],
        selector,
        Rm::R(xmm),
        &[count],
    );
}

/// REG-PIN stage 4: the opcodes (`66 0F xx`) of the packed integer forms with a NEON template:
/// unpacks, compares, additions and subtractions (wrapping and saturating), PMULLW, minimums and
/// maximums, PAVGB/PAVGW and the bitwise forms.
const SSE_INT_OPCODES: [u8; 41] = [
    0x60, 0x61, 0x62, 0x68, 0x69, 0x6A, 0x6C, 0x6D, // unpacks
    0x64, 0x65, 0x66, 0x74, 0x75, 0x76, // compares
    0xD4, 0xD5, 0xD8, 0xD9, 0xDA, 0xDB, 0xDC, 0xDD, 0xDE, 0xDF, // PADDQ .. PANDN
    0xE0, 0xE3, 0xE8, 0xE9, 0xEA, 0xEB, 0xEC, 0xED, 0xEE, 0xEF, // PAVGB .. PXOR
    0xF8, 0xF9, 0xFA, 0xFB, 0xFC, 0xFD, 0xFE, // PSUBB .. PADDD
];

/// REG-PIN stage 4: an XMM destination that sometimes equals the source in every lane or in its
/// low quadword before the operation (MOVAPS / MOVSD register copies), so the compares see equal
/// and unequal lanes and the saturating forms both limits.
fn sse_int_operands(asm: &mut Asm, rng: &mut Rng) -> (u8, u8) {
    let (dst, src) = (rng.below(16) as u8, rng.below(16) as u8);
    match rng.below(4) {
        0 => asm.enc(&[], false, false, &[0x0F, 0x28], dst, Rm::R(src), &[]),
        1 => asm.enc(&[0xF2], false, false, &[0x0F, 0x10], dst, Rm::R(src), &[]),
        _ => {}
    }
    (dst, src)
}

/// REG-PIN stage 4: the register forms of [`SSE_INT_OPCODES`] (variants 0..41), PMOVMSKB r32,
/// xmm (41, with REX.W 42), PSHUFD/PSHUFLW/PSHUFHW xmm, xmm, imm8 (43..45) and PEXTRW r32, xmm,
/// imm8 (46).
fn sse_int(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = sse_int_operands(asm, rng);
    match v {
        0..41 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, SSE_INT_OPCODES[v as usize]],
            dst,
            Rm::R(src),
            &[],
        ),
        41 | 42 => asm.enc(
            &[0x66],
            v == 42,
            false,
            &[0x0F, 0xD7],
            free(rng),
            Rm::R(src),
            &[],
        ),
        43..=45 => {
            let prefix = [0x66, 0xF2, 0xF3][(v - 43) as usize];
            let control = rng.next() as u8;
            asm.enc(
                &[prefix],
                false,
                false,
                &[0x0F, 0x70],
                dst,
                Rm::R(src),
                &[control],
            );
        }
        _ => {
            let lane = rng.next() as u8;
            asm.enc(
                &[0x66],
                false,
                false,
                &[0x0F, 0xC5],
                free(rng),
                Rm::R(src),
                &[lane],
            );
        }
    }
}

/// REG-PIN stage 4: the memory forms of [`SSE_INT_OPCODES`] (variants 0..41) and PSHUFLW/PSHUFHW
/// xmm, m128, imm8 (41, 42), each with a 16-byte aligned operand.
fn sse_int_mem(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, _) = sse_int_operands(asm, rng);
    let operand = mem128(rng, true);
    if v < 41 {
        asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, SSE_INT_OPCODES[v as usize]],
            dst,
            operand,
            &[],
        );
        return;
    }
    let prefix = [0xF2, 0xF3][(v - 41) as usize];
    let control = rng.next() as u8;
    asm.enc(
        &[prefix],
        false,
        false,
        &[0x0F, 0x70],
        dst,
        operand,
        &[control],
    );
}

/// REG-PIN stage 4: POPCNT r16/r32/r64 of a register (variants 0..3, a zero source now and then)
/// or of memory (3..6, sometimes across a page).
fn popcnt(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = [2u8, 4, 8][(v % 3) as usize];
    let dst = free(rng);
    let src = if v < 3 {
        let src = free(rng);
        if rng.chance(25) {
            asm.mov_imm(src, 0);
        }
        Rm::R(src)
    } else {
        mem(rng, size)
    };
    asm.op(&[0xF3], size, &[0x0F, 0xB8], dst, src, &[]);
}

/// TURBO_NEON_DIRECT N1: TZCNT/LZCNT r32/r64 (the F3 forms of 0F BC/BD): variants 0..5
/// TZCNT, 6..11 LZCNT; each kind in dword/qword register and memory forms, zero sources now
/// and then. (The 16-bit forms stay with the general step — no template admission.)
fn tzcnt(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let kind: u8 = if v < 6 { 0xbc } else { 0xbd };
    let size = [4u8, 8][((v % 6) / 3) as usize];
    let dst = free(rng);
    let src = if v % 3 == 0 {
        let src = free(rng);
        if rng.chance(25) {
            asm.mov_imm(src, 0);
        }
        Rm::R(src)
    } else {
        mem(rng, size)
    };
    asm.op(&[0xF3], size, &[0x0F, kind], dst, src, &[]);
}

/// TURBO_NEON_DIRECT N1: the direct BMI forms (ANDN/BLS*/BEXTR/SARX/SHLX/SHRX/RORX/MULX):
/// kind = v % 10, size = [4, 8][(v / 10) % 2], memory source for v >= 20.
fn bmi(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = [4u8, 8][((v / 10) % 2) as usize];
    let w = size == 8;
    let dst = free(rng);
    let aux = free(rng);
    let src = if v >= 20 {
        mem(rng, size)
    } else {
        Rm::R(free(rng))
    };
    match v % 10 {
        0 => asm.enc_vex3w(2, 0, w, 0xf2, dst, aux, src, &[]),
        1 => asm.enc_vex3w(2, 0, w, 0xf3, 3, dst, src, &[]),
        2 => asm.enc_vex3w(2, 0, w, 0xf3, 2, dst, src, &[]),
        3 => asm.enc_vex3w(2, 0, w, 0xf3, 1, dst, src, &[]),
        4 => {
            // BEXTR control partly in range (template commits) and partly out (bail path).
            let control = (rng.below(40) << 8) | rng.below(40);
            asm.mov_imm(aux, control);
            asm.enc_vex3w(2, 0, w, 0xf7, dst, aux, src, &[]);
        }
        5 => asm.enc_vex3w(2, 2, w, 0xf7, dst, aux, src, &[]),
        6 => asm.enc_vex3w(2, 1, w, 0xf7, dst, aux, src, &[]),
        7 => asm.enc_vex3w(2, 3, w, 0xf7, dst, aux, src, &[]),
        8 => asm.enc_vex3w(3, 3, w, 0xf0, dst, 0, src, &[rng.below(64) as u8]),
        _ => asm.enc_vex3w(2, 3, w, 0xf6, dst, aux, src, &[]),
    }
}

/// TURBO_NEON_DIRECT N1: PDEP/PEXT (no Turbo template; the general step executes).
fn bmi_slow(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = [4u8, 8][((v / 2) % 2) as usize];
    let w = size == 8;
    let dst = free(rng);
    let aux = free(rng);
    let src = if v >= 4 {
        mem(rng, size)
    } else {
        Rm::R(free(rng))
    };
    if v % 2 == 0 {
        asm.enc_vex3w(2, 3, w, 0xf5, dst, aux, src, &[]);
    } else {
        asm.enc_vex3w(2, 2, w, 0xf5, dst, aux, src, &[]);
    }
}

/// TURBO_NEON_DIRECT N2: FMA3 forms over the full grid: kind = v % 4, form = (v / 4) % 3,
/// shape = (v / 12) % 4 (PS/PD/SS/SD), L bit = (v / 48) % 2 (packed only), memory = (v / 96) % 2
/// (scalar memory via `mem`, packed-128 via `mem(16)`, packed-256 via aligned `mem128`).
fn fma(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let base: u8 = match (v % 4, (v / 4) % 3) {
        (0, 0) => 0x98,
        (0, 1) => 0xa8,
        (0, _) => 0xb8,
        (1, 0) => 0x9a,
        (1, 1) => 0xaa,
        (1, _) => 0xba,
        (2, 0) => 0x9c,
        (2, 1) => 0xac,
        (2, _) => 0xbc,
        (_, 0) => 0x9e,
        (_, 1) => 0xae,
        _ => 0xbe,
    };
    let shape = (v / 12) % 4;
    let scalar = shape >= 2;
    let w = shape % 2 == 1;
    let opcode = base + u8::from(scalar);
    let l256 = !scalar && (v / 48) % 2 == 1;
    let dst = rng.below(16) as u8;
    let src1 = rng.below(16) as u8;
    let src = if (v / 96) % 2 == 1 {
        if scalar {
            mem(rng, if w { 8 } else { 4 })
        } else if l256 {
            mem128(rng, true)
        } else {
            mem(rng, 16)
        }
    } else {
        Rm::R(rng.below(16) as u8)
    };
    asm.enc_vex3wl(2, 1, w, l256, opcode, dst, src1, src, &[]);
}

/// TURBO_NEON_DIRECT N6: PCLMULQDQ forms: imm = v % 4, memory source for v >= 4.
fn pclmul(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let dst = rng.below(16) as u8;
    let src = if v >= 4 {
        mem(rng, 16)
    } else {
        Rm::R(rng.below(16) as u8)
    };
    asm.enc(
        &[0x66],
        false,
        false,
        &[0x0F, 0x3A, 0x44],
        dst,
        src,
        &[[0u8, 1, 16, 17][(v % 4) as usize]],
    );
}

/// TURBO_NEON_DIRECT N4: AES Enc-family forms: kind = v % 4 (ENC/ENCLAST/DEC/DECLAST),
/// form = (v / 4) % 3 (legacy-128, VEX-128, VEX-256), memory for v >= 12.
fn aes(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let opcode = [0xdc, 0xdd, 0xde, 0xdf][(v % 4) as usize];
    let dst = rng.below(16) as u8;
    match (v / 4) % 3 {
        0 => {
            let src = if v >= 12 {
                mem(rng, 16)
            } else {
                Rm::R(rng.below(16) as u8)
            };
            asm.enc(&[0x66], false, false, &[0x0F, 0x38, opcode], dst, src, &[]);
        }
        form => {
            let src1 = rng.below(16) as u8;
            let src = if v >= 12 {
                if form == 2 {
                    mem128(rng, true)
                } else {
                    mem(rng, 16)
                }
            } else {
                Rm::R(rng.below(16) as u8)
            };
            asm.enc_vex3wl(2, 1, false, form == 2, opcode, dst, src1, src, &[]);
        }
    }
}

/// TURBO_NEON_DIRECT N4: AESIMC forms (legacy and VEX-128): memory for v >= 2.
fn aesimc(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let dst = rng.below(16) as u8;
    let src = if v >= 2 {
        mem(rng, 16)
    } else {
        Rm::R(rng.below(16) as u8)
    };
    if v % 2 == 0 {
        asm.enc(&[0x66], false, false, &[0x0F, 0x38, 0xdb], dst, src, &[]);
    } else {
        asm.enc_vex3wl(2, 1, false, false, 0xdb, dst, 0, src, &[]);
    }
}

/// TURBO_NEON_DIRECT N4: AESKEYGENASSIST (no Turbo template; the general step runs it):
/// legacy/VEX register and memory forms.
fn aes_slow(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let dst = rng.below(16) as u8;
    let src = if v >= 2 {
        mem(rng, 16)
    } else {
        Rm::R(rng.below(16) as u8)
    };
    if v % 2 == 0 {
        asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0xdf],
            dst,
            src,
            &[0x36],
        );
    } else {
        asm.enc_vex3wl(3, 1, false, false, 0xdf, dst, 0, src, &[0x36]);
    }
}

/// TURBO_EVEX E2: EVEX forms (unmasked only — masked/broadcast stay general):
/// v % 80 (kind = v % 5 in the order VPOPCNTQ/VPDPBUSD/VPDPBUSDS/VPDPWSSD/
/// VPCLMULQDQ, 256-bit when (v / 5) % 2 == 1, memory r/m when (v / 10) % 2 == 1;
/// VPCLMULQDQ imm cycles {0, 1, 16, 17} by (v / 20) % 4).
fn evex(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let dst = rng.below(16) as u8;
    let src1 = rng.below(16) as u8;
    let l256 = (v / 5) % 2 == 1;
    let src = if (v / 10) % 2 == 1 {
        if l256 { mem256(rng) } else { mem(rng, 16) }
    } else {
        Rm::R(rng.below(16) as u8)
    };
    match v % 5 {
        0 => asm.enc_evex(2, 1, true, l256, 0x55, dst, 0, src, &[]),
        1 => asm.enc_evex(2, 1, false, l256, 0x50, dst, src1, src, &[]),
        2 => asm.enc_evex(2, 1, false, l256, 0x51, dst, src1, src, &[]),
        3 => asm.enc_evex(2, 1, false, l256, 0x52, dst, src1, src, &[]),
        _ => asm.enc_evex(
            3,
            1,
            false,
            l256,
            0x44,
            dst,
            src1,
            src,
            &[[0u8, 1, 16, 17][((v / 20) % 4) as usize]],
        ),
    }
}

/// TURBO_NEON_DIRECT N2b: AMD FMA4 forms: v % 64 (kind = v % 4 in the order
/// FMADD/FMSUB/FNMADD/FNMSUB, shape = (v / 4) % 4 as PS/PD/SS/SD, VEX.W (imm reg
/// is src2, r/m is src3) when (v / 16) % 2 == 1, memory r/m when (v / 32) % 2
/// == 1; all 64 combinations are distinct variants).
fn fma4(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let base: u8 = match v % 4 {
        0 => 0x68,
        1 => 0x6c,
        2 => 0x78,
        _ => 0x7c,
    };
    let opcode = base + ((v / 4) % 4) as u8;
    let scalar = (v / 4) % 4 >= 2;
    let w = (v / 16) % 2 == 1;
    let dst = rng.below(16) as u8;
    let src1 = rng.below(16) as u8;
    let imm_reg = rng.below(16) as u8;
    let src = if v / 32 % 2 == 1 {
        if scalar {
            mem(rng, if opcode & 1 == 1 { 8 } else { 4 })
        } else {
            mem(rng, 16)
        }
    } else {
        Rm::R(rng.below(16) as u8)
    };
    asm.enc_vex3wl(3, 1, w, false, opcode, dst, src1, src, &[imm_reg << 4]);
}

/// TURBO_NEON_DIRECT N5: SHA-NI forms: v % 28 (kind = v % 7 in the order
/// SHA1RNDS4/SHA1NEXTE/SHA1MSG1/SHA1MSG2/SHA256RNDS2/SHA256MSG1/SHA256MSG2,
/// memory source when v / 7 % 2 == 1, SHA1RNDS4 imm8 = (v / 7) % 4).
fn sha(asm: &mut Asm, rng: &mut Rng, v: u64) {
    // SHA256RNDS2 (kind 4) always targets xmm0: the implicit-operand snapshot
    // aliasing case pinned by the plan's N5 directed criterion.
    let dst = if v % 7 == 4 { 0 } else { rng.below(16) as u8 };
    let src = if v / 7 % 2 == 1 {
        mem(rng, 16)
    } else {
        Rm::R(rng.below(16) as u8)
    };
    let imm = ((v / 7) % 4) as u8;
    match v % 7 {
        0 => asm.enc(&[], false, false, &[0x0F, 0x3A, 0xCC], dst, src, &[imm]),
        1 => asm.enc(&[], false, false, &[0x0F, 0x38, 0xC8], dst, src, &[]),
        2 => asm.enc(&[], false, false, &[0x0F, 0x38, 0xC9], dst, src, &[]),
        3 => asm.enc(&[], false, false, &[0x0F, 0x38, 0xCA], dst, src, &[]),
        4 => asm.enc(&[], false, false, &[0x0F, 0x38, 0xCB], dst, src, &[]),
        5 => asm.enc(&[], false, false, &[0x0F, 0x38, 0xCC], dst, src, &[]),
        _ => asm.enc(&[], false, false, &[0x0F, 0x38, 0xCD], dst, src, &[]),
    }
}

/// F16C register and memory forms across both vector lengths and rounding modes.
fn f16c(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let reg_field = rng.below(16) as u8;
    let wide = v & 2 != 0;
    let narrow = v & 4 != 0;
    let rm = if v & 1 == 0 || narrow {
        Rm::R(rng.below(16) as u8)
    } else {
        mem(rng, if wide { 16 } else { 8 })
    };
    let imm = ((v / 8) & 7) as u8;
    if narrow {
        asm.enc_vex3wl(3, 1, false, wide, 0x1d, reg_field, 0, rm, &[imm]);
    } else {
        asm.enc_vex3wl(2, 1, false, wide, 0x13, reg_field, 0, rm, &[]);
    }
}

/// F16C narrowing memory destinations use the general executor.
fn f16c_store(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let wide = v & 1 != 0;
    let source = rng.below(16) as u8;
    let dst = mem(rng, if wide { 16 } else { 8 });
    asm.enc_vex3wl(
        3,
        1,
        false,
        wide,
        0x1d,
        source,
        0,
        dst,
        &[((v / 2) & 7) as u8],
    );
}

/// TURBO_NEON_DIRECT N7: VPDPBUSD forms: form = v % 4 (VEX-128 reg, VEX-256 reg,
/// VEX-128 mem, VEX-256 mem).
fn vnni(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let dst = rng.below(16) as u8;
    let src1 = rng.below(16) as u8;
    let l256 = v % 4 >= 2;
    let src = if v % 4 % 2 == 1 {
        if l256 {
            mem128(rng, true)
        } else {
            mem(rng, 16)
        }
    } else {
        Rm::R(rng.below(16) as u8)
    };
    asm.enc_vex3wl(2, 1, false, l256, 0x50, dst, src1, src, &[]);
}

/// S7-32 J1a: MOVNTDQA xmm, m128 (an aligned operand).
fn movntdqa(asm: &mut Asm, rng: &mut Rng, _: u64) {
    let xmm = rng.below(16) as u8;
    let operand = mem128(rng, true);
    asm.enc(
        &[0x66],
        false,
        false,
        &[0x0F, 0x38, 0x2A],
        xmm,
        operand,
        &[],
    );
}

/// S7-32 J1a: PREFETCHW m8 at a data address, an unmapped page or a non-canonical address (a hint:
/// no access and no fault in either run).
fn prefetchw(asm: &mut Asm, rng: &mut Rng, _: u64) {
    let operand = match rng.below(3) {
        0 => mem(rng, 1),
        1 => {
            asm.mov_imm(RDI, UNMAPPED + rng.below(0x1000));
            Rm::M(RDI, 0)
        }
        _ => {
            asm.mov_imm(RDI, 0x8000_0000_0000_0000 | rng.below(0x1000));
            Rm::M(RDI, 0)
        }
    };
    asm.enc(&[], false, false, &[0x0F, 0x0D], 1, operand, &[]);
}

/// TURBO_SSE S5: the register forms of the SSE4.1/SSE4.2 instructions with a template: PTEST
/// (0), PMOVSX* (1..6), PMOVZX* (7..12), PMULDQ/PCMPEQQ/PCMPGTQ/PACKUSDW (13..16), PMIN*/
/// PMAX* (17..24), PMULLD (25), PBLENDVB/PBLENDW/BLENDPS/BLENDPD/BLENDVPS/BLENDVPD/INSERTPS
/// (26..32), PEXTRB/W/D/Q and EXTRACTPS to a general register (33..37), PINSRB/D/Q
/// (38..40), PHMINPOSUW/PCMPISTRM/PCMPESTRI/PCMPESTRM (41..44) and their REX.W explicit
/// forms (45, 46), ROUNDPS/PD/SS/SD (47..50), DPPS/DPPD (51, 52) and MPSADBW (53).
fn sse4_reg(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = sse_int_operands(asm, rng);
    let imm = rng.next() as u8;
    match v {
        0 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x17],
            dst,
            Rm::R(src),
            &[],
        ),
        1..=12 => {
            let opcode = if v <= 6 {
                0x1F + v as u8
            } else {
                0x29 + v as u8
            };
            asm.enc(
                &[0x66],
                false,
                false,
                &[0x0F, 0x38, opcode],
                dst,
                Rm::R(src),
                &[],
            );
        }
        13 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x28],
            dst,
            Rm::R(src),
            &[],
        ),
        14 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x29],
            dst,
            Rm::R(src),
            &[],
        ),
        15 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x37],
            dst,
            Rm::R(src),
            &[],
        ),
        16 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x2B],
            dst,
            Rm::R(src),
            &[],
        ),
        17..=24 => {
            asm.enc(
                &[0x66],
                false,
                false,
                &[0x0F, 0x38, 0x27 + v as u8],
                dst,
                Rm::R(src),
                &[],
            );
        }
        25 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x40],
            dst,
            Rm::R(src),
            &[],
        ),
        26 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x10],
            dst,
            Rm::R(src),
            &[],
        ),
        27 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x0E],
            dst,
            Rm::R(src),
            &[imm],
        ),
        28 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x0C],
            dst,
            Rm::R(src),
            &[imm],
        ),
        29 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x0D],
            dst,
            Rm::R(src),
            &[imm],
        ),
        30 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x14],
            dst,
            Rm::R(src),
            &[],
        ),
        31 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x15],
            dst,
            Rm::R(src),
            &[],
        ),
        32 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x21],
            dst,
            Rm::R(src),
            &[imm],
        ),
        33..=37 => {
            let (opcode, w) = [
                (0x14, false),
                (0x15, false),
                (0x16, false),
                (0x16, true),
                (0x17, false),
            ][(v - 33) as usize];
            asm.enc(
                &[0x66],
                w,
                false,
                &[0x0F, 0x3A, opcode],
                free(rng),
                Rm::R(src),
                &[imm],
            );
        }
        38..=40 => {
            let (opcode, w) = [(0x20, false), (0x22, false), (0x22, true)][(v - 38) as usize];
            asm.enc(
                &[0x66],
                w,
                false,
                &[0x0F, 0x3A, opcode],
                dst,
                Rm::R(free(rng)),
                &[imm],
            );
        }
        41 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x41],
            dst,
            Rm::R(src),
            &[],
        ),
        42 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x62],
            dst,
            Rm::R(src),
            &[imm],
        ),
        43 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x61],
            dst,
            Rm::R(src),
            &[imm],
        ),
        44 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x60],
            dst,
            Rm::R(src),
            &[imm],
        ),
        45 => asm.enc(
            &[0x66],
            true,
            false,
            &[0x0F, 0x3A, 0x61],
            dst,
            Rm::R(src),
            &[imm],
        ),
        46 => asm.enc(
            &[0x66],
            true,
            false,
            &[0x0F, 0x3A, 0x60],
            dst,
            Rm::R(src),
            &[imm],
        ),
        47 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x08],
            dst,
            Rm::R(src),
            &[imm],
        ),
        48 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x09],
            dst,
            Rm::R(src),
            &[imm],
        ),
        49 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x0A],
            dst,
            Rm::R(src),
            &[imm],
        ),
        50 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x0B],
            dst,
            Rm::R(src),
            &[imm],
        ),
        51 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x40],
            dst,
            Rm::R(src),
            &[imm],
        ),
        52 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x41],
            dst,
            Rm::R(src),
            &[imm],
        ),
        _ => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x42],
            dst,
            Rm::R(src),
            &[imm],
        ),
    }
}

/// TURBO_SSE S5: the memory forms of [`sse4_reg`] (same variant numbering): aligned m128 for
/// the Type 4 forms, the narrow m64/m32/m16/m8 of the Type 5 forms (PMOVSX*/PMOVZX*, PEXTR*,
/// EXTRACTPS, PINSR*, INSERTPS).
fn sse4_mem(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, _) = sse_int_operands(asm, rng);
    let imm = rng.next() as u8;
    match v {
        0 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x17],
            dst,
            mem128(rng, true),
            &[],
        ),
        1..=12 => {
            let opcode = if v <= 6 {
                0x1F + v as u8
            } else {
                0x29 + v as u8
            };
            let size = [8u8, 4, 2, 8, 4, 8][((v - 1) % 6) as usize];
            asm.enc(
                &[0x66],
                false,
                false,
                &[0x0F, 0x38, opcode],
                dst,
                mem(rng, size),
                &[],
            );
        }
        13 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x28],
            dst,
            mem128(rng, true),
            &[],
        ),
        14 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x29],
            dst,
            mem128(rng, true),
            &[],
        ),
        15 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x37],
            dst,
            mem128(rng, true),
            &[],
        ),
        16 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x2B],
            dst,
            mem128(rng, true),
            &[],
        ),
        17..=24 => {
            asm.enc(
                &[0x66],
                false,
                false,
                &[0x0F, 0x38, 0x27 + v as u8],
                dst,
                mem128(rng, true),
                &[],
            );
        }
        25 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x40],
            dst,
            mem128(rng, true),
            &[],
        ),
        26 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x10],
            dst,
            mem128(rng, true),
            &[],
        ),
        27 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x0E],
            dst,
            mem128(rng, true),
            &[imm],
        ),
        28 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x0C],
            dst,
            mem128(rng, true),
            &[imm],
        ),
        29 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x0D],
            dst,
            mem128(rng, true),
            &[imm],
        ),
        30 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x14],
            dst,
            mem128(rng, true),
            &[],
        ),
        31 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x15],
            dst,
            mem128(rng, true),
            &[],
        ),
        32 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x21],
            dst,
            mem(rng, 4),
            &[imm],
        ),
        33..=37 => {
            let (opcode, w, size) = [
                (0x14, false, 1u8),
                (0x15, false, 2),
                (0x16, false, 4),
                (0x16, true, 8),
                (0x17, false, 4),
            ][(v - 33) as usize];
            asm.enc(
                &[0x66],
                w,
                false,
                &[0x0F, 0x3A, opcode],
                dst,
                mem(rng, size),
                &[imm],
            );
        }
        38..=40 => {
            let (opcode, w, size) =
                [(0x20, false, 1u8), (0x22, false, 4), (0x22, true, 8)][(v - 38) as usize];
            asm.enc(
                &[0x66],
                w,
                false,
                &[0x0F, 0x3A, opcode],
                dst,
                mem(rng, size),
                &[imm],
            );
        }
        41 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x41],
            dst,
            mem128(rng, true),
            &[],
        ),
        42 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x62],
            dst,
            mem128(rng, true),
            &[imm],
        ),
        43 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x61],
            dst,
            mem128(rng, true),
            &[imm],
        ),
        44 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x60],
            dst,
            mem128(rng, false),
            &[imm],
        ),
        45 => asm.enc(
            &[0x66],
            true,
            false,
            &[0x0F, 0x3A, 0x61],
            dst,
            mem128(rng, true),
            &[imm],
        ),
        46 => asm.enc(
            &[0x66],
            true,
            false,
            &[0x0F, 0x3A, 0x60],
            dst,
            mem128(rng, true),
            &[imm],
        ),
        47 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x08],
            dst,
            mem128(rng, true),
            &[imm],
        ),
        48 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x09],
            dst,
            mem128(rng, true),
            &[imm],
        ),
        49 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x0A],
            dst,
            mem(rng, 4),
            &[imm],
        ),
        50 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x0B],
            dst,
            mem(rng, 8),
            &[imm],
        ),
        51 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x40],
            dst,
            mem128(rng, true),
            &[imm],
        ),
        52 => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x41],
            dst,
            mem128(rng, true),
            &[imm],
        ),
        _ => asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x3A, 0x42],
            dst,
            mem128(rng, true),
            &[imm],
        ),
    }
}

/// TURBO_SSE S4: the SSE2 integer multiplies and PSADBW with a scalar template (register
/// forms): PMULHW (0), PMULHUW (1), PMADDWD (2), PMULUDQ (3), PSADBW (4).
fn sse2_mul_reg(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = sse_int_operands(asm, rng);
    let opcode = [0xE5u8, 0xE4, 0xF5, 0xF4, 0xF6][v as usize];
    asm.enc(&[0x66], false, false, &[0x0F, opcode], dst, Rm::R(src), &[]);
}

/// TURBO_SSE S4: the memory forms of [`sse2_mul_reg`] (aligned m128).
fn sse2_mul_mem(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, _) = sse_int_operands(asm, rng);
    let opcode = [0xE5u8, 0xE4, 0xF5, 0xF4, 0xF6][v as usize];
    asm.enc(
        &[0x66],
        false,
        false,
        &[0x0F, opcode],
        dst,
        mem128(rng, true),
        &[],
    );
}

/// TURBO_SSE S4: the SSE2 shifts by an XMM count (register forms): PSRLW/D/Q (0..2),
/// PSRAW/D (3, 4), PSLLW/D/Q (5..7); the count is the whole low quadword of the source.
fn sse2_shift_reg(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = sse_int_operands(asm, rng);
    let opcode = [0xD1u8, 0xD2, 0xD3, 0xE1, 0xE2, 0xF1, 0xF2, 0xF3][v as usize];
    asm.enc(&[0x66], false, false, &[0x0F, opcode], dst, Rm::R(src), &[]);
}

/// TURBO_SSE S4: the memory forms of [`sse2_shift_reg`] (aligned m128).
fn sse2_shift_mem(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, _) = sse_int_operands(asm, rng);
    let opcode = [0xD1u8, 0xD2, 0xD3, 0xE1, 0xE2, 0xF1, 0xF2, 0xF3][v as usize];
    asm.enc(
        &[0x66],
        false,
        false,
        &[0x0F, opcode],
        dst,
        mem128(rng, true),
        &[],
    );
}

/// TURBO_SSE S4: MASKMOVDQU xmm (data), xmm (mask) to `[rdi]`: variant 0 inside the data
/// page, variant 1 crossing into the next one.
fn maskmovdqu(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (data, mask) = sse_int_operands(asm, rng);
    let at = if v == 0 {
        DATA_PTR + 0x100
    } else {
        DATA_PTR + 0xff8
    };
    asm.mov_imm(RDI, at);
    asm.enc(&[0x66], false, false, &[0x0F, 0xF7], data, Rm::R(mask), &[]);
}

/// TURBO_SSE S4: two MM registers seeded from memory through MOVQ (the x87 cell starts
/// zeroed in the template machines, so the tested forms need real operands).
fn mmx_operands(asm: &mut Asm, rng: &mut Rng) -> (u8, u8) {
    let (dst, src) = (rng.below(8) as u8, rng.below(8) as u8);
    asm.enc(&[], false, false, &[0x0F, 0x6F], dst, mem(rng, 8), &[]);
    asm.enc(&[], false, false, &[0x0F, 0x6F], src, mem(rng, 8), &[]);
    (dst, src)
}

/// TURBO_SSE S4: the binary MMX opcodes without an immediate (the MmxInt subset the
/// decoder gives; the shifts, packs, PMULHW/PMADDWD and PSHUFW are separate variants).
const MMX_OPCODES: [u8; 34] = [
    0x60, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x6B, 0x74, 0x75, 0x76, 0xD5,
    0xD8, 0xD9, 0xDB, 0xDC, 0xDD, 0xDF, 0xE8, 0xE9, 0xEB, 0xEC, 0xED, 0xEF, 0xF8, 0xF9, 0xFA, 0xFC,
    0xFD, 0xFE,
];

/// TURBO_SSE S4: the MMX SSSE3 opcodes (`0F 38 xx`).
const MMX_SSSE3_OPCODES: [u8; 15] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x1C, 0x1D, 0x1E,
];

/// TURBO_SSE S4: the register forms of the MMX instructions: the binary MmxInt ops
/// (0..33), the shifts by a count (34..41), PMULHW/PMADDWD/PSHUFW (42..44), the MMX
/// PMINUB/PMAXUB/PAVGB (45..47), the SSSE3 forms (48..62), PALIGNR (63), PMOVMSKB (64),
/// PINSRW (65), MOVD to/from MM (66..69), MOVQ to/from MM (70, 71), MOVDQ2Q (72),
/// MOVQ2DQ (73) and EMMS (74).
fn mmx_reg(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = mmx_operands(asm, rng);
    let imm = rng.next() as u8;
    match v {
        0..34 => asm.enc(
            &[],
            false,
            false,
            &[0x0F, MMX_OPCODES[v as usize]],
            dst,
            Rm::R(src),
            &[],
        ),
        34..42 => {
            let opcode = [0xD1u8, 0xD2, 0xD3, 0xE1, 0xE2, 0xF1, 0xF2, 0xF3][(v - 34) as usize];
            asm.enc(&[], false, false, &[0x0F, opcode], dst, Rm::R(src), &[]);
        }
        42 => asm.enc(&[], false, false, &[0x0F, 0xE5], dst, Rm::R(src), &[]),
        43 => asm.enc(&[], false, false, &[0x0F, 0xF5], dst, Rm::R(src), &[]),
        44 => asm.enc(&[], false, false, &[0x0F, 0x70], dst, Rm::R(src), &[imm]),
        45..48 => {
            let opcode = [0xDAu8, 0xDE, 0xE0][(v - 45) as usize];
            asm.enc(&[], false, false, &[0x0F, opcode], dst, Rm::R(src), &[]);
        }
        48..63 => {
            asm.enc(
                &[],
                false,
                false,
                &[0x0F, 0x38, MMX_SSSE3_OPCODES[(v - 48) as usize]],
                dst,
                Rm::R(src),
                &[],
            );
        }
        63 => asm.enc(
            &[],
            false,
            false,
            &[0x0F, 0x3A, 0x0F],
            dst,
            Rm::R(src),
            &[XMM_SHIFT_COUNTS[rng.below(11) as usize]],
        ),
        64 => asm.enc(&[], false, false, &[0x0F, 0xD7], free(rng), Rm::R(src), &[]),
        65 => asm.enc(
            &[],
            false,
            false,
            &[0x0F, 0xC4],
            dst,
            Rm::R(free(rng)),
            &[imm],
        ),
        66 => asm.enc(&[], false, false, &[0x0F, 0x6E], dst, Rm::R(free(rng)), &[]),
        67 => asm.enc(&[], true, false, &[0x0F, 0x6E], dst, Rm::R(free(rng)), &[]),
        68 => asm.enc(&[], false, false, &[0x0F, 0x7E], free(rng), Rm::R(dst), &[]),
        69 => asm.enc(&[], true, false, &[0x0F, 0x7E], free(rng), Rm::R(dst), &[]),
        70 => asm.enc(&[], false, false, &[0x0F, 0x6F], dst, Rm::R(src), &[]),
        71 => asm.enc(&[], false, false, &[0x0F, 0x7F], src, Rm::R(dst), &[]),
        72 => asm.enc(
            &[0xF2],
            false,
            false,
            &[0x0F, 0xD6],
            dst,
            Rm::R(rng.below(16) as u8),
            &[],
        ),
        73 => asm.enc(
            &[0xF3],
            false,
            false,
            &[0x0F, 0xD6],
            rng.below(16) as u8,
            Rm::R(src),
            &[],
        ),
        _ => asm.raw(&[0x0F, 0x77]),
    }
}

/// TURBO_SSE S4: the memory forms of [`mmx_reg`] (same numbering minus the register-only
/// PMOVMSKB, MOVDQ2Q, MOVQ2DQ and EMMS slots, which keep their register forms here too):
/// binary ops (0..33), shifts (34..41), PMULHW/PMADDWD/PSHUFW (42..44), the SSE2 MMX
/// forms (45..47), SSSE3 (48..62), PALIGNR (63), PMOVMSKB register (64), PINSRW m16 (65),
/// MOVD to/from m32/m64 (66..69), MOVQ to/from m64 (70, 71), MOVDQ2Q (72), MOVQ2DQ (73),
/// EMMS (74).
fn mmx_mem(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (dst, src) = mmx_operands(asm, rng);
    let imm = rng.next() as u8;
    match v {
        0..34 => asm.enc(
            &[],
            false,
            false,
            &[0x0F, MMX_OPCODES[v as usize]],
            dst,
            mem(rng, 8),
            &[],
        ),
        34..42 => {
            let opcode = [0xD1u8, 0xD2, 0xD3, 0xE1, 0xE2, 0xF1, 0xF2, 0xF3][(v - 34) as usize];
            asm.enc(&[], false, false, &[0x0F, opcode], dst, mem(rng, 8), &[]);
        }
        42 => asm.enc(&[], false, false, &[0x0F, 0xE5], dst, mem(rng, 8), &[]),
        43 => asm.enc(&[], false, false, &[0x0F, 0xF5], dst, mem(rng, 8), &[]),
        44 => asm.enc(&[], false, false, &[0x0F, 0x70], dst, mem(rng, 8), &[imm]),
        45..48 => {
            let opcode = [0xDAu8, 0xDE, 0xE0][(v - 45) as usize];
            asm.enc(&[], false, false, &[0x0F, opcode], dst, mem(rng, 8), &[]);
        }
        48..63 => {
            asm.enc(
                &[],
                false,
                false,
                &[0x0F, 0x38, MMX_SSSE3_OPCODES[(v - 48) as usize]],
                dst,
                mem(rng, 8),
                &[],
            );
        }
        63 => asm.enc(
            &[],
            false,
            false,
            &[0x0F, 0x3A, 0x0F],
            dst,
            mem(rng, 8),
            &[XMM_SHIFT_COUNTS[rng.below(11) as usize]],
        ),
        64 => asm.enc(&[], false, false, &[0x0F, 0xD7], free(rng), Rm::R(src), &[]),
        65 => asm.enc(&[], false, false, &[0x0F, 0xC4], dst, mem(rng, 2), &[imm]),
        66 => asm.enc(&[], false, false, &[0x0F, 0x6E], dst, mem(rng, 4), &[]),
        67 => asm.enc(&[], true, false, &[0x0F, 0x6E], dst, mem(rng, 8), &[]),
        68 => asm.enc(&[], false, false, &[0x0F, 0x7E], dst, mem(rng, 4), &[]),
        69 => asm.enc(&[], true, false, &[0x0F, 0x7E], dst, mem(rng, 8), &[]),
        70 => asm.enc(&[], false, false, &[0x0F, 0x6F], dst, mem(rng, 8), &[]),
        71 => asm.enc(&[], false, false, &[0x0F, 0x7F], dst, mem(rng, 8), &[]),
        72 => asm.enc(
            &[0xF2],
            false,
            false,
            &[0x0F, 0xD6],
            dst,
            Rm::R(rng.below(16) as u8),
            &[],
        ),
        73 => asm.enc(
            &[0xF3],
            false,
            false,
            &[0x0F, 0xD6],
            rng.below(16) as u8,
            Rm::R(src),
            &[],
        ),
        _ => asm.raw(&[0x0F, 0x77]),
    }
}

/// TURBO_SSE S4: the MMX shifts by an immediate (`0F 71/72/73 /r ib`, eight selector forms
/// times the eleven counts of [`XMM_SHIFT_COUNTS`]).
fn mmx_shift_imm(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (opcode, selector) = [
        (0x71u8, 2u8),
        (0x71, 4),
        (0x71, 6),
        (0x72, 2),
        (0x72, 4),
        (0x72, 6),
        (0x73, 2),
        (0x73, 6),
    ][(v % 8) as usize];
    let count = XMM_SHIFT_COUNTS[(v / 8) as usize];
    let mm = rng.below(8) as u8;
    asm.enc(&[], false, false, &[0x0F, 0x6F], mm, mem(rng, 8), &[]);
    asm.enc(
        &[],
        false,
        false,
        &[0x0F, opcode],
        selector,
        Rm::R(mm),
        &[count],
    );
}

/// S7-32 J1b: a destination of the LOCK families: around RBX or RBP, aligned to `size` (most of
/// the time), misaligned inside the page, or crossing into the next page (RBX is page-aligned).
fn lock_mem(rng: &mut Rng, size: u8) -> Rm {
    let size = i32::from(size);
    let base = if rng.chance(30) { RBP } else { RBX };
    let disp = match rng.below(8) {
        0 if size > 1 => 0x1000 - size + 1 + rng.below(size as u64 - 1) as i32,
        1 => (rng.below(0x200) as i32) * size + 1 + rng.below(size.max(2) as u64 - 1) as i32,
        _ => (rng.below(0x400) as i32) * size - 0x400,
    };
    Rm::M(base, disp)
}

/// A free register other than RAX (the accumulator of CMPXCHG).
fn free_not_rax(rng: &mut Rng) -> u8 {
    loop {
        let reg = free(rng);
        if reg != RAX {
            return reg;
        }
    }
}

/// S7-32 J1b: the LOCK bit forms of the profile decoder: LOCK BTS/BTR m32/m64, imm8 (bits 0, 7,
/// 31, 32, 63, 67: the immediate is taken modulo the width) and LOCK BTS/BTR m64, r64 (a small
/// signed offset: it selects a neighbouring qword).
fn lock_bit(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let l: &[u8] = &[0xF0];
    if v >= 24 {
        let reg = free(rng);
        asm.mov_imm(reg, (rng.below(0x200) as i64 - 0x100) as u64);
        let opcode = if v == 24 { 0xAB } else { 0xB3 };
        asm.op(l, 8, &[0x0F, opcode], reg, lock_mem(rng, 8), &[]);
        return;
    }
    let selector = if v % 2 == 0 { 5 } else { 6 };
    let size = if v / 2 % 2 == 0 { 4 } else { 8 };
    let bit = [0u8, 7, 31, 32, 63, 67][(v / 4) as usize];
    asm.op(
        l,
        size,
        &[0x0F, 0xBA],
        selector,
        lock_mem(rng, size),
        &[bit],
    );
}

/// S7-32 J1b: the operations of [`locked_rmw`] (variant / 4), each at the widths 8, 16, 32 and 64
/// (variant % 4; the bit forms have no 8-bit form and use 16 bits there).
const LOCKED_RMW_OPS: u64 = 28;

/// S7-32 J1b: every locked-RMW variant is admitted, including 8- and 16-bit ADC/SBB (the
/// `alu` locked walk computes them like the plain forms).
fn locked_rmw_jit(_v: u64) -> bool {
    true
}

/// S7-32 J1b: the locked read-modify-write forms (the general decoder's `LockedRmw` and the profile
/// decoder's LOCK forms): ADD/OR/ADC/SBB/AND/SUB/XOR with an immediate (0..6) and a register
/// (7..13), NOT, NEG, INC, DEC (14..17), XADD (18), CMPXCHG with the accumulator equal (19, loaded
/// first) and not (20), XCHG (21), BTS/BTR/BTC with a register offset (22..24) and an immediate
/// (25..27).
fn locked_rmw(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let op = v / 4;
    let size = SIZES[(v % 4) as usize];
    let size = if op >= 22 && size == 1 { 2 } else { size };
    let l: &[u8] = &[0xF0];
    let operand = lock_mem(rng, size);
    let reg = free_not_rax(rng);
    let value = rng.value();
    let imm_size = if size == 8 { 4 } else { size };
    match op {
        0..=6 => {
            let opcode = if size == 1 { 0x80 } else { 0x81 };
            asm.op(l, size, &[opcode], op as u8, operand, &imm(imm_size, value));
        }
        7..=13 => {
            let opcode = wide(((op - 7) as u8) << 3, size);
            asm.op(l, size, &[opcode], reg, operand, &[]);
        }
        14 | 15 => asm.op(l, size, &[wide(0xF6, size)], (op - 12) as u8, operand, &[]),
        16 | 17 => asm.op(l, size, &[wide(0xFE, size)], (op - 16) as u8, operand, &[]),
        18 => asm.op(l, size, &[0x0F, wide(0xC0, size)], reg, operand, &[]),
        19 | 20 => {
            if op == 19 {
                asm.op(&[], size, &[wide(0x8A, size)], RAX, operand, &[]);
            }
            asm.op(l, size, &[0x0F, wide(0xB0, size)], reg, operand, &[]);
        }
        21 => {
            let prefix: &[u8] = if rng.chance(50) { l } else { &[] };
            asm.op(prefix, size, &[wide(0x86, size)], reg, operand, &[]);
        }
        22..=24 => {
            asm.mov_imm(reg, (rng.below(0x200) as i64 - 0x100) as u64);
            let opcode = [0xAB, 0xB3, 0xBB][(op - 22) as usize];
            asm.op(l, size, &[0x0F, opcode], reg, operand, &[]);
        }
        _ => {
            let bit = [0u8, 7, 15, 31, 32, 63, 67][rng.below(7) as usize];
            asm.op(l, size, &[0x0F, 0xBA], (op - 20) as u8, operand, &[bit]);
        }
    }
}

/// S7-32 J1b: XCHG m32/m64, r (`87`, always locked) with and without the LOCK prefix, at an
/// aligned or a misaligned address (sometimes crossing a page).
fn xchg_mem(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let size = if v % 2 == 0 { 4 } else { 8 };
    let prefix: &[u8] = if v / 2 % 2 == 0 { &[] } else { &[0xF0] };
    let operand = if v / 4 == 0 {
        Rm::M(RBX, (rng.below(0x400) * u64::from(size)) as i32 - 0x400)
    } else {
        lock_mem(rng, size)
    };
    asm.op(prefix, size, &[0x87], free(rng), operand, &[]);
}

/// S7-32 J1b: CMPXCHG16B m128 with RDX:RAX equal to the operand (both loaded first, 0), not equal
/// (1), equal in the low quadword only (RAX loaded first, 2) or in the high one only (RDX loaded
/// first, 3); with and without LOCK (a misaligned operand: `lock_family_edges_match_the_general_step`).
fn cmpxchg16b(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let prefix: &[u8] = if rng.chance(50) { &[0xF0] } else { &[] };
    let disp = (rng.below(0x100) * 16) as i32 - 0x800;
    if matches!(v, 0 | 2) {
        asm.op(&[], 8, &[0x8B], RAX, Rm::M(RBX, disp), &[]);
    }
    if matches!(v, 0 | 3) {
        asm.op(&[], 8, &[0x8B], RDX, Rm::M(RBX, disp + 8), &[]);
    }
    asm.op(prefix, 8, &[0x0F, 0xC7], 1, Rm::M(RBX, disp), &[]);
}

const TEMPLATES: &[Template] = &[
    Template {
        name: "alu_rr",
        variants: 64,
        jit: alu_jit,
        emit: alu_rr,
    },
    Template {
        name: "alu_ri",
        variants: 96,
        jit: alu_jit,
        emit: alu_ri,
    },
    Template {
        name: "alu_rm",
        variants: 32,
        jit: alu_jit,
        emit: alu_rm,
    },
    Template {
        name: "alu_mr",
        variants: 32,
        jit: alu_jit,
        emit: alu_mr,
    },
    Template {
        name: "alu_mi",
        variants: 64,
        jit: alu_jit,
        emit: alu_mi,
    },
    Template {
        name: "unary",
        variants: 32,
        jit: yes,
        emit: unary,
    },
    Template {
        name: "test",
        variants: 20,
        jit: yes,
        emit: test_op,
    },
    Template {
        name: "shift_imm",
        variants: 224,
        jit: shift_imm_jit,
        emit: shift_imm,
    },
    Template {
        name: "shift_cl",
        variants: 168,
        jit: shift_cl_jit,
        emit: shift_cl,
    },
    // REG-PIN stage 4: SHL/SHR of memory by an immediate below 8 (`shift_any`).
    Template {
        name: "shift_mem",
        variants: 8,
        jit: yes,
        emit: shift_mem,
    },
    Template {
        name: "shld",
        variants: 24,
        jit: yes,
        emit: shld,
    },
    Template {
        name: "shld_slow",
        variants: 12,
        jit: shld_slow_jit,
        emit: shld_slow,
    },
    // REG-PIN stage 4: the shifts of `shift_any`.
    Template {
        name: "shift_any",
        variants: SHIFT_ANY_VARIANTS,
        jit: yes,
        emit: shift_any,
    },
    Template {
        name: "bit",
        variants: 48,
        jit: yes,
        emit: bit,
    },
    Template {
        name: "bitscan",
        variants: 12,
        jit: yes,
        emit: bitscan,
    },
    Template {
        name: "mul",
        variants: 16,
        jit: yes,
        emit: mul,
    },
    Template {
        name: "mul_narrow",
        variants: 8,
        jit: yes,
        emit: mul_narrow,
    },
    Template {
        name: "divide",
        variants: 8,
        jit: yes,
        emit: divide,
    },
    Template {
        name: "cmov",
        variants: 96,
        jit: yes,
        emit: cmov,
    },
    Template {
        name: "setcc",
        variants: 48,
        jit: yes,
        emit: setcc,
    },
    Template {
        name: "jcc",
        variants: 32,
        jit: yes,
        emit: jcc,
    },
    Template {
        name: "jmp",
        variants: 2,
        jit: yes,
        emit: jmp,
    },
    Template {
        name: "stack",
        variants: 14,
        jit: yes,
        emit: stack,
    },
    Template {
        name: "stack_slow",
        variants: 2,
        jit: stack_slow_jit,
        emit: stack_slow,
    },
    Template {
        name: "lea",
        variants: 6,
        jit: yes,
        emit: lea,
    },
    Template {
        name: "mov",
        variants: 48,
        jit: yes,
        emit: mov,
    },
    Template {
        name: "movx",
        variants: 30,
        jit: yes,
        emit: movx,
    },
    Template {
        name: "xchg",
        variants: 4,
        jit: yes,
        emit: xchg,
    },
    Template {
        name: "cmpxchg",
        variants: 6,
        jit: yes,
        emit: cmpxchg,
    },
    Template {
        name: "cmpxchg_unequal",
        variants: 6,
        jit: yes,
        emit: cmpxchg_unequal,
    },
    Template {
        name: "xadd",
        variants: 6,
        jit: yes,
        emit: xadd,
    },
    Template {
        name: "signext",
        variants: 6,
        jit: signext_jit,
        emit: signext,
    },
    Template {
        name: "bswap",
        variants: 2,
        jit: yes,
        emit: bswap,
    },
    Template {
        name: "misc",
        variants: 11,
        jit: yes,
        emit: misc,
    },
    Template {
        name: "rep",
        variants: 48,
        jit: yes,
        emit: rep,
    },
    Template {
        name: "gs",
        variants: 25,
        jit: yes,
        emit: gs,
    },
    Template {
        name: "fs",
        variants: 25,
        jit: yes,
        emit: fs,
    },
    Template {
        name: "lock",
        variants: 17,
        jit: yes,
        emit: lock,
    },
    Template {
        name: "lock_sub_dword_imm8",
        variants: 1,
        jit: yes,
        emit: lock_sub_dword_imm8,
    },
    Template {
        name: "sreg",
        variants: 30,
        jit: yes,
        emit: sreg,
    },
    Template {
        name: "rdtsc",
        variants: 1,
        jit: yes,
        emit: rdtsc,
    },
    Template {
        name: "sse_mem",
        variants: 19,
        jit: yes,
        emit: sse_mem,
    },
    Template {
        name: "cmps",
        variants: 28,
        jit: yes,
        emit: cmps,
    },
    Template {
        name: "repne_cmps",
        variants: 28,
        jit: yes,
        emit: repne_cmps,
    },
    Template {
        name: "scas",
        variants: 24,
        jit: yes,
        emit: scas,
    },
    Template {
        name: "pcmpistri",
        variants: 32,
        jit: yes,
        emit: pcmpistri,
    },
    // S7-32 slice S: REPNE SCAS now commits through `scas_helper` (forward only; the DF = 1
    // variants stay on the general step, listed slow by their test).
    Template {
        name: "repne_scas",
        variants: 48,
        jit: yes,
        emit: repne_scas,
    },
    Template {
        name: "rep_lods",
        variants: 48,
        jit: yes,
        emit: rep_lods,
    },
    Template {
        name: "loop_family",
        variants: 16,
        jit: yes,
        emit: loop_family,
    },
    Template {
        name: "sse_reg",
        variants: 28,
        jit: yes,
        emit: sse_reg,
    },
    Template {
        name: "sse_fp",
        variants: 24,
        jit: yes,
        emit: sse_fp,
    },
    Template {
        name: "sse_fp2",
        variants: 32,
        jit: yes,
        emit: sse_fp2,
    },
    Template {
        name: "sse_cvt",
        variants: 14,
        jit: yes,
        emit: sse_cvt,
    },
    // TURBO_AVX A6: VEX.128 FP forms (56 variants: 7 kinds x 4 shapes x reg/mem).
    Template {
        name: "sse_vex128",
        variants: 56,
        jit: yes,
        emit: sse_vex128,
    },
    Template {
        name: "vex_pinsrd",
        variants: 8,
        jit: no,
        emit: vex_pinsrd,
    },
    // TURBO_AVX A6: VEX.256 packed FP forms (28 variants).
    Template {
        name: "sse_vex256",
        variants: 28,
        jit: yes,
        emit: sse_vex256,
    },
    // TURBO_AVX (moves): VEX packed moves + scalar merge (16 variants).
    Template {
        name: "sse_vexmove",
        variants: 16,
        jit: yes,
        emit: sse_vexmove,
    },
    // TURBO_AVX (shift-imm): VEX imm8 shifts, 10 kinds x 4 operand forms (40 variants).
    Template {
        name: "sse_vexshift",
        variants: 40,
        jit: yes,
        emit: sse_vexshift,
    },
    // TURBO_AVX (VPABS): lane-wise magnitudes, 3 kinds x 4 operand forms (12 variants).
    Template {
        name: "sse_vexpabs",
        variants: 12,
        jit: yes,
        emit: sse_vexpabs,
    },
    // TURBO_AVX (SSE2-int): lane-local VEX integer forms, 12 categories x 4 forms.
    Template {
        name: "sse_vexint",
        variants: 48,
        jit: yes,
        emit: sse_vexint,
    },
    // TURBO_SSE S2b: COMI/UCOMI, the mixed conversions, RCP/RSQRT and the GP conversions.
    Template {
        name: "sse_comi",
        variants: 8,
        jit: yes,
        emit: sse_comi,
    },
    Template {
        name: "sse_rcp",
        variants: 8,
        jit: yes,
        emit: sse_rcp,
    },
    Template {
        name: "sse_mixed_cvt",
        variants: 6,
        jit: yes,
        emit: sse_mixed_cvt,
    },
    Template {
        name: "sse_cvt_to_si",
        variants: 16,
        jit: yes,
        emit: sse_cvt_to_si,
    },
    Template {
        name: "sse_cvt_from_si",
        variants: 8,
        jit: yes,
        emit: sse_cvt_from_si,
    },
    Template {
        name: "sse_pshufb",
        variants: 2,
        jit: yes,
        emit: sse_pshufb,
    },
    Template {
        name: "crc32",
        variants: 8,
        jit: yes,
        emit: crc32,
    },
    Template {
        name: "sse_pack",
        variants: 6,
        jit: yes,
        emit: sse_pack,
    },
    Template {
        name: "sse_pinsrw",
        variants: 16,
        jit: yes,
        emit: sse_pinsrw,
    },
    Template {
        name: "xchg_reg",
        variants: 3,
        jit: yes,
        emit: xchg_reg,
    },
    // S7-32 J1a: the SSE moves of halves, scalars and general registers, the shifts by an
    // immediate, MOVNTDQA and PREFETCHW.
    Template {
        name: "sse_half",
        variants: 12,
        jit: yes,
        emit: sse_half,
    },
    Template {
        name: "sse_scalar",
        variants: 8,
        jit: yes,
        emit: sse_scalar,
    },
    Template {
        name: "sse_gpr",
        variants: 13,
        jit: yes,
        emit: sse_gpr,
    },
    Template {
        name: "sse_shift_imm",
        variants: 110,
        jit: yes,
        emit: sse_shift_imm,
    },
    // REG-PIN stage 4: the packed integer forms with a NEON template, PMOVMSKB, the word shuffles
    // and PEXTRW.
    Template {
        name: "sse_int",
        variants: 47,
        jit: yes,
        emit: sse_int,
    },
    Template {
        name: "sse_int_mem",
        variants: 43,
        jit: yes,
        emit: sse_int_mem,
    },
    // REG-PIN stage 4: POPCNT.
    Template {
        name: "popcnt",
        variants: 6,
        jit: yes,
        emit: popcnt,
    },
    // TURBO_NEON_DIRECT N1: TZCNT/LZCNT.
    Template {
        name: "tzcnt",
        variants: 12,
        jit: yes,
        emit: tzcnt,
    },
    // TURBO_NEON_DIRECT N1: BMI direct forms + PDEP/PEXT (general step).
    Template {
        name: "bmi",
        variants: 40,
        jit: yes,
        emit: bmi,
    },
    Template {
        name: "bmi_slow",
        variants: 8,
        jit: no,
        emit: bmi_slow,
    },
    // TURBO_NEON_DIRECT N2: FMA3 (kind/form/shape/L/mem grid: 144 semantic combinations
    // in 192 numbered variants — the scalar ones repeat across the irrelevant L bit).
    Template {
        name: "fma",
        variants: 192,
        jit: yes,
        emit: fma,
    },
    // TURBO_NEON_DIRECT N6: PCLMULQDQ.
    Template {
        name: "pclmul",
        variants: 8,
        jit: yes,
        emit: pclmul,
    },
    // TURBO_NEON_DIRECT N4: AES rounds + AESKEYGENASSIST (general step).
    Template {
        name: "aes",
        variants: 24,
        jit: yes,
        emit: aes,
    },
    Template {
        name: "aesimc",
        variants: 4,
        jit: yes,
        emit: aesimc,
    },
    Template {
        name: "aes_slow",
        variants: 4,
        jit: no,
        emit: aes_slow,
    },
    // TURBO_NEON_DIRECT N7: VPDPBUSD.
    Template {
        name: "vnni",
        variants: 4,
        jit: yes,
        emit: vnni,
    },
    // TURBO_NEON_DIRECT N3: F16C conversions.
    Template {
        name: "f16c",
        variants: 64,
        jit: yes,
        emit: f16c,
    },
    Template {
        name: "f16c_store",
        variants: 16,
        jit: no,
        emit: f16c_store,
    },
    // TURBO_NEON_DIRECT N5: SHA-NI forms.
    Template {
        name: "sha",
        variants: 28,
        jit: yes,
        emit: sha,
    },
    // TURBO_NEON_DIRECT N2b: AMD FMA4 forms.
    Template {
        name: "fma4",
        variants: 64,
        jit: yes,
        emit: fma4,
    },
    // TURBO_EVEX E2: unmasked EVEX forms.
    Template {
        name: "evex",
        variants: 80,
        jit: yes,
        emit: evex,
    },
    Template {
        name: "movntdqa",
        variants: 1,
        jit: yes,
        emit: movntdqa,
    },
    // TURBO_SSE S5: the SSE4.1/SSE4.2 forms with a template (register and memory).
    Template {
        name: "sse4_reg",
        variants: 54,
        jit: yes,
        emit: sse4_reg,
    },
    Template {
        name: "sse4_mem",
        variants: 54,
        jit: yes,
        emit: sse4_mem,
    },
    // TURBO_SSE S4: the SSE2 integer remainder, MASKMOVDQU and the MMX forms.
    Template {
        name: "sse2_mul_reg",
        variants: 5,
        jit: yes,
        emit: sse2_mul_reg,
    },
    Template {
        name: "sse2_mul_mem",
        variants: 5,
        jit: yes,
        emit: sse2_mul_mem,
    },
    Template {
        name: "sse2_shift_reg",
        variants: 8,
        jit: yes,
        emit: sse2_shift_reg,
    },
    Template {
        name: "sse2_shift_mem",
        variants: 8,
        jit: yes,
        emit: sse2_shift_mem,
    },
    Template {
        name: "maskmovdqu",
        variants: 2,
        jit: yes,
        emit: maskmovdqu,
    },
    Template {
        name: "mmx_reg",
        variants: 75,
        jit: yes,
        emit: mmx_reg,
    },
    Template {
        name: "mmx_mem",
        variants: 75,
        jit: yes,
        emit: mmx_mem,
    },
    Template {
        name: "mmx_shift_imm",
        variants: 88,
        jit: yes,
        emit: mmx_shift_imm,
    },
    Template {
        name: "prefetchw",
        variants: 1,
        jit: yes,
        emit: prefetchw,
    },
    // S7-32 J1b: the LOCK family.
    Template {
        name: "lock_bit",
        variants: 26,
        jit: yes,
        emit: lock_bit,
    },
    Template {
        name: "locked_rmw",
        variants: 4 * LOCKED_RMW_OPS,
        jit: locked_rmw_jit,
        emit: locked_rmw,
    },
    Template {
        name: "xchg_mem",
        variants: 8,
        jit: yes,
        emit: xchg_mem,
    },
    Template {
        name: "cmpxchg16b",
        variants: 4,
        jit: yes,
        emit: cmpxchg16b,
    },
];

/// Templates kept out of the random sequences: known differences (each has an ignored test of its
/// own, none at present) and forms the general CPL0 step refuses (both runs stop there, so in the
/// middle of a sequence they would cut it short).
const KNOWN_MISMATCHES: &[&str] = &[];

fn template(name: &str) -> &'static Template {
    TEMPLATES
        .iter()
        .find(|template| template.name == name)
        .expect("a template of that name")
}

// ---- programs ------------------------------------------------------------------------------------

/// A producer of all six arithmetic flags (ADD/SUB/CMP of registers or an immediate).
fn producer(asm: &mut Asm, rng: &mut Rng) {
    let (a, b) = two(rng);
    let size = [4u8, 8][rng.below(2) as usize];
    match rng.below(3) {
        0 => asm.op(&[], size, &[0x01], b, Rm::R(a), &[]),
        1 => asm.op(&[], size, &[0x81], 5, Rm::R(a), &imm(4, rng.value())),
        _ => asm.op(&[], size, &[0x39], b, Rm::R(a), &[]),
    }
}

/// Emit `template`'s `variant` at the end of `asm`, after a producer when it would read a flag
/// that is not defined; the definedness after it.
fn emit(asm: &mut Asm, rng: &mut Rng, template: &Template, variant: u64, defined: u64) -> u64 {
    let saved = rng.clone();
    let mut scratch = Asm::new(asm.pc());
    (template.emit)(&mut scratch, rng, variant);
    let mut instructions = decode_all(scratch.at, &scratch.bytes).unwrap_or_else(|error| {
        panic!(
            "{} {variant}: {error}: {}",
            template.name,
            hex(&scratch.bytes)
        )
    });
    let mut defined = defined;
    if !reads_defined(&instructions, defined) {
        producer(asm, rng);
        defined = ARITHMETIC_FLAGS;
        *rng = saved;
        scratch = Asm::new(asm.pc());
        (template.emit)(&mut scratch, rng, variant);
        instructions = decode_all(scratch.at, &scratch.bytes).unwrap();
        assert!(
            reads_defined(&instructions, defined),
            "{} {variant} reads a flag it leaves undefined",
            template.name
        );
    }
    asm.raw(&scratch.bytes);
    defined_after(&instructions, defined)
}

/// Consumers of the flags `defined` holds, so that the flags of the code before them show in
/// registers and memory: SETcc, ADC, PUSHF.
fn consumers(asm: &mut Asm, rng: &mut Rng, defined: u64) {
    let usable: Vec<u8> = (0..16u8)
        .filter(|&cc| cc_reads(cc) & !defined == 0)
        .collect();
    if !usable.is_empty() {
        let cc = rng.pick(&usable);
        asm.op(&[], 1, &[0x0F, 0x90 + cc], 0, Rm::R(free(rng)), &[]);
    }
    if defined & CF != 0 && rng.chance(50) {
        let (a, b) = two(rng);
        asm.op(&[], 8, &[0x11], b, Rm::R(a), &[]);
    }
    if defined == ARITHMETIC_FLAGS && rng.chance(50) {
        asm.raw(&[0x9C]);
        pop_reg(asm, free(rng), false);
    }
}

/// The end of a sequence: HLT, reached directly, by a JMP, by a Jcc (both ways), by a RET to a
/// pushed address or by a CALL.
fn terminator(asm: &mut Asm, rng: &mut Rng, defined: u64) {
    match rng.below(5) {
        0 => {}
        1 => asm.raw(&[0xEB, 1, 0xCC]),
        2 => {
            let usable: Vec<u8> = (0..16u8)
                .filter(|&cc| cc_reads(cc) & !defined == 0)
                .collect();
            if let Some(&cc) = usable.first() {
                let cc = if usable.len() > 1 {
                    rng.pick(&usable)
                } else {
                    cc
                };
                asm.raw(&[0x70 + cc, 1, 0xF4]);
            }
        }
        3 => {
            let mut probe = Asm::new(asm.pc());
            lea_rip(&mut probe, R11, 0);
            let target = probe.pc() + 3;
            lea_rip(asm, R11, target);
            asm.raw(&[0x41, 0x53, 0xC3]);
        }
        _ => {
            asm.raw(&[0xE8]);
            asm.raw(&0i32.to_le_bytes());
        }
    }
    asm.hlt();
}

/// Random register values (RBX, RBP, RSP keep the layout) and arithmetic flags, IF.
fn randomize(machine: &mut Machine, rng: &mut Rng) {
    for &reg in &FREE {
        machine.state.gpr[reg as usize] = rng.value();
    }
    machine.state.rflags =
        2 | (rng.next() & ARITHMETIC_FLAGS) | if rng.chance(50) { IF } else { 0 };
}

/// One template at `CODE` (plus consumers of what it defines), then HLT.
fn template_program(template: &Template, variant: u64, seed: u64) -> Vec<u8> {
    let mut rng = Rng::new(seed);
    let mut asm = Asm::new(CODE);
    let defined = emit(&mut asm, &mut rng, template, variant, ARITHMETIC_FLAGS);
    if rng.chance(70) {
        consumers(&mut asm, &mut rng, defined);
    }
    asm.hlt();
    asm.bytes
}

/// A random straight-line sequence of 20 to 60 templates at `at`, ending in a terminator.
fn sequence(at: u64, seed: u64, pool: &[&Template]) -> Vec<u8> {
    let mut rng = Rng::new(seed);
    let (mut asm, defined) = sequence_body(at, &mut rng, pool);
    terminator(&mut asm, &mut rng, defined);
    asm.bytes
}

/// The templates of [`sequence`] without the terminator; the definedness at their end.
fn sequence_body(at: u64, rng: &mut Rng, pool: &[&Template]) -> (Asm, u64) {
    let mut asm = Asm::new(at);
    let mut defined = ARITHMETIC_FLAGS;
    let count = 20 + rng.below(41);
    for _ in 0..count {
        let template = rng.pick(pool);
        let variant = rng.below(template.variants);
        defined = emit(&mut asm, rng, template, variant, defined);
        if rng.chance(20) {
            consumers(&mut asm, rng, defined);
        }
    }
    (asm, defined)
}

/// Run `program` at linear `rip` (physical `CODE + (rip & 0x7FFF)`) on randomized registers.
fn run_program(
    name: &str,
    seed: u64,
    rip: u64,
    program: &[u8],
    budget: u64,
) -> Result<Outcome, String> {
    run_program_at_order(
        name,
        seed,
        rip,
        program,
        budget,
        super::MemoryOrder::Relaxed,
    )
}

fn run_program_at_order(
    name: &str,
    seed: u64,
    rip: u64,
    program: &[u8],
    budget: u64,
    order: super::MemoryOrder,
) -> Result<Outcome, String> {
    run_program_at_order_count(name, seed, rip, program, budget, order, false)
}

fn run_program_at_order_count(
    name: &str,
    seed: u64,
    rip: u64,
    program: &[u8],
    budget: u64,
    order: super::MemoryOrder,
    count_cpuid: bool,
) -> Result<Outcome, String> {
    let prepare = |machine: &mut Machine| {
        machine.code(CODE + (rip & 0x7FFF), program);
        machine.state.rip = rip;
        randomize(machine, &mut Rng::new(seed ^ 0x5EED));
        machine.sse(seed);
        machine.count_cpuid = count_cpuid;
    };
    Case::new(name, seed, &prepare)
        .program(program)
        .budget(budget)
        .memory_order(order)
        .run()
}

/// ADR-0023 slice C5a: [`run_program`] on the CPL3 machine ([`Machine::user`]). "Ran in generated
/// code" at CPL3 (slice C5b): `Run(Halted)` after the `#GP(0)` of the final `HLT` and
/// `general_steps <= 2` (the user `HLT` gives `#GP(0)`, the `HLT` of the handler runs at CPL0).
fn run_program_user(
    name: &str,
    seed: u64,
    rip: u64,
    program: &[u8],
    budget: u64,
) -> Result<Outcome, String> {
    run_program_user_at_order(
        name,
        seed,
        rip,
        program,
        budget,
        super::MemoryOrder::Relaxed,
    )
}

fn run_program_user_at_order(
    name: &str,
    seed: u64,
    rip: u64,
    program: &[u8],
    budget: u64,
    order: super::MemoryOrder,
) -> Result<Outcome, String> {
    run_program_user_iopl_at_order(name, seed, rip, program, budget, 0, order)
}

/// ADR-0023 slice C5b: [`run_program_user`] with RFLAGS.IOPL = `iopl`.
fn run_program_user_iopl(
    name: &str,
    seed: u64,
    rip: u64,
    program: &[u8],
    budget: u64,
    iopl: u64,
) -> Result<Outcome, String> {
    run_program_user_iopl_at_order(
        name,
        seed,
        rip,
        program,
        budget,
        iopl,
        super::MemoryOrder::Relaxed,
    )
}

fn run_program_user_iopl_at_order(
    name: &str,
    seed: u64,
    rip: u64,
    program: &[u8],
    budget: u64,
    iopl: u64,
    order: super::MemoryOrder,
) -> Result<Outcome, String> {
    let prepare = |machine: &mut Machine| {
        machine.code(CODE + (rip & 0x7FFF), program);
        machine.state.rip = rip;
        randomize(machine, &mut Rng::new(seed ^ 0x5EED));
        machine.state.rflags |= iopl << 12;
        machine.sse(seed);
    };
    Case::new(name, seed, &prepare)
        .user()
        .program(program)
        .budget(budget)
        .memory_order(order)
        .run()
}

// ---- template tests ------------------------------------------------------------------------------

/// Every instruction of a `jit` template variant is one `jit::plan` admits, and a variant declared
/// for the general path really has an instruction the plan refuses: the templates exercise what
/// they claim to.
#[test]
fn every_template_variant_is_admitted_as_declared() {
    let mut wrong = Vec::new();
    for template in TEMPLATES {
        for variant in 0..template.variants {
            for seed in 0..6 {
                let mut rng = Rng::new(seed * 7919 + variant);
                let mut asm = Asm::new(CODE);
                (template.emit)(&mut asm, &mut rng, variant);
                let instructions = match decode_all(CODE, &asm.bytes) {
                    Ok(instructions) => instructions,
                    Err(error) => {
                        wrong.push(format!(
                            "{} {variant}: {error}: {}",
                            template.name,
                            hex(&asm.bytes)
                        ));
                        continue;
                    }
                };
                let refused: Vec<String> = instructions
                    .iter()
                    .filter(|instruction| {
                        !super::jit::admitted(instruction, super::CodeMode::Supervisor)
                    })
                    .map(|instruction| format!("{:?}", instruction.operation))
                    .collect();
                let expected = (template.jit)(variant);
                if expected != refused.is_empty() {
                    wrong.push(format!(
                        "{} {variant} (declared jit: {expected}): {} refused {refused:?}",
                        template.name,
                        hex(&asm.bytes)
                    ));
                }
            }
        }
    }
    wrong.dedup();
    assert!(
        wrong.is_empty(),
        "{} wrong declarations:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Run every variant of the named templates with `seeds` seeds each (registers, immediates,
/// addresses and initial flags random), then consumers of the flags they define. Every
/// difference is collected; a `jit` variant must also run in generated code at least once (only
/// the final HLT on the general path).
fn check_templates(names: &[&str], seeds: u64) {
    check_templates_except(names, seeds, &[]);
}

/// [`check_templates`] where the variants in `slow` ("name variant") always take the general path
/// at run time (for example REP STOS with DF = 1).
fn check_templates_except(names: &[&str], seeds: u64, slow: &[&str]) {
    check_templates_at(names, seeds, slow, false);
}

/// ADR-0023 slice C5b: [`check_templates_except`] on the CPL3 machine ([`run_program_user_iopl`],
/// IOPL 0 for even seed indexes and 3 for odd ones: `CLI`/`STI` are `#GP(0)` or run, both through
/// the general step). Besides `slow`, the variants of [`CPL3_EXCLUDED`] never run in generated
/// code at CPL3.
fn check_templates_user(names: &[&str], seeds: u64, slow: &[&str]) {
    check_templates_at(names, seeds, slow, true);
}

pub(super) fn check_templates_user_at(
    names: &[&str],
    seeds: u64,
    slow: &[&str],
    order: super::MemoryOrder,
) {
    check_templates_at_order(names, seeds, slow, true, order);
}

/// The template variants with a CPL0 template and none at CPL3 (slice C5b-1, item 4: the forms of
/// class other than `Neutral` — `CLI`, `STI`, `INVLPG` of `misc`, `rdtsc`); the REP string forms
/// run at CPL3 too since the C2b/T1 iteration budgeting (traced forms charge one unit per
/// iteration in the helper/template fold of `ctx.rep_consumed`).
/// `cpl3_template_exclusions_are_the_forms_with_cpl0_rules` pins the set of operations.
const CPL3_EXCLUDED: &[&str] = &[
    "misc 7",
    "misc 8",
    "misc 9",
    "misc 10",
    "rdtsc 0",
    "stack_slow 1",
];

fn check_templates_at(names: &[&str], seeds: u64, slow: &[&str], user: bool) {
    check_templates_at_order(names, seeds, slow, user, super::MemoryOrder::Relaxed);
}

fn check_templates_at_order(
    names: &[&str],
    seeds: u64,
    slow: &[&str],
    user: bool,
    order: super::MemoryOrder,
) {
    check_templates_at_order_count(names, seeds, slow, user, order, false);
}

fn check_templates_at_order_count(
    names: &[&str],
    seeds: u64,
    slow: &[&str],
    user: bool,
    order: super::MemoryOrder,
    count_cpuid: bool,
) {
    let mut failures = Vec::new();
    let mut never_generated = Vec::new();
    // At CPL3: whether any run of the families retired a CPL3 instruction in generated code (also
    // for the families of the general path: the consumers around their forms are templates).
    let mut any_in_code = false;
    for name in names {
        let template = template(name);
        for variant in 0..template.variants {
            let mut generated = false;
            for index in 0..seeds {
                let seed = index * 0x1_0000 + variant * 0x100 + name.len() as u64;
                let program = template_program(template, variant, seed);
                let case = format!("{name} {variant}");
                let result = if user {
                    let iopl = if index % 2 == 1 { 3 } else { 0 };
                    run_program_user_iopl_at_order(
                        &case, seed, CODE, &program, 100_000, iopl, order,
                    )
                } else {
                    run_program_at_order_count(
                        &case,
                        seed,
                        CODE,
                        &program,
                        100_000,
                        order,
                        count_cpuid,
                    )
                };
                match result {
                    // At CPL3: to the `#GP(0)` of the final HLT, whose handler HLT ends the call,
                    // with nothing else on the general path, and CPL3 retirements of the engine.
                    Ok(outcome) if user => {
                        any_in_code |= outcome.stats.cpl3_retired > 0;
                        generated |= outcome.report.exit == "Run(Halted)"
                            && outcome.stats.general_steps <= 2
                            && outcome.stats.cpl3_retired > 0;
                    }
                    Ok(outcome) => {
                        // To the final HLT with nothing but it on the general path (an RDTSC
                        // through the engine's helper, not the loop's own path).
                        generated |= outcome.report.exit == "Run(Halted)"
                            && outcome.stats.general_steps <= 1
                            && outcome.stats.retired > 0
                            && (*name != "rdtsc" || outcome.stats.rdtsc_calls > 0);
                    }
                    Err(message) => {
                        failures.push(message);
                        break;
                    }
                }
            }
            let key = format!("{name} {variant}");
            if (template.jit)(variant)
                && !generated
                && !slow.contains(&key.as_str())
                && !(user && CPL3_EXCLUDED.contains(&key.as_str()))
            {
                never_generated.push(format!("{name} {variant}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "turbo mismatch in {} variants:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    assert!(
        never_generated.is_empty(),
        "variants never run in generated code: {never_generated:?}"
    );
    assert!(
        !user || any_in_code,
        "no CPL3 instruction of {names:?} ran in generated code"
    );
}

#[test]
fn alu_register_and_immediate_forms_match_the_general_step() {
    check_templates(&["alu_rr", "alu_ri", "unary", "test"], 4);
}

#[test]
fn alu_memory_forms_match_the_general_step() {
    check_templates(&["alu_rm", "alu_mr", "alu_mi"], 4);
}

#[test]
fn shifts_and_rotates_match_the_general_step() {
    let slow = shift_cl_slow();
    let slow: Vec<&str> = slow.iter().map(String::as_str).collect();
    check_templates_except(&["shift_imm", "shift_cl", "shld"], 4, &slow);
}

/// S7-32 J1d: SHL/SHR/SAR by CL of AH, CH, DH and BH (no REX: the high bytes; `shl ch, cl` shifts
/// the count register's other byte) with counts 0, 1, 3, 7, the width and more, and with bits 7:5
/// set (masked off): below the width in generated code, from the width on the general step's;
/// the flags they define read by SETcc, ADC and PUSHF (CF of SHL/SHR by the width or more is
/// undefined, as `flag_effects_for_count` says, and not read). At CPL0, or with `user` on the CPL3
/// machine (the final `HLT` is `#GP(0)`, its handler's `HLT` the second general step).
fn high_byte_shift_by_cl_cases(user: bool) {
    high_byte_shift_by_cl_cases_at_order(user, super::MemoryOrder::Relaxed);
}

pub(super) fn high_byte_shift_by_cl_cases_at_order(user: bool, order: super::MemoryOrder) {
    let mut failures = Vec::new();
    for kind in [4u8, 5, 7] {
        for reg in 4..8u8 {
            for (index, count) in [0u8, 1, 3, 7, 8, 9, 31, 0x25, 0xE7].iter().enumerate() {
                let seed = u64::from(kind) << 16 | u64::from(reg) << 8 | index as u64;
                let mut rng = Rng::new(seed);
                let mut asm = Asm::new(CODE);
                let garbage = (rng.next() as u32) & 0xFFFF_FF00;
                asm.mov_imm32(RCX, garbage | u32::from(*count));
                asm.raw(&[0xD2, 0xC0 | kind << 3 | reg]);
                let masked = count & 31;
                let mut defined = match masked {
                    0 => ARITHMETIC_FLAGS,
                    1 => ARITHMETIC_FLAGS & !AF,
                    _ => ARITHMETIC_FLAGS & !(AF | OF),
                };
                if kind != 7 && masked >= 8 {
                    defined &= !CF;
                }
                consumers(&mut asm, &mut rng, defined);
                asm.hlt();
                let name = format!("shift {kind} r8 high {reg} by {count:#x}, user {user}");
                let result = if user {
                    run_program_user_at_order(&name, seed, CODE, &asm.bytes, 1_000, order)
                } else {
                    run_program_at_order(&name, seed, CODE, &asm.bytes, 1_000, order)
                };
                match result {
                    Ok(outcome) => {
                        assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
                        let in_code = outcome.stats.general_steps <= if user { 2 } else { 1 };
                        assert_eq!(in_code, masked < 8, "{name}: {:?}", outcome.stats);
                    }
                    Err(message) => failures.push(message),
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "turbo mismatch in {} cases:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

#[test]
fn narrow_shifts_by_cl_of_the_high_byte_registers_match_the_general_step() {
    high_byte_shift_by_cl_cases(false);
}

/// S7-32 J1d: every budget inside a block with ROL/ROR r32/r64 by CL and 8/16-bit shifts by CL
/// (their definedness is applied at run time, so a budget exit after them must not apply the
/// composition before them again); at CPL0 or (`user`) on the CPL3 machine.
fn every_budget_with_shifts_by_cl(user: bool) {
    every_budget_with_shifts_by_cl_at_order(user, super::MemoryOrder::Relaxed);
}

pub(super) fn every_budget_with_shifts_by_cl_at_order(user: bool, order: super::MemoryOrder) {
    let pool: Vec<&Template> = ["alu_rr", "mov", "shift_cl", "shift_imm", "setcc"]
        .iter()
        .map(|name| template(name))
        .collect();
    let run = |name: &str, seed: u64, program: &[u8], budget: u64| {
        if user {
            run_program_user_at_order(name, seed, CODE, program, budget, order)
        } else {
            run_program_at_order(name, seed, CODE, program, budget, order)
        }
    };
    let mut failures = Vec::new();
    for seed in [0x5C1u64, 0x5C2] {
        let program = sequence(CODE, seed, &pool);
        let total = run("shift cl budget probe", seed, &program, 100_000)
            .unwrap()
            .retired;
        for budget in 1..=total {
            if let Err(message) = run(&format!("shift cl budget {budget}"), seed, &program, budget)
            {
                failures.push(message);
                break;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "turbo mismatch:\n{}",
        failures.join("\n\n")
    );
}

#[test]
fn every_budget_inside_a_block_with_shifts_by_cl_matches_the_general_step() {
    every_budget_with_shifts_by_cl(false);
}

/// S7-32 J1d (review B): an instruction that changes the definedness of the flags (XOR: AF
/// undefined) right before a shift by CL of each new form (ROL/ROR r32/r64, SHL/SHR/SAR r8/r16,
/// AH included) with counts 0, 1 and 5: the composition before the form is applied before the
/// definedness the form decides at run time; in generated code. At CPL0 or (`user`) at CPL3.
fn definedness_before_a_shift_by_cl_cases(user: bool) {
    definedness_before_a_shift_by_cl_cases_at_order(user, super::MemoryOrder::Relaxed);
}

pub(super) fn definedness_before_a_shift_by_cl_cases_at_order(
    user: bool,
    order: super::MemoryOrder,
) {
    let forms: [(&str, &[u8]); 6] = [
        ("rol edx, cl", &[0xD3, 0xC2]),
        ("ror rax, cl", &[0x48, 0xD3, 0xC8]),
        ("rol r9, cl", &[0x49, 0xD3, 0xC1]),
        ("shl ah, cl", &[0xD2, 0xE4]),
        ("sar dx, cl", &[0x66, 0xD3, 0xFA]),
        ("shr r9b, cl", &[0x41, 0xD2, 0xE9]),
    ];
    let mut failures = Vec::new();
    for (index, (form, bytes)) in forms.iter().enumerate() {
        for count in [0u32, 1, 5] {
            let mut asm = Asm::new(CODE);
            asm.raw(&[0x31, 0xD8]); // xor eax, ebx
            asm.mov_imm32(RCX, count);
            asm.raw(bytes);
            asm.hlt();
            let name = format!("xor; {form} by {count}, user {user}");
            let seed = index as u64 * 8 + u64::from(count);
            let result = if user {
                run_program_user_at_order(&name, seed, CODE, &asm.bytes, 1_000, order)
            } else {
                run_program_at_order(&name, seed, CODE, &asm.bytes, 1_000, order)
            };
            match result {
                Ok(outcome) => {
                    let steps = outcome.stats.general_steps;
                    assert!(
                        steps <= if user { 2 } else { 1 },
                        "{name}: {:?}",
                        outcome.stats
                    );
                    assert_eq!(
                        outcome.report.rflags_defined & AF,
                        0,
                        "{name}: AF undefined after XOR"
                    );
                }
                Err(message) => failures.push(message),
            }
        }
    }
    assert!(
        failures.is_empty(),
        "turbo mismatch in {} cases:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

#[test]
fn the_definedness_before_a_shift_by_cl_is_applied_first() {
    definedness_before_a_shift_by_cl_cases(false);
}

#[test]
fn bit_tests_scans_multiplies_and_divides_match_the_general_step() {
    // REP BSF in this neutral profile leaves Turbo before the instruction; its
    // Windows-profile count path is checked by tzcnt_lzcnt_matches_the_general_step.
    check_templates_except(
        &["bit", "bitscan", "mul", "divide"],
        4,
        &["bitscan 2", "bitscan 5", "bitscan 8", "bitscan 11"],
    );
}

#[test]
fn condition_consumers_match_the_general_step() {
    check_templates(&["cmov", "setcc", "jcc", "jmp"], 4);
}

#[test]
fn stack_and_control_transfers_match_the_general_step() {
    check_templates(&["stack", "lea"], 6);
}

#[test]
fn moves_and_extensions_match_the_general_step() {
    check_templates(&["mov", "movx", "signext", "bswap", "sreg"], 4);
}

#[test]
fn atomic_forms_match_the_general_step() {
    // S7-32 J1b: with the LOCK bit forms, the locked read-modify-write forms of every width, XCHG
    // with memory and CMPXCHG16B.
    check_templates(
        &[
            "cmpxchg",
            "xadd",
            "lock",
            "lock_bit",
            "locked_rmw",
            "xchg_mem",
            "cmpxchg16b",
        ],
        4,
    );
}

#[test]
fn rep_string_forms_match_the_general_step() {
    // Case 5 of STOS sets DF: REP then takes the general path.
    check_templates_except(&["rep"], 6, &["rep 41", "rep 43", "rep 45", "rep 47"]);
}

#[test]
fn gs_relative_forms_match_the_general_step() {
    check_templates(&["gs"], 6);
}

/// The FS twins of the GS templates (TURBO_GEEKBENCH T3: userland TLS `fs:` accesses are the
/// hot general-step forms, the kernel's GS forms were already templated), plus the segmented
/// CMPXCHG16B forms (GS and FS) through the same template as the flat form.
#[test]
fn fs_relative_forms_match_the_general_step() {
    check_templates(&["fs"], 6);
    // The pair lives at DATA_PTR under a zero GS base and at SEGMENTED_BASE + DATA_PTR under
    // a nonzero FS base, so both cases take the equal-operand success path segmentally.
    const SEGMENTED_BASE: u64 = 0x0002_5000;
    for (name, code, seed, is_gs, ea) in [
        (
            "cmpxchg16b gs",
            [0x65, 0xf0, 0x48, 0x0f, 0xc7, 0x0bu8],
            103u64,
            true,
            DATA_PTR,
        ),
        (
            "cmpxchg16b fs",
            [0x64, 0xf0, 0x48, 0x0f, 0xc7, 0x0b],
            105,
            false,
            SEGMENTED_BASE + DATA_PTR,
        ),
    ] {
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(37);
            machine.fp_sse_declared = true;
            if is_gs {
                machine.state.gs_base = 0;
            } else {
                machine.state.fs_base = SEGMENTED_BASE;
            }
            machine.state.gpr[Register::Rbx as usize] = DATA_PTR;
            machine.state.gpr[Register::Rax as usize] = 0x1111_2222_3333_4444;
            machine.state.gpr[Register::Rdx as usize] = 0x5555_6666_7777_8888;
            machine.state.gpr[Register::Rcx as usize] = 0x9999_aaaa_bbbb_cccc;
            put_qword(&machine.bus, ea, 0x1111_2222_3333_4444);
            put_qword(&machine.bus, ea + 8, 0x5555_6666_7777_8888);
        };
        let out = Case::new(name, seed, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 1, "{name}: {:?}", out.report);
        assert_eq!(out.stats.retired, 1, "{name}: {:?}", out.stats);
    }
}

#[test]
fn flag_and_system_forms_match_the_general_step() {
    check_templates(&["misc", "rdtsc"], 6);
}

#[test]
fn general_path_forms_match_inside_generated_code() {
    check_templates(
        &["shift_mem", "shld_slow", "mul_narrow", "stack_slow", "xchg"],
        4,
    );
}

/// S7-32: REPE CMPS through `cmps_helper` (elements across a page and DF = 1 on the general path).
#[test]
fn repe_cmps_matches_the_general_step() {
    let slow: Vec<String> = (0..28)
        .filter(|v| matches!(v / 4 % 7, 5 | 6))
        .map(|v| format!("cmps {v}"))
        .collect();
    let slow: Vec<&str> = slow.iter().map(String::as_str).collect();
    check_templates_except(&["cmps"], 6, &slow);
}

/// REPNE CMPS through `cmps_helper` with the predicate cleared (elements across a page and
/// DF = 1 on the general path, as REPE CMPS).
#[test]
fn repne_cmps_matches_the_general_step() {
    let slow: Vec<String> = (0..28)
        .filter(|v| matches!(v / 4 % 7, 5 | 6))
        .map(|v| format!("repne_cmps {v}"))
        .collect();
    let slow: Vec<&str> = slow.iter().map(String::as_str).collect();
    check_templates_except(&["repne_cmps"], 6, &slow);
    runs_to_the_final_hlt("repne_cmps");
}

/// REG-PIN stage 6: PCMPISTRI through `pcmpistri_helper` (both operands in XMM registers, every
/// aggregation, polarity, output and length form).
#[test]
fn pcmpistri_matches_the_general_step() {
    check_templates(&["pcmpistri"], 6);
    runs_to_the_final_hlt("pcmpistri");
}

/// REG-PIN stage 9: PCMPISTRI with its 16-byte memory operand (no alignment requirement, the
/// last bytes of a page too), each against the general step: every aggregation, polarity, output
/// and length unit of imm8, aligned and unaligned operands, at the page end, and at pages the
/// general step faults on (unmapped, read-only, ROM, MMIO).
#[test]
fn pcmpistri_memory_matches_the_general_step() {
    // All four aggregations (imm8[3:2]), all four polarities (imm8[5:4]), both outputs
    // (imm8[6]) and both length units (imm8[0]) at least once.
    let immediates: [u8; 13] = [
        0x00, 0x01, 0x04, 0x05, 0x08, 0x09, 0x0c, 0x0d, 0x10, 0x20, 0x30, 0x40, 0x41,
    ];
    let places: [(&str, u64, bool); 6] = [
        ("aligned", DATA + 0x40, false),
        ("unaligned", DATA + 0x41, false),
        ("across a page", DATA + 0x1000 - 8, false),
        ("unmapped", UNMAPPED, true),
        ("out of read-only", AFTER_READ_ONLY - 16, true),
        ("into rom", ROM_LINEAR - 8, true),
    ];
    for (name, address, refused) in places {
        for immediate in immediates {
            for xmm in [0u8, 7, 15] {
                let mut asm = Asm::new(CODE);
                asm.mov_imm(RDI, address);
                asm.enc(
                    &[0x66],
                    false,
                    false,
                    &[0x0F, 0x3A, 0x63],
                    xmm,
                    Rm::M(RDI, 0),
                    &[immediate],
                );
                asm.raw(&filler(RAX));
                asm.hlt();
                let program = asm.bytes;
                let case = format!("{name}, imm {immediate:#04x}, xmm {xmm}");
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &program);
                    randomize(machine, &mut Rng::new(0x574a));
                    machine.sse(0x574b);
                    machine.idt();
                };
                let (relaxed, tso) = Case::new(&case, 1, &prepare)
                    .program(&program)
                    .check_both_orders();
                for outcome in [&relaxed, &tso] {
                    if !refused {
                        assert_eq!(outcome.report.exit, "Run(Halted)", "{case}");
                    }
                }
            }
        }
    }
}

/// REG-PIN stage 9: the plan admits exactly the forms of `sse_form` for PCMPISTRI, so an
/// encoding without a template ends the block before the instruction instead of dropping the
/// whole block as `Compiled::Slow` at every re-encounter of its RIP. `Some`: the form decodes
/// and the plan admits it or not; `None`: the decoder refuses it before the plan is asked.
#[test]
fn pcmpistri_the_plan_admits_only_the_forms_with_an_emitter() {
    let forms: [(&[u8], Option<bool>); 5] = [
        (&[0x66, 0x0f, 0x3a, 0x63, 0xc1, 0x00], Some(true)),
        (&[0x66, 0x0f, 0x3a, 0x63, 0x07, 0x00], Some(true)),
        (&[0x66, 0x0f, 0x3a, 0x63, 0x04, 0x24, 0x00], Some(true)),
        // A 67-prefixed memory operand (32-bit addressing) decodes and the plan admits it:
        // `address_to` masks the sum to 32 bits; an FS-stamped one the decoder refuses.
        (&[0x67, 0x66, 0x0f, 0x3a, 0x63, 0x07, 0x00], Some(true)),
        (&[0x64, 0x66, 0x0f, 0x3a, 0x63, 0x07, 0x00], None),
    ];
    for (bytes, expected) in forms {
        match (decode_all(CODE, bytes), expected) {
            (Ok(instructions), Some(admitted)) => {
                for mode in [super::CodeMode::Supervisor, super::CodeMode::User] {
                    assert_eq!(
                        super::jit::admitted(&instructions[0], mode),
                        admitted,
                        "{bytes:x?} {mode:?}"
                    );
                }
            }
            (Err(_), None) => {}
            (decoded, expected) => panic!("{bytes:x?}: {decoded:?}, expected {expected:?}"),
        }
    }
}

/// 32-bit addressing (`67` prefix): flat memory operands of the GP templates run in generated
/// code (asserted through `general_steps`, not only differential equality); the effective
/// address is the 32-bit sum (the high dwords of base and index are discarded), for
/// base+disp, base+index*scale+disp, absolute-disp32 and RIP-relative forms alike.
#[test]
fn addr32_forms_match_the_general_step() {
    // mov rbx, DATA+0x20; mov rax, 0x1122...88; mov [rbx], rax;
    // mov rcx, [rbx] (67, REX.W); mov eax, [rbx+4] (67); add dword [rbx+4], 5 (67);
    // the SIB form loads through a dirty rsi (below).
    let target = DATA + 0x20;
    let mut program = vec![0x48, 0xBB];
    program.extend_from_slice(&target.to_le_bytes());
    program.extend_from_slice(&[0x48, 0xB8, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
    program.extend_from_slice(&[0x48, 0x89, 0x03]); // mov [rbx], rax
    program.extend_from_slice(&[0x67, 0x48, 0x8B, 0x0B]); // mov rcx, [rbx]
    program.extend_from_slice(&[0x67, 0x8B, 0x43, 0x04]); // mov eax, [rbx+4]
    program.extend_from_slice(&[0x67, 0x83, 0x43, 0x04, 0x05]); // add dword [rbx+4], 5
    // The index's high dword is discarded too: rsi = 2^32 contributes 0 to the 32-bit sum.
    program.extend_from_slice(&[0x48, 0xBE, 0, 0, 0, 0, 1, 0, 0, 0]); // mov rsi, 2^32
    program.extend_from_slice(&[0x67, 0x8B, 0x54, 0xB3, 0x04]); // mov edx, [rbx+rsi*8+4]
    // RIP-relative under `67`: the decoder keeps NextRip; the 32-bit sum reaches target+4.
    // The instruction is 7 bytes (`67 8B 35` + disp32): mov esi, [rip+disp32].
    let disp32 = i32::try_from((target + 4) - (CODE + program.len() as u64 + 7)).unwrap();
    program.extend_from_slice(&[0x67, 0x8B, 0x35]);
    program.extend_from_slice(&disp32.to_le_bytes());
    // True absolute disp32 under `67` (SIB without base/index): mov r8d, [target+4].
    program.extend_from_slice(&[0x67, 0x44, 0x8B, 0x04, 0x25]);
    program.extend_from_slice(&((target + 4) as u32).to_le_bytes());
    // RIP-relative 64-bit addressing into the data page: mov eax, [rip+disp].
    let disp = i32::try_from((DATA + 0x28) - (CODE + program.len() as u64 + 6)).unwrap();
    program.extend_from_slice(&[0x8B, 0x05]);
    program.extend_from_slice(&disp.to_le_bytes());
    program.push(0xF4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        randomize(machine, &mut Rng::new(0xad32));
    };
    let (relaxed, tso) = Case::new("32-bit addressing", 0xad32, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        // rcx holds the stored qword; edx the incremented dword at [target+4]
        // (the stored high dword 0x11223344 + 5).
        assert_eq!(outcome.state.gpr[RCX as usize], 0x1122_3344_5566_7788);
        assert_eq!(outcome.state.gpr[RDX as usize], 0x1122_3349);
        // The absolute-disp32 load read the incremented dword at [target+4].
        assert_eq!(outcome.state.gpr[R8 as usize] & 0xffff_ffff, 0x1122_3349);
        // The EIP-relative load under `67` read the same dword into esi.
        assert_eq!(outcome.state.gpr[RSI as usize] & 0xffff_ffff, 0x1122_3349);
        // Every `67` form above retired in generated code (only the final HLT may step).
        assert!(
            outcome.stats.general_steps <= 1,
            "general steps: {:?}",
            outcome.stats
        );
    }
    // The high dword of the base is discarded: rbx = 0xDEAD_0000_0002_0020 addresses DATA+0x20.
    let mut dirty = vec![0x48, 0xBB, 0x20, 0x00, 0x02, 0x00, 0x00, 0x00, 0xAD, 0xDE];
    dirty.extend_from_slice(&[0x48, 0xB8, 0x2A, 0, 0, 0, 0, 0, 0, 0]); // mov rax, 42
    dirty.extend_from_slice(&[0x67, 0x89, 0x03]); // mov [rbx], eax
    dirty.extend_from_slice(&[0x67, 0x48, 0x8B, 0x0B]); // mov rcx, [rbx]
    dirty.push(0xF4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &dirty);
        randomize(machine, &mut Rng::new(0xad33));
    };
    let (relaxed, tso) = Case::new("32-bit addressing, dirty base", 0xad33, &prepare)
        .program(&dirty)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        // The dword store wrote 42 at DATA+0x20; the upper dword is the randomized memory.
        assert_eq!(outcome.state.gpr[RCX as usize] & 0xffff_ffff, 42);
        assert!(
            outcome.stats.general_steps <= 1,
            "general steps: {:?}",
            outcome.stats
        );
    }
}

/// Segmented GP forms: five generic shapes (no dedicated GS/FS variant) whose stamped base
/// the templates now add (`alu` through `address` with the segment, Mov/Imul through
/// `segmented_address`), plus the dedicated byte store. All forms retire in generated code.
#[test]
fn segmented_generic_forms_match_the_general_step() {
    let forms: [&[u8]; 6] = [
        &[0x65, 0x00, 0x03],       // add byte gs:[rbx], al
        &[0x65, 0x02, 0x43, 0x10], // add al, byte gs:[rbx+16]
        &[0x64, 0x38, 0x43, 0x04], // cmp byte fs:[rbx+4], al
        &[0x65, 0x88, 0x4B, 0x18], // mov byte gs:[rbx+24], cl
        &[0x65, 0x8A, 0x43, 0x01], // mov al, byte gs:[rbx+1]
        &[0x65, 0x0F, 0xAF, 0x03], // imul eax, dword gs:[rbx]
    ];
    for bytes in forms {
        let instructions = decode_all(CODE, bytes).expect("the segmented form decodes");
        assert!(
            super::jit::admitted(&instructions[0], super::CodeMode::Supervisor),
            "{bytes:x?} admitted"
        );
    }
    let mut program = vec![0x48, 0xBB];
    program.extend_from_slice(&DATA.to_le_bytes());
    program.extend_from_slice(&[0x48, 0xB8, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
    program.extend_from_slice(&[0x48, 0x89, 0x03]); // mov [rbx], rax
    program.extend_from_slice(&[0x48, 0x89, 0x43, 0x10]); // mov [rbx+16], rax
    program.extend_from_slice(&[0xB1, 0x5A]); // mov cl, 0x5A
    program.extend_from_slice(&[0x48, 0x31, 0xDB]); // xor ebx, ebx
    for form in &forms[..5] {
        program.extend_from_slice(form);
    }
    program.extend_from_slice(&[0xB8, 0x03, 0, 0, 0]); // mov eax, 3
    program.extend_from_slice(forms[5]); // imul eax, dword gs:[rbx]
    program.push(0xF4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        randomize(machine, &mut Rng::new(0x5e65));
        machine.state.gs_base = DATA;
        machine.state.fs_base = DATA;
    };
    let (relaxed, tso) = Case::new("segmented generic forms", 0x5e65, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert!(
            outcome.stats.general_steps <= 1,
            "general steps: {:?}",
            outcome.stats
        );
    }
}

/// Locked narrow ADC/SBB (`LockedRmw`) and the imm8 locked SUB (`LockSubDwordImm8`), plus the
/// segmented CMPXCHG/XADD/OR/PUSH forms retire in generated code (both cmpxchg branches).
#[test]
fn locked_and_segmented_rmw_forms_match_the_general_step() {
    let forms: [&[u8]; 11] = [
        &[0xF0, 0x10, 0x03],       // lock adc byte [rbx], al
        &[0xF0, 0x66, 0x19, 0x03], // lock sbb word [rbx], ax
        &[0xF0, 0x83, 0x2B, 0x05], // lock sub dword [rbx], 5 (LockSubDwordImm8)
        &[0x65, 0x0F, 0xB1, 0x0B], // cmpxchg gs:[rbx], ecx
        &[0x65, 0x0F, 0xC1, 0x03], // xadd gs:[rbx], eax
        &[0x64, 0x66, 0x09, 0x03], // or word fs:[rbx], ax
        &[0x65, 0xFF, 0x33],       // push gs:[rbx]
        &[0x64, 0x0F, 0xB1, 0x0B], // cmpxchg fs:[rbx], ecx
        &[0x64, 0x0F, 0xC1, 0x03], // xadd fs:[rbx], eax
        &[0x65, 0x66, 0x09, 0x03], // or word gs:[rbx], ax
        &[0x64, 0xFF, 0x33],       // push fs:[rbx]
    ];
    for bytes in forms {
        let instructions = decode_all(CODE, bytes).expect("the rmw form decodes");
        assert!(
            super::jit::admitted(&instructions[0], super::CodeMode::Supervisor),
            "{bytes:x?} admitted"
        );
    }
    let mut program = vec![0x48, 0xBB];
    program.extend_from_slice(&DATA.to_le_bytes());
    program.extend_from_slice(&[0x48, 0xB8, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
    program.extend_from_slice(&[0x48, 0x89, 0x03]); // mov [rbx], rax
    program.extend_from_slice(&[0xB0, 0x10]); // mov al, 0x10
    program.extend_from_slice(&[0xF5]); // stc
    program.extend_from_slice(forms[0]);
    program.extend_from_slice(forms[2]);
    program.extend_from_slice(&[0x66, 0xB8, 0x11, 0x11]); // mov ax, 0x1111
    program.extend_from_slice(&[0xF5]); // stc
    program.extend_from_slice(forms[1]);
    program.extend_from_slice(&[0x48, 0x31, 0xDB]); // xor ebx, ebx (gs/fs base = DATA)
    program.extend_from_slice(&[0x65, 0x8B, 0x03]); // mov eax, gs:[rbx]
    program.extend_from_slice(&[0xB9, 0xEF, 0xBE, 0xAD, 0xDE]); // mov ecx, 0xDEADBEEF
    program.extend_from_slice(forms[3]); // cmpxchg not-equal branch
    program.extend_from_slice(&[0x65, 0x8B, 0x03]); // mov eax, gs:[rbx] (reloaded)
    program.extend_from_slice(forms[3]); // cmpxchg equal branch
    program.extend_from_slice(&[0x64, 0x8B, 0x03]); // mov eax, fs:[rbx]
    program.extend_from_slice(forms[7]); // cmpxchg fs, equal branch
    program.extend_from_slice(&[0xB8, 0x07, 0, 0, 0]); // mov eax, 7
    program.extend_from_slice(forms[4]);
    program.extend_from_slice(forms[8]); // xadd fs
    program.extend_from_slice(&[0x66, 0xB8, 0x0F, 0x0F]); // mov ax, 0x0F0F
    program.extend_from_slice(forms[5]);
    program.extend_from_slice(forms[9]); // or gs
    program.extend_from_slice(forms[10]); // push fs:[rbx]
    program.extend_from_slice(&[0x58]); // pop rax
    program.extend_from_slice(&[0x65, 0x89, 0x43, 0x20]); // mov gs:[rbx+32], eax
    program.extend_from_slice(forms[6]); // push gs:[rbx]
    program.extend_from_slice(&[0x58]); // pop rax
    program.push(0xF4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        randomize(machine, &mut Rng::new(0x10c3));
        // Distinct bases: an Fs/Gs swap in a restamp reads a different page on each path.
        machine.state.gs_base = DATA;
        machine.state.fs_base = DATA + 0x1000;
    };
    let (relaxed, tso) = Case::new("locked and segmented rmw forms", 0x10c3, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        // The two `stc` and the final `hlt` have no template; every form above retires in
        // generated code, so a stepped form would exceed this bound.
        assert!(
            outcome.stats.general_steps <= 3,
            "general steps: {:?}",
            outcome.stats
        );
    }
}

/// Narrow (8/16-bit) MUL/IMUL/DIV/IDIV and IMUL-immediate: partial accumulator writes
/// (AL/AH for byte forms) retire in generated code.
#[test]
fn narrow_mul_div_imul_forms_match_the_general_step() {
    let forms: [&[u8]; 10] = [
        &[0xF6, 0x23],             // mul byte [rbx]
        &[0xF6, 0x2B],             // imul byte [rbx]
        &[0x66, 0x0F, 0xAF, 0x03], // imul ax, word [rbx]
        &[0x6B, 0x03, 0x03],       // imul al, byte [rbx], 3
        &[0xF6, 0xF1],             // div cl
        &[0x66, 0xF7, 0xF9],       // idiv cx
        &[0x66, 0xF7, 0xF1],       // div cx
        &[0xF6, 0xF9],             // idiv cl
        &[0x66, 0xF7, 0x23],       // mul word [rbx]
        &[0xF6, 0xE0],             // mul al
    ];
    for bytes in forms {
        let instructions = decode_all(CODE, bytes).expect("the narrow form decodes");
        assert!(
            super::jit::admitted(&instructions[0], super::CodeMode::Supervisor),
            "{bytes:x?} admitted"
        );
    }
    let mut program = vec![0x48, 0xBB];
    program.extend_from_slice(&DATA.to_le_bytes());
    program.extend_from_slice(&[0x48, 0xB8, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
    program.extend_from_slice(&[0x48, 0x89, 0x03]); // mov [rbx], rax
    program.extend_from_slice(&[0xB0, 0x10]); // mov al, 0x10
    program.extend_from_slice(forms[0]);
    program.extend_from_slice(&[0xB0, 0xF0]); // mov al, 0xF0
    program.extend_from_slice(forms[1]);
    program.extend_from_slice(&[0x66, 0xB8, 0xFE, 0xFF]); // mov ax, -2
    program.extend_from_slice(forms[2]);
    program.extend_from_slice(&[0x9C, 0x58]); // pushfq; pop rax (the IMUL CF/OF are live here)
    program.extend_from_slice(&[0xB0, 0x14]); // mov al, 20
    program.extend_from_slice(forms[3]);
    program.extend_from_slice(&[0x9C, 0x59]); // pushfq; pop rcx (the IMUL-imm CF/OF)
    program.extend_from_slice(&[0x66, 0xB8, 0xE8, 0x03]); // mov ax, 1000
    program.extend_from_slice(&[0xB1, 0x07]); // mov cl, 7
    program.extend_from_slice(forms[4]);
    program.extend_from_slice(&[0x66, 0xB8, 0xE8, 0x03]); // mov ax, 1000
    program.extend_from_slice(&[0x66, 0x31, 0xD2]); // xor dx, dx
    program.extend_from_slice(&[0x66, 0xB9, 0x07, 0x00]); // mov cx, 7
    program.extend_from_slice(forms[5]);
    program.extend_from_slice(&[0x66, 0xB8, 0xE8, 0x03]); // mov ax, 1000
    program.extend_from_slice(&[0x66, 0x31, 0xD2]); // xor dx, dx
    program.extend_from_slice(&[0x66, 0xB9, 0x07, 0x00]); // mov cx, 7
    program.extend_from_slice(forms[6]);
    program.extend_from_slice(&[0x66, 0xB8, 0x44, 0xFD]); // mov ax, -700
    program.extend_from_slice(&[0xB1, 0x07]); // mov cl, 7
    program.extend_from_slice(forms[7]);
    program.extend_from_slice(&[0x66, 0xB8, 0x34, 0x12]); // mov ax, 0x1234
    program.extend_from_slice(forms[8]);
    program.extend_from_slice(&[0xB0, 0x10]); // mov al, 0x10
    program.extend_from_slice(forms[9]);
    program.push(0xF4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        randomize(machine, &mut Rng::new(0x1a5));
    };
    let (relaxed, tso) = Case::new("narrow mul/div/imul", 0x1a5, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert!(
            outcome.stats.general_steps <= 1,
            "general steps: {:?}",
            outcome.stats
        );
    }
}

/// RCL/RCR through the carry (immediate and CL counts, register and memory) and SHLD of
/// memory by CL retire in generated code; a narrow dynamic rotation by a nonzero multiple
/// of width+1 leaves to the general step by design (added below, counted in the bound).
#[test]
fn rcl_rcr_shld_forms_match_the_general_step() {
    let forms: [&[u8]; 9] = [
        &[0xD0, 0x13],             // rcl byte [rbx], 1
        &[0x66, 0xC1, 0x13, 0x02], // rcl word [rbx], 2
        &[0x48, 0xD3, 0x1B],       // rcr qword [rbx], cl
        &[0x48, 0xC1, 0x13, 0x09], // rcl qword [rbx], 9
        &[0x0F, 0xA5, 0x0B],       // shld dword [rbx], ecx, cl
        &[0xD0, 0x1B],             // rcr byte [rbx], 1
        &[0xD2, 0x13],             // rcl byte [rbx], cl (cl = 9 below: the general step's)
        &[0xD0, 0xD0],             // rcl al, 1
        &[0x48, 0x0F, 0xAD, 0x0B], // shrd qword [rbx], rcx, cl
    ];
    for bytes in forms {
        let instructions = decode_all(CODE, bytes).expect("the rotate form decodes");
        assert!(
            super::jit::admitted(&instructions[0], super::CodeMode::Supervisor),
            "{bytes:x?} admitted"
        );
    }
    let mut program = vec![0x48, 0xBB];
    program.extend_from_slice(&DATA.to_le_bytes());
    program.extend_from_slice(&[0x48, 0xB8, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
    program.extend_from_slice(&[0x48, 0x89, 0x03]); // mov [rbx], rax
    program.extend_from_slice(&[0xF5]); // stc
    program.extend_from_slice(forms[0]);
    program.extend_from_slice(forms[1]);
    program.extend_from_slice(&[0xB1, 0x05]); // mov cl, 5
    program.extend_from_slice(forms[2]);
    program.extend_from_slice(forms[3]);
    program.extend_from_slice(&[0xB9, 0x04, 0, 0, 0]); // mov ecx, 4
    program.extend_from_slice(forms[4]);
    program.extend_from_slice(forms[8]); // shrd qword [rbx], rcx, cl (cl still 4)
    program.extend_from_slice(&[0xF5]); // stc
    program.extend_from_slice(forms[5]);
    // The carry chain: ADD produces CF, RCL consumes it, ADC consumes RCL's CF out. The
    // in-block producer must not be elided (the plan declares RCL's CF read).
    program.extend_from_slice(&[0xB7, 0x10]); // mov bh, 0x10
    program.extend_from_slice(&[0xB4, 0x05]); // mov ah, 5
    program.extend_from_slice(&[0xB0, 0xF0]); // mov al, 0xF0
    program.extend_from_slice(&[0xB3, 0x20]); // mov bl, 0x20
    program.extend_from_slice(&[0x00, 0xD8]); // add al, bl (CF=1)
    program.extend_from_slice(forms[7]); // rcl al, 1 (AL=0x21, CF=0)
    program.extend_from_slice(&[0x12, 0xE7]); // adc ah, bh (AH=0x15)
    program.extend_from_slice(&[0xB1, 0x09]); // mov cl, 9
    program.extend_from_slice(forms[6]);
    program.push(0xF4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        randomize(machine, &mut Rng::new(0x5a5));
    };
    let (relaxed, tso) = Case::new("rcl/rcr/shld forms", 0x5a5, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        // The two `stc`, the width+1-multiple rotation and the final `hlt` are general steps.
        assert!(
            outcome.stats.general_steps <= 4,
            "general steps: {:?}",
            outcome.stats
        );
    }
}

/// MOVMSKPS/PD, the SSE3 permutes (MOVSHDUP/MOVSLDUP/MOVDDUP/LDDQU) and the VEX bitwise
/// logic forms retire in generated code.
#[test]
fn movmsk_permute_vexlogic_forms_match_the_general_step() {
    let legacy: [&[u8]; 8] = [
        &[0x0F, 0x50, 0xC1],             // movmskps eax, xmm1
        &[0x66, 0x48, 0x0F, 0x50, 0xC2], // movmskpd rax, xmm2
        &[0xF3, 0x0F, 0x16, 0xDB],       // movshdup xmm3, xmm1
        &[0xF3, 0x0F, 0x12, 0x23],       // movsldup xmm4, [rbx]
        &[0xF2, 0x0F, 0x12, 0x6B, 0x08], // movddup xmm5, [rbx+8]
        &[0xF2, 0x0F, 0xF0, 0x73, 0x03], // lddqu xmm6, [rbx+3]
        &[0xF3, 0x0F, 0x16, 0x1B],       // movshdup xmm3, [rbx]
        &[0xF2, 0x0F, 0x12, 0xEA],       // movddup xmm5, xmm2
    ];
    for bytes in legacy {
        let instructions = decode_all(CODE, bytes).expect("the sse form decodes");
        assert!(
            super::jit::admitted(&instructions[0], super::CodeMode::Supervisor),
            "{bytes:x?} admitted"
        );
    }
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RBX, DATA);
    asm.mov_imm(RAX, 0x1122_3344_5566_7788);
    asm.op(&[], 8, &[0x89], RAX, Rm::M(RBX, 0), &[]); // mov [rbx], rax
    for bytes in legacy {
        asm.raw(bytes);
    }
    asm.enc_vex(&[], false, 0x54, 7, 1, Rm::R(2), &[]); // vandps xmm7, xmm1, xmm2
    asm.enc_vex(&[], false, 0x55, 8, 1, Rm::R(2), &[]); // vandnps xmm8, xmm1, xmm2
    asm.enc_vex(&[], false, 0x56, 9, 1, Rm::M(RBX, 0), &[]); // vorps xmm9, xmm1, [rbx]
    asm.enc_vex(&[0x66], false, 0x54, 11, 1, Rm::R(2), &[]); // vandpd xmm11, xmm1, xmm2
    asm.enc_vex(&[], true, 0x57, 10, 1, Rm::R(2), &[]); // vxorps ymm10, ymm1, ymm2
    asm.enc_vex(&[], true, 0x55, 11, 1, Rm::R(2), &[]); // vandnps ymm11, ymm1, ymm2
    // A page-crossing LDDQU: the second span misses the TLB entry the first span filled,
    // so its load stub runs with the first span live in T0.
    asm.mov_imm(RBX, DATA + 0xFF8);
    asm.raw(&[0xF2, 0x0F, 0xF0, 0x33]); // lddqu xmm6, [rbx]
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        randomize(machine, &mut Rng::new(0xa9));
        machine.sse(0xa9);
    };
    let (relaxed, tso) = Case::new("movmsk/permute/vexlogic forms", 0xa9, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert!(
            outcome.stats.general_steps <= 1,
            "general steps: {:?}",
            outcome.stats
        );
    }
}

/// STC/CLC/CMC and the LOOP/LOOPE/LOOPNE/JRCXZ family (incl. the `67` ECX count) retire in
/// generated code; the loop count commits whether or not the branch is taken.
#[test]
fn carryflag_and_loop_forms_match_the_general_step() {
    let forms: [&[u8]; 8] = [
        &[0xF9],             // stc
        &[0xF8],             // clc
        &[0xF5],             // cmc
        &[0xE2, 0x00],       // loop
        &[0xE1, 0x00],       // loope
        &[0xE0, 0x00],       // loopne
        &[0xE3, 0x00],       // jrcxz
        &[0x67, 0xE2, 0x00], // loop with ECX count
    ];
    for bytes in forms {
        let instructions = decode_all(CODE, bytes).expect("the form decodes");
        assert!(
            super::jit::admitted(&instructions[0], super::CodeMode::Supervisor),
            "{bytes:x?} admitted"
        );
    }
    let mut program: Vec<u8> = Vec::new();
    // Capture CF after each carry form through pushfq/pop.
    program.extend_from_slice(&[0xF9, 0x9C, 0x58]); // stc; pushfq; pop rax (CF=1)
    program.extend_from_slice(&[0xF8, 0x9C, 0x59]); // clc; pushfq; pop rcx (CF=0)
    program.extend_from_slice(&[0xF5, 0x9C, 0x5A]); // cmc; pushfq; pop rdx (CF=1)
    program.extend_from_slice(&[0xF9, 0xF5, 0x9C, 0x5B]); // stc; cmc; pushfq; pop rbx (CF=0)
    // LOOP: three iterations of inc rax.
    program.extend_from_slice(&[0xB9, 3, 0, 0, 0, 0x31, 0xC0]);
    let l1 = program.len();
    program.extend_from_slice(&[0x48, 0xFF, 0xC0]);
    let disp = (l1 as i64 - (program.len() as i64 + 2)) as i8;
    program.extend_from_slice(&[0xE2, disp as u8]);
    // LOOPE with ZF=1: two iterations of a flag-preserving body.
    program.extend_from_slice(&[0xB9, 2, 0, 0, 0, 0x31, 0xD2, 0x39, 0xD2]);
    let l2 = program.len();
    program.extend_from_slice(&[0x48, 0x89, 0xC2]); // mov rdx, rax
    let disp = (l2 as i64 - (program.len() as i64 + 2)) as i8;
    program.extend_from_slice(&[0xE1, disp as u8]);
    // LOOPNE with ZF=1: not taken, ecx still decremented, inc rax runs.
    program.extend_from_slice(&[0xB9, 5, 0, 0, 0, 0x39, 0xD2]);
    program.extend_from_slice(&[0xE0, 0x03]);
    program.extend_from_slice(&[0x48, 0xFF, 0xC0]); // inc rax
    program.extend_from_slice(&[0x90, 0x90]);
    // JRCXZ taken over an inc rax.
    program.extend_from_slice(&[0xB9, 0, 0, 0, 0]);
    program.extend_from_slice(&[0xE3, 0x03]);
    program.extend_from_slice(&[0x48, 0xFF, 0xC0]); // inc rax (skipped)
    program.extend_from_slice(&[0x48, 0xFF, 0xC3]); // inc rbx
    // The `67` form counts ECX.
    program.extend_from_slice(&[0xB9, 2, 0, 0, 0, 0x31, 0xC0]);
    let l5 = program.len();
    program.extend_from_slice(&[0x48, 0xFF, 0xC0]);
    let disp = (l5 as i64 - (program.len() as i64 + 3)) as i8;
    program.extend_from_slice(&[0x67, 0xE2, disp as u8]);
    // LOOPNE taken (ZF=0): cmp eax,1 with eax=0 clears ZF; three iterations of inc rax.
    program.extend_from_slice(&[0xB9, 3, 0, 0, 0, 0x31, 0xC0, 0x83, 0xF8, 0x01]);
    let l6 = program.len();
    program.extend_from_slice(&[0x48, 0xFF, 0xC0]);
    let disp = (l6 as i64 - (program.len() as i64 + 2)) as i8;
    program.extend_from_slice(&[0xE0, disp as u8]);
    // The `67` form at ECX=0: the decrement wraps to 0xFFFF_FFFF (zero-extended) and the
    // branch is taken over two NOPs.
    program.extend_from_slice(&[0xB9, 0, 0, 0, 0, 0x67, 0xE2, 0x02, 0x90, 0x90]);
    program.push(0xF4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        randomize(machine, &mut Rng::new(0xca11));
    };
    let (relaxed, tso) = Case::new("carryflag and loop forms", 0xca11, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert!(
            outcome.stats.general_steps <= 1,
            "general steps: {:?}",
            outcome.stats
        );
    }
}

/// LODS at every width, both directions and with a dirty 32-bit-truncated RSI, retires in
/// generated code (the accumulator and RSI commit after the read).
#[test]
fn lods_forms_match_the_general_step() {
    let forms: [&[u8]; 5] = [
        &[0xAC],       // lodsb
        &[0x66, 0xAD], // lodsw
        &[0xAD],       // lodsd
        &[0x48, 0xAD], // lodsq
        &[0x67, 0xAC], // lodsb with ECX-style truncated RSI
    ];
    for bytes in forms {
        let instructions = decode_all(CODE, bytes).expect("the lods form decodes");
        assert!(
            super::jit::admitted(&instructions[0], super::CodeMode::Supervisor),
            "{bytes:x?} admitted"
        );
    }
    let mut program = vec![0x48, 0xBB];
    program.extend_from_slice(&DATA.to_le_bytes());
    program.extend_from_slice(&[0x48, 0xB8, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
    program.extend_from_slice(&[0x48, 0x89, 0x03]); // mov [rbx], rax
    program.extend_from_slice(&[0x48, 0x89, 0x43, 0x08]); // mov [rbx+8], rax
    program.extend_from_slice(&[0x48, 0x89, 0xDE]); // mov rsi, rbx
    // Snapshot RAX (and RSI where the step matters) to memory after each width, so a
    // partial-write or direction bug is observable in the final compare.
    let snap = |program: &mut Vec<u8>, disp: u8| {
        program.extend_from_slice(&[0x48, 0x89, 0x43, disp]); // mov [rbx+disp], rax
    };
    program.extend_from_slice(&[0xB0, 0x00]); // mov al, 0
    program.extend_from_slice(forms[0]); // lodsb: AL=0x88, RSI+1
    snap(&mut program, 0x20);
    program.extend_from_slice(forms[1]); // lodsw: AX=word [DATA+1], RSI+2
    snap(&mut program, 0x28);
    program.extend_from_slice(forms[2]); // lodsd: EAX=dword [DATA+3], RSI+4
    snap(&mut program, 0x30);
    program.extend_from_slice(forms[3]); // lodsq: RAX=qword [DATA+7], RSI+8
    snap(&mut program, 0x38);
    program.extend_from_slice(&[0xFD]); // std
    program.extend_from_slice(forms[0]); // lodsb backwards: AL=byte [DATA+15], RSI-1
    snap(&mut program, 0x40);
    program.extend_from_slice(&[0x48, 0x89, 0x73, 0x48]); // mov [rbx+0x48], rsi
    program.extend_from_slice(&[0xFC]); // cld
    program.extend_from_slice(&[0x48, 0xBE, 0x0D, 0x00, 0x02, 0x00, 0x00, 0x00, 0xAD, 0xDE]);
    program.extend_from_slice(forms[4]); // 67 lodsb at truncated RSI
    snap(&mut program, 0x50);
    program.extend_from_slice(&[0x48, 0x89, 0x73, 0x58]); // mov [rbx+0x58], rsi
    program.push(0xF4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        randomize(machine, &mut Rng::new(0x10d5));
    };
    let (relaxed, tso) = Case::new("lods forms", 0x10d5, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        // Exactly the final HLT steps; every LODS retired in generated code.
        assert_eq!(
            outcome.stats.general_steps, 1,
            "general steps: {:?}",
            outcome.stats
        );
    }
}

/// SHUFPS/SHUFPD and the UNPCKPS/PD + UNPCKHPS/PD families (legacy 128-bit and VEX
/// 128/256-bit) retire in generated code.
#[test]
fn vex_shuffle_unpack_forms_match_the_general_step() {
    let legacy: [&[u8]; 3] = [
        &[0x0F, 0xC6, 0x1B, 0x93], // shufps xmm3, xmm1, [rbx], 0x93
        &[0x0F, 0x14, 0xE1],       // unpcklps xmm4, xmm1
        &[0x66, 0x0F, 0x15, 0x2B], // unpckhpd xmm5, [rbx]
    ];
    for bytes in legacy {
        let instructions = decode_all(CODE, bytes).expect("the shuffle form decodes");
        assert!(
            super::jit::admitted(&instructions[0], super::CodeMode::Supervisor),
            "{bytes:x?} admitted"
        );
    }
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RBX, DATA);
    asm.mov_imm(RAX, 0x1122_3344_5566_7788);
    asm.op(&[], 8, &[0x89], RAX, Rm::M(RBX, 0), &[]);
    asm.op(&[], 8, &[0x89], RAX, Rm::M(RBX, 16), &[]);
    for bytes in legacy {
        asm.raw(bytes);
    }
    asm.enc_vex(&[], false, 0xC6, 6, 1, Rm::R(2), &[0x93]); // vshufps xmm6, xmm1, xmm2, 0x93
    asm.enc_vex(&[], true, 0xC6, 7, 1, Rm::M(RBX, 0), &[0xE4]); // vshufps ymm7, ymm1, [rbx], 0xE4
    asm.enc_vex(&[], true, 0x14, 8, 1, Rm::R(2), &[]); // vunpcklps ymm8, ymm1, ymm2
    asm.enc_vex(&[0x66], false, 0x15, 9, 2, Rm::R(1), &[]); // vunpckhpd xmm9, xmm2, xmm1
    asm.enc_vex(&[0x66], false, 0xC6, 10, 1, Rm::M(RBX, 0), &[0x01]); // vshufpd xmm10, xmm1, [rbx], 1
    asm.enc_vex(&[], true, 0x15, 11, 1, Rm::R(2), &[]); // vunpckhps ymm11, ymm1, ymm2
    asm.enc_vex(&[0x66], true, 0xC6, 12, 1, Rm::R(2), &[0x03]); // vshufpd ymm12, ymm1, ymm2, 3
    asm.enc_vex(&[0x66], true, 0x14, 13, 2, Rm::R(1), &[]); // vunpcklpd ymm13, ymm2, ymm1
    asm.raw(&[0x66, 0x0F, 0x14, 0xE1]); // unpcklpd xmm4, xmm1
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        randomize(machine, &mut Rng::new(0x59));
        machine.sse(0x59);
    };
    let (relaxed, tso) = Case::new("vex shuffle/unpack forms", 0x59, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert!(
            outcome.stats.general_steps <= 1,
            "general steps: {:?}",
            outcome.stats
        );
    }
}

/// Oracle for the VEX SHUFPD lane immediates (Intel SDM Vol. 2B "VSHUFPD"): the low lane
/// selects by imm8[1:0], the upper lane by imm8[3:2]. The differential compare alone cannot
/// catch a shared misreading, so the expected qwords are asserted directly.
#[test]
fn vshufpd_256_lane_immediates_match_intel_oracle() {
    let a: [u64; 4] = [0xA0, 0xA1, 0xA2, 0xA3];
    let b: [u64; 4] = [0xB0, 0xB1, 0xB2, 0xB3];
    for imm in [0x3u8, 0x9, 0x4, 0xC, 0x0, 0xF] {
        let mut asm = Asm::new(CODE);
        asm.enc_vex(&[0x66], true, 0xC6, 12, 1, Rm::R(2), &[imm]); // vshufpd ymm12, ymm1, ymm2, imm
        let code = asm.bytes;
        let placed = code.clone();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            let fp = machine.fp.as_mut().unwrap();
            for i in 0..2 {
                fp.sse.xmm[1][i * 8..i * 8 + 8].copy_from_slice(&a[i].to_le_bytes());
                fp.sse.ymm_hi[1][i * 8..i * 8 + 8].copy_from_slice(&a[2 + i].to_le_bytes());
                fp.sse.xmm[2][i * 8..i * 8 + 8].copy_from_slice(&b[i].to_le_bytes());
                fp.sse.ymm_hi[2][i * 8..i * 8 + 8].copy_from_slice(&b[2 + i].to_le_bytes());
            }
        };
        let quad = |words: [u64; 2]| -> [u8; 16] {
            let mut out = [0u8; 16];
            out[..8].copy_from_slice(&words[0].to_le_bytes());
            out[8..].copy_from_slice(&words[1].to_le_bytes());
            out
        };
        let expected_lo = quad([a[usize::from(imm & 1)], b[usize::from((imm >> 1) & 1)]]);
        let expected_hi = quad([
            a[2 + usize::from((imm >> 2) & 1)],
            b[2 + usize::from((imm >> 3) & 1)],
        ]);
        let (relaxed, tso) = Case::new("vshufpd oracle", u64::from(imm), &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check_both_orders();
        for out in [&relaxed, &tso] {
            assert_eq!(out.stats.retired, 1, "imm {imm:#x}: {:?}", out.stats);
            let fp = out.turbo.fp.as_ref().unwrap();
            assert_eq!(&fp.sse.xmm[12], &expected_lo, "imm {imm:#x} low lane");
            assert_eq!(&fp.sse.ymm_hi[12], &expected_hi, "imm {imm:#x} upper lane");
        }
    }
}

/// Oracle for the VEX shift-by-register count and unaligned VEX memory operands:
/// VPSLLD takes ONE count vector (the low XMM) for both lanes, and VADDPS reads its
/// memory operand unaligned (the turbo template exits before it and the general step
/// executes it — the values must still be exact).
#[test]
fn vex_shift_count_and_unaligned_mem_oracle() {
    // VPSLLD ymm0, ymm1, xmm2 with count qwords [1, 2]: every dword doubles once.
    let mut asm = Asm::new(CODE);
    asm.enc_vex(&[0x66], true, 0xF2, 0, 1, Rm::R(2), &[]);
    let code = asm.bytes;
    let placed = code.clone();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.xmm[1] = [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0];
        fp.sse.ymm_hi[1] = [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0];
        fp.sse.xmm[2][..8].copy_from_slice(&1u64.to_le_bytes());
        fp.sse.xmm[2][8..].copy_from_slice(&2u64.to_le_bytes());
    };
    let out = Case::new("vpslld count oracle", 0x5eed, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
    let fp = out.turbo.fp.as_ref().unwrap();
    let dwords = |lane: &[u8; 16]| -> [u32; 4] {
        std::array::from_fn(|i| u32::from_le_bytes(lane[i * 4..i * 4 + 4].try_into().unwrap()))
    };
    assert_eq!(dwords(&fp.sse.xmm[0]), [2, 2, 2, 2]);
    assert_eq!(dwords(&fp.sse.ymm_hi[0]), [2, 2, 2, 2]);

    // VADDPS ymm0, ymm1, [rax] at rax = DATA+1 (unaligned): sums are exact.
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RAX, DATA + 1);
    asm.enc_vex(&[], true, 0x58, 0, 1, Rm::M(RAX, 0), &[]);
    asm.hlt();
    let program = asm.bytes;
    let mut mem = [0u8; 32];
    for (i, v) in [10.0f32, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0]
        .iter()
        .enumerate()
    {
        mem[i * 4..i * 4 + 4].copy_from_slice(&v.to_bits().to_le_bytes());
    }
    let placed = program.clone();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.code(DATA + 1, &mem);
        randomize(machine, &mut Rng::new(0x5e));
        machine.sse(0x5e);
        let fp = machine.fp.as_mut().unwrap();
        let f32x4 = |vals: [f32; 4]| -> [u8; 16] {
            let mut out = [0u8; 16];
            for (i, v) in vals.iter().enumerate() {
                out[i * 4..i * 4 + 4].copy_from_slice(&v.to_bits().to_le_bytes());
            }
            out
        };
        fp.sse.xmm[1] = f32x4([1.0, 2.0, 3.0, 4.0]);
        fp.sse.ymm_hi[1] = f32x4([5.0, 6.0, 7.0, 8.0]);
    };
    let (relaxed, tso) = Case::new("vaddps unaligned oracle", 0x5e, &prepare)
        .program(&program)
        .check_both_orders();
    let expected_lo = [11.0f32, 22.0, 33.0, 44.0];
    let expected_hi = [55.0f32, 66.0, 77.0, 88.0];
    for out in [&relaxed, &tso] {
        let fp = out.turbo.fp.as_ref().unwrap();
        for (lane, expected) in [
            (&fp.sse.xmm[0], expected_lo),
            (&fp.sse.ymm_hi[0], expected_hi),
        ] {
            for i in 0..4 {
                assert_eq!(
                    f32::from_bits(u32::from_le_bytes(
                        lane[i * 4..i * 4 + 4].try_into().unwrap()
                    )),
                    expected[i]
                );
            }
        }
    }

    // dst == count register: the count is captured before the low-lane store, so the
    // upper lane still shifts by the original count (1), not by the stored result.
    let mut asm = Asm::new(CODE);
    asm.enc_vex(&[0x66], true, 0xF2, 2, 1, Rm::R(2), &[]); // vpslld ymm2, ymm1, xmm2
    let code = asm.bytes;
    let placed = code.clone();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.xmm[1] = [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0];
        fp.sse.ymm_hi[1] = [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0];
        fp.sse.xmm[2][..8].copy_from_slice(&1u64.to_le_bytes());
        fp.sse.xmm[2][8..].copy_from_slice(&2u64.to_le_bytes());
    };
    let out = Case::new("vpslld count alias oracle", 0x5eed, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
    let fp = out.turbo.fp.as_ref().unwrap();
    let dwords = |lane: &[u8; 16]| -> [u32; 4] {
        std::array::from_fn(|i| u32::from_le_bytes(lane[i * 4..i * 4 + 4].try_into().unwrap()))
    };
    assert_eq!(dwords(&fp.sse.xmm[2]), [2, 2, 2, 2]);
    assert_eq!(dwords(&fp.sse.ymm_hi[2]), [2, 2, 2, 2]);
}

/// REG-PIN stage 10: the plan admits exactly the byte port forms of the general step
/// (`EC`, `EE`, `E4 ib`, `E6 ib`) at CPL0 and refuses them at CPL3, where the class is
/// `Privileged` (the general step keeps the IOPL and the CPL3 #GP of every port form).
#[test]
fn byte_port_the_plan_admits_the_byte_forms_at_cpl0_only() {
    let forms: [&[u8]; 4] = [&[0xec], &[0xee], &[0xe4, 0x30], &[0xe6, 0x30]];
    for bytes in forms {
        let instructions = decode_all(CODE, bytes).expect("the byte port forms decode");
        assert!(
            super::jit::admitted(&instructions[0], super::CodeMode::Supervisor),
            "{bytes:x?}"
        );
        assert!(
            !super::jit::admitted(&instructions[0], super::CodeMode::User),
            "{bytes:x?} at CPL3"
        );
    }
    // The decoder refuses every other form (the word `IN`/`OUT`, any prefix on the byte one),
    // so nothing else reaches the plan: those stay the general step's without a block ending.
    for bytes in [
        &[0x66, 0xec][..],
        &[0x66, 0xee][..],
        &[0x66, 0xe4, 0x30][..],
        &[0x2e, 0xec][..],
    ] {
        assert!(decode_all(CODE, bytes).is_err(), "{bytes:x?}");
    }
}

/// REG-PIN stage 10: the four byte port forms through `port_helper` against the general step:
/// the device at `PORT_TEST` (16 ports) is read and written, AL keeps RAX[63:8], no flag
/// changes, and a read of an unbound port ends the call with the general step's refusal.
#[test]
fn byte_port_forms_match_the_general_step() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDX, u64::from(PORT_TEST));
    asm.raw(&[0xEC]); // in al, dx
    asm.mov_imm(RAX, 0x1234_5678_9ABC_DEFF);
    asm.raw(&[0xE4, PORT_TEST as u8 + 1]); // in al, 0x31
    asm.mov_imm(RAX, 0xA5);
    asm.raw(&[0xE6, PORT_TEST as u8]); // out 0x30, al
    asm.mov_imm(RAX, 0x5A);
    asm.raw(&[0xEE]); // out dx, al
    asm.raw(&[0xEC]); // in al, dx
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| machine.code(CODE, &program);
    let outcome = Case::new("byte port forms", 41, &prepare)
        .program(&program)
        .pio()
        .calls(1)
        .check();
    // The device took both writes; the last read returned the value of the `OUT DX, AL`.
    // The device offsets are relative to the port range: 0 for `0x30`, 1 for `0x31`. Both
    // `OUT`s stored their byte and the last `IN` read back the value of `OUT DX, AL`.
    let log = outcome.turbo.mmio.lock().unwrap().log.clone();
    assert_eq!(
        log.iter()
            .map(|(write, offset, len, value)| (*write, *offset, *len, *value))
            .collect::<Vec<_>>(),
        vec![
            (false, 0, 1, 0),
            (false, 1, 1, 0x3B),
            (true, 0, 1, 0xA5),
            (true, 0, 1, 0x5A),
            (false, 0, 1, 0x5A),
        ],
        "{}",
        outcome.report.exit
    );
    assert_eq!(
        outcome.state.gpr[usize::from(RAX)] & 0xff,
        0x5A,
        "{}",
        outcome.report.exit
    );

    // A read of a port no device serves ends the call as the general step's failed access: the
    // differential check compares the report and the state of both sides (the instruction did
    // not retire and AL keeps its value).
    let mut refused = Asm::new(CODE);
    refused.mov_imm(RDX, 0x3f8);
    refused.raw(&[0xEC]); // in al, dx
    refused.hlt();
    let program = refused.bytes;
    let prepare = |machine: &mut Machine| machine.code(CODE, &program);
    let outcome = Case::new("byte port read of an unbound port", 42, &prepare)
        .program(&program)
        .pio()
        .calls(1)
        .check();
    assert!(
        outcome.report.exit.contains("PortIo"),
        "{}",
        outcome.report.exit
    );
    // The instruction did not retire: RIP is on the `IN`, the byte before the `HLT`.
    assert_eq!(outcome.state.rip, CODE + program.len() as u64 - 2);
}

/// REG-PIN stage 5: REPE SCAS through `scas_helper` (every width, 64- and 32-bit addresses, a
/// match at the first element, a scan to the count and over the iteration limit).
#[test]
fn repe_scas_matches_the_general_step() {
    check_templates(&["scas"], 6);
    runs_to_the_final_hlt("scas");
}

/// REPNE CMPS at 32-bit addresses (`67` spellings) through `cmps_helper`'s address32 form:
/// the byte form stops at the first equal pair (forward), the dword form runs to the count,
/// and DF = 1 steps both indices down with 32-bit wrap.
#[test]
fn repne_cmps_addr32_matches_the_general_step() {
    let (src, dst) = (DATA + 0x100, DATA + 0x200);
    // Byte form, forward: "abca!" against "xyza?" — the equal pair at index 3 stops the
    // scan with RCX = 1 and ZF = 1.
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, src);
    asm.mov_imm(RDI, dst);
    asm.mov_imm(RCX, 5);
    asm.raw(&[0xF2, 0x67, 0xA6]); // repne cmpsb (addr32)
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        put(&machine.bus, src, b"abca!");
        put(&machine.bus, dst, b"xyza?");
    };
    let out = Case::new("repne cmpsb addr32", 71, &prepare)
        .program(&program)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        out.stats.general_steps, 1,
        "only the HLT is a general step: {:?}",
        out.stats
    );
    assert_eq!(
        out.state.gpr[usize::from(RCX)],
        1,
        "{:#x}",
        out.state.rflags
    );
    assert_eq!(out.state.gpr[usize::from(RSI)], src + 4);
    assert_eq!(out.state.gpr[usize::from(RDI)], dst + 4);
    assert_ne!(out.state.rflags & ZF, 0, "ZF set: {:#x}", out.state.rflags);

    // Dword form, forward: [1, 2] against [9, 3] — unequal at the end, RCX = 0, ZF = 0.
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, src);
    asm.mov_imm(RDI, dst);
    asm.mov_imm(RCX, 2);
    asm.raw(&[0xF2, 0x67, 0xA7]); // repne cmpsd (addr32)
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        put(&machine.bus, src, &1u32.to_le_bytes());
        put(&machine.bus, src + 4, &2u32.to_le_bytes());
        put(&machine.bus, dst, &9u32.to_le_bytes());
        put(&machine.bus, dst + 4, &3u32.to_le_bytes());
    };
    let out = Case::new("repne cmpsd addr32", 72, &prepare)
        .program(&program)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        out.stats.general_steps, 1,
        "only the HLT is a general step: {:?}",
        out.stats
    );
    assert_eq!(out.state.gpr[usize::from(RCX)], 0);
    assert_eq!(out.state.gpr[usize::from(RSI)], src + 8);
    assert_eq!(
        out.state.rflags & ZF,
        0,
        "ZF clear: {:#x}",
        out.state.rflags
    );

    // Byte form, backward from the last bytes: "!" against "?" differs, then the equal
    // pair stops the scan after two elements.
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, src + 4);
    asm.mov_imm(RDI, dst + 4);
    asm.mov_imm(RCX, 5);
    asm.raw(&[0xFD]); // std
    asm.raw(&[0xF2, 0x67, 0xA6]); // repne cmpsb (addr32)
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        put(&machine.bus, src, b"abca!");
        put(&machine.bus, dst, b"xyza?");
    };
    let out = Case::new("repne cmpsb addr32 df1", 73, &prepare)
        .program(&program)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        out.stats.general_steps, 1,
        "only the HLT is a general step: {:?}",
        out.stats
    );
    assert_eq!(out.state.gpr[usize::from(RCX)], 3);
    assert_eq!(out.state.gpr[usize::from(RSI)], src + 2);
    assert_eq!(out.state.gpr[usize::from(RDI)], dst + 2);
    assert_ne!(out.state.rflags & ZF, 0, "ZF set: {:#x}", out.state.rflags);
}

/// REG-PIN stage 5: a scan whose next element is outside RAM after a comparison leaves the
/// instruction to the general step, as for REPE CMPS: the `#PF` of the replay is delivered at the
/// element after the last equal one (the instruction not retired, RIP at the scan).
#[test]
fn repe_scas_after_a_refused_element_continues_in_the_general_step() {
    let start = DATA + DATA_PAGES * 0x1000 - 8;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, start);
    asm.mov_imm(RCX, 4);
    asm.mov_imm(RAX, 0);
    let at = CODE + asm.bytes.len() as u64;
    asm.raw(&[0xF3, 0x48, 0xAF]); // repe scasq
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        put(&machine.bus, start, &[0u8; 8]);
        machine.state.rflags = 2 | CF | PF;
    };
    let outcome = Case::new("repe scasq into an unmapped page", 61, &prepare)
        .program(&program)
        .calls(1)
        .check();
    let state = &outcome.state;
    assert_eq!(state.rip, at, "{}", outcome.report.exit);
    assert_eq!(state.gpr[usize::from(RCX)], 3);
    assert_eq!(state.gpr[usize::from(RDI)], start + 8);
    assert_eq!(state.rflags & ZF, ZF);
    // The fault of the continuation, not a replay: the reference of the differential check
    // delivered the same fault with the same state.
    assert!(
        outcome.report.exit.starts_with("Run(Fault"),
        "{}",
        outcome.report.exit
    );
}

/// REG-PIN stage 6: PCMPISTRI with both operands in XMM registers (base registers through REX.R
/// and REX.B), the immediate over the aggregation (`imm8[3:2]`), the polarity (`imm8[5:4]`), the
/// mask/index output (`imm8[6]`) and the length unit (`imm8[0]`: byte or word).
fn pcmpistri(asm: &mut Asm, rng: &mut Rng, v: u64) {
    let (first, second) = (rng.below(16) as u8, rng.below(16) as u8);
    // Every aggregation (imm8[3:2]), polarity (imm8[5:4]), output (imm8[6]) and both length
    // units (imm8[0]: byte and word) at least once.
    let immediates: [u8; 16] = [
        0x00, 0x01, 0x04, 0x05, 0x08, 0x09, 0x0c, 0x0d, 0x10, 0x11, 0x20, 0x21, 0x30, 0x31, 0x40,
        0x41,
    ];
    let mut bytes = vec![0x66];
    let rex = 0x40 | if first >= 8 { 0x04 } else { 0 } | if second >= 8 { 0x01 } else { 0 };
    if rex != 0x40 {
        bytes.push(rex);
    }
    bytes.extend([0x0F, 0x3A, 0x63, 0xc0 | (first & 7) << 3 | (second & 7)]);
    bytes.push(immediates[(v % 16) as usize]);
    asm.raw(&bytes);
}

/// REPNE SCAS (S7-32 slice S forms) through `scas_helper` in generated code: every width, 64-
/// and 32-bit addresses, partial exits at the iteration limit; the DF = 1 variants
/// (`v / 8 % 2 == 1`) stay on the general step.
#[test]
fn repne_scas_matches_the_general_step() {
    let slow: Vec<String> = (0..48)
        .filter(|v| v / 8 % 2 == 1)
        .map(|v| format!("repne_scas {v}"))
        .collect();
    let slow: Vec<&str> = slow.iter().map(String::as_str).collect();
    check_templates_except(&["repne_scas"], 6, &slow);
    runs_to_the_final_hlt("repne_scas");
}

/// REP LODS through `rep_helper`'s LODS mode in generated code: every width, 64- and 32-bit
/// addresses, partial exits at the iteration limit; the DF = 1 variants (`v / 8 % 2 == 1`) stay
/// on the general step.
#[test]
fn rep_lods_matches_the_general_step() {
    let slow: Vec<String> = (0..48)
        .filter(|v| v / 8 % 2 == 1)
        .map(|v| format!("rep_lods {v}"))
        .collect();
    let slow: Vec<&str> = slow.iter().map(String::as_str).collect();
    check_templates_except(&["rep_lods"], 6, &slow);
    runs_to_the_final_hlt("rep_lods");
}

/// Every variant of `name` runs to its final HLT (the general step executes the form rather than
/// both runs stopping on it alike).
fn runs_to_the_final_hlt(name: &str) {
    let template = template(name);
    for variant in 0..template.variants {
        let program = template_program(template, variant, 7);
        let outcome = run_program(name, 7, CODE, &program, 100_000).unwrap();
        assert_eq!(outcome.report.exit, "Run(Halted)", "{name} {variant}");
    }
}

/// S7-32 slice S: LOOP, LOOPE, LOOPNE and JRCXZ (general step) around compiled bodies.
#[test]
fn loop_family_matches_the_general_step() {
    check_templates(&["loop_family"], 6);
    runs_to_the_final_hlt("loop_family");
}

/// S7-32 slice S: the PatchGuard decryption loop of ISSUE-713 (`xor [rdx+rcx*8+0xc0], rax;
/// ror rax, cl; btc rax, rax; loop`) in calls of k instructions, one engine across the calls:
/// every boundary of the loop body is a quantum end.
#[test]
fn s7_32_slice_s_a_quantum_split_inside_a_loop_changes_nothing() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDX, DATA);
    asm.mov_imm(RAX, 0xad1b_6ff5_bc2a_27db);
    asm.mov_imm(RCX, 40);
    asm.raw(&[
        0x48, 0x31, 0x84, 0xCA, 0xC0, 0x00, 0x00, 0x00, // xor [rdx+rcx*8+0xc0], rax
        0x48, 0xD3, 0xC8, // ror rax, cl
        0x48, 0x0F, 0xBB, 0xC0, // btc rax, rax
        0xE2, 0xEF, // loop -0x11
    ]);
    asm.hlt();
    let code = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
    };
    for budget in [1, 2, 3, 4, 5, 7] {
        let outcome = Case::new(format!("patchguard loop, budget {budget}"), 51, &prepare)
            .program(&code)
            .budget(budget)
            .calls(400)
            .between(&|_, _| {})
            .check();
        assert_eq!(
            outcome.state.activity,
            Some(CpuActivity::Halted),
            "{budget}: {}",
            outcome.report.exit
        );
        assert_eq!(outcome.state.gpr[RCX as usize], 0, "{budget}");
    }
}

/// S7-32: the SSE forms of the FP member (raw 16-byte moves, XMM moves, bitwise operations,
/// PADDD/PADDQ, PUNPCKLDQ/PUNPCKLQDQ, PSHUFD, MOVD/MOVQ into XMM).
#[test]
fn sse_forms_match_the_general_step() {
    check_templates(&["sse_mem", "sse_reg"], 6);
}

#[test]
fn psra_immediate_homed_matches_general_step() {
    for &(bits, opcode) in &[(16u32, 0x71u8), (32, 0x72)] {
        for count in [0u8, 1, 15, 16, 17, 31, 32, 33, 255] {
            for reg in [0u8, 8, 15] {
                let mut code = vec![0x66];
                if reg >= 8 {
                    code.push(0x41);
                }
                code.extend_from_slice(&[0x0f, opcode, 0xe0 | (reg & 7), count]);
                let decoded = decode_all(CODE, &code).unwrap()[0];
                assert!(matches!(
                    decoded.operation,
                    od_isa::long_decode::Operation::PsrawImmediateRegister { .. }
                        | od_isa::long_decode::Operation::PsradImmediateRegister { .. }
                ));
                for user in [false, true] {
                    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                        let prepare = |machine: &mut Machine| {
                            machine.code(CODE, &code);
                            machine.sse(47);
                            machine.fp_sse_declared = true;
                            let fp = machine.fp.as_mut().unwrap();
                            fp.sse.mxcsr = 0xffc5;
                            fp.sse.xmm[usize::from(reg)] = [
                                0x00, 0x80, 0xff, 0x7f, 0xff, 0xff, 0x01, 0x00, 0, 0, 0, 0x80,
                                0xfe, 0xff, 0xff, 0x7f,
                            ];
                        };
                        let mut case = Case::new("psra imm", 47, &prepare)
                            .program(&code)
                            .budget(1)
                            .calls(1)
                            .fresh()
                            .memory_order(order);
                        if user {
                            case = case.user();
                        }
                        let out = case.check();
                        assert_eq!(
                            out.retired, 1,
                            "bits={bits} count={count} reg={reg} user={user} {order:?}"
                        );
                        assert_eq!(
                            out.stats.retired, 1,
                            "bits={bits} count={count} reg={reg} user={user} {order:?}"
                        );
                        assert_eq!(out.turbo.fp.as_ref().unwrap().sse.mxcsr, 0xffc5);
                    }
                }
            }
        }
    }
}

#[test]
fn psra_immediate_dirty_home_and_gate_match_general_step() {
    // PADDD leaves xmm0 dirty; PSRAW consumes it and MOVAPS observes it.
    let code = [
        0x66, 0x0f, 0xfe, 0xc1, 0x66, 0x0f, 0x71, 0xe0, 0x10, 0x0f, 0x28, 0xd0,
    ];
    for user in [false, true] {
        for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.sse(49);
                machine.fp_sse_declared = true;
            };
            let mut case = Case::new("dirty psra", 49, &prepare)
                .program(&code)
                .budget(3)
                .calls(1)
                .fresh()
                .memory_order(order);
            if user {
                case = case.user();
            }
            let out = case.check();
            assert_eq!(out.retired, 3);
            assert_eq!(out.stats.retired, 3);
        }
    }
    for gate in ["ts", "em", "osfxsr"] {
        for count in [0, 1] {
            let code = [0x90, 0x66, 0x0f, 0x71, 0xe0, count, 0xf4];
            for user in [false, true] {
                for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, &code);
                        machine.sse(51);
                        machine.fp_sse_declared = true;
                        match gate {
                            "ts" => machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | 1 << 3),
                            "em" => machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | 1 << 2),
                            _ => machine.state.cr4 = machine.state.cr4.map(|cr4| cr4 & !CR4_OSFXSR),
                        }
                        if !user {
                            machine.idt();
                        }
                    };
                    let mut case = Case::new(gate, 51, &prepare)
                        .program(&code)
                        .fresh()
                        .memory_order(order);
                    if user {
                        case = case.user();
                    }
                    let out = case.check();
                    assert!(
                        out.report.delivered.0 > 0 || out.report.exit != "Run(Halted)",
                        "{gate} count={count} user={user} {order:?}: {:?}",
                        out.report
                    );
                }
            }
        }
    }
}

#[test]
fn paddd_narrow_register_vector_matches_general_step() {
    let cases: &[(&str, &[u8], usize, usize, u64)] = &[
        ("distinct", &[0x66, 0x0f, 0xfe, 0xc1], 0, 1, 1),
        ("alias", &[0x66, 0x0f, 0xfe, 0xc0], 0, 0, 1),
        ("high", &[0x66, 0x45, 0x0f, 0xfe, 0xc1], 8, 9, 1),
        (
            "dirty consumer",
            &[0x66, 0x0f, 0xfe, 0xc1, 0x66, 0x0f, 0xfe, 0xc0],
            0,
            1,
            2,
        ),
    ];
    for &(name, code, dst, src, count) in cases {
        let decoded = decode_all(CODE, code).unwrap();
        assert!(matches!(
            decoded[0].operation,
            od_isa::long_decode::Operation::PadddRegister { .. }
        ));
        for user in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, code);
                    machine.sse(23);
                    machine.fp_sse_declared = true;
                    let fp = machine.fp.as_mut().unwrap();
                    fp.sse.mxcsr = 0xffc5;
                    for (reg, values) in [
                        (dst, [u32::MAX, 0x7fff_ffff, 0x8000_0000, 1]),
                        (src, [1, 1, 0x8000_0000, u32::MAX]),
                    ] {
                        if dst == src && values[0] == 1 {
                            continue;
                        }
                        for (i, value) in values.into_iter().enumerate() {
                            fp.sse.xmm[reg][4 * i..4 * i + 4].copy_from_slice(&value.to_le_bytes());
                        }
                    }
                };
                let mut case = Case::new(name, 23, &prepare)
                    .program(code)
                    .budget(count)
                    .calls(1)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                assert_eq!(out.retired, count, "{name}, user={user}, {order:?}");
                assert_eq!(
                    out.stats.retired, count,
                    "{name}, user={user}, {order:?}: {:?}",
                    out.stats
                );
                assert_eq!(out.turbo.fp.as_ref().unwrap().sse.mxcsr, 0xffc5);
                let expected = match name {
                    "alias" => [0xffff_fffe, 0xffff_fffe, 0, 2],
                    "dirty consumer" => [0, 0, 0, 0],
                    _ => [0, 0x8000_0000, 0, 0],
                };
                let xmm = &out.turbo.fp.as_ref().unwrap().sse.xmm[dst];
                for (i, value) in expected.into_iter().enumerate() {
                    assert_eq!(
                        u32::from_le_bytes(xmm[4 * i..4 * i + 4].try_into().unwrap()),
                        value,
                        "{name} lane {i}"
                    );
                }
            }
        }
    }
}

#[test]
fn paddd_narrow_register_unavailable_sse_matches_general_step() {
    let code = [0x90, 0x66, 0x0f, 0xfe, 0xc1, 0xf4];
    for gate in ["ts", "em", "osfxsr"] {
        for user in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(41);
                    machine.fp_sse_declared = true;
                    match gate {
                        "ts" => machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | 1 << 3),
                        "em" => machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | 1 << 2),
                        _ => machine.state.cr4 = machine.state.cr4.map(|cr4| cr4 & !CR4_OSFXSR),
                    }
                    if !user {
                        machine.idt();
                    }
                };
                let mut case = Case::new(gate, 41, &prepare)
                    .program(&code)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                assert!(
                    out.report.delivered.0 > 0 || out.report.exit != "Run(Halted)",
                    "{gate}, user={user}, {order:?}: {:?}",
                    out.report
                );
            }
        }
    }
}

#[test]
fn phaddd_xmm_register_matches_general_step() {
    let memory = decode_all(CODE, &[0x66, 0x0f, 0x38, 0x02, 0x08]).unwrap()[0];
    assert!(!super::jit::admitted(&memory, super::CodeMode::User));
    let cases: &[(&str, &[u8], usize, usize, u64)] = &[
        ("distinct", &[0x66, 0x0f, 0x38, 0x02, 0xc1], 0, 1, 1),
        ("alias", &[0x66, 0x0f, 0x38, 0x02, 0xc0], 0, 0, 1),
        ("high", &[0x66, 0x45, 0x0f, 0x38, 0x02, 0xc1], 8, 9, 1),
        // PADDD first leaves a dirty XMM home for the following alias operation.
        (
            "dirty alias",
            &[0x66, 0x0f, 0xfe, 0xc1, 0x66, 0x0f, 0x38, 0x02, 0xc0],
            0,
            1,
            2,
        ),
    ];
    for &(name, code, dst, src, count) in cases {
        let decoded = decode_all(CODE, code).unwrap();
        assert!(matches!(
            decoded.last().unwrap().operation,
            od_isa::long_decode::Operation::Ssse3Int {
                kind: od_isa::long_decode::Ssse3IntKind::Phaddd,
                source: od_isa::long_decode::Sse3Source::Register(_),
                ..
            }
        ));
        for user in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, code);
                    machine.sse(23);
                    machine.fp_sse_declared = true;
                    let fp = machine.fp.as_mut().unwrap();
                    for (reg, values) in [
                        (dst, [u32::MAX, 1, 0x7fff_ffff, 1]),
                        (src, [0x8000_0000, 0x8000_0000, 100, u32::MAX]),
                    ] {
                        if reg == dst && src == dst && values[0] == 0x8000_0000 {
                            continue;
                        }
                        for (i, value) in values.into_iter().enumerate() {
                            fp.sse.xmm[reg][4 * i..4 * i + 4].copy_from_slice(&value.to_le_bytes());
                        }
                    }
                };
                let mut case = Case::new(name, 23, &prepare)
                    .program(code)
                    .budget(count)
                    .calls(1)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                assert_eq!(out.retired, count, "{name}, user={user}, {order:?}");
                assert_eq!(
                    out.stats.retired, count,
                    "{name}, user={user}, {order:?}: {:?}",
                    out.stats
                );
                let expected = match name {
                    "alias" => [0, 0x8000_0000, 0, 0x8000_0000],
                    "dirty alias" => [0, 0x8000_0063, 0, 0x8000_0063],
                    _ => [0, 0x8000_0000, 0, 99],
                };
                let xmm = &out.turbo.fp.as_ref().unwrap().sse.xmm[dst];
                for (i, expected) in expected.into_iter().enumerate() {
                    assert_eq!(
                        u32::from_le_bytes(xmm[i * 4..i * 4 + 4].try_into().unwrap()),
                        expected,
                        "{name} lane {i}"
                    );
                }
            }
        }
    }
}

/// The SSE floating-point ADD/MUL/SUB in every shape, register and memory source: the NEON path
/// when MXCSR is admitted, the general step otherwise, both compared by every run.
#[test]
fn sse_fp_arithmetic_matches_the_general_step() {
    // MULSD with the random XMM state (many tiny and denormal values) underflows in every run:
    // its underflow goes to the general step by design.
    check_templates_except(&["sse_fp"], 24, &["sse_fp 7"]);
    check_templates_at_order(
        &["sse_fp"],
        8,
        &["sse_fp 7"],
        false,
        super::MemoryOrder::Tso,
    );
}

#[test]
fn legacy_fp_arith_clear_scope_is_packed32_add_mul_sub_only() {
    for (prefix, opcode, expected) in [
        (&[][..], 0x58, 1),
        (&[][..], 0x59, 1),
        (&[][..], 0x5c, 1),
        (&[0x66][..], 0x58, 2),
        (&[0xf3][..], 0x58, 2),
        (&[0xf3][..], 0x59, 2),
        (&[0xf3][..], 0x5c, 2),
        (&[0xf3][..], 0x5e, 2),
        (&[][..], 0x5d, 2),
    ] {
        for memory in [false, true] {
            // Narrow DIVSS memory uses a distinct emitter, not legacy fp_arith.
            if memory && prefix == [0xf3] && opcode == 0x5e {
                continue;
            }
            let mut code = prefix.to_vec();
            code.extend_from_slice(&[0x0f, opcode]);
            if memory {
                code.extend_from_slice(&[0x05, 0, 0, 0, 0]);
                let n = code.len();
                code[n - 4..].copy_from_slice(
                    &((DATA_PTR as i64 - (CODE + n as u64) as i64) as i32).to_le_bytes(),
                );
            } else {
                code.push(0xc1);
            }
            code.push(0xf4);
            let mut machine = Machine::new(0xa74);
            machine.code(CODE, &code);
            machine.sse(29);
            machine.fp.as_mut().unwrap().sse.mxcsr = 0x1f80;
            put(&machine.bus, DATA_PTR, &[0; 16]);
            let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
            let _ = run_turbo(&mut machine, engine.get(), 1);
            let clear = od_jit::arm64::a64::msr_fpsr(31);
            let count = engine
                .get()
                .generated_words_for_test()
                .iter()
                .filter(|&&word| word == clear)
                .count();
            assert_eq!(
                count, expected,
                "prefix={prefix:?} opcode={opcode:#x} memory={memory}"
            );
        }
    }
}

#[test]
fn legacy_packed32_add_mul_denormal_lane_flags_match_general() {
    // Each exceptional pair is isolated in one lane; sticky PE must survive.
    let cases = [
        ("positive min", 1u32, 0x3f80_0000u32, true),
        ("negative min", 0x8000_0001, 0x3f80_0000, true),
        ("positive max", 0x007f_ffff, 0x3f80_0000, true),
        ("negative max", 0x807f_ffff, 0x3f80_0000, true),
        ("minimum normal", 0x0080_0000, 0x3f80_0000, false),
        ("positive zero", 0, 0x3f80_0000, false),
        ("negative zero", 0x8000_0000, 0x3f80_0000, false),
        ("same lane qnan", 1, 0x7fc0_1234, false),
        ("same lane snan", 1, 0x7f80_0001, false),
    ];
    for opcode in [0x58, 0x59] {
        for lane in 0..4 {
            for &(name, a, b, de) in &cases {
                for swap in [false, true] {
                    let code = [0x0f, opcode, 0xc1];
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, &code);
                        machine.sse(29);
                        machine.fp_sse_declared = true;
                        let fp = machine.fp.as_mut().unwrap();
                        fp.sse.mxcsr = 0x1fa0;
                        for i in 0..4 {
                            let (lhs, rhs) = if i == lane {
                                if swap { (b, a) } else { (a, b) }
                            } else {
                                (0x3f80_0000u32, 0x3f80_0000u32)
                            };
                            fp.sse.xmm[0][i * 4..i * 4 + 4].copy_from_slice(&lhs.to_le_bytes());
                            fp.sse.xmm[1][i * 4..i * 4 + 4].copy_from_slice(&rhs.to_le_bytes());
                        }
                    };
                    let out = Case::new(name, 29, &prepare)
                        .program(&code)
                        .budget(1)
                        .calls(1)
                        .fresh()
                        .check();
                    let mxcsr = out.turbo.fp.as_ref().unwrap().sse.mxcsr;
                    assert_eq!(
                        mxcsr & 2 != 0,
                        de,
                        "op={opcode:#x} lane={lane} swap={swap} {name}"
                    );
                    assert_ne!(mxcsr & 0x20, 0, "sticky PE must survive");
                }
            }
        }
    }
    // A NaN in lane 0 must not suppress a denormal in lane 3.
    for opcode in [0x58, 0x59] {
        let code = [0x0f, opcode, 0xc1];
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(29);
            machine.fp_sse_declared = true;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            fp.sse.xmm[0] = [0; 16];
            fp.sse.xmm[1] = [0; 16];
            fp.sse.xmm[0][..4].copy_from_slice(&0x7fc0_1234u32.to_le_bytes());
            fp.sse.xmm[0][12..16].copy_from_slice(&1u32.to_le_bytes());
            fp.sse.xmm[1][12..16].copy_from_slice(&0x3f80_0000u32.to_le_bytes());
        };
        let out = Case::new("different lane", 29, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_ne!(out.turbo.fp.as_ref().unwrap().sse.mxcsr & 2, 0);
    }
}

#[test]
fn legacy_packed32_add_mul_preserves_live_flags() {
    for opcode in [0x58, 0x59] {
        for operand in [0x3f80_0000u32, 1] {
            for equal in [false, true] {
                // CMP sets ZF either way, SSE preserves it, SETZ consumes it.
                let code = [0x48, 0x39, 0xd8, 0x0f, opcode, 0xc1, 0x0f, 0x94, 0xc2];
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(29);
                    machine.fp_sse_declared = true;
                    machine.state.gpr[RAX as usize] = 1;
                    machine.state.gpr[RBX as usize] = if equal { 1 } else { 2 };
                    let fp = machine.fp.as_mut().unwrap();
                    fp.sse.mxcsr = 0x1f80;
                    fp.sse.xmm[0] = operand.to_le_bytes().repeat(4).try_into().unwrap();
                    fp.sse.xmm[1] = 0x3f80_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
                };
                let out = Case::new("live flags", 29, &prepare)
                    .program(&code)
                    .budget(3)
                    .calls(1)
                    .fresh()
                    .check();
                assert_eq!(out.stats.retired, 3);
                assert_eq!(out.turbo.state.gpr[RDX as usize] & 0xff, u64::from(equal));
            }
        }
    }
}

#[test]
fn legacy_packed32_add_mul_dirty_home_and_memory_fault_match_general() {
    for opcode in [0x58, 0x59] {
        for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
            // MOVAPS makes XMM0 dirty before the aliased arithmetic consumes it.
            let code = [0x0f, 0x28, 0xc1, 0x0f, opcode, 0xc0];
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.sse(19);
                machine.fp_sse_declared = true;
                let fp = machine.fp.as_mut().unwrap();
                fp.sse.mxcsr = 0x1f80;
                fp.sse.xmm[1] = 1.0f32.to_bits().to_le_bytes().repeat(4).try_into().unwrap();
                fp.sse.ymm_hi[0] = [0xa5; 16];
            };
            let out = Case::new("legacy dirty alias", 19, &prepare)
                .program(&code)
                .budget(2)
                .calls(1)
                .fresh()
                .memory_order(order)
                .check();
            assert_eq!(out.stats.retired, 2);
            assert_eq!(out.stats.general_steps, 0);
            for (name, address) in [("unmapped", UNMAPPED), ("unaligned", DATA_PTR + 1)] {
                let mut code = [0x90, 0x0f, opcode, 0x05, 0, 0, 0, 0, 0xf4];
                code[4..8]
                    .copy_from_slice(&((address as i64 - (CODE + 8) as i64) as i32).to_le_bytes());
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(19);
                    machine.fp_sse_declared = true;
                    machine.idt();
                };
                let out = Case::new(name, 19, &prepare)
                    .program(&code)
                    .fresh()
                    .memory_order(order)
                    .check();
                assert!(
                    if name == "unaligned" {
                        out.report.delivered.2 > 0 && out.report.delivered.1 == 0
                    } else {
                        out.report.delivered.1 > 0 && out.report.delivered.2 == 0
                    },
                    "{name} {order:?}: {:?}",
                    out.report
                );
                assert_generated(&out, name);
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn legacy_single32_arith_preserves_seeded_host_fpsr() {
    use std::arch::asm;
    struct Restore(u64, u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) self.0, in(reg) self.1, options(nostack));
            }
        }
    }
    let (old_fpcr, old_fpsr): (u64, u64);
    unsafe {
        asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) old_fpcr, out(reg) old_fpsr, options(nostack));
    }
    let _restore = Restore(old_fpcr, old_fpsr);
    let values = [
        (0x3f80_0000u32, 0x4000_0000u32),
        (0x3f80_0000, 0x3380_0000),
        (0x7f7f_ffff, 0x7f7f_ffff),
        (0x0080_0000, 0x0080_0000),
        (1, 0x3f80_0000),
        (0x8000_0000, 0),
        (0x7f80_0000, 0xff80_0000),
        (0x7fc0_1234, 0x7f80_0001),
        (0xff80_0000, 0x7f80_0000),
        (0x3f80_0000, 0x3f80_0000),
    ];
    let (mut commit, mut replay) = (false, false);
    for (prefix, opcode) in [
        (&[][..], 0x58),
        (&[][..], 0x59),
        (&[][..], 0x5c),
        (&[0xf3][..], 0x58),
        (&[0xf3][..], 0x59),
        (&[0xf3][..], 0x5c),
    ] {
        let scalar = !prefix.is_empty();
        for rounding in 0..4u32 {
            for (index, &(lhs, rhs)) in values.iter().enumerate() {
                for memory in [false, true] {
                    for seeded in [0u64, (1u64 << 27) | 0x9f] {
                        let mut code = prefix.to_vec();
                        if memory {
                            code.extend_from_slice(&[0x0f, opcode, 0x05, 0, 0, 0, 0]);
                        } else {
                            code.extend_from_slice(&[
                                0x0f,
                                opcode,
                                if index == 0 { 0xc0 } else { 0xc1 },
                            ]);
                        }
                        if memory {
                            let disp = (DATA_PTR as i64 - (CODE + code.len() as u64) as i64) as i32;
                            let n = code.len();
                            code[n - 4..].copy_from_slice(&disp.to_le_bytes());
                        }
                        let prepare = |machine: &mut Machine| {
                            machine.code(CODE, &code);
                            machine.sse(29);
                            machine.fp_sse_declared = true;
                            let fp = machine.fp.as_mut().unwrap();
                            fp.sse.mxcsr = 0x1f80 | (rounding << 13) | 0x21;
                            fp.sse.ymm_hi[0] = [0x5a; 16];
                            let mut source = [0u8; 16];
                            for lane in 0..4 {
                                let a = if lane == if scalar { 0 } else { 3 } {
                                    lhs
                                } else if scalar {
                                    0x7f80_0001
                                } else {
                                    0x3f80_0000
                                };
                                let b = if lane == if scalar { 0 } else { 3 } {
                                    rhs
                                } else if scalar {
                                    1
                                } else {
                                    0x4000_0000
                                };
                                fp.sse.xmm[0][lane * 4..lane * 4 + 4]
                                    .copy_from_slice(&a.to_le_bytes());
                                source[lane * 4..lane * 4 + 4].copy_from_slice(&b.to_le_bytes());
                            }
                            fp.sse.xmm[1] = source;
                            put(&machine.bus, DATA_PTR, &source);
                        };
                        let fpcr = 1u64 << 22;
                        unsafe {
                            asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) fpcr, in(reg) seeded, options(nostack));
                        }
                        let (before_fpcr, before_fpsr): (u64, u64);
                        unsafe {
                            asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) before_fpcr, out(reg) before_fpsr, options(nostack));
                        }
                        let out = Case::new("legacy FPSR", 0xa73, &prepare)
                            .program(&code)
                            .budget(1)
                            .calls(1)
                            .fresh()
                            .memory_order(if memory {
                                super::MemoryOrder::Tso
                            } else {
                                super::MemoryOrder::Relaxed
                            })
                            .check();
                        let (after_fpcr, after_fpsr): (u64, u64);
                        unsafe {
                            asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) after_fpcr, out(reg) after_fpsr, options(nostack));
                        }
                        assert_eq!(
                            (after_fpcr, after_fpsr),
                            (before_fpcr, before_fpsr),
                            "op={opcode:#x} rc={rounding} case={index} mem={memory}"
                        );
                        commit |= out.stats.retired == 1;
                        replay |= out.stats.retired == 0;
                    }
                }
            }
        }
    }
    assert!(commit && replay);
}

/// NaN and denormal operands of the SSE floating-point arithmetic on fixed operands: NaN
/// propagation (payload, quieting, priority), the denormal-operand flag and its per-lane
/// suppression by a NaN. Every case compares the whole FP state of both paths; `in_code` says
/// whether the NEON path is expected to commit it.
#[test]
fn sse_fp_nan_and_denormal_operands_match_the_general_step() {
    // addps xmm0, xmm1
    let code = [0x0f, 0x58, 0xc1];
    let qnan1 = 0x7fc0_0001u32;
    let qnan2 = 0x7fc0_0002;
    let snan1 = 0x7f80_0001;
    let snan2 = 0x7f80_0002;
    let one = 0x3f80_0000;
    let denorm = 0x0000_0001;
    let inf = 0x7f80_0000;
    let neg_inf = 0xff80_0000;
    let zero = 0;
    let cases: &[(&str, [u32; 4], [u32; 4], bool)] = &[
        ("qnan + qnan", [qnan1; 4], [qnan2; 4], true),
        ("qnan + one", [qnan1; 4], [one; 4], true),
        ("one + qnan", [one; 4], [qnan1; 4], true),
        ("snan + qnan", [snan1; 4], [qnan2; 4], false),
        ("qnan + snan", [qnan1; 4], [snan2; 4], false),
        ("snan + snan", [snan1; 4], [snan2; 4], false),
        ("denormal + one", [denorm; 4], [one; 4], true),
        ("one + denormal", [one; 4], [denorm; 4], true),
        ("denormal + denormal", [denorm; 4], [denorm; 4], true),
        ("denormal + qnan", [denorm; 4], [qnan1; 4], true),
        // Lane 3 alone has a denormal operand that is not suppressed by a NaN of its lane.
        (
            "mixed lanes",
            [qnan1, denorm, one, denorm],
            [denorm, qnan2, one, one],
            true,
        ),
        ("inf + -inf", [inf; 4], [neg_inf; 4], false),
        ("zero + inf", [zero; 4], [inf; 4], true),
    ];
    for &(name, dest, src, in_code) in cases {
        let words = |words: [u32; 4]| {
            let mut bytes = [0u8; 16];
            for (lane, word) in words.iter().enumerate() {
                bytes[4 * lane..4 * lane + 4].copy_from_slice(&word.to_le_bytes());
            }
            bytes
        };
        let (dest, src) = (words(dest), words(src));
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(29);
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.xmm[0] = dest;
            fp.sse.xmm[1] = src;
        };
        let out = Case::new(name, 11, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 1, "{name}");
        assert_eq!(
            out.stats.retired,
            u64::from(in_code),
            "{name}: {:?}",
            out.stats
        );
    }
}

/// The MXCSR admission of the SSE floating-point arithmetic (`addps xmm0, xmm1`): every rounding
/// mode runs in generated code, while FTZ, DAZ and an unmasked exception leave to the general
/// step; both paths agree on the FP state (the case compares them).
#[test]
fn sse_fp_mxcsr_gate_matches_the_general_step() {
    // addps xmm0, xmm1: 1.0 + 1/3, inexact, no other exception.
    let code = [0x0f, 0x58, 0xc1];
    let cases: &[(&str, u32, bool)] = &[
        ("default", 0x1f80, true),
        ("round down", 0x3f80, true),
        ("round up", 0x5f80, true),
        ("round zero", 0x7f80, true),
        ("ftz", 0x9f80, false),
        ("daz", 0x1fc0, false),
        ("unmasked pe", 0x1f00, false),
        ("unmasked ie", 0x1e80, false),
    ];
    for &(name, mxcsr, in_code) in cases {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            let fp = machine.fp.get_or_insert_with(GuestFpState::initial);
            fp.sse.mxcsr = mxcsr;
            fp.sse.xmm[0] = [0; 16];
            fp.sse.xmm[0][..8].copy_from_slice(&[0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x00]);
            fp.sse.xmm[1] = [0; 16];
            fp.sse.xmm[1][..8].copy_from_slice(&[0xab, 0xaa, 0xaa, 0x3e, 0x00, 0x00, 0x00, 0x00]);
            machine.state.cr4 = machine.state.cr4.map(|cr4| cr4 | CR4_OSFXSR);
        };
        let out = Case::new(name, 9, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 1, "{name}");
        assert_eq!(
            out.stats.retired,
            u64::from(in_code),
            "{name}: {:?}",
            out.stats
        );
    }
}

#[test]
fn narrow_mulsd_memory_matches_general_step() {
    // MULSD XMM0, [RIP+disp32]: the profiled narrow form, deliberately unaligned.
    let mut code = [0xf2, 0x0f, 0x59, 0x05, 0, 0, 0, 0];
    let displacement = (DATA_PTR + 1) as i64 - (CODE + code.len() as u64) as i64;
    code[4..].copy_from_slice(&(displacement as i32).to_le_bytes());
    let instruction = decode_all(CODE, &code).unwrap()[0];
    assert!(matches!(
        instruction.operation,
        od_isa::long_decode::Operation::MulsdMemory { .. }
    ));
    for segment in [
        od_isa::long_decode::MemorySegment::Fs,
        od_isa::long_decode::MemorySegment::Gs,
    ] {
        let mut segmented = instruction;
        if let od_isa::long_decode::Operation::MulsdMemory { ref mut source, .. } =
            segmented.operation
        {
            source.segment = segment;
        }
        assert!(!super::jit::admitted(&segmented, super::CodeMode::User));
    }
    for (name, mxcsr, lhs, rhs, in_code) in [
        (
            "nearest",
            0x1f80,
            0x3ff0_0000_0000_0001,
            0x3ff0_0000_0000_0001,
            true,
        ),
        (
            "down",
            0x3f80,
            0x3ff0_0000_0000_0001,
            0x3ff0_0000_0000_0001,
            true,
        ),
        (
            "up",
            0x5f80,
            0x3ff0_0000_0000_0001,
            0x3ff0_0000_0000_0001,
            true,
        ),
        (
            "zero",
            0x7f80,
            0x3ff0_0000_0000_0001,
            0x3ff0_0000_0000_0001,
            true,
        ),
        ("ftz", 0x9f80, 1.5f64.to_bits(), 2.0f64.to_bits(), false),
        ("daz", 0x1fc0, 1.5f64.to_bits(), 2.0f64.to_bits(), false),
        (
            "unmasked",
            0x1e80,
            1.5f64.to_bits(),
            2.0f64.to_bits(),
            false,
        ),
        (
            "snan",
            0x1f80,
            0x7ff0_0000_0000_0001,
            2.0f64.to_bits(),
            false,
        ),
        (
            "underflow",
            0x1f80,
            0x0010_0000_0000_0001,
            0.5f64.to_bits(),
            false,
        ),
    ] {
        for user in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(17);
                    machine.fp_sse_declared = true;
                    let fp = machine.fp.as_mut().unwrap();
                    fp.sse.mxcsr = mxcsr;
                    fp.sse.xmm[0] = [0xa5; 16];
                    fp.sse.xmm[0][..8].copy_from_slice(&lhs.to_le_bytes());
                    put(&machine.bus, DATA_PTR + 1, &rhs.to_le_bytes());
                };
                let mut case = Case::new(name, 17, &prepare)
                    .program(&code)
                    .budget(1)
                    .calls(1)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                assert_eq!(out.retired, 1, "{name}, user={user}, {order:?}");
                assert_eq!(
                    out.stats.retired,
                    u64::from(in_code),
                    "{name}, user={user}, {order:?}: {:?}",
                    out.stats
                );
            }
        }
    }
}

#[test]
fn narrow_mulsd_memory_faults_match_general_step() {
    for (name, address) in [
        ("unmapped", UNMAPPED + 8),
        ("crossing", DATA + DATA_PAGES * 0x1000 - 4),
    ] {
        // A native NOP precedes MULSD; the operand starts in a mapped page for crossing.
        let mut code = [0x90, 0xf2, 0x0f, 0x59, 0x05, 0, 0, 0, 0, 0xf4];
        let displacement = address as i64 - (CODE + 9) as i64;
        code[5..9].copy_from_slice(&(displacement as i32).to_le_bytes());
        for user in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(19);
                    machine.fp_sse_declared = true;
                    if !user {
                        machine.idt();
                    }
                };
                let mut case = Case::new(name, 19, &prepare)
                    .program(&code)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                assert!(
                    out.report.delivered.1 > 0,
                    "{name}, user={user}, {order:?}: {:?}",
                    out.report
                );
                assert_generated(&out, name);
            }
        }
    }
}

#[test]
fn pc_detail_marks_mutable_direct_links_without_changing_ranges() {
    let mut machine = Machine::new(322);
    machine.code(CODE, &[0xeb, 0xfe]); // jmp to itself; published link is patched afterwards.
    let mut engine = TurboEngine::new(super::test_arena().expect("test arena")).unwrap();
    engine.pc_map = Some(Box::new(super::pc_map::PcMap::new("unused".into())));
    engine.pc_map.as_mut().unwrap().enable_detail_for_test(CODE);
    let report = run_turbo(&mut machine, &mut engine, 2);
    assert_eq!(report.instructions_executed, 2);
    let details = engine.pc_map.as_ref().unwrap().details_for_test();
    let (_, _, base, _, words, regions, links) = &details[0];
    assert!(!links.is_empty());
    assert!(
        regions
            .iter()
            .all(|(_, start, end)| start <= end && *end <= words.len())
    );
    // SAFETY: each link is a word in the live executable arena; links are aligned and in range.
    let live = unsafe { std::slice::from_raw_parts(*base as *const u32, words.len()) };
    assert!(
        links.iter().any(|&index| live[index] != words[index]),
        "a resolved direct link must be marked mutable"
    );
    let map_ranges = engine.pc_map.as_ref().unwrap().block_ranges_for_test();
    assert!(
        map_ranges
            .iter()
            .any(|(start, end, rip, _, _)| *start == *base
                && *end == *base + words.len() * 4
                && *rip == CODE)
    );
}

#[test]
fn pc_map_records_normal_single_and_crossing_blocks() {
    let mut machine = Machine::new(321);
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RAX, 1);
    asm.mov_imm(RCX, 2);
    asm.hlt();
    machine.code(CODE, &asm.bytes);
    let mut engine = TurboEngine::new(super::test_arena().expect("test arena")).unwrap();
    engine.pc_map = Some(Box::new(super::pc_map::PcMap::new("unused".into())));
    let report = run_turbo(&mut machine, &mut engine, 1);
    assert_eq!(report.instructions_executed, 1);
    assert!(engine.stats.singles > 0);
    let blocks = engine.pc_map.as_ref().unwrap().block_ranges_for_test();
    assert!(
        blocks
            .iter()
            .filter(|(_, _, rip, _, _)| *rip == CODE)
            .count()
            >= 2
    );
    assert!(blocks.iter().all(|(base, end, _, _, _)| base < end));

    engine.reset(machine.bus.physical_memory());
    let start = CODE + 0xffc;
    let mut crossing = Asm::new(start);
    crossing.mov_imm(RAX, 0x0102_0304_0506_0708);
    crossing.hlt();
    machine.code(start, &crossing.bytes);
    machine.state.rip = start;
    machine.state.activity = Some(CpuActivity::Running);
    let report = run_turbo(&mut machine, &mut engine, 1);
    assert_eq!(report.instructions_executed, 1);
    let blocks = engine.pc_map.as_ref().unwrap().block_ranges_for_test();
    assert!(
        blocks
            .iter()
            .any(|(_, _, rip, guest_end, mode)| *rip == start
                && *guest_end > CODE + 0x1000
                && *mode == super::CodeMode::Supervisor)
    );
}

#[test]
fn pc_map_does_not_change_execution_or_generated_words() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, DATA);
    asm.mov_imm(RAX, 0x1234_5678);
    asm.op(&[], 8, &[0x89], RAX, Rm::M(RSI, 0), &[]);
    asm.mov_imm(RSI, MMIO_LINEAR + 0x40);
    asm.op(&[], 4, &[0x8b], RCX, Rm::M(RSI, 0), &[]);
    asm.hlt();
    let code = asm.bytes;
    let mut off = Machine::new(123);
    let mut on = Machine::new(123);
    off.code(CODE, &code);
    on.code(CODE, &code);
    let mut engine = TurboEngine::new(super::test_arena().expect("test arena")).unwrap();
    let left = run_turbo(&mut off, &mut engine, 100);
    let used = engine.arena.used;
    // SAFETY: used bytes belong to this live executable arena and are initialized.
    let words_off = unsafe {
        std::slice::from_raw_parts(
            (engine.arena.base + engine.stubs_end) as *const u8,
            used - engine.stubs_end,
        )
    }
    .to_vec();
    engine.reset(off.bus.physical_memory());
    engine.pc_map = Some(Box::new(super::pc_map::PcMap::new("unused".into())));
    engine.pc_map.as_mut().unwrap().enable_detail_for_test(CODE);
    let right = run_turbo(&mut on, &mut engine, 100);
    assert_eq!(difference(&off, &on, &view(&left), &view(&right)), None);
    assert_eq!(left.instructions_executed, right.instructions_executed);
    assert_eq!(engine.arena.used, used);
    // SAFETY: the same arena has been reset and recommitted through used.
    let words_on = unsafe {
        std::slice::from_raw_parts(
            (engine.arena.base + engine.stubs_end) as *const u8,
            used - engine.stubs_end,
        )
    };
    assert_eq!(words_off, words_on);
    let details = engine.pc_map.as_ref().unwrap().details_for_test();
    assert!(!details.is_empty());
    for (_, _, base, rip, words, regions, links) in details {
        assert_eq!(rip, CODE);
        assert_eq!(base, engine.arena.base + engine.stubs_end);
        assert!(!words.is_empty());
        assert!(
            regions
                .iter()
                .all(|(_, start, end)| start <= end && *end <= words.len())
        );
        assert!(links.iter().all(|word| *word < words.len()));
    }
}

#[test]
fn divss_register_normal_gate_matches_general_step() {
    let code = [0xf3, 0x0f, 0x5e, 0xc1];
    assert!(matches!(
        decode_all(CODE, &code).unwrap()[0].operation,
        od_isa::long_decode::Operation::DivssRegister { .. }
    ));
    let one = 1.0f32.to_bits();
    let three = 3.0f32.to_bits();
    let cases = [
        ("nearest", 0x1f80, one, three, true),
        ("down", 0x3f80, one, three, true),
        ("up", 0x5f80, one, three, true),
        ("zero rounding", 0x7f80, one, three, true),
        ("negative", 0x1f80, (-1.0f32).to_bits(), three, true),
        ("sticky", 0x1f81, one, three, true),
        ("exact tiny", 0x1f80, 0x0080_0000, 2.0f32.to_bits(), true),
        ("FTZ", 0x9f80, one, three, false),
        ("DAZ", 0x1fc0, one, three, false),
        ("invalid mask", 0x1f00, one, one, false),
        ("denormal mask", 0x1e80, one, one, false),
        ("zero mask", 0x1d80, one, one, false),
        ("overflow mask", 0x1b80, one, one, false),
        ("underflow mask", 0x1780, one, one, false),
        ("precision mask", 0x0f80, one, one, false),
        ("zero", 0x1f80, one, 0, false),
        ("infinity", 0x1f80, one, 0x7f80_0000, false),
        ("qnan", 0x1f80, one, 0x7fc0_0001, false),
        ("snan", 0x1f80, one, 0x7f80_0001, false),
        ("subnormal", 0x1f80, 1, three, false),
        ("overflow", 0x1f80, 0x7f7f_ffff, 0x0080_0000, false),
        ("underflow", 0x1f80, 0x0080_0000, three, false),
    ];
    for (name, mxcsr, lhs, rhs, in_code) in cases {
        for user in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(31);
                    machine.fp_sse_declared = true;
                    let fp = machine.fp.as_mut().unwrap();
                    fp.sse.mxcsr = mxcsr;
                    for (reg, low) in [(0, lhs), (1, rhs)] {
                        for (lane, value) in [low, 0x7f80_0001, 0x7f80_0000, 1u32]
                            .into_iter()
                            .enumerate()
                        {
                            fp.sse.xmm[reg][lane * 4..lane * 4 + 4]
                                .copy_from_slice(&value.to_le_bytes());
                        }
                    }
                };
                let mut case = Case::new(name, 31, &prepare)
                    .program(&code)
                    .budget(1)
                    .calls(1)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                assert_eq!(out.retired, 1, "{name}, user={user}, {order:?}");
                assert_eq!(
                    out.stats.retired,
                    u64::from(in_code),
                    "{name}, user={user}, {order:?}: {:?}",
                    out.stats
                );
            }
        }
    }
}

#[test]
fn divss_register_alias_and_dirty_rollback_match_general_step() {
    let cases: &[(&str, &[u8], usize, usize, u64, u64)] = &[
        ("alias", &[0xf3, 0x0f, 0x5e, 0xc0], 0, 0, 1, 1),
        ("high", &[0xf3, 0x45, 0x0f, 0x5e, 0xc1], 8, 9, 1, 1),
        (
            "dirty overflow",
            &[0x0f, 0x28, 0xc2, 0xf3, 0x0f, 0x5e, 0xc1],
            0,
            1,
            2,
            1,
        ),
        (
            "dirty underflow",
            &[0x0f, 0x28, 0xc2, 0xf3, 0x0f, 0x5e, 0xc1],
            0,
            1,
            2,
            1,
        ),
    ];
    for &(name, code, dst, src, count, native) in cases {
        for user in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, code);
                    machine.sse(37);
                    machine.fp_sse_declared = true;
                    let fp = machine.fp.as_mut().unwrap();
                    fp.sse.mxcsr = 0x1f80;
                    for reg in [dst, src, 2] {
                        let low = match (name, reg) {
                            ("dirty overflow", 2) => 0x7f7f_ffff,
                            ("dirty overflow", 1) => 0x0080_0000,
                            ("dirty underflow", 2) => 0x0080_0000,
                            ("dirty underflow", 1) => 3.0f32.to_bits(),
                            _ => 1.0f32.to_bits(),
                        };
                        for (lane, value) in [low, 0x7f80_0001, 0x7f80_0000, 1u32]
                            .into_iter()
                            .enumerate()
                        {
                            fp.sse.xmm[reg][lane * 4..lane * 4 + 4]
                                .copy_from_slice(&value.to_le_bytes());
                        }
                    }
                };
                let mut case = Case::new(name, 37, &prepare)
                    .program(code)
                    .budget(count)
                    .calls(1)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                assert_eq!(out.retired, count, "{name}, user={user}, {order:?}");
                assert_eq!(
                    out.stats.retired, native,
                    "{name}, user={user}, {order:?}: {:?}",
                    out.stats
                );
            }
        }
    }
}

#[test]
fn divps_register_normal_gate_matches_general_step() {
    let code = [0x0f, 0x5e, 0xc1]; // DIVPS XMM0, XMM1
    let instruction = decode_all(CODE, &code).unwrap()[0];
    assert!(matches!(
        instruction.operation,
        od_isa::long_decode::Operation::DivpsRegister { .. }
    ));
    let one = 1.0f32.to_bits();
    let three = 3.0f32.to_bits();
    let cases: &[(&str, u32, [u32; 4], [u32; 4], bool)] = &[
        ("nearest", 0x1f80, [one; 4], [three; 4], true),
        ("down", 0x3f80, [one; 4], [three; 4], true),
        ("up", 0x5f80, [one; 4], [three; 4], true),
        ("zero rounding", 0x7f80, [one; 4], [three; 4], true),
        ("sticky", 0x1f81, [one; 4], [three; 4], true),
        ("FTZ", 0x9f80, [one; 4], [three; 4], false),
        ("DAZ", 0x1fc0, [one; 4], [three; 4], false),
        ("unmasked invalid", 0x1f00, [one; 4], [one; 4], false),
        ("unmasked denormal", 0x1e80, [one; 4], [one; 4], false),
        ("unmasked zero", 0x1d80, [one; 4], [one; 4], false),
        ("unmasked overflow", 0x1b80, [one; 4], [one; 4], false),
        ("unmasked underflow", 0x1780, [one; 4], [one; 4], false),
        ("unmasked precision", 0x0f80, [one; 4], [one; 4], false),
        (
            "mixed zero",
            0x1f80,
            [one, one, 0x8000_0000, one],
            [three; 4],
            false,
        ),
        (
            "zero divisor",
            0x1f80,
            [one; 4],
            [three, three, 0, three],
            false,
        ),
        (
            "infinity",
            0x1f80,
            [one; 4],
            [three, 0x7f80_0000, three, three],
            false,
        ),
        (
            "qnan",
            0x1f80,
            [one; 4],
            [three, three, 0x7fc0_0001, three],
            false,
        ),
        (
            "snan",
            0x1f80,
            [one; 4],
            [three, three, 0x7f80_0001, three],
            false,
        ),
        ("subnormal", 0x1f80, [one, 1, one, one], [three; 4], false),
        (
            "overflow",
            0x1f80,
            [0x7f7f_ffff; 4],
            [0x0080_0000; 4],
            false,
        ),
        ("underflow", 0x1f80, [0x0080_0000; 4], [three; 4], false),
        (
            "exact tiny",
            0x1f80,
            [0x0080_0000; 4],
            [2.0f32.to_bits(); 4],
            true,
        ),
    ];
    for &(name, mxcsr, lhs, rhs, in_code) in cases {
        for user in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(31);
                    machine.fp_sse_declared = true;
                    let fp = machine.fp.as_mut().unwrap();
                    fp.sse.mxcsr = mxcsr;
                    for (reg, values) in [(0, lhs), (1, rhs)] {
                        for (lane, value) in values.into_iter().enumerate() {
                            fp.sse.xmm[reg][lane * 4..lane * 4 + 4]
                                .copy_from_slice(&value.to_le_bytes());
                        }
                    }
                };
                let mut case = Case::new(name, 31, &prepare)
                    .program(&code)
                    .budget(1)
                    .calls(1)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                assert_eq!(out.retired, 1, "{name}, user={user}, {order:?}");
                assert_eq!(
                    out.stats.retired,
                    u64::from(in_code),
                    "{name}, user={user}, {order:?}: {:?}",
                    out.stats
                );
            }
        }
    }
}

#[test]
fn divps_register_alias_high_and_dirty_fallback_match_general_step() {
    let cases: &[(&str, &[u8], usize, usize, bool, u64)] = &[
        ("alias", &[0x0f, 0x5e, 0xc0], 0, 0, true, 1),
        ("high", &[0x45, 0x0f, 0x5e, 0xc1], 8, 9, true, 1),
        (
            "dirty fallback",
            &[0x0f, 0x58, 0xc2, 0x0f, 0x5e, 0xc1],
            0,
            1,
            false,
            2,
        ),
        (
            "dirty post-fdiv overflow",
            &[0x0f, 0x28, 0xc2, 0x0f, 0x5e, 0xc1],
            0,
            1,
            false,
            2,
        ),
    ];
    for &(name, code, dst, src, in_code, count) in cases {
        for user in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, code);
                    machine.sse(37);
                    machine.fp_sse_declared = true;
                    let fp = machine.fp.as_mut().unwrap();
                    fp.sse.mxcsr = 0x1f80;
                    for reg in [dst, src, 2] {
                        for lane in 0..4 {
                            let value = if name == "dirty post-fdiv overflow"
                                && reg == 2
                                && lane == 1
                            {
                                0x7f7f_ffff
                            } else if name == "dirty post-fdiv overflow" && reg == src && lane == 1
                            {
                                0x0080_0000
                            } else if name == "dirty post-fdiv overflow" && reg == src {
                                3.0f32.to_bits()
                            } else if name == "dirty fallback" && reg == src {
                                0u32
                            } else {
                                1.0f32.to_bits()
                            };
                            fp.sse.xmm[reg][lane * 4..lane * 4 + 4]
                                .copy_from_slice(&value.to_le_bytes());
                        }
                    }
                };
                let mut case = Case::new(name, 37, &prepare)
                    .program(code)
                    .budget(count)
                    .calls(1)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                assert_eq!(out.retired, count, "{name}, user={user}, {order:?}");
                assert_eq!(
                    out.stats.retired,
                    if in_code { count } else { count - 1 },
                    "{name}, user={user}, {order:?}: {:?}",
                    out.stats
                );
            }
        }
    }
}

#[test]
fn divps_register_unavailable_sse_matches_general_step() {
    let code = [0x90, 0x0f, 0x5e, 0xc1, 0xf4];
    for gate in ["ts", "em", "osfxsr"] {
        for user in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(41);
                    machine.fp_sse_declared = true;
                    match gate {
                        "ts" => machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | 1 << 3),
                        "em" => machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | 1 << 2),
                        _ => machine.state.cr4 = machine.state.cr4.map(|cr4| cr4 & !CR4_OSFXSR),
                    }
                    if !user {
                        machine.idt();
                    }
                };
                let mut case = Case::new(gate, 41, &prepare)
                    .program(&code)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                assert!(
                    out.report.delivered.0 > 0 || out.report.exit != "Run(Halted)",
                    "{gate}, user={user}, {order:?}: {:?}",
                    out.report
                );
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn divps_register_preserves_host_fp_state() {
    use std::arch::asm;
    struct Restore(u64, u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: FPCR and FPSR are thread-local registers and their original values were saved.
            unsafe {
                asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) self.0, in(reg) self.1, options(nostack));
            }
        }
    }
    let (original_fpcr, original_fpsr): (u64, u64);
    // SAFETY: reading the current thread's FP control and status registers has no memory effects.
    unsafe {
        asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) original_fpcr, out(reg) original_fpsr, options(nostack));
    }
    let _restore = Restore(original_fpcr, original_fpsr);
    let code = [0x0f, 0x5e, 0xc1];
    for (name, lhs, rhs) in [
        ("native", 1.0f32.to_bits(), 3.0f32.to_bits()),
        ("pre-fdiv fallback", 1.0f32.to_bits(), 0u32),
        ("post-fdiv overflow", 0x7f7f_ffffu32, 0x0080_0000u32),
    ] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(43);
            machine.fp_sse_declared = true;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            for lane in 0..4 {
                fp.sse.xmm[0][lane * 4..lane * 4 + 4].copy_from_slice(&lhs.to_le_bytes());
                fp.sse.xmm[1][lane * 4..lane * 4 + 4].copy_from_slice(&rhs.to_le_bytes());
            }
        };
        let fpcr = 1u64 << 22;
        let fpsr = 0x11u64;
        // SAFETY: the values select a valid rounding mode and cumulative flags for this thread.
        unsafe {
            asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) fpcr, in(reg) fpsr, options(nostack));
        }
        let out = Case::new(name, 43, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        let (after_fpcr, after_fpsr): (u64, u64);
        // SAFETY: reading the current thread's FP state has no memory effects.
        unsafe {
            asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) after_fpcr, out(reg) after_fpsr, options(nostack));
        }
        assert_eq!((after_fpcr, after_fpsr), (fpcr, fpsr), "{name}");
        assert_eq!(out.stats.retired, u64::from(name == "native"), "{name}");
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn divss_register_preserves_host_fp_state() {
    use std::arch::asm;
    struct Restore(u64, u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: FPCR and FPSR are thread-local registers and their original values were saved.
            unsafe {
                asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) self.0, in(reg) self.1, options(nostack));
            }
        }
    }
    let (original_fpcr, original_fpsr): (u64, u64);
    // SAFETY: reading the current thread's FP control and status registers has no memory effects.
    unsafe {
        asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) original_fpcr, out(reg) original_fpsr, options(nostack));
    }
    let _restore = Restore(original_fpcr, original_fpsr);
    let code = [0xf3, 0x0f, 0x5e, 0xc1];
    for (name, lhs, rhs) in [
        ("native", 1.0f32.to_bits(), 3.0f32.to_bits()),
        ("pre-fdiv fallback", 1.0f32.to_bits(), 0u32),
        ("post-fdiv overflow", 0x7f7f_ffffu32, 0x0080_0000u32),
    ] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(43);
            machine.fp_sse_declared = true;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            for lane in 0..4 {
                fp.sse.xmm[0][lane * 4..lane * 4 + 4].copy_from_slice(&lhs.to_le_bytes());
                fp.sse.xmm[1][lane * 4..lane * 4 + 4].copy_from_slice(&rhs.to_le_bytes());
            }
        };
        let fpcr = 1u64 << 22;
        let fpsr = 0x11u64;
        // SAFETY: the values select a valid rounding mode and cumulative flags for this thread.
        unsafe {
            asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) fpcr, in(reg) fpsr, options(nostack));
        }
        let out = Case::new(name, 43, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        let (after_fpcr, after_fpsr): (u64, u64);
        // SAFETY: reading the current thread's FP state has no memory effects.
        unsafe {
            asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) after_fpcr, out(reg) after_fpsr, options(nostack));
        }
        assert_eq!((after_fpcr, after_fpsr), (fpcr, fpsr), "{name}");
        assert_eq!(out.stats.retired, u64::from(name == "native"), "{name}");
    }
}

/// One directed case of the S2 templates: `code` (a single instruction on xmm0/xmm1 with the
/// given XMM contents and MXCSR) against the general step; `in_code` says whether the NEON
/// path is expected to commit it. The whole FP state of both paths is compared by the case.
fn directed_fp_case(
    name: &str,
    seed: u64,
    code: &[u8],
    xmm0: [u8; 16],
    xmm1: [u8; 16],
    mxcsr: u32,
    in_code: bool,
) {
    let code = code.to_vec();
    let placed = code.clone();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = mxcsr;
        fp.sse.xmm[0] = xmm0;
        fp.sse.xmm[1] = xmm1;
    };
    let out = Case::new(name, seed, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.retired, 1, "{name}");
    assert_eq!(
        out.stats.retired,
        u64::from(in_code),
        "{name}: {:?}",
        out.stats
    );
}

/// The SSE floating-point MIN/MAX/SQRT/CMP of S2 in every shape, register and memory source:
/// the NEON path when admitted, the general step otherwise, both compared by every run.
#[test]
fn sse_fp2_min_max_sqrt_cmp_matches_the_general_step() {
    check_templates(&["sse_fp2"], 24);
    check_templates_at_order(&["sse_fp2"], 8, &[], false, super::MemoryOrder::Tso);
}

/// Directed MIN/MAX/SQRT/CMP operands: the equal-operand select of MIN/MAX (signed zeros both
/// ways), a NaN operand bailing, SQRT of a denormal and of a negative, SQRTSS keeping the
/// destination lanes above element 0, and every CMP predicate on ordered, denormal and QNaN
/// lanes (the signaling predicates bail on the QNaN, the quiet ones commit the mask).
#[test]
fn sse_fp2_directed_cases_match_the_general_step() {
    let words = |words: [u32; 4]| {
        let mut bytes = [0u8; 16];
        for (lane, word) in words.iter().enumerate() {
            bytes[4 * lane..4 * lane + 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    let (pzero, mzero) = (0u32, 0x8000_0000);
    let (one, two) = (1.0f32.to_bits(), 2.0f32.to_bits());
    let qnan = 0x7fc0_0001u32;
    let snan = 0x7f80_0001u32;
    let denorm = 1u32;
    let mxcsr = 0x1f80;
    // minps/maxps xmm0, xmm1: equal operands take the second source, signed zeros included.
    for (name, code) in [
        ("minps zeros", [0x0f, 0x5d, 0xc1]),
        ("maxps zeros", [0x0f, 0x5f, 0xc1]),
    ] {
        directed_fp_case(
            name,
            31,
            &code,
            words([pzero, mzero, one, two]),
            words([mzero, pzero, two, one]),
            mxcsr,
            true,
        );
    }
    directed_fp_case(
        "minps qnan",
        33,
        &[0x0f, 0x5d, 0xc1],
        words([qnan, one, one, one]),
        words([one; 4]),
        mxcsr,
        false,
    );
    directed_fp_case(
        "sqrtps",
        35,
        &[0x0f, 0x51, 0xc1],
        words([9; 4]),
        words([4.0f32.to_bits(), 0.25f32.to_bits(), two, denorm]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "sqrtss keeps destination lanes",
        37,
        &[0xf3, 0x0f, 0x51, 0xc1],
        words([16.0f32.to_bits(), 9, 9, 9]),
        words([0.25f32.to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "sqrtps negative",
        39,
        &[0x0f, 0x51, 0xc1],
        words([9; 4]),
        words([
            (-1.0f32).to_bits(),
            4.0f32.to_bits(),
            4.0f32.to_bits(),
            4.0f32.to_bits(),
        ]),
        mxcsr,
        false,
    );
    for predicate in 0..8u8 {
        let signaling = matches!(predicate, 1 | 2 | 5 | 6);
        directed_fp_case(
            &format!("cmpps predicate {predicate}"),
            41 + u64::from(predicate),
            &[0x0f, 0xc2, 0xc1, predicate],
            words([one, two, qnan, denorm]),
            words([two, two, one, one]),
            mxcsr,
            !signaling,
        );
    }
    directed_fp_case(
        "cmpps eq snan",
        51,
        &[0x0f, 0xc2, 0xc1, 0],
        words([one; 4]),
        words([snan, one, one, one]),
        mxcsr,
        false,
    );
    // A greater lane under a signaling predicate commits in generated code when no operand is
    // a NaN (the FCMGT direction of CMPPS LT, pinned the other way above by the QNaN lane).
    directed_fp_case(
        "cmpps lt greater lanes",
        53,
        &[0x0f, 0xc2, 0xc1, 1],
        words([two, one, pzero, mzero]),
        words([one, two, one, pzero]),
        mxcsr,
        true,
    );
    // The equal-operand select of MINSD (packed binary64, signed zeros both ways).
    let quads = |words: [u64; 2]| {
        let mut bytes = [0u8; 16];
        for (lane, word) in words.iter().enumerate() {
            bytes[8 * lane..8 * lane + 8].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    directed_fp_case(
        "minsd zeros",
        55,
        &[0xf2, 0x0f, 0x5d, 0xc1],
        quads([0x8000_0000_0000_0000, 2.0f64.to_bits()]),
        quads([0, 1.0f64.to_bits()]),
        mxcsr,
        true,
    );
}

/// The XMM conversions of S2 against the general step: the widening/narrowing forms (with the
/// CVTPD2PS overflow bail), the packed integer conversions (CVTPS2DQ ties-to-even committing
/// only under MXCSR.RC = nearest, CVTTPS2DQ truncating), and the scalar forms keeping the
/// destination bits outside element 0.
#[test]
fn sse_cvt_directed_cases_match_the_general_step() {
    let words = |words: [u32; 4]| {
        let mut bytes = [0u8; 16];
        for (lane, word) in words.iter().enumerate() {
            bytes[4 * lane..4 * lane + 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    let quads = |words: [u64; 2]| {
        let mut bytes = [0u8; 16];
        for (lane, word) in words.iter().enumerate() {
            bytes[8 * lane..8 * lane + 8].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    let mxcsr = 0x1f80;
    // cvtps2pd xmm0, xmm1: only the two low words participate (the denormal in lane 2 must not
    // raise DE); the destination is overwritten whole.
    directed_fp_case(
        "cvtps2pd",
        61,
        &[0x0f, 0x5a, 0xc1],
        words([9; 4]),
        words([1.5f32.to_bits(), (-2.5f32).to_bits(), 1, 7]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "cvtpd2ps",
        63,
        &[0x66, 0x0f, 0x5a, 0xc1],
        words([9; 4]),
        quads([1.5f64.to_bits(), 2.5f64.to_bits()]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "cvtpd2ps overflow",
        65,
        &[0x66, 0x0f, 0x5a, 0xc1],
        words([9; 4]),
        quads([1e300f64.to_bits(), 1.0f64.to_bits()]),
        mxcsr,
        false,
    );
    directed_fp_case(
        "cvtss2sd keeps destination",
        67,
        &[0xf3, 0x0f, 0x5a, 0xc1],
        words([9; 4]),
        words([1.5f32.to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "cvtsd2ss keeps destination",
        69,
        &[0xf2, 0x0f, 0x5a, 0xc1],
        words([9; 4]),
        quads([1.5f64.to_bits(), 7]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "cvtdq2ps",
        71,
        &[0x0f, 0x5b, 0xc1],
        words([9; 4]),
        words([0xffff_ffff, 0x0100_0001, 0, 0x8000_0000]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "cvtps2dq nearest ties even",
        73,
        &[0x66, 0x0f, 0x5b, 0xc1],
        words([9; 4]),
        words([
            1.5f32.to_bits(),
            2.5f32.to_bits(),
            (-1.5f32).to_bits(),
            3.5f32.to_bits(),
        ]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "cvtps2dq round down bails",
        75,
        &[0x66, 0x0f, 0x5b, 0xc1],
        words([9; 4]),
        words([1.5f32.to_bits(); 4]),
        0x3f80,
        false,
    );
    directed_fp_case(
        "cvtps2dq nan bails",
        77,
        &[0x66, 0x0f, 0x5b, 0xc1],
        words([9; 4]),
        words([
            0x7fc0_0001,
            1.0f32.to_bits(),
            1.0f32.to_bits(),
            1.0f32.to_bits(),
        ]),
        mxcsr,
        false,
    );
    directed_fp_case(
        "cvttps2dq truncates",
        79,
        &[0xf3, 0x0f, 0x5b, 0xc1],
        words([9; 4]),
        words([
            1.9f32.to_bits(),
            (-1.9f32).to_bits(),
            0.9f32.to_bits(),
            (-0.9f32).to_bits(),
        ]),
        mxcsr,
        true,
    );
}

/// The XMM conversions of S2 in every kind, register and memory source, against the general
/// step by every run. Variant 2 (CVTPD2PS register) is listed slow: with the random XMM state
/// a double lane overflows binary32 in (nearly) every run and the overflow bails to the general
/// step by design; the directed case above commits it in generated code.
#[test]
fn sse_cvt_conversions_match_the_general_step() {
    check_templates_except(&["sse_cvt"], 24, &["sse_cvt 2"]);
}

/// TURBO_AVX A6: without CR4.OSXSAVE the VEX template exits before the instruction
/// (the general step's #UD), and with it the template commits in generated code.
/// `Machine::sse` sets OSXSAVE; the prepare clears it for the off case.
#[test]
fn vex128_osxsave_gate_matches_the_general_step() {
    let words = |words: [u32; 4]| {
        let mut bytes = [0u8; 16];
        for (lane, word) in words.iter().enumerate() {
            bytes[4 * lane..4 * lane + 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    let code: &[u8] = &[0xc5, 0xf0, 0x58, 0xc1]; // vaddps xmm0, xmm1, xmm1
    for osxsave in [true, false] {
        let placed = code.to_vec();
        let prog = code.to_vec();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            if !osxsave {
                machine.state.cr4 = machine.state.cr4.map(|v| v & !(1 << 18));
            }
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            fp.sse.xmm[0] = words([
                1.0f32.to_bits(),
                2.0f32.to_bits(),
                3.0f32.to_bits(),
                4.0f32.to_bits(),
            ]);
            fp.sse.xmm[1] = words([
                10.0f32.to_bits(),
                20.0f32.to_bits(),
                30.0f32.to_bits(),
                40.0f32.to_bits(),
            ]);
        };
        let out = Case::new("vex gate", 0xA61, &prepare)
            .program(&prog)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(
            out.stats.retired,
            u64::from(osxsave),
            "osxsave={osxsave}: {:?}",
            out.stats
        );
    }
}

#[test]
fn vex_mxcsr_load_store_obey_osxsave_gate() {
    for code in [
        &[0xc5, 0xf8, 0xae, 0x13][..], // vldmxcsr [rbx]
        &[0xc5, 0xf8, 0xae, 0x1b][..], // vstmxcsr [rbx]
    ] {
        let program = code.to_vec();
        let placed = program.clone();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            machine.fp_sse_declared = true;
            machine.state.cr4 = machine.state.cr4.map(|v| v & !(1 << 18));
            machine.state.gpr[Register::Rbx as usize] = DATA;
            put_qword(&machine.bus, DATA, 0x3f80);
        };
        let out = Case::new("vex mxcsr osxsave gate", 0xa62, &prepare)
            .program(&program)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.stats.retired, 0, "{:?}", out.report);
        assert!(out.report.exit.contains("Fault"), "{:?}", out.report);
    }
}

#[test]
fn vex_mxcsr_load_store_obey_xcr0_gate() {
    for xcr0 in [0b010, 0b100] {
        let program = [0xc5, 0xf8, 0xae, 0x13]; // vldmxcsr [rbx]
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.sse(29);
            machine.fp_sse_declared = true;
            machine.state.xcr0 = Some(xcr0);
            machine.state.gpr[Register::Rbx as usize] = DATA;
            put_qword(&machine.bus, DATA, 0x3f80);
        };
        let out = Case::new("vex mxcsr xcr0 gate", 0xa63, &prepare)
            .program(&program)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.stats.retired, 0, "xcr0={xcr0:#b}: {:?}", out.report);
        assert!(out.report.exit.contains("Fault"), "{:?}", out.report);
    }
}

/// TURBO_AVX (SSE2-int): the lane-local integer families in generated code,
/// plus a directed 128-bit upper-zeroing case.
#[test]
fn vex_sse2int_match_the_general_step() {
    check_templates(&["sse_vexint"], 8);
    let mut asm = Asm::new(CODE);
    asm.enc_vex(&[0x66], false, 0xd4, 0, 1, Rm::R(2), &[]); // vpaddq xmm0, xmm1, xmm2
    let code = asm.bytes.clone();
    let placed = code.clone();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.ymm_hi[0] = [0xee; 16];
        fp.sse.xmm[1] = [1; 16];
        fp.sse.xmm[2] = [2; 16];
    };
    let out = Case::new("vpaddq128 zeroing", 0xB06, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
    assert_eq!(out.turbo.fp.as_ref().unwrap().sse.ymm_hi[0], [0; 16]);

    // VPSHUFLW xmm0, xmm1, 0x1b (C5 FB 70 C1 1B) and VPSHUFHW ymm2, [rbx], 0x24
    // (C5 FE 70 13 24), assembler-verified: the word-shuffle templates.
    for (name, code, seed) in [
        (
            "vpshuflw xmm0,xmm1,0x1b",
            &[0xc5u8, 0xfb, 0x70, 0xc1, 0x1b] as &[u8],
            0xB07u64,
        ),
        (
            "vpshufhw ymm2,[rbx],0x24",
            &[0xc5u8, 0xfe, 0x70, 0x13, 0x24] as &[u8],
            0xB08,
        ),
    ] {
        let placed = code.to_vec();
        let prog = code.to_vec();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            machine.state.gpr[Register::Rbx as usize] = DATA;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            fp.sse.xmm[1] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
            fp.sse.ymm_hi[1] = [
                16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
            ];
            for (i, q) in [
                0x0706_0504_0302_0100u64,
                0x0f0e_0d0c_0b0a_0908,
                0x1716_1514_1312_1110,
                0x1f1e_1d1c_1b1a_1918,
            ]
            .iter()
            .enumerate()
            {
                put_qword(&machine.bus, DATA + 8 * i as u64, *q);
            }
        };
        let out = Case::new(name, seed, &prepare)
            .program(&prog)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.stats.retired, 1, "{name}: {:?}", out.stats);
    }
}

/// TURBO_AVX (shift-imm/VPABS): the unary VEX families in generated code, plus
/// directed upper-zeroing cases for the 128-bit forms.
#[test]
fn vex_shift_pabs_match_the_general_step() {
    check_templates(&["sse_vexshift", "sse_vexpabs"], 8);
    // VPSLLW xmm0, xmm1, 3 (sentinel upper half must be zeroed) and
    // VPABSD xmm2, xmm3 (INT_MIN magnitude, upper zeroed).
    for (name, code, seed, setup) in [
        (
            "vpsllw zeroing",
            &[0xc5u8, 0xf9, 0x71, 0xf1, 3],
            0xB04u64,
            0u8,
        ),
        (
            "vpabsd zeroing",
            &[0xc4u8, 0xe2, 0x7d, 0x1e, 0xdb],
            0xB05,
            1,
        ),
    ] {
        let placed = code.to_vec();
        let prog = code.to_vec();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            fp.sse.ymm_hi[0] = [0xee; 16];
            fp.sse.ymm_hi[3] = [0xdd; 16];
            fp.sse.xmm[1] = [0x01, 0x00, 0xff, 0x7f, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            fp.sse.xmm[3] = [
                0x00, 0x00, 0x00, 0x80, 0xfb, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0,
            ];
            let _ = setup;
        };
        let out = Case::new(name, seed, &prepare)
            .program(&prog)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.stats.retired, 1, "{name}: {:?}", out.stats);
    }
}

/// TURBO_AVX (moves): the VEX move families in generated code, plus directed
/// upper-zeroing and scalar-merge alias cases.
#[test]
fn vex_moves_match_the_general_step() {
    check_templates(&["sse_vexmove"], 12);
    let words = |words: [u32; 4]| {
        let mut bytes = [0u8; 16];
        for (lane, word) in words.iter().enumerate() {
            bytes[4 * lane..4 * lane + 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    // VMOVDQU xmm3, [rbx+1] (unaligned load): upper half zeroed on commit.
    let mut asm = Asm::new(CODE);
    asm.enc_vex(&[0xf3], false, 0x6f, 3, 0, Rm::M(RBX, 1), &[]);
    let code = asm.bytes.clone();
    let placed = code.clone();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        machine.state.gpr[Register::Rbx as usize] = DATA;
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.ymm_hi[3] = [0xee; 16];
        for (i, q) in [0x1122_3344_5566_7788u64, 0x99aa_bbcc_ddee_ff00]
            .iter()
            .enumerate()
        {
            put_qword(&machine.bus, DATA + 8 * i as u64, *q);
        }
    };
    let out = Case::new("vmovdqu128 zeroing", 0xB01, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
    assert_eq!(out.turbo.fp.as_ref().unwrap().sse.ymm_hi[3], [0; 16]);

    // VMOVNTDQ is decoded to the aligned packed-move operation and is admitted
    // by the existing VEX move template. Check both widths and memory orders.
    for (name, code, bits, seed) in [
        (
            "vmovntdq128",
            &[0xc5, 0xf9, 0xe7, 0x0b][..],
            128u32,
            0xb11u64,
        ),
        (
            "vmovntdq256",
            &[0xc5, 0xfd, 0xe7, 0x0b][..],
            256u32,
            0xb12u64,
        ),
    ] {
        let placed = code.to_vec();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(seed);
            machine.state.gpr[usize::from(RBX)] = DATA_PTR;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.xmm[1] = [0xa5; 16];
            fp.sse.ymm_hi[1] = [0x5a; 16];
            put(&machine.bus, DATA_PTR, &[0xcc; 32]);
        };
        let (relaxed, tso) = Case::new(name, seed, &prepare)
            .program(code)
            .budget(1)
            .calls(1)
            .fresh()
            .check_both_orders();
        for out in [relaxed, tso] {
            assert_eq!(out.retired, 1, "{name}: {:?}", out.stats);
            assert_eq!(out.stats.general_steps, 0, "{name}: {:?}", out.stats);
            assert_eq!(get_qword(&out.turbo.bus, DATA_PTR), 0xa5a5_a5a5_a5a5_a5a5);
            assert_eq!(
                get_qword(&out.turbo.bus, DATA_PTR + 8),
                0xa5a5_a5a5_a5a5_a5a5
            );
            assert_eq!(
                get_qword(&out.turbo.bus, DATA_PTR + 16),
                if bits == 256 {
                    0x5a5a_5a5a_5a5a_5a5a
                } else {
                    0xcccc_cccc_cccc_cccc
                }
            );
            assert_eq!(
                get_qword(&out.turbo.bus, DATA_PTR + 24),
                if bits == 256 {
                    0x5a5a_5a5a_5a5a_5a5a
                } else {
                    0xcccc_cccc_cccc_cccc
                }
            );
        }
    }

    // VMOVSS xmm0, xmm0, xmm1 (dst == src1) and VMOVSD xmm2, xmm3, xmm2 (dst == src):
    // the merge reads both operands before writing the destination.
    for (name, dst, src1, src, double, seed) in [
        ("vmovss alias dst=src1", 0u8, 0u8, 1u8, false, 0xB02u64),
        ("vmovsd alias dst=src", 2, 3, 2, true, 0xB03),
    ] {
        let mut asm = Asm::new(CODE);
        let pfx: &[u8] = if double { &[0xf2] } else { &[0xf3] };
        asm.enc_vex(pfx, false, 0x10, dst, src1, Rm::R(src), &[]);
        let code = asm.bytes.clone();
        let placed = code.clone();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            fp.sse.xmm[0] = words([1, 2, 3, 4]);
            fp.sse.xmm[1] = words([9, 8, 7, 6]);
            fp.sse.xmm[2] = words([5, 5, 5, 5]);
            fp.sse.xmm[3] = words([10, 20, 30, 40]);
            for r in [0usize, 2] {
                fp.sse.ymm_hi[r] = [0xdd; 16];
            }
        };
        let out = Case::new(name, seed, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.stats.retired, 1, "{name}: {:?}", out.stats);
    }
}

/// TURBO_AVX A5 completion: with a modelled XCR0 lacking YMM the 256-bit
/// template exits before the instruction (the general step's #UD), and with
/// YMM enabled it commits in generated code (mirrors the OSXSAVE gate test).
#[test]
fn vex256_xcr0_yumm_gate_matches_the_general_step() {
    let code: &[u8] = &[0xc5, 0xf4, 0x58, 0xc1]; // vaddps ymm0, ymm1, ymm1
    for (xcr0, commits) in [(0b111u64, true), (0b011, false), (0b101, false)] {
        let placed = code.to_vec();
        let prog = code.to_vec();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            machine.state.xcr0 = Some(xcr0);
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            fp.sse.xmm[1] = [0x3f800000u32.to_le_bytes().as_slice(), &[0; 12]]
                .concat()
                .try_into()
                .unwrap();
        };
        let out = Case::new("vex xcr0 gate", 0xA62, &prepare)
            .program(&prog)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(
            out.stats.retired,
            u64::from(commits),
            "xcr0={xcr0:#b}: {:?}",
            out.stats
        );
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn vex256_add_mul_preserves_seeded_host_fpsr_and_matches_general() {
    use std::arch::asm;
    struct Restore(u64, u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: saved thread-local host FP state is restored on every exit.
            unsafe {
                asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) self.0, in(reg) self.1, options(nostack));
            }
        }
    }
    let (old_fpcr, old_fpsr): (u64, u64);
    unsafe {
        asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) old_fpcr, out(reg) old_fpsr, options(nostack));
    }
    let _restore = Restore(old_fpcr, old_fpsr);
    let values = [
        (1.0f32.to_bits(), 2.0f32.to_bits()),
        (1.0f32.to_bits(), 0x3380_0000),
        (0x7f7f_ffff, 0x7f7f_ffff),
        (0x0080_0000, 0x0080_0000),
        (0x0000_0001, 0x3f80_0000),
        (0x8000_0000, 0x0000_0000),
        (0x7f80_0000, 0xff80_0000),
        (0x7fc0_1234, 0x7f80_0001),
    ];
    let (mut saw_commit, mut saw_replay) = (false, false);
    for opcode in [0x58, 0x59] {
        for rounding in 0..4u32 {
            for (index, &(lhs, rhs)) in values.iter().enumerate() {
                let dst = [0, 1, 2][index % 3];
                let mut code = Asm::new(CODE);
                code.enc_vex(&[], true, opcode, dst, 1, Rm::R(2), &[]);
                let bytes = code.bytes;
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &bytes);
                    machine.sse(29);
                    machine.state.xcr0 = Some(0b111);
                    machine.fp_sse_declared = true;
                    let fp = machine.fp.as_mut().unwrap();
                    fp.sse.mxcsr = 0x1f80 | (rounding << 13) | 0x21;
                    for lane in 0..4 {
                        fp.sse.xmm[1][lane * 4..lane * 4 + 4].copy_from_slice(&lhs.to_le_bytes());
                        fp.sse.ymm_hi[1][lane * 4..lane * 4 + 4]
                            .copy_from_slice(&rhs.to_le_bytes());
                        fp.sse.xmm[2][lane * 4..lane * 4 + 4].copy_from_slice(&rhs.to_le_bytes());
                        fp.sse.ymm_hi[2][lane * 4..lane * 4 + 4]
                            .copy_from_slice(&lhs.to_le_bytes());
                    }
                };
                let fpcr = 1u64 << 22; // nondefault host rounding; traps disabled
                let fpsr = (1u64 << 27) | 0x9f; // QC and cumulative exceptions
                unsafe {
                    asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) fpcr, in(reg) fpsr, options(nostack));
                }
                let (seed_fpcr, seed_fpsr): (u64, u64);
                unsafe {
                    asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) seed_fpcr, out(reg) seed_fpsr, options(nostack));
                }
                let out = Case::new("vex256 add/mul FPSR", 0xA71, &prepare)
                    .program(&bytes)
                    .budget(1)
                    .calls(1)
                    .fresh()
                    .check();
                let (after_fpcr, after_fpsr): (u64, u64);
                unsafe {
                    asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) after_fpcr, out(reg) after_fpsr, options(nostack));
                }
                assert_eq!(
                    (after_fpcr, after_fpsr),
                    (seed_fpcr, seed_fpsr),
                    "op={opcode:#x} rounding={rounding} case={index}"
                );
                assert!(out.retired <= 1);
                saw_commit |= out.stats.retired == 1;
                saw_replay |= out.stats.retired == 0;
            }
        }
    }
    assert!(
        saw_commit && saw_replay,
        "must exercise both commit and replay with seeded host FP state"
    );
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
struct PackedHostFpRestore(u64, u64);

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
impl PackedHostFpRestore {
    fn capture() -> Self {
        let (fpcr, fpsr): (u64, u64);
        // SAFETY: these registers belong to the current host thread.
        unsafe {
            std::arch::asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) fpcr, out(reg) fpsr, options(nostack));
        }
        Self(fpcr, fpsr)
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
impl Drop for PackedHostFpRestore {
    fn drop(&mut self) {
        // SAFETY: restore the thread's saved FP state even when the test unwinds.
        unsafe {
            std::arch::asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) self.0, in(reg) self.1, options(nostack));
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn packed32_fast_fp_environment_matches_general_and_restores_host() {
    use std::arch::asm;
    let _restore = PackedHostFpRestore::capture();
    // exact/IXC without guest PE must clear the host flag; inexact with PE set may reuse it.
    let cases = [
        (
            "fast clean exact",
            0u64,
            0u64,
            0x1f80u32,
            0x3f80_0000u32,
            0x4000_0000u32,
            true,
        ),
        (
            "IXC guest PE clear exact",
            0,
            0x10,
            0x1f80,
            0x3f80_0000,
            0x4000_0000,
            true,
        ),
        (
            "IXC guest PE set inexact",
            0,
            0x10,
            0x1fa0,
            0x3f80_0000,
            0x3380_0000,
            true,
        ),
        (
            "QC+IXC guest PE clear exact",
            0,
            (1 << 27) | 0x10,
            0x1f80,
            0x3f80_0000,
            0x4000_0000,
            true,
        ),
        (
            "QC+IXC guest PE set exact",
            0,
            (1 << 27) | 0x10,
            0x1fa0,
            0x3f80_0000,
            0x4000_0000,
            true,
        ),
        (
            "QC+IXC guest PE set inexact",
            0,
            (1 << 27) | 0x10,
            0x1fa0,
            0x3f80_0000,
            0x3380_0000,
            true,
        ),
        (
            "QC+IXC+IOC",
            0,
            (1 << 27) | 0x11,
            0x1fa0,
            0x3f80_0000,
            0x4000_0000,
            true,
        ),
        (
            "QC+IXC+IDC",
            0,
            (1 << 27) | 0x90,
            0x1fa0,
            0x3f80_0000,
            0x4000_0000,
            true,
        ),
        (
            "QC+IXC+UFC",
            0,
            (1 << 27) | 0x18,
            0x1fa0,
            0x3f80_0000,
            0x4000_0000,
            true,
        ),
        (
            "QC+IXC invalid infinity",
            0,
            (1 << 27) | 0x10,
            0x1fa0,
            0x7f80_0000,
            0xff80_0000,
            false,
        ),
        (
            "QC+IXC underflow",
            0,
            (1 << 27) | 0x10,
            0x1fa0,
            0x0080_0000,
            0x0080_0000,
            false,
        ),
        (
            "host QC",
            0,
            1 << 27,
            0x1f80,
            0x3f80_0000,
            0x4000_0000,
            true,
        ),
        (
            "host sticky invalid",
            0,
            1,
            0x1f80,
            0x3f80_0000,
            0x4000_0000,
            true,
        ),
        (
            "host FZ",
            1 << 24,
            0,
            0x1f80,
            0x3f80_0000,
            0x4000_0000,
            true,
        ),
        (
            "host rounding",
            1 << 22,
            0,
            0x1f80,
            0x3f80_0000,
            0x4000_0000,
            true,
        ),
        (
            "guest rounding",
            0,
            0,
            0x3f80,
            0x3f80_0000,
            0x3380_0000,
            true,
        ),
        ("quiet NaN", 0, 0, 0x1f80, 0x7fc0_1234, 0x3f80_0000, true),
        (
            "invalid infinity",
            0,
            0,
            0x1f80,
            0x7f80_0000,
            0xff80_0000,
            false,
        ),
        ("underflow", 0, 0, 0x1f80, 0x0080_0000, 0x0080_0000, false),
        (
            "signaling NaN",
            0,
            0,
            0x1f80,
            0x7f80_0001,
            0x3f80_0000,
            false,
        ),
    ];
    let boundary_cases = [
        ("plus zero", 0x0000_0000u32, 0x3f80_0000u32),
        ("minus zero", 0x8000_0000, 0x3f80_0000),
        ("exp63", 0x1fff_ffff, 0x3f80_0000),
        ("exp64", 0x207f_ffff, 0x3f80_0000),
        ("exp190", 0x5f7f_ffff, 0x3f80_0000),
        ("exp191", 0x5fff_ffff, 0x3f80_0000),
        ("cancellation", 0x3f80_0000, 0xbf80_0000),
        ("overflow", 0x7f7f_ffff, 0x7f7f_ffff),
        ("min product", 0x2000_0000, 0x2000_0000),
        ("max product", 0x5f7f_ffff, 0x5f7f_ffff),
        ("product overflow", 0x5fff_ffff, 0x5fff_ffff),
        ("small denormal", 1, 0x3f80_0000),
    ];
    let mut cases = cases.to_vec();
    for fpsr in [0u64, 1 << 27, 1, 8, 0x80, (1 << 27) | 0x89] {
        for (name, rhs) in [
            ("guest PE set exact", 0x4000_0000u32),
            ("guest PE set inexact", 0x3380_0000),
        ] {
            cases.push((name, 0, fpsr, 0x1fa0, 0x3f80_0000, rhs, true));
        }
    }
    for (name, lhs, rhs) in boundary_cases {
        cases.push((name, 0, (1 << 27) | 0x10, 0x1fa0, lhs, rhs, true));
    }
    for opcode in [0x58, 0x59, 0x5c] {
        for memory in [false, true] {
            for &(name, host_fpcr, host_fpsr, mxcsr, lhs, rhs, native) in &cases {
                let code = [0x0f, opcode, if memory { 0x03 } else { 0xc1 }];
                let (lhs, rhs) = if name.ends_with("guest PE set inexact") && opcode == 0x59 {
                    (0x3f80_0001u32, 0x3f80_0001u32)
                } else if name.ends_with("guest PE set inexact") && opcode == 0x5c {
                    (0x3f80_0000, 0x3300_0000)
                } else if name == "guest rounding" && opcode == 0x5c {
                    (0x3f80_0000, 0x3300_0000)
                } else if name.ends_with("invalid infinity") && opcode == 0x59 {
                    (0x7f80_0000, 0)
                } else if name.ends_with("invalid infinity") && opcode == 0x5c {
                    (0x7f80_0000, 0x7f80_0000)
                } else {
                    (lhs, rhs)
                };
                if name.ends_with("underflow") && opcode != 0x59 {
                    continue;
                }
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(29);
                    machine.fp_sse_declared = true;
                    machine.state.gpr[Register::Rbx as usize] = DATA_PTR;
                    let fp = machine.fp.as_mut().unwrap();
                    fp.sse.mxcsr = mxcsr;
                    for lane in 0..4 {
                        fp.sse.xmm[0][lane * 4..lane * 4 + 4].copy_from_slice(&lhs.to_le_bytes());
                        fp.sse.xmm[1][lane * 4..lane * 4 + 4].copy_from_slice(&rhs.to_le_bytes());
                    }
                    put(&machine.bus, DATA_PTR, &fp.sse.xmm[1]);
                };
                let mut reference = Machine::new(0xa74);
                let mut turbo = Machine::new(0xa74);
                prepare(&mut reference);
                prepare(&mut turbo);
                let mut engine = TurboEngine::new_for_vcpu_order(
                    0,
                    super::MemoryOrder::Relaxed,
                    super::test_arena().expect("test arena"),
                )
                .expect("engine");
                let left = run_reference(&mut reference, 1);
                // SAFETY: traps stay disabled and the saved original state is restored by guard.
                unsafe {
                    asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) host_fpcr, in(reg) host_fpsr, options(nostack));
                }
                let (before_fpcr, before_fpsr): (u64, u64);
                unsafe {
                    asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) before_fpcr, out(reg) before_fpsr, options(nostack));
                }
                let right = run_turbo(&mut turbo, &mut engine, 1);
                let (after_fpcr, after_fpsr): (u64, u64);
                unsafe {
                    asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) after_fpcr, out(reg) after_fpsr, options(nostack));
                }
                assert_eq!(
                    (before_fpcr, before_fpsr),
                    (after_fpcr, after_fpsr),
                    "{name}, host_fpsr={host_fpsr:#x}, opcode={opcode:x}, memory={memory}"
                );
                assert_eq!(
                    difference(&reference, &turbo, &view(&left), &view(&right)),
                    None,
                    "{name}, host_fpsr={host_fpsr:#x}, opcode={opcode:x}, memory={memory}"
                );
                let native = if name == "overflow" {
                    opcode == 0x5c
                } else if name == "product overflow" && opcode == 0x59 {
                    false
                } else {
                    native
                };
                assert_eq!(engine.stats.retired, u64::from(native), "{name}");
                if name == "guest rounding" && opcode == 0x5c {
                    let fp = &turbo.fp.as_ref().unwrap().sse;
                    for lane in 0..4 {
                        assert_eq!(
                            &fp.xmm[0][lane * 4..lane * 4 + 4],
                            &0x3f7f_ffffu32.to_le_bytes()
                        );
                    }
                    assert_ne!(fp.mxcsr & 0x20, 0, "inexact subtraction must set PE");
                }
                let mask = od_jit::arm64::a64::and_imm(true, 13, 15, !(1u64 << 27)).unwrap();
                let guard = od_jit::arm64::a64::eor_imm(true, 13, 13, 0x10).unwrap();
                assert!(
                    engine.generated_words_for_test().contains(&mask),
                    "packed FP QC mask missing"
                );
                assert!(
                    engine.generated_words_for_test().contains(&guard),
                    "packed FP environment guard missing"
                );
            }
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
fn packed_pair_host_state(fpsr: u64, seed: bool) -> (u64, u64) {
    if seed {
        // SAFETY: trap enables are clear, and the caller restores the saved thread state.
        unsafe {
            std::arch::asm!("msr fpcr, xzr", "msr fpsr, {0}", in(reg) fpsr, options(nostack));
        }
    }
    let (fpcr, actual): (u64, u64);
    // SAFETY: reading thread-local FP registers has no side effects.
    unsafe {
        std::arch::asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) fpcr, out(reg) actual, options(nostack));
    }
    assert_eq!(
        (fpcr, actual),
        (0, fpsr),
        "host FPSR seed/readback mismatch"
    );
    (fpcr, actual)
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn packed_pairs_preserve_host_and_match_general() {
    let _restore = PackedHostFpRestore::capture();
    for length in 1..=6 {
        for memory_first in [false, true] {
            for alias in [false, true] {
                for fpsr in [1u64 << 27, (1u64 << 27) | 0x10, 0x8f] {
                    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                        let mut code = Vec::new();
                        for i in 0..length {
                            code.extend_from_slice(&[
                                0x0f,
                                0x58,
                                if i == 0 && memory_first {
                                    0x03
                                } else if alias {
                                    0xc0
                                } else {
                                    0xc1
                                },
                            ]);
                        }
                        let prepare = |machine: &mut Machine| {
                            machine.code(CODE, &code);
                            machine.sse(29);
                            machine.fp_sse_declared = true;
                            machine.state.gpr[Register::Rbx as usize] = DATA_PTR;
                            let fp = machine.fp.as_mut().unwrap();
                            fp.sse.mxcsr = 0x1fa0;
                            fp.sse.xmm[0] =
                                0x3f80_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
                            fp.sse.xmm[1] =
                                0x3440_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
                            put(&machine.bus, DATA_PTR, &fp.sse.xmm[1]);
                        };
                        let mut reference = Machine::new(0xb40);
                        let mut turbo = Machine::new(0xb40);
                        prepare(&mut reference);
                        prepare(&mut turbo);
                        let mut engine = Engine::fresh(&turbo, order);
                        let left = run_reference(&mut reference, length as u64);
                        let before = packed_pair_host_state(fpsr, true);
                        let right = run_turbo(&mut turbo, engine.get(), length as u64);
                        let after = packed_pair_host_state(fpsr, false);
                        assert_eq!(before, after);
                        assert_eq!(
                            difference(&reference, &turbo, &view(&left), &view(&right)),
                            None,
                            "length={length} memory={memory_first} alias={alias} fpsr={fpsr:#x} order={order:?}"
                        );
                        assert_eq!(engine.get().stats.retired, length as u64);
                        assert_eq!(engine.get().stats.general_steps, 0);
                        if length == 2 && memory_first && alias {
                            let fp = &turbo.fp.as_ref().unwrap().sse;
                            assert_eq!(fp.mxcsr, 0x1fa0);
                            for lane in 0..4 {
                                assert_eq!(
                                    &fp.xmm[0][lane * 4..lane * 4 + 4],
                                    &0x4000_0002u32.to_le_bytes()
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn packed_pair_second_replay_restores_dirty_host_fpsr() {
    let _restore = PackedHostFpRestore::capture();
    for fpsr in [1u64 << 27, (1u64 << 27) | 0x10, 0x8f] {
        for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
            let code = [0x0f, 0x58, 0xc1, 0x0f, 0x59, 0xd3];
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.sse(29);
                machine.fp_sse_declared = true;
                let fp = machine.fp.as_mut().unwrap();
                fp.sse.mxcsr = 0x1fa0;
                for (reg, bits) in [0x3f80_0000u32, 0x3440_0000, 0x7f80_0000, 0]
                    .into_iter()
                    .enumerate()
                {
                    fp.sse.xmm[reg] = bits.to_le_bytes().repeat(4).try_into().unwrap();
                }
            };
            let mut reference = Machine::new(0xb41);
            let mut turbo = Machine::new(0xb41);
            prepare(&mut reference);
            prepare(&mut turbo);
            let mut engine = Engine::fresh(&turbo, order);
            let left = run_reference(&mut reference, 2);
            let before = packed_pair_host_state(fpsr, true);
            let right = run_turbo(&mut turbo, engine.get(), 2);
            let after = packed_pair_host_state(fpsr, false);
            assert_eq!(before, after);
            assert_eq!(
                difference(&reference, &turbo, &view(&left), &view(&right)),
                None
            );
            assert_eq!(engine.get().stats.retired, 1);
            assert_eq!(engine.get().stats.general_steps, 1);
            assert_eq!(turbo.state.rip, CODE + 6);
            let fp = &turbo.fp.as_ref().unwrap().sse;
            assert_eq!(&fp.xmm[0][..4], &0x3f80_0002u32.to_le_bytes());
            assert_ne!(fp.mxcsr & 1, 0);
        }
    }
}

#[test]
fn packed_pair_dependent_underflow_and_alias_match_general() {
    // 2^-63 * 2^-63 = 2^-126, then *2^-63 underflows with PE already sticky.
    // The alias case squares the first result and also underflows on the second operation.
    for alias in [false, true] {
        for budget in [1u64, 2] {
            let code = [
                0x0f,
                0x59,
                if alias { 0xc0 } else { 0xc1 },
                0x0f,
                0x59,
                if alias { 0xc0 } else { 0xc1 },
            ];
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.sse(29);
                machine.fp_sse_declared = true;
                let fp = machine.fp.as_mut().unwrap();
                fp.sse.mxcsr = 0x1fa0;
                for reg in [0, 1] {
                    fp.sse.xmm[reg] = 0x2000_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
                }
            };
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let out = Case::new("packed pair dependent underflow", 0xb37, &prepare)
                    .program(&code)
                    .budget(budget)
                    .calls(1)
                    .fresh()
                    .memory_order(order)
                    .check();
                let fp = &out.turbo.fp.as_ref().unwrap().sse;
                let expected = if budget == 1 { 0x0080_0000u32 } else { 0u32 };
                for lane in 0..4 {
                    assert_eq!(&fp.xmm[0][lane * 4..lane * 4 + 4], &expected.to_le_bytes());
                }
                if budget == 2 {
                    assert_eq!(fp.mxcsr & 0x30, 0x30, "UE and PE must be set");
                    assert_eq!(out.stats.retired, 1);
                    assert_eq!(out.stats.general_steps, 1);
                    assert_eq!(out.state.rip, CODE + 6);
                }
            }
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
thread_local! {
    static DEFERRED_HELPER_FPSR: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
unsafe extern "C" fn observe_deferred_mem_helper(
    ctx: *mut super::TurboCtx,
    address: u64,
    op: u64,
    value: u64,
    rip: u64,
) -> super::HelperResult {
    let observed: u64;
    // SAFETY: reading the current host thread's FPSR does not change it.
    unsafe {
        std::arch::asm!("mrs {0}, fpsr", out(reg) observed, options(nostack));
    }
    DEFERRED_HELPER_FPSR.with(|cell| cell.set(observed));
    // SAFETY: this wrapper receives the exact arguments of the original generated-code helper.
    let result = unsafe { super::mem_helper(ctx, address, op, value, rip) };
    let changed = (1u64 << 27) | 8;
    // SAFETY: setting sticky flags cannot enable traps; the test restores the host FP state.
    unsafe {
        std::arch::asm!("msr fpsr, {0}", in(reg) changed, options(nostack));
    }
    result
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn deferred_fpsr_restored_on_warm_block_budget_and_halt() {
    let _restore = PackedHostFpRestore::capture();
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for budget in [1, 3, 4] {
            let code = [0x0f, 0x58, 0xc1, 0xeb, 0x00, 0x0f, 0x58, 0xd3, 0xf4];
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.sse(29);
                machine.fp_sse_declared = true;
                let fp = machine.fp.as_mut().unwrap();
                fp.sse.mxcsr = 0x1fa0;
                for (r, bits) in [0x3f80_0000u32, 0x3440_0000, 0x3f80_0000, 0x3440_0000]
                    .into_iter()
                    .enumerate()
                {
                    fp.sse.xmm[r] = bits.to_le_bytes().repeat(4).try_into().unwrap();
                }
            };
            let mut reference = Machine::new(0xb44);
            let mut turbo = Machine::new(0xb44);
            prepare(&mut reference);
            prepare(&mut turbo);
            let mut engine = Engine::fresh(&turbo, order);
            let initial_state = turbo.state.clone();
            let initial_fp = turbo.fp.clone();
            let initial_defined = turbo.defined;
            for phase in 0..2 {
                reference.state = initial_state.clone();
                reference.fp = initial_fp.clone();
                reference.defined = initial_defined;
                turbo.state = initial_state.clone();
                turbo.fp = initial_fp.clone();
                turbo.defined = initial_defined;
                engine.get().stats = super::TurboStats::default();
                let left = run_reference(&mut reference, budget);
                packed_pair_host_state(1 << 27, true);
                let right = run_turbo(&mut turbo, engine.get(), budget);
                packed_pair_host_state(1 << 27, false);
                assert_eq!(engine.get().ctx.deferred_fpsr, 0);
                assert_eq!(
                    difference(&reference, &turbo, &view(&left), &view(&right)),
                    None,
                    "{order:?} budget={budget} phase={phase}"
                );
                let stats = &engine.get().stats;
                assert_eq!(stats.retired, if budget == 1 { 1 } else { 3 });
                assert_eq!(stats.general_steps, u64::from(budget == 4));
                if phase == 0 {
                    assert!(stats.compiled_blocks > 0);
                } else {
                    assert_eq!(stats.compiled_blocks, 0, "warm run compiled a block");
                }
            }
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn deferred_fpsr_then_ldmxcsr_clear_pe_and_rounding() {
    let _restore = PackedHostFpRestore::capture();
    for mxcsr in [0x1f80u32, 0x3f80] {
        for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
            let code = [0x0f, 0x58, 0xc1, 0x0f, 0xae, 0x13, 0x0f, 0x58, 0xd3]; // ADDPS; LDMXCSR [RBX]; ADDPS
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.sse(29);
                machine.fp_sse_declared = true;
                machine.state.gpr[Register::Rbx as usize] = DATA_PTR;
                put(&machine.bus, DATA_PTR, &mxcsr.to_le_bytes());
                let fp = machine.fp.as_mut().unwrap();
                fp.sse.mxcsr = 0x1fa0;
                for (r, bits) in [0x3f80_0000u32, 0x3440_0000, 0x3f80_0000, 0x3440_0000]
                    .into_iter()
                    .enumerate()
                {
                    fp.sse.xmm[r] = bits.to_le_bytes().repeat(4).try_into().unwrap();
                }
            };
            let mut reference = Machine::new(0xb46);
            let mut turbo = Machine::new(0xb46);
            prepare(&mut reference);
            prepare(&mut turbo);
            let mut engine = Engine::fresh(&turbo, order);
            let state = turbo.state.clone();
            let fp = turbo.fp.clone();
            let defined = turbo.defined;
            for phase in 0..2 {
                reference.state = state.clone();
                reference.fp = fp.clone();
                reference.defined = defined;
                turbo.state = state.clone();
                turbo.fp = fp.clone();
                turbo.defined = defined;
                engine.get().stats = super::TurboStats::default();
                let left = run_reference(&mut reference, 3);
                packed_pair_host_state(1 << 27, true);
                let right = run_turbo(&mut turbo, engine.get(), 3);
                packed_pair_host_state(1 << 27, false);
                assert_eq!(engine.get().ctx.deferred_fpsr, 0);
                assert_eq!(
                    difference(&reference, &turbo, &view(&left), &view(&right)),
                    None,
                    "{order:?} mxcsr={mxcsr:#x} phase={phase}"
                );
                assert_eq!(engine.get().stats.retired, 3);
                assert_eq!(engine.get().stats.general_steps, 0);
                if phase == 1 {
                    assert_eq!(engine.get().stats.compiled_blocks, 0);
                    assert_eq!(engine.get().stats.helper_reads, 0);
                }
            }
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn deferred_fpsr_restored_on_tso_stop() {
    use std::sync::atomic::{AtomicU8, Ordering};
    let _restore = PackedHostFpRestore::capture();
    // In the second run the guest stores the stop byte after the inexact ADDPS.
    // The TSO self-link sees the byte and exits while FPSR is still deferred.
    let code = [0x0f, 0x58, 0xc1, 0xc6, 0x03, 0x01, 0xeb, 0xf8];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(29);
        machine.fp_sse_declared = true;
        machine.state.gpr[Register::Rbx as usize] = DATA_PTR;
        put(&machine.bus, DATA_PTR, &[0]);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1fa0;
        fp.sse.xmm[0] = 0x3f80_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
        fp.sse.xmm[1] = 0x3440_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
    };
    let mut reference = Machine::new(0xb47);
    let mut turbo = Machine::new(0xb47);
    prepare(&mut reference);
    prepare(&mut turbo);
    let window = turbo
        .bus
        .physical_memory()
        .atomic_operand_window(at(DATA_PTR), 1)
        .expect("stop byte in RAM");
    // SAFETY: this RAM byte outlives the reference and generated code uses the same byte as
    // a TSO store, exactly as in the existing stop tests; no conflicting non-atomic host access.
    let stop: &AtomicU8 = unsafe { &*window.host_ptr().cast::<AtomicU8>() };
    let mut engine = Engine::fresh(&turbo, super::MemoryOrder::Tso);
    let state = turbo.state.clone();
    let fp = turbo.fp.clone();
    let defined = turbo.defined;
    packed_pair_host_state(1 << 27, true);
    run_turbo(&mut turbo, engine.get(), 3);
    packed_pair_host_state(1 << 27, false);
    assert!(engine.get().stats.compiled_blocks > 0);
    stop.store(0, Ordering::SeqCst);
    turbo.state = state;
    turbo.fp = fp;
    turbo.defined = defined;
    engine.get().stats = super::TurboStats::default();
    let expected = run_reference(&mut reference, 3);
    packed_pair_host_state(1 << 27, true);
    let actual = run_turbo_with_stop(&mut turbo, engine.get(), 100, Some(stop));
    packed_pair_host_state(1 << 27, false);
    assert_eq!(actual.exit, PagedCpl0SetExit::Run(RunExit::StopRequested));
    assert_eq!(actual.instructions_executed, 3);
    assert_eq!(engine.get().stats.retired, 3);
    assert_eq!(engine.get().stats.general_steps, 0);
    assert_eq!(engine.get().stats.compiled_blocks, 0);
    assert_eq!(engine.get().stats.helper_writes, 0);
    assert_eq!(engine.get().ctx.deferred_fpsr, 0);
    assert_eq!(turbo.state, reference.state);
    assert_eq!(turbo.fp, reference.fp);
    assert_eq!(turbo.defined, reference.defined);
    assert_eq!(expected.instructions_executed, 3);
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn deferred_fpsr_repeated_sse_preserves_qc_and_results() {
    let _restore = PackedHostFpRestore::capture();
    // First ADD opens the slot; XOR restores it; PACKSSWB raises QC without a
    // second restore; the final ADD may open the slot again and must retain QC.
    let code = [
        0x0f, 0x58, 0xc1, 0x0f, 0x57, 0xe5, 0x66, 0x0f, 0x63, 0xd3, 0x0f, 0x58, 0xc1,
    ];
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(29);
            machine.fp_sse_declared = true;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1fa0;
            fp.sse.xmm[0] = 0x3f80_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
            fp.sse.xmm[1] = 0x3440_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
            for reg in [2, 3] {
                fp.sse.xmm[reg] = 0x7fffu16.to_le_bytes().repeat(8).try_into().unwrap();
            }
        };
        let mut reference = Machine::new(0xb49);
        let mut turbo = Machine::new(0xb49);
        prepare(&mut reference);
        prepare(&mut turbo);
        let mut engine = Engine::fresh(&turbo, order);
        let left = run_reference(&mut reference, 4);
        packed_pair_host_state(0, true);
        let right = run_turbo(&mut turbo, engine.get(), 4);
        let fpsr: u64;
        // SAFETY: reading the current thread's FPSR does not change it.
        unsafe {
            std::arch::asm!("mrs {0}, fpsr", out(reg) fpsr, options(nostack));
        }
        assert_eq!(fpsr, 1 << 27);
        assert_eq!(engine.get().ctx.deferred_fpsr, 0);
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None
        );
        assert_eq!(engine.get().stats.retired, 4);
        assert_eq!(engine.get().stats.general_steps, 0);
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn deferred_fpsr_conditional_memory_helper_keeps_host_state() {
    let _restore = PackedHostFpRestore::capture();
    let code = [
        0x0f, 0x58, 0xc1, 0x0f, 0x57, 0xe5, 0x48, 0x8b, 0x03, 0x0f, 0x57, 0xe5, 0x0f, 0x58, 0xd3,
    ];
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(29);
            machine.fp_sse_declared = true;
            machine.state.gpr[Register::Rbx as usize] = DATA_PTR;
            put(&machine.bus, DATA_PTR, &0x1234_5678u64.to_le_bytes());
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1fa0;
            for (reg, bits) in [0x3f80_0000u32, 0x3440_0000, 0x3f80_0000, 0x3440_0000]
                .into_iter()
                .enumerate()
            {
                fp.sse.xmm[reg] = bits.to_le_bytes().repeat(4).try_into().unwrap();
            }
        };
        let mut reference = Machine::new(0xb4a);
        let mut turbo = Machine::new(0xb4a);
        prepare(&mut reference);
        prepare(&mut turbo);
        let mut engine = Engine::fresh(&turbo, order);
        engine.get().ctx.mem_helper = observe_deferred_mem_helper as *const () as usize;
        let initial_state = turbo.state.clone();
        let initial_fp = turbo.fp.clone();
        let initial_defined = turbo.defined;
        for phase in 0..2 {
            reference.state = initial_state.clone();
            reference.fp = initial_fp.clone();
            reference.defined = initial_defined;
            turbo.state = initial_state.clone();
            turbo.fp = initial_fp.clone();
            turbo.defined = initial_defined;
            engine.get().stats = super::TurboStats::default();
            let left = run_reference(&mut reference, 5);
            DEFERRED_HELPER_FPSR.with(|cell| cell.set(u64::MAX));
            packed_pair_host_state(1 << 27, true);
            let right = run_turbo(&mut turbo, engine.get(), 5);
            let fpsr: u64;
            // SAFETY: reading the current thread's FPSR has no side effects.
            unsafe {
                std::arch::asm!("mrs {0}, fpsr", out(reg) fpsr, options(nostack));
            }
            if phase == 0 {
                assert_eq!(DEFERRED_HELPER_FPSR.with(|cell| cell.get()), 1 << 27);
                assert_eq!(fpsr, (1 << 27) | 8);
                assert!(engine.get().stats.helper_reads > 0);
                assert!(engine.get().stats.compiled_blocks > 0);
            } else {
                assert_eq!(DEFERRED_HELPER_FPSR.with(|cell| cell.get()), u64::MAX);
                assert_eq!(fpsr, 1 << 27);
                assert_eq!(engine.get().stats.helper_reads, 0);
                assert_eq!(engine.get().stats.compiled_blocks, 0);
            }
            assert_eq!(engine.get().ctx.deferred_fpsr, 0);
            assert_eq!(engine.get().stats.retired, 5);
            assert_eq!(engine.get().stats.general_steps, 0);
            assert_eq!(
                difference(&reference, &turbo, &view(&left), &view(&right)),
                None,
                "phase={phase}"
            );
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn deferred_fpsr_warm_memory_hit_then_saturation() {
    let _restore = PackedHostFpRestore::capture();
    // ADDPS opens the deferred slot; the warm MOV hits the TLB without a helper;
    // PACKSSWB must restore first and leave its newly raised QC intact.
    let code = [0x0f, 0x58, 0xc1, 0x48, 0x8b, 0x03, 0x66, 0x0f, 0x63, 0xd3];
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(29);
            machine.fp_sse_declared = true;
            machine.state.gpr[Register::Rbx as usize] = DATA_PTR;
            put(&machine.bus, DATA_PTR, &0x1234_5678u64.to_le_bytes());
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1fa0;
            fp.sse.xmm[0] = 0x3f80_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
            fp.sse.xmm[1] = 0x3440_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
            for reg in [2, 3] {
                fp.sse.xmm[reg] = 0x7fffu16.to_le_bytes().repeat(8).try_into().unwrap();
            }
        };
        let mut reference = Machine::new(0xb4b);
        let mut turbo = Machine::new(0xb4b);
        prepare(&mut reference);
        prepare(&mut turbo);
        let mut engine = Engine::fresh(&turbo, order);
        let initial_state = turbo.state.clone();
        let initial_fp = turbo.fp.clone();
        let initial_defined = turbo.defined;
        for phase in 0..2 {
            reference.state = initial_state.clone();
            reference.fp = initial_fp.clone();
            reference.defined = initial_defined;
            turbo.state = initial_state.clone();
            turbo.fp = initial_fp.clone();
            turbo.defined = initial_defined;
            engine.get().stats = super::TurboStats::default();
            let left = run_reference(&mut reference, 3);
            packed_pair_host_state(0, true);
            let right = run_turbo(&mut turbo, engine.get(), 3);
            packed_pair_host_state(1 << 27, false);
            assert_eq!(engine.get().ctx.deferred_fpsr, 0);
            assert_eq!(engine.get().stats.retired, 3);
            assert_eq!(engine.get().stats.general_steps, 0);
            assert_eq!(
                difference(&reference, &turbo, &view(&left), &view(&right)),
                None,
                "{order:?} phase={phase}"
            );
            if phase == 0 {
                assert!(engine.get().stats.compiled_blocks > 0);
                assert!(engine.get().stats.helper_reads > 0);
            } else {
                assert_eq!(engine.get().stats.compiled_blocks, 0);
                assert_eq!(engine.get().stats.helper_reads, 0);
            }
        }
    }
}

#[test]
fn packed32_fast_fp_replay_preserves_dirty_home_and_flags() {
    for opcode in [0x58, 0x59, 0x5c] {
        let code = [
            0x48, 0x39, 0xd8, // cmp rax, rbx
            0x0f, 0x28, 0xc2, // movaps xmm0, xmm2 (dirty home)
            0x0f, opcode, 0xc1, // addps/mulps/subps xmm0, xmm1
            0x0f, 0x94, 0xc2, // setz dl
        ];
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(29);
            machine.fp_sse_declared = true;
            machine.state.gpr[Register::Rax as usize] = 1;
            machine.state.gpr[Register::Rbx as usize] = 1;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            for lane in 0..4 {
                fp.sse.xmm[2][lane * 4..lane * 4 + 4]
                    .copy_from_slice(&0x7f80_0000u32.to_le_bytes());
                let rhs = match opcode {
                    0x58 => 0xff80_0000u32,
                    0x5c => 0x7f80_0000u32,
                    _ => 0,
                };
                fp.sse.xmm[1][lane * 4..lane * 4 + 4].copy_from_slice(&rhs.to_le_bytes());
            }
        };
        let out = Case::new("packed32 dirty-home replay", 0xa74, &prepare)
            .program(&code)
            .budget(4)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.turbo.state.gpr[Register::Rdx as usize] & 0xff, 1);
        assert_eq!(out.stats.retired, 3, "cmp, MOVAPS, SETZ execute natively");
        assert_eq!(
            out.stats.general_steps, 1,
            "invalid packed arithmetic must replay"
        );
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn packed32_zero_host_mixed_lane_denormal_nan_parity() {
    use std::arch::asm;
    let _restore = PackedHostFpRestore::capture();
    let one = 0x3f80_0000u32;
    let cases = [
        ("mixed finite", [1, one, 0x8000_0001, one], [one; 4], true),
        (
            "same-lane quiet NaN",
            [1, one, one, one],
            [0x7fc0_1234, one, one, one],
            false,
        ),
        (
            "other-lane quiet NaN",
            [0x7fc0_1234, one, one, 1],
            [one; 4],
            true,
        ),
        (
            "same-lane signaling NaN",
            [1, one, one, one],
            [0x7f80_0001, one, one, one],
            false,
        ),
    ];
    for opcode in [0x58, 0x59, 0x5c] {
        for memory in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                for (name, lhs, rhs, de) in cases {
                    let code = [0x0f, opcode, if memory { 0x03 } else { 0xc1 }];
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, &code);
                        machine.sse(29);
                        machine.fp_sse_declared = true;
                        machine.state.gpr[Register::Rbx as usize] = DATA_PTR;
                        let fp = machine.fp.as_mut().unwrap();
                        fp.sse.mxcsr = 0x1f80;
                        for lane in 0..4 {
                            fp.sse.xmm[0][lane * 4..lane * 4 + 4]
                                .copy_from_slice(&lhs[lane].to_le_bytes());
                            fp.sse.xmm[1][lane * 4..lane * 4 + 4]
                                .copy_from_slice(&rhs[lane].to_le_bytes());
                        }
                        put(&machine.bus, DATA_PTR, &fp.sse.xmm[1]);
                    };
                    let mut reference = Machine::new(0xa74);
                    let mut turbo = Machine::new(0xa74);
                    prepare(&mut reference);
                    prepare(&mut turbo);
                    let mut engine = TurboEngine::new_for_vcpu_order(
                        0,
                        order,
                        super::test_arena().expect("test arena"),
                    )
                    .expect("engine");
                    let left = run_reference(&mut reference, 1);
                    // SAFETY: zero disables traps; the guard restores the thread's initial state.
                    unsafe {
                        asm!("msr fpcr, xzr", "msr fpsr, xzr", options(nostack));
                    }
                    let right = run_turbo(&mut turbo, &mut engine, 1);
                    let (after_fpcr, after_fpsr): (u64, u64);
                    unsafe {
                        asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) after_fpcr, out(reg) after_fpsr, options(nostack));
                    }
                    assert_eq!((after_fpcr, after_fpsr), (0, 0), "{name}");
                    assert_eq!(
                        difference(&reference, &turbo, &view(&left), &view(&right)),
                        None,
                        "{name}, opcode={opcode:x}, memory={memory}, order={order:?}"
                    );
                    if name == "mixed finite" {
                        assert_eq!(
                            engine.stats.retired, 1,
                            "finite mixed lanes must commit natively"
                        );
                    }
                    assert_eq!(
                        turbo.fp.as_ref().unwrap().sse.mxcsr & 2 != 0,
                        de,
                        "{name}, opcode={opcode:x}, memory={memory}, order={order:?}"
                    );
                }
            }
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn packed32_sticky_mixed_and_alias_match_general() {
    use std::arch::asm;
    let _restore = PackedHostFpRestore::capture();
    for opcode in [0x58, 0x59] {
        for mode in [0, 1, 2] {
            for safe in [false, true] {
                for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                    let code = [0x0f, opcode, [0xc1, 0xc0, 0x03][mode]];
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, &code);
                        machine.sse(29);
                        machine.fp_sse_declared = true;
                        machine.state.gpr[Register::Rbx as usize] = DATA_PTR;
                        let fp = machine.fp.as_mut().unwrap();
                        fp.sse.mxcsr = 0x1fa0;
                        let lhs = if safe {
                            [0x3f80_0001u32, 0x4000_0000, 0x3f80_0000, 0x8000_0000]
                        } else {
                            [0x3f80_0001u32, 0x7f80_0000, 0x0080_0000, 0x8000_0000]
                        };
                        for (lane, value) in lhs.into_iter().enumerate() {
                            fp.sse.xmm[0][lane * 4..lane * 4 + 4]
                                .copy_from_slice(&value.to_le_bytes());
                            fp.sse.xmm[1][lane * 4..lane * 4 + 4].copy_from_slice(
                                &if safe {
                                    [0x3f7f_fffeu32, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000]
                                } else {
                                    [0x3f7f_fffeu32, 0, 0x0080_0000, 0x3f80_0000]
                                }[lane]
                                    .to_le_bytes(),
                            );
                        }
                        put(&machine.bus, DATA_PTR, &fp.sse.xmm[1]);
                    };
                    let mut reference = Machine::new(0xa74);
                    let mut turbo = Machine::new(0xa74);
                    prepare(&mut reference);
                    prepare(&mut turbo);
                    let mut engine = TurboEngine::new_for_vcpu_order(
                        0,
                        order,
                        super::test_arena().expect("test arena"),
                    )
                    .expect("engine");
                    let left = run_reference(&mut reference, 1);
                    let seed = (1u64 << 27) | 0x10;
                    // SAFETY: the guard restores the thread state and traps are disabled.
                    unsafe {
                        asm!("msr fpcr, xzr", "msr fpsr, {0}", in(reg) seed, options(nostack));
                    }
                    let right = run_turbo(&mut turbo, &mut engine, 1);
                    let (fpcr, fpsr): (u64, u64);
                    // SAFETY: reading thread-local FP registers has no side effects.
                    unsafe {
                        asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) fpcr, out(reg) fpsr, options(nostack));
                    }
                    assert_eq!((fpcr, fpsr), (0, seed));
                    assert_eq!(
                        difference(&reference, &turbo, &view(&left), &view(&right)),
                        None,
                        "opcode={opcode:x}, mode={mode}"
                    );
                }
            }
        }
    }
}

#[test]
fn vex256_fp_arithmetic_retains_two_fpsr_clears() {
    for (prefix, opcode, expected) in [
        (&[][..], 0x58, 2),
        (&[][..], 0x59, 2),
        (&[][..], 0x5c, 2),
        (&[0x66][..], 0x58, 2),
    ] {
        let mut asm = Asm::new(CODE);
        asm.enc_vex(prefix, true, opcode, 0, 1, Rm::R(2), &[]);
        asm.hlt();
        let mut machine = Machine::new(0xa72);
        machine.code(CODE, &asm.bytes);
        machine.sse(29);
        machine.state.xcr0 = Some(0b111);
        machine.fp.as_mut().unwrap().sse.mxcsr = 0x1f80;
        let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
        let _ = run_turbo(&mut machine, engine.get(), 1);
        let clear = od_jit::arm64::a64::msr_fpsr(31);
        let count = engine
            .get()
            .generated_words_for_test()
            .iter()
            .filter(|&&word| word == clear)
            .count();
        assert_eq!(count, expected, "prefix={prefix:?} opcode={opcode:#x}");
    }
}

#[test]
fn vex256_add_mul_mxcsr_and_memory_gates_match_general() {
    for opcode in [0x58, 0x59] {
        for (name, mxcsr, address) in [
            ("aligned", 0x1f80, DATA),
            ("daz", 0x1fc0, DATA),
            ("ftz", 0x9f80, DATA),
            ("unmasked", 0x1f00, DATA),
            ("unaligned", 0x1f80, DATA + 1),
            ("unmapped", 0x1f80, UNMAPPED),
        ] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let mut asm = Asm::new(CODE);
                asm.enc_vex(&[], true, opcode, 0, 1, Rm::M(RBX, 0), &[]);
                let code = asm.bytes;
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(29);
                    machine.idt();
                    machine.state.xcr0 = Some(0b111);
                    machine.state.gpr[RBX as usize] = address;
                    machine.fp.as_mut().unwrap().sse.mxcsr = mxcsr;
                };
                Case::new(name, 0xa73, &prepare)
                    .program(&code)
                    .budget(1)
                    .calls(1)
                    .fresh()
                    .memory_order(order)
                    .check();
            }
        }
    }
}

#[test]
fn vex256_add_mul_dirty_home_matches_general() {
    let mut asm = Asm::new(CODE);
    asm.enc_vex(&[], true, 0x58, 1, 1, Rm::R(2), &[]);
    asm.enc_vex(&[], true, 0x59, 1, 1, Rm::R(2), &[]);
    let code = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(29);
        machine.state.xcr0 = Some(0b111);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        for lane in 0..4 {
            for reg in [1, 2] {
                fp.sse.xmm[reg][lane * 4..lane * 4 + 4]
                    .copy_from_slice(&1.0f32.to_bits().to_le_bytes());
                fp.sse.ymm_hi[reg][lane * 4..lane * 4 + 4]
                    .copy_from_slice(&1.0f32.to_bits().to_le_bytes());
            }
        }
    };
    let out = Case::new("vex256 dirty home", 0xa74, &prepare)
        .program(&code)
        .budget(2)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.stats.retired, 2);
    assert_eq!(out.stats.general_steps, 0);
}

fn fpsr_micro_iterations(value: Option<std::ffi::OsString>) -> u64 {
    let iters = match value {
        None => 30_000,
        Some(value) => value
            .into_string()
            .expect("non-Unicode micro iterations")
            .parse::<u64>()
            .expect("invalid micro iterations"),
    };
    assert!((1..=4_000_000).contains(&iters));
    iters
}

/// Synthetic row kernel screening; does not assert a Geekbench speed result.
#[test]
#[ignore = "synthetic performance screening; run under nice -5"]
fn legacy_sse_background_row_microbench() {
    legacy_sse_background_row_microbench_body(false);
}

#[test]
#[ignore = "synthetic performance screening; run under nice -5"]
fn legacy_sse_background_row_subnormal_microbench() {
    legacy_sse_background_row_microbench_body(true);
}

fn legacy_sse_background_row_microbench_body(subnormal: bool) {
    use std::time::Instant;
    let iters = if subnormal {
        30_000
    } else {
        fpsr_micro_iterations(std::env::var_os("OD_FPSR_MICRO_ITERS"))
    };
    let mut asm = Asm::new(CODE);
    asm.mov_imm(R9, 0);
    asm.mov_imm(R11, 0);
    asm.mov_imm(RDI, iters * 16);
    let start = asm.bytes.len();
    for row in 0..16 {
        // Fixture-only ModR/M encoder: RBX + disp32, with separate input and output slots.
        let mem = |opcode: u8, xmm: u8, displacement: i32| {
            let mut bytes = vec![0x0f, opcode, 0x83 | (xmm << 3)];
            bytes.extend_from_slice(&displacement.to_le_bytes());
            bytes
        };
        let output = row * 16;
        for (slot, bytes) in [
            mem(0x10, 4, 0x100 + output),
            vec![0x0f, 0x59, 0xe0],
            mem(0x10, 5, 0x200 + output),
            vec![0x0f, 0x59, 0xe9],
            mem(0x10, 6, 0x300 + output),
            vec![0x0f, 0x59, 0xf2],
            vec![0x0f, 0x58, 0xf5],
            mem(0x10, 5, 0x400 + output),
            vec![0x0f, 0x59, 0xeb],
            mem(0x58, 4, output),
            vec![0x0f, 0x58, 0xee],
            vec![0x0f, 0x58, 0xe5],
            mem(0x29, 4, output),
        ]
        .into_iter()
        .enumerate()
        {
            let decoded = decode_all(CODE, &bytes).unwrap();
            assert_eq!(decoded.len(), 1);
            use od_isa::long_decode::Operation;
            let op = &decoded[0].operation;
            let matches = match slot {
                0 | 2 | 4 | 7 => {
                    matches!(op, Operation::MovupsLoadMemory { destination, source } if *destination == [4,5,6,5][[0,2,4,7].iter().position(|&i| i==slot).unwrap()] && source.base == od_isa::long_decode::AddressBase::Register(od_isa::Register::Rbx) && source.displacement == (0x100 * (1 + [0,2,4,7].iter().position(|&i| i==slot).unwrap()) as i64 + i64::from(output)))
                }
                1 | 3 | 5 | 8 => {
                    matches!(op, Operation::MulpsRegister { destination, source } if (*destination,*source) == [(4,0),(5,1),(6,2),(5,3)][[1,3,5,8].iter().position(|&i| i==slot).unwrap()])
                }
                6 | 10 | 11 => {
                    matches!(op, Operation::AddpsRegister { destination, source } if (*destination,*source) == [(6,5),(5,6),(4,5)][[6,10,11].iter().position(|&i| i==slot).unwrap()])
                }
                9 => matches!(
                    op,
                    Operation::SseFpArith {
                        kind: od_isa::long_decode::SseFpArithKind::Add,
                        shape: od_isa::long_decode::SseFpShape::Packed32,
                        destination: 4,
                        source: od_isa::long_decode::Sse3Source::Memory(mem),
                        ..
                    } if mem.base == od_isa::long_decode::AddressBase::Register(od_isa::Register::Rbx) && mem.displacement == i64::from(output)
                ),
                12 => {
                    matches!(op, Operation::MovapsStoreMemory { source: 4, destination } if destination.base == od_isa::long_decode::AddressBase::Register(od_isa::Register::Rbx) && destination.displacement == i64::from(output))
                }
                _ => false,
            };
            assert!(matches, "slot {slot}, bytes={bytes:02x?}, op={op:?}");
            assert!(
                super::jit::admitted(&decoded[0], super::CodeMode::User),
                "{bytes:02x?}: {:?}",
                decoded[0].operation
            );
            asm.raw(&bytes);
        }
    }
    asm.raw(&[
        0x49, 0x83, 0xc1, 0x10, 0x49, 0x81, 0xc3, 0x00, 0x01, 0x00, 0x00, 0x49, 0x39, 0xf9,
    ]);
    let disp = start as i32 - (asm.bytes.len() as i32 + 6);
    asm.raw(&[0x0f, 0x85]);
    asm.raw(&disp.to_le_bytes());
    asm.hlt();
    let code = asm.bytes;
    let mut machine = Machine::new(0xa76);
    machine.code(CODE, &code);
    machine.sse(29);
    machine.state.gpr[RBX as usize] = DATA;
    let one = 1.0f32.to_bits().to_le_bytes();
    let input = if subnormal { 1u32.to_le_bytes() } else { one };
    // Sixteen independent output vectors and four immutable input streams.
    put(&machine.bus, DATA, &input.repeat(16 * 4));
    for stream in 1..=4 {
        put(&machine.bus, DATA + stream * 0x100, &input.repeat(16 * 4));
    }
    let fp = machine.fp.as_mut().unwrap();
    fp.sse.mxcsr = 0x1f80;
    for reg in 0..4 {
        fp.sse.xmm[reg] = one.repeat(4).try_into().unwrap();
    }
    let initial_state = machine.state.clone();
    let initial_fp = machine.fp.clone();
    let initial_defined = machine.defined;
    let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
    let t = Instant::now();
    let cold = run_turbo(&mut machine, engine.get(), iters * 212 + 10);
    let cold_elapsed = t.elapsed();
    let cold_stats = engine.get().stats.clone();
    let cold_state = machine.state.clone();
    let cold_fp = machine.fp.clone();
    let expected = if subnormal {
        (1 + 4 * iters) as u32
    } else {
        ((1 + 4 * iters) as f32).to_bits()
    };
    let expected_qword = u64::from(expected) | (u64::from(expected) << 32);
    for row in 0..16 {
        assert_eq!(get_qword(&machine.bus, DATA + row * 16), expected_qword);
        assert_eq!(get_qword(&machine.bus, DATA + row * 16 + 8), expected_qword);
    }
    put(&machine.bus, DATA, &input.repeat(16 * 4));
    machine.state = initial_state;
    machine.fp = initial_fp;
    machine.defined = initial_defined;
    engine.get().stats = super::TurboStats::default();
    let t = Instant::now();
    let warm = run_turbo(&mut machine, engine.get(), iters * 212 + 10);
    let warm_elapsed = t.elapsed();
    let warm_stats = engine.get().stats.clone();
    assert_eq!(cold.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert_eq!(warm.exit, cold.exit);
    assert_eq!(cold.instructions_executed, warm.instructions_executed);
    assert_eq!(cold.instructions_executed, iters * 212 + 4);
    assert_eq!(machine.state, cold_state);
    assert_eq!(machine.fp, cold_fp);
    assert_eq!(cold_stats.retired, warm_stats.retired);
    assert_eq!(cold_stats.retired, iters * 212 + 3);
    for row in 0..16 {
        assert_eq!(get_qword(&machine.bus, DATA + row * 16), expected_qword);
        assert_eq!(get_qword(&machine.bus, DATA + row * 16 + 8), expected_qword);
    }
    assert_eq!(machine.state.gpr[R9 as usize], iters * 16);
    assert_eq!(machine.state.gpr[R11 as usize], iters * 256);
    assert_eq!(
        machine.fp.as_ref().unwrap().sse.mxcsr,
        if subnormal { 0x1f82 } else { 0x1f80 }
    );
    assert!(cold_stats.compiled_blocks > 0 && warm_stats.compiled_blocks == 0);
    assert_eq!(cold_stats.general_steps, 1, "cold={cold_stats:?}");
    assert_eq!(warm_stats.general_steps, 1, "warm={warm_stats:?}");
    println!(
        "cold_ns={} warm_ns={} turbo_retired={} instructions_executed={} iterations={} compiled_cold={} compiled_warm={} general_cold={} general_warm={} mxcsr={:#x}",
        cold_elapsed.as_nanos(),
        warm_elapsed.as_nanos(),
        cold_stats.retired,
        cold.instructions_executed,
        iters,
        cold_stats.compiled_blocks,
        warm_stats.compiled_blocks,
        cold_stats.general_steps,
        warm_stats.general_steps,
        machine.fp.as_ref().unwrap().sse.mxcsr
    );
}

#[cfg(unix)]
#[test]
fn fpsr_micro_iterations_rejects_invalid_values() {
    use std::os::unix::ffi::OsStringExt;
    assert_eq!(fpsr_micro_iterations(None), 30_000);
    assert_eq!(fpsr_micro_iterations(Some("3000000".into())), 3_000_000);
    for value in [
        "0".into(),
        "4000001".into(),
        "bad".into(),
        std::ffi::OsString::from_vec(vec![0xff]),
    ] {
        assert!(std::panic::catch_unwind(|| fpsr_micro_iterations(Some(value))).is_err());
    }
}

/// Diagnostic screening for the observed four-broadcast, two-load, 16-FP loop.
#[test]
#[ignore = "synthetic performance screening; run under nice -5"]
fn vex256_background_26_instruction_microbench() {
    use std::time::Instant;
    let iters = fpsr_micro_iterations(std::env::var_os("OD_FPSR_MICRO_ITERS")); // exact f32 accumulator remains below 2^24
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RCX, iters);
    let start = asm.bytes.len();
    for dst in [0, 9, 10, 11] {
        asm.enc_vex38(&[0x66], true, 0x18, dst, 0, Rm::M(RBX, 0), &[]);
    }
    for dst in [12, 13] {
        asm.enc_vex(&[], true, 0x28, dst, 0, Rm::M(RBX, 0), &[]);
    }
    // Fixture-only VEX3 register encoder: preserve the high r/m bit, which
    // the older two-byte VEX test helper cannot represent.
    for (opcode, dst, src1, src2) in [
        (0x59, 14, 12, 0),
        (0x58, 5, 14, 5),
        (0x59, 14, 12, 9),
        (0x58, 8, 14, 8),
        (0x59, 14, 12, 10),
        (0x58, 7, 14, 7),
        (0x59, 12, 11, 12),
        (0x58, 6, 12, 6),
        (0x59, 0, 13, 0),
        (0x58, 4, 0, 4),
        (0x59, 0, 13, 9),
        (0x58, 3, 0, 3),
        (0x59, 0, 13, 10),
        (0x58, 2, 0, 2),
        (0x59, 0, 13, 11),
        (0x58, 1, 0, 1),
    ] {
        let bytes = [
            0xc4,
            (u8::from(dst < 8) << 7) | 0x40 | (u8::from(src2 < 8) << 5) | 1,
            ((!src1 & 15) << 3) | 4,
            opcode,
            0xc0 | ((dst & 7) << 3) | (src2 & 7),
        ];
        let decoded = decode_all(CODE, &bytes).unwrap();
        match decoded[0].operation {
            od_isa::long_decode::Operation::VexFpArith {
                bits: 256,
                destination,
                src1: first,
                source: od_isa::long_decode::Sse3Source::Register(second),
                ..
            } => {
                assert_eq!((destination, first, second), (dst, src1, src2));
            }
            ref other => panic!("unexpected fixture decode: {other:?}"),
        }
        asm.raw(&bytes);
    }
    asm.raw(&[0x90, 0x90, 0x48, 0xff, 0xc9]); // two NOPs; DEC RCX
    let disp = start as i32 - (asm.bytes.len() as i32 + 6);
    asm.raw(&[0x0f, 0x85]);
    asm.raw(&disp.to_le_bytes()); // JNE
    asm.hlt();
    let code = asm.bytes;
    let mut machine = Machine::new(0xa75);
    machine.code(CODE, &code);
    machine.sse(29);
    machine.state.xcr0 = Some(0b111);
    machine.state.gpr[RBX as usize] = DATA;
    let one = 1.0f32.to_bits().to_le_bytes();
    put(&machine.bus, DATA, &one.repeat(8));
    let fp = machine.fp.as_mut().unwrap();
    fp.sse.mxcsr = 0x1f80;
    for reg in 0..16 {
        for lane in 0..4 {
            fp.sse.xmm[reg][lane * 4..lane * 4 + 4].copy_from_slice(&one);
            fp.sse.ymm_hi[reg][lane * 4..lane * 4 + 4].copy_from_slice(&one);
        }
    }
    let initial_state = machine.state.clone();
    let initial_fp = machine.fp.clone();
    let initial_defined = machine.defined;
    let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
    let diagnostic = std::env::var_os("OD_FPSR_MICRO_DIAG").is_some();
    if diagnostic {
        engine.get().enable_profile(false);
    }
    let t = Instant::now();
    let cold = run_turbo(&mut machine, engine.get(), iters * 26 + 10);
    let cold_elapsed = t.elapsed();
    let cold_stats = engine.get().stats.clone();
    let cold_state = machine.state.clone();
    let cold_fp = machine.fp.clone().unwrap();
    machine.state = initial_state;
    machine.fp = initial_fp;
    machine.defined = initial_defined;
    engine.get().stats = super::TurboStats::default();
    let t = Instant::now();
    let warm = run_turbo(&mut machine, engine.get(), iters * 26 + 10);
    let warm_elapsed = t.elapsed();
    let warm_stats = engine.get().stats.clone();
    if diagnostic {
        println!("{}", engine.get().report());
        println!(
            "final_mxcsr={:#x} code={:02x?}",
            machine.fp.as_ref().unwrap().sse.mxcsr,
            code
        );
        for reg in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14] {
            let fp = &machine.fp.as_ref().unwrap().sse;
            println!(
                "reg={reg} low={:02x?} high={:02x?}",
                fp.xmm[reg], fp.ymm_hi[reg]
            );
        }
    }
    assert_eq!(cold.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert_eq!(warm.exit, cold.exit);
    assert_eq!(cold.instructions_executed, warm.instructions_executed);
    assert_eq!(machine.state, cold_state);
    let fp = machine.fp.as_ref().unwrap();
    assert_eq!(fp.sse.xmm, cold_fp.sse.xmm);
    assert_eq!(fp.sse.ymm_hi, cold_fp.sse.ymm_hi);
    assert_eq!(fp.sse.mxcsr, cold_fp.sse.mxcsr);
    assert_eq!(cold_stats.retired, warm_stats.retired);
    assert_eq!(cold_stats.retired, iters * 26 + 1);
    assert_eq!(fp.sse.mxcsr, 0x1f80);
    let expected = ((iters + 1) as f32).to_bits().to_le_bytes();
    for reg in 1..=8 {
        for lane in 0..4 {
            assert_eq!(&fp.sse.xmm[reg][lane * 4..lane * 4 + 4], &expected);
            assert_eq!(&fp.sse.ymm_hi[reg][lane * 4..lane * 4 + 4], &expected);
        }
    }
    assert!(cold_stats.compiled_blocks > 0 && warm_stats.compiled_blocks == 0);
    assert!(
        cold_stats.general_steps <= 2 && warm_stats.general_steps <= 2,
        "cold={cold_stats:?}, warm={warm_stats:?}"
    );
    println!(
        "cold_ns={} warm_ns={} turbo_retired={} instructions_executed={} iterations={} compiled_cold={} compiled_warm={} general_cold={} general_warm={} mxcsr={:#x}",
        cold_elapsed.as_nanos(),
        warm_elapsed.as_nanos(),
        cold_stats.retired,
        cold.instructions_executed,
        iters,
        cold_stats.compiled_blocks,
        warm_stats.compiled_blocks,
        cold_stats.general_steps,
        warm_stats.general_steps,
        fp.sse.mxcsr
    );
}

/// TURBO_AVX A6 synthetic measurement (ignored; run explicitly with
/// `--ignored --nocapture`): a dense VEX.256 FP loop (ADD/MUL/SUB/CMP per
/// iteration, values stable at 1.0 so every form commits in template code)
/// under Turbo vs the general step, alternating rounds after a warmup,
/// medians reported. Preliminary on this host: no passwordless sudo, so
/// `nice -5` is unavailable (the same caveat as the S3 measurements in
/// `TURBO_SSE.md`); each round re-takes a pooled engine (block compile of
/// this small loop is negligible next to the iteration count).
#[test]
#[ignore = "synthetic benchmark: run explicitly with --ignored --nocapture"]
fn vex256_synthetic_bench() {
    use std::time::Instant;
    const ITERS: u64 = 300_000;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RCX, ITERS);
    let loop_start = asm.bytes.len();
    asm.enc_vex(&[], true, 0x58, 0, 1, Rm::R(2), &[]); // vaddps ymm0, ymm1, ymm2
    asm.enc_vex(&[], true, 0x59, 0, 0, Rm::R(1), &[]); // vmulps ymm0, ymm0, ymm1
    asm.enc_vex(&[], true, 0x5c, 0, 0, Rm::R(2), &[]); // vsubps ymm0, ymm0, ymm2
    asm.enc_vex(&[], true, 0xc2, 5, 0, Rm::R(2), &[1]); // vcmpps ymm5, ymm0, ymm2, 1
    asm.raw(&[0x48, 0xff, 0xc9]); // dec rcx
    let disp = loop_start as i32 - (asm.bytes.len() as i32 + 2);
    asm.raw(&[0x75, disp as i8 as u8]); // jnz loop
    asm.hlt();
    let program = asm.bytes.clone();
    let budget = ITERS * 6 + 10;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.sse(29);
        machine.state.xcr0 = Some(0b111);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        let one = 1.0f32.to_bits().to_le_bytes();
        let step = 0.001f32.to_bits().to_le_bytes();
        for lane in 0..4 {
            fp.sse.xmm[1][lane * 4..lane * 4 + 4].copy_from_slice(&one);
            fp.sse.ymm_hi[1][lane * 4..lane * 4 + 4].copy_from_slice(&one);
            fp.sse.xmm[2][lane * 4..lane * 4 + 4].copy_from_slice(&step);
            fp.sse.ymm_hi[2][lane * 4..lane * 4 + 4].copy_from_slice(&step);
        }
    };
    let run_turbo_round = |machine: &mut Machine, engine: &mut Engine| {
        let started = Instant::now();
        let report = run_turbo(machine, engine.get(), budget);
        let elapsed = started.elapsed();
        assert_eq!(
            report.exit,
            PagedCpl0SetExit::Run(RunExit::Halted),
            "{report:?}"
        );
        (elapsed, engine.get().stats.general_steps)
    };
    let run_general_round = |machine: &mut Machine| {
        let started = Instant::now();
        let report = run_reference(machine, budget);
        let elapsed = started.elapsed();
        assert_eq!(
            report.exit,
            PagedCpl0SetExit::Run(RunExit::Halted),
            "{report:?}"
        );
        elapsed
    };
    let check_final = |machine: &Machine| {
        let fp = machine.fp.as_ref().unwrap();
        for lane in 0..4 {
            assert_eq!(
                fp.sse.xmm[0][lane * 4..lane * 4 + 4],
                1.0f32.to_bits().to_le_bytes(),
                "low {lane}"
            );
            assert_eq!(
                fp.sse.ymm_hi[0][lane * 4..lane * 4 + 4],
                1.0f32.to_bits().to_le_bytes(),
                "high {lane}"
            );
        }
    };
    // Warmup (untimed): compile/translate once on each path.
    {
        let mut m = Machine::new(0xA63);
        prepare(&mut m);
        let mut e = Engine::take_order(&m, super::MemoryOrder::Relaxed);
        let (_, general_steps) = run_turbo_round(&mut m, &mut e);
        assert!(
            general_steps <= 2,
            "warmup turbo general_steps {general_steps}"
        );
        check_final(&m);
        let mut m = Machine::new(0xA63);
        prepare(&mut m);
        run_general_round(&mut m);
        check_final(&m);
    }
    let mut turbo_ms: Vec<f64> = Vec::new();
    let mut general_ms: Vec<f64> = Vec::new();
    for round in 0..5u32 {
        // Alternate the order to cancel drift (S3 methodology).
        let turbo_first = round % 2 == 0;
        let do_turbo = |turbo_ms: &mut Vec<f64>| {
            let mut m = Machine::new(0xA63);
            prepare(&mut m);
            let mut e = Engine::take_order(&m, super::MemoryOrder::Relaxed);
            let (elapsed, general_steps) = run_turbo_round(&mut m, &mut e);
            assert!(general_steps <= 2, "turbo general_steps {general_steps}");
            check_final(&m);
            turbo_ms.push(elapsed.as_secs_f64() * 1e3);
        };
        let do_general = |general_ms: &mut Vec<f64>| {
            let mut m = Machine::new(0xA63);
            prepare(&mut m);
            let elapsed = run_general_round(&mut m);
            check_final(&m);
            general_ms.push(elapsed.as_secs_f64() * 1e3);
        };
        if turbo_first {
            do_turbo(&mut turbo_ms);
            do_general(&mut general_ms);
        } else {
            do_general(&mut general_ms);
            do_turbo(&mut turbo_ms);
        }
    }
    let median = |values: &mut Vec<f64>| {
        values.sort_by(|a, b| a.partial_cmp(b).unwrap());
        values[values.len() / 2]
    };
    let (t_med, g_med) = (median(&mut turbo_ms), median(&mut general_ms));
    println!(
        "vex256 synthetic ({ITERS} iterations x 6 guest instr): turbo median {t_med:.1} ms {:?}, general median {g_med:.1} ms {:?}, ratio {:.2}x",
        turbo_ms,
        general_ms,
        g_med / t_med
    );
}

/// TURBO_AVX (VPBROADCASTQ) synthetic measurement (ignored; run explicitly
/// with `--ignored --nocapture`): a dense VPBROADCASTQ ymm loop (register
/// source, idempotent) under Turbo vs the general step, alternating rounds
/// after a warmup, medians reported. Same methodology and caveat as
/// `vex256_synthetic_bench`: preliminary on this host (no passwordless
/// sudo, so `nice -5` is unavailable); each round re-takes a pooled engine.
#[test]
#[ignore = "synthetic benchmark: run explicitly with --ignored --nocapture"]
fn vpbroadcastq_synthetic_bench() {
    use std::time::Instant;
    const ITERS: u64 = 300_000;
    let src_qword = 0x1122_3344_5566_7788u64;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RCX, ITERS);
    let loop_start = asm.bytes.len();
    asm.enc_vex38(&[0x66], true, 0x59, 0, 0, Rm::R(2), &[]); // vpbroadcastq ymm0, xmm2
    asm.raw(&[0x48, 0xff, 0xc9]); // dec rcx
    let disp = loop_start as i32 - (asm.bytes.len() as i32 + 2);
    asm.raw(&[0x75, disp as i8 as u8]); // jnz loop
    asm.hlt();
    let program = asm.bytes.clone();
    let budget = ITERS * 3 + 10;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.sse(29);
        machine.state.xcr0 = Some(0b111);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.xmm[2][..8].copy_from_slice(&src_qword.to_le_bytes());
        fp.sse.xmm[2][8..].copy_from_slice(&0xaabb_ccdd_eeff_0011u64.to_le_bytes());
        fp.sse.ymm_hi[2] = [0x5a; 16];
        fp.sse.xmm[0] = [0xaa; 16];
        fp.sse.ymm_hi[0] = [0xbb; 16];
    };
    let run_turbo_round = |machine: &mut Machine, engine: &mut Engine| {
        let started = Instant::now();
        let report = run_turbo(machine, engine.get(), budget);
        let elapsed = started.elapsed();
        assert_eq!(
            report.exit,
            PagedCpl0SetExit::Run(RunExit::Halted),
            "{report:?}"
        );
        (elapsed, engine.get().stats.general_steps)
    };
    let run_general_round = |machine: &mut Machine| {
        let started = Instant::now();
        let report = run_reference(machine, budget);
        let elapsed = started.elapsed();
        assert_eq!(
            report.exit,
            PagedCpl0SetExit::Run(RunExit::Halted),
            "{report:?}"
        );
        elapsed
    };
    let check_final = |machine: &Machine| {
        let fp = machine.fp.as_ref().unwrap();
        let expected = src_qword.to_le_bytes();
        for lane in 0..2 {
            assert_eq!(
                &fp.sse.xmm[0][lane * 8..lane * 8 + 8],
                &expected,
                "low lane {lane}"
            );
            assert_eq!(
                &fp.sse.ymm_hi[0][lane * 8..lane * 8 + 8],
                &expected,
                "high lane {lane}"
            );
        }
        assert_eq!(
            &fp.sse.xmm[2][..8],
            &expected,
            "source low qword is unchanged"
        );
    };
    // Warmup (untimed): compile/translate once on each path.
    {
        let mut m = Machine::new(0xA65);
        prepare(&mut m);
        let mut e = Engine::take_order(&m, super::MemoryOrder::Relaxed);
        let (_, general_steps) = run_turbo_round(&mut m, &mut e);
        assert!(
            general_steps <= 2,
            "warmup turbo general_steps {general_steps}"
        );
        check_final(&m);
        let mut m = Machine::new(0xA65);
        prepare(&mut m);
        run_general_round(&mut m);
        check_final(&m);
    }
    let mut turbo_ms: Vec<f64> = Vec::new();
    let mut general_ms: Vec<f64> = Vec::new();
    for round in 0..5u32 {
        // Alternate the order to cancel drift (S3 methodology).
        let turbo_first = round % 2 == 0;
        let do_turbo = |turbo_ms: &mut Vec<f64>| {
            let mut m = Machine::new(0xA65);
            prepare(&mut m);
            let mut e = Engine::take_order(&m, super::MemoryOrder::Relaxed);
            let (elapsed, general_steps) = run_turbo_round(&mut m, &mut e);
            assert!(general_steps <= 2, "turbo general_steps {general_steps}");
            check_final(&m);
            turbo_ms.push(elapsed.as_secs_f64() * 1e3);
        };
        let do_general = |general_ms: &mut Vec<f64>| {
            let mut m = Machine::new(0xA65);
            prepare(&mut m);
            let elapsed = run_general_round(&mut m);
            check_final(&m);
            general_ms.push(elapsed.as_secs_f64() * 1e3);
        };
        if turbo_first {
            do_turbo(&mut turbo_ms);
            do_general(&mut general_ms);
        } else {
            do_general(&mut general_ms);
            do_turbo(&mut turbo_ms);
        }
    }
    let median = |values: &mut Vec<f64>| {
        values.sort_by(|a, b| a.partial_cmp(b).unwrap());
        values[values.len() / 2]
    };
    let (t_med, g_med) = (median(&mut turbo_ms), median(&mut general_ms));
    println!(
        "vpbroadcastq synthetic ({ITERS} iterations x 3 guest instr): turbo median {t_med:.1} ms {:?}, general median {g_med:.1} ms {:?}, ratio {:.2}x",
        turbo_ms,
        general_ms,
        g_med / t_med
    );
}

/// REPNE SCAS + REP LODS synthetic measurement (ignored; run explicitly with
/// `--ignored --nocapture`): a dense loop of short scans/loads (16 zero bytes:
/// REPNE SCASB never matches 0xFF, REP LODSB loads them) under Turbo vs the
/// general step, alternating rounds after a warmup, medians reported. Same
/// methodology and caveat as `vex256_synthetic_bench`: preliminary on this
/// host (no passwordless sudo, so `nice -5` is unavailable).
#[test]
#[ignore = "synthetic benchmark: run explicitly with --ignored --nocapture"]
fn rep_strings_synthetic_bench() {
    use std::time::Instant;
    const ITERS: u64 = 50_000;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RBX, DATA);
    asm.mov_imm(R8, ITERS);
    let loop_start = asm.bytes.len();
    asm.raw(&[0x48, 0x8d, 0x3b]); // lea rdi, [rbx]
    asm.raw(&[0xb9, 16, 0, 0, 0]); // mov ecx, 16
    asm.raw(&[0xb0, 0xff]); // mov al, 0xff
    asm.raw(&[0xf2, 0xae]); // repne scasb (no match in the zeroed buffer)
    asm.raw(&[0x48, 0x8d, 0x33]); // lea rsi, [rbx]
    asm.raw(&[0xb9, 16, 0, 0, 0]); // mov ecx, 16
    asm.raw(&[0xf3, 0xac]); // rep lodsb
    asm.raw(&[0x49, 0xff, 0xc8]); // dec r8
    let disp = loop_start as i32 - (asm.bytes.len() as i32 + 2);
    asm.raw(&[0x75, disp as i8 as u8]); // jnz loop
    asm.hlt();
    let program = asm.bytes.clone();
    let budget = ITERS * 9 + 10;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        put(&machine.bus, DATA, &[0u8; 64]);
    };
    let run_turbo_round = |machine: &mut Machine, engine: &mut Engine| {
        let started = Instant::now();
        let report = run_turbo(machine, engine.get(), budget);
        let elapsed = started.elapsed();
        assert_eq!(
            report.exit,
            PagedCpl0SetExit::Run(RunExit::Halted),
            "{report:?}"
        );
        (elapsed, engine.get().stats.general_steps)
    };
    let run_general_round = |machine: &mut Machine| {
        let started = Instant::now();
        let report = run_reference(machine, budget);
        let elapsed = started.elapsed();
        assert_eq!(
            report.exit,
            PagedCpl0SetExit::Run(RunExit::Halted),
            "{report:?}"
        );
        elapsed
    };
    let check_final = |machine: &Machine| {
        assert_eq!(machine.state.gpr[Register::Rax as usize] & 0xff, 0);
        assert_eq!(machine.state.gpr[Register::Rcx as usize], 0);
        assert_eq!(machine.state.gpr[Register::Rsi as usize], DATA + 16);
        assert_eq!(machine.state.gpr[Register::Rdi as usize], DATA + 16);
        assert_eq!(machine.state.gpr[Register::R8 as usize], 0);
    };
    // Warmup (untimed): compile/translate once on each path.
    {
        let mut m = Machine::new(0xB20);
        prepare(&mut m);
        let mut e = Engine::take_order(&m, super::MemoryOrder::Relaxed);
        let (_, general_steps) = run_turbo_round(&mut m, &mut e);
        assert!(
            general_steps <= 2,
            "warmup turbo general_steps {general_steps}"
        );
        check_final(&m);
        let mut m = Machine::new(0xB20);
        prepare(&mut m);
        run_general_round(&mut m);
        check_final(&m);
    }
    let mut turbo_ms: Vec<f64> = Vec::new();
    let mut general_ms: Vec<f64> = Vec::new();
    for round in 0..5u32 {
        // Alternate the order to cancel drift (S3 methodology).
        let turbo_first = round % 2 == 0;
        let do_turbo = |turbo_ms: &mut Vec<f64>| {
            let mut m = Machine::new(0xB20);
            prepare(&mut m);
            let mut e = Engine::take_order(&m, super::MemoryOrder::Relaxed);
            let (elapsed, general_steps) = run_turbo_round(&mut m, &mut e);
            assert!(general_steps <= 2, "turbo general_steps {general_steps}");
            check_final(&m);
            turbo_ms.push(elapsed.as_secs_f64() * 1e3);
        };
        let do_general = |general_ms: &mut Vec<f64>| {
            let mut m = Machine::new(0xB20);
            prepare(&mut m);
            let elapsed = run_general_round(&mut m);
            check_final(&m);
            general_ms.push(elapsed.as_secs_f64() * 1e3);
        };
        if turbo_first {
            do_turbo(&mut turbo_ms);
            do_general(&mut general_ms);
        } else {
            do_general(&mut general_ms);
            do_turbo(&mut turbo_ms);
        }
    }
    let median = |values: &mut Vec<f64>| {
        values.sort_by(|a, b| a.partial_cmp(b).unwrap());
        values[values.len() / 2]
    };
    let (t_med, g_med) = (median(&mut turbo_ms), median(&mut general_ms));
    println!(
        "rep strings synthetic ({ITERS} iterations x 9 guest instr): turbo median {t_med:.1} ms {:?}, general median {g_med:.1} ms {:?}, ratio {:.2}x",
        turbo_ms,
        general_ms,
        g_med / t_med
    );
}

/// TURBO_AVX A5 completion: a VEX.128 template also exits before the
/// instruction when a modelled XCR0 lacks SSE or YMM (the general step's #UD;
/// VEX.128 forms zero bits 255:128, so YMM is required at 128 bits too), and
/// commits with both enabled.
#[test]
fn vex128_xcr0_sse_gate_matches_the_general_step() {
    let code: &[u8] = &[0xc5, 0xf0, 0x58, 0xc1]; // vaddps xmm0, xmm1, xmm1
    for (xcr0, commits) in [
        (0b111u64, true),
        (0b011, false),
        (0b001, false),
        (0b101, false),
    ] {
        let placed = code.to_vec();
        let prog = code.to_vec();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            machine.state.xcr0 = Some(xcr0);
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            fp.sse.xmm[1] = [1.0f32.to_bits().to_le_bytes().as_slice(), &[0; 12]]
                .concat()
                .try_into()
                .unwrap();
        };
        let out = Case::new("vex xcr0 sse gate", 0xA64, &prepare)
            .program(&prog)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(
            out.stats.retired,
            u64::from(commits),
            "xcr0={xcr0:#b}: {:?}",
            out.stats
        );
    }
}

/// TURBO_AVX A6: the VEX.128 FP families in generated code.
#[test]
fn vex128_forms_match_the_general_step() {
    // sse_vex256 22/23 (VSQRTPS/PD memory): the random memory floats include a
    // negative element in every run, so the host invalid exception bails to the
    // general step by design (as for sse_fp 7); the directed cases below pin the
    // committing path with non-negative data.
    check_templates_except(
        &["sse_vex128", "sse_vex256"],
        12,
        &["sse_vex256 22", "sse_vex256 23"],
    );
    check_templates_at_order(&["sse_vex128"], 6, &[], false, super::MemoryOrder::Tso);
}

#[test]
fn vex_pinsrd_uses_general_step_and_matches_the_reference() {
    check_templates(&["vex_pinsrd"], 8);
}

/// TURBO_AVX A6 (256-bit): directed VEX.256 FP cases commit in generated code
/// (register and 32-byte-aligned memory sources, both lanes live), including
/// VSQRTPS/PD from memory with non-negative operands.
#[test]
fn vex256_directed_cases_match_the_general_step() {
    let words = |words: [u32; 4]| {
        let mut bytes = [0u8; 16];
        for (lane, word) in words.iter().enumerate() {
            bytes[4 * lane..4 * lane + 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    let dwords = |words: [u64; 2]| {
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&words[0].to_le_bytes());
        bytes[8..].copy_from_slice(&words[1].to_le_bytes());
        bytes
    };
    let xmm1 = words([
        1.5f32.to_bits(),
        (-2.5f32).to_bits(),
        3.0f32.to_bits(),
        4.0f32.to_bits(),
    ]);
    let hi1 = words([
        0.5f32.to_bits(),
        2.5f32.to_bits(),
        (-3.0f32).to_bits(),
        1.0f32.to_bits(),
    ]);
    let xmm2 = words([
        10.0f32.to_bits(),
        20.0f32.to_bits(),
        30.0f32.to_bits(),
        40.0f32.to_bits(),
    ]);
    let hi2 = words([
        (-1.0f32).to_bits(),
        0.25f32.to_bits(),
        8.0f32.to_bits(),
        (-0.5f32).to_bits(),
    ]);
    let pd1 = dwords([1.5f64.to_bits(), (-2.5f64).to_bits()]);
    let pd1_hi = dwords([3.0f64.to_bits(), 4.0f64.to_bits()]);
    let pd2 = dwords([10.0f64.to_bits(), 20.0f64.to_bits()]);
    let pd2_hi = dwords([30.0f64.to_bits(), 40.0f64.to_bits()]);
    // Memory images: three 32-byte blocks at DATA_PTR, +0x20, +0x40.
    let block = |lo: [u32; 4], hi: [u32; 4]| -> [u64; 4] {
        let b = [words(lo), words(hi)];
        [
            u64::from_le_bytes(b[0][..8].try_into().unwrap()),
            u64::from_le_bytes(b[0][8..].try_into().unwrap()),
            u64::from_le_bytes(b[1][..8].try_into().unwrap()),
            u64::from_le_bytes(b[1][8..].try_into().unwrap()),
        ]
    };
    let sqrt_mem = block(
        [
            4.0f32.to_bits(),
            9.0f32.to_bits(),
            16.0f32.to_bits(),
            25.0f32.to_bits(),
        ],
        [
            0.25f32.to_bits(),
            1.0f32.to_bits(),
            100.0f32.to_bits(),
            2.0f32.to_bits(),
        ],
    );
    let cmp_mem = block(
        [
            1.0f32.to_bits(),
            5.0f32.to_bits(),
            (-1.0f32).to_bits(),
            3.0f32.to_bits(),
        ],
        [
            7.0f32.to_bits(),
            (-2.0f32).to_bits(),
            0.0f32.to_bits(),
            3.0f32.to_bits(),
        ],
    );
    let mem40: [u64; 4] = [
        u64::from_le_bytes(pd2[..8].try_into().unwrap()),
        u64::from_le_bytes(pd2[8..].try_into().unwrap()),
        u64::from_le_bytes(pd2_hi[..8].try_into().unwrap()),
        u64::from_le_bytes(pd2_hi[8..].try_into().unwrap()),
    ];
    let cases: Vec<(&str, Vec<u8>, u64, [u8; 16], [u8; 16], [u8; 16], [u8; 16])> = {
        let mut mk = |prefix: &[u8], op: u8, dst: u8, src1: u8, rm: Rm, imm: &[u8]| {
            let mut asm = Asm::new(CODE);
            asm.enc_vex(prefix, true, op, dst, src1, rm, imm);
            asm.bytes
        };
        vec![
            (
                "vaddps ymm0,ymm1,ymm2",
                mk(&[], 0x58, 0, 1, Rm::R(2), &[]),
                0xA600,
                xmm1,
                hi1,
                xmm2,
                hi2,
            ),
            (
                "vaddps ymm3,ymm1,[rbx]",
                mk(&[], 0x58, 3, 1, Rm::M(RBX, 0), &[]),
                0xA601,
                xmm1,
                hi1,
                xmm2,
                hi2,
            ),
            (
                "vsqrtps ymm6,[rbx]",
                mk(&[], 0x51, 6, 0, Rm::M(RBX, 0), &[]),
                0xA602,
                xmm1,
                hi1,
                xmm2,
                hi2,
            ),
            (
                "vsqrtpd ymm7,ymm2",
                mk(&[0x66], 0x51, 7, 0, Rm::R(2), &[]),
                0xA603,
                pd2,
                pd2_hi,
                pd2,
                pd2_hi,
            ),
            (
                "vcmpps ymm8,ymm1,[rbx+0x20],6",
                mk(&[], 0xc2, 8, 1, Rm::M(RBX, 0x20), &[6]),
                0xA604,
                xmm1,
                hi1,
                xmm2,
                hi2,
            ),
            (
                "vmulpd ymm9,ymm1,[rbx+0x40]",
                mk(&[0x66], 0x59, 9, 1, Rm::M(RBX, 0x40), &[]),
                0xA605,
                pd1,
                pd1_hi,
                pd2,
                pd2_hi,
            ),
        ]
    };
    for (name, code, seed, src1_lo, src1_hi, src2_lo, src2_hi) in cases {
        let placed = code.clone();
        let sqrt_mem = sqrt_mem;
        let cmp_mem = cmp_mem;
        let mem40 = mem40;
        let (xmm2c, hi2c) = (src2_lo, src2_hi);
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            machine.state.gpr[Register::Rbx as usize] = DATA_PTR;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            fp.sse.xmm[0] = [0xAA; 16];
            fp.sse.xmm[1] = src1_lo;
            fp.sse.xmm[2] = xmm2c;
            fp.sse.ymm_hi[0] = [0xBB; 16];
            fp.sse.ymm_hi[1] = src1_hi;
            fp.sse.ymm_hi[2] = hi2c;
            for (i, q) in sqrt_mem.iter().enumerate() {
                put_qword(&machine.bus, DATA_PTR + 8 * i as u64, *q);
            }
            for (i, q) in cmp_mem.iter().enumerate() {
                put_qword(&machine.bus, DATA_PTR + 0x20 + 8 * i as u64, *q);
            }
            for (i, q) in mem40.iter().enumerate() {
                put_qword(&machine.bus, DATA_PTR + 0x40 + 8 * i as u64, *q);
            }
        };
        let out = Case::new(name, seed, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 1, "{name}: {:?}", out.report);
        assert_eq!(out.stats.retired, 1, "{name}: {:?}", out.stats);
    }
}

/// VPBROADCASTQ commits in generated code (Turbo AVX broadcast template).
/// Pin its full YMM result independently of the interpreter/Turbo state
/// comparison, and that no general step was needed.
#[test]
fn vex256_pbroadcastq_commits_in_template_and_writes_all_lanes() {
    let code = [0xc4, 0xe2, 0x7d, 0x59, 0xc2]; // vpbroadcastq ymm0, xmm2
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(29);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.xmm[2][..8].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
        fp.sse.xmm[2][8..].copy_from_slice(&0xaabb_ccdd_eeff_0011u64.to_le_bytes());
        fp.sse.ymm_hi[2] = [0x5a; 16];
        fp.sse.xmm[0] = [0xaa; 16];
        fp.sse.ymm_hi[0] = [0xbb; 16];
    };
    let outcome = Case::new("vpbroadcastq ymm0, xmm2", 0xB06, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();

    let expected = [
        0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22,
        0x11, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33,
        0x22, 0x11,
    ];
    let sse = &outcome.turbo.fp.as_ref().unwrap().sse;
    assert_eq!(&sse.xmm[0][..], &expected[..16]);
    assert_eq!(&sse.ymm_hi[0][..], &expected[16..]);
    assert_eq!(outcome.retired, 1);
    assert_eq!(
        outcome.stats.general_steps, 0,
        "must commit in the template: {:?}",
        outcome.stats
    );
}

#[test]
fn vex256_broadcastss_memory_matches_general_step() {
    for dst in [0u8, 9, 15] {
        for &(address, unmap_next) in &[
            (DATA + 0x31, false),
            (DATA + 0xffc, true),
            (DATA + 0xffe, false),
        ] {
            let mut asm = Asm::new(CODE);
            asm.enc_vex38(&[0x66], true, 0x18, dst, 0, Rm::M(RBX, 0), &[]);
            let code = asm.bytes;
            for user in [false, true] {
                for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, &code);
                        machine.sse(73);
                        machine.state.gpr[RBX as usize] = address;
                        machine.fp.as_mut().unwrap().sse.xmm[usize::from(dst)] = [0xaa; 16];
                        machine.fp.as_mut().unwrap().sse.ymm_hi[usize::from(dst)] = [0xbb; 16];
                        put(&machine.bus, address, &0x7fc1_2345u32.to_le_bytes());
                        if unmap_next {
                            put_qword(&machine.bus, PT_A + ((DATA + 0x1000) / 0x1000) * 8, 0);
                        }
                    };
                    let mut case = Case::new("vbroadcastss m32", 73, &prepare)
                        .program(&code)
                        .budget(1)
                        .calls(1)
                        .fresh()
                        .memory_order(order);
                    if user {
                        case = case.user();
                    }
                    let out = case.check();
                    assert_eq!(
                        out.retired, 1,
                        "{address:#x} dst={dst} user={user} {order:?}"
                    );
                    assert_eq!(
                        out.stats.general_steps, 0,
                        "{address:#x} dst={dst} user={user} {order:?}"
                    );
                    let sse = &out.turbo.fp.as_ref().unwrap().sse;
                    let expected = 0x7fc1_2345u32.to_le_bytes().repeat(4);
                    assert_eq!(sse.xmm[usize::from(dst)].as_slice(), expected);
                    assert_eq!(sse.ymm_hi[usize::from(dst)].as_slice(), expected);
                }
            }
        }
    }
}

#[test]
fn vex256_broadcastss_memory_fault_and_device_match_general_step() {
    let mut asm = Asm::new(CODE);
    asm.enc_vex38(&[0x66], true, 0x18, 9, 0, Rm::M(RBX, 0), &[]);
    asm.hlt();
    let code = asm.bytes;
    for &(address, fault) in &[
        (UNMAPPED, true),
        (MMIO_LINEAR + 0x40, false),
        (DATA + 0xffd, true),
        (0x0000_8000_0000_0000, true),
        (SUPERVISOR + 0x30, false),
    ] {
        for user in [false, true] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.sse(75);
                machine.idt();
                machine.state.gpr[RBX as usize] = address;
                machine.fp.as_mut().unwrap().sse.xmm[9] = [0xaa; 16];
                machine.fp.as_mut().unwrap().sse.ymm_hi[9] = [0xbb; 16];
                if address == DATA + 0xffd {
                    put_qword(&machine.bus, PT_A + ((DATA + 0x1000) / 0x1000) * 8, 0);
                }
            };
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let mut case = Case::new("vbroadcastss fault/device", 75, &prepare)
                    .program(&code)
                    .budget(2)
                    .calls(1)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                if fault || (address == SUPERVISOR + 0x30 && user) {
                    let sse = &out.turbo.fp.as_ref().unwrap().sse;
                    assert_eq!(sse.xmm[9], [0xaa; 16]);
                    assert_eq!(sse.ymm_hi[9], [0xbb; 16]);
                }
            }
        }
    }
}

#[test]
fn vex256_broadcastss_observed_encodings_and_bits() {
    let cases: [(&[u8], u8); 4] = [
        (&[0xc4, 0x82, 0x7d, 0x18, 0x04, 0x0c], 0),
        (&[0xc4, 0x02, 0x7d, 0x18, 0x0c, 0x0a], 9),
        (&[0xc4, 0x22, 0x7d, 0x18, 0x14, 0x0b], 10),
        (&[0xc4, 0x02, 0x7d, 0x18, 0x1c, 0x08], 11),
    ];
    for (code, dst) in cases {
        for value in [0x7fc1_2345u32, 0x0000_0001, 0x8000_0000, 0xff80_0000] {
            for user in [false, true] {
                for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, code);
                        machine.sse(79);
                        for reg in [RBX, 8, 10, 12] {
                            machine.state.gpr[usize::from(reg)] = DATA;
                        }
                        machine.state.gpr[9] = 0;
                        put(&machine.bus, DATA, &value.to_le_bytes());
                    };
                    let mut case = Case::new("vbroadcastss observed", 79, &prepare)
                        .program(code)
                        .budget(1)
                        .calls(1)
                        .fresh()
                        .memory_order(order);
                    if user {
                        case = case.user();
                    }
                    let out = case.check();
                    assert_eq!(out.retired, 1);
                    assert_eq!(out.stats.general_steps, 0);
                    let sse = &out.turbo.fp.as_ref().unwrap().sse;
                    let expected = value.to_le_bytes().repeat(4);
                    assert_eq!(sse.xmm[usize::from(dst)].as_slice(), expected);
                    assert_eq!(sse.ymm_hi[usize::from(dst)].as_slice(), expected);
                }
            }
        }
    }
}

#[test]
fn vex256_broadcastss_gates_precede_memory_access() {
    let code = [0xc4, 0xe2, 0x7d, 0x18, 0x03]; // vbroadcastss ymm0, [rbx]
    for gate in ["ts", "em", "osfxsr", "osxsave", "xcr0_sse", "xcr0_ymm"] {
        for user in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(81);
                    machine.idt();
                    machine.state.gpr[RBX as usize] = UNMAPPED;
                    match gate {
                        "ts" => machine.state.cr0 = machine.state.cr0.map(|v| v | (1 << 3)),
                        "em" => machine.state.cr0 = machine.state.cr0.map(|v| v | (1 << 2)),
                        "osfxsr" => machine.state.cr4 = machine.state.cr4.map(|v| v & !CR4_OSFXSR),
                        "osxsave" => machine.state.cr4 = machine.state.cr4.map(|v| v & !(1 << 18)),
                        "xcr0_sse" => machine.state.xcr0 = Some(0b101),
                        _ => machine.state.xcr0 = Some(0b011),
                    }
                };
                let mut case = Case::new(gate, 81, &prepare)
                    .program(&code)
                    .budget(1)
                    .calls(1)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                assert_eq!(out.stats.retired, 0, "{gate} user={user} {order:?}");
            }
        }
    }
}

#[test]
fn vex256_broadcastss_dirty_home_and_warm_tlb() {
    // PADDD dirties xmm0, two broadcasts reuse the same translation, and MOVAPS consumes the home.
    let code = [
        0x66, 0x0f, 0xfe, 0xc1, 0xc4, 0xe2, 0x7d, 0x18, 0x03, 0xc4, 0xe2, 0x7d, 0x18, 0x03, 0x0f,
        0x28, 0xd0,
    ];
    for user in [false, true] {
        for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.sse(83);
                machine.state.gpr[RBX as usize] = DATA + 3;
                put(&machine.bus, DATA + 3, &0xdead_beefu32.to_le_bytes());
            };
            let mut case = Case::new("vbroadcastss dirty home", 83, &prepare)
                .program(&code)
                .budget(4)
                .calls(1)
                .fresh()
                .memory_order(order);
            if user {
                case = case.user();
            }
            let out = case.check();
            assert_eq!(out.retired, 4);
            assert_eq!(out.stats.general_steps, 0);
            let sse = &out.turbo.fp.as_ref().unwrap().sse;
            let expected = 0xdead_beefu32.to_le_bytes().repeat(4);
            assert_eq!(sse.xmm[0].as_slice(), expected);
            assert_eq!(sse.ymm_hi[0].as_slice(), expected);
            assert_eq!(sse.xmm[2].as_slice(), expected);
        }
    }
}

#[test]
fn vex_broadcastss_other_forms_remain_general() {
    let mut reg = Asm::new(CODE);
    reg.enc_vex38(&[0x66], true, 0x18, 0, 0, Rm::R(2), &[]);
    let mut narrow = Asm::new(CODE);
    narrow.enc_vex38(&[0x66], false, 0x18, 0, 0, Rm::M(RBX, 0), &[]);
    let segmented = vec![0x64, 0xc4, 0xe2, 0x7d, 0x18, 0x03];
    for code in [reg.bytes, narrow.bytes, segmented] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(87);
            machine.state.gpr[RBX as usize] = DATA;
            machine.state.fs_base = 0;
            machine.fp.as_mut().unwrap().sse.xmm[0] = [0xaa; 16];
            machine.fp.as_mut().unwrap().sse.ymm_hi[0] = [0xbb; 16];
            put(&machine.bus, DATA, &0x1234_5678u32.to_le_bytes());
        };
        let out = Case::new("vbroadcastss fallback", 87, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        // The existing general path reports Unsupported for this FS+VEX sequence.
        assert_eq!(out.retired, u64::from(code[0] != 0x64), "{code:02x?}");
        assert_eq!(out.stats.general_steps, 1, "{code:02x?}");
        if code[0] == 0x64 {
            assert_eq!(out.report.exit, "Run(Unsupported { opcode: 196 })");
            assert_eq!(out.report.delivered, (0, 0, 0));
            assert_eq!(out.state.rip, CODE);
            assert_eq!(out.turbo.fp.as_ref().unwrap().sse.xmm[0], [0xaa; 16]);
            assert_eq!(out.turbo.fp.as_ref().unwrap().sse.ymm_hi[0], [0xbb; 16]);
        }
    }
}

#[test]
fn vex256_broadcastss_crossing_fault_reports_precise_page_and_rip() {
    let code = [0xc4, 0xe2, 0x7d, 0x18, 0x03, 0xf4];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(85);
        machine.idt();
        machine.state.gpr[RBX as usize] = DATA + 0xffd;
        machine.fp.as_mut().unwrap().sse.xmm[0] = [0xaa; 16];
        machine.fp.as_mut().unwrap().sse.ymm_hi[0] = [0xbb; 16];
        put_qword(&machine.bus, PT_A + ((DATA + 0x1000) / 0x1000) * 8, 0);
    };
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let out = Case::new("vbroadcastss precise pf", 85, &prepare)
            .program(&code)
            .budget(100)
            .calls(1)
            .fresh()
            .memory_order(order)
            .check();
        assert_eq!(out.report.delivered.1, 1);
        assert_eq!(delivered_page_fault(&out), (0, CODE, Some(DATA + 0x1000)));
        assert_eq!(out.turbo.fp.as_ref().unwrap().sse.xmm[0], [0xaa; 16]);
        assert_eq!(out.turbo.fp.as_ref().unwrap().sse.ymm_hi[0], [0xbb; 16]);
    }
}

/// TURBO_AVX (VPBROADCASTQ): the four width/source forms commit in generated
/// code and match the general step (the differential check), including the
/// `dst == src` alias, an unaligned m64 source, an m64 source crossing a
/// page boundary through the scalar load stub, and the modelled-XCR0 gates
/// (128-bit forms zero YMM state, so SSE|YMM are required there too).
#[test]
fn vex_pbroadcastq_directed_cases_match_the_general_step() {
    let src_qword = 0x1122_3344_5566_7788u64;
    // (name, code, seed, dst_reg, mem_disp: Some(displacement) for [rbx+disp])
    let mut cases: Vec<(&str, Vec<u8>, u64, u8, Option<i32>)> = Vec::new();
    for (label, l256) in [("128", false), ("256", true)] {
        let mut asm = Asm::new(CODE);
        asm.enc_vex38(&[0x66], l256, 0x59, 0, 0, Rm::R(2), &[]);
        cases.push((label, asm.bytes.clone(), 0xB10, 0, None));
        let mut asm = Asm::new(CODE);
        asm.enc_vex38(&[0x66], l256, 0x59, 0, 0, Rm::M(RBX, 0), &[]);
        cases.push((label, asm.bytes.clone(), 0xB11, 0, Some(0)));
    }
    // Alias: vpbroadcastq ymm2, xmm2 (destination is the source register).
    let mut asm = Asm::new(CODE);
    asm.enc_vex38(&[0x66], true, 0x59, 2, 0, Rm::R(2), &[]);
    cases.push(("alias", asm.bytes.clone(), 0xB12, 2, None));
    // Unaligned m64 source: [rbx+1].
    let mut asm = Asm::new(CODE);
    asm.enc_vex38(&[0x66], true, 0x59, 0, 0, Rm::M(RBX, 1), &[]);
    cases.push(("unaligned", asm.bytes.clone(), 0xB13, 0, Some(1)));
    for (label, code, seed, dst, mem_disp) in cases {
        let placed = code.clone();
        let prog = code.clone();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            machine.state.gpr[Register::Rbx as usize] = DATA;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            fp.sse.xmm[2][..8].copy_from_slice(&src_qword.to_le_bytes());
            fp.sse.xmm[2][8..].copy_from_slice(&0xaabb_ccdd_eeff_0011u64.to_le_bytes());
            fp.sse.ymm_hi[2] = [0x5a; 16];
            // The alias case (dst == src == 2) must keep the distinctive
            // source pattern: the 0xAA sentinel would overwrite it and hide
            // a capture-after-overwrite bug.
            if dst != 2 {
                fp.sse.xmm[dst as usize] = [0xaa; 16];
                fp.sse.ymm_hi[dst as usize] = [0xbb; 16];
            }
            // Distinct bytes: the qword at DATA+1 is not src_qword.
            for (i, q) in [0x0807_0605_0403_0201u64, 0x100f_0e0d_0c0b_0a09]
                .iter()
                .enumerate()
            {
                put_qword(&machine.bus, DATA + 8 * i as u64, *q);
            }
        };
        let out = Case::new(label, seed, &prepare)
            .program(&prog)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 1, "{label}: {:?}", out.report);
        assert_eq!(
            out.stats.general_steps, 0,
            "{label}: must commit in the template: {:?}",
            out.stats
        );
        if dst == 2 {
            // dst == src == 2: every lane is the captured low qword, which
            // pins both the lane selection and capture-before-overwrite.
            let expected = src_qword.to_le_bytes();
            let sse = &out.turbo.fp.as_ref().unwrap().sse;
            assert_eq!(&sse.xmm[2][..8], &expected, "alias low lane 0");
            assert_eq!(&sse.xmm[2][8..], &expected, "alias low lane 1");
            assert_eq!(&sse.ymm_hi[2][..8], &expected, "alias high lane 0");
            assert_eq!(&sse.ymm_hi[2][8..], &expected, "alias high lane 1");
        }
        let _ = mem_disp;
    }

    // Faulting m64 source (unmapped page): the template must leave the
    // instruction to the general step with the destination untouched; the
    // differential check pins Turbo == reference (fault delivery included).
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RBX, UNMAPPED);
    asm.enc_vex38(&[0x66], true, 0x59, 0, 0, Rm::M(RBX, 0), &[]);
    asm.raw(&filler(RAX));
    asm.hlt();
    let program = asm.bytes.clone();
    let placed = program.clone();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        machine.idt();
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.xmm[0] = [0xaa; 16];
        fp.sse.ymm_hi[0] = [0xbb; 16];
    };
    let (relaxed, tso) = Case::new("vpbroadcastq unmapped", 0xB16, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        let sse = &outcome.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(sse.xmm[0], [0xaa; 16], "dst low untouched on fault");
        assert_eq!(sse.ymm_hi[0], [0xbb; 16], "dst high untouched on fault");
    }

    // Page-crossing m64 source at DATA+0xFFC: bytes 05..0C across the boundary.
    let mut asm = Asm::new(CODE);
    asm.enc_vex38(&[0x66], true, 0x59, 0, 0, Rm::M(RBX, 0), &[]);
    let code = asm.bytes.clone();
    let placed = code.clone();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        machine.state.gpr[Register::Rbx as usize] = DATA + 0xFFC;
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.xmm[0] = [0xaa; 16];
        fp.sse.ymm_hi[0] = [0xbb; 16];
        put_qword(&machine.bus, DATA + 0xFF8, 0x0807_0605_0403_0201);
        put_qword(&machine.bus, DATA + 0x1000, 0x100f_0e0d_0c0b_0a09);
    };
    let out = Case::new("vpbroadcastq crossing", 0xB14, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.retired, 1, "{:?}", out.report);
    assert_eq!(
        out.stats.general_steps, 0,
        "crossing load must resume in the template: {:?}",
        out.stats
    );
    let expected = 0x0c0b_0a09_0807_0605u64.to_le_bytes();
    let sse = &out.turbo.fp.as_ref().unwrap().sse;
    assert_eq!(&sse.xmm[0][..8], &expected[..], "low lane 0");
    assert_eq!(&sse.xmm[0][8..], &expected[..], "low lane 1");
    assert_eq!(&sse.ymm_hi[0][..8], &expected[..], "high lane 0");
    assert_eq!(&sse.ymm_hi[0][8..], &expected[..], "high lane 1");

    // Modelled-XCR0 gates: a missing SSE or YMM bit exits before the
    // instruction at both widths; with both set the template commits.
    for (l256, xcr0, commits) in [
        (true, 0b111u64, true),
        (true, 0b011, false),
        (true, 0b101, false),
        (false, 0b111, true),
        (false, 0b011, false),
        (false, 0b001, false),
    ] {
        let mut asm = Asm::new(CODE);
        asm.enc_vex38(&[0x66], l256, 0x59, 0, 0, Rm::R(2), &[]);
        let code = asm.bytes.clone();
        let placed = code.clone();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.sse(29);
            machine.state.xcr0 = Some(xcr0);
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            fp.sse.xmm[2][..8].copy_from_slice(&src_qword.to_le_bytes());
        };
        let out = Case::new("vpbroadcastq xcr0 gate", 0xB15, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(
            out.stats.retired,
            u64::from(commits),
            "l256={l256} xcr0={xcr0:#b}: {:?}",
            out.stats
        );
    }
}

/// ISSUE-858: a crossing access whose range exits the top of the address
/// space must be refused by the crossing helpers (the general step's
/// checked range arithmetic rejects it before any state change), not
/// wrapped onto linear page 0. Both the scalar m64 path
/// (`cross_page_access`, reached here through VPBROADCASTQ) and the 16-byte
/// path (`lanes`/`read128`, reached through PCMPISTRI memory) are pinned
/// differentially with the top canonical page and page 0 mapped to
/// distinct RAM frames.
#[test]
fn top_canonical_crossing_accesses_match_the_general_step() {
    const TOP_PAGE: u64 = 0xFFFF_FFFF_FFFF_F000;
    const TOP_PHYS: u64 = 0xF_0000;
    const ZERO_PHYS: u64 = 0xF_1000;
    let map_top_and_zero = |machine: &mut Machine| {
        // Linear page 0 -> ZERO_PHYS; top canonical page -> TOP_PHYS.
        put_qword(&machine.bus, PT_A, ZERO_PHYS | P | RW);
        put_qword(&machine.bus, PDPT_A + 511 * 8, PD_A | P | RW);
        put_qword(&machine.bus, PD_A + 511 * 8, PT_A | P | RW);
        put_qword(&machine.bus, PT_A + 511 * 8, TOP_PHYS | P | RW);
        put_qword(&machine.bus, TOP_PHYS + 0xFF8, 0x0807_0605_0403_0201);
        put_qword(&machine.bus, ZERO_PHYS, 0xD0C0_B0A0_9080_7060);
    };

    // Scalar m64: VPBROADCASTQ at TOP_PAGE+0xFFC crosses past u64::MAX.
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RBX, TOP_PAGE + 0xFFC);
    asm.enc_vex38(&[0x66], true, 0x59, 0, 0, Rm::M(RBX, 0), &[]);
    asm.raw(&filler(RAX));
    asm.hlt();
    let program = asm.bytes.clone();
    let placed = program.clone();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        machine.idt();
        map_top_and_zero(machine);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.xmm[0] = [0xaa; 16];
        fp.sse.ymm_hi[0] = [0xbb; 16];
    };
    let (relaxed, tso) = Case::new("vpbroadcastq top crossing", 0xB17, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        let sse = &outcome.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(sse.xmm[0], [0xaa; 16], "dst low untouched at the top page");
        assert_eq!(
            sse.ymm_hi[0], [0xbb; 16],
            "dst high untouched at the top page"
        );
    }

    // Vector m128: PCMPISTRI at TOP_PAGE+0xFF8 crosses past u64::MAX.
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RBX, TOP_PAGE + 0xFF8);
    asm.enc(
        &[0x66],
        false,
        false,
        &[0x0F, 0x3A, 0x61],
        0,
        Rm::M(RBX, 0),
        &[0],
    );
    asm.raw(&filler(RAX));
    asm.hlt();
    let program = asm.bytes.clone();
    let placed = program.clone();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        machine.idt();
        map_top_and_zero(machine);
        machine.state.gpr[Register::Rcx as usize] = 0xC1C1_C1C1_C1C1_C1C1;
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.xmm[0] = [0x11; 16];
    };
    let (relaxed, tso) = Case::new("pcmpistri top crossing", 0xB18, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(
            outcome.state.gpr[Register::Rcx as usize],
            0xC1C1_C1C1_C1C1_C1C1,
            "ECX untouched at the top page"
        );
        assert_eq!(
            outcome.turbo.fp.as_ref().unwrap().sse.xmm[0],
            [0x11; 16],
            "xmm0 untouched at the top page"
        );
    }
}

/// TURBO_GEEKBENCH T7: control-register writes (CR0/CR4/CR3) retire through
/// `privileged_helper`; an out-of-policy CR0 value leaves before the instruction and the
/// general step answers `Unsupported`, with no state change in either path.
#[test]
fn privileged_cr_writes_match_the_general_step() {
    let code: &[u8] = &[
        0x0f, 0x20, 0xc0, // mov rax, cr0
        0x0f, 0x22, 0xc0, // mov cr0, rax
        0x0f, 0x20, 0xe0, // mov rax, cr4
        0x0f, 0x22, 0xe0, // mov cr4, rax
        0x0f, 0x20, 0xd8, // mov rax, cr3
        0x0f, 0x22, 0xd8, // mov cr3, rax
        0xf4, // hlt
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.sse(3);
    };
    let outcome = Case::new("cr writes roundtrip", 0xC01, &prepare)
        .program(code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(outcome.retired, 7);
    assert_eq!(
        outcome.stats.general_steps, 1,
        "only the HLT is a general step: {:?}",
        outcome.stats
    );

    // PE cleared: out of policy (and not the NW-without-CD #GP) -> Unsupported, no change.
    let bad: &[u8] = &[
        0x48, 0xb8, 0x32, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, // mov rax, 0x8001_0032
        0x0f, 0x22, 0xc0, // mov cr0, rax
        0xf4,
    ];
    let prepare_bad = |machine: &mut Machine| {
        machine.code(CODE, bad);
        machine.sse(3);
    };
    let outcome = Case::new("cr0 out of policy", 0xC02, &prepare_bad)
        .program(bad)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        outcome.report.exit, "Run(Unsupported { opcode: 34 })",
        "{:?}",
        outcome.report
    );
    assert_eq!(outcome.state.cr0, Some(0x8001_0033));
}

/// TURBO_GEEKBENCH T9: POPFQ (`9D`/`48 9D`) retires through `privileged_helper` (`popf_set`):
/// the loaded bits are exactly `POPFQ_CPL0_FLAGS` over the preserved rest, RSP steps by 8, and
/// a TF in the image (or in the current flags) refuses before the instruction so the general
/// step answers `Unsupported` with no state change.
///
/// ISSUE-796: an STI shadow is admitted — `sti; popfq` in one block retires both and clears
/// the shadow after POPFQ.
#[test]
fn popfq_template_matches_the_general_step() {
    const STACK: u64 = DATA + 0x1000;
    const IMAGE: u64 = !0x100u64; // everything set except TF
    for code in [&[0x9Du8][..], &[0x48, 0x9D][..]] {
        let placed = code.to_vec();
        let prog = code.to_vec();
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &placed);
            machine.state.gpr[Register::Rsp as usize] = STACK;
            machine.state.rflags = 2;
            put_qword(&machine.bus, STACK, IMAGE);
        };
        let out = Case::new("popfq commits", 0xC05, &prepare)
            .program(&prog)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
        assert_eq!(
            out.stats.general_steps, 0,
            "popfq must commit in the template: {:?}",
            out.stats
        );
        assert_eq!(out.state.rflags, 0x24_7ED7, "{:#x}", out.state.rflags);
        assert_eq!(out.state.gpr[Register::Rsp as usize], STACK + 8);
    }

    // TF in the image: refusal before the instruction, general step answers.
    let code: &[u8] = &[0x9D];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.state.gpr[Register::Rsp as usize] = STACK;
        machine.state.rflags = 2;
        put_qword(&machine.bus, STACK, u64::MAX);
    };
    let out = Case::new("popfq tf image", 0xC06, &prepare)
        .program(code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        out.report.exit, "Run(Unsupported { opcode: 157 })",
        "{:?}",
        out.report
    );
    assert_eq!(out.state.rflags, 2);
    assert_eq!(out.state.gpr[Register::Rsp as usize], STACK);

    // TF already set in the current flags: the same refusal.
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.state.gpr[Register::Rsp as usize] = STACK;
        machine.state.rflags = 2 | (1 << 8);
        put_qword(&machine.bus, STACK, IMAGE);
    };
    let out = Case::new("popfq tf current", 0xC07, &prepare)
        .program(code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        out.report.exit, "Run(Unsupported { opcode: 157 })",
        "{:?}",
        out.report
    );
    assert_eq!(out.state.rflags, 2 | (1 << 8));
    assert_eq!(out.state.gpr[Register::Rsp as usize], STACK);

    // STI in the same block arms the shadow (IF 0 -> 1): POPFQ is the next instruction and
    // retires in the helper (`popf_set` admits the Blocking shadow); the shadow ends after it.
    let code: &[u8] = &[0xFB, 0x9D]; // sti; popfq
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.state.gpr[Register::Rsp as usize] = STACK;
        machine.state.rflags = 2;
        put_qword(&machine.bus, STACK, IMAGE);
    };
    let out = Case::new("popfq after sti", 0xC08, &prepare)
        .program(code)
        .budget(2)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        out.report.exit, "Run(InstructionBudgetExhausted)",
        "{:?}",
        out.report
    );
    assert_eq!(out.stats.retired, 2, "{:?}", out.stats);
    // Both instructions were compiled into the block: the shadow was admitted by the
    // helper inside generated code, not left to a block break before POPF.
    assert_eq!(
        out.stats.general_steps, 0,
        "sti and popfq must commit in templates: {:?}",
        out.stats
    );
    assert!(out.stats.compiled_instructions >= 2, "{:?}", out.stats);
    assert_eq!(out.state.rflags, 0x24_7ED7, "{:#x}", out.state.rflags);
    assert_eq!(out.state.gpr[Register::Rsp as usize], STACK + 8);
    assert_eq!(out.state.sti_shadow, Some(StiShadow::Clear));

    // Instructions after POPFQ in the STI shadow: the instructions that follow run with the
    // shadow already cleared (`sti; popfq; nop`).
    let code: &[u8] = &[0xFB, 0x9D, 0x90];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.state.gpr[Register::Rsp as usize] = STACK;
        machine.state.rflags = 2;
        put_qword(&machine.bus, STACK, IMAGE);
    };
    let out = Case::new("popfq then nop after sti", 0xC0B, &prepare)
        .program(code)
        .budget(3)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        out.report.exit, "Run(InstructionBudgetExhausted)",
        "{:?}",
        out.report
    );
    assert_eq!(out.stats.retired, 3, "{:?}", out.stats);
    assert_eq!(out.stats.general_steps, 0, "{:?}", out.stats);
    assert_eq!(out.state.rflags, 0x24_7ED7, "{:#x}", out.state.rflags);
    assert_eq!(out.state.gpr[Register::Rsp as usize], STACK + 8);
    assert_eq!(out.state.rip, CODE + 3);
    assert_eq!(out.state.sti_shadow, Some(StiShadow::Clear));

    // A carried Blocking shadow at entry (a MOV SS shadow, IF = 0): the one instruction runs
    // in the shadow and the wrapper clears it after POPFQ retires.
    let code: &[u8] = &[0x9D];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.state.gpr[Register::Rsp as usize] = STACK;
        machine.state.rflags = 2;
        machine.state.sti_shadow = Some(StiShadow::Blocking);
        put_qword(&machine.bus, STACK, IMAGE);
    };
    let out = Case::new("popfq in a carried shadow", 0xC0A, &prepare)
        .program(code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        out.report.exit, "Run(InstructionBudgetExhausted)",
        "{:?}",
        out.report
    );
    assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
    assert_eq!(out.state.rflags, 0x24_7ED7, "{:#x}", out.state.rflags);
    assert_eq!(out.state.gpr[Register::Rsp as usize], STACK + 8);
    assert_eq!(out.state.sti_shadow, Some(StiShadow::Clear));

    // Stack fault: the helper's read crosses into the unmapped page before
    // any mutation and the general step delivers the same #PF (RSP within
    // the last mapped page, so the delivery frame itself fits).
    let fault_rsp = DATA + DATA_PAGES * 0x1000 - 4;
    let mut program = vec![0x9D];
    program.extend_from_slice(&filler(RAX));
    program.push(0xF4);
    let placed = program.clone();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.idt();
        machine.state.gpr[Register::Rsp as usize] = fault_rsp;
        machine.state.rflags = 2;
    };
    let (relaxed, tso) = Case::new("popfq stack fault", 0xC09, &prepare)
        .program(&program)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        // The delivery frame was pushed on the still-mapped stack below the
        // faulting RSP; the flags image was not loaded.
        assert_eq!(outcome.state.rflags, 2);
        assert!(outcome.state.gpr[Register::Rsp as usize] < fault_rsp);
        assert_eq!(outcome.report.delivered.0, 1, "{:?}", outcome.report);
        assert_eq!(outcome.report.exit, "Run(Halted)", "{:?}", outcome.report);
    }
}

/// TURBO_GEEKBENCH T10: x87 instructions of the FP member retire through
/// `privileged_helper` (`turbo_x87_step`): FLD1/FLDZ/FADDP leave 1.0 in ST(0), FNSTSW AX
/// stores the status word, and every instruction but the closing HLT is a template step.
#[test]
fn x87_template_matches_the_general_step() {
    let code: &[u8] = &[
        0xD9, 0xE8, // fld1
        0xD9, 0xEE, // fldz
        0xDE, 0xC1, // faddp st(1), st(0)
        0xDF, 0xE0, // fnstsw ax
        0x66, 0x89, 0x03, // mov [rbx], ax
        0xF4, // hlt
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.sse(29);
        machine.state.gpr[Register::Rbx as usize] = DATA;
    };
    let out = Case::new("x87 fld faddp fnstsw", 0xC10, &prepare)
        .program(code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.retired, 6, "{:?}", out.report);
    assert_eq!(
        out.stats.general_steps, 1,
        "only the HLT is a general step: {:?}",
        out.stats
    );
    let mut stored = [0u8; 2];
    out.turbo
        .bus
        .physical_memory()
        .load_bytes(at(DATA), &mut stored)
        .unwrap();
    // Status word after FLD1/FLDZ/FADDP: TOP=7 (one valid entry), C0-C3 clear, PE/C1/IE set
    // by the empty-stack FADDP error handling of the set's executor — the differential
    // check above already pinned it against the general step; here only the AX round-trip
    // through memory is asserted literally (the general step's own word).
    assert_eq!(
        u16::from_le_bytes(stored) & 0x3800,
        0x3800,
        "TOP=7: {stored:02x?}"
    );

    // Bounded transcendental (the restricted plan path) + image form FNSTENV.
    let code: &[u8] = &[
        0xD9, 0xEE, // fldz
        0xD9, 0xFE, // fsin
        0xD9, 0x1B, // fnstenv [rbx]
        0xF4, // hlt
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.sse(30);
        machine.state.gpr[Register::Rbx as usize] = DATA;
    };
    let out = Case::new("x87 fsin fnstenv", 0xC11, &prepare)
        .program(code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.retired, 4, "{:?}", out.report);
    assert_eq!(
        out.stats.general_steps, 1,
        "only the HLT is a general step: {:?}",
        out.stats
    );

    // FCOMI: 0 < 1 sets CF, clears ZF; definedness comes through the helper threading.
    let code: &[u8] = &[
        0xD9, 0xE8, // fld1
        0xD9, 0xEE, // fldz
        0xDB, 0xF1, // fcomi st, st(1)
        0xF4,
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.sse(31);
    };
    let out = Case::new("x87 fcomi", 0xC12, &prepare)
        .program(code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.retired, 4, "{:?}", out.report);
    assert_eq!(
        out.stats.general_steps, 1,
        "only the HLT is a general step: {:?}",
        out.stats
    );
    assert_ne!(out.state.rflags & 1, 0, "CF set: {:#x}", out.state.rflags);
    assert_eq!(
        out.state.rflags & (1 << 6),
        0,
        "ZF clear: {:#x}",
        out.state.rflags
    );

    // PC=24 control word: the bounded plan computes at Extended64 (PC ignored) — the
    // differential check pins the template to the general step's rounding here.
    let code: &[u8] = &[
        0xD9, 0xE8, // fld1
        0xD9, 0x2B, // fldcw [rbx]
        0xD9, 0xFE, // fsin
        0xD9, 0x1B, // fnstenv [rbx]
        0xF4, // hlt
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.sse(32);
        machine.state.gpr[Register::Rbx as usize] = DATA;
        put(&machine.bus, DATA, &0x007fu16.to_le_bytes());
    };
    let out = Case::new("x87 fsin pc24", 0xC13, &prepare)
        .program(code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.retired, 5, "{:?}", out.report);
    assert_eq!(
        out.stats.general_steps, 1,
        "only the HLT is a general step: {:?}",
        out.stats
    );
}

/// TURBO_GEEKBENCH T7/T8: SWAPGS exchanges GS with the kernel cell through the helper (the
/// set's cell branch), and the SYSCALL/SYSRET pair crosses CPL3 through the transitions.
#[test]
fn privileged_swapgs_syscall_sysret_match_the_general_step() {
    let code: &[u8] = &[
        0x0f, 0x01, 0xf8, // swapgs
        0x0f, 0x01, 0xf8, // swapgs
        0xf4,
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.syscall(0x16000, 0x3_3000);
    };
    let outcome = Case::new("swapgs twice", 0xC03, &prepare)
        .program(code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(outcome.state.gs_base, 0x25000, "two swaps restore GS");
    assert_eq!(
        outcome.stats.general_steps, 1,
        "only the HLT is a general step: {:?}",
        outcome.stats
    );

    // CPL3 syscall into a kernel stub that swaps GS and returns with SYSRETQ.
    const KENTRY: u64 = 0x16000;
    let kernel: &[u8] = &[0x0f, 0x01, 0xf8, 0x48, 0x0f, 0x07];
    let user: &[u8] = &[0x0f, 0x05, 0xf4];
    let prepare3 = |machine: &mut Machine| {
        machine.syscall(KENTRY, 0x33_0000);
        machine.code(CODE, user);
        machine.code(KENTRY, kernel);
    };
    let outcome = Case::new("syscall swapgs sysret", 0xC04, &prepare3)
        .user()
        .program(user)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(outcome.state.gs_base, 0x33_0000);
    // Back at CPL3 the closing HLT faults (#GP) into the IDT handler's CPL0 HLT, as in the
    // reference run (the differential check above already proved the paths agree).
    assert_eq!(outcome.report.delivered.0, 1, "{:?}", outcome.report);
    assert_eq!(
        outcome.stats.general_steps, 2,
        "the CPL3 HLT (#GP) and the handler HLT are general steps: {:?}",
        outcome.stats
    );
}

#[test]
fn dirty_xmm_is_visible_to_fxsave_helper() {
    let mut code = vec![0x48, 0xb8]; // mov rax, DATA
    code.extend_from_slice(&DATA.to_le_bytes());
    code.extend_from_slice(&[0x0f, 0x57, 0xc0]); // xorps xmm0,xmm0
    code.extend_from_slice(&[0x48, 0x0f, 0xae, 0x40, 0x40]); // fxsave64 [rax+0x40]
    code.push(0xf4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xf6);
        put(&machine.bus, DATA + 0x40, &[0u8; 512]);
    };
    let outcome = Case::new("dirty xmm before fxsave", 0xC15, &prepare)
        .program(&code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(get_qword(&outcome.turbo.bus, DATA + 0x40 + 160), 0);
    assert_eq!(get_qword(&outcome.turbo.bus, DATA + 0x40 + 168), 0);
    assert_eq!(outcome.report.instructions_executed, 4);
    assert_eq!(outcome.report.exit, "Run(Halted)");
    assert_eq!(outcome.report.delivered.0, 0);
    assert_eq!(
        outcome.stats.general_steps, 1,
        "only HLT uses the general step"
    );
}

/// TURBO_GEEKBENCH T6: FXSAVE64/FXRSTOR64 and XSAVE retire through `privileged_helper` on the
/// set's own step functions; the image in RAM is the interpreter's (fields at their offsets,
/// the FP member's XMM0 at +160).
#[test]
fn privileged_fxsave_xsave_match_the_general_step() {
    let mut code = Vec::new();
    code.extend_from_slice(&[0x48, 0xb8]);
    code.extend_from_slice(&DATA.to_le_bytes());
    code.extend_from_slice(&[0x48, 0x0f, 0xae, 0x40, 0x40]); // fxsave64 [rax+0x40]
    code.extend_from_slice(&[0x48, 0x0f, 0xae, 0x48, 0x40]); // fxrstor64 [rax+0x40]
    code.extend_from_slice(&[0x0f, 0xae, 0xa0, 0x00, 0x08, 0x00, 0x00]); // xsave [rax+0x800] (/4)
    code.push(0xf4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xF6);
        // Zero the areas so untouched bytes are observable.
        put(&machine.bus, DATA + 0x40, &[0u8; 512]);
        put(&machine.bus, DATA + 0x800, &[0u8; 1024]);
    };
    let outcome = Case::new("fxsave64 fxrstor64 xsave", 0xC05, &prepare)
        .program(&code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        outcome.stats.general_steps, 1,
        "only the HLT is a general step: {:?}",
        outcome.stats
    );
    let fp = outcome.turbo.fp.as_ref().expect("FP member");
    let fcw = u16::from_le_bytes([
        get_qword(&outcome.turbo.bus, DATA + 0x40) as u8,
        (get_qword(&outcome.turbo.bus, DATA + 0x40) >> 8) as u8,
    ]);
    assert_eq!(fcw, fp.x87.control_word);
    let mxcsr = get_qword(&outcome.turbo.bus, DATA + 0x40 + 24) as u32;
    assert_eq!(mxcsr, fp.sse.mxcsr);
    let xmm0_at = get_qword(&outcome.turbo.bus, DATA + 0x40 + 160);
    let xmm0_lo = u64::from_le_bytes(fp.sse.xmm[0][..8].try_into().unwrap());
    assert_eq!(xmm0_at, xmm0_lo);
    // XSAVE area: the FXSAVE image at its base, the header XCOMP_BV (= XCR0 = 1) at +512.
    let xsave_fcw = get_qword(&outcome.turbo.bus, DATA + 0x800) as u16;
    assert_eq!(xsave_fcw, fp.x87.control_word);
    assert_eq!(get_qword(&outcome.turbo.bus, DATA + 0x800 + 512), 1);
}

/// TURBO_GEEKBENCH T7: SGDT/SIDT store and LGDT/LIDT load the modeled tables through the
/// helper (the set's two-qword pseudo-descriptor paths).
#[test]
fn privileged_descriptor_tables_match_the_general_step() {
    let mut code = Vec::new();
    code.extend_from_slice(&[0x48, 0xb8]);
    code.extend_from_slice(&(DATA + 0x1000).to_le_bytes());
    code.extend_from_slice(&[0x0f, 0x01, 0x00]); // sgdt [rax]
    code.extend_from_slice(&[0x0f, 0x01, 0x08]); // sidt [rax]
    code.extend_from_slice(&[0x0f, 0x01, 0x18]); // lidt [rax]
    code.extend_from_slice(&[0x0f, 0x01, 0x10]); // lgdt [rax]
    code.push(0xf4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
    };
    let outcome = Case::new("descriptor tables", 0xC06, &prepare)
        .program(&code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        outcome.stats.general_steps, 1,
        "only the HLT is a general step: {:?}",
        outcome.stats
    );
    let stored = get_qword(&outcome.turbo.bus, DATA + 0x1000);
    assert_eq!(stored as u16, outcome.state.gdtr.unwrap().limit);
    assert_eq!(
        stored >> 16,
        outcome.state.gdtr.unwrap().base & 0xffff_ffff_ffff
    );
}

/// Review F1 regression: the definedness of the block up to a privileged instruction must
/// reach the helper (the template parks x24 in `CTX_DEFINED` before the call; the reload
/// after it must not resurrect the run-entry definedness). `MOV RAX, CR0` undefines all six,
/// `BT RAX, 3` defines CF only: after FXSAVE64 the reference definedness is exactly that.
#[test]
fn privileged_definedness_reaches_the_helper() {
    let mut code = Vec::new();
    code.extend_from_slice(&[0x0f, 0x20, 0xc0]); // mov rax, cr0
    code.extend_from_slice(&[0x48, 0xb8]);
    code.extend_from_slice(&DATA.to_le_bytes()); // mov rax, DATA
    code.extend_from_slice(&[0x48, 0x0f, 0xba, 0xe0, 0x03]); // bt rax, 3
    code.extend_from_slice(&[0x48, 0x0f, 0xae, 0x40, 0x40]); // fxsave64 [rax+0x40]
    code.push(0xf4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(7);
        put(&machine.bus, DATA + 0x40, &[0u8; 512]);
    };
    let outcome = Case::new("fxsave definedness", 0xC07, &prepare)
        .program(&code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        outcome.stats.general_steps, 1,
        "only the HLT is a general step: {:?}",
        outcome.stats
    );

    // The same definedness shape into a refused CR0 write (status 1): the reload after the
    // call must keep the in-block definedness there too.
    let bad: &[u8] = &[
        0x0f, 0x20, 0xc0, // mov rax, cr0
        0x48, 0xb8, 0x32, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, // mov rax, 0x8001_0032
        0x48, 0x0f, 0xba, 0xe0, 0x03, // bt rax, 3
        0x0f, 0x22, 0xc0, // mov cr0, rax
        0xf4,
    ];
    let prepare_bad = |machine: &mut Machine| {
        machine.code(CODE, bad);
        machine.sse(7);
    };
    let outcome = Case::new("cr0 refusal definedness", 0xC08, &prepare_bad)
        .program(bad)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        outcome.report.exit, "Run(Unsupported { opcode: 34 })",
        "{:?}",
        outcome.report
    );

    // And into a CPL0 SYSCALL (the transition reads RFLAGS and defines the FMASK bits);
    // the stub halts in the kernel (this machine has no user-mode member for SYSRET).
    const KENTRY: u64 = 0x16000;
    let kernel: &[u8] = &[0xf4]; // hlt
    let mut code = Vec::new();
    code.extend_from_slice(&[0x0f, 0x20, 0xc0]); // mov rax, cr0
    code.extend_from_slice(&[0x48, 0xc7, 0xc0, 0x01, 0x00, 0x00, 0x00]); // mov rax, 1
    code.extend_from_slice(&[0x48, 0x0f, 0xba, 0xe0, 0x03]); // bt rax, 3
    code.extend_from_slice(&[0x0f, 0x05]); // syscall
    code.push(0xf4);
    let prepare3 = |machine: &mut Machine| {
        machine.syscall(KENTRY, 0x33_0000);
        machine.code(CODE, &code);
        machine.code(KENTRY, kernel);
        machine.idt();
    };
    let outcome = Case::new("syscall definedness", 0xC09, &prepare3)
        .program(&code)
        .budget(32)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(outcome.report.exit, "Run(Halted)", "{:?}", outcome.report);
}

/// SYSRET without a user-mode member (review P1): with only `with_syscall` the general
/// step's always-present boundary commits the return (the extraction must keep that, fault
/// gates included); the loop then refuses the CPL3 entry. Both paths share the core.
#[test]
fn privileged_sysret_without_user_mode_commits() {
    // mov rcx, CODE + 10 (the HLT); sysretq; hlt
    let code: &[u8] = &[
        0x48, 0xc7, 0xc1, 0x0a, 0x00, 0x01, 0x00, 0x48, 0x0f, 0x07, 0xf4,
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.syscall(0x16000, 0x33_0000);
    };
    let outcome = Case::new("sysret without user mode", 0xC0A, &prepare)
        .program(code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        outcome.report.exit, "Rejected(WrongPrivilege)",
        "{:?}",
        outcome.report
    );
    assert_eq!(outcome.state.cs_selector.map(|cs| cs & 3), Some(3));
    assert_eq!(outcome.state.rip, CODE + 10);
}

/// Review P2: `MOV CR0, RDI` without the FP member leaves before the instruction (the
/// general step refuses it there); with the member it commits like `MOV CR0, RAX`.
#[test]
fn privileged_cr0_rdi_requires_the_fp_member() {
    let code: &[u8] = &[
        0x0f, 0x20, 0xc7, // mov rdi, cr0
        0x0f, 0x22, 0xc7, // mov cr0, rdi
        0xf4,
    ];
    let prepare_bare = |machine: &mut Machine| {
        machine.code(CODE, code);
    };
    let outcome = Case::new("mov cr0,rdi bare", 0xC0B, &prepare_bare)
        .program(code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert!(
        outcome.stats.general_steps >= 2,
        "without the FP member the write is the general step's: {:?}",
        outcome.stats
    );
    let prepare_fp = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.sse(3);
    };
    let outcome = Case::new("mov cr0,rdi fp", 0xC0C, &prepare_fp)
        .program(code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(
        outcome.stats.general_steps, 2,
        "with the member the CR0 read and the HLT are general steps, the write is not: {:?}",
        outcome.stats
    );
}

/// Review P1 (static risk): an FXSAVE area overlapping the code page is refused by the
/// store-overlap guard before any store, so the general step executes it (once) instead of
/// the helper writing part of the image and replaying onto changed code.
#[test]
fn privileged_fxsave_over_code_page_uses_general_step() {
    let mut code = Vec::new();
    code.extend_from_slice(&[0x48, 0xb8]);
    code.extend_from_slice(&(CODE - 0x40).to_le_bytes()); // mov rax, CODE-0x40
    code.extend_from_slice(&[0x48, 0x0f, 0xae, 0x40, 0x40]); // fxsave64 [rax+0x40] == CODE..
    code.push(0xf4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(11);
    };
    let outcome = Case::new("fxsave over code page", 0xC0D, &prepare)
        .program(&code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    assert!(
        outcome.stats.general_steps >= 2,
        "the overlapping FXSAVE is the general step's: {:?}",
        outcome.stats
    );
}

/// Review P1: the store-overlap guard's walks are pure (no accessed-bit commits), so a
/// misaligned FXSAVE that faults `#GP(0)` leaves the data page's table entries untouched —
/// the general step faults before any data walk. And the guard does not overflow its page
/// arithmetic at the top canonical page (debug builds panic on overflow).
#[test]
fn privileged_store_guard_is_pure_and_overflow_safe() {
    let mut code = Vec::new();
    code.extend_from_slice(&[0x48, 0xb8]);
    code.extend_from_slice(&(DATA + 8).to_le_bytes()); // mov rax, DATA+8 (misaligned area)
    code.extend_from_slice(&[0x48, 0x0f, 0xae, 0x00]); // fxsave64 [rax]
    code.push(0xf4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(13);
    };
    let outcome = Case::new("fxsave misaligned", 0xC0E, &prepare)
        .program(&code)
        .budget(16)
        .calls(1)
        .fresh()
        .check();
    // The DATA page's PTE keeps A=0 (bit 5): neither path walked it before the #GP.
    let pte = get_qword(&outcome.turbo.bus, PT_A + ((DATA >> 12) & 0x1ff) * 8);
    assert_eq!(pte & 0x20, 0, "DATA PTE accessed bit set: {pte:#x}");
    assert!(
        outcome.stats.general_steps >= 1,
        "the misaligned FXSAVE faulted in the general step: {:?}",
        outcome.stats
    );

    // Direct guard calls at the address-space edges: no overflow, walk failure refuses.
    let mut machine = Machine::new(1);
    machine.code(CODE, &[0xf4]);
    let mut quantum_base = 0u64;
    let mut instruction_budget = 0u64;
    let env = scalar_helper_env(&machine, &mut quantum_base, &mut instruction_budget);
    assert!(super::privileged_store_guard(&env, CODE, DATA, 512));
    assert!(!super::privileged_store_guard(
        &env,
        0xFFFF_FFFF_FFFF_F000,
        DATA,
        512
    ));
    assert!(!super::privileged_store_guard(
        &env,
        CODE,
        0xFFFF_FFFF_FFFF_F000,
        512
    ));
    assert!(!super::privileged_store_guard(
        &env,
        CODE,
        u64::MAX - 0x100,
        0x200
    ));
}

/// TURBO_SSE S2b directed cases: COMISS/UCOMISS relations and MXCSR flags (a quiet NaN is
/// unordered and, for COMISS, invalid; a signaling NaN is invalid for both; a denormal
/// operand is DE), the mixed conversions (CVTPD2DQ nearest ties-even, a NaN and a
/// round-down RC bail), RCP/RSQRT class fixups and the exact reciprocal, and the GP
/// conversions (an out-of-range CVTTSS2SI and a round-down CVTSS2SI bail).
#[test]
fn sse_s2b_directed_cases_match_the_general_step() {
    let words = |words: [u32; 4]| {
        let mut bytes = [0u8; 16];
        for (lane, word) in words.iter().enumerate() {
            bytes[4 * lane..4 * lane + 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    let quads = |words: [u64; 2]| {
        let mut bytes = [0u8; 16];
        for (lane, word) in words.iter().enumerate() {
            bytes[8 * lane..8 * lane + 8].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    let mxcsr = 0x1f80;
    // comiss xmm0, xmm1: 1.0 < 2.0 (CF), equal (ZF), 2.0 > 1.0 (none), -0.0 == +0.0 (ZF).
    directed_fp_case(
        "comiss less",
        101,
        &[0x0f, 0x2f, 0xc1],
        words([1.0f32.to_bits(), 9, 9, 9]),
        words([2.0f32.to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "comiss equal",
        103,
        &[0x0f, 0x2f, 0xc1],
        words([1.5f32.to_bits(), 9, 9, 9]),
        words([1.5f32.to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "comiss greater",
        105,
        &[0x0f, 0x2f, 0xc1],
        words([2.0f32.to_bits(), 9, 9, 9]),
        words([1.0f32.to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "comiss negzero equal",
        107,
        &[0x0f, 0x2f, 0xc1],
        words([0x8000_0000, 9, 9, 9]),
        words([0, 9, 9, 9]),
        mxcsr,
        true,
    );
    // A quiet NaN: unordered (ZF|PF|CF) and IE for COMISS, no IE for UCOMISS; a signaling
    // NaN is IE for both. All masked here, so every case commits in generated code.
    directed_fp_case(
        "comiss qnan",
        109,
        &[0x0f, 0x2f, 0xc1],
        words([0x7fc0_0001, 9, 9, 9]),
        words([1.0f32.to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "ucomiss qnan",
        111,
        &[0x0f, 0x2e, 0xc1],
        words([0x7fc0_0001, 9, 9, 9]),
        words([1.0f32.to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "ucomiss snan",
        113,
        &[0x0f, 0x2e, 0xc1],
        words([0x7f80_0001, 9, 9, 9]),
        words([1.0f32.to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "comiss snan",
        114,
        &[0x0f, 0x2f, 0xc1],
        words([0x7f80_0001, 9, 9, 9]),
        words([1.0f32.to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "comisd qnan",
        116,
        &[0x66, 0x0f, 0x2f, 0xc1],
        quads([0x7ff8_0000_0000_0001, 9]),
        quads([1.0f64.to_bits(), 9]),
        mxcsr,
        true,
    );
    // A denormal operand: DE set, still less.
    directed_fp_case(
        "comiss denormal",
        115,
        &[0x0f, 0x2f, 0xc1],
        words([1, 9, 9, 9]),
        words([1.0f32.to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    // comisd on doubles.
    directed_fp_case(
        "comisd less",
        117,
        &[0x66, 0x0f, 0x2f, 0xc1],
        quads([(-1.5f64).to_bits(), 9]),
        quads([1.5f64.to_bits(), 9]),
        mxcsr,
        true,
    );
    // cvtdq2pd xmm0, xmm1: exact, the high half of the source ignored.
    directed_fp_case(
        "cvtdq2pd",
        119,
        &[0xf3, 0x0f, 0xe6, 0xc1],
        words([9; 4]),
        words([0x8000_0000, 0x7fff_ffff, 9, 9]),
        mxcsr,
        true,
    );
    // cvtpd2dq xmm0, xmm1: nearest ties even (2.5 -> 2, 3.5 -> 4), high half zeroed.
    directed_fp_case(
        "cvtpd2dq ties even",
        121,
        &[0xf2, 0x0f, 0xe6, 0xc1],
        words([9; 4]),
        quads([2.5f64.to_bits(), 3.5f64.to_bits()]),
        mxcsr,
        true,
    );
    // cvttpd2dq xmm0, xmm1: truncating.
    directed_fp_case(
        "cvttpd2dq truncates",
        123,
        &[0x66, 0x0f, 0xe6, 0xc1],
        words([9; 4]),
        quads([(-2.9f64).to_bits(), 2.9f64.to_bits()]),
        mxcsr,
        true,
    );
    // cvtpd2dq of a NaN bails (the host saturates differently); a round-down RC bails too.
    directed_fp_case(
        "cvtpd2dq nan bails",
        125,
        &[0xf2, 0x0f, 0xe6, 0xc1],
        words([9; 4]),
        quads([0x7ff8_0000_0000_0001, 1.0f64.to_bits()]),
        mxcsr,
        false,
    );
    directed_fp_case(
        "cvtpd2dq round down bails",
        127,
        &[0xf2, 0x0f, 0xe6, 0xc1],
        words([9; 4]),
        quads([1.5f64.to_bits(), 1.0f64.to_bits()]),
        0x3f80,
        false,
    );
    // rcpps xmm0, xmm1: reciprocal lanes; an infinity lane to zero, a zero lane to
    // infinity, and a 2^126 lane to zero (the reference threshold).
    directed_fp_case(
        "rcpps",
        129,
        &[0x0f, 0x53, 0xc1],
        words([9; 4]),
        words([2.0f32.to_bits(), 0x7f80_0000, 0, 0x7e80_0000]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "rcpss keeps destination",
        131,
        &[0xf3, 0x0f, 0x53, 0xc1],
        words([9, 9, 9, 9]),
        words([4.0f32.to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    // rsqrtps xmm0, xmm1: a negative lane to the indefinite QNaN, a subnormal lane to
    // infinity, a signaling NaN lane quieted.
    directed_fp_case(
        "rsqrtps",
        133,
        &[0x0f, 0x52, 0xc1],
        words([9; 4]),
        words([4.0f32.to_bits(), (-4.0f32).to_bits(), 1, 0x7f80_0001]),
        mxcsr,
        true,
    );
    // cvtss2si eax, xmm1 (nearest) and cvttss2si eax, xmm1 (truncating).
    directed_fp_case(
        "cvtss2si",
        135,
        &[0xf3, 0x0f, 0x2d, 0xc1],
        words([9; 4]),
        words([(-2.5f32).to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "cvttss2si truncates",
        137,
        &[0xf3, 0x0f, 0x2c, 0xc1],
        words([9; 4]),
        words([(-2.9f32).to_bits(), 9, 9, 9]),
        mxcsr,
        true,
    );
    // An out-of-range value bails to the indefinite value of the general step.
    directed_fp_case(
        "cvttss2si overflow bails",
        139,
        &[0xf3, 0x0f, 0x2c, 0xc1],
        words([9; 4]),
        words([1e30f32.to_bits(), 9, 9, 9]),
        mxcsr,
        false,
    );
    // cvtsd2si rax, xmm1 (REX.W): the 64-bit destination.
    directed_fp_case(
        "cvtsd2si rax",
        141,
        &[0xf2, 0x48, 0x0f, 0x2d, 0xc1],
        words([9; 4]),
        quads([(1e15f64).to_bits(), 9]),
        mxcsr,
        true,
    );
    // cvtsi2ss xmm0, eax and cvtsi2sd xmm0, rax: the general-register source is the
    // seeded random value (identical on both paths); the destination lanes above
    // element 0 are kept.
    directed_fp_case(
        "cvtsi2ss",
        143,
        &[0xf3, 0x0f, 0x2a, 0xc0],
        words([9; 4]),
        words([9; 4]),
        mxcsr,
        true,
    );
    directed_fp_case(
        "cvtsi2sd rax",
        145,
        &[0xf2, 0x48, 0x0f, 0x2a, 0xc0],
        words([9; 4]),
        words([9; 4]),
        mxcsr,
        true,
    );
}

#[cfg(target_arch = "aarch64")]
#[test]
fn cvtsi2ss_r32_exact_and_fallback_preserve_host_fp_and_guest_state() {
    use std::arch::asm;
    struct Restore(u64, u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) self.0, in(reg) self.1, options(nostack));
            }
        }
    }
    let (fpcr, fpsr): (u64, u64);
    unsafe {
        asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) fpcr, out(reg) fpsr, options(nostack));
    }
    let _restore = Restore(fpcr, fpsr);
    let code = [0xf3, 0x0f, 0x2a, 0xc0]; // cvtsi2ss xmm0, eax
    for value in [
        i32::MIN,
        -16_777_217,
        -16_777_216,
        -16_777_215,
        -1,
        0,
        1,
        255,
        16_777_215,
        16_777_216,
        16_777_217,
        i32::MAX,
    ] {
        for guest_rc in 0..4u32 {
            for host_rc in 0..4u64 {
                for seed in [0u64, (1 << 27) | 0x9f] {
                    let prepare = |m: &mut Machine| {
                        m.code(CODE, &code);
                        m.sse(29);
                        m.state.gpr[RAX as usize] = 0xa5a5_1234_0000_0000 | u64::from(value as u32);
                        m.fp_sse_declared = true;
                        let fp = m.fp.as_mut().unwrap();
                        fp.sse.mxcsr = 0x1f80 | (guest_rc << 13) | 0x21;
                        fp.sse.xmm[0] = [0x5a; 16];
                        fp.sse.ymm_hi[0] = [0xa5; 16];
                    };
                    let host_fpcr = (host_rc << 22) | (1 << 24) | (1 << 25);
                    unsafe {
                        asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) host_fpcr, in(reg) seed, options(nostack));
                    }
                    let (before_cr, before_sr): (u64, u64);
                    unsafe {
                        asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) before_cr, out(reg) before_sr, options(nostack));
                    }
                    let out = Case::new("cvtsi2ss exact", 0xac1, &prepare)
                        .program(&code)
                        .budget(1)
                        .calls(1)
                        .fresh()
                        .check();
                    let (after_cr, after_sr): (u64, u64);
                    unsafe {
                        asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) after_cr, out(reg) after_sr, options(nostack));
                    }
                    assert_eq!(
                        (after_cr, after_sr),
                        (before_cr, before_sr),
                        "value={value} guest_rc={guest_rc} host_rc={host_rc}"
                    );
                    assert_eq!(out.stats.retired, 1);
                }
            }
        }
    }
}

#[test]
fn cvtsi2ss_r32_keeps_live_flags_across_both_paths() {
    // cmp ecx,1; cvtsi2ss xmm0,eax; sete bl
    let code = [0x83, 0xf9, 0x01, 0xf3, 0x0f, 0x2a, 0xc0, 0x0f, 0x94, 0xc3];
    for value in [255u32, 16_777_217] {
        for comparison in [0u64, 1] {
            let prepare = |m: &mut Machine| {
                m.code(CODE, &code);
                m.sse(29);
                m.state.gpr[RAX as usize] = u64::from(value);
                m.state.gpr[RCX as usize] = comparison;
            };
            let out = Case::new("cvtsi flags", 0xac2, &prepare)
                .program(&code)
                .budget(3)
                .calls(1)
                .fresh()
                .check();
            assert_eq!(out.retired, 3);
        }
    }
}

#[test]
fn cvtsi2ss_preserves_dirty_xmm_upper_and_ymm_upper() {
    let code = [0x0f, 0x28, 0xc1, 0xf3, 0x0f, 0x2a, 0xc0];
    for value in [255u32, 16_777_217] {
        let prepare = |m: &mut Machine| {
            m.code(CODE, &code);
            m.sse(29);
            m.state.gpr[RAX as usize] = u64::from(value);
            let fp = m.fp.as_mut().unwrap();
            fp.sse.xmm[1] = [0x36; 16];
            fp.sse.ymm_hi[0] = [0xa7; 16];
        };
        let out = Case::new("cvtsi dirty home", 0xac5, &prepare)
            .program(&code)
            .budget(2)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 2);
        let fp = &out.turbo.fp.as_ref().unwrap().sse;
        assert_eq!(&fp.xmm[0][4..], &[0x36; 12]);
        assert_eq!(fp.ymm_hi[0], [0xa7; 16]);
    }
}

#[test]
fn cvtsi2ss_high_registers_user_tso_match_general_step() {
    let code = [0xf3, 0x45, 0x0f, 0x2a, 0xc1]; // cvtsi2ss xmm8,r9d
    let prepare = |m: &mut Machine| {
        m.code(CODE, &code);
        m.sse(29);
        m.state.gpr[R9 as usize] = 0xa5a5_a5a5_0000_00ff;
        let fp = m.fp.as_mut().unwrap();
        fp.sse.xmm[8] = [0x31; 16];
        fp.sse.ymm_hi[8] = [0x72; 16];
    };
    let out = Case::new("cvtsi high registers user", 0xac6, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .fresh()
        .user()
        .memory_order(super::MemoryOrder::Tso)
        .check();
    assert_eq!(out.stats.retired, 1);
}

#[test]
fn cvtsi2ss_fast_path_emission_is_scoped_to_r32_register() {
    use od_jit::arm64::a64;
    for (code, expected) in [
        (&[0xf3, 0x0f, 0x2a, 0xc0][..], true),
        (&[0xf3, 0x48, 0x0f, 0x2a, 0xc0][..], false),
        (&[0xf2, 0x0f, 0x2a, 0xc0][..], false),
        (&[0xf3, 0x0f, 0x2a, 0x03][..], false),
        (&[0xc5, 0xfa, 0x2a, 0xc0][..], false),
    ] {
        let mut machine = Machine::new(0xac3);
        machine.code(CODE, code);
        machine.sse(29);
        machine.state.xcr0 = Some(7);
        machine.state.gpr[RBX as usize] = DATA;
        put(&machine.bus, DATA, &255u32.to_le_bytes());
        let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
        let _ = run_turbo(&mut machine, engine.get(), 1);
        let words = engine.get().generated_words_for_test();
        let fast = words.windows(5).any(|w| {
            w[0] == a64::sbfx(true, 13, 9, 0, 25)
                && w[1] == a64::eor_reg(true, 13, 13, 9)
                && w[2] & 0xff00_001f == 0xb500_000d
                && w[3] == a64::scvtf_s_x(2, 9)
                && w[4] & 0xfc00_0000 == 0x1400_0000
        });
        assert_eq!(fast, expected, "{code:02x?}");
    }
}

#[test]
fn cvtsi2ss_precision_and_gates_match_general_step() {
    let code = [0xf3, 0x0f, 0x2a, 0xc0];
    for (value, mxcsr, mode) in [
        (255u32, 0x1f80u32, 0),
        (16_777_217, 0x1f80, 0),
        (16_777_217, 0x0f80, 0),
        (255, 0x1f80, 1),
        (255, 0x1f80, 2),
        (255, 0x1f80, 3),
    ] {
        let prepare = |m: &mut Machine| {
            m.code(CODE, &code);
            m.sse(29);
            m.state.gpr[RAX as usize] = u64::from(value);
            if mode == 1 {
                *m.state.cr0.get_or_insert(0) |= 1 << 3;
            }
            if mode == 2 {
                *m.state.cr0.get_or_insert(0) |= 1 << 2;
            }
            if mode == 3 {
                m.state.cr4 = m.state.cr4.map(|v| v & !CR4_OSFXSR);
            }
            m.fp.as_mut().unwrap().sse.mxcsr = mxcsr;
        };
        let out = Case::new("cvtsi precision/gate", 0xac4, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        if mode != 0 {
            assert_eq!(out.stats.retired, 0);
        }
        if mode == 0 && mxcsr == 0x0f80 {
            assert_eq!(out.stats.retired, 0);
        }
        if mode == 0 && mxcsr == 0x1f80 {
            assert_eq!(
                out.turbo.fp.as_ref().unwrap().sse.mxcsr & 0x20,
                if value == 255 { 0 } else { 0x20 }
            );
        }
    }
}

/// TURBO_SSE S2b: COMI/UCOMI, CVTDQ2PD/CVTPD2DQ/CVTTPD2DQ, RCP/RSQRT and the GP
/// conversions, register and memory, in both memory orders.
#[test]
fn sse_s2b_forms_match_the_general_step() {
    let names = [
        "sse_comi",
        "sse_rcp",
        "sse_mixed_cvt",
        "sse_cvt_to_si",
        "sse_cvt_from_si",
    ];
    check_templates(&names, 24);
    check_templates_at_order(&names, 8, &[], false, super::MemoryOrder::Tso);
}

/// SSSE3 PSHUFB against the general step: the index transform (high bit zeroes the byte,
/// values 16..127 wrap by the low nibble) on directed indices, and the random register/memory
/// forms. (TURBO_GEEKBENCH T2: the kernel's hottest general-step form.)
#[test]
fn sse_pshufb_matches_the_general_step() {
    check_templates(&["sse_pshufb"], 24);
    check_templates_at_order(&["sse_pshufb"], 8, &[], false, super::MemoryOrder::Tso);
    // pshufb xmm0, xmm1: table 0x10..0x1f, indices covering wrap and zero.
    let table: [u8; 16] = core::array::from_fn(|i| 0x10 + i as u8);
    let indices: [u8; 16] = [
        0x80, 0xff, 16, 127, 0, 1, 0x8f, 0x70, 0x1f, 0x20, 0x0f, 0x81, 15, 31, 32, 200,
    ];
    directed_fp_case(
        "pshufb indices",
        83,
        &[0x66, 0x0f, 0x38, 0x00, 0xc1],
        table,
        indices,
        0x1f80,
        true,
    );
    // pshufb xmm0, xmm0 (destination is its own index source).
    directed_fp_case(
        "pshufb self",
        85,
        &[0x66, 0x0f, 0x38, 0x00, 0xc0],
        indices,
        [0; 16],
        0x1f80,
        true,
    );
}

/// TURBO_SSE S3 (review P1): a homed SSE instruction dirties a home, then a locked RMW to
/// an untouched page takes the memory-helper path (which clobbers the homes in the host
/// registers), then a store of the dirtied xmm to memory must still see the SSE result:
/// `addps xmm0, xmm1; mov rax, COLD; lock add [rax], eax; movdqu [rsi], xmm0; hlt`
/// (`66 0F 58 C1` is ADDPS — `0F 58` addps; `F0 01 00` lock add [rax], eax;
/// `F3 0F 7F 06` movdqu [rsi], xmm0). Both paths and the final RAM compare cover it.
#[test]
fn sse_dirty_home_survives_a_cold_locked_rmw() {
    let words = |words: [u32; 4]| {
        let mut bytes = [0u8; 16];
        for (lane, word) in words.iter().enumerate() {
            bytes[4 * lane..4 * lane + 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    let xmm0 = words([
        1.5f32.to_bits(),
        (-2.5f32).to_bits(),
        3.0f32.to_bits(),
        4.0f32.to_bits(),
    ]);
    let xmm1 = words([
        0.5f32.to_bits(),
        2.5f32.to_bits(),
        (-3.0f32).to_bits(),
        1.0f32.to_bits(),
    ]);
    let cold = DATA + 0x6000;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, DATA_PTR);
    asm.mov_imm(RAX, cold);
    asm.raw(&[0x0f, 0x58, 0xc1]); // addps xmm0, xmm1
    asm.raw(&[0xf0, 0x01, 0x00]); // lock add [rax], eax
    asm.raw(&[0x48, 0xb8]);
    asm.raw(&(DATA + 0x7000).to_le_bytes()); // mov rax, cold2
    asm.raw(&[0xf0, 0x01, 0x00]); // lock add [rax], eax (cold again)
    asm.raw(&[0xf3, 0x0f, 0x7f, 0x06]); // movdqu [rsi], xmm0
    asm.hlt();
    let placed = asm.bytes.clone();
    let prepare = move |machine: &mut Machine| {
        machine.code(CODE, &placed);
        machine.sse(29);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.xmm[0] = xmm0;
        fp.sse.xmm[1] = xmm1;
    };
    let out = Case::new("sse dirty home cold lock", 0x531, &prepare)
        .program(&asm.bytes)
        .budget(10)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.retired, 8, "retired {}", out.retired);
}

/// Exercise each atomic lowering with a dirty XMM home across its first write-TLB miss.
#[test]
fn sse_dirty_home_cold_rmw_tso_runtime() {
    let operations: [(&str, &[u8]); 5] = [
        ("alu", &[0xf0, 0x48, 0x01, 0x0b]),       // lock add [rbx], rcx
        ("bit", &[0xf0, 0x48, 0x0f, 0xab, 0x0b]), // lock bts [rbx], rcx
        ("cmpxchg", &[0xf0, 0x48, 0x0f, 0xb1, 0x0b]),
        ("xadd", &[0xf0, 0x48, 0x0f, 0xc1, 0x0b]),
        ("xchg", &[0x48, 0x87, 0x0b]),
    ];
    for (name, operation) in operations {
        for fault in [false, true] {
            let cold = if fault { READ_ONLY } else { DATA + 0x6000 };
            let pointer = DATA + 0x4000;
            let mut expected = [0xa5; 16];
            expected[..8].copy_from_slice(&pointer.to_le_bytes());
            let mut asm = Asm::new(CODE);
            asm.raw(&[0x0f, 0x57, 0xc1]); // xorps xmm0, xmm1 (dirty home)
            asm.raw(operation);
            asm.raw(&[0xf3, 0x0f, 0x7f, 0x06]); // movdqu [rsi], xmm0
            asm.raw(&[0x48, 0x8b, 0x16]); // mov rdx, [rsi]
            asm.raw(&[0x48, 0x8b, 0x12]); // mov rdx, [rdx]
            asm.hlt();
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &asm.bytes);
                machine.sse(29);
                let fp = machine.fp.as_mut().unwrap();
                fp.sse.xmm[0] = [0x55; 16];
                fp.sse.xmm[1] = expected.map(|byte| byte ^ 0x55);
                machine.state.gpr[Register::Rbx as usize] = cold;
                machine.state.gpr[Register::Rcx as usize] = 1;
                machine.state.gpr[Register::Rax as usize] = 0x11;
                machine.state.gpr[Register::Rsi as usize] = DATA_PTR;
                put_qword(&machine.bus, pointer, 0x1234_5678_9abc_def0);
                if !fault {
                    put_qword(&machine.bus, cold, 0x11);
                }
            };
            for budget in if fault { &[6][..] } else { &[2, 6][..] } {
                let mut reference = Machine::new(0x531);
                let mut turbo = Machine::new(0x531);
                prepare(&mut reference);
                prepare(&mut turbo);
                let mut engine = TurboEngine::new_for_vcpu_order(
                    0,
                    super::MemoryOrder::Tso,
                    super::test_arena().expect("test arena"),
                )
                .expect("turbo engine");
                engine.test_atomic_helper_clobbers_v16 = true;
                let left = run_reference(&mut reference, *budget);
                let right = run_turbo(&mut turbo, &mut engine, *budget);
                assert_eq!(
                    difference(&reference, &turbo, &view(&left), &view(&right)),
                    None,
                    "{name} fault={fault} budget={budget}"
                );
                assert!(
                    engine.stats.compiled_instructions >= 2,
                    "{name}: {:?}",
                    engine.stats
                );
                assert!(engine.stats.helper_writes > 0, "{name}: {:?}", engine.stats);
                assert_eq!(
                    turbo.fp.as_ref().unwrap().sse.xmm[0],
                    expected,
                    "{name} fault={fault}"
                );
                if fault {
                    assert!(left.page_fault.is_some(), "{name}: expected write fault");
                    assert_eq!(engine.stats.retired, 1, "{name}: {:?}", engine.stats);
                    assert!(engine.stats.tlb_fallbacks > 0, "{name}: {:?}", engine.stats);
                } else {
                    let expected_native = if *budget == 6 { 5 } else { *budget };
                    let expected_general = u64::from(*budget == 6);
                    assert_eq!(
                        engine.stats.retired, expected_native,
                        "{name}: {:?}",
                        engine.stats
                    );
                    assert_eq!(
                        engine.stats.general_steps, expected_general,
                        "{name}: {:?}",
                        engine.stats
                    );
                    assert!(engine.stats.tlb_fills > 0, "{name}: {:?}", engine.stats);
                    if *budget == 6 {
                        assert_eq!(turbo.state.activity, Some(CpuActivity::Halted), "{name}");
                        assert_eq!(get_qword(&turbo.bus, DATA_PTR), pointer, "{name}");
                        assert_eq!(
                            get_qword(&turbo.bus, DATA_PTR + 8),
                            u64::from_le_bytes([0xa5; 8]),
                            "{name}"
                        );
                        assert_eq!(
                            turbo.state.gpr[Register::Rdx as usize],
                            0x1234_5678_9abc_def0,
                            "{name}"
                        );
                    }
                }
            }
        }
    }
}

/// CRC32 in every source width, register and memory: one NEON CRC32C instruction per chunk
/// (TURBO_GEEKBENCH T4), against the general step by every run; the directed cases pin the
/// zero-extension of the accumulator and a memory source.
#[test]
fn crc32_matches_the_general_step() {
    check_templates(&["crc32"], 24);
    let cases: [(&str, &[u8], u64); 3] = [
        ("crc32 eax, ebx", &[0xf2, 0x0f, 0x38, 0xf1, 0xc3], 87),
        ("crc32 rbx, bl", &[0xf2, 0x48, 0x0f, 0x38, 0xf0, 0xdb], 89),
        ("crc32 eax, [rdx]", &[0xf2, 0x0f, 0x38, 0xf1, 0x02], 91),
    ];
    for (name, code, seed) in cases {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, code);
            machine.sse(37);
            machine.state.gpr[Register::Rax as usize] = 0xdead_beef;
            machine.state.gpr[Register::Rbx as usize] = 0x1234_5678_9abc_def0;
            machine.state.gpr[Register::Rdx as usize] = DATA_PTR;
            put_qword(&machine.bus, DATA_PTR, 0x0123_4567_89ab_cdef);
        };
        let out = Case::new(name, seed, &prepare)
            .program(code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 1, "{name}: {:?}", out.report);
        assert_eq!(out.stats.retired, 1, "{name}: {:?}", out.stats);
    }
}

/// PACKSSWB/PACKUSWB/PACKSSDW and PINSRW against the general step (TURBO_GEEKBENCH T5): the
/// random register/memory forms, plus directed saturation edges (values past both byte/half
/// ranges in both operands) and a PINSRW whose immediate carries reserved high bits (lane 7).
#[test]
fn sse_pack_pinsrw_matches_the_general_step() {
    check_templates(&["sse_pack", "sse_pinsrw"], 24);
    let words = |words: [u16; 8]| {
        let mut bytes = [0u8; 16];
        for (lane, word) in words.iter().enumerate() {
            bytes[2 * lane..2 * lane + 2].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    // packsswb xmm0, xmm1 with saturation at both ends of both operands.
    directed_fp_case(
        "packsswb saturation",
        93,
        &[0x66, 0x0f, 0x63, 0xc1],
        words([
            300,
            (-300i16) as u16,
            127,
            (-128i16) as u16,
            1000,
            (-1000i16) as u16,
            0,
            1,
        ]),
        words([
            32767,
            (-32768i16) as u16,
            128,
            (-129i16) as u16,
            42,
            (-42i16) as u16,
            200,
            (-200i16) as u16,
        ]),
        0x1f80,
        true,
    );
    // packuswb xmm0, xmm1 (negative values clamp to 0, large to 255).
    directed_fp_case(
        "packuswb saturation",
        95,
        &[0x66, 0x0f, 0x67, 0xc1],
        words([
            300,
            (-300i16) as u16,
            127,
            (-128i16) as u16,
            1000,
            (-1000i16) as u16,
            0,
            1,
        ]),
        words([
            32767,
            (-32768i16) as u16,
            128,
            (-129i16) as u16,
            42,
            (-42i16) as u16,
            200,
            (-200i16) as u16,
        ]),
        0x1f80,
        true,
    );
    // pinsrw xmm0, ebx, 0xff: the lane is imm8 & 7 = 7; ebx is the seeded register value.
    directed_fp_case(
        "pinsrw lane from reserved imm bits",
        97,
        &[0x66, 0x0f, 0xc4, 0xc3, 0xff],
        words([1, 2, 3, 4, 5, 6, 7, 8]),
        [0; 16],
        0x1f80,
        true,
    );
}

/// MOV r64, CR3/CR2 reads (TURBO_GEEKBENCH T7) and XCHG reg, reg (T8) against the general
/// step: the CR reads pin the in-code path on the exact RAX and into-register forms; the
/// `90+rd` XCHG spelling is directed (the `87` forms are the random template).
#[test]
fn cr23_reads_and_xchg_reg_match_the_general_step() {
    check_templates(&["xchg_reg"], 24);
    for (name, code, seed) in [
        (
            "mov rax, cr3",
            [0x48, 0x0f, 0x20, 0xd8][..].to_vec(),
            107u64,
        ),
        ("mov rcx, cr3", [0x48, 0x0f, 0x20, 0xd9][..].to_vec(), 109),
        ("mov rax, cr2", [0x0f, 0x20, 0xd0][..].to_vec(), 111),
        ("mov rcx, cr2", [0x48, 0x0f, 0x20, 0xd1][..].to_vec(), 113),
        ("xchg rax, rbx", [0x48, 0x93][..].to_vec(), 115),
    ] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(37);
            machine.fp_sse_declared = true;
            machine.state.cr3 = Some(0x1000);
            machine.state.cr2 = Some(0x0000_7f00_0000_1000);
            machine.state.gpr[Register::Rax as usize] = 0x1111_2222_3333_4444;
            machine.state.gpr[Register::Rbx as usize] = 0x5555_6666_7777_8888;
            machine.state.gpr[Register::Rcx as usize] = 0x9999_aaaa_bbbb_cccc;
        };
        let out = Case::new(name, seed, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 1, "{name}: {:?}", out.report);
        assert_eq!(out.stats.retired, 1, "{name}: {:?}", out.stats);
    }
}

/// REG-PIN stage 4: the packed integer forms with a NEON template (register and aligned memory
/// sources), PMOVMSKB, PSHUFD/PSHUFLW/PSHUFHW and PEXTRW, in both memory orders.
#[test]
fn sse_integer_forms_match_the_general_step() {
    check_templates(&["sse_int", "sse_int_mem"], 6);
    check_templates_at_order(
        &["sse_int", "sse_int_mem"],
        3,
        &[],
        false,
        super::MemoryOrder::Tso,
    );
}

/// TURBO_SSE S5: the SSE4.1/SSE4.2 forms with a template (PTEST, the widenings, PMULDQ,
/// PCMPEQQ/PCMPGTQ, PACKUSDW, PMIN*/PMAX*, PMULLD, the blends, INSERTPS, PEXTR*/EXTRACTPS and
/// PINSR*), register and memory, in both memory orders.
#[test]
fn sse4_forms_match_the_general_step() {
    check_templates(&["sse4_reg", "sse4_mem"], 6);
    check_templates_at_order(
        &["sse4_reg", "sse4_mem"],
        3,
        &[],
        false,
        super::MemoryOrder::Tso,
    );
}

/// TURBO_SSE S5: PTEST with the AND intersecting only in the high quadword (ZF must be 0;
/// the low-only computation once set it wrongly), and the disjoint case (ZF = 1, CF = 0).
#[test]
fn ptest_high_quadword_zf_matches_the_general_step() {
    let code = [0x66, 0x0F, 0x38, 0x17, 0xC1, 0xF4];
    let lane = |dst: [u8; 16], src: [u8; 16]| {
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(29);
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.xmm[0] = dst;
            fp.sse.xmm[1] = src;
        };
        Case::new("ptest high", 29, &prepare)
            .program(&code)
            .budget(10)
            .calls(1)
            .fresh()
            .check()
    };
    let mut high = [0u8; 16];
    high[8] = 1;
    let mut low = [0u8; 16];
    low[0] = 1;
    // (dst & src) nonzero only in bits 127:64: ZF = 0, CF = 1 (src subset of dst).
    lane(high, high);
    // Disjoint: ZF = 1, CF = 0 (src has a bit outside dst).
    lane(high, low);
    // Intersecting only in the low quadword: ZF = 0, CF = 1.
    lane(low, low);
}

/// TURBO_SSE S4: the SSE2 integer remainder (PMULHW/HUW, PMADDWD, PMULUDQ, PSADBW, the
/// shifts by an XMM count), MASKMOVDQU and the MMX forms (binary, shifts, shuffles, SSSE3,
/// moves, MOVDQ2Q/MOVQ2DQ, EMMS), register and memory, in both memory orders. The MMX
/// register-file effect (TOP/tag) compares through the x87 state.
#[test]
fn sse2_mmx_remainder_matches_the_general_step() {
    let names = [
        "sse2_mul_reg",
        "sse2_mul_mem",
        "sse2_shift_reg",
        "sse2_shift_mem",
        "maskmovdqu",
        "mmx_reg",
        "mmx_mem",
        "mmx_shift_imm",
    ];
    check_templates(&names, 6);
    check_templates_at_order(&names, 3, &[], false, super::MemoryOrder::Tso);
}

/// S7-32 J1a: the moves of halves (MOVLHPS, MOVHLPS, MOVLPS/MOVLPD/MOVHPS/MOVHPD), scalars
/// (MOVSD/MOVSS) and general registers (MOVD/MOVQ r/m, xmm; MOVQ xmm, xmm/m64), MOVNTDQA and
/// PREFETCHW.
#[test]
fn sse_part_moves_and_prefetchw_match_the_general_step() {
    check_templates(
        &["sse_half", "sse_scalar", "sse_gpr", "movntdqa", "prefetchw"],
        6,
    );
}

/// REX.W and REX.X on the register forms of MOVUPS, MOVUPD, MOVAPS, MOVAPD, MOVSD and MOVSS
/// (`[F2|F3|66] [REX] 0F 10/11/28/29`, mod = 11; Windows' memchr/strlen code writes them). They
/// decode to the same operation as without the bits, so the engine compiles them as before: the
/// block runs to its final HLT with nothing but the HLT on the general step, and the state equals
/// that of the general step on every seed. (PMOVMSKB has no template: it runs on the general step.)
#[test]
fn sse_register_moves_with_rex_w_or_rex_x_are_compiled_and_match_the_general_step() {
    // (prefix, REX, opcode, ModRM): REX.W, REX.X and both, with REX.R/REX.B reaching xmm8-15.
    let forms: [(&[u8], u8, u8, u8); 14] = [
        (&[], 0x48, 0x28, 0xca),     // movaps xmm1, xmm2
        (&[], 0x4d, 0x28, 0xd9),     // movaps xmm11, xmm9
        (&[], 0x42, 0x29, 0xe3),     // movaps xmm3, xmm4 (store form)
        (&[], 0x4a, 0x10, 0xc5),     // movups xmm0, xmm5
        (&[], 0x49, 0x11, 0xf8),     // movups xmm8, xmm7 (store form)
        (&[0x66], 0x48, 0x28, 0xdc), // movapd xmm3, xmm4
        (&[0x66], 0x4c, 0x29, 0xd6), // movapd xmm14, xmm10 (store form)
        (&[0x66], 0x4b, 0x10, 0xea), // movupd xmm5, xmm10
        (&[0x66], 0x46, 0x11, 0xc1), // movupd xmm1, xmm8 (store form)
        (&[0xf2], 0x48, 0x10, 0xca), // movsd xmm1, xmm2
        (&[0xf2], 0x4f, 0x11, 0xf9), // movsd xmm9, xmm15 (store form)
        (&[0xf3], 0x4a, 0x10, 0xd6), // movss xmm2, xmm6
        (&[0xf3], 0x48, 0x11, 0xc7), // movss xmm7, xmm0 (store form)
        (&[0xf3], 0x4d, 0x10, 0xe5), // movss xmm12, xmm13
    ];
    let mut program = Vec::new();
    for (prefix, rex, opcode, modrm) in forms {
        program.extend_from_slice(prefix);
        program.extend_from_slice(&[rex, 0x0f, opcode, modrm]);
    }
    // The immediate shifts of XMM registers under a REX other than 0x41: REX.B selects xmm8-15.
    for bytes in [
        &[0x66, 0x48, 0x0f, 0x73, 0xd9, 0x08][..], // psrldq xmm1, 8 (REX.W)
        &[0x66, 0x42, 0x0f, 0x73, 0xd9, 0x08],     // psrldq xmm1, 8 (REX.X)
        &[0x66, 0x40, 0x0f, 0x73, 0xd9, 0x08],     // psrldq xmm1, 8 (empty REX)
        &[0x66, 0x44, 0x0f, 0x73, 0xd9, 0x08],     // psrldq xmm1, 8 (REX.R, unused)
        &[0x66, 0x49, 0x0f, 0x73, 0xf9, 0x05],     // pslldq xmm9, 5 (REX.WB)
        &[0x66, 0x48, 0x0f, 0x72, 0xe1, 0x03],     // psrad xmm1, 3
        &[0x66, 0x4b, 0x0f, 0x71, 0xf2, 0x02],     // psllw xmm10, 2
    ] {
        program.extend_from_slice(bytes);
    }
    program.push(0xf4); // HLT
    for seed in 1..=6u64 {
        let outcome = run_program("rex w/x register moves", seed, CODE, &program, 100_000)
            .unwrap_or_else(|message| panic!("{message}"));
        assert_eq!(outcome.report.exit, "Run(Halted)", "seed {seed}");
        assert!(
            outcome.stats.general_steps <= 1 && outcome.stats.retired >= forms.len() as u64 + 7,
            "seed {seed}: general steps {}, retired {}",
            outcome.stats.general_steps,
            outcome.stats.retired
        );
    }
}

/// The sequence that stopped the Windows installation ("Installing 42 %"): `PMOVMSKB rax, xmm1`
/// with REX.W followed by `BSF rax, rax` (the strlen/memchr idiom). PMOVMSKB runs on the general
/// step and BSF in the compiled block (or on the general step too); the registers and the flags
/// (ZF, and the rest as the general step leaves them) end as in a run of the general step alone,
/// on seeds that give a mask with bits set and on seeds that give none.
#[test]
fn pmovmskb_with_rex_w_followed_by_bsf_matches_the_general_step() {
    let mut program = vec![0x66, 0x48, 0x0f, 0xd7, 0xc1]; // pmovmskb rax, xmm1
    program.extend([0x48, 0x0f, 0xbc, 0xc0]); // bsf rax, rax
    program.push(0xf4); // HLT
    for seed in 1..=24u64 {
        let outcome = run_program("pmovmskb rex.w + bsf", seed, CODE, &program, 100_000)
            .unwrap_or_else(|message| panic!("{message}"));
        assert_eq!(outcome.report.exit, "Run(Halted)", "seed {seed}");
    }
}

/// S7-32 J1a: the ten shifts of an XMM register by an immediate, each with the counts of
/// [`XMM_SHIFT_COUNTS`].
#[test]
fn sse_shifts_by_an_immediate_match_the_general_step() {
    check_templates(&["sse_shift_imm"], 3);
}

/// S7-32: an SSE program (every template variant once, then HLT) where the general step does not
/// run the forms as the templates do: no FP member (`Unsupported`), CR0.TS = 1 (`#NM`), CR0.EM = 1
/// and CR4.OSFXSR = 0 (`#UD`), with an IDT (the handler halts) and without one (the loop stops).
#[test]
fn sse_forms_with_the_gate_closed_match_the_general_step() {
    sse_gate_closed_cases(false);
}

/// The cases of [`sse_forms_with_the_gate_closed_match_the_general_step`], with `user` on the CPL3
/// machine (ADR-0023 slice C5b; "without an IDT" clears its IDTR).
fn sse_gate_closed_cases(user: bool) {
    sse_gate_closed_cases_at_order(user, super::MemoryOrder::Relaxed);
}

pub(super) fn sse_gate_closed_cases_at_order(user: bool, order: super::MemoryOrder) {
    // S7-32 J1a (review A1): the families of the gate, every variant (of the immediate shifts each
    // kind once, count 1) as a program of its own, "variant; HLT": with the gate closed the run
    // ends at its first SSE instruction, so in one program of all variants only the first one
    // would meet the gate. The program of all variants in a row is kept as the first case.
    let families = [
        "sse_reg",
        "sse_mem",
        "sse_half",
        "sse_scalar",
        "sse_gpr",
        "sse_shift_imm",
        "movntdqa",
        "sse_int",
        "sse_int_mem",
    ];
    let mut programs: Vec<(String, Vec<u8>)> = Vec::new();
    let mut rng = Rng::new(0x55E0);
    let mut asm = Asm::new(CODE);
    for name in families {
        let template = template(name);
        for variant in 0..template.variants {
            (template.emit)(&mut asm, &mut rng, variant);
        }
    }
    asm.hlt();
    programs.push(("all variants".to_owned(), asm.bytes));
    for name in families {
        let template = template(name);
        let variants = if name == "sse_shift_imm" {
            10..20
        } else {
            0..template.variants
        };
        for variant in variants {
            let mut rng = Rng::new(0x55E1 + variant);
            let mut asm = Asm::new(CODE);
            (template.emit)(&mut asm, &mut rng, variant);
            asm.hlt();
            programs.push((format!("{name} {variant}"), asm.bytes));
        }
    }
    type Setup = fn(&mut Machine);
    let setups: [(&str, Setup); 4] = [
        ("no FP member", |machine| {
            machine.state.cr4 = machine.state.cr4.map(|cr4| cr4 | CR4_OSFXSR);
        }),
        ("CR0.TS", |machine| {
            machine.sse(3);
            machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | 1 << 3);
        }),
        ("CR0.EM", |machine| {
            machine.sse(4);
            machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | 1 << 2);
        }),
        ("CR4.OSFXSR clear", |machine| {
            machine.sse(5);
            machine.state.cr4 = machine.state.cr4.map(|cr4| cr4 & !CR4_OSFXSR);
        }),
    ];
    for (program_name, program) in &programs {
        for (name, setup) in setups {
            for with_idt in [false, true] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, program);
                    randomize(machine, &mut Rng::new(11));
                    setup(machine);
                    if with_idt {
                        machine.idt();
                    } else {
                        machine.state.idtr = None;
                    }
                };
                let case = Case::new(
                    format!("sse gate: {program_name}, {name}, idt {with_idt}"),
                    1,
                    &prepare,
                );
                if user { case.user() } else { case }
                    .memory_order(order)
                    .program(program)
                    .check();
            }
        }
    }
}

/// S7-32: the edges of the 16-byte accesses of the SSE templates, each against the general step:
/// an aligned form at an address that is not 16-byte aligned (`#GP`), an access crossing a page,
/// a non-canonical address, the MMIO page, an unmapped page and the read-only page (`#PF`), a
/// store into the page table (through its window) and into translated code (both watched).
#[test]
fn sse_access_edges_match_the_general_step() {
    sse_access_edge_cases(false);
}

/// The cases of [`sse_access_edges_match_the_general_step`], with `user` on the CPL3 machine and
/// the supervisor page too (ADR-0023 slice C5b: `fill128` takes the rights of the CPL3 context).
fn sse_access_edge_cases(user: bool) {
    sse_access_edge_cases_at_order(user, super::MemoryOrder::Relaxed);
}

pub(super) fn sse_access_edge_cases_at_order(user: bool, order: super::MemoryOrder) {
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    let mut add = |name: &str, build: &dyn Fn(&mut Asm)| {
        let mut asm = Asm::new(CODE);
        build(&mut asm);
        asm.raw(&filler(RAX));
        asm.hlt();
        cases.push((name.to_owned(), asm.bytes));
    };
    // MOVAPS xmm1, [rbx + 8]; MOVDQA [rbx + 4], xmm2; MOVNTDQ [rbx + 1], xmm3; ANDPS xmm4, [rbx + 2].
    add("movaps load unaligned", &|asm| {
        asm.enc(&[], false, false, &[0x0F, 0x28], 1, Rm::M(RBX, 8), &[])
    });
    add("movdqa store unaligned", &|asm| {
        asm.enc(&[0x66], false, false, &[0x0F, 0x7F], 2, Rm::M(RBX, 4), &[])
    });
    add("movntdq unaligned", &|asm| {
        asm.enc(&[0x66], false, false, &[0x0F, 0xE7], 3, Rm::M(RBX, 1), &[])
    });
    add("andps unaligned", &|asm| {
        asm.enc(&[], false, false, &[0x0F, 0x54], 4, Rm::M(RBX, 2), &[])
    });
    // REG-PIN stage 4: PCMPEQB, PADDD (the NEON forms) and PSHUFLW with an unaligned m128.
    add("pcmpeqb unaligned", &|asm| {
        asm.enc(&[0x66], false, false, &[0x0F, 0x74], 4, Rm::M(RBX, 8), &[])
    });
    add("paddd unaligned", &|asm| {
        asm.enc(&[0x66], false, false, &[0x0F, 0xFE], 12, Rm::M(RBX, 4), &[])
    });
    add("pshuflw unaligned", &|asm| {
        asm.enc(
            &[0xF2],
            false,
            false,
            &[0x0F, 0x70],
            5,
            Rm::M(RBX, 1),
            &[0x1B],
        )
    });
    for (offset, name) in [(0xFF8, "crossing"), (0xFF1, "crossing by one")] {
        add(&format!("movups load {name}"), &|asm| {
            asm.enc(&[], false, false, &[0x0F, 0x10], 5, Rm::M(RBX, offset), &[])
        });
        add(&format!("movdqu store {name}"), &|asm| {
            asm.enc(
                &[0xF3],
                false,
                false,
                &[0x0F, 0x7F],
                6,
                Rm::M(RBX, offset),
                &[],
            )
        });
    }
    let supervisor: &[(u64, &str)] = if user {
        &[(SUPERVISOR + 0x30, "supervisor")]
    } else {
        &[]
    };
    for &(address, name) in [
        (0x0000_8000_0000_0000u64, "non-canonical"),
        (MMIO_LINEAR + 0x40, "mmio"),
        (UNMAPPED + 0x10, "unmapped"),
        (READ_ONLY + 0x20, "read-only"),
        (PT_WINDOW + 0x100, "page table"),
        (CODE + 0x10, "translated code"),
    ]
    .iter()
    .chain(supervisor)
    {
        add(&format!("movups load {name}"), &|asm| {
            asm.mov_imm(RDI, address);
            asm.enc(&[], false, false, &[0x0F, 0x10], 7, Rm::M(RDI, 0), &[]);
        });
        add(&format!("movups store {name}"), &|asm| {
            asm.mov_imm(RDI, address);
            asm.enc(&[], false, false, &[0x0F, 0x11], 7, Rm::M(RDI, 0), &[]);
        });
        add(&format!("movd load {name}"), &|asm| {
            asm.mov_imm(RDI, address);
            asm.enc(&[0x66], false, false, &[0x0F, 0x6E], 8, Rm::M(RDI, 0), &[]);
        });
        // REG-PIN stage 4: a NEON form with an aligned m128 source.
        add(&format!("pcmpeqw load {name}"), &|asm| {
            asm.mov_imm(RDI, address);
            asm.enc(&[0x66], false, false, &[0x0F, 0x75], 10, Rm::M(RDI, 0), &[]);
        });
        // S7-32 J1a: the 4- and 8-byte parts.
        add(&format!("movsd load {name}"), &|asm| {
            asm.mov_imm(RDI, address);
            asm.enc(&[0xF2], false, false, &[0x0F, 0x10], 9, Rm::M(RDI, 0), &[]);
        });
        add(&format!("movsd store {name}"), &|asm| {
            asm.mov_imm(RDI, address);
            asm.enc(&[0xF2], false, false, &[0x0F, 0x11], 9, Rm::M(RDI, 0), &[]);
        });
        add(&format!("movss store {name}"), &|asm| {
            asm.mov_imm(RDI, address);
            asm.enc(&[0xF3], false, false, &[0x0F, 0x11], 10, Rm::M(RDI, 0), &[]);
        });
        add(&format!("movhps store {name}"), &|asm| {
            asm.mov_imm(RDI, address);
            asm.enc(&[], false, false, &[0x0F, 0x17], 11, Rm::M(RDI, 0), &[]);
        });
        add(&format!("movlps load {name}"), &|asm| {
            asm.mov_imm(RDI, address);
            asm.enc(&[], false, false, &[0x0F, 0x12], 12, Rm::M(RDI, 0), &[]);
        });
        add(&format!("movd store {name}"), &|asm| {
            asm.mov_imm(RDI, address);
            asm.enc(&[0x66], false, false, &[0x0F, 0x7E], 13, Rm::M(RDI, 0), &[]);
        });
        add(&format!("prefetchw {name}"), &|asm| {
            asm.mov_imm(RDI, address);
            asm.enc(&[], false, false, &[0x0F, 0x0D], 1, Rm::M(RDI, 0), &[]);
        });
    }
    // S7-32 J1a: parts crossing a page, a stack operand at a non-canonical RSP (#SS), MOVNTDQA at
    // an address that is not 16-byte aligned (#GP), a MOVSD store into the next instruction (the
    // translated code changes: the store and the new bytes are seen).
    for (offset, name) in [(0xFFC, "crossing"), (0xFFF, "crossing by seven")] {
        add(&format!("movsd load {name}"), &|asm| {
            asm.enc(
                &[0xF2],
                false,
                false,
                &[0x0F, 0x10],
                1,
                Rm::M(RBX, offset),
                &[],
            )
        });
        add(&format!("movq store {name}"), &|asm| {
            asm.enc(
                &[0x66],
                false,
                false,
                &[0x0F, 0xD6],
                2,
                Rm::M(RBX, offset),
                &[],
            )
        });
        // Review: a 4-byte store that crosses the page too (at 0xFFE and 0xFFF).
        let crossing4 = if offset == 0xFFC { 0xFFE } else { 0xFFF };
        add(&format!("movss store {name}"), &|asm| {
            asm.enc(
                &[0xF3],
                false,
                false,
                &[0x0F, 0x11],
                3,
                Rm::M(RBX, crossing4),
                &[],
            )
        });
        add(&format!("movhpd load {name}"), &|asm| {
            asm.enc(
                &[0x66],
                false,
                false,
                &[0x0F, 0x16],
                4,
                Rm::M(RBX, offset),
                &[],
            )
        });
    }
    add("movsd load at a non-canonical rsp", &|asm| {
        asm.mov_imm(RSP, 0x0000_8000_0000_0010);
        asm.enc(&[0xF2], false, false, &[0x0F, 0x10], 5, Rm::M(RSP, 8), &[]);
    });
    add("movntdqa unaligned", &|asm| {
        asm.enc(
            &[0x66],
            false,
            false,
            &[0x0F, 0x38, 0x2A],
            6,
            Rm::M(RBX, 8),
            &[],
        )
    });
    add("movsd store into the next instruction", &|asm| {
        // lea rdi, [rip + 5] (the next instruction); movsd [rdi], xmm7; mov eax, imm32 (patched).
        let mut probe = Asm::new(asm.pc());
        lea_rip(&mut probe, RDI, 0);
        let target = probe.pc() + 4;
        lea_rip(asm, RDI, target);
        asm.enc(&[0xF2], false, false, &[0x0F, 0x11], 7, Rm::M(RDI, 0), &[]);
        asm.mov_imm32(RAX, 0x1234_5678);
    });
    // At CPL3: the engine ran CPL3 code and its memory helper (the edges are reached from
    // generated code, not only by the general step).
    let (mut in_code, mut helper) = (0, 0);
    for (name, program) in &cases {
        for with_idt in [false, true] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, program);
                randomize(machine, &mut Rng::new(12));
                machine.sse(12);
                if with_idt {
                    machine.idt();
                } else {
                    machine.state.idtr = None;
                }
            };
            let case = Case::new(format!("sse edge: {name}, idt {with_idt}"), 1, &prepare);
            let outcome = if user { case.user() } else { case }
                .memory_order(order)
                .program(program)
                .check();
            in_code += outcome.stats.cpl3_retired;
            helper += outcome.stats.helper_reads + outcome.stats.helper_writes;
        }
    }
    if user {
        assert!(in_code > 0 && helper > 0, "{in_code} {helper}");
    }
}

/// REG-PIN stage 7: the 16-byte SSE accesses that cross the boundary of two RAM pages, at every
/// split of the access (the last 1 to 15 bytes of the page), both ways, through 4 KiB pages of the
/// data and inside the 2 MiB page: generated code makes both spans (`cross128`: the walk of each
/// page and the bytes of the two, with the accessed and dirty bits the general step sets), with no
/// general step but the final HLT. Every program makes the access twice (the TLB entries of the
/// first one serve nothing: the template asks the helper for each crossing access).
#[test]
fn sse_accesses_across_a_ram_page_boundary_match_the_general_step() {
    for (base, name) in [
        (DATA + 0x2000, "4 KiB pages"),
        (BIG_PTR + 0x1000, "2 MiB page"),
    ] {
        for split in 1..16i32 {
            for store in [false, true] {
                let mut asm = Asm::new(CODE);
                asm.mov_imm(RDI, base);
                for _ in 0..2 {
                    if store {
                        // MOVDQU [rdi - split], xmm6; MOVUPS [rdi - split], xmm6.
                        asm.enc(
                            &[0xF3],
                            false,
                            false,
                            &[0x0F, 0x7F],
                            6,
                            Rm::M(RDI, -split),
                            &[],
                        );
                    } else {
                        asm.enc(&[], false, false, &[0x0F, 0x10], 5, Rm::M(RDI, -split), &[]);
                    }
                }
                // The flags of the entry are those a consumer reads: the path takes none.
                asm.raw(&[0x0F, 0x94, 0xC0]); // sete al
                asm.raw(&[0x0F, 0x92, 0xC1]); // setb cl
                asm.raw(&filler(RAX));
                asm.hlt();
                let program = asm.bytes;
                let case = format!(
                    "{name}, split {split}, {}",
                    if store { "store" } else { "load" }
                );
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &program);
                    randomize(machine, &mut Rng::new(0x5742));
                    machine.sse(0x5743);
                };
                let (relaxed, tso) = Case::new(&case, 1, &prepare)
                    .program(&program)
                    .check_both_orders();
                for outcome in [&relaxed, &tso] {
                    assert_eq!(outcome.report.exit, "Run(Halted)", "{case}");
                    assert_eq!(
                        outcome.stats.general_steps, 1,
                        "{case}: {:?}",
                        outcome.stats
                    );
                    assert!(
                        outcome.stats.sse_cross_page_accesses >= 2,
                        "{case}: {:?}",
                        outcome.stats
                    );
                }
            }
        }
    }
}

/// REG-PIN stage 7 in the parallel memory turn (the engine does not own the memory): a crossing
/// read is made by generated code (`cross128`, the two `load_bytes` of the general step's own
/// split), a crossing store refuses (`Refusal::CrossPage`, as the scalar `cross_page_access`
/// refuses both directions there) and the general step makes it. Each against the general step.
#[test]
fn sse_accesses_across_a_page_in_parallel_mode_match_the_general_step() {
    for split in [1, 8, 15] {
        for store in [false, true] {
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RDI, DATA + 0x2000);
            if store {
                asm.enc(
                    &[0xF3],
                    false,
                    false,
                    &[0x0F, 0x7F],
                    6,
                    Rm::M(RDI, -split),
                    &[],
                );
            } else {
                asm.enc(&[], false, false, &[0x0F, 0x10], 5, Rm::M(RDI, -split), &[]);
            }
            asm.raw(&filler(RAX));
            asm.hlt();
            let program = asm.bytes;
            let case = format!(
                "parallel, split {split}, {}",
                if store { "store" } else { "load" }
            );
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &program);
                randomize(machine, &mut Rng::new(0x5746));
                machine.sse(0x5747);
                machine
                    .bus
                    .set_execution_mode(crate::ExecutionMode::Parallel);
            };
            let (relaxed, tso) = Case::new(&case, 1, &prepare)
                .program(&program)
                .check_both_orders();
            for outcome in [&relaxed, &tso] {
                assert_eq!(outcome.report.exit, "Run(Halted)", "{case}");
                // A read stays in generated code; a store leaves to the general step (the
                // instruction and the final HLT).
                assert_eq!(
                    outcome.stats.general_steps,
                    if store { 2 } else { 1 },
                    "{case}: {:?}",
                    outcome.stats
                );
                assert_eq!(
                    outcome.stats.sse_cross_page_accesses,
                    if store { 0 } else { 1 },
                    "{case}: {:?}",
                    outcome.stats
                );
            }
        }
    }
}

/// A 16-byte SSE access across a page boundary that the engine leaves to the general step, each
/// against it: into or out of a page that is not present (`#PF` of the general step with no byte
/// stored), out of the read-only page, into ROM, a store into the page table window and into the
/// code pages of the program (watched), a load out of the MMIO page, and a second page that is not
/// canonical.
#[test]
fn sse_accesses_across_a_page_the_engine_leaves_match_the_general_step() {
    let cases: [(&str, u64); 7] = [
        ("into unmapped", UNMAPPED - 8),
        ("out of read-only", AFTER_READ_ONLY - 8),
        ("into rom", ROM_LINEAR - 8),
        ("out of mmio", MMIO_LINEAR + 0x1000 - 8),
        ("into non-canonical", 0x0000_7FFF_FFFF_FFF8),
        ("into page table window", PD_WINDOW - 8),
        ("into code", CODE + 0x1000 - 8),
    ];
    for (name, address) in cases {
        for store in [false, true] {
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RDI, address);
            if store {
                asm.enc(&[0xF3], false, false, &[0x0F, 0x7F], 6, Rm::M(RDI, 0), &[]);
            } else {
                asm.enc(&[], false, false, &[0x0F, 0x10], 5, Rm::M(RDI, 0), &[]);
            }
            asm.raw(&filler(RAX));
            asm.hlt();
            let program = asm.bytes;
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &program);
                randomize(machine, &mut Rng::new(0x5744));
                machine.sse(0x5745);
                machine.idt();
            };
            let case = format!("{name}, {}", if store { "store" } else { "load" });
            Case::new(case, 1, &prepare)
                .program(&program)
                .check_both_orders();
        }
    }
}

/// REG-PIN stage 8: `MOV m16, Sreg` (the visible selector stored with 16 bits through the flat
/// DS) at the last byte of a page (the store crosses into the next one; generated code makes it,
/// `general_steps == 1`), and at pages the general step faults on (nothing stored), each
/// against it; every Sreg of the memory form (ES, CS, SS, DS, FS, GS).
#[test]
fn mov_sreg_memory_edges_match_the_general_step() {
    let edges: [(&str, u64, bool); 5] = [
        ("across a page", DATA + 0x2000 - 1, true),
        ("unmapped", UNMAPPED - 1, false),
        ("out of read-only", AFTER_READ_ONLY - 1, false),
        ("into rom", ROM_LINEAR - 1, false),
        ("into the page table window", PD_WINDOW - 1, false),
    ];
    for (name, address, generated) in edges {
        for sreg in 0..6u8 {
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RDI, address);
            asm.enc(&[], false, false, &[0x8C], sreg, Rm::M(RDI, 0), &[]);
            asm.raw(&filler(RAX));
            asm.hlt();
            let program = asm.bytes;
            let case = format!("{name}, sreg {sreg}");
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &program);
                randomize(machine, &mut Rng::new(0x5748));
                machine.idt();
            };
            let (relaxed, tso) = Case::new(&case, 1, &prepare)
                .program(&program)
                .check_both_orders();
            for outcome in [&relaxed, &tso] {
                if generated {
                    assert_eq!(outcome.report.exit, "Run(Halted)", "{case}");
                    assert_eq!(
                        outcome.stats.general_steps, 1,
                        "{case}: {:?}",
                        outcome.stats
                    );
                }
            }
        }
    }
}

/// S7-32 J1a: a budget that ends at every instruction of a block of ALU forms, moves and the new
/// SSE parts and shifts (MOVSD/MOVSS, MOVLHPS and the halves, MOVQ/MOVD, PSRLDQ and the other
/// immediate shifts).
#[test]
fn every_budget_inside_a_block_with_sse_parts_matches_the_general_step() {
    let pool: Vec<&Template> = [
        "alu_rr",
        "mov",
        "sse_half",
        "sse_scalar",
        "sse_gpr",
        "sse_shift_imm",
    ]
    .iter()
    .map(|name| template(name))
    .collect();
    let program = sequence(CODE, 79, &pool);
    let total = run_program("sse budget probe", 79, CODE, &program, 100_000)
        .unwrap()
        .retired;
    let mut failures = Vec::new();
    for budget in 1..=total {
        if let Err(message) =
            run_program(&format!("sse budget {budget}"), 79, CODE, &program, budget)
        {
            failures.push(message);
            break;
        }
    }
    assert!(
        failures.is_empty(),
        "turbo mismatch:\n{}",
        failures.join("\n\n")
    );
}

/// S7-32 J1a: a fault of a new SSE part as the third instruction of six (`#PF` of a MOVSD load and
/// of a MOVHPS store at an unmapped page, `#PF` W of a MOVQ store into the read-only page, `#GP` of
/// a MOVSS load at a non-canonical address): the two instructions before it run in generated code,
/// the general step raises the fault; with an IDT (the handler halts) and without one.
#[test]
fn sse_part_faults_match_the_general_step() {
    let mut programs: Vec<(&str, Vec<u8>)> = Vec::new();
    let mut add = |name: &'static str, address: u64, build: &dyn Fn(&mut Asm)| {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RDI, address);
        asm.op(&[], 8, &[0x01], R14, Rm::R(R13), &[]);
        build(&mut asm);
        asm.op(&[], 8, &[0x01], R14, Rm::R(R13), &[]);
        asm.raw(&filler(RSI));
        asm.raw(&filler(R10));
        asm.hlt();
        programs.push((name, asm.bytes));
    };
    add("movsd load unmapped", UNMAPPED + 0x18, &|asm| {
        asm.enc(&[0xF2], false, false, &[0x0F, 0x10], 3, Rm::M(RDI, 0), &[])
    });
    add("movhps store unmapped", UNMAPPED + 0x40, &|asm| {
        asm.enc(&[], false, false, &[0x0F, 0x17], 4, Rm::M(RDI, 0), &[])
    });
    add("movq store read-only", READ_ONLY + 0x20, &|asm| {
        asm.enc(&[0x66], false, false, &[0x0F, 0xD6], 5, Rm::M(RDI, 0), &[])
    });
    add("movss load non-canonical", 0x8000_0000_0000_0000, &|asm| {
        asm.enc(&[0xF3], false, false, &[0x0F, 0x10], 6, Rm::M(RDI, 0), &[])
    });
    for (name, program) in &programs {
        for with_idt in [false, true] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, program);
                randomize(machine, &mut Rng::new(name.len() as u64));
                machine.sse(5);
                if with_idt {
                    machine.idt();
                }
            };
            let outcome = Case::new(format!("{name} idt {with_idt}"), 7, &prepare)
                .program(program)
                .check();
            assert!(
                outcome.report.exit != "Run(Halted)" || outcome.report.delivered.0 > 0,
                "{name}: no fault ({:?})",
                outcome.report
            );
            assert_generated(&outcome, name);
        }
    }
}

/// S7-32 J1b: the edges of the LOCK family, each against the general step: a destination in the
/// page table (through its window) and in translated code (both watched: the general step writes,
/// the engine sees the write), the read-only page (`#PF` with W), an unmapped page and a
/// non-canonical address, the MMIO page (a device: the general step), an operand crossing a page
/// (the general step) and one misaligned inside a page (the template), CMPXCHG16B at an address that
/// is not 16-byte aligned (`#GP(0)`); with an IDT (the handler halts) and without one.
#[test]
fn lock_family_edges_match_the_general_step() {
    lock_family_edge_cases(false);
}

/// The cases of [`lock_family_edges_match_the_general_step`]; with `user` on the CPL3 machine
/// (and the supervisor page).
pub(super) fn lock_family_edge_cases(user: bool) {
    lock_family_edge_cases_at_order(user, super::MemoryOrder::Relaxed);
}

pub(super) fn lock_family_edge_cases_at_order(user: bool, order: super::MemoryOrder) {
    type Build = fn(&mut Asm);
    let forms: [(&str, Build); 9] = [
        ("lock bts dword, 7", |asm| {
            asm.op(&[0xF0], 4, &[0x0F, 0xBA], 5, Rm::M(RDI, 0), &[7])
        }),
        ("lock btr qword, r", |asm| {
            asm.mov_imm(RCX, 0x45);
            asm.op(&[0xF0], 8, &[0x0F, 0xB3], RCX, Rm::M(RDI, 0), &[]);
        }),
        ("lock inc byte", |asm| {
            asm.op(&[0xF0], 1, &[0xFE], 0, Rm::M(RDI, 0), &[])
        }),
        ("lock and dword", |asm| {
            asm.op(&[0xF0], 4, &[0x81], 4, Rm::M(RDI, 0), &imm(4, 0xFFFF_FF7F))
        }),
        ("lock cmpxchg word", |asm| {
            asm.op(&[0xF0], 2, &[0x0F, 0xB1], RCX, Rm::M(RDI, 0), &[])
        }),
        ("lock xadd byte", |asm| {
            asm.op(&[0xF0], 1, &[0x0F, 0xC0], RDX, Rm::M(RDI, 0), &[])
        }),
        ("xchg qword", |asm| {
            asm.op(&[], 8, &[0x87], RSI, Rm::M(RDI, 0), &[])
        }),
        ("cmpxchg16b", |asm| {
            asm.op(&[0xF0], 8, &[0x0F, 0xC7], 1, Rm::M(RDI, 0), &[])
        }),
        // Review: RDX:RAX equal to the operand (loaded first): the exchange succeeds.
        ("cmpxchg16b equal", |asm| {
            asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[]);
            asm.op(&[], 8, &[0x8B], RDX, Rm::M(RDI, 8), &[]);
            asm.op(&[0xF0], 8, &[0x0F, 0xC7], 1, Rm::M(RDI, 0), &[]);
        }),
    ];
    let supervisor: &[(u64, &str)] = if user {
        &[(SUPERVISOR + 0x30, "supervisor")]
    } else {
        &[]
    };
    let addresses: &[(u64, &str)] = &[
        (PT_WINDOW + 0x100, "page table"),
        (CODE + 0x10, "translated code"),
        (READ_ONLY + 0x20, "read-only"),
        (UNMAPPED + 0x10, "unmapped"),
        (0x0000_8000_0000_0000, "non-canonical"),
        (MMIO_LINEAR + 0x40, "mmio"),
        (DATA + 0xFFC, "crossing"),
        (DATA + 0x103, "misaligned"),
        (DATA + 0x108, "aligned to 8"),
        (DATA + 0x110, "aligned to 16"),
    ];
    // The general steps of a run whose LOCK form ran in generated code: the final HLT, at CPL3
    // with an IDT also the HLT of the handler of its #GP (review B1).
    let in_code_steps = if user { 2 } else { 1 };
    let (mut in_code, mut cases) = (0, 0);
    for &(address, place) in addresses.iter().chain(supervisor) {
        for (form, build) in forms {
            // A form in RAM inside one page runs in generated code (CMPXCHG16B only at a 16-byte
            // aligned operand).
            let generated = matches!(place, "misaligned" | "aligned to 8" | "aligned to 16")
                && (!form.starts_with("cmpxchg16b") || place == "aligned to 16");
            let tso_split_lock = order == super::MemoryOrder::Tso
                && place == "misaligned"
                && !form.contains("byte")
                && !form.starts_with("cmpxchg16b");
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RDI, address);
            asm.raw(&filler(R10));
            build(&mut asm);
            asm.raw(&filler(RAX));
            asm.hlt();
            let program = asm.bytes;
            for with_idt in [false, true] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &program);
                    randomize(machine, &mut Rng::new(14));
                    if with_idt {
                        machine.idt();
                    } else {
                        machine.state.idtr = None;
                    }
                };
                let case = Case::new(
                    format!("lock edge: {form} at {place}, idt {with_idt}"),
                    1,
                    &prepare,
                );
                let outcome = if user { case.user() } else { case }
                    .memory_order(order)
                    .program(&program)
                    .check();
                if generated && !tso_split_lock {
                    let steps = if with_idt { in_code_steps } else { 1 };
                    assert!(
                        outcome.stats.general_steps <= steps,
                        "{form} at {place}, idt {with_idt}: not in generated code ({:?})",
                        outcome.stats
                    );
                }
                if tso_split_lock {
                    // The TSO emitter exits before an unaligned locked operation, then the
                    // general split-LOCK gate executes it. Differential state/report parity above
                    // still verifies the fallback's architectural result.
                    let generated_only_steps = if with_idt { in_code_steps } else { 1 };
                    assert!(
                        outcome.stats.general_steps > generated_only_steps,
                        "{form} at {place}, idt {with_idt}: TSO did not take the split-LOCK fallback ({:?})",
                        outcome.stats
                    );
                }
                in_code += outcome.stats.retired;
                cases += 1;
            }
        }
    }
    assert!(in_code >= 2 * cases, "{in_code} {cases}");
    // Review: a bit-string element of a register offset on the neighbouring page (read-only,
    // unmapped, translated code, plain RAM) of the operand: LOCK BTS m64, LOCK BTR m32 and LOCK BTC
    // m16 at base ∓ 8 bytes (offset ∓64 bits).
    type BitBuild = fn(&mut Asm);
    let bit_forms: [(&str, BitBuild); 3] = [
        ("lock bts qword, rcx", |asm| {
            asm.op(&[0xF0], 8, &[0x0F, 0xAB], RCX, Rm::M(RDI, 0), &[])
        }),
        ("lock btr dword, ecx", |asm| {
            asm.op(&[0xF0], 4, &[0x0F, 0xB3], RCX, Rm::M(RDI, 0), &[])
        }),
        ("lock btc word, cx", |asm| {
            asm.op(&[0xF0], 2, &[0x0F, 0xBB], RCX, Rm::M(RDI, 0), &[])
        }),
    ];
    let neighbours: [(u64, i64, &str); 4] = [
        (AFTER_READ_ONLY, -64, "the read-only page"),
        (READ_ONLY, -64, "an unmapped page"),
        (CODE + 0x1000, -64, "the translated code page"),
        (DATA + 0xFF8, 64, "the next page of RAM"),
    ];
    for (base, offset, page) in neighbours {
        for (form, build) in bit_forms {
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RDI, base);
            asm.mov_imm(RCX, offset as u64);
            asm.raw(&filler(R10));
            build(&mut asm);
            asm.raw(&filler(RAX));
            asm.hlt();
            let program = asm.bytes;
            for with_idt in [false, true] {
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &program);
                    randomize(machine, &mut Rng::new(15));
                    if with_idt {
                        machine.idt();
                    } else {
                        machine.state.idtr = None;
                    }
                };
                let case = Case::new(
                    format!("lock bit string: {form}, element on {page}, idt {with_idt}"),
                    1,
                    &prepare,
                );
                let outcome = if user { case.user() } else { case }
                    .memory_order(order)
                    .program(&program)
                    .check();
                if offset > 0 {
                    let steps = if with_idt { in_code_steps } else { 1 };
                    assert!(
                        outcome.stats.general_steps <= steps,
                        "{form} on {page}: not in generated code ({:?})",
                        outcome.stats
                    );
                }
            }
        }
    }
}

/// S7-32 J1b (review): LOCK BTS/BTR/BTC with a negative register offset of 16, 32 and 64 bits
/// (the offset is signed at the operand width: it selects a preceding element) run in generated
/// code and match the general step.
#[test]
fn lock_bit_strings_with_negative_offsets_run_in_generated_code() {
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for size in [2u8, 4, 8] {
            for (opcode, kind) in [(0xAB, "bts"), (0xB3, "btr"), (0xBB, "btc")] {
                for offset in [-1i64, -9, -17, -33, -65, -129, -1000] {
                    let mut asm = Asm::new(CODE);
                    asm.mov_imm(RCX, offset as u64);
                    asm.op(&[0xF0], size, &[0x0F, opcode], RCX, Rm::M(RBX, 0x200), &[]);
                    asm.raw(&filler(RAX));
                    asm.hlt();
                    let program = asm.bytes;
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, &program);
                        randomize(machine, &mut Rng::new(16));
                    };
                    let name = format!(
                        "lock {kind} m{}, offset {offset}, {order:?}",
                        8 * u32::from(size)
                    );
                    let outcome = Case::new(&name, 1, &prepare)
                        .memory_order(order)
                        .program(&program)
                        .check();
                    assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
                    assert!(
                        outcome.stats.general_steps <= 1,
                        "{name}: not in generated code ({:?})",
                        outcome.stats
                    );
                }
            }
        }
    }
}

/// S7-32 J1b: a budget that ends at every instruction of a block of ALU forms, moves and the LOCK
/// family.
#[test]
fn every_budget_inside_a_block_with_lock_forms_matches_the_general_step() {
    let pool: Vec<&Template> = [
        "alu_rr",
        "mov",
        "lock_bit",
        "locked_rmw",
        "xchg_mem",
        "cmpxchg16b",
    ]
    .iter()
    .map(|name| template(name))
    .collect();
    let program = sequence(CODE, 83, &pool);
    let total = run_program("lock budget probe", 83, CODE, &program, 100_000)
        .unwrap()
        .retired;
    let mut failures = Vec::new();
    for budget in 1..=total {
        if let Err(message) =
            run_program(&format!("lock budget {budget}"), 83, CODE, &program, budget)
        {
            failures.push(message);
            break;
        }
    }
    assert!(
        failures.is_empty(),
        "turbo mismatch:\n{}",
        failures.join("\n\n")
    );
}

/// S7-32 slice Q: an exception of the set (`#DE` of `IDIV`/`DIV`, `#UD`, `#GP`, `#PF`) leaves the
/// generated code before the instruction (`Slow`) and the general step raises and delivers it; the
/// turbo run and the general step agree, with a handler that halts and with one that moves the
/// saved RIP past the instruction and returns (`ADD QWORD [RSP], n; IRETQ`), so that the code after
/// the fault runs again in generated code.
#[test]
fn exceptions_after_generated_code_match_the_general_step() {
    let mut cases: Vec<(&str, u8, u8, bool, Vec<u8>)> = Vec::new();
    let mut add = |name: &'static str,
                   vector: u8,
                   fault: &[u8],
                   error_code: bool,
                   setup: &dyn Fn(&mut Asm)| {
        let mut asm = Asm::new(CODE);
        // Translated work before the fault.
        for reg in [RSI, RDI, R10] {
            asm.raw(&filler(reg));
        }
        setup(&mut asm);
        asm.raw(fault);
        asm.raw(&filler(R11));
        asm.hlt();
        cases.push((name, vector, fault.len() as u8, error_code, asm.bytes));
    };
    // mov eax, 0x80000000; cdq; mov r8d, -1 | idiv r8d (the Windows ISSUE-705 shape).
    add("idiv overflow", 0, &[0x41, 0xF7, 0xF8], false, &|asm| {
        asm.mov_imm32(RAX, 0x8000_0000);
        asm.raw(&[0x99]);
        asm.mov_imm32(R8, 0xFFFF_FFFF);
    });
    // xor ecx, ecx | div rcx.
    add("div by zero", 0, &[0x48, 0xF7, 0xF1], false, &|asm| {
        asm.raw(&[0x31, 0xC9])
    });
    // mov rdx, 1; mov ecx, 1 | div rcx (quotient 2^64: #DE).
    add(
        "div quotient overflow",
        0,
        &[0x48, 0xF7, 0xF1],
        false,
        &|asm| {
            asm.mov_imm(RDX, 1);
            asm.mov_imm32(RCX, 1);
        },
    );
    // ud2.
    add("ud2", 6, &[0x0F, 0x0B], false, &|_| {});
    // mov rdi, non-canonical | mov rax, [rdi] (#GP(0)).
    add(
        "non-canonical load",
        13,
        &[0x48, 0x8B, 0x07],
        true,
        &|asm| asm.mov_imm(RDI, 0x0000_8000_0000_0000),
    );
    // mov rdi, unmapped | mov [rdi], rax (#PF).
    add("unmapped store", 14, &[0x48, 0x89, 0x07], true, &|asm| {
        asm.mov_imm(RDI, UNMAPPED + 0x18)
    });
    for (name, vector, length, error_code, program) in &cases {
        for resume in [false, true] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, program);
                randomize(machine, &mut Rng::new(31));
                machine.idt();
                if resume {
                    let mut handler = Vec::new();
                    if *error_code {
                        handler.extend_from_slice(&[0x48, 0x83, 0xC4, 0x08]); // ADD RSP, 8
                    }
                    handler.extend_from_slice(&[0x48, 0x83, 0x04, 0x24, *length, 0x48, 0xCF]);
                    let at = HANDLER + 0x100 * u64::from(*vector + 1);
                    put(&machine.bus, at, &handler);
                    let mut gate = [0u8; 16];
                    gate[0..2].copy_from_slice(&(at as u16).to_le_bytes());
                    gate[2..4].copy_from_slice(&0x08u16.to_le_bytes());
                    gate[5] = 0x8E;
                    gate[6..8].copy_from_slice(&((at >> 16) as u16).to_le_bytes());
                    put(&machine.bus, IDT + u64::from(*vector) * 16, &gate);
                }
            };
            let outcome = Case::new(format!("exception: {name}, resume {resume}"), 31, &prepare)
                .program(program)
                .check();
            assert_eq!(outcome.report.delivered.0, 1, "{name}: one delivery");
            assert_eq!(
                outcome.report.delivered.1,
                u64::from(*vector == 14),
                "{name}: the #PF count"
            );
            assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
            assert!(
                outcome.stats.retired > 0,
                "{name}: generated code ran {:?}",
                outcome.stats
            );
        }
    }
}

// ---- random sequences ----------------------------------------------------------------------------

/// Random straight-line sequences of 20 to 60 templates at a random offset of the first code page
/// (they cross into the next pages), every fourth through the high alias; run to the end and with
/// a budget that ends in the middle.
fn check_sequences(pool: &[&Template], seeds: std::ops::Range<u64>) {
    check_sequences_at_order(pool, seeds, false, super::MemoryOrder::Relaxed);
}

/// ADR-0023 slice C5b: [`check_sequences`] with `user` on the CPL3 machine (IOPL 3 for odd seeds,
/// 0 for even ones, as [`check_templates_user`]).
fn check_sequences_at(pool: &[&Template], seeds: std::ops::Range<u64>, user: bool) {
    check_sequences_at_order(pool, seeds, user, super::MemoryOrder::Relaxed);
}

fn check_sequences_at_order(
    pool: &[&Template],
    seeds: std::ops::Range<u64>,
    user: bool,
    order: super::MemoryOrder,
) {
    let run = |name: &str, seed: u64, rip: u64, program: &[u8], budget: u64| {
        if user {
            run_program_user_iopl_at_order(name, seed, rip, program, budget, (seed % 2) * 3, order)
        } else {
            run_program_at_order(name, seed, rip, program, budget, order)
        }
    };
    let mut failures = Vec::new();
    // At CPL3: the instructions the engine retired there (the sequences run generated code).
    let mut in_code = 0;
    for seed in seeds {
        let mut rng = Rng::new(seed ^ 0xC0DE);
        let offset = rng.below(0x1000);
        let rip = if seed % 4 == 3 { HIGH } else { 0 } + CODE + offset;
        let program = sequence(rip, seed, pool);
        let name = format!("sequence {seed}");
        match run(&name, seed, rip, &program, 100_000) {
            Ok(outcome) => {
                in_code += outcome.stats.cpl3_retired;
                let total = outcome.retired;
                if total > 2 {
                    let budget = 1 + rng.below(total - 1);
                    if let Err(message) = run(
                        &format!("{name} budget {budget}"),
                        seed,
                        rip,
                        &program,
                        budget,
                    ) {
                        failures.push(message);
                    }
                }
            }
            Err(message) => failures.push(message),
        }
        if failures.len() >= 5 {
            break;
        }
    }
    assert!(
        failures.is_empty(),
        "turbo mismatch:\n{}",
        failures.join("\n\n")
    );
    assert!(
        !user || in_code > 0,
        "no CPL3 instruction ran in generated code"
    );
}

#[test]
fn random_sequences_of_translated_templates_match_the_general_step() {
    let pool: Vec<&Template> = TEMPLATES
        .iter()
        .filter(|t| t.name != "rep" && !KNOWN_MISMATCHES.contains(&t.name))
        .collect();
    check_sequences(&pool, 0..300);
}

#[test]
fn random_sequences_with_strings_and_general_path_forms_match_the_general_step() {
    let pool: Vec<&Template> = TEMPLATES
        .iter()
        .filter(|t| !KNOWN_MISMATCHES.contains(&t.name))
        .collect();
    check_sequences(&pool, 1000..1200);
}

// ---- scenarios -----------------------------------------------------------------------------------

/// The turbo run executed generated code (a scenario that passes as interpreter against
/// interpreter proves nothing).
#[track_caller]
fn assert_generated(outcome: &Outcome, name: &str) {
    assert!(
        outcome.stats.retired > 0,
        "{name}: no instruction ran in generated code ({:?})",
        outcome.stats
    );
}

/// A scenario: `program` at `CODE` on the base machine, `prepare` for the rest; checked.
fn scenario(name: &str, program: &[u8], prepare: &dyn Fn(&mut Machine)) -> Outcome {
    let setup = |machine: &mut Machine| {
        machine.code(CODE, program);
        prepare(machine);
    };
    Case::new(name, 1, &setup).program(program).check()
}

/// `MOV r, imm64` patched by a store before it runs, in the same block and in the next one; the
/// patched code ran once before (it is translated), then the patch, then it runs again.
#[test]
fn a_store_into_translated_code_of_the_same_and_the_next_block_is_seen() {
    for through_alias in [false, true] {
        for next_block in [false, true] {
            // r15 = 2; again: [jmp next]; next: mov rax, imm64 (the patched instruction);
            // add r14, rax; mov byte [target], r15b (patch the imm64's low byte);
            // dec r15; jnz again; hlt
            let mut asm = Asm::new(CODE);
            asm.mov_imm(R15, 2);
            asm.mov_imm(R14, 0);
            let again = asm.pc();
            if next_block {
                asm.raw(&[0xEB, 0]);
            }
            let patched = asm.pc() + 2;
            asm.mov_imm(RAX, 0x1111_1111_1111_1111);
            asm.op(&[], 8, &[0x01], RAX, Rm::R(R14), &[]);
            let base = if through_alias { HIGH } else { 0 };
            asm.mov_imm(RDI, base + patched);
            asm.op(&[], 1, &[0x88], R15, Rm::M(RDI, 0), &[]);
            asm.op(&[], 8, &[0xFF], 1, Rm::R(R15), &[]);
            let back = again.wrapping_sub(asm.pc() + 6) as i32;
            asm.raw(&[0x0F, 0x85]);
            asm.raw(&back.to_le_bytes());
            asm.hlt();
            let program = asm.bytes.clone();
            let outcome = scenario(
                &format!("smc alias {through_alias} next block {next_block}"),
                &program,
                &|_| {},
            );
            assert_eq!(
                outcome.state.gpr[R14 as usize],
                0x1111_1111_1111_1111u64.wrapping_add(0x1111_1111_1111_1102),
                "the second pass ran the patched immediate"
            );
            assert_generated(&outcome, "smc");
            assert!(outcome.stats.code_invalidations > 0, "{:?}", outcome.stats);
        }
    }
}

/// A REP STOSB over translated code: the second pass runs the NOPs it wrote.
#[test]
fn a_rep_stos_over_translated_code_is_seen() {
    // r15 = 2; again: call region; mov al, 0x90; lea rdi, [rip + region]; mov ecx, 16; rep stosb;
    // dec r15; jnz again; hlt; region: 8 x INC ESI (FF C6); RET
    let mut asm = Asm::new(CODE);
    asm.mov_imm(R15, 2);
    asm.mov_imm(RSI, 0);
    let again = asm.pc();
    let call_at = asm.bytes.len();
    asm.raw(&[0xE8, 0, 0, 0, 0]);
    asm.raw(&[0xB0, 0x90]);
    let lea_at = asm.bytes.len();
    lea_rip(&mut asm, RDI, 0);
    asm.mov_imm32(RCX, 16);
    asm.raw(&[0xF3, 0xAA]);
    asm.op(&[], 8, &[0xFF], 1, Rm::R(R15), &[]);
    let back = again.wrapping_sub(asm.pc() + 6) as i32;
    asm.raw(&[0x0F, 0x85]);
    asm.raw(&back.to_le_bytes());
    asm.hlt();
    let region = asm.pc();
    for _ in 0..8 {
        asm.raw(&[0xFF, 0xC6]);
    }
    asm.raw(&[0xC3]);
    // Patch the CALL and the LEA now that the region's address is known.
    let call_end = CODE + call_at as u64 + 5;
    asm.bytes[call_at + 1..call_at + 5]
        .copy_from_slice(&((region.wrapping_sub(call_end)) as i32).to_le_bytes());
    let lea_end = CODE + lea_at as u64 + 7;
    asm.bytes[lea_at + 3..lea_at + 7]
        .copy_from_slice(&((region.wrapping_sub(lea_end)) as i32).to_le_bytes());
    let outcome = scenario("rep stos over code", &asm.bytes, &|_| {});
    assert_eq!(
        outcome.state.gpr[RSI as usize], 8,
        "only the first pass incremented"
    );
    assert_generated(&outcome, "rep stos over code");
    assert!(
        outcome.stats.rep_calls > 0 && outcome.stats.code_invalidations > 0,
        "{:?}",
        outcome.stats
    );
}

/// A PTE written through the table window, then the remapped data page read and written (it was
/// read before, so a stale translation would show), then the same through a directory entry
/// (the 2 MiB page moved, a new leaf table attached).
#[test]
fn a_page_table_write_is_followed_by_accesses_through_the_new_entry() {
    for invlpg in [false, true] {
        let mut asm = Asm::new(CODE);
        let page = DATA + 0x7000;
        // mov rax, [page]; mov [page + 8], rax (fills the read and write TLBs)
        asm.mov_imm(RDI, page);
        asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[]);
        asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 8), &[]);
        // PT_A entry of `page` := ALT + 0x3000 | P | RW
        asm.mov_imm(RSI, PT_WINDOW + (page >> 12) * 8);
        asm.mov_imm(RDX, (ALT + 0x3000) | P | RW);
        asm.op(&[], 8, &[0x89], RDX, Rm::M(RSI, 0), &[]);
        if invlpg {
            asm.enc(&[], false, false, &[0x0F, 0x01], 7, Rm::M(RDI, 0), &[]);
        }
        asm.op(&[], 8, &[0x8B], RCX, Rm::M(RDI, 0), &[]);
        asm.op(&[], 8, &[0x89], RCX, Rm::M(RDI, 0x10), &[]);
        // The 2 MiB page: read [BIG + DATA] (physical DATA), then PD_A[1] := PT_B (a leaf table:
        // the same linear address now reaches ALT), read and write again.
        asm.mov_imm(R8, BIG + DATA + 0x100);
        asm.op(&[], 8, &[0x8B], R10, Rm::M(R8, 0), &[]);
        asm.mov_imm(RSI, PD_WINDOW + 8);
        asm.mov_imm(RDX, PT_B | P | RW);
        asm.op(&[], 8, &[0x89], RDX, Rm::M(RSI, 0), &[]);
        asm.op(&[], 8, &[0x8B], R11, Rm::M(R8, 0), &[]);
        asm.op(&[], 8, &[0x89], R11, Rm::M(R8, 8), &[]);
        // PD_A[2] := PT_B: linear 0x40_0000 + DATA reaches ALT through space B's leaf table.
        asm.mov_imm(RDX, PT_B | P | RW);
        asm.op(&[], 8, &[0x89], RDX, Rm::M(RSI, 8), &[]);
        asm.mov_imm(R8, 0x40_0000 + DATA + 0x20);
        asm.op(&[], 8, &[0x8B], R13, Rm::M(R8, 0), &[]);
        asm.op(&[], 8, &[0x89], R13, Rm::M(R8, 8), &[]);
        asm.hlt();
        let outcome = scenario(&format!("pte write invlpg {invlpg}"), &asm.bytes, &|_| {});
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_generated(&outcome, "pte write");
        assert!(
            outcome.stats.leaf_drops + outcome.stats.flushes > 0,
            "{:?}",
            outcome.stats
        );
    }
}

/// MOV CR3 from space A to B and back, twice (the translation slots of both spaces are reused):
/// the data page reads and writes the frame of the active space.
#[test]
fn mov_cr3_between_two_spaces_and_back_uses_the_frames_of_each() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(R15, 2);
    let again = asm.pc();
    for (root, register) in [(PML4_B, R8), (PML4_A, R10), (PML4_B, R11)] {
        asm.mov_imm(RAX, root);
        asm.raw(&[0x0F, 0x22, 0xD8]);
        asm.op(&[], 8, &[0x03], register, Rm::M(RBX, 0x40), &[]);
        asm.op(&[], 8, &[0x89], register, Rm::M(RBX, 0x48), &[]);
    }
    asm.mov_imm(RAX, PML4_A);
    asm.raw(&[0x0F, 0x22, 0xD8]);
    asm.op(&[], 8, &[0xFF], 1, Rm::R(R15), &[]);
    let back = again.wrapping_sub(asm.pc() + 6) as i32;
    asm.raw(&[0x0F, 0x85]);
    asm.raw(&back.to_le_bytes());
    asm.hlt();
    let outcome = scenario("mov cr3 A B A", &asm.bytes, &|_| {});
    assert_eq!(outcome.report.exit, "Run(Halted)");
    assert_generated(&outcome, "mov cr3");
    assert!(outcome.stats.slot_switches >= 2, "{:?}", outcome.stats);
    assert_eq!(outcome.state.cr3, Some(PML4_A));
}

/// Between two runs a device writes the code page through `PhysicalMemory` (DMA): the second run
/// executes the new bytes; a data write of the device is read too.
#[test]
fn a_device_write_into_a_code_page_between_two_runs_is_seen() {
    let first = {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, 0x1111);
        asm.op(&[], 8, &[0x03], RAX, Rm::M(RBX, 0x10), &[]);
        asm.op(&[], 8, &[0x01], RAX, Rm::R(R14), &[]);
        asm.hlt();
        asm.bytes
    };
    let second = {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, 0x2222);
        asm.op(&[], 8, &[0x03], RAX, Rm::M(RBX, 0x10), &[]);
        asm.op(&[], 8, &[0x29], RAX, Rm::R(R14), &[]);
        asm.hlt();
        asm.bytes
    };
    assert_eq!(first.len(), second.len());
    for partial in [false, true] {
        let (first, second) = (&first, &second);
        let prepare = move |machine: &mut Machine| {
            machine.code(CODE, first);
            machine.state.gpr[R14 as usize] = 0x1_0000;
        };
        let between = move |machine: &mut Machine, _call: usize| {
            if partial {
                // One byte of the immediate only.
                put(&machine.bus, CODE + 2, &[0x33]);
            } else {
                put(&machine.bus, CODE, second);
            }
            put_qword(&machine.bus, DATA_PTR + 0x10, 0x5000);
            machine.state.rip = CODE;
            machine.state.activity = Some(CpuActivity::Running);
        };
        let outcome = Case::new(format!("dma partial {partial}"), 3, &prepare)
            .program(first)
            .between(&between)
            .calls(3)
            .check();
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_generated(&outcome, "dma");
        assert!(outcome.stats.code_invalidations > 0, "{:?}", outcome.stats);
    }
}

/// Data accesses that cross a page (into a mapped page, into an unmapped one, a store from a
/// read-only page into a writable one) and instructions that cross a code page (into the next code
/// page, into an unmapped page).
#[test]
fn accesses_and_instructions_crossing_a_page_match_the_general_step() {
    // Crossing data accesses.
    let crossings: [(u64, u8, bool); 8] = [
        (DATA + 0x0FFD, 8, false),
        (DATA + 0x1FFE, 4, true),
        (DATA + 0x7FFC, 8, false),
        (DATA + 0x7FFF, 2, true),
        (READ_ONLY + 0xFFD, 8, true),
        (READ_ONLY + 0xFFD, 8, false),
        (BIG + 0x1FFF, 8, true),
        (BIG + 0x20_0000 - 3, 4, false),
    ];
    for (index, &(address, size, store)) in crossings.iter().enumerate() {
        for with_idt in [false, true] {
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RDI, address);
            asm.op(&[], 8, &[0x8B], RDX, Rm::M(RBX, 0), &[]);
            let opcode = if store { 0x89 } else { 0x8B };
            asm.op(&[], size, &[opcode], RAX, Rm::M(RDI, 0), &[]);
            asm.op(&[], 8, &[0x01], RAX, Rm::R(RDX), &[]);
            asm.hlt();
            let outcome = scenario(
                &format!("crossing data {index} idt {with_idt}"),
                &asm.bytes,
                &|machine| {
                    if with_idt {
                        machine.idt();
                    }
                },
            );
            assert_generated(&outcome, "crossing data");
        }
    }
    // A MOV r64, imm64 that crosses from the first code page into the second, inside a block.
    for split in 1..10u64 {
        let start = CODE + 0x1000 - 3 - split;
        let mut asm = Asm::new(start);
        asm.op(&[], 8, &[0x01], RAX, Rm::R(RDX), &[]);
        asm.mov_imm(RCX, 0x0102_0304_0506_0708);
        asm.op(&[], 8, &[0x01], RCX, Rm::R(RDX), &[]);
        asm.hlt();
        let program = asm.bytes.clone();
        let prepare = |machine: &mut Machine| {
            machine.code(start, &program);
            machine.state.rip = start;
        };
        let outcome = Case::new(format!("crossing code {split}"), 5, &prepare)
            .program(&program)
            .check();
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_generated(&outcome, "crossing code");
    }
    // An instruction that runs off the last code page into an unmapped one.
    for with_idt in [false, true] {
        let start = CODE + CODE_PAGES * 0x1000 - 7;
        let mut asm = Asm::new(start);
        asm.op(&[], 8, &[0x01], RAX, Rm::R(RDX), &[]);
        asm.mov_imm(RCX, 0x0102_0304_0506_0708);
        let program = asm.bytes.clone();
        let prepare = |machine: &mut Machine| {
            machine.code(start, &program);
            machine.state.rip = start;
            if with_idt {
                machine.idt();
            }
        };
        let outcome = Case::new(
            format!("crossing into unmapped code idt {with_idt}"),
            6,
            &prepare,
        )
        .program(&program)
        .check();
        assert!(
            outcome.report.exit != "Run(Halted)" || outcome.report.delivered.1 == 1,
            "the fetch faults: {:?}",
            outcome.report
        );
    }
}

/// Loads, stores and read-modify-writes of the MMIO page: the general path serves them, the
/// device sees the same accesses in the same order.
#[test]
fn accesses_to_a_non_ram_region_match_the_general_step() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, MMIO_LINEAR);
    asm.op(&[], 4, &[0x8B], RAX, Rm::M(RDI, 0x10), &[]);
    asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 0x20), &[]);
    asm.op(&[], 4, &[0x01], RAX, Rm::M(RDI, 0x30), &[]);
    asm.op(&[], 1, &[0x88], RCX, Rm::M(RDI, 0x41), &[]);
    asm.op(&[], 8, &[0x8B], RDX, Rm::M(RDI, 0x20), &[]);
    asm.op(&[], 8, &[0x01], RDX, Rm::R(RAX), &[]);
    asm.op(&[0xF0], 4, &[0xFF], 0, Rm::M(RDI, 0x50), &[]);
    asm.op(&[], 8, &[0x8B], RSI, Rm::M(RBX, 0x10), &[]);
    asm.hlt();
    let outcome = scenario("mmio", &asm.bytes, &|machine| {
        randomize(machine, &mut Rng::new(9));
    });
    assert!(outcome.report.mmio_written || outcome.report.exit != "Run(Halted)");
    assert_generated(&outcome, "mmio");
}

/// S7-32: plain loads and stores of every width to the device page (MOV r, m and m, r/imm;
/// MOVZX/MOVSX of negative values too), each followed by more code of the same block, against
/// the general step with every budget: the access goes to the device from generated code and the
/// run ends at the boundary after it, with the definedness of the block so far; a form without an
/// MMIO end (ALU with memory) leaves it to the general step.
#[test]
fn device_loads_and_stores_match_the_general_step() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, MMIO_LINEAR);
    for (size, offset) in [(1u8, 0x11), (2, 0x22), (4, 0x34), (8, 0x48)] {
        asm.op(&[], size, &[wide(0x8A, size)], RAX, Rm::M(RDI, offset), &[]);
        asm.op(&[], 8, &[0x01], RAX, Rm::R(RCX), &[]);
        asm.op(
            &[],
            size,
            &[wide(0x88, size)],
            RCX,
            Rm::M(RDI, offset + 0x100),
            &[],
        );
        asm.op(&[], 8, &[0x31], RCX, Rm::R(RDX), &[]);
        let immediate = imm(size.min(4), 0x8765_4321);
        asm.op(
            &[],
            size,
            &[wide(0xC6, size)],
            0,
            Rm::M(RDI, offset + 0x200),
            &immediate,
        );
    }
    // MOVZX/MOVSX of bytes and words, MOVSXD.
    asm.enc(&[], true, false, &[0x0F, 0xB6], RSI, Rm::M(RDI, 0x13), &[]);
    asm.enc(&[], false, false, &[0x0F, 0xB7], R8, Rm::M(RDI, 0x16), &[]);
    asm.enc(&[], true, false, &[0x0F, 0xBE], R10, Rm::M(RDI, 0x81), &[]);
    asm.enc(&[], true, false, &[0x0F, 0xBF], R11, Rm::M(RDI, 0x82), &[]);
    asm.op(&[], 8, &[0x63], R12, Rm::M(RDI, 0x84), &[]);
    asm.op(&[], 8, &[0x01], RSI, Rm::R(R10), &[]);
    // A read-modify-write (no MMIO end: the general step; a locked one on the device stops the
    // general step, see `accesses_to_a_non_ram_region_match_the_general_step`).
    asm.op(&[], 4, &[0x01], RAX, Rm::M(RDI, 0x30), &[]);
    asm.op(&[], 8, &[0x8B], R13, Rm::M(RBX, 0x10), &[]);
    // SHL by 5 leaves OF undefined: the end after a device access carries the definedness of the
    // block so far (nothing after it defines a flag again). Then sign extensions of negative device
    // values into 32- and 16-bit registers (the upper half of a 32-bit one is zero).
    asm.op(&[], 8, &[0xC1], 4, Rm::R(RAX), &[5]);
    asm.enc(&[], false, false, &[0x0F, 0xBE], RCX, Rm::M(RDI, 0x91), &[]);
    asm.enc(&[], false, false, &[0x0F, 0xBF], RDX, Rm::M(RDI, 0x92), &[]);
    asm.enc(
        &[0x66],
        false,
        false,
        &[0x0F, 0xBE],
        R14,
        Rm::M(RDI, 0x94),
        &[],
    );
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        randomize(machine, &mut Rng::new(21));
        machine.sse(21);
        let mut device = machine.mmio.lock().unwrap();
        for (offset, value) in [
            (0x81, 0x80),
            (0x83, 0xC3),
            (0x91, 0x9C),
            (0x93, 0xA5),
            (0x94, 0xF1),
        ] {
            device.bytes[offset] = value;
        }
    };
    let outcome = Case::new("device loads and stores", 1, &prepare)
        .program(&program)
        .check();
    assert!(outcome.report.mmio_written, "{:?}", outcome.report);
    assert_eq!(outcome.report.exit, "Run(Halted)");
    assert_eq!(outcome.state.gpr[RCX as usize], 0xFFFF_FF9C);
    assert_eq!(
        outcome.state.gpr[RDX as usize],
        0xFFFF_A500 | outcome.state.gpr[RDX as usize] & 0xFF
    );
    assert_eq!(outcome.state.gpr[R14 as usize] & 0xFFFF, 0xFFF1);
    // Twelve MOV forms and eight extensions; the ALU form runs on the general path.
    assert_eq!(outcome.stats.mmio_accesses, 20, "{:?}", outcome.stats);
    for budget in 1..outcome.retired {
        Case::new(
            format!("device loads and stores, budget {budget}"),
            1,
            &prepare,
        )
        .program(&program)
        .budget(budget)
        .check();
    }
}

/// S7-32: a device that refuses the access of a plain load or store (in the middle of a block):
/// the call ends with the general step's exit and memory error, and the device is reached once.
#[test]
fn a_device_refusing_an_access_is_reached_once() {
    let forms: [(&str, fn(&mut Asm)); 4] = [
        ("load", |asm| {
            asm.op(&[], 4, &[0x8B], RAX, Rm::M(RDI, 0xFE0), &[])
        }),
        ("store", |asm| {
            asm.op(&[], 8, &[0x89], RCX, Rm::M(RDI, 0xFE8), &[])
        }),
        ("store immediate", |asm| {
            asm.op(&[], 1, &[0xC6], 0, Rm::M(RDI, 0xFE4), &[0x5A])
        }),
        ("sign extension", |asm| {
            asm.enc(&[], true, false, &[0x0F, 0xBF], RDX, Rm::M(RDI, 0xFEA), &[])
        }),
    ];
    for (name, form) in forms {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RDI, MMIO_LINEAR);
        asm.op(&[], 8, &[0x01], RAX, Rm::R(RDX), &[]);
        form(&mut asm);
        asm.op(&[], 8, &[0x01], RAX, Rm::R(RDX), &[]);
        asm.hlt();
        let program = asm.bytes;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            randomize(machine, &mut Rng::new(51));
        };
        let outcome = Case::new(format!("refusing device: {name}"), 1, &prepare)
            .program(&program)
            .check();
        assert!(
            outcome.report.exit.contains("MemoryError") && outcome.report.memory_error != "None",
            "{name}: {:?}",
            outcome.report
        );
        assert_eq!(
            outcome.stats.general_steps, 0,
            "{name}: {:?}",
            outcome.stats
        );
        let mut machine = Machine::new(1);
        prepare(&mut machine);
        let mut engine = Engine::take(&machine);
        run_turbo(&mut machine, engine.get(), 100_000);
        let log = machine.mmio.lock().unwrap().log.clone();
        assert_eq!(log.len(), 1, "{name}: the device is reached once: {log:x?}");
    }
}

/// S7-32: reads of ROM of every width, by MOV, MOVZX and an ALU source, served by the memory
/// helper as the general step's adapter serves them; a store into ROM (the general step's error).
#[test]
fn rom_reads_match_the_general_step() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, ROM_LINEAR);
    for (size, offset) in [(1u8, 0x15), (2, 0x26), (4, 0x38), (8, 0x40), (8, 0xFF8)] {
        asm.op(&[], size, &[wide(0x8A, size)], RAX, Rm::M(RSI, offset), &[]);
        asm.op(&[], 8, &[0x01], RAX, Rm::R(RDX), &[]);
    }
    asm.enc(&[], true, false, &[0x0F, 0xB6], RCX, Rm::M(RSI, 0x77), &[]);
    asm.op(&[], 8, &[0x03], RDX, Rm::M(RSI, 0x80), &[]);
    asm.op(&[], 4, &[0x3B], RDX, Rm::M(RSI, 0x90), &[]);
    asm.raw(&[0x0F, 0x94, 0xC0]);
    let reads = asm.bytes.clone();
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        randomize(machine, &mut Rng::new(41));
        machine.sse(41);
    };
    let outcome = Case::new("rom reads", 1, &prepare)
        .program(&program)
        .check();
    assert_eq!(outcome.report.exit, "Run(Halted)");
    assert!(outcome.stats.rom_reads >= 7, "{:?}", outcome.stats);
    // A store into ROM after the reads.
    let mut asm = Asm::new(CODE);
    asm.raw(&reads);
    asm.op(&[], 4, &[0x89], RAX, Rm::M(RSI, 0x20), &[]);
    asm.hlt();
    let store = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &store);
        randomize(machine, &mut Rng::new(42));
    };
    Case::new("rom store", 1, &prepare).program(&store).check();
}

/// S7-32: a store into a device register that makes a vector pending (IF = 1) is followed by the
/// delivery at the very next boundary, with more code of the same block after the store; a load
/// from the device first, the store in the middle of the block, with every budget.
#[test]
fn an_interrupt_raised_by_a_device_store_is_delivered_at_the_next_boundary() {
    for (index, store) in [
        // mov byte [rdi + 0xFF0], 0x30
        &[0xC6, 0x87, 0xF0, 0x0F, 0x00, 0x00, 0x30][..],
        // mov [rdi + 0xFF0], ecx (ECX = 0x31)
        &[0x89, 0x8F, 0xF0, 0x0F, 0x00, 0x00][..],
    ]
    .into_iter()
    .enumerate()
    {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RDI, MMIO_LINEAR);
        asm.mov_imm32(RCX, 0x31);
        asm.op(&[], 4, &[0x8B], RAX, Rm::M(RDI, 0x40), &[]);
        asm.op(&[], 8, &[0x01], RAX, Rm::R(RDX), &[]);
        asm.raw(store);
        for _ in 0..4 {
            asm.op(&[], 8, &[0x01], RAX, Rm::R(RDX), &[]);
            asm.raw(&filler(RSI));
        }
        asm.hlt();
        let program = asm.bytes;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            randomize(machine, &mut Rng::new(31));
            machine.idt();
            machine.state.rflags |= IF;
            machine.mmio.lock().unwrap().bytes[LINE_REGISTER] = 0;
            if let Some(irq) = machine.irq.as_mut() {
                irq.source.line = DeviceLine(Some(Arc::clone(&machine.mmio)));
            }
        };
        let name = format!("device interrupt {index}");
        let outcome = Case::new(name.clone(), 1, &prepare)
            .program(&program)
            .check();
        assert_eq!(outcome.acknowledged, [0x30 + index as u8], "{name}");
        assert!(
            outcome.stats.mmio_accesses >= 2,
            "{name}: {:?}",
            outcome.stats
        );
        for budget in 1..outcome.retired {
            Case::new(format!("{name}, budget {budget}"), 1, &prepare)
                .program(&program)
                .budget(budget)
                .check();
        }
    }
}

/// The faults: a read of an unmapped page, a write to a read-only page, a non-canonical address
/// (#GP), DIV by zero and IDIV overflow (#DE), in registers and memory; without an IDT (the loop
/// stops with the fault) and with one (#PF and #GP are delivered, the handler halts).
#[test]
fn faults_match_the_general_step() {
    let mut programs: Vec<(String, Vec<u8>)> = Vec::new();
    let mut add = |name: &str, build: &dyn Fn(&mut Asm)| {
        let mut asm = Asm::new(CODE);
        asm.op(&[], 8, &[0x01], R14, Rm::R(R13), &[]);
        build(&mut asm);
        asm.op(&[], 8, &[0x01], R14, Rm::R(R13), &[]);
        asm.hlt();
        programs.push((name.to_owned(), asm.bytes));
    };
    add("read unmapped", &|asm| {
        asm.mov_imm(RDI, UNMAPPED + 0x18);
        asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[]);
    });
    add("write unmapped", &|asm| {
        asm.mov_imm(RDI, UNMAPPED + 0x18);
        asm.op(&[], 4, &[0x89], RAX, Rm::M(RDI, 0), &[]);
    });
    add("write read-only", &|asm| {
        asm.mov_imm(RDI, READ_ONLY + 0x20);
        asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 0), &[]);
    });
    add("rmw read-only", &|asm| {
        asm.mov_imm(RDI, READ_ONLY + 0x20);
        asm.op(&[], 8, &[0x01], RAX, Rm::M(RDI, 0), &[]);
    });
    add("lock read-only", &|asm| {
        asm.mov_imm(RDI, READ_ONLY + 0x20);
        asm.op(&[0xF0], 8, &[0xFF], 0, Rm::M(RDI, 0), &[]);
    });
    add("push unmapped stack", &|asm| {
        asm.mov_imm(RSP, UNMAPPED + 0x100);
        asm.raw(&[0x50]);
    });
    add("non-canonical", &|asm| {
        asm.mov_imm(RDI, 0x8000_0000_0000_0000);
        asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[]);
    });
    add("jump to unmapped", &|asm| {
        asm.mov_imm(R11, UNMAPPED);
        asm.raw(&[0x41, 0xFF, 0xE3]);
    });
    for (size, signed, memory) in [
        (4u8, false, false),
        (8, false, false),
        (4, false, true),
        (8, true, false),
        (8, true, true),
    ] {
        add(
            &format!("divide by zero {size} signed {signed} memory {memory}"),
            &|asm| {
                asm.mov_imm(RCX, 0);
                asm.mov_imm(RDX, 0);
                let operand = if memory {
                    asm.op(&[], 8, &[0x89], RCX, Rm::M(RBX, 0x30), &[]);
                    Rm::M(RBX, 0x30)
                } else {
                    Rm::R(RCX)
                };
                asm.op(&[], size, &[0xF7], if signed { 7 } else { 6 }, operand, &[]);
            },
        );
    }
    for size in [4u8, 8] {
        add(&format!("idiv overflow {size}"), &|asm| {
            asm.mov_imm(RAX, if size == 8 { 1 << 63 } else { 0x8000_0000 });
            asm.raw(if size == 8 { &[0x48, 0x99] } else { &[0x99] });
            asm.mov_imm(RCX, u64::MAX);
            asm.op(&[], size, &[0xF7], 7, Rm::R(RCX), &[]);
        });
        add(&format!("div overflow {size}"), &|asm| {
            asm.mov_imm(RDX, 5);
            asm.mov_imm(RCX, 3);
            asm.op(&[], size, &[0xF7], 6, Rm::R(RCX), &[]);
        });
    }
    add("divide by zero byte", &|asm| {
        asm.mov_imm(RCX, 0);
        asm.op(&[], 1, &[0xF6], 6, Rm::R(RCX), &[]);
    });
    add("divide by zero word", &|asm| {
        asm.mov_imm(RCX, 0);
        asm.op(&[], 2, &[0xF7], 6, Rm::R(RCX), &[]);
    });
    add("idiv overflow byte", &|asm| {
        asm.mov_imm(RAX, 0x8000);
        asm.mov_imm(RCX, u64::MAX);
        asm.op(&[], 1, &[0xF6], 7, Rm::R(RCX), &[]);
    });
    add("div overflow byte", &|asm| {
        asm.mov_imm(RAX, 0xffff);
        asm.mov_imm(RCX, 1);
        asm.op(&[], 1, &[0xF6], 6, Rm::R(RCX), &[]);
    });
    let mut failures = Vec::new();
    for (name, program) in &programs {
        for with_idt in [false, true] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, program);
                randomize(machine, &mut Rng::new(name.len() as u64));
                if with_idt {
                    machine.idt();
                }
            };
            match Case::new(format!("{name} idt {with_idt}"), 7, &prepare)
                .program(program)
                .run()
            {
                // The fault happened: the loop stopped before the HLT, or the handler (a HLT)
                // ran after a delivery.
                Ok(outcome) => assert!(
                    outcome.report.exit != "Run(Halted)" || outcome.report.delivered.0 > 0,
                    "{name}: no fault ({:?})",
                    outcome.report
                ),
                Err(message) => failures.push(message),
            }
        }
    }
    assert!(
        failures.is_empty(),
        "turbo mismatch:\n{}",
        failures.join("\n\n")
    );
}

/// A budget that ends inside a translated block, at every instruction of a block of ALU, memory
/// and stack forms.
#[test]
fn every_budget_inside_a_block_matches_the_general_step() {
    let pool: Vec<&Template> = ["alu_rr", "alu_mr", "stack", "mov", "setcc", "lock", "gs"]
        .iter()
        .map(|name| template(name))
        .collect();
    let program = sequence(CODE, 77, &pool);
    let total = run_program("budget probe", 77, CODE, &program, 100_000)
        .unwrap()
        .retired;
    let mut failures = Vec::new();
    for budget in 1..=total {
        if let Err(message) = run_program(&format!("budget {budget}"), 77, CODE, &program, budget) {
            failures.push(message);
            break;
        }
    }
    assert!(
        failures.is_empty(),
        "turbo mismatch:\n{}",
        failures.join("\n\n")
    );
}

/// STI and the shadow of the next instruction: STI; HLT, STI; ADD; HLT, CLI; STI; NOP; STI; ADD;
/// HLT, an RDTSC in the shadow.
#[test]
fn sti_and_its_shadow_match_the_general_step() {
    // (STI in the shadow of STI: `an_sti_in_the_shadow_of_sti_is_refused_by_the_general_step`.)
    let programs: [&[u8]; 4] = [
        &[0xFB, 0xF4],
        &[0xFB, 0x48, 0x01, 0xD0, 0x48, 0x01, 0xD0, 0xF4],
        &[0xFA, 0xFB, 0x90, 0xFB, 0x48, 0x01, 0xD0, 0xF4],
        &[0x48, 0x01, 0xD0, 0xFB, 0x0F, 0x31, 0x48, 0x01, 0xD0, 0xF4],
    ];
    for (index, program) in programs.iter().enumerate() {
        for interrupts in [false, true] {
            let outcome = scenario(
                &format!("sti {index} if {interrupts}"),
                program,
                &|machine| {
                    if interrupts {
                        machine.state.rflags |= IF;
                    }
                },
            );
            assert_eq!(outcome.report.exit, "Run(Halted)");
            assert_generated(&outcome, "sti");
        }
    }
}

/// DF = 1 from the start (REP takes the general path; other forms ignore it).
#[test]
fn a_set_direction_flag_matches_the_general_step() {
    for seed in 0..20 {
        let pool: Vec<&Template> = ["rep", "alu_rr", "mov", "stack"]
            .iter()
            .map(|name| template(name))
            .collect();
        let program = sequence(CODE, 500 + seed, &pool);
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            randomize(machine, &mut Rng::new(seed));
            machine.state.rflags |= DF;
        };
        Case::new(format!("df sequence {seed}"), seed, &prepare)
            .program(&program)
            .check();
    }
}

/// External interrupts through the board's hook: pending from the start with IF = 1 (delivered
/// at the first boundary), and pending while IF = 0 through translated code until STI (delivered
/// after the instruction in the STI shadow).
#[test]
fn an_external_interrupt_is_delivered_at_the_same_boundary() {
    let pool: Vec<&Template> = [
        "alu_rr",
        "alu_mr",
        "mov",
        "stack",
        "setcc",
        "shift_imm",
        "gs",
    ]
    .iter()
    .map(|name| template(name))
    .collect();
    for seed in 0..12u64 {
        // Templates, then STI, two instructions, HLT.
        let (body, _) = sequence_body(CODE, &mut Rng::new(900 + seed), &pool);
        let mut program = body.bytes;
        program.extend([0xFB, 0x48, 0x01, 0xD0, 0x48, 0x01, 0xD0, 0xF4]);
        let early = seed % 3 == 0;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            randomize(machine, &mut Rng::new(seed));
            machine.idt();
            machine.state.rflags &= !IF;
            if early {
                machine.state.rflags |= IF;
            }
            machine.irq = Some(TestIrq {
                source: TestSource {
                    pending: Some(0x30),
                    acknowledged: Vec::new(),
                    line: DeviceLine::default(),
                },
                counters: Default::default(),
            });
        };
        let outcome = Case::new(format!("irq {seed} early {early}"), seed, &prepare)
            .program(&program)
            .check();
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(outcome.acknowledged, [0x30], "the interrupt was delivered");
        if !early {
            assert_generated(&outcome, "irq");
        }
    }
}

/// S7-32 J1-B (ISSUE-741): RDTSC of generated code with the fast transition between RDTSC quanta
/// at IF = 0 with vector 0x30 pending: the helper polls the first boundary of the new quantum;
/// when the next instruction leaves before it (`mov rax, cr0`, no template), the run ends at that
/// boundary and the loop polls it too — counted once, as the general step counts it (6 refusals:
/// the boundaries before the six instructions); when templates follow, the run goes on. With and
/// without the transition, every budget, every counter of the hook compared.
#[test]
fn rdtsc_with_the_fast_transition_counts_the_refusals_like_the_general_step() {
    for (name, after_rdtsc) in [
        ("a general step", &[0x0F, 0x20, 0xC0][..]),
        ("templates", &[0x48, 0xFF, 0xC6][..]),
    ] {
        let mut asm = Asm::new(CODE);
        asm.op(&[], 8, &[0xFF], 0, Rm::R(RDX), &[]);
        asm.op(&[], 8, &[0xFF], 0, Rm::R(RSI), &[]);
        asm.raw(&[0x0F, 0x31]);
        asm.raw(after_rdtsc);
        asm.op(&[], 8, &[0xFF], 0, Rm::R(RSI), &[]);
        asm.hlt();
        let program = asm.bytes;
        for fast in [false, true] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &program);
                randomize(machine, &mut Rng::new(1));
                machine.idt();
                machine.state.rflags &= !IF;
                machine.fast_quantum = fast;
                machine.irq = Some(TestIrq {
                    source: TestSource {
                        pending: Some(0x30),
                        acknowledged: Vec::new(),
                        line: DeviceLine::default(),
                    },
                    counters: Default::default(),
                });
            };
            let label = format!("rdtsc then {name}, fast {fast}");
            let whole = Case::new(label.clone(), 1, &prepare)
                .program(&program)
                .check();
            let counters = whole.turbo.irq.as_ref().unwrap().counters;
            assert_eq!(counters.irq_refused_masked, 6, "{label}: {counters:?}");
            assert_eq!(
                whole.stats.fast_transitions,
                u64::from(fast),
                "{label}: {:?}",
                whole.stats
            );
            for budget in 1..=whole.retired {
                Case::new(format!("{label}, budget {budget}"), 1, &prepare)
                    .program(&program)
                    .budget(budget)
                    .check();
            }
        }
    }
}

/// M1c-6: a scheduler stop at the RDTSC boundary leaves the run for the loop to exit. The helper
/// must not read the clock or extend the current quantum after the peer has requested a stop.
#[test]
fn rdtsc_helper_does_not_extend_a_stopped_run() {
    use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

    let machine = Machine::new(1);
    let mut engine = Engine::take(&machine);
    let stop = AtomicU8::new(1);
    let rdtsc_calls = Arc::new(AtomicUsize::new(0));
    let rdtsc_calls_for_source = Arc::clone(&rdtsc_calls);
    let mut source: Box<dyn FnMut() -> u64> = Box::new(move || {
        rdtsc_calls_for_source.fetch_add(1, Ordering::Relaxed);
        0x1234_5678_9ABC_DEF0
    });
    let fast_calls = Arc::new(AtomicUsize::new(0));
    let fast_calls_for_hook = Arc::clone(&fast_calls);
    let mut fast: Box<
        dyn FnMut(
            super::FastQuantumEnd,
            Option<&dyn crate::irq_source::BoardIrqSource>,
        ) -> Option<super::FastQuantumStart>,
    > = Box::new(move |_, _| {
        fast_calls_for_hook.fetch_add(1, Ordering::Relaxed);
        Some(super::FastQuantumStart {
            budget: 23,
            cut_by_deadline: false,
            fresh_source: false,
            tsc: 0xCAFE,
        })
    });
    let mut quantum_base = 0;
    let mut instruction_budget = 10;
    let mut env = super::RunEnv {
        ram: machine.bus.physical_memory(),
        paging: crate::page_walk::Long64ProbeConfig::new(
            0x8000_0033,
            machine.cr3,
            1 << 5,
            (1 << 8) | (1 << 10) | (1 << 11),
        )
        .unwrap(),
        context: context(),
        engine: engine.get(),
        rdtsc: Some(&mut *source),
        parallel_rdtsc: None,
        fast: Some(&mut *fast),
        irq: None,
        executed_at_start: 0,
        quantum_base: &mut quantum_base,
        instruction_budget: &mut instruction_budget,
        cpl: 0,
        mode: super::CodeMode::Supervisor,
        tick: None,
        tsc_next: None,
        fp: None,
        fp_sse_declared: false,
        mmio: None,
        port: None,
        cr8: None,
        native_stop: Some(&stop),
        kick_peer: None,
        privileged: None,
    };
    // The helper only uses the live RunEnv pointer and these context fields before honoring stop.
    // SAFETY: all-zero is valid for the integer and nullable raw-pointer fields of TurboCtx.
    let mut ctx: super::TurboCtx = unsafe { std::mem::zeroed() };
    ctx.env = (&mut env as *mut super::RunEnv<'_>).cast();
    ctx.seg_start = 1;
    ctx.run_retired = 0;
    let mut state = LongModeState::default();
    state.rip = CODE + 0x40;
    state.gpr[Register::Rax as usize] = 0x1111;
    state.gpr[Register::Rdx as usize] = 0x2222;
    let before_state = state.clone();
    let before_ctx = (ctx.seg_start, ctx.run_retired, ctx.masked, env.tsc_next);
    let before_stats = (
        engine.get().stats.rdtsc_calls,
        engine.get().stats.fast_transitions,
    );

    // SAFETY: ctx points to the live RunEnv; state, callbacks, and engine all outlive the call.
    let result = unsafe { super::rdtsc_helper(&mut ctx, &mut state, CODE + 0x40, 1) };

    assert_eq!(
        result, -3,
        "the set loop must handle the unretired instruction"
    );
    assert_eq!(rdtsc_calls.load(Ordering::Relaxed), 0);
    assert_eq!(fast_calls.load(Ordering::Relaxed), 0);
    assert_eq!(state, before_state);
    assert_eq!((quantum_base, instruction_budget), (0, 10));
    assert_eq!(
        (ctx.seg_start, ctx.run_retired, ctx.masked, env.tsc_next),
        before_ctx
    );
    assert_eq!(
        (
            engine.get().stats.rdtsc_calls,
            engine.get().stats.fast_transitions
        ),
        before_stats
    );

    let charged_ns = Arc::new(AtomicUsize::new(0));
    let observed_charge = Arc::clone(&charged_ns);
    let mut parallel: Box<dyn FnMut(u64) -> Result<(u64, bool), ()>> = Box::new(move |prefix| {
        assert_eq!(prefix, 0);
        observed_charge.fetch_add(1_000, Ordering::Relaxed);
        Ok((0x1234_5678_9ABC_DEF0, false))
    });
    env.parallel_rdtsc = Some(&mut *parallel);
    ctx.env = (&mut env as *mut super::RunEnv<'_>).cast();
    stop.store(0, Ordering::Release);
    // SAFETY: the same state and context remain live; the callback lives through the call.
    let resumed = unsafe { super::rdtsc_helper(&mut ctx, &mut state, CODE + 0x40, 1) };
    assert_eq!(resumed, 0);
    assert_eq!(state.rip, CODE + 0x42);
    assert_eq!(state.gpr[Register::Rax as usize], 0x9ABC_DEF0);
    assert_eq!(state.gpr[Register::Rdx as usize], 0x1234_5678);
    assert_eq!(charged_ns.load(Ordering::Relaxed), 1_000);
    assert_eq!(rdtsc_calls.load(Ordering::Relaxed), 0);

    // A source without a cache contract can change asynchronously. The helper
    // must return to the loop after RDTSC, where a newly pending IRQ is polled.
    struct AsyncSource(Arc<std::sync::atomic::AtomicBool>);
    impl crate::irq_source::BoardIrqSource for AsyncSource {
        fn pending_vector(&self) -> Option<u8> {
            self.0.load(Ordering::Acquire).then_some(0x31)
        }
        fn acknowledge(&mut self, _: u8) {}
        fn next_deadline_ns(&self) -> Option<u64> {
            None
        }
    }
    let pending = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut irq_source = AsyncSource(pending.clone());
    let mut counters = crate::irq_source::IrqCounters::default();
    let mut irq = crate::irq_source::IrqBoundaryHook {
        source: &mut irq_source,
        counters: &mut counters,
        delivered_mirror: None,
        boundary_flags: 0,
        device_accesses: Some(&machine.device_accesses),
        polled: None,
        observation_policy: crate::irq_source::IrqObservationPolicy::CacheableOnly,
        cr8: None,
    };
    state.rflags = 0x202;
    state.sti_shadow = Some(od_isa::StiShadow::Clear);
    assert_eq!(
        crate::paged_memory_adapter::poll_pending_irq(&mut irq, &state),
        None
    );
    // SAFETY: the hook and all references in it outlive the helper call below.
    env.irq = Some(unsafe {
        std::mem::transmute::<
            &mut crate::irq_source::IrqBoundaryHook<'_>,
            *mut crate::irq_source::IrqBoundaryHook<'static>,
        >(&mut irq)
    });
    env.parallel_rdtsc = None;
    ctx.env = (&mut env as *mut super::RunEnv<'_>).cast();
    ctx.seg_start = 1;
    ctx.run_retired = 0;
    // SAFETY: the live hook, context, and callbacks remain valid during the call.
    let result = unsafe { super::rdtsc_helper(&mut ctx, &mut state, CODE + 0x40, 1) };
    assert_eq!(result, -1);
    assert_eq!(fast_calls.load(Ordering::Relaxed), 0);
    env.parallel_rdtsc = Some(&mut *parallel);
    ctx.env = (&mut env as *mut super::RunEnv<'_>).cast();
    ctx.seg_start = 1;
    ctx.run_retired = 0;
    // SAFETY: the same live context and callback still apply.
    let parallel_result = unsafe { super::rdtsc_helper(&mut ctx, &mut state, CODE + 0x40, 1) };
    assert_eq!(parallel_result, -1);
    pending.store(true, Ordering::Release);
    stop.store(1, Ordering::Release); // the scheduler kick accompanies publication
    assert_eq!(
        crate::paged_memory_adapter::poll_pending_irq(&mut irq, &state),
        Some(0x31)
    );
}

/// A random sequence on a new engine and on one reset from the pool: both agree with the general
/// step, and the engine did the same work (a gap in `TurboEngine::reset` would show).
#[test]
fn a_new_engine_and_a_reset_one_run_alike() {
    let pool: Vec<&Template> = TEMPLATES
        .iter()
        .filter(|t| !KNOWN_MISMATCHES.contains(&t.name))
        .collect();
    for seed in 0..6u64 {
        let program = sequence(CODE, 3000 + seed, &pool);
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            randomize(machine, &mut Rng::new(seed));
            machine.sse(seed);
        };
        // Leave state of another program in the pooled engine first.
        let other = sequence(CODE, 4000 + seed, &pool);
        let prepare_other = |machine: &mut Machine| {
            machine.code(CODE, &other);
            randomize(machine, &mut Rng::new(seed + 1));
            machine.sse(seed + 1);
        };
        Case::new("warm-up", seed, &prepare_other)
            .program(&other)
            .check();
        let fresh = Case::new(format!("fresh {seed}"), seed, &prepare)
            .program(&program)
            .fresh()
            .check();
        let reused = Case::new(format!("reused {seed}"), seed, &prepare)
            .program(&program)
            .check();
        assert_eq!(fresh.report, reused.report);
        assert_eq!(
            format!("{:?}", fresh.stats),
            format!("{:?}", reused.stats),
            "the same work on a new and on a reset engine"
        );
    }
}

/// Random sequences without an interrupt hook (the loop then knows the source's answer from the
/// first boundary and runs whole blocks at once).
#[test]
fn random_sequences_without_an_interrupt_hook_match_the_general_step() {
    let pool: Vec<&Template> = TEMPLATES
        .iter()
        .filter(|t| !KNOWN_MISMATCHES.contains(&t.name))
        .collect();
    for seed in 0..60u64 {
        let program = sequence(CODE, 5000 + seed, &pool);
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            randomize(machine, &mut Rng::new(seed));
            machine.sse(seed);
            // The FS forms add fs_base: with the default zero base their absolute operands
            // fault before anything retires in generated code (the GS base is nonzero here).
            machine.state.fs_base = GS_BASE;
            machine.irq = None;
        };
        let outcome = Case::new(format!("no hook {seed}"), seed, &prepare)
            .program(&program)
            .check();
        assert_generated(&outcome, "no hook");
    }
}

/// The comparison itself: a difference in a register, a defined flag, RAM, the MMIO device or the
/// report is found; a difference in an undefined flag is not.
#[test]
fn the_comparison_finds_a_difference_in_every_compared_part() {
    let report = |machine: &mut Machine| view(&run_reference(machine, 10));
    let pair = || {
        let mut a = Machine::new(1);
        let mut b = Machine::new(1);
        a.code(CODE, &[0xF4]);
        b.code(CODE, &[0xF4]);
        (a, b)
    };
    let (mut a, mut b) = pair();
    let (left, right) = (report(&mut a), report(&mut b));
    assert_eq!(difference(&a, &b, &left, &right), None);
    b.state.gpr[R13 as usize] ^= 1;
    assert!(difference(&a, &b, &left, &right).is_some(), "a register");
    let (mut a, mut b) = pair();
    let (left, right) = (report(&mut a), report(&mut b));
    b.state.rflags ^= CF;
    assert!(
        difference(&a, &b, &left, &right).is_some(),
        "a defined flag"
    );
    let (mut a, mut b) = pair();
    let (mut left, mut right) = (report(&mut a), report(&mut b));
    left.rflags_defined &= !CF;
    right.rflags_defined &= !CF;
    b.state.rflags ^= CF;
    assert_eq!(
        difference(&a, &b, &left, &right),
        None,
        "an undefined flag is no difference"
    );
    let (mut a, mut b) = pair();
    let (left, right) = (report(&mut a), report(&mut b));
    put(&b.bus, PT_A + 0x20 * 8, &[0x67]);
    assert!(
        difference(&a, &b, &left, &right).is_some(),
        "an accessed/dirty bit"
    );
    let (mut a, mut b) = pair();
    let (left, right) = (report(&mut a), report(&mut b));
    b.mmio.lock().unwrap().log.push((true, 0, 1, 0));
    assert!(
        difference(&a, &b, &left, &right).is_some(),
        "the MMIO device"
    );
    let (mut a, mut b) = pair();
    let left = report(&mut a);
    let right = ReportView {
        instructions_executed: left.instructions_executed + 1,
        ..report(&mut b)
    };
    assert!(
        difference(&a, &b, &left, &right).is_some(),
        "the retired count"
    );
    let (mut a, mut b) = pair();
    let left = report(&mut a);
    let right = ReportView {
        rflags_defined: left.rflags_defined & !OF,
        ..report(&mut b)
    };
    assert!(
        difference(&a, &b, &left, &right).is_some(),
        "the definedness masks"
    );
    let (mut a, mut b) = pair();
    let (left, right) = (report(&mut a), report(&mut b));
    b.state.rflags ^= IF;
    assert!(difference(&a, &b, &left, &right).is_some(), "IF");
    let (mut a, mut b) = pair();
    let (left, right) = (report(&mut a), report(&mut b));
    b.rdtsc += 1000;
    assert!(
        difference(&a, &b, &left, &right).is_some(),
        "the RDTSC reads"
    );
    let (mut a, mut b) = pair();
    let (left, right) = (report(&mut a), report(&mut b));
    if let Some(irq) = b.irq.as_mut() {
        irq.source.acknowledged.push(0x30);
    }
    assert!(
        difference(&a, &b, &left, &right).is_some(),
        "the interrupt acknowledgements"
    );
    let (mut a, mut b) = pair();
    a.sse(1);
    b.sse(1);
    let (left, right) = (report(&mut a), report(&mut b));
    assert_eq!(difference(&a, &b, &left, &right), None);
    if let Some(fp) = b.fp.as_mut() {
        fp.sse.xmm[7][3] ^= 1;
    }
    assert!(
        difference(&a, &b, &left, &right).is_some(),
        "an XMM register"
    );
}

// ---- known mismatches ----------------------------------------------------------------------------

/// CMPXCHG whose accumulator differs from memory must load the old memory value into RAX/EAX
/// (ZF = 0), in every form (LOCK, none, DS; 32 and 64 bits). (Found by these tests: the engine
/// once stored RAX - [mem].)
#[test]
fn cmpxchg_with_an_unequal_accumulator_loads_the_old_memory_value() {
    // cmpxchg [rbx + 0x40], rcx; hlt
    let program = [0x48, 0x0F, 0xB1, 0x4B, 0x40, 0xF4];
    let outcome = scenario("cmpxchg unequal", &program, &|machine| {
        machine.state.gpr[RAX as usize] = 0x1111;
        machine.state.gpr[RCX as usize] = 0x7777;
        put_qword(&machine.bus, DATA_PTR + 0x40, 0x3333);
    });
    assert_eq!(outcome.state.gpr[RAX as usize], 0x3333);
    check_templates(&["cmpxchg_unequal"], 4);
}

/// `LOCK SUB m32, imm8` (`F0 83 /5 ib` without REX.W, the decoder's `LockSubDwordImm8`): the
/// general CPL0 step executes it since the S7-32 ISA batch W2 (before, it stopped there as
/// `Unsupported { opcode: 0x83 }`), and `jit::plan` admits it through `alu` with the locked
/// walk. (Found by these tests: the engine once executed it without the general step's form.)
#[test]
fn lock_sub_dword_imm8_matches_the_general_step() {
    // lock sub dword [rbx + 0x40], 5; hlt
    let program = [0xF0, 0x83, 0x6B, 0x40, 0x05, 0xF4];
    scenario("lock sub m32, imm8", &program, &|_| {});
}

/// STI in the shadow of STI: the general step refuses the second STI (`Unsupported { opcode:
/// 0xFB }`); the engine's STI leaves to the general step in the shadow, so both runs stop there.
/// (Found by these tests: the engine once executed it.)
#[test]
fn an_sti_in_the_shadow_of_sti_is_refused_by_the_general_step() {
    scenario(
        "sti sti",
        &[0xFA, 0xFB, 0xFB, 0x48, 0x01, 0xD0, 0xF4],
        &|_| {},
    );
}

// ---- regressions of the review ------------------------------------------------------------------

/// A jump to RIP 1 (a guest calling through NULL + 1): the empty entries of the lookup table must
/// never match a guest RIP (they once held RIP 1, and the host jumped to address 0).
#[test]
fn a_jump_to_rip_one_runs_like_the_general_step() {
    for with_idt in [false, true] {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, 1);
        // jmp rax
        asm.raw(&[0xFF, 0xE0]);
        // The comparison of the two runs is the check (and that the host survives it).
        scenario(&format!("jmp 1 idt {with_idt}"), &asm.bytes, &|machine| {
            if with_idt {
                machine.idt();
            }
        });
    }
}

/// REP MOVSQ inside one 2 MiB page whose PDE has A = D = 0: the destination's walk sets A and D on
/// the PDE, a later source walk of another 4 KiB part of the same page must keep D (the accessed
/// and dirty bits are ORed into the current entry, not into the walk's snapshot).
#[test]
fn rep_movs_inside_one_2m_page_keeps_the_dirty_bit_of_its_pde() {
    let mut asm = Asm::new(CODE);
    asm.raw(&[0xFC]); // cld
    asm.mov_imm(RSI, BIG + DATA + 0x800);
    asm.mov_imm(RDI, BIG + DATA + 0x4000);
    asm.mov_imm(RCX, 384);
    asm.raw(&[0xF3, 0x48, 0xA5]); // rep movsq
    asm.hlt();
    let outcome = scenario("rep movs 2m", &asm.bytes, &|_| {});
    assert_eq!(outcome.report.exit, "Run(Halted)");
    assert_generated(&outcome, "rep movs 2m");
    assert!(outcome.stats.rep_calls > 0, "{:?}", outcome.stats);
}

/// REP's temporary walks use a leaf table outside the code lookup's watched path. After one
/// interleaved MOVSB call, rewriting its destination PTE must be observed by the next REP call
/// without retaining a leaf watch for the temporary table.
#[test]
fn rep_interleaved_temporary_walk_observes_a_rewritten_destination_pte() {
    const TEMP_LINEAR: u64 = 0x0040_0000;
    const TEMP_PT: u64 = 0xA000;
    const SOURCE_PHYS: u64 = 0x50000;
    const FIRST_DEST_PHYS: u64 = 0x51000;
    const SECOND_DEST_PHYS: u64 = 0x52000;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, TEMP_LINEAR);
    asm.mov_imm(RDI, TEMP_LINEAR + 0x1000);
    asm.mov_imm(RCX, 4);
    asm.raw(&[0xF3, 0xA4]); // rep movsb
    asm.hlt();
    let program = asm.bytes.clone();
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        put_qword(&machine.bus, PD_A + 2 * 8, TEMP_PT | P | RW);
        put_qword(&machine.bus, TEMP_PT, SOURCE_PHYS | P | RW | NX);
        put_qword(&machine.bus, TEMP_PT + 8, FIRST_DEST_PHYS | P | RW | NX);
        put(&machine.bus, SOURCE_PHYS, &[0x21, 0x43, 0x65, 0x87]);
        put(&machine.bus, FIRST_DEST_PHYS, &[0; 4]);
        put(&machine.bus, SECOND_DEST_PHYS, &[0; 4]);
    };
    let between = |machine: &mut Machine, call: usize| {
        if call == 1 {
            put_qword(&machine.bus, TEMP_PT + 8, SECOND_DEST_PHYS | P | RW | NX);
        }
        machine.state.rip = CODE;
        machine.state.activity = Some(CpuActivity::Running);
    };
    let (relaxed, tso) = Case::new("REP temporary PTE rewrite", 29, &prepare)
        .program(&program)
        .between(&between)
        .calls(2)
        .check_both_orders();
    let prepare_parallel = |machine: &mut Machine| {
        prepare(machine);
        machine
            .bus
            .set_execution_mode(crate::ExecutionMode::Parallel);
    };
    let parallel = Case::new("parallel REP temporary PTE rewrite", 29, &prepare_parallel)
        .program(&program)
        .between(&between)
        .calls(2)
        .check();
    let bytes_at = |outcome: &Outcome, address| {
        let mut bytes = [0; 4];
        outcome
            .turbo
            .bus
            .physical_memory()
            .load_bytes(at(address), &mut bytes)
            .unwrap();
        bytes
    };
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert!(outcome.stats.rep_calls > 0, "{:?}", outcome.stats);
        // Only the persistent code fetch discovers/watches a table in this scenario.
        assert_eq!(outcome.stats.wtlb_flushes_tables, 1, "{:?}", outcome.stats);
        assert_eq!(outcome.stats.leaf_drops, 0, "{:?}", outcome.stats);
        assert_eq!(bytes_at(outcome, FIRST_DEST_PHYS), [0x21, 0x43, 0x65, 0x87]);
        assert_eq!(
            bytes_at(outcome, SECOND_DEST_PHYS),
            [0x21, 0x43, 0x65, 0x87]
        );
        assert_ne!(get_qword(&outcome.turbo.bus, TEMP_PT) & (1 << 5), 0);
        assert_eq!(
            get_qword(&outcome.turbo.bus, TEMP_PT + 8) & ((1 << 5) | (1 << 6)),
            (1 << 5) | (1 << 6)
        );
    }
    assert!(parallel.stats.leaf_drops > 0, "{:?}", parallel.stats);
    assert!(
        parallel.stats.wtlb_flushes_tables >= 2,
        "{:?}",
        parallel.stats
    );
    assert_eq!(
        bytes_at(&parallel, SECOND_DEST_PHYS),
        [0x21, 0x43, 0x65, 0x87]
    );
}

/// A page-table entry written by the general step as the last instruction of a call of the loop,
/// then a read through it in the next call: the write must reach the engine although the call
/// ended right after it (every budget, so that every instruction is once the last of a call).
#[test]
fn a_page_table_write_that_ends_a_call_is_seen_by_the_next_one() {
    let page = DATA + 0x7000;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, page);
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[]);
    asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 8), &[]);
    asm.mov_imm(RSI, PT_WINDOW + (page >> 12) * 8);
    asm.mov_imm(RDX, (ALT + 0x3000) | P | RW);
    asm.op(&[], 8, &[0x89], RDX, Rm::M(RSI, 0), &[]);
    asm.op(&[], 8, &[0x8B], RCX, Rm::M(RDI, 0), &[]);
    asm.op(&[], 8, &[0x89], RCX, Rm::M(RDI, 0x10), &[]);
    asm.hlt();
    let program = asm.bytes.clone();
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        put_qword(&machine.bus, ALT + 0x3000, 0xA17_A17);
    };
    let nothing = |_: &mut Machine, _: usize| {};
    for budget in 1..=10 {
        let outcome = Case::new(format!("pte write budget {budget}"), 7, &prepare)
            .program(&program)
            .budget(budget)
            .calls(12)
            .between(&nothing)
            .check();
        // The calls after the HLT are refused (`NotRunning`); the read went through the new entry.
        assert_eq!(
            outcome.state.activity,
            Some(CpuActivity::Halted),
            "budget {budget}"
        );
        assert_eq!(
            outcome.state.gpr[RCX as usize], 0xA17_A17,
            "budget {budget}"
        );
    }
}

/// A device (DMA, outside every run) rewrites a page-table entry between two calls: the next call
/// reads through the new entry.
#[test]
fn a_device_write_into_a_page_table_between_two_calls_is_seen() {
    let page = DATA + 0x6000;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, page);
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[]);
    asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 8), &[]);
    asm.hlt();
    let program = asm.bytes.clone();
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        put_qword(&machine.bus, ALT + 0x2000, 0xD3A_D3A);
    };
    let between = |machine: &mut Machine, _call: usize| {
        put_qword(
            &machine.bus,
            PT_A + (page >> 12) * 8,
            (ALT + 0x2000) | P | RW,
        );
        machine.state.rip = CODE;
        machine.state.activity = Some(CpuActivity::Running);
    };
    let outcome = Case::new("dma pte", 8, &prepare)
        .program(&program)
        .between(&between)
        .calls(2)
        .check();
    assert_eq!(outcome.report.exit, "Run(Halted)");
    assert_generated(&outcome, "dma pte");
    assert_eq!(outcome.state.gpr[RAX as usize], 0xD3A_D3A);
}

/// A four-entry watch memo must serve repeated walks, then forget a leaf frame as soon as a DMA
/// PTE write removes its authoritative `pt_frames` membership. The next guest access must walk
/// cold and observe the remapped physical page.
#[test]
fn table_watch_memo_warm_hit_and_dma_remap_use_current_membership() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, DATA);
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[]);
    asm.hlt();
    let program = asm.bytes;

    let mut machine = Machine::new(0x7A);
    machine.code(CODE, &program);
    put_qword(&machine.bus, ALT, 0xD0A_D0A);
    let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
    let table_frame = PT_A >> 12;

    let cold = run_turbo(&mut machine, engine.get(), 8);
    assert_eq!(cold.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert_eq!(
        machine.state.gpr[RAX as usize],
        get_qword(&machine.bus, DATA)
    );
    assert_eq!(engine.get().pt_frames.get(&table_frame), Some(&1));
    assert_eq!(
        engine.get().table_watch_memo.levels_for(table_frame),
        Some(1)
    );

    engine.get().watch_tables_all_hit = true;
    let hits = engine.get().table_watch_memo.hits;
    let tables = [
        Some(GuestPhysicalAddress::new(PML4_A)),
        Some(GuestPhysicalAddress::new(PDPT_A)),
        Some(GuestPhysicalAddress::new(PD_A)),
        Some(GuestPhysicalAddress::new(PT_A)),
    ];
    let (new, leaf, sequence) = engine
        .get()
        .watch_tables(machine.bus.physical_memory(), &tables);
    assert_eq!((new, leaf, sequence), (false, table_frame, 0));
    assert_eq!(engine.get().table_watch_memo.hits, hits + 4);

    // A 2MiB walk has three table frames, with PD_A now also used as its leaf table role.
    let three_level = [
        Some(GuestPhysicalAddress::new(PML4_A)),
        Some(GuestPhysicalAddress::new(PDPT_A)),
        Some(GuestPhysicalAddress::new(PD_A)),
        None,
    ];
    let (new_role, _, role_sequence) = engine
        .get()
        .watch_tables(machine.bus.physical_memory(), &three_level);
    assert!(!new_role);
    assert_eq!(role_sequence, 0);
    assert_eq!(
        engine.get().table_watch_memo.levels_for(PD_A >> 12),
        Some(3)
    );
    let hits = engine.get().table_watch_memo.hits;
    let (new, leaf, sequence) = engine
        .get()
        .watch_tables(machine.bus.physical_memory(), &three_level);
    assert_eq!((new, leaf, sequence), (false, PD_A >> 12, 0));
    assert_eq!(engine.get().table_watch_memo.hits, hits + 3);

    machine.state.rip = CODE;
    machine.state.activity = Some(CpuActivity::Running);
    let warm = run_turbo(&mut machine, engine.get(), 8);
    assert_eq!(warm.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert_eq!(
        engine.get().table_watch_memo.levels_for(table_frame),
        Some(1)
    );

    put_qword(&machine.bus, PT_A + (DATA >> 12) * 8, ALT | P | RW | NX);
    engine.get().drain_code_watch(machine.bus.physical_memory());
    assert!(!engine.get().pt_frames.contains_key(&table_frame));
    assert_eq!(engine.get().table_watch_memo.levels_for(table_frame), None);

    machine.state.rip = CODE;
    machine.state.activity = Some(CpuActivity::Running);
    let remapped = run_turbo(&mut machine, engine.get(), 8);
    assert_eq!(remapped.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert_eq!(machine.state.gpr[RAX as usize], 0xD0A_D0A);
    assert_eq!(
        engine.get().table_watch_memo.levels_for(table_frame),
        Some(1)
    );

    // A second write tests that the watch was re-registered after the first removal.
    put_qword(&machine.bus, PT_A + (DATA >> 12) * 8, DATA | P | RW | NX);
    machine.state.rip = CODE;
    machine.state.activity = Some(CpuActivity::Running);
    let restored = run_turbo(&mut machine, engine.get(), 8);
    assert_eq!(restored.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert_eq!(
        machine.state.gpr[RAX as usize],
        get_qword(&machine.bus, DATA)
    );
}

#[test]
fn parallel_upper_flush_retains_bounded_physical_watches_but_rebuilds_translations() {
    let mut asm = Asm::new(CODE);
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(R12, 0), &[]);
    asm.hlt();
    let program = asm.bytes;

    let mut machine = Machine::new(0x7C);
    machine.code(CODE, &program);
    machine.state.gpr[usize::from(R12)] = DATA + 0x10;
    put_qword(&machine.bus, ALT + 0x10, 0xD3A_D3A);
    machine
        .bus
        .set_execution_mode(crate::ExecutionMode::Parallel);
    let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
    engine.get().retain_upper_watches = true;

    let first = run_turbo(&mut machine, engine.get(), 8);
    assert_eq!(first.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert_eq!(
        machine.state.gpr[RAX as usize],
        get_qword(&machine.bus, DATA + 0x10)
    );
    let pdpt_frame = PDPT_A >> 12;
    let pdpt_page = GuestPhysicalAddress::new(PDPT_A);
    assert!(engine.get().pt_frames.contains_key(&pdpt_frame));

    // A logged upper-table write in parallel mode forces a full logical flush. The detached
    // physical watch remains, while every translation and the watch memo are discarded.
    put_qword(&machine.bus, PDPT_A + 3 * 8, 0);
    engine.get().drain_code_watch(machine.bus.physical_memory());
    assert!(engine.get().pt_frames.is_empty());
    assert_eq!(engine.get().table_watch_memo.levels_for(pdpt_frame), None);
    assert!(engine.get().detached_upper_watches.contains(&pdpt_frame));
    assert!(machine.bus.physical_memory().code_watch_any(pdpt_page));

    // A subsequent walk still executes the full registration/stabilization path. Since the
    // physical bit never went away, this re-registration must not publish a fresh revocation.
    let sent = machine
        .bus
        .physical_memory()
        .code_watch_revoke_diagnostics(0)
        .0;
    let tables = [Some(pdpt_page), None, None, None];
    let (new, _, _) = engine
        .get()
        .watch_tables(machine.bus.physical_memory(), &tables);
    assert!(new);
    assert!(!engine.get().detached_upper_watches.contains(&pdpt_frame));
    assert_eq!(
        machine
            .bus
            .physical_memory()
            .code_watch_revoke_diagnostics(0)
            .0,
        sent
    );

    // A detached upper frame can return as a leaf. Its ordinary leaf-drop path releases the
    // retained physical watch.
    put_qword(&machine.bus, PDPT_A, PD_A | P | RW);
    engine.get().drain_code_watch(machine.bus.physical_memory());
    assert!(!engine.get().detached_upper_watch_set.contains(&pdpt_frame));
    assert!(!engine.get().pt_frames.contains_key(&pdpt_frame));
    assert!(!machine.bus.physical_memory().code_watch_any(pdpt_page));

    // Change a leaf mapping after the logical flush. A fresh low linear lookup must see the new
    // physical page, proving no stale translation survived alongside the retained upper watch.
    put_qword(&machine.bus, PT_A + (DATA >> 12) * 8, ALT | P | RW | NX);
    machine.state.gpr[usize::from(R12)] = DATA + 0x10;
    machine.state.rip = CODE;
    machine.state.activity = Some(CpuActivity::Running);
    let remapped = run_turbo(&mut machine, engine.get(), 8);
    assert_eq!(remapped.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert_eq!(
        machine.state.gpr[RAX as usize],
        get_qword(&machine.bus, ALT + 0x10)
    );
    assert_ne!(
        machine.state.gpr[RAX as usize],
        get_qword(&machine.bus, DATA + 0x10)
    );

    // A retention flush evicts oldest frames before adding beyond the cap. Every evicted
    // physical bit is released; a subsequent ordinary full flush releases retained bits too.
    for frame in 100..140 {
        let address = GuestPhysicalAddress::new(frame << 12);
        machine
            .bus
            .physical_memory()
            .set_table_watch_for(0, address, true);
        engine.get().pt_frames.insert(frame, 2);
    }
    engine
        .get()
        .flush_translations_inner(machine.bus.physical_memory(), true);
    assert_eq!(engine.get().detached_upper_watches.len(), 32);
    for frame in 100..140 {
        let retained = engine.get().detached_upper_watch_set.contains(&frame);
        assert_eq!(
            machine
                .bus
                .physical_memory()
                .code_watch_any(GuestPhysicalAddress::new(frame << 12)),
            retained,
            "watch bit for frame {frame}"
        );
    }
    engine
        .get()
        .flush_translations(machine.bus.physical_memory());
    assert!(engine.get().detached_upper_watches.is_empty());
    assert!(engine.get().detached_upper_watch_set.is_empty());
    assert!(!machine.bus.physical_memory().code_watch_any(pdpt_page));
    assert!(
        !machine
            .bus
            .physical_memory()
            .code_watch_any(GuestPhysicalAddress::new(139 << 12))
    );

    // Reset removes this engine's active and detached bits without clearing a sibling's bit.
    let active_frame = 140;
    let active_page = GuestPhysicalAddress::new(active_frame << 12);
    machine
        .bus
        .physical_memory()
        .set_table_watch_for(0, pdpt_page, true);
    machine
        .bus
        .physical_memory()
        .set_table_watch_for(0, active_page, true);
    machine
        .bus
        .physical_memory()
        .set_code_watch_for(1, pdpt_page, true);
    engine.get().detached_upper_watches.push_back(pdpt_frame);
    engine.get().detached_upper_watch_set.insert(pdpt_frame);
    engine.get().pt_frames.insert(active_frame, 1);
    engine.get().reset(machine.bus.physical_memory());
    assert!(machine.bus.physical_memory().code_watch_for(1, pdpt_page));
    assert!(!machine.bus.physical_memory().code_watch_any(active_page));
    machine
        .bus
        .physical_memory()
        .set_code_watch_for(1, pdpt_page, false);
    assert!(!machine.bus.physical_memory().code_watch_any(pdpt_page));

    // Overflow takes the same conservative full-clear path, including detached bits.
    let detached_frame = 150;
    let overflow_frame = 151;
    let detached_page = GuestPhysicalAddress::new(detached_frame << 12);
    let overflow_page = GuestPhysicalAddress::new(overflow_frame << 12);
    machine
        .bus
        .physical_memory()
        .set_table_watch_for(0, detached_page, true);
    machine
        .bus
        .physical_memory()
        .set_table_watch_for(0, overflow_page, true);
    engine
        .get()
        .detached_upper_watches
        .push_back(detached_frame);
    engine.get().detached_upper_watch_set.insert(detached_frame);
    engine.get().pt_frames.insert(overflow_frame, 2);
    for _ in 0..=(1 << 16) {
        machine
            .bus
            .physical_memory()
            .store_bytes(detached_page, &[0x90], |_| {})
            .unwrap();
    }
    engine.get().drain_code_watch(machine.bus.physical_memory());
    assert!(engine.get().detached_upper_watches.is_empty());
    assert!(!machine.bus.physical_memory().code_watch_any(detached_page));
    assert!(!machine.bus.physical_memory().code_watch_any(overflow_page));
}

#[test]
fn table_watch_memo_leaf_to_upper_upgrade_keeps_pde_remaps_visible() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, DATA);
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[]);
    asm.hlt();
    let mut machine = Machine::new(0x7B);
    machine.code(CODE, &asm.bytes);
    put_qword(&machine.bus, ALT, 0xB17_B17);
    put_qword(&machine.bus, PT_B + (DATA >> 12) * 8, ALT | P | RW | NX);
    let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
    // BIG_PTR walks the 2 MiB mapping, making PD_A a leaf before any 4 KiB walk.
    let (_, status) = run_scalar_mem_helper(&machine, engine.get(), BIG_PTR, false, 0);
    assert_eq!(status, 0);
    assert_eq!(engine.get().pt_frames.get(&(PD_A >> 12)), Some(&1));
    let initial = run_turbo(&mut machine, engine.get(), 8);
    assert_eq!(initial.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    let original = machine.state.gpr[RAX as usize];

    // CODE and DATA use PD_A as an upper table. Switching its PDE must invalidate
    // their translations even though it was already watched as a leaf.
    // The code mapping is identical in both tables.
    for (table, expected) in [(PT_B, 0xB17_B17), (PT_A, original)] {
        put_qword(&machine.bus, PD_A, table | P | RW);
        machine.state.rip = CODE;
        machine.state.activity = Some(CpuActivity::Running);
        let outcome = run_turbo(&mut machine, engine.get(), 8);
        assert_eq!(outcome.exit, PagedCpl0SetExit::Run(RunExit::Halted));
        assert_eq!(machine.state.gpr[RAX as usize], expected);
    }
}

#[test]
fn table_watch_memo_requires_the_cached_role_and_supports_role_upgrade() {
    let frame = PT_A >> 12;
    let mut memo = super::TableWatchMemo::new();
    memo.remember(frame, 1);
    assert_eq!(memo.levels_for(frame), Some(1));
    assert!(!memo.has_role(frame, 2));

    memo.remember(frame, 3);
    assert_eq!(memo.levels_for(frame), Some(3));
    assert!(memo.has_role(frame, 2));
    memo.forget(frame);
    assert_eq!(memo.levels_for(frame), None);

    memo.remember(frame, 3);
    memo.clear();
    assert_eq!(memo.levels_for(frame), None);
}

/// A leaf-table write clears the lookup entry while keeping the decoded block. Interleaved mode
/// must reinstall that block from a fresh stable fetch walk, then still observe a later DMA code
/// write and replace the cached bytes.
#[test]
fn interleaved_cached_reinstall_keeps_table_and_code_watches_live() {
    let program = {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, 1);
        asm.hlt();
        asm.bytes
    };
    let replacement = {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, 2);
        asm.hlt();
        asm.bytes
    };
    assert_eq!(program.len(), replacement.len());
    let prepare = |machine: &mut Machine| machine.code(CODE, &program);
    let between = |machine: &mut Machine, call: usize| {
        if call == 1 {
            // An unrelated PTE in the code walk's leaf table drops its lookup entry, but leaves
            // the compiled block available for a checked reinstall on the next call.
            put_qword(&machine.bus, PT_A + (UNMAPPED >> 12) * 8, 0);
        } else if call == 2 {
            put(&machine.bus, CODE, &replacement);
        }
        machine.state.rip = CODE;
        machine.state.activity = Some(CpuActivity::Running);
    };
    let (relaxed, tso) = Case::new("interleaved cached reinstall watches", 23, &prepare)
        .program(&program)
        .between(&between)
        .calls(3)
        .check_both_orders();
    for outcome in [&relaxed, &tso] {
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(outcome.state.gpr[RAX as usize], 2);
        assert!(outcome.stats.leaf_drops > 0, "{:?}", outcome.stats);
        assert!(outcome.stats.block_reinstalls > 0, "{:?}", outcome.stats);
        assert!(outcome.stats.code_invalidations > 0, "{:?}", outcome.stats);
    }
}

#[test]
fn interleaved_cached_reinstall_observes_code_physical_remap() {
    let program = {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, 1);
        asm.hlt();
        asm.bytes
    };
    let replacement = {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, 2);
        asm.hlt();
        asm.bytes
    };
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.code(ALT, &replacement);
    };
    let between = |machine: &mut Machine, call: usize| {
        if call == 1 {
            put_qword(&machine.bus, PT_A + (CODE >> 12) * 8, ALT | P | RW);
        }
        machine.state.rip = CODE;
        machine.state.activity = Some(CpuActivity::Running);
    };
    let outcome = Case::new("cached code remap", 0x6e, &prepare)
        .program(&program)
        .between(&between)
        .calls(2)
        .check();
    assert_eq!(outcome.report.exit, "Run(Halted)");
    assert_eq!(outcome.state.gpr[RAX as usize], 2);
    assert!(
        outcome
            .turbo
            .bus
            .physical_memory()
            .code_watch_for(0, at(ALT))
    );
}

#[test]
fn interleaved_code_table_alias_keeps_watch_until_cache_reset() {
    let program = {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, 1);
        asm.hlt();
        asm.bytes
    };
    let replacement = {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, 2);
        asm.hlt();
        asm.bytes
    };
    assert_eq!(program.len(), replacement.len());

    let mut machine = Machine::new(0x6f);
    machine
        .bus
        .set_execution_mode(crate::ExecutionMode::Interleaved);
    machine.code(CODE, &program);
    // Map the code virtual page through the code's own physical page as a leaf table. Keep the
    // PTE (offset 0x80) and unrelated test PTE away from the instruction bytes at offset zero.
    put_qword(&machine.bus, CODE + (CODE >> 12) * 8, CODE | P | RW);
    put_qword(&machine.bus, PD_A, CODE | P | RW);
    let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);

    let first = run_turbo(&mut machine, engine.get(), 2);
    assert_eq!(first.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert!(machine.bus.physical_memory().code_watch_for(0, at(CODE)));
    assert!(machine.bus.physical_memory().code_watch_any(at(CODE)));

    // A table write away from code bytes drops the lookup leaf reference but leaves the cached
    // block and its code-watch bit owned. Reinstall must keep that watch live.
    put_qword(&machine.bus, CODE + (UNMAPPED >> 12) * 8, 0);
    machine.state.rip = CODE;
    machine.state.activity = Some(CpuActivity::Running);
    let reinstalled = run_turbo(&mut machine, engine.get(), 2);
    assert_eq!(reinstalled.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert!(engine.get().stats.block_reinstalls > 0);
    assert!(machine.bus.physical_memory().code_watch_for(0, at(CODE)));

    // A real watched-code write still invalidates the block and causes replacement bytes to run.
    put(&machine.bus, CODE, &replacement);
    machine.state.rip = CODE;
    machine.state.activity = Some(CpuActivity::Running);
    let replaced = run_turbo(&mut machine, engine.get(), 2);
    assert_eq!(replaced.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert_eq!(machine.state.gpr[RAX as usize], 2);
    assert!(engine.get().stats.code_invalidations > 0);

    // Reset drops cached blocks before clearing their code watches and flushes table watches too.
    engine.get().reset(machine.bus.physical_memory());
    assert!(!machine.bus.physical_memory().code_watch_for(0, at(CODE)));
    assert!(!machine.bus.physical_memory().code_watch_any(at(CODE)));
}

#[test]
fn parallel_code_write_after_cached_compilation_is_seen() {
    let program = {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, 1);
        asm.hlt();
        asm.bytes
    };
    let replacement = {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, 2);
        asm.hlt();
        asm.bytes
    };
    let prepare = |machine: &mut Machine| {
        machine
            .bus
            .set_execution_mode(crate::ExecutionMode::Parallel);
        machine.code(CODE, &program);
    };
    let between = |machine: &mut Machine, call: usize| {
        if call == 1 {
            put(&machine.bus, CODE, &replacement);
        }
        machine.state.rip = CODE;
        machine.state.activity = Some(CpuActivity::Running);
    };
    let outcome = Case::new("parallel code write after reinstall", 0x70, &prepare)
        .program(&program)
        .between(&between)
        .calls(2)
        .check();
    assert_eq!(outcome.report.exit, "Run(Halted)");
    assert_eq!(outcome.state.gpr[RAX as usize], 2);
    assert!(outcome.stats.code_invalidations > 0, "{:?}", outcome.stats);
}

#[test]
fn parallel_tso_budget_one_reuses_a_live_single_and_invalidates_it_on_code_write() {
    let code = |value| {
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RAX, value);
        asm.mov_imm(RCX, 7);
        asm.hlt();
        asm.bytes
    };
    let original = code(1);
    let replacement = code(2);
    let mut machine = Machine::new(0x759);
    machine
        .bus
        .set_execution_mode(crate::ExecutionMode::Parallel);
    machine.code(CODE, &original);
    let mut engine = Engine::fresh(&machine, super::MemoryOrder::Tso);

    let first = run_turbo(&mut machine, engine.get(), 1);
    assert_eq!(first.instructions_executed, 1);
    assert_eq!(machine.state.gpr[RAX as usize], 1);
    assert_eq!(engine.get().stats.single_budget_reuses, 0);
    assert_eq!(engine.get().stats.singles, 1);

    // Clear only active and saved lookup entries. The compiled block and its warmed single stay
    // live, so the next budget-one dispatch reinstalls the block before consulting that single.
    engine.get().flush_lookup();
    machine.state.rip = CODE;
    machine.state.activity = Some(CpuActivity::Running);
    machine.state.gpr[RAX as usize] = 0;
    let warm = run_turbo(&mut machine, engine.get(), 1);
    assert_eq!(warm.instructions_executed, 1);
    assert_eq!(machine.state.gpr[RAX as usize], 1);
    assert_eq!(engine.get().stats.single_budget_reuses, 1);
    assert_eq!(engine.get().stats.singles, 2);

    // A watched code write must discard both cached forms before the next dispatch.
    put(&machine.bus, CODE, &replacement);
    machine.state.rip = CODE;
    machine.state.activity = Some(CpuActivity::Running);
    machine.state.gpr[RAX as usize] = 0;
    let updated = run_turbo(&mut machine, engine.get(), 1);
    assert_eq!(updated.instructions_executed, 1);
    assert_eq!(machine.state.gpr[RAX as usize], 2);
    assert_eq!(engine.get().stats.single_budget_reuses, 1);
    assert_eq!(engine.get().stats.singles, 3);
    assert!(engine.get().stats.code_invalidations > 0);

    // A leaf remap must select by the page in the freshly installed live lookup, not reuse the
    // old physical page's still-cached single for the same RIP and mode.
    let remapped = code(3);
    machine.code(ALT, &remapped);
    put_qword(&machine.bus, PT_A + (CODE >> 12) * 8, ALT | P | RW);
    machine.state.rip = CODE;
    machine.state.activity = Some(CpuActivity::Running);
    machine.state.gpr[RAX as usize] = 0;
    let new_page = run_turbo(&mut machine, engine.get(), 1);
    assert_eq!(new_page.instructions_executed, 1);
    assert_eq!(machine.state.gpr[RAX as usize], 3);
    assert_eq!(engine.get().stats.single_budget_reuses, 1);
    assert_eq!(engine.get().stats.singles, 4);
}

#[test]
fn interleaved_scalar_fill_drains_pending_watch_and_registers_remapped_table() {
    const NEW_PT: u64 = 0xA000;
    let mut machine = Machine::new(0x61);
    machine
        .bus
        .set_execution_mode(crate::ExecutionMode::Interleaved);
    let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
    let ram = machine.bus.physical_memory();

    let (initial_value, initial_status) =
        run_scalar_mem_helper(&machine, engine.get(), DATA, false, 0);
    assert_eq!(initial_status, 0);
    assert_ne!(initial_value, 0);
    assert!(ram.code_watch_any(at(PT_A)));

    // A watched table write is pending when the helper fills: the access is done, the log is
    // drained and nothing is published (the walk whose bits are set may be stale, ISSUE-802).
    ram.store_u64(at(PT_A + 511 * 8), 0, |_| {}).unwrap();
    assert!(ram.watch_pending_for(0));
    let fills = engine.get().stats.tlb_fills;
    let (value, status) = run_scalar_mem_helper(&machine, engine.get(), DATA, false, 0);
    assert_eq!(status, 0);
    assert_eq!(value, initial_value);
    assert!(!ram.watch_pending_for(0));
    assert_eq!(engine.get().stats.tlb_fills, fills);
    // The next access walks again and fills.
    let (value, status) = run_scalar_mem_helper(&machine, engine.get(), DATA, false, 0);
    assert_eq!((value, status), (initial_value, 0));
    assert_eq!(engine.get().stats.tlb_fills, fills + 1);
    assert!(ram.code_watch_any(at(PT_A)));

    // Remap the PDE to a new leaf table, preserving the data translation. The access that
    // meets the logged write of the PDE drains it (every translation and table watch goes)
    // and publishes nothing; the access after it fills, and stabilization must have
    // registered the new frame before fill_fast takes its Interleaved shortcut.
    let leaf_index = DATA >> 12;
    let old_leaf = ram
        .load_u64(at(PT_A + leaf_index * 8))
        .expect("old leaf PTE");
    ram.store_u64(at(NEW_PT + leaf_index * 8), old_leaf, |_| {})
        .unwrap();
    ram.store_u64(at(PD_A), NEW_PT | P | RW, |_| {}).unwrap();
    assert!(ram.watch_pending_for(0));
    let fills = engine.get().stats.tlb_fills;
    let (remapped_value, remapped_status) =
        run_scalar_mem_helper(&machine, engine.get(), DATA, false, 0);
    assert_eq!(remapped_status, 0);
    assert_eq!(remapped_value, initial_value);
    assert!(!ram.watch_pending_for(0));
    assert_eq!(engine.get().stats.tlb_fills, fills);
    let (remapped_value, remapped_status) =
        run_scalar_mem_helper(&machine, engine.get(), DATA, false, 0);
    assert_eq!((remapped_value, remapped_status), (initial_value, 0));
    assert_eq!(engine.get().stats.tlb_fills, fills + 1);
    assert!(ram.code_watch_any(at(NEW_PT)));
    assert!(!ram.watch_pending_for(0));

    // A write whose translation aliases the newly watched page table must still refuse before
    // changing the table bytes or publishing a write-TLB entry.
    ram.store_u64(at(NEW_PT + leaf_index * 8), NEW_PT | P | RW, |_| {})
        .unwrap();
    let pte_before = ram.load_u64(at(NEW_PT + leaf_index * 8)).unwrap();
    let (_, alias_status) = run_scalar_mem_helper(&machine, engine.get(), DATA, true, 0xBAD0);
    assert_eq!(alias_status, 1);
    assert_eq!(
        ram.load_u64(at(NEW_PT + leaf_index * 8)).unwrap(),
        pte_before
    );
}

#[test]
fn interleaved_scalar_fill_from_a_2m_leaf_sets_pde_dirty() {
    let mut machine = Machine::new(0x62);
    machine
        .bus
        .set_execution_mode(crate::ExecutionMode::Interleaved);
    let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);

    let (_, status) = run_scalar_mem_helper(&machine, engine.get(), BIG_PTR, true, 0x1234);
    assert_eq!(status, 0);
    assert_eq!(
        machine
            .bus
            .physical_memory()
            .load_u64(at(PD_A + 8))
            .unwrap()
            & 0x60,
        0x60,
        "the 2 MiB leaf PDE must retain both A and D"
    );
}

/// Compare candidate 2's duplicate watch-table pass with candidate 5 through actual scalar
/// `mem_helper` read and write calls. Run in release mode at `nice = -5`; mappings, A/D bits and
/// table watches are warmed before each timed batch.
#[test]
#[ignore = "focused M1c scalar helper table-watch microbenchmark"]
fn m1c_interleaved_scalar_fill_microbenchmark() {
    const ITERATIONS: u32 = 262_144;
    const REPETITIONS: usize = 9;
    const WARMUP: u32 = 512;

    fn fixture() -> (Machine, Engine, u64, u64) {
        let mut machine = Machine::new(0x63);
        machine
            .bus
            .set_execution_mode(crate::ExecutionMode::Interleaved);
        let engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
        (machine, engine, 0, 1)
    }

    fn batch(
        machine: &Machine,
        engine: &mut Engine,
        env: &mut super::RunEnv<'_>,
        force_duplicate_watch_pass: bool,
        write: bool,
    ) -> std::time::Duration {
        engine.get().test_force_duplicate_fast_fill_watch_pass = force_duplicate_watch_pass;
        let before_helpers = if write {
            engine.get().stats.helper_writes
        } else {
            engine.get().stats.helper_reads
        };
        let before_fills = engine.get().stats.tlb_fills;
        for _ in 0..WARMUP {
            let (_, status) = call_scalar_mem_helper(
                engine.get(),
                env,
                std::hint::black_box(DATA),
                write,
                std::hint::black_box(0xA55A),
            );
            assert_eq!(std::hint::black_box(status), 0);
        }
        let started = std::time::Instant::now();
        for iteration in 0..ITERATIONS {
            let (value, status) = call_scalar_mem_helper(
                engine.get(),
                env,
                std::hint::black_box(DATA),
                write,
                std::hint::black_box(u64::from(iteration).wrapping_add(0x1234)),
            );
            assert_eq!(std::hint::black_box(status), 0);
            std::hint::black_box(value);
        }
        let elapsed = started.elapsed();
        let expected = WARMUP + ITERATIONS;
        let after_helpers = if write {
            engine.get().stats.helper_writes
        } else {
            engine.get().stats.helper_reads
        };
        assert_eq!(after_helpers - before_helpers, u64::from(expected));
        assert_eq!(
            engine.get().stats.tlb_fills - before_fills,
            u64::from(expected)
        );
        assert!(machine.bus.physical_memory().code_watch_any(at(PT_A)));
        elapsed
    }

    fn run_direction(write: bool) {
        let (machine, mut engine, mut quantum_base, mut instruction_budget) = fixture();
        let mut env = scalar_helper_env(&machine, &mut quantum_base, &mut instruction_budget);
        let mut previous = Vec::with_capacity(REPETITIONS);
        let mut candidate = Vec::with_capacity(REPETITIONS);
        for repetition in 0..REPETITIONS {
            if repetition % 2 == 0 {
                previous.push(batch(&machine, &mut engine, &mut env, true, write));
                candidate.push(batch(&machine, &mut engine, &mut env, false, write));
            } else {
                candidate.push(batch(&machine, &mut engine, &mut env, false, write));
                previous.push(batch(&machine, &mut engine, &mut env, true, write));
            }
        }
        previous.sort_unstable();
        candidate.sort_unstable();
        let ns = |elapsed: std::time::Duration| {
            elapsed.as_secs_f64() * 1_000_000_000.0 / f64::from(ITERATIONS)
        };
        eprintln!(
            "M1c scalar mem_helper {} median ns/call: candidate2={:.3} ({} ns/{ITERATIONS}) candidate5={:.3} ({} ns/{ITERATIONS}); ranges {:.3}..{:.3} / {:.3}..{:.3}",
            if write { "write" } else { "read" },
            ns(previous[REPETITIONS / 2]),
            previous[REPETITIONS / 2].as_nanos(),
            ns(candidate[REPETITIONS / 2]),
            candidate[REPETITIONS / 2].as_nanos(),
            ns(previous[0]),
            ns(previous[REPETITIONS - 1]),
            ns(candidate[0]),
            ns(candidate[REPETITIONS - 1]),
        );
    }

    run_direction(false);
    run_direction(true);
}

/// Compare the Interleaved reinstall candidate with its original full revalidation path under the
/// same host memory ordering. Run explicitly in release mode under the project's `nice = -5`
/// benchmark wrapper; this is a focused decision aid, not a test gate.
#[test]
#[ignore = "focused M1c warm-reinstall microbenchmark"]
fn m1c_interleaved_warm_reinstall_microbench() {
    const ITERATIONS: u32 = 2_048;
    const REPETITIONS: usize = 9;

    fn batch(force_full_revalidation: bool) -> std::time::Duration {
        let program = {
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RAX, 1);
            asm.hlt();
            asm.bytes
        };
        let mut machine = Machine::new(0x2c);
        machine
            .bus
            .set_execution_mode(crate::ExecutionMode::Interleaved);
        machine.code(CODE, &program);
        let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
        engine.get().test_force_full_revalidation = force_full_revalidation;
        let report = run_turbo(&mut machine, engine.get(), 2);
        assert_eq!(report.exit, PagedCpl0SetExit::Run(RunExit::Halted));

        let started = std::time::Instant::now();
        for _ in 0..ITERATIONS {
            // Clear only this dispatch entry: the physical translation, page-table watches and
            // compiled block stay warm, isolating the cached reinstall/revalidation work.
            engine.get().drop_lookup_of(CODE, CODE >> 12);
            machine.state.rip = CODE;
            machine.state.activity = Some(CpuActivity::Running);
            let report = run_turbo(&mut machine, engine.get(), 2);
            assert_eq!(report.exit, PagedCpl0SetExit::Run(RunExit::Halted));
            std::hint::black_box(report.instructions_executed);
        }
        started.elapsed() / ITERATIONS
    }

    let mut interleaved = Vec::with_capacity(REPETITIONS);
    let mut baseline = Vec::with_capacity(REPETITIONS);
    for _ in 0..REPETITIONS {
        baseline.push(batch(true));
        interleaved.push(batch(false));
    }
    interleaved.sort_unstable();
    baseline.sort_unstable();
    eprintln!(
        "M1c warm reinstall median ns/call: Interleaved baseline={} candidate={} ({} iterations x {} repetitions)",
        baseline[REPETITIONS / 2].as_nanos(),
        interleaved[REPETITIONS / 2].as_nanos(),
        ITERATIONS,
        REPETITIONS,
    );
}

/// Compare the pre-candidate registration call with the cached-hit fast path on long batches of
/// actual warm reinstalls. Run five separate release-test processes at ordinary-user `nice = -5`.
#[test]
#[ignore = "focused M1c cached-code-watch ownership microbenchmark"]
fn m1c_interleaved_cached_code_watch_ownership_microbench() {
    const ITERATIONS: u32 = 262_144;
    const PAIRS: usize = 9;

    fn batch(register_on_hit: bool) -> std::time::Duration {
        let program = {
            let mut asm = Asm::new(CODE);
            asm.mov_imm(RAX, 1);
            asm.hlt();
            asm.bytes
        };
        let mut machine = Machine::new(0x71);
        machine
            .bus
            .set_execution_mode(crate::ExecutionMode::Interleaved);
        machine.code(CODE, &program);
        let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
        engine
            .get()
            .test_force_code_watch_registration_on_cached_hit = register_on_hit;

        let initial = run_turbo(&mut machine, engine.get(), 2);
        assert_eq!(initial.exit, PagedCpl0SetExit::Run(RunExit::Halted));
        assert!(machine.bus.physical_memory().code_watch_for(0, at(CODE)));
        let before_reinstalls = engine.get().stats.block_reinstalls;

        let started = std::time::Instant::now();
        for _ in 0..ITERATIONS {
            engine.get().drop_lookup_of(CODE, CODE >> 12);
            machine.state.rip = CODE;
            machine.state.activity = Some(CpuActivity::Running);
            let report = run_turbo(&mut machine, engine.get(), 2);
            assert_eq!(report.exit, PagedCpl0SetExit::Run(RunExit::Halted));
            std::hint::black_box(report.instructions_executed);
        }
        let elapsed = started.elapsed();

        assert_eq!(
            engine.get().stats.block_reinstalls - before_reinstalls,
            u64::from(ITERATIONS)
        );
        assert_eq!(machine.state.gpr[RAX as usize], 1);
        assert!(machine.bus.physical_memory().code_watch_for(0, at(CODE)));
        elapsed
    }

    let mut old_registration = Vec::with_capacity(PAIRS);
    let mut cached_owner = Vec::with_capacity(PAIRS);
    for pair in 0..PAIRS {
        let (baseline, candidate) = if pair % 2 == 0 {
            (batch(true), batch(false))
        } else {
            let candidate = batch(false);
            let baseline = batch(true);
            (baseline, candidate)
        };
        old_registration.push(baseline);
        cached_owner.push(candidate);
    }
    old_registration.sort_unstable();
    cached_owner.sort_unstable();
    let median = |samples: &[std::time::Duration]| samples[PAIRS / 2];
    let ns_per_reinstall =
        |elapsed: std::time::Duration| elapsed.as_secs_f64() * 1e9 / f64::from(ITERATIONS);
    let range = |samples: &[std::time::Duration]| {
        (
            ns_per_reinstall(samples[0]),
            ns_per_reinstall(samples[PAIRS - 1]),
        )
    };
    let old_range = range(&old_registration);
    let candidate_range = range(&cached_owner);
    eprintln!(
        "M1c cached code-watch ownership median ns/reinstall: old_registration={:.3} ({} ns/{ITERATIONS}) cached_owner={:.3} ({} ns/{ITERATIONS}); ranges {:.3}..{:.3} / {:.3}..{:.3}; {} pairs",
        ns_per_reinstall(median(&old_registration)),
        median(&old_registration).as_nanos(),
        ns_per_reinstall(median(&cached_owner)),
        median(&cached_owner).as_nanos(),
        old_range.0,
        old_range.1,
        candidate_range.0,
        candidate_range.1,
        PAIRS,
    );
}

/// Compare candidate 1's stabilized REP page walks with candidate 2's temporary fast walks under
/// the same Interleaved/Relaxed configuration. Run explicitly in release mode at `nice = -5`.
#[test]
#[ignore = "focused M1c warm REP-walk microbenchmark"]
fn m1c_interleaved_warm_rep_walk_microbench() {
    const ITERATIONS: u32 = 2_048;
    const REPETITIONS: usize = 9;

    fn batch(force_stabilized_rep_walks: bool) -> (std::time::Duration, super::TurboStats) {
        const TEMP_LINEAR: u64 = 0x0040_0000;
        const TEMP_PT: u64 = 0xA000;
        const SOURCE_PHYS: u64 = 0x50000;
        const DEST_PHYS: u64 = 0x51000;
        let mut asm = Asm::new(CODE);
        asm.mov_imm(RSI, TEMP_LINEAR);
        asm.mov_imm(RDI, TEMP_LINEAR + 0x1000);
        asm.mov_imm(RCX, 1);
        asm.raw(&[0xF3, 0xA4]); // rep movsb
        asm.hlt();
        let program = asm.bytes;
        let mut machine = Machine::new(0x2c);
        machine
            .bus
            .set_execution_mode(crate::ExecutionMode::Interleaved);
        machine.code(CODE, &program);
        put_qword(&machine.bus, PD_A + 2 * 8, TEMP_PT | P | RW);
        put_qword(&machine.bus, TEMP_PT, SOURCE_PHYS | P | RW | NX);
        put_qword(&machine.bus, TEMP_PT + 8, DEST_PHYS | P | RW | NX);
        let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
        engine.get().test_force_full_revalidation = false;
        engine.get().test_force_stabilized_rep_walks = force_stabilized_rep_walks;
        let report = run_turbo(&mut machine, engine.get(), 16);
        assert_eq!(report.exit, PagedCpl0SetExit::Run(RunExit::Halted));

        let started = std::time::Instant::now();
        for _ in 0..ITERATIONS {
            machine.state.rip = CODE;
            machine.state.activity = Some(CpuActivity::Running);
            let report = run_turbo(&mut machine, engine.get(), 16);
            assert_eq!(report.exit, PagedCpl0SetExit::Run(RunExit::Halted));
            std::hint::black_box(report.instructions_executed);
        }
        (started.elapsed() / ITERATIONS, engine.get().stats)
    }

    let mut candidate1 = Vec::with_capacity(REPETITIONS);
    let mut candidate2 = Vec::with_capacity(REPETITIONS);
    for _ in 0..REPETITIONS {
        candidate1.push(batch(true));
        candidate2.push(batch(false));
    }
    candidate1.sort_unstable_by_key(|sample| sample.0);
    candidate2.sort_unstable_by_key(|sample| sample.0);
    let (baseline_time, baseline_stats) = candidate1[REPETITIONS / 2];
    let (candidate_time, candidate_stats) = candidate2[REPETITIONS / 2];
    eprintln!(
        "M1c warm REP walk median ns/call: candidate1={} candidate2={} ({} iterations x {} repetitions); candidate1 rep_pages={} table_wtlb_flushes={} leaf_drops={} helper_writes={}; candidate2 rep_pages={} table_wtlb_flushes={} leaf_drops={} helper_writes={}",
        baseline_time.as_nanos(),
        candidate_time.as_nanos(),
        ITERATIONS,
        REPETITIONS,
        baseline_stats.rep_pages,
        baseline_stats.wtlb_flushes_tables,
        baseline_stats.leaf_drops,
        baseline_stats.helper_writes,
        candidate_stats.rep_pages,
        candidate_stats.wtlb_flushes_tables,
        candidate_stats.leaf_drops,
        candidate_stats.helper_writes,
    );
}

/// S7-32 J1-0: the diagnostic counters of `TurboStats` count their events. The program reads and
/// writes a data page and jumps to the second code page; between the two calls (a) a write to an
/// upper table frame that changes what a walker reads (the accessed bit of the PDPT entry in use
/// cleared) flushes every translation (`flushes_upper`) and the blocks are only installed again
/// (`block_reinstalls`); (a') a write of an unused PDPT entry (not present before and after)
/// flushes nothing since branch `perf-exp` (`upper_shadow`: no translation went through it),
/// and the second call finds every block in place; (b) a write to the leaf table (the PTE of
/// another page) drops the translations through that leaf, the blocks of both code pages among
/// them, without a flush of everything. The first call watches the new table frames
/// (`wtlb_flushes_tables`: walks through table frames not watched before) and the two code pages
/// (`wtlb_flushes_code`). The literals are the counts of this program (each of them checked by
/// hand against the code paths).
#[test]
fn diagnostic_counters_count_their_events() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RDI, DATA + 0x10);
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[]);
    asm.op(&[], 8, &[0x89], RAX, Rm::M(RDI, 8), &[]);
    let jump_end = asm.pc() + 5;
    asm.raw(&[0xE9]);
    asm.raw(&((CODE + 0x1000).wrapping_sub(jump_end) as i32).to_le_bytes());
    let program = asm.bytes.clone();
    let mut second = Asm::new(CODE + 0x1000);
    second.bump(RAX);
    second.hlt();
    let second = second.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.code(CODE + 0x1000, &second);
    };
    let again = |machine: &mut Machine| {
        machine.state.rip = CODE;
        machine.state.activity = Some(CpuActivity::Running);
    };
    let upper = |machine: &mut Machine, _call: usize| {
        put_qword(&machine.bus, PDPT_A, PD_A | P | RW);
        again(machine);
    };
    let unused = |machine: &mut Machine, _call: usize| {
        put_qword(&machine.bus, PDPT_A + 3 * 8, 0);
        again(machine);
    };
    let leaf = |machine: &mut Machine, _call: usize| {
        put_qword(&machine.bus, PT_A + (UNMAPPED >> 12) * 8, 0);
        again(machine);
    };
    let counters = |stats: &super::TurboStats| {
        [
            stats.flushes_upper,
            stats.flushes,
            stats.leaf_drops,
            stats.block_reinstalls,
            stats.wtlb_flushes_tables,
            stats.wtlb_flushes_code,
            stats.flushes_overflow,
            stats.code_drops,
            stats.code_drops_nospace,
        ]
    };
    let one = Case::new("diagnostic counters: one call", 21, &prepare)
        .program(&program)
        .check();
    assert_eq!(one.report.exit, "Run(Halted)");
    assert_generated(&one, "diagnostic counters");
    // flushes_upper, flushes, leaf_drops, block_reinstalls, wtlb_flushes_tables,
    // wtlb_flushes_code, flushes_overflow, code_drops, code_drops_nospace.
    assert_eq!(
        counters(&one.stats),
        [0, 0, 0, 0, 1, 2, 0, 0, 0],
        "{:?}",
        one.stats
    );
    let upper = Case::new("diagnostic counters: upper table write", 21, &prepare)
        .program(&program)
        .between(&upper)
        .calls(2)
        .check();
    assert_eq!(upper.report.exit, "Run(Halted)");
    assert_eq!(
        counters(&upper.stats),
        [1, 1, 0, 3, 2, 2, 0, 0, 0],
        "{:?}",
        upper.stats
    );
    let unused = Case::new(
        "diagnostic counters: unused upper entry write",
        21,
        &prepare,
    )
    .program(&program)
    .between(&unused)
    .calls(2)
    .check();
    assert_eq!(unused.report.exit, "Run(Halted)");
    assert_eq!(
        counters(&unused.stats),
        [0, 0, 0, 0, 1, 2, 0, 0, 0],
        "{:?}",
        unused.stats
    );
    let leaf = Case::new("diagnostic counters: leaf table write", 21, &prepare)
        .program(&program)
        .between(&leaf)
        .calls(2)
        .check();
    assert_eq!(leaf.report.exit, "Run(Halted)");
    assert_eq!(
        counters(&leaf.stats),
        [0, 0, 1, 3, 2, 2, 0, 0, 0],
        "{:?}",
        leaf.stats
    );
}

/// S7-32 J1-0 (review R12): the slow-exit profile counts the RDTSC instructions of generated code by
/// RIP: a loop of three RDTSC at one RIP and one more RDTSC after it.
#[test]
fn the_profile_counts_the_rdtsc_sites_of_generated_code() {
    let mut asm = Asm::new(CODE);
    asm.mov_imm32(RCX, 3);
    let again = asm.pc();
    asm.raw(&[0x0F, 0x31]); // rdtsc
    asm.raw(&[0xFF, 0xC9]); // dec ecx
    let jump_end = asm.pc() + 2;
    asm.raw(&[0x75, again.wrapping_sub(jump_end) as u8]); // jnz again
    let last = asm.pc();
    asm.raw(&[0x0F, 0x31]);
    asm.hlt();
    let mut machine = Machine::new(17);
    machine.code(CODE, &asm.bytes);
    let mut engine = Engine::take(&machine);
    engine.get().enable_profile(false);
    let report = run_turbo(&mut machine, engine.get(), 1_000);
    let text = engine.get().report();
    engine.get().profile = None;
    assert_eq!(format!("{:?}", report.exit), "Run(Halted)", "{text}");
    let expected = format!(
        "turbo profile: RDTSC RIPs (top 16 of 2, 4 calls): rip count {again:#x} 3 {last:#x} 1"
    );
    assert!(
        text.lines().any(|line| line == expected),
        "no line {expected:?}:\n{text}"
    );
}

/// An instruction crossing into the next code page; between two calls the second linear page is
/// mapped to another frame with other bytes: the second call executes the new bytes (the block of
/// the crossing instruction depends on both translations).
#[test]
fn a_remapped_second_page_of_a_crossing_instruction_is_seen() {
    for split in 2..10u64 {
        let start = CODE + 0x1000 - 3 - split;
        let mut asm = Asm::new(start);
        asm.op(&[], 8, &[0x01], RAX, Rm::R(RDX), &[]);
        asm.mov_imm(RCX, 0x0102_0304_0506_0708);
        asm.op(&[], 8, &[0x01], RCX, Rm::R(RDX), &[]);
        asm.hlt();
        let program = asm.bytes.clone();
        let tail = program[(0x1000 - (start - CODE)) as usize..].to_vec();
        let prepare = |machine: &mut Machine| {
            machine.code(start, &program);
            machine.state.rip = start;
        };
        let between = |machine: &mut Machine, _call: usize| {
            // The same tail with its first immediate byte changed, in another frame.
            let mut other = tail.clone();
            other[0] ^= 0x5A;
            put(&machine.bus, ALT + 0x5000, &other);
            put_qword(
                &machine.bus,
                PT_A + ((CODE + 0x1000) >> 12) * 8,
                (ALT + 0x5000) | P | RW,
            );
            machine.state.rip = start;
            machine.state.activity = Some(CpuActivity::Running);
        };
        let outcome = Case::new(format!("crossing remap {split}"), 9, &prepare)
            .program(&program)
            .between(&between)
            .calls(2)
            .check();
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_generated(&outcome, "crossing remap");
    }
}

/// An instruction crossing into the next code page, run in space A, then (after MOV CR3 to space
/// B, which maps the first page to the same frame and the second one to another frame with other
/// bytes) at the same RIP: no page-table write tells the engine about the second translation, the
/// block of the crossing instruction must walk it again.
#[test]
fn a_crossing_instruction_in_two_spaces_uses_the_second_page_of_each() {
    for split in 2..10u64 {
        let start = CODE + 0x1000 - 3 - split;
        let mut asm = Asm::new(start);
        asm.op(&[], 8, &[0x01], RAX, Rm::R(RDX), &[]);
        asm.mov_imm(RCX, 0x0102_0304_0506_0708);
        asm.op(&[], 8, &[0x01], RCX, Rm::R(RDX), &[]);
        asm.hlt();
        let program = asm.bytes.clone();
        let mut other = program[(0x1000 - (start - CODE)) as usize..].to_vec();
        other[0] ^= 0x5A;
        let prepare = |machine: &mut Machine| {
            machine.code(start, &program);
            machine.state.rip = start;
            put(&machine.bus, ALT + 0x5000, &other);
            put_qword(
                &machine.bus,
                PT_B + ((CODE + 0x1000) >> 12) * 8,
                (ALT + 0x5000) | P | RW,
            );
        };
        let between = |machine: &mut Machine, _call: usize| {
            machine.cr3 = PML4_B;
            machine.state.cr3 = Some(PML4_B);
            machine.state.rip = start;
            machine.state.activity = Some(CpuActivity::Running);
        };
        let outcome = Case::new(format!("crossing in two spaces {split}"), 10, &prepare)
            .program(&program)
            .between(&between)
            .calls(2)
            .check();
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_generated(&outcome, "crossing in two spaces");
    }
}

// ---- S7-32 slice R (ISSUE-709): CR0.WP = 0 -------------------------------------------------------
//
// SDM 325462-093US Vol. 3A §2.5 (CR0.WP), §5.6.1 (a supervisor write to a read-only page is allowed
// while WP = 0), §5.10.2.2 (a TLB entry holds the AND of the R/W flags: a new WP applies to the
// next access), §11.1.3 (a store into code followed by a jump to it runs the new code). The set
// loop rebuilds its walker snapshot after a retired change of CR0; the engine keys its translation
// contexts by that snapshot, so a WP = 0 context never serves a WP = 1 access.

const CR0_WP: u64 = 1 << 16;
/// The code page the WP tests map read-only (P only): the probe target of the Windows kernel lives
/// in such a page.
const RO_CODE: u64 = CODE + 0x1000;

/// `mov rcx, cr0; mov rax, rcx; btr rax, 16; mov cr0, rax`: CR0 saved in RCX, WP cleared.
const CLEAR_WP: [u8; 15] = [
    0x0F, 0x20, 0xC1, 0x48, 0x89, 0xC8, 0x48, 0x0F, 0xBA, 0xF0, 0x10, 0x0F, 0x22, 0xC0, 0x90,
];
/// `mov cr0, rcx`: CR0 back from RCX.
const RESTORE_WP: [u8; 3] = [0x0F, 0x22, 0xC1];
/// `mov r8, cr0; mov rax, r8; btr rax, 16; mov cr0, rax` (CR0 saved in R8, RCX stays free).
const CLEAR_WP_R8: [u8; 15] = [
    0x41, 0x0F, 0x20, 0xC0, 0x4C, 0x89, 0xC0, 0x48, 0x0F, 0xBA, 0xF0, 0x10, 0x0F, 0x22, 0xC0,
];
/// `mov cr0, r8`.
const RESTORE_WP_R8: [u8; 4] = [0x41, 0x0F, 0x22, 0xC0];

/// The `#PF` a case stopped on in the `HLT` of the handler of `Machine::idt` (no other push after
/// the delivery): the error code and the saved RIP of the frame at RSP, and CR2.
fn delivered_page_fault(outcome: &Outcome) -> (u64, u64, Option<u64>) {
    let rsp = outcome.state.gpr[Register::Rsp as usize];
    (
        get_qword(&outcome.turbo.bus, rsp),
        get_qword(&outcome.turbo.bus, rsp + 8),
        outcome.state.cr2,
    )
}

fn read_only_code_page(machine: &mut Machine) {
    put_qword(&machine.bus, PT_A + (RO_CODE >> 12) * 8, RO_CODE | P);
}

/// `call target` at the current position.
fn call_to(asm: &mut Asm, target: u64) {
    let rel = target.wrapping_sub(asm.pc() + 5) as u32;
    asm.raw(&[0xE8]);
    asm.raw(&rel.to_le_bytes());
}

/// `ntkrnlmp` + `0xc185d8`…`+0xc18635` (the ISSUE-709 window: save CR0, clear WP, jump to the
/// restore, read CR0 back, restore it) byte for byte, except its four CR8 instructions (`mov rdx,
/// cr8`, `mov cr8, rax` twice: IRQL 15 and back), which are 4-byte NOPs here: the engine tests run
/// without the CR8 member and its TPR link (the od-isa test runs them).
fn windows_wp_window_without_cr8() -> Vec<u8> {
    let mut bytes = vec![
        0x44, 0x0f, 0x20, 0xc2, 0x88, 0x94, 0x24, 0x48, 0x01, 0x00, 0x00, 0xb8, 0x0f, 0x00, 0x00,
        0x00, 0x44, 0x0f, 0x22, 0xc0, 0x0f, 0x20, 0xc1, 0x48, 0x89, 0x8c, 0x24, 0x38, 0x01, 0x00,
        0x00, 0x48, 0x8b, 0xc1, 0x48, 0x0f, 0xba, 0xf0, 0x10, 0x0f, 0x22, 0xc0, 0xeb, 0x1f, 0x48,
        0x8b, 0xbc, 0x24, 0x30, 0x01, 0x00, 0x00, 0x0f, 0xba, 0xaf, 0xdc, 0x09, 0x00, 0x00, 0x16,
        0x48, 0x8b, 0x8c, 0x24, 0x38, 0x01, 0x00, 0x00, 0x8a, 0x94, 0x24, 0x48, 0x01, 0x00, 0x00,
        0x0f, 0x20, 0xc0, 0x48, 0x3b, 0xc8, 0x74, 0x03, 0x0f, 0x22, 0xc1, 0x0f, 0xb6, 0xc2, 0x44,
        0x0f, 0x22, 0xc0,
    ];
    for at in [0x00, 0x10, 0x59] {
        assert_eq!(bytes[at], 0x44, "a CR8 instruction at {at:#x}");
        bytes[at..at + 4].copy_from_slice(&[0x0F, 0x1F, 0x40, 0x00]);
    }
    bytes
}

#[test]
fn s7_32_slice_r_the_windows_wp_window_matches_the_general_step() {
    let mut program = windows_wp_window_without_cr8();
    program.push(0xF4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.idt();
    };
    let outcome = Case::new("windows wp window", 41, &prepare)
        .program(&program)
        .check();
    assert_eq!(outcome.report.exit, "Run(Halted)");
    assert_eq!(outcome.state.cr0, Some(CR0), "CR0 restored");
    assert_eq!(outcome.report.delivered, (0, 0, 0));
}

/// Translated work, WP cleared, a store into the read-only page (generated code fills the write TLB
/// of the WP = 0 context), WP restored, then a store into the same page by `last` (`#PF` with the
/// error code of a supervisor write, through gate 14 to `HLT`).
fn wp_store_program(last: &[u8]) -> Vec<u8> {
    let mut asm = Asm::new(CODE);
    for reg in [RSI, R10] {
        asm.raw(&filler(reg));
    }
    asm.raw(&CLEAR_WP);
    asm.mov_imm(RDI, READ_ONLY + 0x18);
    asm.raw(&[0x48, 0x89, 0x07]); // mov [rdi], rax
    asm.raw(&filler(R11));
    asm.raw(&RESTORE_WP);
    asm.raw(&filler(R12));
    asm.raw(last);
    asm.hlt();
    asm.bytes
}

#[test]
fn s7_32_slice_r_a_store_into_a_read_only_page_follows_wp_in_generated_code_and_the_general_step() {
    // (a) `mov [rdi], rcx`: generated code after the switch to the WP = 1 context. (b) `mov
    // gs:[disp32], rcx` onto the same address: a form without a template (FS/GS operands, S7-32
    // W3), so the general step does it.
    let gs_disp = (READ_ONLY + 0x18 - GS_BASE) as u32;
    let mut gs_store = vec![0x65, 0x48, 0x89, 0x0C, 0x25];
    gs_store.extend_from_slice(&gs_disp.to_le_bytes());
    for (name, last) in [
        ("generated store", vec![0x48, 0x89, 0x0F]),
        ("general-step store", gs_store),
    ] {
        let program = wp_store_program(&last);
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.idt();
        };
        let outcome = Case::new(format!("wp store: {name}"), 43, &prepare)
            .program(&program)
            .check();
        assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
        assert_eq!(
            outcome.report.delivered,
            (1, 1, 0),
            "{name}: the #PF after the restore"
        );
        assert_eq!(outcome.state.cr0, Some(CR0), "{name}");
        assert!(outcome.stats.retired > 0, "{name}: {:?}", outcome.stats);
        assert!(
            outcome.stats.slot_switches >= 2,
            "{name}: the WP = 0 context and back: {:?}",
            outcome.stats
        );
        // The store under WP = 0 landed in the read-only frame (ALT + 0x9000).
        let mut machine = Machine::new(43);
        prepare(&mut machine);
        let mut engine = Engine::take(&machine);
        let report = run_turbo(&mut machine, engine.get(), 100_000);
        assert_eq!(format!("{:?}", report.exit), "Run(Halted)");
        assert_eq!(
            get_qword(&machine.bus, ALT + 0x9018),
            CR0 & !CR0_WP,
            "{name}"
        );
    }
}

#[test]
fn s7_32_slice_r_a_quantum_split_inside_the_wp_window_changes_nothing() {
    // The same programs in calls of k instructions, one engine across the calls (contexts, TLBs,
    // blocks and remembered decodes live on): every boundary inside the window.
    let program = wp_store_program(&[0x48, 0x89, 0x0F]);
    let mut window = windows_wp_window_without_cr8();
    window.push(0xF4);
    for (name, code) in [("wp store", &program), ("windows window", &window)] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, code);
            machine.idt();
        };
        for budget in [1, 2, 3, 5, 8] {
            let outcome = Case::new(format!("{name}, budget {budget}"), 47, &prepare)
                .program(code)
                .budget(budget)
                .calls(80)
                .between(&|_, _| {})
                .check();
            // The calls after the HLT find the CPU halted (`Rejected(NotRunning)`).
            assert_eq!(
                outcome.state.activity,
                Some(CpuActivity::Halted),
                "{name} {budget}: {}",
                outcome.report.exit
            );
            assert_eq!(outcome.state.cr0, Some(CR0), "{name} {budget}: WP restored");
            if name == "wp store" {
                // The store under WP = 0 landed; the `#PF` is the one of the store after the
                // restore (`mov [rdi], rcx`, just before the final `hlt`).
                assert_eq!(
                    get_qword(&outcome.turbo.bus, ALT + 0x9018),
                    CR0 & !CR0_WP,
                    "{budget}"
                );
                let last = CODE + code.len() as u64 - 4;
                assert_eq!(
                    delivered_page_fault(&outcome),
                    (3, last, Some(READ_ONLY + 0x18)),
                    "{budget}"
                );
            }
        }
    }
}

/// The probe of the Windows kernel (`ntkrnlmp` + `0xc17394`): clear WP, write `ret` into the second
/// byte of a function in read-only code, call it, put the byte back, restore WP; here the target
/// is called three times before (translated), and once after the restore.
fn smc_probe_program(target_bytes_at_patch: u64, patch: &[u8], restore: &[u8]) -> Vec<u8> {
    let mut asm = Asm::new(CODE);
    for _ in 0..3 {
        call_to(&mut asm, RO_CODE);
    }
    asm.raw(&[0x49, 0x89, 0xC4]); // mov r12, rax
    asm.raw(&CLEAR_WP);
    asm.mov_imm(RSI, target_bytes_at_patch);
    asm.raw(patch);
    call_to(&mut asm, RO_CODE);
    asm.raw(&[0x49, 0x89, 0xC5]); // mov r13, rax
    asm.raw(restore);
    asm.raw(&RESTORE_WP);
    call_to(&mut asm, RO_CODE);
    asm.raw(&[0x49, 0x89, 0xC6]); // mov r14, rax
    asm.hlt();
    asm.bytes
}

#[test]
fn s7_32_slice_r_the_wp_smc_probe_runs_the_patched_code_and_matches_the_general_step() {
    // The target is the kernel's `xor eax, eax; inc eax; ret`; `ret` over `inc` makes it 0.
    let program = smc_probe_program(RO_CODE + 2, &[0xC6, 0x06, 0xC3], &[0xC6, 0x06, 0xFF]);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.code(RO_CODE, &[0x33, 0xC0, 0xFF, 0xC0, 0xC3]);
        read_only_code_page(machine);
        machine.idt();
    };
    let outcome = Case::new("wp smc probe", 53, &prepare)
        .program(&program)
        .check();
    assert_eq!(outcome.report.exit, "Run(Halted)");
    assert_eq!(
        outcome.report.delivered,
        (0, 0, 0),
        "no fault in the window"
    );
    let gpr = |reg: u8| outcome.state.gpr[usize::from(reg)];
    assert_eq!(
        (gpr(12), gpr(13), gpr(14)),
        (1, 0, 1),
        "before, patched, after"
    );
    assert!(outcome.stats.retired > 0, "{:?}", outcome.stats);
    // In calls of k instructions too.
    for budget in [1, 2, 3, 7] {
        let outcome = Case::new(format!("wp smc probe, budget {budget}"), 53, &prepare)
            .program(&program)
            .budget(budget)
            .calls(120)
            .between(&|_, _| {})
            .check();
        assert_eq!(
            outcome.state.activity,
            Some(CpuActivity::Halted),
            "{budget}"
        );
        let gpr = |reg: u8| outcome.state.gpr[usize::from(reg)];
        assert_eq!((gpr(12), gpr(13), gpr(14)), (1, 0, 1), "{budget}");
    }
}

#[test]
fn s7_32_slice_r_a_patched_slow_decode_is_not_reused_by_the_general_step() {
    // The target `mov eax, gs:[disp32]; ret` starts with a form without a template: the engine
    // keeps its decode (`slow_insns`) and hands it to the general step (`take_slow_decode`). The
    // probe moves the displacement by 8 under WP = 0; the general step must run the new bytes.
    const DISP: u32 = 0x100;
    let mut target = vec![0x65, 0x8B, 0x04, 0x25];
    target.extend_from_slice(&DISP.to_le_bytes());
    target.push(0xC3);
    let mut patch = vec![0xC7, 0x06]; // mov dword [rsi], imm32
    patch.extend_from_slice(&(DISP + 8).to_le_bytes());
    let mut restore = vec![0xC7, 0x06];
    restore.extend_from_slice(&DISP.to_le_bytes());
    let program = smc_probe_program(RO_CODE + 4, &patch, &restore);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.code(RO_CODE, &target);
        read_only_code_page(machine);
        machine.idt();
    };
    let mut reference = Machine::new(59);
    let mut turbo = Machine::new(59);
    prepare(&mut reference);
    prepare(&mut turbo);
    let mut engine = Engine::take(&turbo);
    // Two calls of the target (call, mov, ret each): the decode is remembered.
    let left = run_reference(&mut reference, 6);
    let right = run_turbo(&mut turbo, engine.get(), 6);
    if let Some(difference) = difference(&reference, &turbo, &view(&left), &view(&right)) {
        panic!("before the patch: {difference}");
    }
    carry(&mut reference, &left);
    carry(&mut turbo, &right);
    assert!(
        engine
            .get()
            .slow_insns
            .keys()
            .any(|&(rip, _)| rip == RO_CODE),
        "the decode of `65 8b 04 25 …` at the target is remembered before the patch"
    );
    // Up to and including the patch: the third call (call, mov, ret), `mov r12, rax`, the five of
    // `CLEAR_WP`, `mov rsi`, the store into the code. The run's journal drain drops the page's
    // blocks and the remembered decode with them.
    let left = run_reference(&mut reference, 11);
    let right = run_turbo(&mut turbo, engine.get(), 11);
    if let Some(difference) = difference(&reference, &turbo, &view(&left), &view(&right)) {
        panic!("at the patch: {difference}");
    }
    carry(&mut reference, &left);
    carry(&mut turbo, &right);
    assert_eq!(
        get_qword(&turbo.bus, RO_CODE) >> 32 & 0xffff_ffff,
        u64::from(DISP + 8),
        "the patch is in memory"
    );
    // The call into the patched target and its first instruction: the next run drains the
    // journal, drops the page's blocks and compiles the target anew; the decode it remembers (and
    // the general step ran) is that of the new bytes. (A stale entry cannot outlive this: the
    // recompile replaces it, which is why keeping it in `invalidate_code_page` is not observable.)
    let left = run_reference(&mut reference, 2);
    let right = run_turbo(&mut turbo, engine.get(), 2);
    if let Some(difference) = difference(&reference, &turbo, &view(&left), &view(&right)) {
        panic!("in the patched target: {difference}");
    }
    carry(&mut reference, &left);
    carry(&mut turbo, &right);
    let mut patched = target.clone();
    patched[4..8].copy_from_slice(&(DISP + 8).to_le_bytes());
    let expected = od_isa::long_decode::decode(
        &mut Bytes {
            at: RO_CODE,
            bytes: &patched,
        },
        RO_CODE,
        context(),
    )
    .unwrap();
    let remembered: Vec<_> = engine
        .get()
        .slow_insns
        .iter()
        .filter(|&(&(rip, _), _)| rip == RO_CODE)
        .map(|(_, instruction)| *instruction)
        .collect();
    assert_eq!(remembered, [expected], "the decode of the new bytes");
    let left = run_reference(&mut reference, 100_000);
    let right = run_turbo(&mut turbo, engine.get(), 100_000);
    if let Some(difference) = difference(&reference, &turbo, &view(&left), &view(&right)) {
        panic!("after the patch: {difference}");
    }
    assert_eq!(format!("{:?}", right.exit), "Run(Halted)");
    let gpr = |reg: u8| turbo.state.gpr[usize::from(reg)];
    let qword = |address: u64| get_qword(&turbo.bus, address) as u32 as u64;
    assert_eq!(gpr(12), qword(GS_BASE + u64::from(DISP)));
    assert_eq!(
        gpr(13),
        qword(GS_BASE + u64::from(DISP) + 8),
        "the patched bytes ran"
    );
    assert_eq!(gpr(14), gpr(12), "the restored bytes ran");
    assert_ne!(gpr(12), gpr(13), "the seed gives two different dwords");
}

#[test]
fn s7_32_slice_r_rep_stos_into_a_read_only_page_follows_wp() {
    let mut asm = Asm::new(CODE);
    asm.raw(&CLEAR_WP_R8);
    asm.mov_imm(RDI, READ_ONLY);
    asm.mov_imm32(RCX, 64);
    asm.mov_imm32(RAX, 0x77);
    asm.raw(&[0xF3, 0xAA]); // rep stosb
    asm.raw(&RESTORE_WP_R8);
    asm.mov_imm(RDI, READ_ONLY + 0x100);
    asm.mov_imm32(RCX, 8);
    asm.raw(&[0xF3, 0xAA]);
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.idt();
    };
    let outcome = Case::new("wp rep stos", 61, &prepare)
        .program(&program)
        .check();
    assert_eq!(outcome.report.exit, "Run(Halted)");
    assert_eq!(
        outcome.report.delivered,
        (1, 1, 0),
        "the #PF of the second string"
    );
    let mut machine = Machine::new(61);
    prepare(&mut machine);
    let mut engine = Engine::take(&machine);
    run_turbo(&mut machine, engine.get(), 100_000);
    assert_eq!(
        get_qword(&machine.bus, ALT + 0x9000 + 56),
        0x7777_7777_7777_7777
    );
}

#[test]
fn s7_32_slice_r_the_patchguard_window_matches_the_general_step() {
    // The window of the PatchGuard checks (`ntkrnlmp` + `0x50b1d9`…`+0x50b476`, shortened): WP
    // cleared; a PTE written (the read-only page becomes writable) and the TLB flushed by toggling
    // CR4.PGE; the PTE put back and flushed again; 16 bytes copied into the read-only page; `ret`
    // written into read-only code; WP restored; then a store into the page is a `#PF`.
    let pte_slot = PT_WINDOW + (READ_ONLY >> 12) * 8;
    let toggle_pge = [
        0x0F, 0x20, 0xE2, // mov rdx, cr4
        0x48, 0x89, 0xD0, // mov rax, rdx
        0x48, 0x0D, 0x80, 0x00, 0x00, 0x00, // or rax, 0x80
        0x0F, 0x22, 0xE0, // mov cr4, rax
        0x0F, 0x22, 0xE2, // mov cr4, rdx
    ];
    let mut asm = Asm::new(CODE);
    asm.raw(&CLEAR_WP_R8);
    asm.mov_imm(RSI, pte_slot);
    asm.mov_imm(RAX, (ALT + 0x9000) | P | RW | NX);
    asm.raw(&[0x48, 0x89, 0x06]); // mov [rsi], rax
    asm.raw(&toggle_pge);
    asm.mov_imm(RAX, (ALT + 0x9000) | P | NX);
    asm.raw(&[0x48, 0x89, 0x06]);
    asm.raw(&toggle_pge);
    asm.mov_imm(RDI, READ_ONLY + 0x40);
    asm.mov_imm(RAX, 0x1111_2222_3333_4444);
    asm.mov_imm(RDX, 0x5555_6666_7777_8888);
    asm.raw(&[0x48, 0x89, 0x07]); // mov [rdi], rax
    asm.raw(&[0x48, 0x89, 0x57, 0x08]); // mov [rdi + 8], rdx
    asm.mov_imm(RSI, RO_CODE + 0x10);
    asm.raw(&[0xC6, 0x06, 0xC3]); // mov byte [rsi], 0xc3
    asm.raw(&RESTORE_WP_R8);
    let last_store = asm.pc();
    asm.raw(&[0x48, 0x89, 0x07]); // mov [rdi], rax: #PF
    asm.hlt();
    let program = asm.bytes;
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        read_only_code_page(machine);
        machine.idt();
    };
    let outcome = Case::new("patchguard window", 67, &prepare)
        .program(&program)
        .check();
    assert_eq!(outcome.report.exit, "Run(Halted)");
    assert_eq!(outcome.report.delivered, (1, 1, 0));
    assert_eq!(
        delivered_page_fault(&outcome),
        (3, last_store, Some(READ_ONLY + 0x40)),
        "the #PF is the store after the window, not a store inside it"
    );
    assert_eq!(outcome.state.cr0, Some(CR0), "WP restored");
    assert_eq!(outcome.state.cr4, Some(CR4), "PGE toggled back");
    let ram = &outcome.turbo.bus;
    assert_eq!(get_qword(ram, ALT + 0x9040), 0x1111_2222_3333_4444);
    assert_eq!(get_qword(ram, ALT + 0x9048), 0x5555_6666_7777_8888);
    assert_eq!(
        get_qword(ram, RO_CODE + 0x10) & 0xFF,
        0xC3,
        "ret written into code"
    );
    assert_eq!(
        get_qword(ram, PT_A + (READ_ONLY >> 12) * 8) & !0x60,
        (ALT + 0x9000) | P | NX,
        "the PTE is put back (`pte_slot` is its linear window; A/D set by the walk)"
    );
    assert!(outcome.stats.retired > 0, "{:?}", outcome.stats);
}

#[test]
fn s7_32_slice_r_a_pte_changed_between_two_wp_windows_is_seen_by_the_second() {
    // Window 1 fills the write TLB of the WP = 0 context for the read-only page; with WP = 1 the
    // program moves the page onto another frame (a store into the leaf table through its window)
    // or removes it; window 2 writes the page again: the entry of the inactive WP = 0 context must
    // have gone with the table write.
    let pte_slot = PT_WINDOW + (READ_ONLY >> 12) * 8;
    for (name, new_pte) in [("moved", (ALT + 0xA000) | P | NX), ("removed", 0)] {
        let mut asm = Asm::new(CODE);
        asm.raw(&CLEAR_WP_R8);
        asm.mov_imm(RDI, READ_ONLY + 0x18);
        asm.raw(&[0x48, 0x89, 0x07]); // mov [rdi], rax
        asm.raw(&RESTORE_WP_R8);
        asm.mov_imm(RSI, pte_slot);
        asm.mov_imm(RAX, new_pte);
        asm.raw(&[0x48, 0x89, 0x06]); // mov [rsi], rax
        asm.raw(&CLEAR_WP_R8);
        asm.mov_imm(RCX, 0xABCD_EF01_2345_6789);
        let window_2_store = asm.pc();
        asm.raw(&[0x48, 0x89, 0x0F]); // mov [rdi], rcx
        asm.raw(&RESTORE_WP_R8);
        asm.hlt();
        let program = asm.bytes;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.idt();
        };
        let outcome = Case::new(format!("pte between windows: {name}"), 71, &prepare)
            .program(&program)
            .check();
        assert_eq!(outcome.report.exit, "Run(Halted)", "{name}");
        let ram = &outcome.turbo.bus;
        assert_eq!(
            get_qword(ram, ALT + 0x9018),
            CR0 & !CR0_WP,
            "{name}: the store of window 1 landed"
        );
        if new_pte == 0 {
            // The store of window 2 (not present: error code W) stops inside window 2.
            assert_eq!(outcome.report.delivered, (1, 1, 0), "{name}");
            assert_eq!(
                delivered_page_fault(&outcome),
                (2, window_2_store, Some(READ_ONLY + 0x18)),
                "{name}: the store of window 2"
            );
            assert_eq!(outcome.state.cr0, Some(CR0 & !CR0_WP), "{name}");
        } else {
            assert_eq!(outcome.report.delivered, (0, 0, 0), "{name}");
            assert_eq!(get_qword(ram, ALT + 0xA018), 0xABCD_EF01_2345_6789);
            assert_eq!(outcome.state.cr0, Some(CR0), "{name}");
        }
    }
}

#[test]
fn s7_32_slice_r_the_tlb_view_of_the_general_step_compares_the_whole_snapshot() {
    // A WP = 0 run leaves the active context of the engine with a write entry for the read-only
    // page; the view serves it to an adapter of the same snapshot only.
    let mut asm = Asm::new(CODE);
    asm.raw(&CLEAR_WP_R8);
    asm.mov_imm(RDI, READ_ONLY + 0x18);
    asm.raw(&[0x48, 0x89, 0x07]); // mov [rdi], rax
    asm.raw(&filler(RSI));
    asm.hlt();
    let program = asm.bytes;
    let mut machine = Machine::new(73);
    machine.code(CODE, &program);
    machine.idt();
    let mut engine = Engine::take(&machine);
    let report = run_turbo(&mut machine, engine.get(), 100_000);
    assert_eq!(format!("{:?}", report.exit), "Run(Halted)");
    let wp0 = crate::Long64ProbeConfig::new(CR0 & !CR0_WP, PML4_A, CR4, EFER).unwrap();
    let wp1 = crate::Long64ProbeConfig::new(CR0, PML4_A, CR4, EFER).unwrap();
    let view = engine.get().tlbs();
    assert!(
        super::view_host(view, &wp0, PrivilegeLevel::Ring0, true, READ_ONLY + 0x18, 8).is_some(),
        "the WP = 0 context holds the write entry"
    );
    assert!(
        super::view_host(view, &wp1, PrivilegeLevel::Ring0, true, READ_ONLY + 0x18, 8).is_none(),
        "an adapter with WP = 1 is not served it"
    );
}

// ---- ADR-0023 slice C5a: the engine at CPL3 -----------------------------------------------------

/// The CPL3 selectors and caches of [`Machine::user`] (CS `0x33`, SS/DS/ES `0x2b`).
fn ring3(state: &mut LongModeState) {
    state.cs_selector = Some(0x33);
    state.cs_cache = Some(CodeSegmentDescriptorCache {
        base: 0,
        limit: u32::MAX,
        access: 0xFB,
        flags: 2,
    });
    state.ss_selector = Some(0x2b);
    state.ss_cache = Some(StackSegmentDescriptorCache {
        base: 0,
        limit: u32::MAX,
        access: 0xF3,
        flags: 0,
    });
    state.ds_selector = 0x2b;
    state.es_selector = 0x2b;
}

/// The CPL0 selectors and caches of [`Machine::new`] (a CPL0 phase on a CPL3 machine).
fn ring0(state: &mut LongModeState) {
    state.cs_selector = Some(0x08);
    state.cs_cache = Some(CodeSegmentDescriptorCache {
        base: 0,
        limit: u32::MAX,
        access: 0x9B,
        flags: 2,
    });
    state.ss_selector = Some(0x10);
    state.ss_cache = Some(StackSegmentDescriptorCache {
        base: 0,
        limit: u32::MAX,
        access: 0x93,
        flags: 0,
    });
    state.ds_selector = 0x10;
    state.es_selector = 0x10;
}

/// Back to CPL3 at `rip` after a call that ended in the handler: the user stack, running.
fn resume_user(machine: &mut Machine, rip: u64) {
    ring3(&mut machine.state);
    machine.state.rip = rip;
    machine.state.gpr[Register::Rsp as usize] = STACK_TOP;
    machine.state.rflags = 2 | IF;
    machine.state.activity = Some(CpuActivity::Running);
}

// The CPL3 tests (ADR-0023 slices C5a and C5b): a child module, so that it uses the machine, the
// cases and the templates above as they are.
#[path = "tests_cpl3.rs"]
mod cpl3;

// The CR8 tests (S7-32 J1c): a child module, as the CPL3 tests.
#[path = "tests_cr8.rs"]
mod cr8;

#[path = "tests_smp.rs"]
mod smp;

#[path = "tests_long_blocks.rs"]
mod long_blocks;

// The fast paths of branch `perf-exp` (chaining, the first-way probe, shifts by CL, the write TLB
// index, upper table shadows, the device translation cache): a child module, as the CPL3 tests.
#[path = "tests_fast_paths.rs"]
mod fast_paths;

// The pinned guest registers of generated code (`jit::PIN`): a child module, as the CPL3 tests.
#[path = "tests_pinned.rs"]
mod pinned;

// Quiet device accesses, STI without leaving the run, the direct-mapped table watch memo and the
// cached pin words (REG-PIN stage 3): a child module, as the CPL3 tests.
#[path = "tests_quiet_sti.rs"]
mod quiet_sti;

// The templates of REG-PIN stage 4 (scalar accesses across a page, control register reads,
// POPCNT, shifts): a child module, as the CPL3 tests.
#[path = "tests_stage4.rs"]
mod stage4;

/// An existing writable alias must be revoked when its physical frame becomes a page table.
#[test]
fn new_table_revokes_existing_writable_alias() {
    let alias_pte = DATA + (DATA >> 12) * 8;
    let old = ALT + 0x1000;
    let new = ALT + 0x2000;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(RSI, alias_pte);
    asm.mov_imm(RDX, old | P | RW);
    asm.op(&[], 8, &[0x89], RDX, Rm::M(RSI, 0), &[]);
    asm.mov_imm(RDI, BIG + DATA);
    asm.op(&[], 8, &[0x8B], RAX, Rm::M(RDI, 0), &[]);
    asm.mov_imm(RDX, new | P | RW);
    asm.op(&[], 8, &[0x89], RDX, Rm::M(RSI, 0), &[]);
    asm.op(&[], 8, &[0x8B], RCX, Rm::M(RDI, 0), &[]);
    asm.hlt();
    let outcome = scenario("new table revokes writable alias", &asm.bytes, &|machine| {
        put_qword(&machine.bus, PT_A + (DATA >> 12) * 8, PT_B | P | RW);
        put_qword(&machine.bus, PD_A + 8, PT_B | P | RW);
        put_qword(&machine.bus, PT_B + (DATA >> 12) * 8, old | P | RW);
        put_qword(&machine.bus, old, 0x1111);
        put_qword(&machine.bus, new, 0x2222);
    });
    assert_eq!(outcome.state.gpr[RAX as usize], 0x1111);
    assert_eq!(outcome.state.gpr[RCX as usize], 0x2222);
}

/// Two colliding blocks alternate through the generated dispatch stub. DMA must invalidate
/// the second way, and a third colliding block must evict and later recompile safely.
#[test]
fn two_way_lookup_dispatch_eviction_and_dma() {
    let addresses = [CODE, CODE + 0x2002, CODE + 0x4004];
    let hash = |rip: u64| (rip ^ (rip >> 12)) as usize & (super::LOOKUP_SIZE - 1);
    assert_eq!(hash(addresses[0]), hash(addresses[1]));
    assert_eq!(hash(addresses[0]), hash(addresses[2]));
    let block = |address: u64, target: u64, increment: u8| {
        let mut bytes = vec![0x83, 0xc0, increment, 0xe9]; // add eax, imm8; jmp rel32
        bytes.extend_from_slice(&((target as i64 - (address + 8) as i64) as i32).to_le_bytes());
        bytes
    };
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let mut machine = Machine::new(73);
        for (i, &address) in addresses.iter().enumerate() {
            machine.code(
                address,
                &block(address, addresses[1 - (i % 2)], (i + 1) as u8),
            );
        }
        let mut engine = Engine::fresh(&machine, order);
        machine.state.gpr[RAX as usize] = 0;
        run_turbo(&mut machine, engine.get(), 40);
        assert_eq!(machine.state.gpr[RAX as usize], 30);
        assert_eq!(engine.get().stats.lookups, 2);
        assert_eq!(engine.get().lookup_index(addresses[1]).unwrap() % 2, 1);

        put(
            &machine.bus,
            addresses[1],
            &block(addresses[1], addresses[0], 5),
        );
        machine.state.rip = addresses[1];
        machine.state.gpr[RAX as usize] = 0;
        run_turbo(&mut machine, engine.get(), 4);
        assert_eq!(machine.state.gpr[RAX as usize], 6);

        machine.state.rip = addresses[2];
        machine.state.gpr[RAX as usize] = 0;
        run_turbo(&mut machine, engine.get(), 2);
        assert_eq!(machine.state.gpr[RAX as usize], 3);
        assert!(engine.get().lookup_index(addresses[2]).is_some());
        assert!(engine.get().lookup_index(addresses[0]).is_none());
        assert!(engine.get().lookup_index(addresses[1]).is_some());
        machine.state.rip = addresses[0];
        machine.state.gpr[RAX as usize] = 0;
        run_turbo(&mut machine, engine.get(), 4);
        assert_eq!(machine.state.gpr[RAX as usize], 6);
    }
}

/// A resident second way follows both a leaf remap and a different CR3 context.
#[test]
fn two_way_lookup_leaf_remap_and_cr3() {
    let a = CODE;
    let b = CODE + 0x2002;
    let inst = |value: u8| [0xb8, value, 0, 0, 0, 0xf4]; // mov eax, imm32; hlt
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let mut machine = Machine::new(74);
        machine.code(a, &inst(1));
        machine.code(b, &inst(2));
        put(&machine.bus, ALT + (b & 0xfff), &inst(7));
        put(&machine.bus, ALT + 0x1000 + (b & 0xfff), &inst(9));
        put_qword(&machine.bus, PT_B + (b >> 12) * 8, (ALT + 0x1000) | P | RW);
        let mut engine = Engine::fresh(&machine, order);
        for (rip, expected) in [(a, 1), (b, 2)] {
            machine.state.rip = rip;
            machine.state.activity = Some(CpuActivity::Running);
            run_turbo(&mut machine, engine.get(), 2);
            assert_eq!(machine.state.gpr[RAX as usize], expected);
        }
        assert_eq!(engine.get().lookup_index(b).unwrap() % 2, 1);
        put_qword(&machine.bus, PT_A + (b >> 12) * 8, ALT | P | RW);
        machine.state.rip = b;
        machine.state.activity = Some(CpuActivity::Running);
        run_turbo(&mut machine, engine.get(), 2);
        assert_eq!(machine.state.gpr[RAX as usize], 7);
        machine.cr3 = PML4_B;
        machine.state.cr3 = Some(PML4_B);
        machine.state.rip = b;
        machine.state.activity = Some(CpuActivity::Running);
        run_turbo(&mut machine, engine.get(), 2);
        assert_eq!(machine.state.gpr[RAX as usize], 9);
        machine.cr3 = PML4_A;
        machine.state.cr3 = Some(PML4_A);
        machine.state.rip = b;
        machine.state.activity = Some(CpuActivity::Running);
        run_turbo(&mut machine, engine.get(), 2);
        assert_eq!(machine.state.gpr[RAX as usize], 7);
    }
}

#[test]
fn j2d_segment_loads_use_live_base_in_generated_code() {
    let cases: &[(&str, &[u8], bool)] = &[
        ("gs byte", &[0x65, 0x8a, 0x1c, 0x25, 0, 0, 0, 0], true),
        ("fs byte", &[0x64, 0x8a, 0x1c, 0x25, 0, 0, 0, 0], true),
        ("gs exact", &[0x65, 0x48, 0x8b, 0x00], true),
        ("fs exact", &[0x64, 0x48, 0x8b, 0x00], true),
        ("gs qword", &[0x65, 0x48, 0x8b, 0x02], false),
        ("fs qword", &[0x64, 0x48, 0x8b, 0x02], false),
        ("gs dword", &[0x65, 0x8b, 0x02], false),
        ("fs dword", &[0x64, 0x8b, 0x02], false),
    ];
    for &(name, code, user_allowed) in cases {
        for user in [false, true] {
            if user && !user_allowed {
                continue;
            }
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, code);
                machine.state.fs_base = GS_BASE;
                machine.state.gs_base = GS_BASE;
                machine.state.gpr[Register::Rax as usize] = 0;
                machine.state.gpr[Register::Rdx as usize] = 0;
            };
            let between = |machine: &mut Machine, call: usize| {
                machine.state.rip = CODE;
                machine.state.fs_base = GS_BASE + (call as u64 % 2) * 0x1000;
                machine.state.gs_base = GS_BASE + (call as u64 % 2) * 0x1000;
                machine.state.gpr[Register::Rax as usize] = 0;
            };
            let case = Case::new(format!("{name}, user={user}"), 7, &prepare)
                .program(code)
                .budget(1)
                .calls(4)
                .between(&between)
                .fresh();
            let out = if user {
                case.user().check()
            } else {
                case.check()
            };
            assert_eq!(out.retired, 4, "{name} {user}");
            assert_eq!(out.state.rip, CODE + code.len() as u64, "{name} {user}");
            for base in [GS_BASE, GS_BASE + 0x1000] {
                let entry = get_qword(&out.turbo.bus, PT_A + (base >> 12) * 8);
                assert_eq!(entry & 0x60, 0x20, "{name} {user}: A/D at {base:#x}");
            }
            assert_eq!(out.stats.retired, 4, "{name} {user}: {:?}", out.stats);
            assert_eq!(out.stats.general_steps, 0, "{name} {user}: {:?}", out.stats);
            assert_eq!(
                out.stats.compiled_blocks, 1,
                "{name} {user}: {:?}",
                out.stats
            );
            if user {
                assert_eq!(out.stats.cpl3_retired, 4, "{name}: {:?}", out.stats);
            }
        }
    }
}

#[test]
fn j2d_segment_load_faults_match_the_general_step() {
    let code = [0x65, 0x48, 0x8b, 0x00]; // mov rax, gs:[rax]
    for user in [false, true] {
        for (name, base) in [
            ("noncanonical", 0x0000_8000_0000_0000),
            ("unmapped", UNMAPPED),
            ("cross-page", READ_ONLY + 0xffc),
            ("cross-page-fault", DATA + DATA_PAGES * 0x1000 - 4),
            ("supervisor", SUPERVISOR),
        ] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, &code);
                machine.state.gs_base = base;
                machine.state.gpr[Register::Rax as usize] = 0;
            };
            let case = Case::new(format!("{name}, user={user}"), 1, &prepare)
                .program(&code)
                .budget(1)
                .calls(1)
                .fresh();
            let out = if user {
                case.user().check()
            } else {
                case.check()
            };
            assert!(
                out.stats.compiled_instructions > 0,
                "{name}: {:?}",
                out.stats
            );
            if name == "noncanonical"
                || name == "unmapped"
                || name == "cross-page-fault"
                || (name == "supervisor" && user)
            {
                assert_eq!(
                    out.state.gpr[Register::Rax as usize],
                    0,
                    "{name}, user={user}"
                );
                if user {
                    assert_eq!(out.report.delivered.0, 1, "{name}");
                    assert_eq!(
                        out.report.delivered.1,
                        u64::from(name != "noncanonical"),
                        "{name}"
                    );
                    assert_eq!(
                        out.report.delivered.2,
                        u64::from(name == "noncanonical"),
                        "{name}"
                    );
                    assert_eq!(out.report.cpl3_retired, 0, "{name}");
                    assert_eq!(
                        get_qword(&out.turbo.bus, out.state.gpr[Register::Rsp as usize] + 8),
                        CODE,
                        "{name}: saved RIP"
                    );
                } else {
                    assert_eq!(out.retired, 0, "{name}");
                }
            }
        }
    }
}

#[test]
fn j2d_alignment_check_keeps_user_load_on_general_path() {
    let code = [0x65, 0x48, 0x8b, 0x00];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.state.gs_base = GS_BASE + 1;
        machine.state.gpr[Register::Rax as usize] = 0;
        machine.state.cr0 = machine.state.cr0.map(|cr0| cr0 | (1 << 18));
        machine.state.rflags |= 1 << 18;
    };
    let out = Case::new("user alignment check", 1, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .user()
        .fresh()
        .check();
    assert_eq!(out.report.delivered.0, 1);
    assert_eq!(out.report.cpl3_retired, 0);
    assert_eq!(out.state.gpr[Register::Rax as usize], 0);
    assert_eq!(
        get_qword(&out.turbo.bus, out.state.gpr[Register::Rsp as usize] + 8),
        CODE
    );
    assert_eq!(out.stats.cpl3_retired, 0);
    assert!(out.stats.general_steps > 0, "{:?}", out.stats);
}

#[test]
fn j2d_one_cached_block_reads_the_current_vcpu_base() {
    let code = [0x65, 0x48, 0x8b, 0x00];
    let mut reference = Machine::new(7);
    let mut turbo = Machine::new(7);
    reference.code(CODE, &code);
    turbo.code(CODE, &code);
    let mut engine = Engine::fresh(&turbo, super::MemoryOrder::Relaxed);
    let mut reference_vcpus = [reference.state.clone(), reference.state.clone()];
    let mut turbo_vcpus = [turbo.state.clone(), turbo.state.clone()];
    for (vcpu, base) in [(0, GS_BASE), (1, GS_BASE + 0x1000), (0, GS_BASE)] {
        reference.state = reference_vcpus[vcpu].clone();
        turbo.state = turbo_vcpus[vcpu].clone();
        for machine in [&mut reference, &mut turbo] {
            machine.state.rip = CODE;
            machine.state.gs_base = base;
            machine.state.gpr[Register::Rax as usize] = 0;
        }
        let left = run_reference(&mut reference, 1);
        let right = run_turbo(&mut turbo, engine.get(), 1);
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None
        );
        carry(&mut reference, &left);
        carry(&mut turbo, &right);
        reference_vcpus[vcpu] = reference.state.clone();
        turbo_vcpus[vcpu] = turbo.state.clone();
    }
    assert_eq!(engine.get().stats.retired, 3);
    assert_eq!(engine.get().stats.general_steps, 0);
    assert_eq!(engine.get().stats.compiled_blocks, 1);
}

#[test]
fn j2d_swapgs_changes_the_base_seen_by_the_cached_load() {
    let code = [
        0x65, 0x48, 0x8b, 0x00, // mov rax, gs:[rax]
        0x49, 0x89, 0xc0, // mov r8, rax
        0x0f, 0x01, 0xf8, // swapgs
        0x31, 0xc0, // xor eax, eax
        0x65, 0x48, 0x8b, 0x00, // mov rax, gs:[rax]
        0xf4,
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.state.gs_base = GS_BASE;
        machine.state.gpr[Register::Rax as usize] = 0;
        machine.syscall(CODE, GS_BASE + 0x1000);
    };
    let out = Case::new("swapgs between gs loads", 7, &prepare)
        .program(&code)
        .fresh()
        .check();
    assert!(out.stats.retired >= 4, "{:?}", out.stats);
    assert_ne!(
        out.state.gpr[Register::Rax as usize],
        out.state.gpr[Register::R8 as usize]
    );
}

/// `mov al, gs:[ebx]` under `67`: the 32-bit sum is truncated before the GS base is added.
/// The generic segmented Mov form runs in generated code at CPL0 and CPL3 alike.
#[test]
fn segmented_address32_mov_runs_in_generated_code() {
    let code = [0x65, 0x67, 0x8a, 0x03]; // mov al, gs:[ebx], truncate before adding gs_base
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.state.gs_base = GS_BASE;
        machine.state.gpr[Register::Rbx as usize] = 0x1_0000_0020;
    };
    for user in [false, true] {
        let case = Case::new(format!("address32 user={user}"), 7, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh();
        let out = if user {
            case.user().check()
        } else {
            case.check()
        };
        assert_eq!(out.retired, 1);
        assert_eq!(out.stats.general_steps, 0, "{:?}", out.stats);
        assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
        assert_eq!(out.stats.cpl3_retired, u64::from(user), "{:?}", out.stats);
    }
}

/// TURBO_AVX: VMOVD/VMOVQ transfers (66/F3 0F 6E/7E, 128-bit): to/from a general
/// register and memory, each committing in the template and matching the general
/// step (the differential `Case` check), with the upper half of a destination XMM
/// (and its YMM upper) cleared by the VEX forms.
#[test]
fn vex_movd_movq_transfers_match_the_general_step() {
    const Q0: u64 = 0x0807_0605_0403_0201;
    const Q1: u64 = 0x1122_3344_5566_7788;
    let prepare_for = |program: Vec<u8>| {
        move |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.sse(29);
            machine.fp_sse_declared = true;
            machine.idt();
            machine.state.gpr[Register::Rax as usize] = 0xDEAD_BEEF_CAFE_F00D;
            machine.state.gpr[Register::Rbx as usize] = DATA;
            machine.state.gpr[Register::Rcx as usize] = 0xAABB_CCDD_1122_3344;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1f80;
            fp.sse.xmm[0][..8].copy_from_slice(&Q0.to_le_bytes());
            fp.sse.xmm[0][8..].copy_from_slice(&0x100f_0e0d_0c0b_0a09u64.to_le_bytes());
            fp.sse.xmm[1][..8].copy_from_slice(&Q1.to_le_bytes());
            fp.sse.xmm[1][8..].copy_from_slice(&0x2233_4455_6677_8899u64.to_le_bytes());
            fp.sse.xmm[2][..4].copy_from_slice(&0xCAFE_BABEu32.to_le_bytes());
            for hi in &mut fp.sse.ymm_hi[..3] {
                *hi = [0xbb; 16];
            }
            put_qword(&machine.bus, DATA, Q0 ^ 0xFFFF_FFFF_FFFF_FFFF);
            put_qword(&machine.bus, DATA + 8, 0x100f_0e0d_0c0b_0a09);
            if program.starts_with(&[0xc4, 0xe1, 0xf8, 0xae, 0x13]) {
                put_qword(&machine.bus, DATA, 0x3f80);
            }
        }
    };
    let cases: Vec<(&str, Vec<u8>)> = vec![
        // VMOVQ rax, xmm1 (66 0F.W1 7E /r, register dest)
        ("vmovq rax,xmm1", vec![0xc4, 0xe1, 0xf9, 0x7e, 0xc8, 0xf4]),
        // VMOVD eax, xmm2 (66 0F.W0 7E /r, register dest, zero-extended)
        ("vmovd eax,xmm2", vec![0xc4, 0xe1, 0x79, 0x7e, 0xd0, 0xf4]),
        // VMOVQ [rbx], xmm0 (66 0F.W1 7E /r, memory dest)
        ("vmovq [rbx],xmm0", vec![0xc4, 0xe1, 0xf9, 0x7e, 0x03, 0xf4]),
        // VMOVD [rbx], xmm0 (66 0F.W0 7E /r, memory dest)
        ("vmovd [rbx],xmm0", vec![0xc4, 0xe1, 0x79, 0x7e, 0x03, 0xf4]),
        // VMOVD xmm0, ecx (66 0F.W0 6E /r, register source)
        ("vmovd xmm0,ecx", vec![0xc4, 0xe1, 0x79, 0x6e, 0xc1, 0xf4]),
        // VMOVQ xmm0, rcx (66 0F.W1 6E /r, register source)
        ("vmovq xmm0,rcx", vec![0xc4, 0xe1, 0xf9, 0x6e, 0xc1, 0xf4]),
        // VMOVD xmm0, [rbx] (66 0F.W0 6E /r, memory source)
        ("vmovd xmm0,[rbx]", vec![0xc4, 0xe1, 0x79, 0x6e, 0x03, 0xf4]),
        // VMOVQ xmm0, [rbx] (66 0F.W1 6E /r, memory source)
        ("vmovq xmm0,[rbx]", vec![0xc4, 0xe1, 0xf9, 0x6e, 0x03, 0xf4]),
        // VMOVQ xmm1, xmm0 (F3 0F.W1 7E /r, register source)
        ("vmovq xmm1,xmm0", vec![0xc4, 0xe1, 0xfa, 0x7e, 0xc8, 0xf4]),
        // VMOVQ xmm0, [rbx] (F3 0F.W1 7E /r, memory source)
        ("vmovq xmm0,[rbx]", vec![0xc4, 0xe1, 0xfa, 0x7e, 0x03, 0xf4]),
        // VMOVSD ymm0, ymm0, [rbx] (VEX.256.F2 0F 10, memory source)
        ("vmovsd xmm0,[rbx]", vec![0xc5, 0xff, 0x10, 0x03, 0xf4]),
        // VMOVSD xmm1,xmm0,xmm2 (VEX.L ignored)
        ("vmovsd xmm1,xmm0,xmm2", vec![0xc5, 0xff, 0x10, 0xca, 0xf4]),
        // VMOVSS [rbx], xmm0 (VEX.F3 0F 11, memory dest)
        (
            "vmovss [rbx],xmm0",
            vec![0xc4, 0xe1, 0x7a, 0x11, 0x03, 0xf4],
        ),
        // VMOVSD [rbx], xmm0 (VEX.F2 0F 11, memory dest)
        (
            "vmovsd [rbx],xmm0",
            vec![0xc4, 0xe1, 0x7b, 0x11, 0x03, 0xf4],
        ),
        // VUCOMISS xmm0, xmm1 (VEX.128 0F 2E, register source)
        ("vucomiss xmm0,xmm1", vec![0xc5, 0xf8, 0x2e, 0xc1, 0xf4]),
        // VUCOMISD xmm0, xmm1 (VEX.128.66 0F 2F, register source)
        ("vucomisd xmm0,xmm1", vec![0xc5, 0xf9, 0x2f, 0xc1, 0xf4]),
        // VSTMXCSR [rbx] (VEX.128 0F AE /3, memory dest; general step: the
        // template MXCSR form refuses VEX prefixes)
        ("vstmxcsr [rbx]", vec![0xc5, 0xf8, 0xae, 0x1b, 0xf4]),
        // VLDMXCSR [rbx] (VEX.128 0F AE /2, memory source)
        ("vldmxcsr [rbx]", vec![0xc5, 0xf8, 0xae, 0x13, 0xf4]),
        // W is ignored for MXCSR memory forms.
        (
            "vstmxcsr.w1 [rbx]",
            vec![0xc4, 0xe1, 0xf8, 0xae, 0x1b, 0xf4],
        ),
        (
            "vldmxcsr.w1 [rbx]",
            vec![0xc4, 0xe1, 0xf8, 0xae, 0x13, 0xf4],
        ),
        ("vzeroupper", vec![0xc5, 0xf8, 0x77, 0xf4]),
        ("vzeroall", vec![0xc5, 0xfc, 0x77, 0xf4]),
    ];
    for (label, program) in cases {
        let out = Case::new(label, 0xA11CE, &prepare_for(program.clone()))
            .program(&program)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 1, "{label}: {:?}", out.report);
        if !label.contains("mxcsr") {
            assert_eq!(
                out.stats.general_steps, 0,
                "{label}: must commit in the template: {:?}",
                out.stats
            );
        }
        let sse = &out.turbo.fp.as_ref().unwrap().sse;
        match label {
            "vmovq rax,xmm1" => {
                assert_eq!(out.state.gpr[Register::Rax as usize], Q1, "{label}");
                assert_eq!(&sse.xmm[1][..8], &Q1.to_le_bytes(), "{label}");
            }
            "vmovd eax,xmm2" => {
                assert_eq!(
                    out.state.gpr[Register::Rax as usize],
                    0xCAFE_BABE,
                    "{label}"
                );
            }
            "vmovq [rbx],xmm0" => {
                assert_eq!(get_qword(&out.turbo.bus, DATA), Q0, "{label}");
            }
            "vmovd [rbx],xmm0" => {
                assert_eq!(
                    get_qword(&out.turbo.bus, DATA) & 0xFFFF_FFFF,
                    Q0 & 0xFFFF_FFFF,
                    "{label}"
                );
                // Bytes 4..8 of the destination are not written by a dword store.
                assert_eq!(
                    get_qword(&out.turbo.bus, DATA) >> 32,
                    (Q0 ^ 0xFFFF_FFFF_FFFF_FFFF) >> 32,
                    "{label}"
                );
            }
            "vmovd xmm0,ecx" => {
                assert_eq!(&sse.xmm[0][..4], &0x1122_3344u32.to_le_bytes(), "{label}");
                assert_eq!(&sse.xmm[0][4..], &[0u8; 12], "{label}");
                assert_eq!(sse.ymm_hi[0], [0u8; 16], "{label}");
            }
            "vmovq xmm0,rcx" => {
                assert_eq!(
                    &sse.xmm[0][..8],
                    &0xAABB_CCDD_1122_3344u64.to_le_bytes(),
                    "{label}"
                );
                assert_eq!(&sse.xmm[0][8..], &[0u8; 8], "{label}");
                assert_eq!(sse.ymm_hi[0], [0u8; 16], "{label}");
            }
            "vmovd xmm0,[rbx]" => {
                let mem = (Q0 ^ 0xFFFF_FFFF_FFFF_FFFF) as u32;
                assert_eq!(&sse.xmm[0][..4], &mem.to_le_bytes(), "{label}");
                assert_eq!(&sse.xmm[0][4..], &[0u8; 12], "{label}");
                assert_eq!(sse.ymm_hi[0], [0u8; 16], "{label}");
            }
            "vmovq xmm0,[rbx]" => {
                assert_eq!(
                    &sse.xmm[0][..8],
                    &(Q0 ^ 0xFFFF_FFFF_FFFF_FFFF).to_le_bytes(),
                    "{label}"
                );
                assert_eq!(&sse.xmm[0][8..], &[0u8; 8], "{label}");
                assert_eq!(sse.ymm_hi[0], [0u8; 16], "{label}");
            }
            "vmovq xmm1,xmm0" => {
                assert_eq!(&sse.xmm[1][..8], &Q0.to_le_bytes(), "{label}");
                assert_eq!(&sse.xmm[1][8..], &[0u8; 8], "{label}");
                assert_eq!(sse.ymm_hi[1], [0u8; 16], "{label}");
            }
            "vmovsd xmm0,[rbx]" => {
                // Memory load zeros all bits above the low qword.
                assert_eq!(
                    &sse.xmm[0][..8],
                    &(Q0 ^ 0xFFFF_FFFF_FFFF_FFFF).to_le_bytes(),
                    "{label}"
                );
                assert_eq!(&sse.xmm[0][8..], &[0u8; 8], "{label}");
                assert_eq!(sse.ymm_hi[0], [0u8; 16], "{label}");
            }
            "vmovsd xmm1,xmm0,xmm2" => {
                assert_eq!(&sse.xmm[1][..8], &sse.xmm[2][..8], "{label}");
                assert_eq!(&sse.xmm[1][8..], &sse.xmm[0][8..], "{label}");
                assert_eq!(sse.ymm_hi[1], [0u8; 16], "{label}");
            }
            "vmovss [rbx],xmm0" => {
                assert_eq!(
                    get_qword(&out.turbo.bus, DATA) & 0xFFFF_FFFF,
                    Q0 & 0xFFFF_FFFF,
                    "{label}"
                );
                assert_eq!(
                    get_qword(&out.turbo.bus, DATA) >> 32,
                    (Q0 ^ 0xFFFF_FFFF_FFFF_FFFF) >> 32,
                    "{label}"
                );
            }
            "vmovsd [rbx],xmm0" => {
                assert_eq!(get_qword(&out.turbo.bus, DATA), Q0, "{label}");
            }
            "vucomiss xmm0,xmm1" | "vucomisd xmm0,xmm1" => {
                // Flags are pinned by the differential check against the step.
            }
            "vstmxcsr [rbx]" => {
                assert_eq!(
                    get_qword(&out.turbo.bus, DATA) & 0xFFFF_FFFF,
                    0x1f80,
                    "{label}"
                );
            }
            "vstmxcsr.w1 [rbx]" => {
                assert_eq!(
                    get_qword(&out.turbo.bus, DATA) & 0xFFFF_FFFF,
                    0x1f80,
                    "{label}"
                );
            }
            "vldmxcsr [rbx]" => {}
            "vldmxcsr.w1 [rbx]" => assert_eq!(sse.mxcsr, 0x3f80, "{label}"),
            "vzeroupper" => {
                for xmm in &sse.xmm {
                    assert_ne!(*xmm, [0u8; 16], "low XMM lane must be preserved");
                }
                for ymm_hi in &sse.ymm_hi {
                    assert_eq!(*ymm_hi, [0u8; 16], "upper YMM lane must be cleared");
                }
            }
            "vzeroall" => {
                assert_eq!(sse.xmm, [[0u8; 16]; 16]);
                assert_eq!(sse.ymm_hi, [[0u8; 16]; 16]);
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn j2d_segment_reads_on_watched_pages_preserve_tracking() {
    let code = [0x65, 0x48, 0x8b, 0x00];
    for (name, base) in [("code", CODE), ("page-table", PT_WINDOW)] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.state.gs_base = base;
            machine.state.gpr[Register::Rax as usize] = 0;
        };
        let out = Case::new(name, 7, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 1, "{name}");
        assert_eq!(out.stats.retired, 1, "{name}: {:?}", out.stats);
        assert_eq!(out.stats.general_steps, 0, "{name}: {:?}", out.stats);
    }
}

#[test]
fn j2d_d2_mxcsr_load_store_use_live_fp_state() {
    let cases: &[(&str, &[u8], bool, bool)] = &[
        ("ld", &[0x0f, 0xae, 0x12], true, false),
        ("st", &[0x0f, 0xae, 0x1a], false, false),
        (
            "gs ld",
            &[0x65, 0x0f, 0xae, 0x14, 0x25, 0, 0, 0, 0],
            true,
            true,
        ),
        (
            "gs st",
            &[0x65, 0x0f, 0xae, 0x1c, 0x25, 0, 0, 0, 0],
            false,
            true,
        ),
    ];
    for &(name, code, load, gs) in cases {
        for user in [false, true] {
            let prepare = |machine: &mut Machine| {
                machine.code(CODE, code);
                machine.sse(17);
                machine.fp_sse_declared = true;
                machine.state.rflags |= CF | PF | AF | ZF | SF | OF;
                machine.fp.as_mut().unwrap().x87.control_word = 0x027f;
                machine.state.gpr[Register::Rdx as usize] = DATA_PTR;
                put_qword(
                    &machine.bus,
                    if gs { GS_BASE } else { DATA_PTR },
                    0xdead_beef_0000_1f80,
                );
            };
            let between = |machine: &mut Machine, call: usize| {
                machine.state.rip = CODE;
                let value = if call % 2 == 0 { 0x1f80 } else { 0x3f80 };
                if load {
                    put_qword(&machine.bus, if gs { GS_BASE } else { DATA_PTR }, value);
                } else {
                    machine.fp.as_mut().unwrap().sse.mxcsr = value as u32;
                }
            };
            let case = Case::new(format!("{name} user={user}"), 17, &prepare)
                .program(code)
                .budget(1)
                .calls(4)
                .between(&between)
                .fresh();
            let out = if user {
                case.user().check()
            } else {
                case.check()
            };
            assert_eq!(out.retired, 4, "{name} user={user}");
            assert_eq!(out.stats.retired, 4, "{name} user={user}: {:?}", out.stats);
            assert_eq!(
                out.stats.general_steps, 0,
                "{name} user={user}: {:?}",
                out.stats
            );
            assert_eq!(
                out.stats.compiled_blocks, 1,
                "{name} user={user}: {:?}",
                out.stats
            );
            assert_eq!(out.state.rip, CODE + code.len() as u64);
            if !load {
                assert_eq!(
                    get_qword(&out.turbo.bus, if gs { GS_BASE } else { DATA_PTR }) >> 32,
                    0xdead_beef,
                    "{name}: store width"
                );
            }
            if user {
                assert_eq!(out.stats.cpl3_retired, 4);
            }
        }
    }
}

#[test]
fn j2d_d2_cpuid_sse_gate_differs_for_load_and_store() {
    for (name, code, load) in [
        ("load", &[0x0f, 0xae, 0x12][..], true),
        ("store", &[0x0f, 0xae, 0x1a][..], false),
    ] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, code);
            machine.sse(7);
            machine.fp_sse_declared = false;
            machine.state.gpr[Register::Rdx as usize] = DATA_PTR;
            put_qword(&machine.bus, DATA_PTR, 0x1f80);
        };
        let out = Case::new(name, 7, &prepare)
            .program(code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        if load {
            assert_eq!(out.retired, 0, "{name}: {:?}", out.report);
            assert_eq!(out.stats.retired, 0, "{:?}", out.stats);
            assert!(out.stats.general_steps > 0, "{:?}", out.stats);
        } else {
            assert_eq!(out.retired, 1, "{name}: {:?}", out.report);
            assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
            assert_eq!(out.stats.general_steps, 0, "{:?}", out.stats);
        }
    }
}

#[test]
fn j2d_d2_reserved_mxcsr_bits_fault_without_fp_commit() {
    let code = [0x0f, 0xae, 0x12];
    // Bit 6 is DAZ, a defined MXCSR bit: `TARGET_FXSAVE_MXCSR_MASK` (0x0000_ffff) covers it,
    // so LDMXCSR with DAZ set loads and retires (ISSUE-838: the loop used to expect a fault
    // for it, but both paths retire it and the state comparison agreed). Only bits 31:16 are
    // reserved: those fault #GP(0) without a commit (the template exits before the store and
    // the general step faults).
    for bit in std::iter::once(6).chain(16..32) {
        let daz = bit == 6;
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(37);
            machine.fp_sse_declared = true;
            machine.state.gpr[Register::Rdx as usize] = DATA_PTR;
            machine.state.rflags |= CF | PF | AF | ZF | SF | OF;
            put_qword(&machine.bus, DATA_PTR, u64::from(0x1f80u32 | (1u32 << bit)));
        };
        let out = Case::new(format!("MXCSR bit {bit}"), 7, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, u64::from(daz), "bit {bit}: {:?}", out.report);
        assert_eq!(
            out.turbo.fp.as_ref().unwrap().sse.mxcsr,
            if daz { 0x1fc0 } else { 0x1f80 },
            "bit {bit}"
        );
        assert_eq!(
            out.state.rip,
            if daz { CODE + 3 } else { CODE },
            "bit {bit}"
        );
        assert!(
            out.stats.compiled_instructions > 0,
            "bit {bit}: {:?}",
            out.stats
        );
    }
}

#[test]
fn j2d_d2_mxcsr_faults_and_gates_match_the_general_step() {
    for (name, code, load) in [
        ("load", &[0x0f, 0xae, 0x12][..], true),
        ("store", &[0x0f, 0xae, 0x1a][..], false),
        (
            "gs load",
            &[0x65, 0x0f, 0xae, 0x14, 0x25, 0, 0, 0, 0][..],
            true,
        ),
        (
            "gs store",
            &[0x65, 0x0f, 0xae, 0x1c, 0x25, 0, 0, 0, 0][..],
            false,
        ),
    ] {
        for user in [false, true] {
            for (label, address) in [
                ("unmapped", UNMAPPED),
                ("noncanonical", 0x0000_8000_0000_0000),
                ("cross-fault", DATA + DATA_PAGES * 0x1000 - 2),
                ("supervisor", SUPERVISOR),
            ] {
                if !user && label == "supervisor" {
                    continue;
                }
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, code);
                    machine.sse(37);
                    machine.fp_sse_declared = true;
                    machine.state.idtr = None;
                    machine.state.gpr[Register::Rdx as usize] = address;
                    machine.state.gs_base = address;
                };
                let case = Case::new(format!("{name} {label} user={user}"), 7, &prepare)
                    .program(code)
                    .budget(1)
                    .calls(1)
                    .fresh();
                let out = if user {
                    case.user().check()
                } else {
                    case.check()
                };
                assert_eq!(out.retired, 0, "{name} {label}: {:?}", out.report);
                assert_eq!(out.turbo.fp.as_ref().unwrap().sse.mxcsr, 0x1f80);
                assert!(
                    out.stats.compiled_instructions > 0,
                    "{name}: {:?}",
                    out.stats
                );
                if load {
                    assert_eq!(out.state.rip, CODE);
                }
            }
        }
    }
}

#[test]
fn j2d_d2_mxcsr_controls_and_alignment_use_general_faults() {
    for (name, code) in [
        ("load", &[0x0f, 0xae, 0x12][..]),
        ("store", &[0x0f, 0xae, 0x1a][..]),
    ] {
        for user in [false, true] {
            for gate in ["no-fp", "em", "ts", "osfxsr", "alignment"] {
                if gate == "alignment" && !user {
                    continue;
                }
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, code);
                    machine.sse(37);
                    machine.fp_sse_declared = true;
                    machine.state.idtr = None;
                    // A simultaneous missing page checks that the gate wins before memory.
                    machine.state.gpr[Register::Rdx as usize] = if gate == "alignment" {
                        DATA_PTR + 1
                    } else {
                        UNMAPPED
                    };
                    match gate {
                        "no-fp" => machine.fp = None,
                        "em" => machine.state.cr0 = machine.state.cr0.map(|x| x | (1 << 2)),
                        "ts" => machine.state.cr0 = machine.state.cr0.map(|x| x | (1 << 3)),
                        "osfxsr" => machine.state.cr4 = machine.state.cr4.map(|x| x & !CR4_OSFXSR),
                        "alignment" => {
                            machine.state.cr0 = machine.state.cr0.map(|x| x | (1 << 18));
                            machine.state.rflags |= 1 << 18;
                        }
                        _ => unreachable!(),
                    }
                };
                let case = Case::new(format!("{name} {gate} user={user}"), 7, &prepare)
                    .program(code)
                    .budget(1)
                    .calls(1)
                    .fresh();
                let out = if user {
                    case.user().check()
                } else {
                    case.check()
                };
                assert_eq!(
                    out.retired, 0,
                    "{name} {gate} user={user}: {:?}",
                    out.report
                );
                assert_eq!(out.stats.retired, 0, "{name} {gate}: {:?}", out.stats);
                assert!(
                    out.stats.general_steps > 0,
                    "{name} {gate}: {:?}",
                    out.stats
                );
            }
        }
    }
}

#[test]
fn j2d_d2_mxcsr_mmio_falls_back_before_one_device_effect() {
    for (name, code, load, value) in [
        ("load valid", &[0x0f, 0xae, 0x12][..], true, 0x1f80u32),
        (
            "load invalid",
            &[0x0f, 0xae, 0x12][..],
            true,
            0x0001_1fc0u32,
        ),
        ("store", &[0x0f, 0xae, 0x1a][..], false, 0x1f80u32),
    ] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, code);
            machine.sse(7);
            machine.fp_sse_declared = true;
            machine.state.gpr[Register::Rdx as usize] = MMIO_LINEAR + 0x40;
            machine.mmio.lock().unwrap().bytes[0x40..0x44].copy_from_slice(&value.to_le_bytes());
        };
        let out = Case::new(name, 7, &prepare)
            .program(code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        let device = out.turbo.mmio.lock().unwrap();
        assert_eq!(device.log.len(), 1, "{name}: {:?}", device.log);
        assert_eq!(device.log[0].0, !load, "{name}");
        assert_eq!(out.stats.retired, 0, "{name}: {:?}", out.stats);
        assert!(out.stats.general_steps > 0, "{name}: {:?}", out.stats);
    }
}

#[test]
fn j2d_d2_mxcsr_cached_block_follows_current_vcpu_fp_cell() {
    let code = [0x0f, 0xae, 0x1a]; // stmxcsr [rdx]
    let mut reference = Machine::new(7);
    let mut turbo = Machine::new(7);
    for machine in [&mut reference, &mut turbo] {
        machine.code(CODE, &code);
        machine.sse(7);
        machine.fp_sse_declared = true;
        machine.state.gpr[Register::Rdx as usize] = DATA_PTR;
    }
    let mut ref_vcpus = [reference.fp.clone(), reference.fp.clone()];
    let mut jit_vcpus = [turbo.fp.clone(), turbo.fp.clone()];
    ref_vcpus[1].as_mut().unwrap().sse.mxcsr = 0x3f80;
    jit_vcpus[1].as_mut().unwrap().sse.mxcsr = 0x3f80;
    let mut engine = Engine::fresh(&turbo, super::MemoryOrder::Relaxed);
    for vcpu in [0, 1, 0] {
        reference.fp = ref_vcpus[vcpu].clone();
        turbo.fp = jit_vcpus[vcpu].clone();
        reference.state.rip = CODE;
        turbo.state.rip = CODE;
        let left = run_reference(&mut reference, 1);
        let right = run_turbo(&mut turbo, engine.get(), 1);
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None
        );
        carry(&mut reference, &left);
        carry(&mut turbo, &right);
        ref_vcpus[vcpu] = reference.fp.clone();
        jit_vcpus[vcpu] = turbo.fp.clone();
    }
    assert_eq!(engine.get().stats.retired, 3);
    assert_eq!(engine.get().stats.general_steps, 0);
    assert_eq!(engine.get().stats.compiled_blocks, 1);
}

#[test]
fn j2d_d2_address32_stays_on_the_general_path() {
    let code = [0x67, 0x0f, 0xae, 0x1a]; // stmxcsr [edx]
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(7);
        machine.fp_sse_declared = true;
        machine.state.gpr[Register::Rdx as usize] = 0x1_0000_0000 + DATA_PTR;
    };
    let out = Case::new("stmxcsr address32", 7, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .fresh()
        .check();
    assert_eq!(out.stats.retired, 0, "{:?}", out.stats);
    assert!(out.stats.general_steps > 0, "{:?}", out.stats);
}

#[test]
fn j2d_d2_mxcsr_store_tracks_code_and_table_writes() {
    let code = [0x0f, 0xae, 0x1a];
    for (name, address) in [("code", CODE + 0x100), ("page table", PT_WINDOW + 0xf00)] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &code);
            machine.sse(7);
            machine.fp_sse_declared = true;
            machine.state.gpr[Register::Rdx as usize] = address;
        };
        let out = Case::new(name, 7, &prepare)
            .program(&code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 1, "{name}: {:?}", out.report);
        assert!(
            out.stats.compiled_instructions > 0,
            "{name}: {:?}",
            out.stats
        );
        assert_eq!(
            get_qword(
                &out.turbo.bus,
                if name == "code" {
                    address
                } else {
                    PT_A + 0xf00
                }
            ) as u32,
            0x1f80
        );
    }
}

#[test]
fn j2d_d2_cached_load_rechecks_cpuid_capability() {
    let code = [0x0f, 0xae, 0x12];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(7);
        machine.fp_sse_declared = true;
        machine.state.gpr[Register::Rdx as usize] = DATA_PTR;
        put_qword(&machine.bus, DATA_PTR, 0x3f80);
    };
    let between = |machine: &mut Machine, call: usize| {
        machine.state.rip = CODE;
        machine.fp_sse_declared = call % 2 == 0;
        machine.fp.as_mut().unwrap().sse.mxcsr = 0x1f80;
    };
    let out = Case::new("cached load CPUID", 7, &prepare)
        .program(&code)
        .budget(1)
        .calls(4)
        .between(&between)
        .fresh()
        .check();
    assert_eq!(out.retired, 2);
    assert_eq!(out.stats.retired, 2, "{:?}", out.stats);
    assert_eq!(out.stats.general_steps, 2, "{:?}", out.stats);
    assert_eq!(out.stats.compiled_blocks, 1, "{:?}", out.stats);
    assert_eq!(out.turbo.fp.unwrap().sse.mxcsr, 0x1f80);
}

#[test]
fn j2d_d2_cpl3_reserved_bits_deliver_gp_without_retirement() {
    let code = [0x0f, 0xae, 0x12];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(7);
        machine.fp_sse_declared = true;
        machine.state.gpr[Register::Rdx as usize] = DATA_PTR;
        put_qword(&machine.bus, DATA_PTR, 0x0001_1fc0);
    };
    let out = Case::new("user reserved MXCSR", 7, &prepare)
        .program(&code)
        .budget(1)
        .calls(1)
        .user()
        .fresh()
        .check();
    assert_eq!(out.report.delivered.0, 1);
    assert_eq!(out.report.delivered.2, 1);
    assert_eq!(out.report.cpl3_retired, 0);
    assert_eq!(
        get_qword(&out.turbo.bus, out.state.gpr[Register::Rsp as usize] + 8),
        CODE
    );
    assert_eq!(out.turbo.fp.unwrap().sse.mxcsr, 0x1f80);
}

#[test]
fn j2d_d2_mxcsr_positive_tso() {
    for code in [
        &[0x0f, 0xae, 0x12][..],
        &[0x0f, 0xae, 0x1a][..],
        &[0x65, 0x0f, 0xae, 0x14, 0x25, 0, 0, 0, 0][..],
        &[0x65, 0x0f, 0xae, 0x1c, 0x25, 0, 0, 0, 0][..],
    ] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, code);
            machine.sse(7);
            machine.fp_sse_declared = true;
            machine.state.gpr[Register::Rdx as usize] = DATA_PTR;
            put_qword(&machine.bus, DATA_PTR, 0x3f80);
            put_qword(&machine.bus, GS_BASE, 0x3f80);
        };
        let out = Case::new("MXCSR TSO", 7, &prepare)
            .program(code)
            .memory_order(super::MemoryOrder::Tso)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(out.retired, 1);
        assert_eq!(out.stats.retired, 1, "{:?}", out.stats);
        assert_eq!(out.stats.general_steps, 0, "{:?}", out.stats);
    }
}

#[test]
fn cpl3_warp_daz_load_is_native_and_mulss_falls_back_with_signed_zero() {
    let code = [
        0x0f, 0xae, 0x54, 0x24, 0x38, // LDMXCSR [RSP+0x38]
        0xf3, 0x0f, 0x59, 0xca, // MULSS XMM1,XMM2
        0x0f, 0xae, 0x5c, 0x24, 0x3c, // STMXCSR [RSP+0x3c]
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0x9fc0);
        machine.fp_sse_declared = true;
        machine.state.gpr[Register::Rsp as usize] = DATA_PTR + 0x100;
        machine.fp.as_mut().unwrap().sse.xmm[1][..4].copy_from_slice(&0x8000_0001u32.to_le_bytes());
        machine.fp.as_mut().unwrap().sse.xmm[2][..4].copy_from_slice(&0x3f80_0000u32.to_le_bytes());
        put(&machine.bus, DATA_PTR + 0x138, &0x9fc0u32.to_le_bytes());
        put(&machine.bus, DATA_PTR + 0x13c, &[0; 4]);
    };
    let outcome = Case::new("CPL3 WARP DAZ LDMXCSR", 0x9fc0, &prepare)
        .program(&code)
        .budget(3)
        .calls(1)
        .fresh()
        .memory_order(super::MemoryOrder::Tso)
        .user()
        .check();

    assert_eq!(outcome.retired, 3);
    assert_eq!(
        outcome.stats.retired, 2,
        "native MXCSR forms: {:?}",
        outcome.stats
    );
    assert_eq!(
        outcome.stats.general_steps, 1,
        "MULSS fallback: {:?}",
        outcome.stats
    );
    assert_eq!(outcome.state.rip, CODE + code.len() as u64);
    let fp = outcome.turbo.fp.as_ref().unwrap();
    assert_eq!(fp.sse.mxcsr, 0x9fc0);
    assert_eq!(fp.sse.xmm[1][..4], 0x8000_0000u32.to_le_bytes());
    let mut saved = [0; 4];
    outcome
        .turbo
        .bus
        .physical_memory()
        .load_bytes(at(DATA_PTR + 0x13c), &mut saved)
        .unwrap();
    assert_eq!(saved, 0x9fc0u32.to_le_bytes());
}

#[test]
fn cpl3_rex_b_ldmxcsr_falls_back_after_native_nop_under_tso() {
    let flags = 2 | 0x85;
    let code: &[u8] = &[
        0x90, // NOP: ensure this run retires at least one native instruction.
        0x41, 0x0f, 0xae, 0x50, 0x34, // LDMXCSR [R8+0x34]
        0x41, 0xd9, 0xa8, 0x00, 0x01, 0x00, 0x00, // FLDCW [R8+0x100]
        0x49, 0x8b, 0xa0, 0x98, 0x00, 0x00, 0x00, // MOV RSP,[R8+0x98]
        0xc3, // RET
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, code);
        machine.sse(0x18);
        machine.fp_sse_declared = true;
        machine.fp.as_mut().unwrap().sse.mxcsr = 0x1f00;
        machine.state.rflags = flags;
        machine.state.gpr[Register::R8 as usize] = DATA_PTR;
        put(&machine.bus, DATA_PTR + 0x34, &0x1fa0u32.to_le_bytes());
        put(&machine.bus, DATA_PTR + 0x100, &0x077fu16.to_le_bytes());
        put_qword(&machine.bus, DATA_PTR + 0x98, STACK_TOP - 8);
        put_qword(&machine.bus, STACK_TOP - 8, CODE + code.len() as u64);
    };
    let out = Case::new("CPL3 REX.B LDMXCSR fallback", 0x18, &prepare)
        .program(code)
        .memory_order(super::MemoryOrder::Tso)
        .budget(5)
        .calls(1)
        .user()
        .fresh()
        .check();
    assert_eq!(out.retired, 5);
    assert_eq!(out.report.instructions_executed, 5);
    // NOP, FLDCW (x87 helper), MOV and RET retire natively; only the REX.B LDMXCSR falls back.
    assert_eq!(out.stats.retired, 4, "native retirements: {:?}", out.stats);
    assert_eq!(out.stats.general_steps, 1, "general steps: {:?}", out.stats);
    assert_eq!(out.reference_rip, CODE + code.len() as u64);
    assert_eq!(out.state.rip, out.reference_rip);
    assert_eq!(out.state.rflags, flags);
    assert_eq!(out.state.gpr[Register::R8 as usize], DATA_PTR);
    assert_eq!(out.state.gpr[Register::Rsp as usize], STACK_TOP);
    let fp = out
        .turbo
        .fp
        .as_ref()
        .expect("the user FP member remains live");
    assert_eq!(fp.sse.mxcsr, 0x1fa0);
    assert_eq!(fp.x87.control_word, 0x077f);
}

#[test]
fn j2d_d2_mxcsr_store_to_active_code_or_pte_invalidates_before_next_load() {
    let store = [0x0f, 0xae, 0x1a];
    for page_table in [false, true] {
        let mut reference = Machine::new(7);
        let mut turbo = Machine::new(7);
        let target = CODE + 0x100;
        let read = if page_table {
            &[0x8b, 0x03][..]
        } else {
            &[0xb8, 0x11, 0x11, 0x11, 0x11][..]
        };
        for machine in [&mut reference, &mut turbo] {
            machine.code(CODE, &store);
            machine.code(target, read);
            machine.sse(7);
            machine.fp_sse_declared = true;
            machine.state.rip = target;
            machine.state.gpr[Register::Rbx as usize] = DATA_PTR + 0x80;
            machine.state.gpr[Register::Rdx as usize] = if page_table {
                PT_WINDOW + (DATA_PTR >> 12) * 8
            } else {
                target + 1
            };
            machine.fp.as_mut().unwrap().sse.mxcsr = if page_table { 0x4003 } else { 0x1f80 };
        }
        let mut engine = Engine::fresh(&turbo, super::MemoryOrder::Relaxed);
        for rip in [target, CODE, target] {
            reference.state.rip = rip;
            turbo.state.rip = rip;
            let left = run_reference(&mut reference, 1);
            let right = run_turbo(&mut turbo, engine.get(), 1);
            assert_eq!(
                difference(&reference, &turbo, &view(&left), &view(&right)),
                None,
                "table={page_table} rip={rip:#x}"
            );
            carry(&mut reference, &left);
            carry(&mut turbo, &right);
        }
        assert_eq!(
            turbo.state.gpr[Register::Rax as usize],
            if page_table { 0x10023 } else { 0x1f80 }
        );
        if page_table {
            assert!(
                engine.get().stats.leaf_drops + engine.get().stats.flushes > 0,
                "{:?}",
                engine.get().stats
            );
        } else {
            assert!(
                engine.get().stats.code_invalidations > 0,
                "{:?}",
                engine.get().stats
            );
        }
    }
}

#[test]
fn cpl3_rex_w_indirect_calls_stay_native_and_return_through_the_caller_tail() {
    for (rex, target_register) in [(0x48, Register::Rax), (0x49, Register::R8)] {
        // CALL RAX/R8; MOV byte ptr [RSI], 1; RET; NOP; target: RET.
        let program = [rex, 0xff, 0xd0, 0xc6, 0x06, 0x01, 0xc3, 0x90, 0xc3];
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &program);
            machine.state.gpr[target_register as usize] = CODE + 8;
            machine.state.gpr[Register::Rsi as usize] = DATA_PTR + 0x80;
            machine.state.gpr[Register::Rsp as usize] = STACK_TOP;
            put_qword(&machine.bus, STACK_TOP, CODE + 0x80);
            put(&machine.bus, DATA_PTR + 0x80, &[0]);
        };
        let outcome = Case::new(format!("REX {rex:#x} indirect call"), 0xC411, &prepare)
            .program(&program)
            .budget(4)
            .calls(1)
            .fresh()
            .memory_order(super::MemoryOrder::Tso)
            .user()
            .check();
        assert_eq!(outcome.retired, 4, "REX {rex:#x}");
        assert_eq!(
            outcome.stats.retired, 4,
            "REX {rex:#x}: {:?}",
            outcome.stats
        );
        assert_eq!(
            outcome.stats.general_steps, 0,
            "REX {rex:#x}: {:?}",
            outcome.stats
        );
        assert_eq!(outcome.state.rip, CODE + 0x80, "REX {rex:#x}");
        assert_eq!(outcome.state.rflags, 2, "REX {rex:#x}");
        assert_eq!(outcome.state.gpr[Register::Rsp as usize], STACK_TOP + 8);
        assert_eq!(get_qword(&outcome.turbo.bus, STACK_TOP - 8), CODE + 3);
        let mut stored = [0];
        outcome
            .turbo
            .bus
            .physical_memory()
            .load_bytes(at(DATA_PTR + 0x80), &mut stored)
            .unwrap();
        assert_eq!(stored, [1], "REX {rex:#x}");
    }
}

#[test]
fn cpl3_rep_ret_uses_native_near_return_semantics() {
    // REP RET; MOV byte ptr [RSI], 1; RET; NOP; outer RET.
    let program = [0xf3, 0xc3, 0xc6, 0x06, 0x01, 0xc3, 0x90, 0xc3];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.state.gpr[Register::Rcx as usize] = 2;
        machine.state.gpr[Register::Rsi as usize] = DATA_PTR + 0x80;
        machine.state.gpr[Register::Rsp as usize] = STACK_TOP;
        put_qword(&machine.bus, STACK_TOP, CODE + 2);
        put_qword(&machine.bus, STACK_TOP + 8, CODE + 0x80);
        put(&machine.bus, DATA_PTR + 0x80, &[0]);
    };
    let outcome = Case::new("CPL3 REP RET", 0xC412, &prepare)
        .program(&program)
        .budget(3)
        .calls(1)
        .fresh()
        .memory_order(super::MemoryOrder::Tso)
        .user()
        .check();
    assert_eq!(outcome.retired, 3);
    assert_eq!(outcome.stats.retired, 3, "{:?}", outcome.stats);
    assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
    assert_eq!(outcome.state.rip, CODE + 0x80);
    assert_eq!(outcome.state.rflags, 2);
    assert_eq!(outcome.state.gpr[Register::Rcx as usize], 2);
    assert_eq!(outcome.state.gpr[Register::Rsp as usize], STACK_TOP + 16);
    let mut stored = [0];
    outcome
        .turbo
        .bus
        .physical_memory()
        .load_bytes(at(DATA_PTR + 0x80), &mut stored)
        .unwrap();
    assert_eq!(stored, [1]);
}

#[test]
fn cpl3_rex_prefixed_direct_near_jmp_uses_native_rel32_semantics() {
    // REX; JMP rel32 +1; NOP; MOV byte ptr [RSI], 1; RET; NOP; RET.
    let program = [
        0x40, 0xe9, 0x01, 0x00, 0x00, 0x00, 0x90, 0xc6, 0x06, 0x01, 0xc3, 0x90, 0xc3,
    ];
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &program);
        machine.state.gpr[Register::Rsi as usize] = DATA_PTR + 0x80;
        machine.state.gpr[Register::Rsp as usize] = STACK_TOP;
        put_qword(&machine.bus, STACK_TOP, CODE + 0x80);
        put(&machine.bus, DATA_PTR + 0x80, &[0]);
    };
    let outcome = Case::new("CPL3 REX E9", 0xC413, &prepare)
        .program(&program)
        .budget(3)
        .calls(1)
        .fresh()
        .memory_order(super::MemoryOrder::Tso)
        .user()
        .check();
    assert_eq!(outcome.retired, 3);
    assert_eq!(outcome.stats.retired, 3, "{:?}", outcome.stats);
    assert_eq!(outcome.stats.general_steps, 0, "{:?}", outcome.stats);
    assert_eq!(outcome.state.rip, CODE + 0x80);
    assert_eq!(outcome.state.rflags, 2);
    assert_eq!(outcome.state.gpr[Register::Rsp as usize], STACK_TOP + 8);
    let mut stored = [0];
    outcome
        .turbo
        .bus
        .physical_memory()
        .load_bytes(at(DATA_PTR + 0x80), &mut stored)
        .unwrap();
    assert_eq!(stored, [1]);
}

/// TURBO_GEEKBENCH T10: the x87 family runs through `privileged_helper` (`turbo_x87_step`
/// executes the set's own x87 executors): admitted at CPL0 and CPL3 (class `Neutral`), never
/// in `UserNoCode` or compatibility mode (compat x87 stays on the general step).
#[test]
fn the_x87_operations_are_admitted_as_privileged_templates() {
    for (mode, instruction_mode) in [
        (super::CodeMode::Supervisor, InstructionMode::Long64),
        (super::CodeMode::User, InstructionMode::Long64),
        (super::CodeMode::UserNoCode, InstructionMode::Long64),
        (
            super::CodeMode::Compatibility32,
            InstructionMode::Compatibility32,
        ),
    ] {
        let context = AccessContext {
            mode: instruction_mode,
            ..context()
        };
        for bytes in [
            &[0xd9u8, 0xe8][..], // fld1
            &[0xd9, 0xee],       // fldz
            &[0xdd, 0x45, 0xf8], // fld qword [ebp-8]
            &[0xdd, 0x5d, 0xf8], // fstp qword [ebp-8]
            &[0xdb, 0x45, 0xf8], // fild dword [ebp-8]
            &[0xdc, 0x4d, 0xf0], // fmul qword [ebp-16]
            &[0xde, 0xf9],       // fdivp st(1), st
            &[0xdf, 0xe9],       // fucomip st, st(1)
            &[0xda, 0xc1],       // fcmovb st, st(1)
            &[0xd9, 0x7d, 0xfc], // fnstcw [ebp-4]
            &[0xdf, 0xe0],       // fnstsw ax
            &[0xd9, 0x75, 0xc0], // fnstenv [ebp-64]
            &[0xdd, 0x65, 0x90], // frstor [ebp-112]
            &[0xdf, 0x20],       // fbld [eax]
            &[0xd9, 0xf9],       // fyl2xp1
        ] {
            let mut memory = Bytes { at: CODE, bytes };
            let instruction = od_isa::long_decode::decode(&mut memory, CODE, context).unwrap();
            let expected = matches!(mode, super::CodeMode::Supervisor | super::CodeMode::User);
            assert_eq!(
                super::jit::admitted(&instruction, mode),
                expected,
                "{mode:?} {bytes:02x?}: {:?}",
                instruction.operation
            );
        }
    }
}

#[test]
fn compatibility_mode_translates_only_the_register_forms() {
    let compat = AccessContext {
        mode: InstructionMode::Compatibility32,
        ..context()
    };
    let admitted = |bytes: &[u8]| {
        let mut memory = Bytes { at: CODE, bytes };
        let instruction = od_isa::long_decode::decode(&mut memory, CODE, compat).unwrap();
        super::jit::admitted(&instruction, super::CodeMode::Compatibility32)
    };
    // INC ECX, DEC EDX, MOV EAX,EBX, MOV EAX,imm32, XOR EAX,EAX, SUB EAX,imm8, NOP.
    for bytes in [
        &[0x41][..],
        &[0x4a],
        &[0x8b, 0xc3],
        &[0xb8, 1, 0, 0, 0],
        &[0x33, 0xc0],
        &[0x83, 0xe8, 0x04],
        &[0x90],
    ] {
        assert!(admitted(bytes), "{bytes:02x?}");
    }
    // The compat stack forms (T10) are admitted too.
    for bytes in [
        &[0x50][..],                     // push eax
        &[0x58],                         // pop eax
        &[0x68, 1, 0, 0, 0],             // push imm32
        &[0x6a, 0xff],                   // push imm8
        &[0x9c],                         // pushfd
        &[0x9d],                         // popfd
        &[0x66, 0x9c],                   // pushfw
        &[0x66, 0x9d],                   // popfw
        &[0xc9],                         // leave
        &[0xc8, 8, 0, 0],                // enter 8, 0
        &[0x60],                         // pushad
        &[0x61],                         // popad
        &[0xe8, 0, 0, 0, 0],             // call rel32
        &[0xeb, 0x00],                   // jmp rel8
        &[0x75, 0x00],                   // jne rel8
        &[0xe2, 0x00],                   // loop rel8
        &[0xe3, 0x00],                   // jecxz rel8
        &[0xc3],                         // ret
        &[0xff, 0xd0],                   // call eax
        &[0xff, 0xe0],                   // jmp eax
        &[0x9a, 0, 0, 0, 0, 0x23, 0x00], // call far [sel:off]
        &[0xcb],                         // retf
        &[0xcf],                         // iretd
        &[0xa4],                         // movsb
        &[0xaa],                         // stosb
        &[0xac],                         // lodsb
        &[0xa6],                         // cmpsb
        &[0xae],                         // scasb
        &[0xd7],                         // xlat
        &[0xf3, 0xa4],                   // rep movsb
        &[0xf3, 0xac],                   // rep lodsb
        &[0xf3, 0xa6],                   // repe cmpsb
        &[0xf2, 0xae],                   // repne scasb
    ] {
        assert!(admitted(bytes), "{bytes:02x?}");
    }
    // The memory forms over a flat DS (the segment gate is the template's).
    for bytes in [
        &[0xff, 0x35, 0, 0, 0, 0][..],   // push dword [disp32]
        &[0x8f, 0x05, 0, 0, 0, 0],       // pop dword [disp32]
        &[0xff, 0x15, 0, 0, 0, 0],       // call dword [disp32]
        &[0xff, 0x25, 0, 0, 0, 0],       // jmp dword [disp32]
        &[0x64, 0xff, 0x35, 0, 0, 0, 0], // push dword [FS:disp32]
        &[0x65, 0x8f, 0x05, 0, 0, 0, 0], // pop dword [GS:disp32]
        &[0x2e, 0xff, 0x15, 0, 0, 0, 0], // call dword [CS:disp32]
    ] {
        assert!(admitted(bytes), "{bytes:02x?}");
    }
    // Other memory-operand and string forms stay on the general path.
    for bytes in [
        &[0x8b, 0x00][..],
        &[0x01, 0xd8],
        &[0x89, 0xd8],
        &[0x64, 0xa1, 0, 0, 0, 0],
    ] {
        assert!(!admitted(bytes), "{bytes:02x?}");
    }
}

// Draft for turbo/tests.rs; synthetic values and instructions, not workload bytes.
#[test]
#[ignore = "synthetic performance screening; run under nice -5"]
fn cvtsi_lerp_normal_microbench() {
    cvtsi_lerp_microbench_body(false, false);
}

#[test]
#[ignore = "synthetic performance screening; run under nice -5"]
fn cvtsi_lerp_fallback_range_microbench() {
    cvtsi_lerp_microbench_body(true, false);
}

#[test]
fn cvtsi_lerp_fixture_smoke() {
    cvtsi_lerp_microbench_body(false, true);
    cvtsi_lerp_microbench_body(true, true);
}

fn cvtsi_lerp_microbench_body(fallback_range: bool, smoke: bool) {
    use std::time::Instant;
    let iters = if smoke {
        1
    } else {
        fpsr_micro_iterations(std::env::var_os("OD_CVTSI_MICRO_ITERS"))
    };
    let values: [i32; 4] = if fallback_range {
        [16_777_216, 16_777_224, 16_777_232, 16_777_240]
    } else {
        [4, 12, 20, 28]
    };
    // All conversions, lerps and intermediate values in these fixtures are exact.
    let expected = values.iter().map(|&v| i64::from(v)).sum::<i64>() / 4;
    let program = |iterations| {
        let mut asm = Asm::new(CODE);
        for (reg, value) in [
            (RAX, values[0] as u64),
            (RBX, values[1] as u64),
            (RCX, values[2] as u64),
            (RDX, values[3] as u64),
            (R9, 0),
            (RDI, iterations),
        ] {
            asm.mov_imm(reg, value);
        }
        let start = asm.bytes.len();
        let ops: &[&[u8]] = &[
            &[0xf3, 0x0f, 0x2a, 0xc0],       // cvtsi2ss xmm0,eax: a
            &[0xf3, 0x0f, 0x2a, 0xdb],       // cvtsi2ss xmm3,ebx: b
            &[0xf3, 0x0f, 0x2a, 0xd1],       // cvtsi2ss xmm2,ecx: c
            &[0xf3, 0x0f, 0x2a, 0xca],       // cvtsi2ss xmm1,edx: d
            &[0x0f, 0x28, 0xeb],             // xmm5 = b
            &[0xf3, 0x0f, 0x5c, 0xe8],       // xmm5 = b-a
            &[0xf3, 0x0f, 0x59, 0xec],       // xmm5 *= 0.5
            &[0xf3, 0x0f, 0x58, 0xc5],       // xmm0 = a + xmm5
            &[0x0f, 0x28, 0xe9],             // xmm5 = d
            &[0xf3, 0x0f, 0x5c, 0xea],       // xmm5 = d-c
            &[0xf3, 0x0f, 0x59, 0xec],       // xmm5 *= 0.5
            &[0xf3, 0x0f, 0x58, 0xd5],       // xmm2 = c + xmm5
            &[0xf3, 0x0f, 0x5c, 0xd0],       // xmm2 -= xmm0
            &[0xf3, 0x0f, 0x59, 0xd4],       // xmm2 *= 0.5
            &[0xf3, 0x0f, 0x58, 0xc2],       // xmm0 += xmm2
            &[0xf3, 0x44, 0x0f, 0x2c, 0xc0], // cvttss2si r8d,xmm0
            &[0x49, 0xff, 0xc1],             // inc r9
            &[0x49, 0x39, 0xf9],             // cmp r9,rdi
        ];
        for (index, bytes) in ops.iter().enumerate() {
            let decoded = decode_all(CODE, bytes).unwrap();
            assert_eq!(decoded.len(), 1, "{bytes:02x?}");
            if index < 4 {
                let expected = [(0, 0), (3, 3), (2, 1), (1, 2)][index];
                match decoded[0].operation {
                    od_isa::long_decode::Operation::Cvtsi2ssR32Register {
                        destination,
                        source,
                    } => {
                        assert_eq!((destination, source), expected);
                    }
                    ref other => panic!("unexpected conversion: {other:?}"),
                }
            } else if index < 16 {
                use od_isa::long_decode::Operation;
                let got = match decoded[0].operation {
                    Operation::MovapsRegister {
                        destination,
                        source,
                    } => (0, destination, source),
                    Operation::SubssRegister {
                        destination,
                        source,
                    } => (1, destination, source),
                    Operation::MulssRegister {
                        destination,
                        source,
                    } => (2, destination, source),
                    Operation::AddssRegister {
                        destination,
                        source,
                    } => (3, destination, source),
                    Operation::Cvttss2siR32Register {
                        destination,
                        source,
                    } => (4, destination, source),
                    ref other => panic!("unexpected interpolation operation: {other:?}"),
                };
                let expected = [
                    (0, 5, 3),
                    (1, 5, 0),
                    (2, 5, 4),
                    (3, 0, 5),
                    (0, 5, 1),
                    (1, 5, 2),
                    (2, 5, 4),
                    (3, 2, 5),
                    (1, 2, 0),
                    (2, 2, 4),
                    (3, 0, 2),
                    (4, 8, 0),
                ];
                assert_eq!(got, expected[index - 4]);
            }
            asm.raw(bytes);
        }
        let disp = start as i32 - (asm.bytes.len() as i32 + 6);
        asm.raw(&[0x0f, 0x85]);
        asm.raw(&disp.to_le_bytes());
        asm.hlt();
        asm.bytes
    };
    let setup = |code: &[u8]| {
        let mut machine = Machine::new(0xa76);
        machine.code(CODE, code);
        machine.sse(29);
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x1f80;
        fp.sse.xmm[4][..4].copy_from_slice(&0.5_f32.to_bits().to_le_bytes());
        machine
    };
    // The preflight interprets one iteration. The timed arithmetic loop has no
    // general replay; HLT remains the sole general step.
    let short_code = program(1);
    let mut reference = setup(&short_code);
    let reference_report = run_reference(&mut reference, 32);
    let mut short_turbo = setup(&short_code);
    let mut short_engine = Engine::fresh(&short_turbo, super::MemoryOrder::Relaxed);
    let short_report = run_turbo(&mut short_turbo, short_engine.get(), 32);
    assert_eq!(
        reference_report.exit,
        PagedCpl0SetExit::Run(RunExit::Halted)
    );
    assert_eq!(short_report.exit, reference_report.exit);
    assert_eq!(
        short_report.instructions_executed,
        reference_report.instructions_executed
    );
    assert_eq!(short_turbo.state, reference.state);
    assert_eq!(short_turbo.fp, reference.fp);
    assert_eq!(reference.state.gpr[R8 as usize] as u32, expected as u32);
    if smoke {
        return;
    }
    let code = program(iters);
    let mut machine = setup(&code);
    let initial_state = machine.state.clone();
    let initial_fp = machine.fp.clone();
    let initial_defined = machine.defined;
    let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
    let t = Instant::now();
    let cold = run_turbo(&mut machine, engine.get(), iters * 19 + 16);
    let cold_elapsed = t.elapsed();
    let cold_stats = engine.get().stats.clone();
    let cold_state = machine.state.clone();
    let cold_fp = machine.fp.clone();
    assert_eq!(cold.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert_eq!(machine.state.gpr[R8 as usize] as u32, expected as u32);
    assert_eq!(machine.state.gpr[R9 as usize], iters);
    assert_eq!(machine.fp.as_ref().unwrap().sse.mxcsr, 0x1f80);
    machine.state = initial_state;
    machine.fp = initial_fp;
    machine.defined = initial_defined;
    engine.get().stats = super::TurboStats::default();
    let t = Instant::now();
    let warm = run_turbo(&mut machine, engine.get(), iters * 19 + 16);
    let warm_elapsed = t.elapsed();
    let warm_stats = engine.get().stats.clone();
    assert_eq!(warm.exit, cold.exit);
    assert_eq!(warm.instructions_executed, cold.instructions_executed);
    assert_eq!(machine.state, cold_state);
    assert_eq!(machine.fp, cold_fp);
    assert_eq!(cold_stats.retired, warm_stats.retired);
    assert_eq!(cold_stats.retired, iters * 19 + 6);
    assert_eq!(cold.instructions_executed, iters * 19 + 7);
    assert_eq!(cold_stats.general_steps, 1);
    assert_eq!(warm_stats.general_steps, 1);
    assert!(cold_stats.compiled_blocks > 0 && warm_stats.compiled_blocks == 0);
    println!(
        "fallback_range={fallback_range} iterations={iters} cold_ns={} warm_ns={} instructions={} retired={} compiled_cold={} compiled_warm={} general_cold={} general_warm={}",
        cold_elapsed.as_nanos(),
        warm_elapsed.as_nanos(),
        cold.instructions_executed,
        cold_stats.retired,
        cold_stats.compiled_blocks,
        warm_stats.compiled_blocks,
        cold_stats.general_steps,
        warm_stats.general_steps
    );
}

/// Independent synthetic SSE sum of squared differences; not a Geekbench copy.
#[test]
#[ignore = "synthetic performance screening; run under nice -5"]
fn object_remover_sse_fpsr_microbench() {
    object_remover_sse_fpsr_fixture(100_000);
}

#[test]
fn object_remover_sse_fpsr_fixture_smoke() {
    object_remover_sse_fpsr_fixture(2);
}

fn object_remover_sse_fpsr_fixture(iters: u64) {
    use std::time::Instant;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(R9, 0);
    asm.mov_imm(RDI, iters);
    let start = asm.bytes.len();
    for _ in 0..16 {
        for bytes in [
            &[0x0f, 0x10, 0x03][..],   // movups xmm0,[rbx]
            &[0x0f, 0x10, 0x4b, 0x10], // movups xmm1,[rbx+16]
            &[0x0f, 0x5c, 0xc1],       // subps xmm0,xmm1
            &[0x0f, 0x59, 0xc0],       // mulps xmm0,xmm0
            &[0x0f, 0x58, 0xe0],       // addps xmm4,xmm0
        ] {
            let decoded = decode_all(CODE, bytes).unwrap();
            assert_eq!(decoded.len(), 1);
            assert!(super::jit::admitted(&decoded[0], super::CodeMode::User));
            asm.raw(bytes);
        }
    }
    for _ in 0..4 {
        for bytes in [
            &[0xf3, 0x0f, 0x10, 0x03][..],
            &[0xf3, 0x0f, 0x5c, 0x43, 0x10],
            &[0xf3, 0x0f, 0x59, 0xc0],
            &[0xf3, 0x0f, 0x58, 0xe8],
        ] {
            let decoded = decode_all(CODE, bytes).unwrap();
            assert_eq!(decoded.len(), 1);
            assert!(super::jit::admitted(&decoded[0], super::CodeMode::User));
            asm.raw(bytes);
        }
    }
    asm.raw(&[0x49, 0xff, 0xc1, 0x49, 0x39, 0xf9]);
    let disp = start as i32 - (asm.bytes.len() as i32 + 6);
    asm.raw(&[0x0f, 0x85]);
    asm.raw(&disp.to_le_bytes());
    asm.hlt();
    let mut machine = Machine::new(0xa91);
    machine.code(CODE, &asm.bytes);
    machine.sse(29);
    machine.state.gpr[RBX as usize] = DATA;
    let mut left = Vec::new();
    for n in [2.0f32, -1.0, 4.0, 0.0] {
        left.extend_from_slice(&n.to_bits().to_le_bytes());
    }
    put(&machine.bus, DATA, &left);
    put(
        &machine.bus,
        DATA + 16,
        &1.0f32.to_bits().to_le_bytes().repeat(4),
    );
    let fp = machine.fp.as_mut().unwrap();
    fp.sse.mxcsr = 0x1f80;
    fp.sse.xmm[4] = [0; 16];
    fp.sse.xmm[5] = [0; 16];
    let initial_state = machine.state.clone();
    let initial_fp = machine.fp.clone();
    let initial_defined = machine.defined;
    let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
    let t = (iters > 2).then(Instant::now);
    let cold = run_turbo(&mut machine, engine.get(), iters * 99 + 10);
    let cold_elapsed = t.map(|t| t.elapsed());
    let cold_stats = engine.get().stats.clone();
    let cold_state = machine.state.clone();
    let cold_fp = machine.fp.clone();
    machine.state = initial_state;
    machine.fp = initial_fp;
    machine.defined = initial_defined;
    engine.get().stats = super::TurboStats::default();
    let t = (iters > 2).then(Instant::now);
    let warm = run_turbo(&mut machine, engine.get(), iters * 99 + 10);
    let warm_elapsed = t.map(|t| t.elapsed());
    let warm_stats = engine.get().stats.clone();
    assert_eq!(cold.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert_eq!(cold.exit, warm.exit);
    assert_eq!(cold.instructions_executed, iters * 99 + 3);
    assert_eq!(cold.instructions_executed, warm.instructions_executed);
    assert_eq!(machine.state, cold_state);
    assert_eq!(machine.fp, cold_fp);
    assert_eq!(cold_stats.retired, iters * 99 + 2);
    assert_eq!(cold_stats.retired, warm_stats.retired);
    assert_eq!(cold_stats.general_steps, 1);
    assert_eq!(warm_stats.general_steps, 1);
    assert!(cold_stats.compiled_blocks > 0 && warm_stats.compiled_blocks == 0);
    let fp = machine.fp.as_ref().unwrap();
    for (lane, square) in [1u64, 4, 9, 1].into_iter().enumerate() {
        assert_eq!(
            &fp.sse.xmm[4][lane * 4..lane * 4 + 4],
            &((16 * iters * square) as f32).to_bits().to_le_bytes()
        );
    }
    assert_eq!(
        &fp.sse.xmm[5][..4],
        &((4 * iters) as f32).to_bits().to_le_bytes()
    );
    assert_eq!(&fp.sse.xmm[5][4..], &[0; 12]);
    assert_eq!(machine.state.gpr[R9 as usize], iters);
    assert_eq!(fp.sse.mxcsr, 0x1f80);
    if let (Some(cold_elapsed), Some(warm_elapsed)) = (cold_elapsed, warm_elapsed) {
        println!(
            "cold_ns={} warm_ns={} iterations={} instructions={} retired={} general_cold={} general_warm={}",
            cold_elapsed.as_nanos(),
            warm_elapsed.as_nanos(),
            iters,
            cold.instructions_executed,
            cold_stats.retired,
            cold_stats.general_steps,
            warm_stats.general_steps
        );
    }
}

#[test]
fn object_remover_single32_gates_user_tso_and_faults_match_general() {
    for (prefix, opcode) in [
        (&[][..], 0x5c),
        (&[0xf3][..], 0x58),
        (&[0xf3][..], 0x59),
        (&[0xf3][..], 0x5c),
    ] {
        for user in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                for (mxcsr, expected_native) in [
                    (0x1f80, true),
                    (0x1f00, false),
                    (0x1e80, false),
                    (0x1fc0, false),
                    (0x9f80, false),
                ] {
                    let mut code = prefix.to_vec();
                    code.extend_from_slice(&[0x0f, opcode, 0xc1]);
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, &code);
                        machine.sse(29);
                        machine.fp_sse_declared = true;
                        let fp = machine.fp.as_mut().unwrap();
                        fp.sse.mxcsr = mxcsr;
                        fp.sse.xmm[0] = [0; 16];
                        fp.sse.xmm[1] = [0; 16];
                        fp.sse.xmm[0][..4].copy_from_slice(&1.0f32.to_bits().to_le_bytes());
                        fp.sse.xmm[1][..4].copy_from_slice(&1.0f32.to_bits().to_le_bytes());
                        fp.sse.ymm_hi[0] = [0xa5; 16];
                    };
                    let mut case = Case::new("single32 gates", 29, &prepare)
                        .program(&code)
                        .budget(1)
                        .calls(1)
                        .fresh()
                        .memory_order(order);
                    if user {
                        case = case.user();
                    }
                    let out = case.check();
                    assert_eq!(
                        out.stats.retired,
                        u64::from(expected_native),
                        "prefix={prefix:?} op={opcode:x} mxcsr={mxcsr:x}"
                    );
                }
                let mut code = vec![0x90];
                code.extend_from_slice(prefix);
                code.extend_from_slice(&[0x0f, opcode, 0x05, 0, 0, 0, 0]);
                let n = code.len();
                code[n - 4..].copy_from_slice(
                    &((UNMAPPED as i64 - (CODE + n as u64) as i64) as i32).to_le_bytes(),
                );
                code.push(0xf4);
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(29);
                    machine.fp_sse_declared = true;
                    machine.idt();
                };
                let mut case = Case::new("single32 fault", 29, &prepare)
                    .program(&code)
                    .fresh()
                    .memory_order(order);
                if user {
                    case = case.user();
                }
                let out = case.check();
                assert!(out.report.delivered.1 > 0);
                assert_generated(&out, "single32 fault");
            }
        }
    }
}

#[test]
fn object_remover_single32_dirty_home_flags_and_replay_match_general() {
    for (prefix, opcode) in [
        (&[][..], 0x5c),
        (&[0xf3][..], 0x58),
        (&[0xf3][..], 0x59),
        (&[0xf3][..], 0x5c),
    ] {
        for equal in [false, true] {
            for exceptional in [false, true] {
                for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                    let mut code = vec![0x48, 0x39, 0xd8, 0x0f, 0x28, 0xc2];
                    code.extend_from_slice(prefix);
                    code.extend_from_slice(&[0x0f, opcode, 0xc1, 0x0f, 0x94, 0xc2]);
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, &code);
                        machine.sse(29);
                        machine.fp_sse_declared = true;
                        machine.state.gpr[RAX as usize] = 1;
                        machine.state.gpr[RBX as usize] = if equal { 1 } else { 2 };
                        let fp = machine.fp.as_mut().unwrap();
                        fp.sse.mxcsr = 0x1f80;
                        let lhs = if exceptional {
                            0x7f7f_ffffu32
                        } else {
                            0x3f80_0000u32
                        };
                        let rhs = if exceptional {
                            if opcode == 0x5c {
                                0xff7f_ffffu32
                            } else {
                                0x7f7f_ffffu32
                            }
                        } else {
                            0x3f80_0000u32
                        };
                        fp.sse.xmm[2] = lhs.to_le_bytes().repeat(4).try_into().unwrap();
                        fp.sse.xmm[1] = rhs.to_le_bytes().repeat(4).try_into().unwrap();
                        fp.sse.ymm_hi[0] = [0xa5; 16];
                    };
                    let out = Case::new("dirty flags replay", 29, &prepare)
                        .program(&code)
                        .budget(4)
                        .calls(1)
                        .fresh()
                        .memory_order(order)
                        .check();
                    assert_eq!(out.turbo.state.gpr[RDX as usize] & 0xff, u64::from(equal));
                    if exceptional {
                        assert!(out.stats.general_steps > 0, "op={opcode:x}");
                    } else {
                        assert_eq!(out.stats.retired, 4);
                    }
                }
            }
        }
    }
}

#[test]
fn hdr_profile_mxcsr_controls_are_per_site_and_exclude_sticky_bits() {
    use super::profile::{Refusal, SlowProfile, SlowReason};
    let insn = decode_all(CODE, &[0xf3, 0x0f, 0x58, 0xc1]).unwrap()[0];
    let slow = Some((CODE, 3, SlowReason::Refused(Refusal::Check), Some(insn)));
    let mut profile = SlowProfile::new(false);
    assert!(!profile.wants_hdr_mxcsr(slow));
    profile.enable_hdr_mxcsr();
    assert!(profile.wants_hdr_mxcsr(slow));
    assert!(!profile.wants_hdr_mxcsr(Some((CODE, 3, SlowReason::NoTemplate, Some(insn)))));
    for value in [Some(0x1f80), Some(0x1fbf), Some(0x9fc0), None] {
        profile.leave(super::TurboExit::Slow, slow);
        profile.record_hdr_mxcsr(CODE, 3, insn, value);
    }
    let report = profile.report_decoded(40);
    assert!(report.contains("0x00001f80 2"));
    assert!(report.contains("0x00009fc0 1"));
    assert!(report.contains("missing 1"));
    assert!(report.contains("not cause"));
    assert!(
        !SlowProfile::new(false)
            .report_decoded(40)
            .contains("hdr mxcsr")
    );
}

#[test]
fn hdr_profile_refusal_keeps_guest_state_unchanged() {
    let code = [0xf3, 0x0f, 0x58, 0xc1, 0xf4];
    let make = || {
        let mut machine = Machine::new(0xa94);
        machine.code(CODE, &code);
        machine.sse(29);
        machine.fp_sse_declared = true;
        let fp = machine.fp.as_mut().unwrap();
        fp.sse.mxcsr = 0x9fc1; // FTZ + DAZ, sticky invalid
        fp.sse.xmm[0][..4].copy_from_slice(&1u32.to_le_bytes()); // DAZ input requires replay
        fp.sse.xmm[1][..4].copy_from_slice(&2.0f32.to_bits().to_le_bytes());
        fp.sse.ymm_hi[0] = [0xa5; 16];
        machine
    };
    let mut plain = make();
    let mut profiled = make();
    let mut a = Engine::fresh(&plain, super::MemoryOrder::Relaxed);
    let mut b = Engine::fresh(&profiled, super::MemoryOrder::Relaxed);
    b.get().enable_hdr_window_profile();
    let ar = run_turbo(&mut plain, a.get(), 2);
    let br = run_turbo(&mut profiled, b.get(), 2);
    assert_eq!(ar.exit, br.exit);
    assert_eq!(ar.instructions_executed, br.instructions_executed);
    assert_eq!(plain.state, profiled.state);
    assert_eq!(plain.fp, profiled.fp);
    let report = b
        .get()
        .finish_window_profile(std::time::Instant::now())
        .unwrap();
    assert!(report.contains("0x00009fc0 1"), "{report}");
}

/// Prototype: legacy scalar Add/Mul/Sub with DAZ=FTZ=1, compared with general step.
#[test]
fn hdr_scalar_daz_ftz_matches_general_and_replays_boundaries() {
    for (prefix, bytes) in [(&[0xf3][..], 4usize), (&[0xf2][..], 8usize)] {
        let values: &[(u64, u64, bool)] = if bytes == 4 {
            &[
                (0x3f80_0000, 0x4000_0000, true),  // normal
                (0x0000_0001, 0x3f80_0000, false), // denormal input
                (0x8000_0001, 0x3f80_0000, false),
                (0x7fc0_1234, 0x3f80_0000, false), // qNaN
                (0x7f80_0001, 0x3f80_0000, false), // sNaN
                (0x0080_0000, 0x3f80_0000, false), // min normal times one
                (0x7f7f_ffff, 0x7f7f_ffff, false), // overflow
                (0x3f80_0000, 0x3380_0000, true),  // inexact
                (0x7f80_0000, 0xff80_0000, false), // infinity / invalid
                (0x0000_0000, 0x8000_0000, false), // signed zero
                (0x0080_0000, 0x3f7f_ffff, false), // tiny rounds to min normal
                (0x3f80_0000, 0x3f80_0000, false), // cancellation
                (0x7fc0_1234, 0x0000_0001, false), // NaN and denormal, both orders
                (0x0000_0001, 0x7fc0_1234, false),
            ]
        } else {
            &[
                (0x3ff0_0000_0000_0000, 0x4000_0000_0000_0000, true),
                (1, 0x3ff0_0000_0000_0000, false),
                (0x8000_0000_0000_0001, 0x3ff0_0000_0000_0000, false),
                (0x7ff8_0000_0000_1234, 0x3ff0_0000_0000_0000, false),
                (0x7ff0_0000_0000_0001, 0x3ff0_0000_0000_0000, false),
                (0x0010_0000_0000_0000, 0x3ff0_0000_0000_0000, false),
                (0x7fef_ffff_ffff_ffff, 0x7fef_ffff_ffff_ffff, false),
                (0x3ff0_0000_0000_0000, 0x3ca0_0000_0000_0000, true),
                (0x7ff0_0000_0000_0000, 0xfff0_0000_0000_0000, false),
                (0, 0x8000_0000_0000_0000, false),
                (0x0010_0000_0000_0000, 0x3fef_ffff_ffff_ffff, false),
                (0x3ff0_0000_0000_0000, 0x3ff0_0000_0000_0000, false),
                (0x7ff8_0000_0000_1234, 1, false),
                (1, 0x7ff8_0000_0000_1234, false),
            ]
        };
        for opcode in [0x58, 0x59, 0x5c] {
            for memory in [false, true] {
                for rounding in 0..4u32 {
                    for (index, &(lhs, rhs, _)) in values.iter().enumerate() {
                        let mut code = prefix.to_vec();
                        code.extend_from_slice(&[0x0f, opcode]);
                        if memory {
                            code.extend_from_slice(&[0x05, 0, 0, 0, 0]);
                            let n = code.len();
                            code[n - 4..].copy_from_slice(
                                &((DATA_PTR as i64 - (CODE + n as u64) as i64) as i32)
                                    .to_le_bytes(),
                            );
                        } else {
                            code.push(0xc1);
                        }
                        let prepare = |machine: &mut Machine| {
                            machine.code(CODE, &code);
                            machine.sse(29);
                            machine.fp_sse_declared = true;
                            let fp = machine.fp.as_mut().unwrap();
                            fp.sse.mxcsr = 0x9fc0 | (rounding << 13) | 0x23;
                            fp.sse.xmm[0] = [0xa5; 16];
                            fp.sse.xmm[1] = [0x5a; 16];
                            fp.sse.ymm_hi[0] = [0x96; 16];
                            fp.sse.xmm[0][..bytes].copy_from_slice(&lhs.to_le_bytes()[..bytes]);
                            fp.sse.xmm[1][..bytes].copy_from_slice(&rhs.to_le_bytes()[..bytes]);
                            put(&machine.bus, DATA_PTR, &rhs.to_le_bytes()[..bytes]);
                        };
                        let out = Case::new("HDR scalar DAZ FTZ", 29, &prepare)
                            .program(&code)
                            .budget(1)
                            .calls(1)
                            .fresh()
                            .memory_order(if memory {
                                super::MemoryOrder::Tso
                            } else {
                                super::MemoryOrder::Relaxed
                            })
                            .user()
                            .check();
                        if index == 0 {
                            assert_eq!(
                                out.stats.retired, 1,
                                "normal must use native op={opcode:x} bytes={bytes}"
                            );
                        }
                        if matches!(index, 1 | 2 | 3 | 4 | 9 | 12 | 13)
                            || (index == 5 && opcode == 0x59)
                            || index == 6
                            || (index == 10 && opcode == 0x59)
                            || (index == 11 && opcode == 0x5c)
                        {
                            assert_eq!(
                                out.stats.retired, 0,
                                "unsafe case must replay op={opcode:x} bytes={bytes} case={index}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn hdr_dual_mode_does_not_extend_other_fp_forms() {
    for (name, code) in [
        ("packed add", &[0x0f, 0x58, 0xc1][..]),
        ("packed double add", &[0x66, 0x0f, 0x58, 0xc1]),
        ("VEX scalar add", &[0xc5, 0xfa, 0x58, 0xc1]),
        ("VEX scalar double add", &[0xc5, 0xfb, 0x58, 0xc1]),
        ("scalar divide", &[0xf3, 0x0f, 0x5e, 0xc1]),
        ("scalar min", &[0xf3, 0x0f, 0x5d, 0xc1]),
        ("scalar convert", &[0xf3, 0x0f, 0x5a, 0xc1]),
    ] {
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, code);
            machine.sse(29);
            machine.fp_sse_declared = true;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x9fc0;
            for lane in fp.sse.xmm[0].chunks_exact_mut(8) {
                lane.copy_from_slice(&1.0f64.to_bits().to_le_bytes());
            }
            for lane in fp.sse.xmm[1].chunks_exact_mut(8) {
                lane.copy_from_slice(&2.0f64.to_bits().to_le_bytes());
            }
            fp.sse.xmm[0][..4].copy_from_slice(&1.0f32.to_bits().to_le_bytes());
            fp.sse.xmm[1][..4].copy_from_slice(&2.0f32.to_bits().to_le_bytes());
        };
        let out = Case::new(name, 29, &prepare)
            .program(code)
            .budget(1)
            .calls(1)
            .fresh()
            .check();
        assert_eq!(
            out.stats.retired, 0,
            "{name} must not gain dual-mode native execution"
        );
    }
}

#[test]
fn hdr_scalar_daz_ftz_result_exponent_boundary() {
    for (prefix, bytes, cases) in [
        (
            0xf3,
            4usize,
            [
                (0x0080_0000u64, 0x3f00_0000u64, false),
                (0x00c0_0000, 0x3f80_0000, false),
                (0x00ff_ffff, 0x3f80_0000, false),
                (0x0100_0000, 0x3f80_0000, true),
            ],
        ),
        (
            0xf2,
            8usize,
            [
                (0x0010_0000_0000_0000u64, 0x3fe0_0000_0000_0000u64, false),
                (0x0018_0000_0000_0000, 0x3ff0_0000_0000_0000, false),
                (0x001f_ffff_ffff_ffff, 0x3ff0_0000_0000_0000, false),
                (0x0020_0000_0000_0000, 0x3ff0_0000_0000_0000, true),
            ],
        ),
    ] {
        for (lhs, rhs, native) in cases {
            for memory in [false, true] {
                let mut code = vec![prefix, 0x0f, 0x59];
                if memory {
                    code.extend_from_slice(&[0x05, 0, 0, 0, 0]);
                    let n = code.len();
                    code[n - 4..].copy_from_slice(
                        &((DATA_PTR as i64 - (CODE + n as u64) as i64) as i32).to_le_bytes(),
                    );
                } else {
                    code.push(0xc1);
                }
                let prepare = |machine: &mut Machine| {
                    machine.code(CODE, &code);
                    machine.sse(29);
                    machine.fp_sse_declared = true;
                    let fp = machine.fp.as_mut().unwrap();
                    fp.sse.mxcsr = 0x9fc0;
                    fp.sse.xmm[0][..bytes].copy_from_slice(&lhs.to_le_bytes()[..bytes]);
                    fp.sse.xmm[1][..bytes].copy_from_slice(&rhs.to_le_bytes()[..bytes]);
                    put(&machine.bus, DATA_PTR, &rhs.to_le_bytes()[..bytes]);
                };
                let out = Case::new("HDR result exponent boundary", 29, &prepare)
                    .program(&code)
                    .budget(1)
                    .calls(1)
                    .fresh()
                    .check();
                assert_eq!(
                    out.stats.retired,
                    u64::from(native),
                    "lhs={lhs:x} rhs={rhs:x} memory={memory}"
                );
            }
        }
    }
}

#[test]
fn hdr_scalar_daz_ftz_gates_faults_alias_and_flags_match_general() {
    for (prefix, bytes) in [(&[0xf3][..], 4usize), (&[0xf2][..], 8usize)] {
        for opcode in [0x58, 0x59, 0x5c] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                for user in [false, true] {
                    for (mxcsr, native) in [
                        (0x1f80, true),
                        (0x9fc0, true),
                        (0x9f80, false),
                        (0x1fc0, false),
                        (0x9f40, false),
                        (0x19fc0, false),
                    ] {
                        let mut code = prefix.to_vec();
                        code.extend_from_slice(&[0x0f, opcode, 0xc1]);
                        let prepare = |machine: &mut Machine| {
                            machine.code(CODE, &code);
                            machine.sse(29);
                            machine.fp_sse_declared = true;
                            let fp = machine.fp.as_mut().unwrap();
                            fp.sse.mxcsr = mxcsr;
                            let one = if bytes == 4 {
                                u64::from(1.0f32.to_bits())
                            } else {
                                1.0f64.to_bits()
                            };
                            let two = if bytes == 4 {
                                u64::from(2.0f32.to_bits())
                            } else {
                                2.0f64.to_bits()
                            };
                            fp.sse.xmm[0][..bytes].copy_from_slice(&one.to_le_bytes()[..bytes]);
                            fp.sse.xmm[1][..bytes].copy_from_slice(&two.to_le_bytes()[..bytes]);
                            fp.sse.ymm_hi[0] = [0xa5; 16];
                        };
                        let mut case = Case::new("HDR gate", 29, &prepare)
                            .program(&code)
                            .budget(1)
                            .calls(1)
                            .fresh()
                            .memory_order(order);
                        if user {
                            case = case.user();
                        }
                        let out = case.check();
                        assert_eq!(
                            out.stats.retired,
                            u64::from(native),
                            "mxcsr={mxcsr:x} opcode={opcode:x}"
                        );
                    }
                    let mut code = vec![0x90];
                    code.extend_from_slice(prefix);
                    code.extend_from_slice(&[0x0f, opcode, 0x05, 0, 0, 0, 0]);
                    let n = code.len();
                    code[n - 4..].copy_from_slice(
                        &((UNMAPPED as i64 - (CODE + n as u64) as i64) as i32).to_le_bytes(),
                    );
                    code.push(0xf4);
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, &code);
                        machine.sse(29);
                        machine.fp_sse_declared = true;
                        machine.fp.as_mut().unwrap().sse.mxcsr = 0x9fc0;
                        machine.idt();
                    };
                    let mut case = Case::new("HDR fault", 29, &prepare)
                        .program(&code)
                        .fresh()
                        .memory_order(order);
                    if user {
                        case = case.user();
                    }
                    let out = case.check();
                    assert!(out.report.delivered.1 > 0);
                    assert_generated(&out, "HDR fault");
                    for alias in [false, true] {
                        for exceptional in [false, true] {
                            let mut code = vec![0x48, 0x39, 0xd8, 0x0f, 0x28, 0xc2];
                            code.extend_from_slice(prefix);
                            code.extend_from_slice(&[
                                0x0f,
                                opcode,
                                if alias { 0xc0 } else { 0xc1 },
                                0x0f,
                                0x94,
                                0xc2,
                            ]);
                            let prepare = |machine: &mut Machine| {
                                machine.code(CODE, &code);
                                machine.sse(29);
                                machine.fp_sse_declared = true;
                                machine.state.gpr[RAX as usize] = 1;
                                machine.state.gpr[RBX as usize] = 1;
                                let fp = machine.fp.as_mut().unwrap();
                                fp.sse.mxcsr = 0x9fc0;
                                fp.sse.xmm[2] = [0xa5; 16];
                                fp.sse.ymm_hi[0] = [0x96; 16];
                                let lhs = if bytes == 4 {
                                    if exceptional {
                                        0x7f7f_ffffu64
                                    } else {
                                        u64::from(1.0f32.to_bits())
                                    }
                                } else if exceptional {
                                    0x7fef_ffff_ffff_ffff
                                } else {
                                    1.0f64.to_bits()
                                };
                                let rhs = if bytes == 4 {
                                    if exceptional && opcode == 0x5c {
                                        0xff7f_ffffu64
                                    } else if exceptional {
                                        0x7f7f_ffffu64
                                    } else {
                                        u64::from(2.0f32.to_bits())
                                    }
                                } else if exceptional && opcode == 0x5c {
                                    0xffef_ffff_ffff_ffff
                                } else if exceptional {
                                    0x7fef_ffff_ffff_ffff
                                } else {
                                    2.0f64.to_bits()
                                };
                                fp.sse.xmm[2][..bytes].copy_from_slice(&lhs.to_le_bytes()[..bytes]);
                                fp.sse.xmm[1][..bytes].copy_from_slice(&rhs.to_le_bytes()[..bytes]);
                            };
                            let mut case = Case::new("HDR dirty flags", 29, &prepare)
                                .program(&code)
                                .budget(4)
                                .calls(1)
                                .fresh()
                                .memory_order(order);
                            if user {
                                case = case.user();
                            }
                            let out = case.check();
                            assert_eq!(out.turbo.state.gpr[RDX as usize] & 0xff, 1);
                            if exceptional && (!alias || opcode != 0x5c) {
                                assert!(out.stats.general_steps > 0);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn hdr_scalar_native_result_survives_cold_atomic_helper() {
    for (prefix, bytes) in [(0xf3, 4usize), (0xf2, 8usize)] {
        let cold = DATA + 0x6000;
        let mut asm = Asm::new(CODE);
        asm.raw(&[prefix, 0x0f, 0x58, 0xc1]); // add scalar xmm0, xmm1
        asm.raw(&[0xf0, 0x48, 0x01, 0x0b]); // lock add [rbx], rcx
        asm.raw(&[0xf3, 0x0f, 0x7f, 0x06]); // movdqu [rsi], xmm0
        asm.hlt();
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &asm.bytes);
            machine.sse(29);
            machine.fp_sse_declared = true;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x9fc0;
            fp.sse.xmm[0] = [0xa5; 16];
            fp.sse.xmm[1] = [0x5a; 16];
            let (lhs, rhs) = if bytes == 4 {
                (u64::from(1.5f32.to_bits()), u64::from(2.0f32.to_bits()))
            } else {
                (1.5f64.to_bits(), 2.0f64.to_bits())
            };
            fp.sse.xmm[0][..bytes].copy_from_slice(&lhs.to_le_bytes()[..bytes]);
            fp.sse.xmm[1][..bytes].copy_from_slice(&rhs.to_le_bytes()[..bytes]);
            machine.state.gpr[Register::Rbx as usize] = cold;
            machine.state.gpr[Register::Rcx as usize] = 1;
            machine.state.gpr[Register::Rsi as usize] = DATA_PTR;
            put_qword(&machine.bus, cold, 0x11);
        };
        for budget in [2, 4] {
            let mut reference = Machine::new(0x531);
            let mut turbo = Machine::new(0x531);
            prepare(&mut reference);
            prepare(&mut turbo);
            let mut engine = TurboEngine::new_for_vcpu_order(
                0,
                super::MemoryOrder::Tso,
                super::test_arena().expect("test arena"),
            )
            .expect("turbo engine");
            engine.test_atomic_helper_clobbers_v16 = true;
            let left = run_reference(&mut reference, budget);
            let right = run_turbo(&mut turbo, &mut engine, budget);
            assert_eq!(
                difference(&reference, &turbo, &view(&left), &view(&right)),
                None,
                "bytes={bytes} budget={budget}"
            );
            assert!(
                engine.stats.helper_writes > 0,
                "cold atomic helper: {:?}",
                engine.stats
            );
            assert_eq!(engine.stats.retired, if budget == 2 { 2 } else { 3 });
            assert_eq!(engine.stats.general_steps, u64::from(budget == 4));
            let fp = turbo.fp.as_ref().unwrap();
            let result = if bytes == 4 {
                u64::from(3.5f32.to_bits())
            } else {
                3.5f64.to_bits()
            };
            assert_eq!(&fp.sse.xmm[0][..bytes], &result.to_le_bytes()[..bytes]);
            assert_eq!(&fp.sse.xmm[0][bytes..], &[0xa5; 16][bytes..]);
            if budget == 4 {
                assert_eq!(turbo.state.activity, Some(CpuActivity::Halted));
                assert_eq!(get_qword(&turbo.bus, cold), 0x12);
                assert_eq!(
                    get_qword(&turbo.bus, DATA_PTR),
                    get_qword(&reference.bus, DATA_PTR)
                );
                assert_eq!(
                    get_qword(&turbo.bus, DATA_PTR + 8),
                    get_qword(&reference.bus, DATA_PTR + 8)
                );
            }
        }
    }
}

#[test]
fn hdr_scalar_warm_memory_replay_restores_dirty_home() {
    for (prefix, bytes) in [(0xf3, 4usize), (0xf2, 8usize)] {
        let output = DATA + 0x5000;
        let mut asm = Asm::new(CODE);
        asm.raw(&[prefix, 0x0f, 0x10, 0x17]); // movs{s,d} xmm2, [rdi] warms the read TLB
        asm.raw(&[0x0f, 0x28, 0xc2]); // movaps xmm0, xmm2 (dirty home)
        asm.raw(&[prefix, 0x0f, 0x59, 0x07]); // multiply by same memory, replay at tiny result
        asm.raw(&[0xf3, 0x0f, 0x7f, 0x06]); // movdqu [rsi], xmm0
        asm.hlt();
        let prepare = |machine: &mut Machine| {
            machine.code(CODE, &asm.bytes);
            machine.sse(29);
            machine.fp_sse_declared = true;
            machine.state.gpr[Register::Rdi as usize] = DATA_PTR;
            machine.state.gpr[Register::Rsi as usize] = output;
            let fp = machine.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x9fc0;
            fp.sse.xmm[2] = [0xa5; 16];
            let min_normal = if bytes == 4 {
                0x0080_0000u64
            } else {
                0x0010_0000_0000_0000
            };
            put(&machine.bus, DATA_PTR, &min_normal.to_le_bytes()[..bytes]);
        };
        let mut reference = Machine::new(0x531);
        let mut turbo = Machine::new(0x531);
        prepare(&mut reference);
        prepare(&mut turbo);
        let mut engine = TurboEngine::new_for_vcpu_order(
            0,
            super::MemoryOrder::Tso,
            super::test_arena().expect("test arena"),
        )
        .expect("turbo engine");
        let left = run_reference(&mut reference, 1);
        let right = run_turbo(&mut turbo, &mut engine, 1);
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None
        );
        assert!(engine.stats.tlb_fills > 0 && engine.stats.helper_reads > 0);
        let reads = engine.stats.helper_reads;
        let left = run_reference(&mut reference, 4);
        let right = run_turbo(&mut turbo, &mut engine, 4);
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None,
            "bytes={bytes}"
        );
        assert_eq!(
            engine.stats.helper_reads, reads,
            "second load should hit the warmed TLB"
        );
        assert_eq!(
            engine.stats.retired, 3,
            "load, dirty MOVAPS and store must run natively"
        );
        assert_eq!(
            engine.stats.general_steps, 2,
            "tiny multiply and HLT must use the general step"
        );
        assert_eq!(turbo.state.activity, Some(CpuActivity::Halted));
        assert_eq!(
            get_qword(&turbo.bus, output),
            get_qword(&reference.bus, output)
        );
        assert_eq!(
            get_qword(&turbo.bus, output + 8),
            get_qword(&reference.bus, output + 8)
        );
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn hdr_scalar_memory_replay_keeps_dirty_home_and_live_flags() {
    for (prefix, bytes) in [(0xf3, 4usize), (0xf2, 8usize)] {
        for opcode in [0x58, 0x59, 0x5c] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                for equal in [false, true] {
                    let mut code = vec![
                        0x48, 0x39, 0xd8, 0x0f, 0x28, 0xc2, prefix, 0x0f, opcode, 0x05, 0, 0, 0, 0,
                    ];
                    let n = code.len();
                    code[n - 4..].copy_from_slice(
                        &((DATA_PTR as i64 - (CODE + n as u64) as i64) as i32).to_le_bytes(),
                    );
                    code.extend_from_slice(&[0x0f, 0x94, 0xc2]);
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, &code);
                        machine.sse(29);
                        machine.fp_sse_declared = true;
                        machine.state.gpr[RAX as usize] = 1;
                        machine.state.gpr[RBX as usize] = if equal { 1 } else { 2 };
                        let fp = machine.fp.as_mut().unwrap();
                        fp.sse.mxcsr = 0x9fc0;
                        fp.sse.xmm[2] = [0xa5; 16];
                        fp.sse.ymm_hi[0] = [0x96; 16];
                        let lhs = if bytes == 4 {
                            0x7f7f_ffffu64
                        } else {
                            0x7fef_ffff_ffff_ffffu64
                        };
                        let rhs = if opcode == 0x5c {
                            lhs | (1u64 << (bytes * 8 - 1))
                        } else {
                            lhs
                        };
                        fp.sse.xmm[2][..bytes].copy_from_slice(&lhs.to_le_bytes()[..bytes]);
                        put(&machine.bus, DATA_PTR, &rhs.to_le_bytes()[..bytes]);
                    };
                    let out = Case::new("HDR memory replay dirty flags", 29, &prepare)
                        .program(&code)
                        .budget(4)
                        .calls(1)
                        .fresh()
                        .memory_order(order)
                        .check();
                    assert_eq!(out.turbo.state.gpr[RDX as usize] & 0xff, u64::from(equal));
                    assert!(out.stats.general_steps > 0);
                }
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn hdr_scalar_daz_ftz_preserves_host_fp_state_on_commit_and_replay() {
    use std::arch::asm;
    struct Restore(u64, u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) self.0, in(reg) self.1, options(nostack));
            }
        }
    }
    let (old_fpcr, old_fpsr): (u64, u64);
    unsafe {
        asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) old_fpcr, out(reg) old_fpsr, options(nostack));
    }
    let _restore = Restore(old_fpcr, old_fpsr);
    for (prefix, bytes) in [(&[0xf3][..], 4usize), (&[0xf2][..], 8usize)] {
        for opcode in [0x58, 0x59, 0x5c] {
            for exceptional in [false, true] {
                for seeded in [0u64, (1u64 << 27) | 0x9f] {
                    let mut code = prefix.to_vec();
                    code.extend_from_slice(&[0x0f, opcode, 0xc1]);
                    let prepare = |machine: &mut Machine| {
                        machine.code(CODE, &code);
                        machine.sse(29);
                        machine.fp_sse_declared = true;
                        let fp = machine.fp.as_mut().unwrap();
                        fp.sse.mxcsr = 0x9fe3;
                        fp.sse.xmm[0] = [0xa5; 16];
                        fp.sse.xmm[1] = [0x5a; 16];
                        fp.sse.ymm_hi[0] = [0x96; 16];
                        let lhs = if bytes == 4 {
                            if exceptional {
                                1u64
                            } else {
                                u64::from(1.0f32.to_bits())
                            }
                        } else if exceptional {
                            1
                        } else {
                            1.0f64.to_bits()
                        };
                        let rhs = if bytes == 4 {
                            u64::from(2.0f32.to_bits())
                        } else {
                            2.0f64.to_bits()
                        };
                        fp.sse.xmm[0][..bytes].copy_from_slice(&lhs.to_le_bytes()[..bytes]);
                        fp.sse.xmm[1][..bytes].copy_from_slice(&rhs.to_le_bytes()[..bytes]);
                    };
                    unsafe {
                        asm!("msr fpcr, {0}", "msr fpsr, {1}", in(reg) 1u64<<22, in(reg) seeded, options(nostack));
                    }
                    let (before_fpcr, before_fpsr): (u64, u64);
                    unsafe {
                        asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) before_fpcr,out(reg) before_fpsr,options(nostack));
                    }
                    let out = Case::new("HDR host FP state", 29, &prepare)
                        .program(&code)
                        .budget(1)
                        .calls(1)
                        .fresh()
                        .check();
                    let (after_fpcr, after_fpsr): (u64, u64);
                    unsafe {
                        asm!("mrs {0}, fpcr", "mrs {1}, fpsr", out(reg) after_fpcr,out(reg) after_fpsr,options(nostack));
                    }
                    assert_eq!((before_fpcr, before_fpsr), (after_fpcr, after_fpsr));
                    assert_eq!(out.stats.retired, u64::from(!exceptional));
                }
            }
        }
    }
}

/// Synthetic scalar HDR-inspired recurrence; no copied guest workload.
#[test]
#[ignore = "synthetic performance screening; run under nice -5"]
fn hdr_scalar_daz_ftz_microbench() {
    let mode =
        std::env::var("OD_HDR_SCALAR_MODE").expect("set OD_HDR_SCALAR_MODE to dual or normal");
    let dual = match mode.as_str() {
        "dual" => true,
        "normal" => false,
        _ => panic!("invalid mode"),
    };
    let native = match std::env::var("OD_HDR_EXPECT_NATIVE").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => panic!("set OD_HDR_EXPECT_NATIVE to 0 or 1"),
    };
    assert!(dual || native);
    hdr_scalar_daz_ftz_fixture(50_000, dual, Some(native));
}

#[test]
fn hdr_scalar_daz_ftz_fixture_smoke() {
    hdr_scalar_daz_ftz_fixture(2, false, Some(true));
    hdr_scalar_daz_ftz_fixture(2, true, None);
}

fn hdr_scalar_daz_ftz_fixture(iters: u64, dual: bool, expected_native: Option<bool>) {
    use std::time::Instant;
    let mut asm = Asm::new(CODE);
    asm.mov_imm(R9, 0);
    asm.mov_imm(RDI, iters);
    let start = asm.bytes.len();
    for _ in 0..8 {
        for bytes in [
            &[0xf3, 0x0f, 0x5c, 0x03][..],   // subss xmm0,[rbx]
            &[0xf3, 0x0f, 0x59, 0xc1],       // mulss xmm0,xmm1
            &[0xf3, 0x0f, 0x58, 0x43, 0x04], // addss xmm0,[rbx+4]
            &[0xf2, 0x0f, 0x5c, 0x53, 0x08], // subsd xmm2,[rbx+8]
            &[0xf2, 0x0f, 0x59, 0xd3],       // mulsd xmm2,xmm3
            &[0xf2, 0x0f, 0x58, 0x53, 0x10], // addsd xmm2,[rbx+16]
        ] {
            let decoded = decode_all(CODE, bytes).unwrap();
            assert_eq!(decoded.len(), 1);
            assert!(super::jit::admitted(&decoded[0], super::CodeMode::User));
            asm.raw(bytes);
        }
    }
    asm.raw(&[0x49, 0xff, 0xc1, 0x49, 0x39, 0xf9]);
    let disp = start as i32 - (asm.bytes.len() as i32 + 6);
    asm.raw(&[0x0f, 0x85]);
    asm.raw(&disp.to_le_bytes());
    asm.hlt();
    let mut machine = Machine::new(0xa96);
    machine.code(CODE, &asm.bytes);
    machine.sse(29);
    machine.fp_sse_declared = true;
    machine.state.gpr[RBX as usize] = DATA;
    let mut input = Vec::new();
    input.extend_from_slice(&1.0f32.to_bits().to_le_bytes());
    input.extend_from_slice(&5.0f32.to_bits().to_le_bytes());
    input.extend_from_slice(&2.0f64.to_bits().to_le_bytes());
    input.extend_from_slice(&12.0f64.to_bits().to_le_bytes());
    put(&machine.bus, DATA, &input);
    let fp = machine.fp.as_mut().unwrap();
    fp.sse.mxcsr = if dual { 0x9fc0 } else { 0x1f80 };
    fp.sse.xmm[0] = [0xa5; 16];
    fp.sse.xmm[1] = [0x5a; 16];
    fp.sse.xmm[2] = [0x96; 16];
    fp.sse.xmm[3] = [0x69; 16];
    fp.sse.ymm_hi[0] = [0x35; 16];
    fp.sse.ymm_hi[2] = [0x53; 16];
    fp.sse.xmm[0][..4].copy_from_slice(&3.0f32.to_bits().to_le_bytes());
    fp.sse.xmm[1][..4].copy_from_slice(&(-1.0f32).to_bits().to_le_bytes());
    fp.sse.xmm[2][..8].copy_from_slice(&7.0f64.to_bits().to_le_bytes());
    fp.sse.xmm[3][..8].copy_from_slice(&(-1.0f64).to_bits().to_le_bytes());
    let initial_state = machine.state.clone();
    let initial_fp = machine.fp.clone();
    let initial_defined = machine.defined;
    let mut engine = Engine::fresh(&machine, super::MemoryOrder::Relaxed);
    let t = (iters > 2).then(Instant::now);
    let cold = run_turbo(&mut machine, engine.get(), iters * 51 + 10);
    let cold_elapsed = t.map(|t| t.elapsed());
    let cold_stats = engine.get().stats.clone();
    let cold_state = machine.state.clone();
    let cold_fp = machine.fp.clone();
    machine.state = initial_state.clone();
    machine.fp = initial_fp.clone();
    machine.defined = initial_defined;
    engine.get().stats = super::TurboStats::default();
    let t = (iters > 2).then(Instant::now);
    let warm = run_turbo(&mut machine, engine.get(), iters * 51 + 10);
    let warm_elapsed = t.map(|t| t.elapsed());
    let warm_stats = engine.get().stats.clone();
    assert_eq!(cold.exit, PagedCpl0SetExit::Run(RunExit::Halted));
    assert_eq!(warm.exit, cold.exit);
    assert_eq!(cold.instructions_executed, iters * 51 + 3);
    assert_eq!(warm.instructions_executed, cold.instructions_executed);
    assert_eq!(machine.state, cold_state);
    assert_eq!(machine.fp, cold_fp);
    assert_eq!(cold_stats.retired, warm_stats.retired);
    assert_eq!(cold_stats.general_steps, warm_stats.general_steps);
    assert!(cold_stats.compiled_blocks > 0 && warm_stats.compiled_blocks == 0);
    assert_eq!(machine.state.gpr[R9 as usize], iters);
    let mut expected_gpr = initial_state.gpr;
    expected_gpr[R9 as usize] = iters;
    expected_gpr[RDI as usize] = iters;
    assert_eq!(machine.state.gpr, expected_gpr);
    assert_eq!(machine.fp, initial_fp);
    let fp = machine.fp.as_ref().unwrap();
    assert_eq!(&fp.sse.xmm[0][..4], &3.0f32.to_bits().to_le_bytes());
    assert_eq!(&fp.sse.xmm[0][4..], &[0xa5; 12]);
    assert_eq!(&fp.sse.xmm[2][..8], &7.0f64.to_bits().to_le_bytes());
    assert_eq!(&fp.sse.xmm[2][8..], &[0x96; 8]);
    assert_eq!(fp.sse.ymm_hi[0], [0x35; 16]);
    assert_eq!(fp.sse.ymm_hi[2], [0x53; 16]);
    assert_eq!(fp.sse.mxcsr, if dual { 0x9fc0 } else { 0x1f80 });
    for (offset, chunk) in input.chunks_exact(8).enumerate() {
        assert_eq!(
            get_qword(&machine.bus, DATA + offset as u64 * 8),
            u64::from_le_bytes(chunk.try_into().unwrap())
        );
    }
    if let Some(native) = expected_native {
        let general = if native { 1 } else { 48 * iters + 1 };
        assert_eq!(cold_stats.general_steps, general);
        assert_eq!(cold_stats.retired + general, cold.instructions_executed);
    }
    if let (Some(cold), Some(warm)) = (cold_elapsed, warm_elapsed) {
        println!(
            "mode={} iterations={} cold_ns={} warm_ns={} instructions={} turbo_retired={} general_steps={}",
            if dual { "dual" } else { "normal" },
            iters,
            cold.as_nanos(),
            warm.as_nanos(),
            warm_stats.retired + warm_stats.general_steps,
            warm_stats.retired,
            warm_stats.general_steps
        );
    }
}

#[test]
fn bg58_register_gate_reuse_matches_general() {
    // Copy establishes a dirty home; aliases, arithmetic and the HLT exit must retain it.
    let code = [
        0x66, 0x0f, 0x6f, 0xc1, // movdqa xmm0,xmm1
        0x66, 0x0f, 0x62, 0xc0, // punpckldq xmm0,xmm0
        0x66, 0x0f, 0x6c, 0xc0, // punpcklqdq xmm0,xmm0
        0x66, 0x0f, 0x72, 0xe0, 1, // psrad xmm0,1
        0x66, 0x0f, 0xd5, 0xc2, // pmullw xmm0,xmm2
        0x66, 0x0f, 0xfe, 0xd8, // paddd xmm3,xmm0
        0xf4,
    ];
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for closed in [false, true] {
            for budget in 1..=7 {
                let prepare = |m: &mut Machine| {
                    m.code(CODE, &code);
                    m.sse(29);
                    if closed {
                        m.state.cr0 = m.state.cr0.map(|cr0| cr0 | (1 << 3));
                    }
                    m.fp.as_mut().unwrap().sse.xmm[1] = [0x37; 16];
                };
                Case::new("reused gate and dirty exits", 0xb58, &prepare)
                    .program(&code)
                    .memory_order(order)
                    .budget(budget)
                    .calls(1)
                    .fresh()
                    .check();
            }
        }
    }
}

#[test]
fn bg58_register_gate_codegen_is_scoped() {
    use od_jit::arm64::a64;
    for (second, expected) in [
        (&[0x66, 0x0f, 0x6f, 0xc1][..], 1), // copy
        (&[0x66, 0x0f, 0xfe, 0xc1], 1),     // register paddd
        (&[0x66, 0x0f, 0x72, 0xe0, 1], 1),  // psrad
        (&[0x66, 0x0f, 0x72, 0xd0, 1], 2),  // psrld, not whitelisted
        (&[0x66, 0x0f, 0xfe, 0x03], 2),     // paddd xmm0,[rbx]
    ] {
        let mut code = vec![0x66, 0x0f, 0x6f, 0xc1];
        code.extend_from_slice(second);
        code.push(0xf4);
        let mut m = Machine::new(0xb59);
        m.code(CODE, &code);
        m.sse(29);
        m.state.gpr[RBX as usize] = DATA;
        put(&m.bus, DATA, &[0; 16]);
        let mut engine = Engine::fresh(&m, super::MemoryOrder::Relaxed);
        let _ = run_turbo(&mut m, engine.get(), 2);
        let words = engine.get().generated_words_for_test();
        let gate = a64::ldr_imm(8, 16, 21, super::CTX_XMM);
        let count = words
            .windows(2)
            .filter(|w| w[0] == gate && w[1] & 0xff00_001f == 0xb400_0010)
            .count();
        assert_eq!(count, expected, "second={second:02x?}");
    }
}

#[test]
fn bg58_gate_at_separate_block_entry_matches_general() {
    let code = [
        0x66, 0x0f, 0x6f, 0xc1, // movdqa xmm0,xmm1
        0xeb, 0x00, // jump to the next block
        0x66, 0x0f, 0xfe, 0xc0, // paddd xmm0,xmm0
        0xf4,
    ];
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for budget in 1..=4 {
            let prepare = |m: &mut Machine| {
                m.code(CODE, &code);
                m.sse(29);
                m.fp.as_mut().unwrap().sse.xmm[1] = [0x73; 16];
            };
            Case::new("gate at block boundary", 0xb5a, &prepare)
                .program(&code)
                .memory_order(order)
                .budget(budget)
                .calls(1)
                .fresh()
                .check();
        }
    }
}

#[test]
fn bg58_cached_block_rechecks_closed_gate() {
    let code = [
        0x48, 0xff, 0xc0, // inc rax before the first SSE instruction
        0x66, 0x0f, 0x6f, 0xc1, // movdqa xmm0,xmm1
        0x66, 0x0f, 0xfe, 0xc2, // paddd xmm0,xmm2
        0xf4,
    ];
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let prepare = |m: &mut Machine| {
            m.code(CODE, &code);
            m.sse(29);
            m.state.gpr[RAX as usize] = 41;
            m.fp.as_mut().unwrap().sse.xmm[1] = [0x19; 16];
        };
        let mut turbo = Machine::new(0xb5b);
        let mut reference = Machine::new(0xb5b);
        prepare(&mut turbo);
        prepare(&mut reference);
        let initial_state = turbo.state.clone();
        let initial_fp = turbo.fp.clone();
        let initial_defined = turbo.defined;
        let mut engine = Engine::fresh(&turbo, order);
        let warmup = run_turbo(&mut turbo, engine.get(), 4);
        assert_eq!(warmup.exit, PagedCpl0SetExit::Run(RunExit::Halted));
        assert!(engine.get().stats.compiled_blocks > 0);
        assert_eq!(engine.get().stats.retired, 3);
        turbo.state = initial_state;
        turbo.fp = initial_fp;
        turbo.defined = initial_defined;
        for m in [&mut turbo, &mut reference] {
            m.state.cr0 = m.state.cr0.map(|cr0| cr0 | (1 << 3));
            m.state.idtr = None;
        }
        engine.get().stats = super::TurboStats::default();
        let left = run_reference(&mut reference, 4);
        let right = run_turbo(&mut turbo, engine.get(), 4);
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None
        );
        assert_eq!(turbo.state.gpr[RAX as usize], 42);
        assert_eq!(
            turbo.fp.as_ref().unwrap().sse.xmm[0],
            reference.fp.as_ref().unwrap().sse.xmm[0]
        );
        assert_eq!(engine.get().stats.compiled_blocks, 0);
        assert_eq!(engine.get().stats.retired, 1);
    }
}

#[test]
fn bg58_lazy_home_after_memory_helper_and_fault_matches_general() {
    let code = [
        0x66, 0x0f, 0x6f, 0xc1, // movdqa xmm0,xmm1: dirty home
        0x48, 0x8b, 0x03, // mov rax,[rbx]: cold TLB slow helper
        0x66, 0x0f, 0x6f, 0xc1, // re-establish a home after helper
        0x66, 0x0f, 0xfe, 0xc2, // paddd xmm0,xmm2: lazy-load a new home
        0xf4,
    ];
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for fault in [false, true] {
            let prepare = |m: &mut Machine| {
                m.code(CODE, &code);
                m.sse(29);
                m.state.gpr[RBX as usize] = if fault { UNMAPPED } else { DATA_PTR };
                put(&m.bus, DATA_PTR, &0x1234_5678u64.to_le_bytes());
                let fp = m.fp.as_mut().unwrap();
                fp.sse.xmm[1] = [0x21; 16];
                fp.sse.xmm[2] = [0x13; 16];
                m.state.idtr = None;
            };
            let mut reference = Machine::new(0xb5c);
            let mut turbo = Machine::new(0xb5c);
            prepare(&mut reference);
            prepare(&mut turbo);
            let mut engine = Engine::fresh(&turbo, order);
            let left = run_reference(&mut reference, 5);
            let right = run_turbo(&mut turbo, engine.get(), 5);
            assert_eq!(
                difference(&reference, &turbo, &view(&left), &view(&right)),
                None,
                "fault={fault}"
            );
            assert!(engine.get().stats.helper_reads > 0, "fault={fault}");
            assert_eq!(engine.get().stats.retired, if fault { 1 } else { 4 });
            if fault {
                assert_eq!(turbo.fp.as_ref().unwrap().sse.xmm[0], [0x21; 16]);
            } else {
                assert_eq!(turbo.fp.as_ref().unwrap().sse.xmm[0], [0x34; 16]);
            }
        }
    }
}

#[test]
fn movd_preserves_dirty_home_until_fxsave() {
    let mut code = vec![0x48, 0xb8]; // mov rax, DATA
    code.extend_from_slice(&DATA.to_le_bytes());
    code.extend_from_slice(&[0x0f, 0x57, 0xc0]); // xorps xmm0,xmm0
    code.extend_from_slice(&[0x66, 0x0f, 0x6e, 0x08]); // movd xmm1,[rax]
    code.extend_from_slice(&[0x48, 0x0f, 0xae, 0x40, 0x40]); // fxsave64 [rax+0x40]
    code.push(0xf4);
    let prepare = |machine: &mut Machine| {
        machine.code(CODE, &code);
        machine.sse(0xf6);
        machine.fp.as_mut().unwrap().sse.xmm[0] = [0x5a; 16];
        put(&machine.bus, DATA, &[0x12, 0x34, 0x56, 0x78]);
        put(&machine.bus, DATA + 0x40, &[0; 512]);
    };
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let outcome = Case::new("movd dirty home before fxsave", 0xc16, &prepare)
            .program(&code)
            .budget(16)
            .calls(1)
            .fresh()
            .memory_order(order)
            .check();
        assert_eq!(get_qword(&outcome.turbo.bus, DATA + 0x40 + 160), 0);
        assert_eq!(get_qword(&outcome.turbo.bus, DATA + 0x40 + 168), 0);
        assert_eq!(
            get_qword(&outcome.turbo.bus, DATA + 0x40 + 176),
            0x7856_3412
        );
        assert_eq!(get_qword(&outcome.turbo.bus, DATA + 0x40 + 184), 0);
        assert_eq!(outcome.report.instructions_executed, 5);
        assert_eq!(outcome.report.exit, "Run(Halted)");
        assert_eq!(
            outcome.stats.general_steps, 1,
            "only HLT uses the general step"
        );
    }
}

#[test]
fn movd_then_atomic_retry_preserves_dirty_home() {
    for fault in [false, true] {
        let cold = if fault { READ_ONLY } else { DATA + 0x6000 };
        let mut asm = Asm::new(CODE);
        asm.raw(&[0x0f, 0x57, 0xc1]); // xorps xmm0,xmm1
        asm.raw(&[0x66, 0x0f, 0x6e, 0x0f]); // movd xmm1,[rdi]
        asm.raw(&[0x48, 0x87, 0x0b]); // xchg [rbx],rcx
        asm.hlt();
        let prepare = |m: &mut Machine| {
            m.code(CODE, &asm.bytes);
            m.sse(29);
            m.fp.as_mut().unwrap().sse.xmm[0] = [0x55; 16];
            m.fp.as_mut().unwrap().sse.xmm[1] = [0xf0; 16];
            m.state.gpr[Register::Rbx as usize] = cold;
            m.state.gpr[Register::Rcx as usize] = 1;
            m.state.gpr[Register::Rdi as usize] = DATA + 0x2000;
            put(&m.bus, DATA + 0x2000, &[0x12, 0x34, 0x56, 0x78]);
            if !fault {
                put_qword(&m.bus, cold, 0x11);
            }
        };
        let mut reference = Machine::new(0x532);
        let mut turbo = Machine::new(0x532);
        prepare(&mut reference);
        prepare(&mut turbo);
        let mut engine = TurboEngine::new_for_vcpu_order(
            0,
            super::MemoryOrder::Tso,
            super::test_arena().expect("test arena"),
        )
        .expect("turbo engine");
        engine.test_clobber_xmm_homes_on_mem_helper = true;
        engine.test_atomic_helper_clobbers_v16 = true;
        let left = run_reference(&mut reference, 4);
        let right = run_turbo(&mut turbo, &mut engine, 4);
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None,
            "fault={fault}"
        );
        assert_eq!(turbo.fp.as_ref().unwrap().sse.xmm[0], [0xa5; 16]);
        assert!(engine.stats.helper_writes > 0);
        if fault {
            assert!(left.page_fault.is_some());
            assert_eq!(engine.stats.retired, 2);
            assert!(engine.stats.tlb_fallbacks > 0);
        } else {
            assert_eq!(engine.stats.retired, 3);
            assert_eq!(turbo.state.activity, Some(CpuActivity::Halted));
            assert_eq!(get_qword(&turbo.bus, cold), 1);
        }
    }
}

#[test]
fn movd_memory_preserves_other_xmm_homes_on_cold_and_warm_access() {
    for order in [super::MemoryOrder::Tso, super::MemoryOrder::Relaxed] {
        for dst in [0u8, 5, 15] {
            let other = (dst + 3) % 16;
            let clean = (dst + 7) % 16;
            let scratch = (dst + 11) % 16;
            let mut asm = Asm::new(CODE);
            // Load a clean source home and create dirty homes before the memory load.
            asm.enc(
                &[0x66],
                false,
                false,
                &[0x0f, 0x6f],
                scratch,
                Rm::R(clean),
                &[],
            );
            asm.enc(
                &[0x66],
                false,
                false,
                &[0x0f, 0xef],
                other,
                Rm::R(clean),
                &[],
            );
            asm.enc(&[0x66], false, false, &[0x0f, 0xef], dst, Rm::R(other), &[]);
            asm.enc(
                &[0x66],
                false,
                false,
                &[0x0f, 0x6e],
                dst,
                Rm::M(RBX, 0),
                &[],
            );
            asm.enc(&[0x66], false, false, &[0x0f, 0xef], other, Rm::R(dst), &[]);
            asm.enc(
                &[0x66],
                false,
                false,
                &[0x0f, 0xef],
                other,
                Rm::R(clean),
                &[],
            );
            asm.hlt();
            let code = asm.bytes;
            let mut reference = Machine::new(0x2c);
            let mut turbo = Machine::new(0x2c);
            for machine in [&mut reference, &mut turbo] {
                machine.code(CODE, &code);
                machine.sse(29);
                machine.fp_sse_declared = true;
                machine.state.gpr[Register::Rbx as usize] = DATA + 16;
                machine.state.rflags |= 1 | (1 << 6);
                for i in 0..16 {
                    machine.fp.as_mut().unwrap().sse.xmm[i] = [i as u8 + 1; 16];
                }
                put_qword(&machine.bus, DATA + 16, 0x1122_3344_89ab_cdef);
            }
            let mut engine =
                TurboEngine::new_for_vcpu_order(0, order, super::test_arena().expect("arena"))
                    .expect("engine");
            engine.test_clobber_xmm_homes_on_mem_helper = true;
            for pass in 0..2 {
                let fills = engine.stats.tlb_fills;
                let retired = engine.stats.retired;
                let general = engine.stats.general_steps;
                let reads = engine.stats.helper_reads;
                let left = run_reference(&mut reference, 100);
                let right = run_turbo(&mut turbo, &mut engine, 100);
                assert_eq!(
                    difference(&reference, &turbo, &view(&left), &view(&right)),
                    None,
                    "dst={dst} pass={pass}"
                );
                assert_eq!(left.instructions_executed, 7);
                assert_eq!(right.instructions_executed, 7);
                assert_eq!(engine.stats.retired - retired, 6, "native retirement");
                assert_eq!(engine.stats.general_steps - general, 1);
                if pass == 0 {
                    assert!(engine.stats.tlb_fills > fills, "cold access");
                    assert!(engine.stats.helper_reads > reads, "cold read uses helper");
                } else {
                    assert_eq!(engine.stats.tlb_fills, fills, "warm access");
                    assert_eq!(engine.stats.helper_reads, reads, "warm read avoids helper");
                }
                carry(&mut reference, &left);
                carry(&mut turbo, &right);
                reference.state.rip = CODE;
                turbo.state.rip = CODE;
                reference.state.activity = Some(CpuActivity::Running);
                turbo.state.activity = Some(CpuActivity::Running);
            }
        }
    }
}

#[test]
fn movd_cross_page_and_fault_preserve_dirty_homes() {
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for (address, fault) in [
            (DATA + 0xffe, false),
            (UNMAPPED - 2, true),
            (UNMAPPED, true),
        ] {
            let mut asm = Asm::new(CODE);
            asm.enc(&[0x66], false, false, &[0x0f, 0xef], 0, Rm::R(1), &[]);
            asm.enc(&[0x66], false, false, &[0x0f, 0xef], 5, Rm::R(6), &[]);
            asm.enc(&[0x66], false, false, &[0x0f, 0x6e], 0, Rm::M(RBX, 0), &[]);
            asm.hlt();
            let code = asm.bytes;
            let mut reference = Machine::new(0x2c);
            let mut turbo = Machine::new(0x2c);
            for machine in [&mut reference, &mut turbo] {
                machine.code(CODE, &code);
                machine.sse(29);
                machine.fp_sse_declared = true;
                machine.idt();
                machine.state.gpr[Register::Rbx as usize] = address;
                machine.state.rflags |= 1 | (1 << 6);
                machine.fp.as_mut().unwrap().sse.xmm[0] = [0xaa; 16];
                machine.fp.as_mut().unwrap().sse.xmm[5] = [0xbb; 16];
                machine.fp.as_mut().unwrap().sse.xmm[1] = [0x11; 16];
                machine.fp.as_mut().unwrap().sse.xmm[6] = [0x66; 16];
                put_qword(&machine.bus, DATA + 0xff8, 0x0706_0504_0302_0100);
                put_qword(&machine.bus, DATA + 0x1000, 0x0f0e_0d0c_0b0a_0908);
            }
            let mut engine =
                TurboEngine::new_for_vcpu_order(0, order, super::test_arena().expect("arena"))
                    .expect("engine");
            engine.test_clobber_xmm_homes_on_mem_helper = true;
            let left = run_reference(&mut reference, 100);
            let right = run_turbo(&mut turbo, &mut engine, 100);
            assert_eq!(
                difference(&reference, &turbo, &view(&left), &view(&right)),
                None,
                "address={address:#x}"
            );
            assert!(
                engine.stats.retired >= 2,
                "the preceding XMM operations must be native"
            );
            assert_eq!(turbo.fp.as_ref().unwrap().sse.xmm[5], [0xdd; 16]);
            assert!(
                engine.stats.helper_reads > 0,
                "slow/faulting read uses helper"
            );
            if fault {
                assert_eq!(right.delivered_page_faults, 1);
                assert_eq!(
                    turbo.fp.as_ref().unwrap().sse.xmm[0],
                    [0xbb; 16],
                    "faulting MOVD must not commit"
                );
                let rsp = turbo.state.gpr[Register::Rsp as usize];
                assert_eq!(
                    get_qword(&turbo.bus, rsp + 8),
                    CODE + 8,
                    "fault must restart at MOVD"
                );
            } else {
                assert_eq!(right.delivered_page_faults, 0);
                let mut expected = [0; 16];
                expected[..4].copy_from_slice(&[6, 7, 8, 9]);
                assert_eq!(turbo.fp.as_ref().unwrap().sse.xmm[0], expected);
                assert!(
                    engine.stats.helper_reads > 0,
                    "cross-page load must exercise helper"
                );
            }
        }
    }
}

#[test]
fn movd_gate_codegen_is_scoped() {
    use od_jit::arm64::a64;
    let movd = &[0x66, 0x0f, 0x6e, 0x03][..];
    let movq = &[0x66, 0x48, 0x0f, 0x6e, 0x03][..];
    let movd_reg = &[0x66, 0x0f, 0x6e, 0xc3][..];
    for (prior, second, expected) in [
        (false, movd, 1),
        (true, movd, 1),
        (true, movq, 2),
        (true, movd_reg, 2),
    ] {
        let mut code = Vec::new();
        if prior {
            code.extend_from_slice(&[0x66, 0x0f, 0x6f, 0xc1]);
        }
        code.extend_from_slice(second);
        code.push(0xf4);
        let mut m = Machine::new(0xb87);
        m.code(CODE, &code);
        m.sse(29);
        m.state.gpr[RBX as usize] = DATA;
        put(&m.bus, DATA, &[0; 16]);
        let mut engine = Engine::fresh(&m, super::MemoryOrder::Relaxed);
        let _ = run_turbo(&mut m, engine.get(), if prior { 2 } else { 1 });
        let words = engine.get().generated_words_for_test();
        let gate = a64::ldr_imm(8, 16, 21, super::CTX_XMM);
        let count = words
            .windows(2)
            .filter(|w| w[0] == gate && w[1] & 0xff00_001f == 0xb400_0010)
            .count();
        assert_eq!(count, expected, "prior={prior} code={second:02x?}");
    }
}

#[test]
fn movd_gate_closed_at_block_entry_matches_general() {
    let code = [0x66, 0x0f, 0x6e, 0x03, 0xf4];
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let prepare = |m: &mut Machine| {
            m.code(CODE, &code);
            m.sse(29);
            m.state.cr0 = m.state.cr0.map(|cr0| cr0 | (1 << 3));
            m.state.gpr[RBX as usize] = DATA;
            put(&m.bus, DATA, &[0; 4]);
        };
        Case::new("closed entry gate", 0xb87, &prepare)
            .program(&code)
            .memory_order(order)
            .budget(2)
            .calls(1)
            .fresh()
            .check();
    }
}

// Construct representative loops with resident XMM homes.
fn resident_sse_loop_program(four_streams: bool, dirty_before: bool) -> Vec<u8> {
    let mut asm = Asm::new(CODE);
    for reg in 0..if four_streams { 4u8 } else { 1u8 } {
        let same = 0xc0 | (reg << 3) | reg;
        if dirty_before {
            // Make an XMM home dirty before a load that can miss or fault.
            asm.raw(&[0x66, 0x0f, 0xfe, 0xe0 | (reg << 3) | reg]);
        }
        asm.raw(&[0x66, 0x0f, 0x6e, 0x43 | (reg << 3), reg * 4]);
        asm.raw(&[0x66, 0x0f, 0x60, same]);
        asm.raw(&[0x66, 0x0f, 0x71, 0xe0 | reg, 3]);
        asm.raw(&[0x66, 0x41, 0x0f, 0xd5, same]);
        asm.raw(&[0x66, 0x0f, 0x61, same]);
        asm.raw(&[0x66, 0x0f, 0x72, 0xe0 | reg, 4]);
        asm.raw(&[0x66, 0x0f, 0xfe, 0xe0 | (reg << 3) | reg]);
    }
    asm.raw(&[0x49, 0xff, 0xc1, 0x49, 0x39, 0xf9]);
    let disp = -(asm.bytes.len() as i32 + 6);
    asm.raw(&[0x0f, 0x85]);
    asm.raw(&disp.to_le_bytes());
    asm.hlt();
    asm.bytes
}

fn assert_resident_sse_loop_path(words: &[u32]) {
    use od_jit::arm64::a64;
    assert!(
        (0..words.len()).any(|i| {
            let word = words[i];
            if word & 0xfc00_0000 != 0x1400_0000 {
                return false;
            }
            let offset = ((word & 0x03ff_ffff) as i32) << 6 >> 6;
            let target = i as i64 + i64::from(offset);
            if target <= 0 || target >= i as i64 {
                return false;
            }
            let prev = words[target as usize - 1];
            prev & 0xffc0_0000 == a64::ldr_q(0, 0, 0) & 0xffc0_0000
                && (prev >> 5) & 31 == 16
                && prev & 31 >= 16
        }),
        "resident loop must branch back immediately after preloaded XMM homes"
    );
}

#[test]
fn resident_loop_budgets_fallthrough_and_aliases_match_reference() {
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for streams in [false, true] {
            let code = resident_sse_loop_program(streams, true);
            for limit in [1u64, 2, 4] {
                // Include the boundary on either side of the first and later backedges.
                for budget in 1..=if streams { 110 } else { 38 } {
                    let prepare = |m: &mut Machine| {
                        m.code(CODE, &code);
                        m.sse(29);
                        m.fp_sse_declared = true;
                        m.state.gpr[RBX as usize] = DATA;
                        m.state.gpr[R9 as usize] = 0;
                        m.state.gpr[RDI as usize] = limit;
                        put(
                            &m.bus,
                            DATA,
                            &[
                                0x10, 0x23, 0x80, 0xfb, 0x35, 0x71, 0xc2, 0x0a, 0x4d, 0x92, 0xe1,
                                0x6f, 0x7e, 0x81, 0x02, 0xd3,
                            ],
                        );
                        for i in 0..16 {
                            m.fp.as_mut().unwrap().sse.xmm[i] = [i as u8 + 1; 16];
                        }
                    };
                    Case::new("resident loop loop budget", 0xb139, &prepare)
                        .program(&code)
                        .memory_order(order)
                        .budget(budget)
                        .calls(1)
                        .fresh()
                        .check();
                }
            }
        }
    }
}

#[test]
fn resident_loop_misses_and_faults_preserve_dirty_xmm() {
    let code = resident_sse_loop_program(false, true);
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for address in [DATA, DATA + 0xffe, UNMAPPED - 2, UNMAPPED] {
            let mut reference = Machine::new(0xb139);
            let mut turbo = Machine::new(0xb139);
            for m in [&mut reference, &mut turbo] {
                m.code(CODE, &code);
                m.sse(29);
                m.fp_sse_declared = true;
                m.idt();
                m.state.gpr[RBX as usize] = address;
                m.state.gpr[R9 as usize] = 0;
                m.state.gpr[RDI as usize] = 3;
                for i in 0..16 {
                    m.fp.as_mut().unwrap().sse.xmm[i] = [i as u8 + 1; 16];
                }
                put_qword(&m.bus, DATA + 0xff8, 0x0706_0504_0302_0100);
                put_qword(&m.bus, DATA + 0x1000, 0x0f0e_0d0c_0b0a_0908);
            }
            let mut engine =
                TurboEngine::new_for_vcpu_order(0, order, super::test_arena().expect("arena"))
                    .expect("engine");
            engine.test_clobber_xmm_homes_on_mem_helper = true;
            let left = run_reference(&mut reference, 40);
            let right = run_turbo(&mut turbo, &mut engine, 40);
            assert_eq!(
                difference(&reference, &turbo, &view(&left), &view(&right)),
                None,
                "address={address:#x} order={order:?}"
            );
            assert!(engine.stats.helper_reads > 0);
            if address >= UNMAPPED - 2 {
                assert_eq!(right.delivered_page_faults, 1);
            }
        }
    }
}

#[test]
fn resident_loop_closed_xmm_gate_matches_reference() {
    let code = resident_sse_loop_program(false, true);
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let prepare = |m: &mut Machine| {
            m.code(CODE, &code);
            m.sse(29);
            m.state.cr0 = m.state.cr0.map(|cr0| cr0 | (1 << 3));
            m.state.gpr[RBX as usize] = DATA;
            m.state.gpr[RDI as usize] = 2;
            put(&m.bus, DATA, &[0; 16]);
        };
        let mut machine = Machine::new(0xb139);
        prepare(&mut machine);
        let mut engine = Engine::fresh(&machine, order);
        let _ = run_turbo(&mut machine, engine.get(), 16);
        assert_resident_sse_loop_path(&engine.get().generated_words_for_test());
        assert_eq!(
            engine.get().stats.retired,
            0,
            "closed entry gate retires no native instruction"
        );
        assert!(
            engine.get().stats.general_steps > 0,
            "closed gate returns to the general step"
        );
        Case::new("resident loop closed XMM gate", 0xb139, &prepare)
            .program(&code)
            .memory_order(order)
            .budget(16)
            .calls(1)
            .fresh()
            .check();
    }
}

#[test]
fn resident_four_stream_loop_matches_reference() {
    let code = resident_sse_loop_program(true, false);
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for budget in [1, 30, 31, 32, 61, 62, 63, 94] {
            let prepare = |m: &mut Machine| {
                m.code(CODE, &code);
                m.sse(29);
                m.fp_sse_declared = true;
                m.state.gpr[RBX as usize] = DATA;
                m.state.gpr[R9 as usize] = 0;
                m.state.gpr[RDI as usize] = 3;
                put(
                    &m.bus,
                    DATA,
                    &[
                        0x10, 0x23, 0x80, 0xfb, 0x35, 0x71, 0xc2, 0x0a, 0x4d, 0x92, 0xe1, 0x6f,
                        0x7e, 0x81, 0x02, 0xd3,
                    ],
                );
                for i in 0..16 {
                    m.fp.as_mut().unwrap().sse.xmm[i] = [i as u8 + 1; 16];
                }
            };
            Case::new("resident four-stream loop", 0xb139, &prepare)
                .program(&code)
                .memory_order(order)
                .budget(budget)
                .calls(1)
                .fresh()
                .check();
        }
    }
}

#[test]
fn resident_loop_second_iteration_movd_fault_preserves_prior_value_and_flags() {
    let code = [
        0x66, 0x41, 0x0f, 0x6e, 0x01, // movd xmm0,[r9]
        0x49, 0xff, 0xc1, // inc r9
        0x49, 0x39, 0xf9, // cmp r9,rdi
        0x0f, 0x85, 0xef, 0xff, 0xff, 0xff, // jne CODE
        0xf4,
    ];
    let boundary = DATA + DATA_PAGES * 0x1000;
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let mut reference = Machine::new(0xb139);
        let mut turbo = Machine::new(0xb139);
        for m in [&mut reference, &mut turbo] {
            m.code(CODE, &code);
            m.sse(29);
            m.fp_sse_declared = true;
            m.idt();
            m.state.gpr[R9 as usize] = boundary - 4;
            m.state.gpr[RDI as usize] = boundary + 20;
            m.state.rflags |= ZF;
            m.fp.as_mut().unwrap().sse.xmm[0] = [0xaa; 16];
            put(&m.bus, boundary - 4, &[0x12, 0x34, 0x56, 0x78]);
        }
        let mut engine =
            TurboEngine::new_for_vcpu_order(0, order, super::test_arena().expect("arena"))
                .expect("engine");
        engine.test_clobber_xmm_homes_on_mem_helper = true;
        let left = run_reference(&mut reference, 20);
        let right = run_turbo(&mut turbo, &mut engine, 20);
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None,
            "order={order:?}"
        );
        assert_resident_sse_loop_path(&engine.generated_words_for_test());
        assert_eq!(right.delivered_page_faults, 1);
        assert_eq!(turbo.state.gpr[R9 as usize], boundary - 3);
        let mut expected = [0u8; 16];
        expected[..4].copy_from_slice(&[0x12, 0x34, 0x56, 0x78]);
        assert_eq!(turbo.fp.as_ref().unwrap().sse.xmm[0], expected);
        let rsp = turbo.state.gpr[Register::Rsp as usize];
        let ref_rsp = reference.state.gpr[Register::Rsp as usize];
        assert_eq!(get_qword(&turbo.bus, rsp + 8), CODE);
        let flags = get_qword(&turbo.bus, rsp + 24);
        assert_eq!(flags, get_qword(&reference.bus, ref_rsp + 24));
        assert_eq!(flags & ZF, 0);
        assert!(engine.stats.helper_reads > 0);
    }
}

#[test]
fn resident_loop_codegen_has_backedge_and_tso_stop_check() {
    use od_jit::arm64::a64;
    let code = resident_sse_loop_program(true, false);
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let mut machine = Machine::new(0xb139);
        machine.code(CODE, &code);
        machine.sse(29);
        machine.fp_sse_declared = true;
        machine.state.gpr[RBX as usize] = DATA;
        machine.state.gpr[R9 as usize] = 0;
        machine.state.gpr[RDI as usize] = 3;
        put(&machine.bus, DATA, &[1; 16]);
        let mut engine = Engine::fresh(&machine, order);
        let _ = run_turbo(&mut machine, engine.get(), 31);
        let words = engine.get().generated_words_for_test();
        let loads: Vec<u32> = (0..12u32).map(|i| a64::ldr_q(16 + i, 16, 16 * i)).collect();
        let start = words
            .windows(loads.len())
            .position(|w| w == loads.as_slice())
            .expect("all four-stream XMM homes must be preloaded together");
        let entry = start + loads.len();
        let backedge = (entry..words.len())
            .find(|&i| {
                let w = words[i];
                if w & 0xfc00_0000 != 0x1400_0000 {
                    return false;
                }
                let offset = ((w & 0x03ff_ffff) as i32) << 6 >> 6;
                (i as i64 + i64::from(offset)) == entry as i64
            })
            .expect("native branch must return directly to the resident loop body");
        // Retry budget is SUB X20,X20,#31; TBNZ X20,#63,retry; B entry.
        let sub = backedge - 2;
        assert_eq!(words[sub], a64::sub_imm(true, 20, 20, 31, false));
        let retry_branch = words[sub + 1];
        assert_eq!(retry_branch & 0xfff8_001f, 0xb7f8_0014);
        let branch_target = |index: usize, bits: u32, shift: u32| -> usize {
            let raw = (words[index] >> shift) & ((1 << bits) - 1);
            let offset = (raw as i32) << (32 - bits) >> (32 - bits);
            usize::try_from(index as i64 + i64::from(offset)).expect("local branch target")
        };
        let retry = branch_target(sub + 1, 14, 5);
        assert!(retry > backedge && retry + 10 < words.len());
        assert_eq!(words[retry], a64::add_imm(true, 20, 20, 31, false));
        let flush: Vec<u32> = std::iter::once(a64::ldr_imm(8, 16, 21, super::CTX_XMM))
            .chain((0..8u32).map(|i| a64::str_q(16 + i, 16, 16 * i)))
            .collect();
        assert_eq!(
            &words[retry + 1..retry + 1 + flush.len()],
            flush.as_slice(),
            "budget retry flushes every dirty home"
        );
        if order == super::MemoryOrder::Tso {
            let stop = (entry..sub)
                .rfind(|&i| words[i] == a64::ldr_imm(8, 10, 21, super::CTX_STOP))
                .expect("TSO taken path checks stop");
            assert_eq!(words[stop + 2], 0x3940_014b, "load stop byte");
            assert_eq!(
                words[stop + 3] & 0xff00_001f,
                0x3500_000b,
                "CBNZ W11, kicked"
            );
            assert_eq!(
                stop + 4,
                sub,
                "stop check immediately precedes budget subtraction"
            );
            let kicked = branch_target(stop + 3, 19, 5);
            assert!(kicked > retry && kicked + flush.len() <= words.len());
            assert_eq!(
                &words[kicked..kicked + flush.len()],
                flush.as_slice(),
                "kick target flushes every dirty home"
            );
            let fallthrough_flush = (entry..stop)
                .rfind(|&i| i + flush.len() <= stop && words[i..i + flush.len()] == flush[..])
                .expect("fallthrough flush before taken path");
            let taken = (entry..fallthrough_flush)
                .rfind(|&i| {
                    words[i] & 0xff00_0010 == 0x5400_0000 && branch_target(i, 19, 5) == stop
                })
                .expect("conditional taken branch targets stop check");
            assert!(taken < fallthrough_flush);
            assert!(
                (fallthrough_flush + flush.len()..stop)
                    .any(|i| words[i] & 0xfc00_0000 == 0x1400_0000),
                "fallthrough branches to lookup before taken path"
            );
        }
    }
}

#[test]
fn resident_loop_parity_branches_match_reference() {
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for opcode in [0x8a, 0x8b] {
            // JP and JNP
            for limit in [1u64, 2, 3, 4] {
                let code = [
                    0x66, 0x0f, 0xfe, 0xc1, // paddd xmm0,xmm1
                    0x49, 0xff, 0xc1, // inc r9
                    0x49, 0x39, 0xf9, // cmp r9,rdi
                    0x0f, opcode, 0xf0, 0xff, 0xff, 0xff, // branch to CODE
                    0xf4,
                ];
                let prepare = |m: &mut Machine| {
                    m.code(CODE, &code);
                    m.sse(29);
                    m.fp_sse_declared = true;
                    m.state.gpr[R9 as usize] = 0;
                    m.state.gpr[RDI as usize] = limit;
                };
                let mut compiled = Machine::new(0xb139);
                prepare(&mut compiled);
                let mut engine = Engine::fresh(&compiled, order);
                let _ = run_turbo(&mut compiled, engine.get(), 20);
                assert_resident_sse_loop_path(&engine.get().generated_words_for_test());
                Case::new("resident loop parity branch", 0xb139, &prepare)
                    .program(&code)
                    .memory_order(order)
                    .budget(20)
                    .calls(1)
                    .fresh()
                    .check();
            }
        }
    }
}

#[test]
fn resident_loop_deterministic_kick_at_resident_backedge() {
    use std::sync::atomic::{AtomicU8, Ordering};
    let code = resident_sse_loop_program(false, true);
    let prepare = |m: &mut Machine| {
        m.code(CODE, &code);
        m.sse(29);
        m.fp_sse_declared = true;
        m.state.gpr[RBX as usize] = DATA;
        m.state.gpr[R9 as usize] = 0;
        m.state.gpr[RDI as usize] = 3;
        put(&m.bus, DATA, &[0x10, 0x23, 0x80, 0xfb]);
        for i in 0..16 {
            m.fp.as_mut().unwrap().sse.xmm[i] = [i as u8 + 1; 16];
        }
    };
    let mut reference = Machine::new(0xb139);
    let mut turbo = Machine::new(0xb139);
    prepare(&mut reference);
    prepare(&mut turbo);
    let mut engine = Engine::fresh(&turbo, super::MemoryOrder::Tso);
    engine.get().test_force_resident_loop_kick = true;
    let state = turbo.state.clone();
    let fp = turbo.fp.clone();
    let defined = turbo.defined;
    // Compile and warm translations without a native stop pointer.
    let _ = run_turbo(&mut turbo, engine.get(), 11);
    assert_resident_sse_loop_path(&engine.get().generated_words_for_test());
    turbo.state = state;
    turbo.fp = fp;
    turbo.defined = defined;
    engine.get().stats = super::TurboStats::default();
    let stop = AtomicU8::new(0);
    let expected = run_reference(&mut reference, 11);
    let actual = run_turbo_with_stop(&mut turbo, engine.get(), 100, Some(&stop));
    assert_eq!(expected.instructions_executed, 11);
    assert_eq!(actual.exit, PagedCpl0SetExit::Run(RunExit::StopRequested));
    assert_eq!(actual.instructions_executed, 11);
    assert_eq!(engine.get().stats.retired, 11);
    assert_eq!(engine.get().stats.general_steps, 0);
    assert_eq!(stop.load(Ordering::SeqCst), 0);
    assert_eq!(turbo.state.rip, CODE);
    assert_eq!(turbo.state, reference.state);
    assert_eq!(turbo.fp, reference.fp);
    assert_eq!(turbo.defined, reference.defined);
}

#[test]
fn resident_loop_legacy_vector_alias_and_fallback_match_reference() {
    use od_jit::arm64::a64;

    // PMULLD, PCMPEQQ and PCMPGTQ are SSE4.x.
    // Their register forms currently share the Vector emitter. PXOR and the PS/PD
    // logical spellings decode through Logic and must use the ordinary path.
    let cases: &[(&str, &[u8], bool)] = &[
        ("pmulld", &[0x66, 0x0f, 0x38, 0x40], true),
        ("pcmpeqq", &[0x66, 0x0f, 0x38, 0x29], true),
        ("pcmpgtq", &[0x66, 0x0f, 0x38, 0x37], true),
        ("pxor", &[0x66, 0x0f, 0xef], false),
        ("andps", &[0x0f, 0x54], false),
        ("andpd", &[0x66, 0x0f, 0x54], false),
        ("xorps", &[0x0f, 0x57], false),
        ("xorpd", &[0x66, 0x0f, 0x57], false),
    ];
    for &(name, opcode, resident) in cases {
        for alias in [false, true] {
            for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
                let mut asm = Asm::new(CODE);
                asm.raw(opcode);
                asm.raw(&[if alias { 0xc0 } else { 0xc1 }]); // xmm0,xmm0/1
                asm.raw(&[0x49, 0xff, 0xc1]); // inc r9
                asm.raw(&[0x49, 0x39, 0xf9]); // cmp r9,rdi
                let disp = -(asm.bytes.len() as i32 + 6);
                asm.raw(&[0x0f, 0x85]); // jne CODE
                asm.raw(&disp.to_le_bytes());
                asm.hlt();
                let decoded = decode_all(CODE, &asm.bytes).unwrap();
                assert!(super::jit::admitted(&decoded[0], super::CodeMode::User));
                let prepare = |m: &mut Machine| {
                    m.code(CODE, &asm.bytes);
                    m.sse(29);
                    m.fp_sse_declared = true;
                    m.state.gpr[R9 as usize] = 0;
                    m.state.gpr[RDI as usize] = 3;
                    m.fp.as_mut().unwrap().sse.xmm[0] = [0x53; 16];
                    m.fp.as_mut().unwrap().sse.xmm[1] = [0xa6; 16];
                };
                let mut reference = Machine::new(0xb139);
                let mut turbo = Machine::new(0xb139);
                prepare(&mut reference);
                prepare(&mut turbo);
                let mut engine = Engine::fresh(&turbo, order);
                let left = run_reference(&mut reference, 13);
                let right = run_turbo(&mut turbo, engine.get(), 13);
                assert_eq!(
                    difference(&reference, &turbo, &view(&left), &view(&right)),
                    None,
                    "{name} alias={alias} order={order:?}"
                );
                assert_eq!(right.exit, PagedCpl0SetExit::Run(RunExit::Halted));
                assert_eq!(engine.get().stats.retired, 12);
                let words = engine.get().generated_words_for_test();
                let mut preload = vec![a64::ldr_q(16, 16, 0)];
                if !alias {
                    preload.push(a64::ldr_q(17, 16, 16));
                }
                let selected = words.windows(preload.len()).enumerate().any(|(start, w)| {
                    if w != preload.as_slice() {
                        return false;
                    }
                    let entry = start + preload.len();
                    (entry..words.len()).any(|i| {
                        let word = words[i];
                        if word & 0xfc00_0000 != 0x1400_0000 {
                            return false;
                        }
                        let offset = ((word & 0x03ff_ffff) as i32) << 6 >> 6;
                        i as i64 + i64::from(offset) == entry as i64
                    })
                });
                assert_eq!(selected, resident, "{name} alias={alias} order={order:?}");
            }
        }
    }
}

#[test]
fn packed_fp_memory_reuses_only_adjacent_admission_and_keeps_host_reads() {
    use od_jit::arm64::a64;
    let cases: &[(&str, &[u8], u64, usize, usize, usize)] = &[
        ("memory entry", &[0x0f, 0x58, 0x03], 1, 1, 1, 1),
        (
            "register then memory",
            &[0x0f, 0x58, 0xc1, 0x0f, 0x59, 0x13],
            2,
            1,
            1,
            2,
        ),
        (
            "register pair",
            &[0x0f, 0x58, 0xc1, 0x0f, 0x59, 0xd3],
            2,
            1,
            1,
            1,
        ),
        (
            "copy breaks admission",
            &[0x0f, 0x58, 0xc1, 0x0f, 0x28, 0xe5, 0x0f, 0x59, 0x13],
            3,
            1,
            2,
            2,
        ),
    ];
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for &(name, program, instructions, expected_xmm, expected_mxcsr, expected_mrs) in cases {
            let mut machine = Machine::new(0x154);
            let mut code = program.to_vec();
            code.push(0xf4);
            machine.code(CODE, &code);
            machine.sse(29);
            machine.fp_sse_declared = true;
            machine.state.gpr[RBX as usize] = DATA;
            for reg in 0..6 {
                machine.fp.as_mut().unwrap().sse.xmm[reg] =
                    0x3f80_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
            }
            put(&machine.bus, DATA, &0x3f00_0000u32.to_le_bytes().repeat(4));
            let mut engine = Engine::fresh(&machine, order);
            let report = run_turbo(&mut machine, engine.get(), instructions + 10);
            assert_eq!(
                report.exit,
                PagedCpl0SetExit::Run(RunExit::Halted),
                "{name}"
            );
            assert_eq!(report.instructions_executed, instructions + 1, "{name}");
            assert_eq!(engine.get().stats.retired, instructions, "{name}");
            assert_eq!(engine.get().stats.general_steps, 1, "{name}");
            assert_eq!(engine.get().stats.compiled_blocks, 1, "{name}");
            let words = engine.get().generated_words_for_test();
            let gate = a64::ldr_imm(8, 16, 21, super::CTX_XMM);
            let xmm = words
                .windows(2)
                .filter(|w| w[0] == gate && w[1] & 0xff00_001f == 0xb400_0010)
                .count();
            let mxcsr = words
                .windows(2)
                .filter(|w| {
                    w[0] == a64::ldr_imm(8, 14, 21, super::CTX_MXCSR)
                        && w[1] == a64::ldr_imm(4, 14, 14, 0)
                })
                .count();
            let fpcr = words.iter().filter(|&&w| w == a64::mrs_fpcr(14)).count();
            let fpsr = words.iter().filter(|&&w| w == a64::mrs_fpsr(15)).count();
            assert_eq!(
                (xmm, mxcsr, fpcr, fpsr),
                (expected_xmm, expected_mxcsr, expected_mrs, expected_mrs),
                "{name} {order:?}"
            );
        }
    }
}

#[test]
fn packed_fp_adjacent_memory_gates_and_breaks_match_reference() {
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for code in [
            &[0x0f, 0x58, 0xc1, 0x0f, 0x59, 0x03][..], // adjacent, dst aliases prior
            &[0x0f, 0x58, 0xc1, 0x0f, 0x28, 0xe5, 0x0f, 0x59, 0x13][..], // copy breaks proof
            &[0x0f, 0x58, 0xc1, 0x0f, 0xae, 0x53, 0x20, 0x0f, 0x59, 0x13][..], // LDMXCSR
        ] {
            for (mxcsr, new_mxcsr) in [(0x1f80u32, 0x1fa0u32), (0x1fa0, 0x3fa0), (0x9f80, 0x1f80)] {
                let prepare = |m: &mut Machine| {
                    m.code(CODE, code);
                    m.sse(29);
                    m.fp_sse_declared = true;
                    m.state.gpr[RBX as usize] = DATA;
                    m.state.rflags |= 1 | (1 << 6);
                    let fp = m.fp.as_mut().unwrap();
                    fp.sse.mxcsr = mxcsr;
                    for (reg, bits) in [
                        (0, 0x3f80_0001u32),
                        (1, 0x3440_0000),
                        (2, 0x3f80_0000),
                        (5, 0x3f00_0000),
                    ] {
                        fp.sse.xmm[reg] = bits.to_le_bytes().repeat(4).try_into().unwrap();
                    }
                    put(&m.bus, DATA, &0x3f00_0001u32.to_le_bytes().repeat(4));
                    put(&m.bus, DATA + 0x20, &new_mxcsr.to_le_bytes());
                };
                let count = if code.len() == 6 { 2 } else { 3 };
                let out = Case::new("adjacent FP admission", 0x154, &prepare)
                    .program(code)
                    .budget(count)
                    .calls(1)
                    .fresh()
                    .memory_order(order)
                    .check();
                assert_eq!(out.report.instructions_executed, count);
            }
        }
    }
}

#[test]
fn packed_fp_memory_cold_replay_preserves_preexisting_dirty_homes() {
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for opcode in [0x58, 0x59] {
            // The destination and two other homes are dirty before the cold replay.
            let code = [
                0x66, 0x0f, 0xef, 0xee, 0x66, 0x0f, 0xef, 0xf7, 0x0f, 0x28, 0xc2, 0x0f, opcode,
                0x03,
            ];
            let prepare = |m: &mut Machine| {
                m.code(CODE, &code);
                m.sse(29);
                m.fp_sse_declared = true;
                m.state.gpr[RBX as usize] = DATA;
                m.state.rflags |= 1 | (1 << 6);
                let fp = m.fp.as_mut().unwrap();
                fp.sse.mxcsr = 0x1f80;
                fp.sse.xmm[0] = 0x3f00_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
                fp.sse.xmm[2] = 0x7f7f_ffffu32.to_le_bytes().repeat(4).try_into().unwrap();
                fp.sse.xmm[5] = [0x55; 16];
                fp.sse.xmm[6] = [0x33; 16];
                fp.sse.xmm[7] = [0x77; 16];
                put(&m.bus, DATA, &0x7f7f_ffffu32.to_le_bytes().repeat(4));
            };
            let mut reference = Machine::new(0x153);
            let mut turbo = Machine::new(0x153);
            prepare(&mut reference);
            prepare(&mut turbo);
            let mut engine = Engine::fresh(&turbo, order);
            engine.get().test_clobber_xmm_homes_on_mem_helper = true;
            let left = run_reference(&mut reference, 4);
            let right = run_turbo(&mut turbo, engine.get(), 4);
            assert!(engine.get().stats.helper_reads > 0, "cold 128-bit fill");
            assert_eq!(engine.get().stats.retired, 3, "FP overflow must replay");
            assert_eq!(engine.get().stats.general_steps, 1);
            assert_eq!(turbo.fp.as_ref().unwrap().sse.xmm[5], [0x66; 16]);
            assert_eq!(turbo.fp.as_ref().unwrap().sse.xmm[6], [0x44; 16]);
            assert_eq!(
                difference(&reference, &turbo, &view(&left), &view(&right)),
                None,
                "opcode={opcode:x} order={order:?}"
            );
        }
    }
}

#[test]
fn packed_fp_memory_preserves_homes_on_cold_fill_and_warm_hit() {
    use od_jit::arm64::a64;
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for opcode in [0x58, 0x59] {
            for dst in [0u8, 2] {
                let mut code = vec![0x66, 0x0f, 0xef, 0xc1, 0x66, 0x0f, 0xef, 0xee];
                code.extend_from_slice(&[0x0f, opcode, 0x03 | (dst << 3)]);
                code.push(0xf4);
                let prepare = |m: &mut Machine| {
                    m.code(CODE, &code);
                    m.sse(29);
                    m.fp_sse_declared = true;
                    m.state.gpr[RBX as usize] = DATA;
                    m.state.rflags |= 1 | (1 << 6);
                    let fp = m.fp.as_mut().unwrap();
                    fp.sse.mxcsr = 0x1fa0;
                    fp.sse.xmm[0] = 0x3f80_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
                    fp.sse.xmm[1] = [0; 16];
                    fp.sse.xmm[2] = fp.sse.xmm[0];
                    fp.sse.xmm[5] = [0x55; 16];
                    fp.sse.xmm[6] = [0x33; 16];
                    put(&m.bus, DATA, &0x3f00_0001u32.to_le_bytes().repeat(4));
                };
                let mut reference = Machine::new(0x153);
                let mut turbo = Machine::new(0x153);
                prepare(&mut reference);
                prepare(&mut turbo);
                let mut engine = Engine::fresh(&turbo, order);
                engine.get().test_clobber_xmm_homes_on_mem_helper = true;
                for pass in 0..2 {
                    let reads = engine.get().stats.helper_reads;
                    let retired = engine.get().stats.retired;
                    let left = run_reference(&mut reference, 100);
                    let right = run_turbo(&mut turbo, engine.get(), 100);
                    assert_eq!(
                        difference(&reference, &turbo, &view(&left), &view(&right)),
                        None,
                        "opcode={opcode:x} dst={dst} pass={pass}"
                    );
                    assert_eq!(engine.get().stats.retired - retired, 3);
                    if pass == 0 {
                        assert!(engine.get().stats.helper_reads > reads);
                        let words = engine.get().generated_words_for_test();
                        let tlb = words
                            .iter()
                            .position(|&w| w == a64::ldp(15, 14, 14, 0))
                            .expect("128-bit TLB lookup");
                        assert!(
                            !words[..tlb].contains(&a64::str_q(21, 16, 80)),
                            "dirty xmm5 must not flush before TLB hit"
                        );
                    } else {
                        assert_eq!(engine.get().stats.helper_reads, reads);
                    }
                    carry(&mut reference, &left);
                    carry(&mut turbo, &right);
                    reference.state.rip = CODE;
                    turbo.state.rip = CODE;
                    reference.state.activity = Some(CpuActivity::Running);
                    turbo.state.activity = Some(CpuActivity::Running);
                }
            }
        }
    }
}

#[test]
fn packed_fp_memory_alignment_and_fault_leave_dirty_homes_intact() {
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for opcode in [0x58, 0x59] {
            for address in [DATA + 1, UNMAPPED] {
                let code = [0x66, 0x0f, 0xef, 0xee, 0x0f, opcode, 0x03, 0xf4];
                let prepare = |m: &mut Machine| {
                    m.code(CODE, &code);
                    m.sse(29);
                    m.fp_sse_declared = true;
                    m.idt();
                    m.state.gpr[RBX as usize] = address;
                    m.state.rflags |= 1 | (1 << 6);
                    let fp = m.fp.as_mut().unwrap();
                    fp.sse.mxcsr = 0x1fa0;
                    fp.sse.xmm[0] = 0x3f80_0000u32.to_le_bytes().repeat(4).try_into().unwrap();
                    fp.sse.xmm[5] = [0x55; 16];
                    fp.sse.xmm[6] = [0x33; 16];
                };
                let mut reference = Machine::new(0x153);
                let mut turbo = Machine::new(0x153);
                prepare(&mut reference);
                prepare(&mut turbo);
                let mut engine = Engine::fresh(&turbo, order);
                engine.get().test_clobber_xmm_homes_on_mem_helper = true;
                let left = run_reference(&mut reference, 100);
                let right = run_turbo(&mut turbo, engine.get(), 100);
                assert_eq!(
                    difference(&reference, &turbo, &view(&left), &view(&right)),
                    None,
                    "opcode={opcode:x} address={address:#x}"
                );
                assert!(engine.get().stats.retired >= 1);
                assert_eq!(turbo.fp.as_ref().unwrap().sse.xmm[5], [0x66; 16]);
            }
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn packed_fp_memory_helper_and_replay_restore_host_fp_state() {
    let _restore = PackedHostFpRestore::capture();
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for opcode in [0x58, 0x59] {
            for (lhs, rhs) in [(0x3f80_0001u32, 0x3f00_0001u32), (0x7f7f_ffff, 0x7f7f_ffff)] {
                let code = [0x66, 0x0f, 0xef, 0xee, 0x0f, opcode, 0x03];
                let prepare = |m: &mut Machine| {
                    m.code(CODE, &code);
                    m.sse(29);
                    m.fp_sse_declared = true;
                    m.state.gpr[RBX as usize] = DATA;
                    let fp = m.fp.as_mut().unwrap();
                    fp.sse.mxcsr = 0x1fa0;
                    fp.sse.xmm[0] = lhs.to_le_bytes().repeat(4).try_into().unwrap();
                    fp.sse.xmm[5] = [0x55; 16];
                    fp.sse.xmm[6] = [0x33; 16];
                    put(&m.bus, DATA, &rhs.to_le_bytes().repeat(4));
                };
                let mut reference = Machine::new(0x153);
                let mut turbo = Machine::new(0x153);
                prepare(&mut reference);
                prepare(&mut turbo);
                let state = turbo.state.clone();
                let fp = turbo.fp.clone();
                let defined = turbo.defined;
                let mut engine = Engine::fresh(&turbo, order);
                engine.get().test_clobber_xmm_homes_on_mem_helper = true;
                for pass in 0..2 {
                    reference.state = state.clone();
                    reference.fp = fp.clone();
                    reference.defined = defined;
                    turbo.state = state.clone();
                    turbo.fp = fp.clone();
                    turbo.defined = defined;
                    let reads = engine.get().stats.helper_reads;
                    let retired = engine.get().stats.retired;
                    let general = engine.get().stats.general_steps;
                    let left = run_reference(&mut reference, 2);
                    let before = packed_pair_host_state(0x8f, true);
                    let right = run_turbo(&mut turbo, engine.get(), 2);
                    let after = packed_pair_host_state(0x8f, false);
                    assert_eq!(before, after);
                    let replay = lhs == 0x7f7f_ffff;
                    assert_eq!(
                        engine.get().stats.retired - retired,
                        if replay { 1 } else { 2 }
                    );
                    assert_eq!(
                        engine.get().stats.general_steps - general,
                        u64::from(replay)
                    );
                    assert_eq!(
                        difference(&reference, &turbo, &view(&left), &view(&right)),
                        None,
                        "opcode={opcode:x} lhs={lhs:x} pass={pass}"
                    );
                    if pass == 0 {
                        assert!(engine.get().stats.helper_reads > reads);
                    } else {
                        assert_eq!(engine.get().stats.helper_reads, reads);
                    }
                }
            }
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn deferred_packed_fp_memory_cold_helper_preserves_homes_and_host_state() {
    let _restore = PackedHostFpRestore::capture();
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for opcode in [0x58, 0x59] {
            for overflow in [false, true] {
                for initial_ixc in [false, true] {
                    // An unrelated dirty home, then bounded inexact register ADDPS with guest
                    // PE already sticky, then a cold packed memory operation.
                    let code = [0x66, 0x0f, 0xef, 0xee, 0x0f, 0x58, 0xc1, 0x0f, opcode, 0x13];
                    let prepare = |m: &mut Machine| {
                        m.code(CODE, &code);
                        m.sse(29);
                        m.fp_sse_declared = true;
                        m.state.gpr[RBX as usize] = DATA;
                        m.state.rflags |= 1 | (1 << 6);
                        let fp = m.fp.as_mut().unwrap();
                        fp.sse.mxcsr = 0x1fa0;
                        for (reg, bits) in [
                            (0, 0x3f80_0000u32),
                            (1, 0x3440_0000),
                            (2, if overflow { 0x7f7f_ffff } else { 0x3f80_0001 }),
                        ] {
                            fp.sse.xmm[reg] = bits.to_le_bytes().repeat(4).try_into().unwrap();
                        }
                        fp.sse.xmm[5] = [0x55; 16];
                        fp.sse.xmm[6] = [0x33; 16];
                        let rhs = if overflow {
                            0x7f7f_ffffu32
                        } else {
                            0x3f00_0001u32
                        };
                        put(&m.bus, DATA, &rhs.to_le_bytes().repeat(4));
                    };
                    let mut reference = Machine::new(0x153);
                    let mut turbo = Machine::new(0x153);
                    prepare(&mut reference);
                    prepare(&mut turbo);
                    let mut engine = Engine::fresh(&turbo, order);
                    engine.get().test_clobber_xmm_homes_on_mem_helper = true;
                    engine.get().ctx.mem_helper = observe_deferred_mem_helper as *const () as usize;
                    let left = run_reference(&mut reference, 3);
                    let fpsr = (1u64 << 27) | if initial_ixc { 0x10 } else { 0 };
                    DEFERRED_HELPER_FPSR.with(|cell| cell.set(u64::MAX));
                    packed_pair_host_state(fpsr, true);
                    let right = run_turbo(&mut turbo, engine.get(), 3);
                    // The observation helper deliberately changes FPSR to QC|OFC after recording
                    // its entry state; that host-side change must survive the generated code.
                    packed_pair_host_state((1 << 27) | 8, false);
                    assert_eq!(DEFERRED_HELPER_FPSR.with(|cell| cell.get()), fpsr);
                    assert!(engine.get().stats.helper_reads > 0);
                    assert_eq!(engine.get().ctx.deferred_fpsr, 0);
                    assert_eq!(engine.get().stats.retired, if overflow { 2 } else { 3 });
                    assert_eq!(engine.get().stats.general_steps, u64::from(overflow));
                    assert_eq!(turbo.fp.as_ref().unwrap().sse.xmm[5], [0x66; 16]);
                    assert_eq!(
                        difference(&reference, &turbo, &view(&left), &view(&right)),
                        None,
                        "opcode={opcode:x} overflow={overflow} initial_ixc={initial_ixc} order={order:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn packed_fp_memory_closed_xmm_gate_does_not_retire() {
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for code in [
            &[0x0f, 0x58, 0x03][..],
            &[0x0f, 0x59, 0xc1, 0x0f, 0x58, 0x03][..],
        ] {
            let prepare = |m: &mut Machine| {
                m.code(CODE, code);
                m.sse(29);
                m.state.cr0 = m.state.cr0.map(|cr0| cr0 | (1 << 3));
                m.state.gpr[RBX as usize] = DATA;
                put(&m.bus, DATA, &[0; 16]);
            };
            let out = Case::new("closed FP entry gate", 0x154, &prepare)
                .program(code)
                .memory_order(order)
                .budget(2)
                .calls(1)
                .fresh()
                .check();
            assert_eq!(out.stats.retired, 0);
        }
    }
}

#[test]
fn packed_fp_ldmxcsr_ftz_breaks_admission_before_memory_operation() {
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        let code = [0x0f, 0x58, 0xc1, 0x0f, 0xae, 0x53, 0x20, 0x0f, 0x59, 0x13];
        let prepare = |m: &mut Machine| {
            m.code(CODE, &code);
            m.sse(29);
            m.fp_sse_declared = true;
            m.state.gpr[RBX as usize] = DATA;
            let fp = m.fp.as_mut().unwrap();
            fp.sse.mxcsr = 0x1fa0;
            for (reg, bits) in [(0, 0x3f80_0000u32), (1, 0x3440_0000), (2, 0x3f80_0000)] {
                fp.sse.xmm[reg] = bits.to_le_bytes().repeat(4).try_into().unwrap();
            }
            put(&m.bus, DATA, &0x3f00_0000u32.to_le_bytes().repeat(4));
            put(&m.bus, DATA + 0x20, &0x9f80u32.to_le_bytes());
        };
        let mut reference = Machine::new(0x154);
        let mut turbo = Machine::new(0x154);
        prepare(&mut reference);
        prepare(&mut turbo);
        let mut engine = Engine::fresh(&turbo, order);
        let left = run_reference(&mut reference, 3);
        let right = run_turbo(&mut turbo, engine.get(), 3);
        assert_eq!(
            difference(&reference, &turbo, &view(&left), &view(&right)),
            None,
            "{order:?}"
        );
        assert_eq!(right.instructions_executed, 3);
        assert_eq!(
            engine.get().stats.retired,
            2,
            "final memory FP must not use stale admission"
        );
        assert_eq!(engine.get().stats.general_steps, 1);
        assert_ne!(turbo.fp.as_ref().unwrap().sse.mxcsr & 0x8000, 0);
    }
}

#[test]
fn packed_fp_resident_cold_chain_then_mxcsr_change_rechecks_admission() {
    for order in [super::MemoryOrder::Relaxed, super::MemoryOrder::Tso] {
        for opcode in [0x58, 0x59] {
            // The first result is live across a cold fill; LDMXCSR invalidates the proof
            // before a further memory FP operation whose FTZ mode requires replay.
            let code = [
                0x0f, 0x58, 0xc1, 0x0f, opcode, 0x03, 0x0f, 0xae, 0x53, 0x20, 0x0f, opcode, 0x13,
            ];
            let prepare = |m: &mut Machine| {
                m.code(CODE, &code);
                m.sse(29);
                m.fp_sse_declared = true;
                m.state.gpr[RBX as usize] = DATA;
                m.state.rflags |= 1 | (1 << 6);
                let fp = m.fp.as_mut().unwrap();
                fp.sse.mxcsr = 0x1fa0;
                for (reg, bits) in [(0, 0x3f80_0000u32), (1, 0x3440_0000), (2, 0x3f80_0000)] {
                    fp.sse.xmm[reg] = bits.to_le_bytes().repeat(4).try_into().unwrap();
                }
                put(&m.bus, DATA, &0x3f00_0001u32.to_le_bytes().repeat(4));
                put(&m.bus, DATA + 0x20, &0x9f80u32.to_le_bytes());
            };
            let mut reference = Machine::new(0x155);
            let mut turbo = Machine::new(0x155);
            prepare(&mut reference);
            prepare(&mut turbo);
            let mut engine = Engine::fresh(&turbo, order);
            engine.get().test_clobber_xmm_homes_on_mem_helper = true;
            let left = run_reference(&mut reference, 4);
            let right = run_turbo(&mut turbo, engine.get(), 4);
            assert!(engine.get().stats.helper_reads > 0, "cold memory fill");
            assert_eq!(engine.get().stats.retired, 3);
            assert_eq!(engine.get().stats.general_steps, 1);
            assert_eq!(right.instructions_executed, 4);
            assert_eq!(
                difference(&reference, &turbo, &view(&left), &view(&right)),
                None,
                "opcode={opcode:x} order={order:?}"
            );
        }
    }
}
