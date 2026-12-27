//! The application processor between SIPI and long mode, on the board's RAM (S6-16c).
//!
//! After a SIPI the processor is a [`LegacyCpu`](crate::vcpu::LegacyCpu): the real-mode model of
//! the trampoline ([`RealModeCpu`]), then, after its far jump into a protected code segment, the
//! protected-mode model ([`ProtectedCpu`]) up to the far jump into 64-bit code.
//! [`run_legacy`] executes it step by step in the shared RAM of the board; at that boundary
//! the state becomes a `LongModeState`
//! ([`ProtectedCpu::into_long_mode`], S6-16b), `legacy` is `None`, and the caller continues with the
//! ordinary long-mode quantum in the same call (`BoardSmpHost::run`).
//!
//! What the models see is RAM only ([`BoardRam`]): an instruction fetch, a data access, a
//! descriptor or page-table access outside the board's RAM (MMIO, ROM, a hole) is a refusal of the
//! model, which is an [`ApLegacyRefusal`] here, never a panic and never a device access. Writes the
//! models make (the `LOCK BTS` operand, the accessed bit of a descriptor) go through
//! `PhysicalMemory::store_bytes`, the tracked path that advances the code generation of the written
//! pages like every other guest store. The accessed and dirty bits of a paging entry are one host
//! compare-exchange of the entry (`PhysicalMemory::compare_replace_u64`, S6-31b).
//!
//! Not here: interrupts and NMI in legacy mode (the board refuses NMI, `deliver_pending_nmi`), the
//! devices of the board (the trampoline models have no port or MMIO access), an instruction budget
//! per device tick. The clock is the scheduler's: the call returns what it retired and moves nothing.

// No production caller yet: the scheduler is wired in by S6-16d/S6-17; tests exercise it now.
#![cfg_attr(not(test), allow(dead_code))]

use crate::bus::{DescriptorGate, SplitLockGate};
use crate::smp_scheduler::{Executed, RunFailure};
use crate::vcpu::LegacyCpu;
use crate::{
    FirmwareBoardError, GuestPhysicalAddress, LoadedFirmwareBoard, MemoryRegionKind, PhysicalMemory,
};
use od_isa::long_mode_entry::LongEntryRefusal;
use od_isa::protected_exec::{ProtectedCpu, ProtectedEntryRefusal, ProtectedRefusal};
use od_isa::real_mode_exec::{CR0_PE, RealModeMemory, RealModeRefusal};
use std::cell::RefCell;

/// Why an application processor in legacy mode could not go on. The processor keeps its state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ApLegacyRefusal {
    /// The real-mode model refused the instruction at `CS:IP` (unsupported form, an access outside
    /// the RAM of the board, a limit, ...).
    Real(RealModeRefusal),
    /// The protected-mode model refused (the same for the compatibility and 64-bit steps).
    Protected(ProtectedRefusal),
    /// The processor left real mode but `ProtectedCpu::from_real_entry` refused the entry.
    ProtectedEntry(ProtectedEntryRefusal),
    /// The 64-bit jump retired but the state is not a 64-bit one `into_long_mode` can convert.
    LongEntry(LongEntryRefusal),
    /// The worker could not acquire exclusive RAM access before executing the instruction.
    DescriptorGate(String),
}

/// What [`run_legacy`] did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct LegacyRun {
    /// The legacy steps retired by the call (the unit of the budget).
    pub(crate) executed: Executed,
    /// The state of the vCPU is a `LongModeState` now (`legacy` is `None`): the caller continues
    /// with the long-mode quantum on what is left of the budget.
    pub(crate) entered_long_mode: bool,
}

/// RAM of the board as the memory of the legacy models: a byte is readable or writable only in a
/// region of kind RAM, so MMIO, ROM, the framebuffer and holes are refused.
pub(crate) struct BoardRam<'a> {
    memory: &'a PhysicalMemory,
    page_table_reads: Option<RefCell<Vec<u64>>>,
}

impl<'a> BoardRam<'a> {
    pub(crate) fn new(memory: &'a PhysicalMemory) -> Self {
        Self {
            memory,
            page_table_reads: None,
        }
    }

    fn ram_address(&self, linear: u32) -> Option<GuestPhysicalAddress> {
        let address = GuestPhysicalAddress::new(u64::from(linear));
        (self.memory.locate_region_kind(address, 1) == Ok(MemoryRegionKind::Ram)).then_some(address)
    }

    /// The 8 bytes of an 8-aligned page-table entry, all in one RAM region (S6-31b).
    fn entry_address(&self, linear: u32) -> Option<GuestPhysicalAddress> {
        let address = GuestPhysicalAddress::new(u64::from(linear));
        (linear.is_multiple_of(8)
            && self.memory.locate_region_kind(address, 8) == Ok(MemoryRegionKind::Ram))
        .then_some(address)
    }

    fn entry_address_phys(&self, physical: u64) -> Option<GuestPhysicalAddress> {
        let address = GuestPhysicalAddress::new(physical);
        (physical.is_multiple_of(8)
            && self.memory.locate_region_kind(address, 8) == Ok(MemoryRegionKind::Ram))
        .then_some(address)
    }
}

impl RealModeMemory for BoardRam<'_> {
    fn read_u8(&self, linear: u32) -> Option<u8> {
        self.memory.load_u8(self.ram_address(linear)?).ok()
    }

    fn can_write(&self, linear: u32) -> bool {
        self.ram_address(linear).is_some()
    }

    fn write_u8(&mut self, linear: u32, value: u8) -> bool {
        match self.ram_address(linear) {
            Some(address) => self.memory.store_bytes(address, &[value], |_| {}).is_ok(),
            None => false,
        }
    }

    fn validate_protected_descriptor(
        &self,
        physical: &[u32; 8],
        image: &[u8; 8],
        accessed_write: Option<u32>,
    ) -> bool {
        let Some(entries) = &self.page_table_reads else {
            return true;
        };
        let entries = entries.borrow();
        // A descriptor byte must not alias an entry used by any walk of this step.
        // Even an already-Accessed descriptor may be changed by the deferred paging A/D.
        accessed_write.is_none_or(|address| address == physical[5])
            && physical.iter().zip(image).all(|(&address, &byte)| {
                !entries
                    .iter()
                    .any(|&entry| u64::from(address).wrapping_sub(entry) < 8)
                    && self.read_u8(address) == Some(byte)
            })
    }

    /// S6-31b: one aligned 8-byte load. An entry that is not 8-aligned or leaves the RAM region
    /// has no 8-byte cell; it is read byte by byte (the default of the trait), never a host
    /// load of an unaligned cell.
    fn read_u64(&self, linear: u32) -> Option<u64> {
        let value = match self.entry_address(linear) {
            Some(address) => self.memory.load_u64(address).ok()?,
            None => {
                let mut bytes = [0u8; 8];
                for (i, slot) in bytes.iter_mut().enumerate() {
                    *slot = u32::checked_add(linear, i as u32).and_then(|a| self.read_u8(a))?;
                }
                u64::from_le_bytes(bytes)
            }
        };
        if let Some(entries) = &self.page_table_reads {
            let mut entries = entries.borrow_mut();
            if !entries.contains(&u64::from(linear)) {
                entries.push(u64::from(linear));
            }
        }
        Some(value)
    }

    fn read_u64_phys(&self, physical: u64) -> Option<u64> {
        let address = self.entry_address_phys(physical)?;
        let value = self.memory.load_u64(address).ok()?;
        if let Some(entries) = &self.page_table_reads {
            let mut entries = entries.borrow_mut();
            if !entries.contains(&physical) {
                entries.push(physical);
            }
        }
        Some(value)
    }

    fn supports_wide_physical_addresses(&self) -> bool {
        true
    }

    fn can_write_phys(&self, physical: u64) -> bool {
        self.memory
            .locate_region_kind(GuestPhysicalAddress::new(physical), 1)
            == Ok(MemoryRegionKind::Ram)
    }

    /// S6-31b: one host compare-exchange of the entry (`PhysicalMemory::compare_replace_u64`,
    /// S6-31), so another vCPU's concurrent change of the entry is never overwritten. Replaces
    /// the read-then-write of `or_u8` (S6-25). `None` for an entry that is not an 8-aligned cell
    /// of one RAM region or whose write is refused (nothing is written).
    fn compare_replace_entry(
        &mut self,
        linear: u32,
        expected: u64,
        replacement: u64,
    ) -> Option<Result<(), u64>> {
        let address = self.entry_address(linear)?;
        self.memory
            .compare_replace_u64(address, expected, replacement, |_| {})
            .ok()
    }

    fn compare_replace_entry_phys(
        &mut self,
        physical: u64,
        expected: u64,
        replacement: u64,
    ) -> Option<Result<(), u64>> {
        let address = self.entry_address_phys(physical)?;
        self.memory
            .compare_replace_u64(address, expected, replacement, |_| {})
            .ok()
    }
}

/// Run the legacy model of vCPU `cpu` for at most `budget` steps on the RAM of `board`.
///
/// Before every step, in this order: a real-mode processor whose far jump loaded a protected code
/// segment becomes the protected-mode model; a protected-mode processor whose 64-bit jump retired
/// becomes the long-mode state (neither costs a step, so a call that is handed such a processor
/// retires nothing and hands over at once); `stop()` is polled (true: the call ends); the budget is
/// checked (used up: the call ends). Then one step of the model. A refusal ends the call with
/// [`FirmwareBoardError::ApLegacyRefused`]. The refused instruction does not retire. Completed
/// steps stay in the vCPU and their execution counts accompany the refusal for the scheduler to
/// charge. A protected-mode refusal can leave the page-walk A/D prefix committed.
///
/// At the hand-over `IA32_EFER` of the model goes to `guest_efer`; the state is
/// [`ProtectedCpu::into_long_mode`] of the model with the vCPU's own `state` as the preserved one,
/// so its CR3 is the trampoline's, not the board's.
pub(crate) fn run_legacy(
    board: &mut LoadedFirmwareBoard,
    cpu: usize,
    budget: u64,
    stop: &mut dyn FnMut() -> bool,
) -> Result<LegacyRun, RunFailure<FirmwareBoardError>> {
    let vcpu = board
        .vcpu_mut(cpu)
        .ok_or(FirmwareBoardError::Config("ap legacy: no such vCPU"))?;
    // The vCPU and the RAM are two disjoint parts of the board: take the vCPU out for the call.
    let mut taken = std::mem::replace(vcpu, crate::vcpu::Vcpu::new_ap(cpu));
    let result = {
        let (memory, _) = board.bus_mut().split_for_pio_step();
        run_legacy_on(&mut taken, memory, cpu, budget, stop, None)
    };
    *board.vcpu_mut(cpu).expect("the vCPU was found above") = taken;
    result
}

/// [`run_legacy`] on what it needs: the vCPU and the RAM (the vCPU threads of the parallel mode,
/// S6-34, call it with the vCPU they own and the shared reference to the RAM).
pub(crate) fn run_legacy_on(
    vcpu: &mut crate::vcpu::Vcpu,
    memory: &PhysicalMemory,
    cpu: usize,
    budget: u64,
    stop: &mut dyn FnMut() -> bool,
    gate: Option<&dyn SplitLockGate>,
) -> Result<LegacyRun, RunFailure<FirmwareBoardError>> {
    const NO_LEGACY: FirmwareBoardError =
        FirmwareBoardError::Config("ap legacy: the vCPU is not in a legacy mode");
    let mut model = vcpu.legacy.take().ok_or(NO_LEGACY)?;
    // ISSUE-839: the real-mode steps read only IA32_MISC_ENABLE; the snapshot of the vCPU cell
    // is current because nothing writes the cell while this AP runs real-mode steps.
    if let LegacyCpu::Real(real) = &mut model {
        real.msr = od_isa::real_mode_exec::MsrSource::MiscEnable {
            value: vcpu.guest_misc_enable,
        };
    }
    let preserved = vcpu.state.clone();
    let mut retired = 0u64;
    let (mut handed_over, mut refusal) = (None, None);
    {
        let mut ram = BoardRam::new(memory);
        ram.page_table_reads = gate.map(|_| RefCell::default());
        loop {
            // The transitions cost no step.
            if let LegacyCpu::Real(real) = &model
                && real.cs_protected.is_some()
                && real.mode.cr0 & CR0_PE != 0
            {
                match ProtectedCpu::from_real_entry(real) {
                    Ok(mut protected) => {
                        protected.windows_msrs = Some((vcpu.guest_pat, vcpu.guest_misc_enable));
                        model = LegacyCpu::Protected(protected);
                    }
                    Err(error) => {
                        refusal = Some(ApLegacyRefusal::ProtectedEntry(error));
                        break;
                    }
                }
            }
            if let LegacyCpu::Protected(protected) = &model
                && (protected.target_entered
                    || (protected.efer & od_isa::protected_exec::EFER_LMA != 0
                        && protected.cs.flags & 0x6 == 0x2
                        && protected.cr0 & (CR0_PE | od_isa::protected_exec::CR0_PG)
                            == (CR0_PE | od_isa::protected_exec::CR0_PG)
                        && protected.cr4 & od_isa::protected_exec::CR4_PAE != 0))
            {
                match protected.into_long_code_mode(&preserved) {
                    Ok(state) => handed_over = Some((state, protected.efer)),
                    Err(error) => refusal = Some(ApLegacyRefusal::LongEntry(error)),
                }
                break;
            }
            if stop() || retired >= budget {
                break;
            }
            // Take the lease before any fetch walk. ProtectedCpu::step defers A/D through
            // the commit (or refusal), so the lease must also cover those writes.
            let _lease = match gate.map(DescriptorGate::acquire).transpose() {
                Ok(lease) => lease,
                Err(error) => {
                    refusal = Some(ApLegacyRefusal::DescriptorGate(error));
                    break;
                }
            };
            if let Some(entries) = &mut ram.page_table_reads {
                entries.get_mut().clear();
            }
            let stepped = match &mut model {
                LegacyCpu::Real(real) => real
                    .step(&mut ram)
                    .map(|_| ())
                    .map_err(ApLegacyRefusal::Real),
                LegacyCpu::Protected(protected) => protected
                    .step(&mut ram)
                    .map(|_| ())
                    .map_err(ApLegacyRefusal::Protected),
            };
            match stepped {
                Ok(()) => retired += 1,
                Err(error) => {
                    refusal = Some(error);
                    break;
                }
            }
        }
    }
    let executed = Executed {
        retired,
        ..Executed::default()
    };
    if let LegacyCpu::Protected(protected) = &model
        && let Some((pat, misc)) = protected.windows_msrs
    {
        vcpu.guest_pat = pat;
        vcpu.guest_misc_enable = misc;
    }
    if let Some(refusal) = refusal {
        vcpu.legacy = Some(model);
        return Err(RunFailure::after(
            executed,
            FirmwareBoardError::ApLegacyRefused { cpu, refusal },
        ));
    }
    if let Some((state, efer)) = handed_over {
        vcpu.state = state;
        vcpu.guest_efer = efer;
        vcpu.legacy = None;
        return Ok(LegacyRun {
            executed,
            entered_long_mode: true,
        });
    }
    vcpu.legacy = Some(model);
    Ok(LegacyRun {
        executed,
        entered_long_mode: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firmware_board::vcpu_quantum::fixture;
    use crate::smp_scheduler::{
        BoardSmpHost, Finished, QuantumPolicy, SmpError, SmpHost, SmpScheduler, StopRequest,
    };
    use crate::vcpu::{
        AP_INIT_EDX, LINUX_AP_CPUID_PROFILE, POWER_ON_CR0, VcpuCpuid, init_cpu, init_cpu_for,
    };
    use crate::{
        FirmwareBoardConfig, LOCAL_APIC_MMIO_BASE, PciEcam, firmware_board::assemble_board,
    };
    use od_isa::legacy_mode::RealModeState;
    use od_isa::protected_exec::ProtectedRefusal;
    use od_isa::real_mode_exec::{ImageMemoryMut, RealModeCpu};
    use od_isa::{CpuActivity, LongModeState, Register, cpuid::CpuidProfile};

    // ---- the test trampoline -------------------------------------------------------------------
    //
    // Only forms of S6-14a. SIPI vector 0x08: the AP starts at 0800:0000, physical 0x8000.
    //
    //   real mode, 0x8000 (14 steps)           protected mode, 0x8200 (14 steps)
    //   cli                                    mov ss,edx            (EDX = 0x18)
    //   mov ax,cs; mov ds,ax; mov es,ax;       mov ds,edx; mov es,edx
    //     mov ss,ax                            mov eax,0x6b0; mov cr4,eax
    //   lock bts ds:LOCK,0; jae; (pause; jmp)  mov eax,PML4; mov cr3,eax
    //   mov esp,0x7000                         mov ecx,EFER_MSR; mov eax,ds:EFER_LO;
    //   lidt ds:IDTR; lgdt ds:GDTR               mov edx,ds:EFER_HI; wrmsr
    //   mov dx,0x18                            mov eax,0x80050033; mov cr0,eax   (PG: IA-32e)
    //   mov eax,0x50033; mov cr0,eax           jmp 0x10:0x8300   (compatibility -> 64-bit CS)
    //   jmp 0x08:0x8200
    //   64-bit, 0x8300 (1 step): jmp qword [rip+..]  to the cell JUMP_CELL = LONG_CODE
    //   long mode, 0x8500: mov eax,MARK; mov ebx,MARKER; mov [rbx],eax; hlt
    const SIPI_VECTOR: u8 = 0x08;
    const REAL_AT: u64 = 0x8000;
    const LOCK: u64 = 0x8100;
    const IDTR_AT: u64 = 0x8140;
    const GDTR_AT: u64 = 0x8130;
    const PROTECTED_AT: u64 = 0x8200;
    const COMPAT_AT: u64 = 0x8300;
    const CELLS_AT: u64 = 0x8400;
    const JUMP_CELL: u64 = 0x8408;
    const LONG_AT: u64 = 0x8500;
    const GDT_AT: u64 = 0x9100;
    const MARKER: u64 = 0xA000;
    const MARK: u32 = 0x4D41_524B;
    const BSP_PML4: u64 = 0x1000;
    const PML4: u64 = 0x4000;
    const PDPT: u64 = 0x5000;
    const PD: u64 = 0x6000;
    /// Steps of the trampoline up to and including the 64-bit jump: 14 in real mode, 14 in
    /// protected mode (the far jumps included), 1 in the 64-bit code segment.
    const LEGACY_STEPS: u64 = 29;
    /// Steps of the long-mode program: two `MOV r32, imm32`, the store and the `HLT`.
    const LONG_STEPS: u64 = 4;
    const RAM_IMAGE: usize = 0xB000;
    const FLAT_CODE: [u8; 8] = [0xFF, 0xFF, 0, 0, 0, 0x9B, 0xCF, 0];
    const CODE64: [u8; 8] = [0xFF, 0xFF, 0, 0, 0, 0x9B, 0xAF, 0];
    /// Data with the accessed bit clear: the load into `SS` sets it (a write through the tracked path).
    const DATA_A_CLEAR: [u8; 8] = [0xFF, 0xFF, 0, 0, 0, 0x92, 0xCF, 0];

    fn le32(value: u32) -> [u8; 4] {
        value.to_le_bytes()
    }

    fn real_block() -> Vec<u8> {
        let mut code = vec![0xFA, 0x8C, 0xC8, 0x8E, 0xD8, 0x8E, 0xC0, 0x8E, 0xD0];
        // lock bts DWORD PTR ds:LOCK, 0; jae +4; pause; jmp back to the lock bts.
        code.extend([
            0x66,
            0xF0,
            0x0F,
            0xBA,
            0x2E,
            (LOCK - REAL_AT) as u8,
            0x01,
            0x00,
        ]);
        code.extend([0x73, 0x04, 0xF3, 0x90, 0xEB, 0xF2]);
        code.extend([0x66, 0xBC, 0x00, 0x70, 0x00, 0x00]); // mov esp, 0x7000
        code.extend([0x66, 0x0F, 0x01, 0x1E, (IDTR_AT - REAL_AT) as u8, 0x01]); // lidt
        code.extend([0x66, 0x0F, 0x01, 0x16, (GDTR_AT - REAL_AT) as u8, 0x01]); // lgdt
        code.extend([0xBA, 0x18, 0x00]); // mov dx, 0x18
        code.extend([0x66, 0xB8, 0x33, 0x00, 0x05, 0x00]); // mov eax, 0x50033
        code.extend([0x0F, 0x22, 0xC0]); // mov cr0, eax
        code.extend([0x66, 0xEA]);
        code.extend(le32(PROTECTED_AT as u32));
        code.extend([0x08, 0x00]); // jmp 0x08:PROTECTED_AT
        code
    }

    fn protected_block(first_read: u32) -> Vec<u8> {
        let mut code = vec![0x8E, 0xD2, 0x8E, 0xDA, 0x8E, 0xC2]; // mov ss/ds/es, edx
        code.extend([0xB8]);
        code.extend(le32(0x6B0));
        code.extend([0x0F, 0x22, 0xE0]); // mov cr4, eax
        code.extend([0xB8]);
        code.extend(le32(PML4 as u32));
        code.extend([0x0F, 0x22, 0xD8]); // mov cr3, eax
        code.extend([0xB9, 0x80, 0x00, 0x00, 0xC0]); // mov ecx, EFER
        code.extend([0xA1]);
        code.extend(le32(first_read)); // mov eax, ds:EFER_LO
        code.extend([0x8B, 0x15]);
        code.extend(le32((CELLS_AT + 4) as u32)); // mov edx, ds:EFER_HI
        code.extend([0x0F, 0x30]); // wrmsr
        code.extend([0xB8]);
        code.extend(le32(0x8005_0033));
        code.extend([0x0F, 0x22, 0xC0]); // mov cr0, eax
        code.extend([0xEA]);
        code.extend(le32(COMPAT_AT as u32));
        code.extend([0x10, 0x00]); // jmp 0x10:COMPAT_AT
        code
    }

    fn long_block() -> Vec<u8> {
        let mut code = vec![0xB8];
        code.extend(le32(MARK));
        code.extend([0xBB]);
        code.extend(le32(MARKER as u32));
        code.extend([0x89, 0x83, 0, 0, 0, 0]); // mov [rbx+0], eax
        code.push(0xF4);
        code
    }

    /// Everything the test trampoline needs in RAM, as (address, bytes).
    fn trampoline(first_read: u32) -> Vec<(u64, Vec<u8>)> {
        let mut gdt = Vec::new();
        for descriptor in [[0u8; 8], FLAT_CODE, CODE64, DATA_A_CLEAR] {
            gdt.extend(descriptor);
        }
        let mut gdtr = vec![0x1F, 0x00];
        gdtr.extend(le32(GDT_AT as u32));
        let mut idtr = vec![0x00, 0x00];
        idtr.extend(le32(0));
        let jmp_rip = {
            let mut code = vec![0xFF, 0x25];
            code.extend((((JUMP_CELL as i64) - (COMPAT_AT as i64 + 6)) as i32).to_le_bytes());
            code
        };
        let mut cells = Vec::new();
        cells.extend(le32(0x901)); // EFER low: SCE | LME | NXE
        cells.extend(le32(0)); // EFER high
        cells.extend(LONG_AT.to_le_bytes()); // JUMP_CELL
        let qword = |value: u64| value.to_le_bytes().to_vec();
        vec![
            (REAL_AT, real_block()),
            (GDTR_AT, gdtr),
            (IDTR_AT, idtr),
            (PROTECTED_AT, protected_block(first_read)),
            (COMPAT_AT, jmp_rip),
            (CELLS_AT, cells),
            (LONG_AT, long_block()),
            (GDT_AT, gdt),
            // PML4[0] -> PDPT, PDPT[0] -> PD, PD[0] = a 2 MiB page at 0 (present, writable, PS).
            (PML4, qword(PDPT | 3)),
            (PDPT, qword(PD | 3)),
            (PD, qword(0x83)),
        ]
    }

    fn board_with(vcpus: usize, patches: &[(u64, Vec<u8>)]) -> LoadedFirmwareBoard {
        let config = FirmwareBoardConfig {
            vcpu_count: vcpus,
            ..FirmwareBoardConfig::default()
        };
        let mut board = assemble_board(&config, PciEcam::new(), None, None)
            .unwrap()
            .into_linux_board(BSP_PML4, 0x1000)
            .unwrap();
        board.enable_clock_owner().unwrap();
        for (at, bytes) in patches {
            board
                .bus_mut()
                .patch_physical_ram(GuestPhysicalAddress::new(*at), bytes)
                .unwrap();
        }
        board
    }

    fn board() -> LoadedFirmwareBoard {
        board_with(2, &trampoline((CELLS_AT) as u32))
    }

    fn ram(board: &mut LoadedFirmwareBoard, at: u64, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        let (memory, _) = board.bus_mut().split_for_pio_step();
        memory
            .load_bytes(GuestPhysicalAddress::new(at), &mut bytes)
            .unwrap();
        bytes
    }

    fn generation(board: &mut LoadedFirmwareBoard, at: u64) -> u64 {
        board
            .bus_mut()
            .code_page_generation(GuestPhysicalAddress::new(at))
            .unwrap()
    }

    const INIT_ASSERT: u32 = (5 << 8) | (3 << 14);
    const NMI: u32 = 4 << 8;
    fn sipi(vector: u8) -> u32 {
        (6 << 8) | u32::from(vector)
    }

    /// The long-mode quantum of a vCPU of this board: the board's own (S6-16d,
    /// `run_vcpu_set_quantum`): the vCPU's own CR3 (the trampoline's) and its own `guest_efer`
    /// (0xD01, not `FIRMWARE_EFER` 0xD00), the Local APIC of the vCPU, its own boundary hook.
    fn long_quantum(
        board: &mut LoadedFirmwareBoard,
        cpu: usize,
        budget: u64,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<Executed, RunFailure<FirmwareBoardError>> {
        fixture::with_set(|set| board.run_vcpu_set_quantum(cpu, budget, stop, set))
    }

    /// What the boot processor does: its first call sends INIT and SIPI to the AP (when `send`),
    /// the second halts it. One instruction each.
    fn bsp_or_long(
        board: &mut LoadedFirmwareBoard,
        cpu: usize,
        budget: u64,
        stop: &mut dyn FnMut() -> bool,
        call: &mut u32,
        send: bool,
    ) -> Result<Executed, RunFailure<FirmwareBoardError>> {
        if cpu != 0 {
            return long_quantum(board, cpu, budget, stop);
        }
        *call += 1;
        if *call == 1 && send {
            let apic = board.local_apic_of(0).unwrap();
            apic.write_icr(0, 1, INIT_ASSERT).unwrap();
            apic.write_icr(0, 1, sipi(SIPI_VECTOR)).unwrap();
        } else {
            board.vcpu_mut(0).unwrap().state.activity = Some(CpuActivity::Halted);
        }
        Ok(Executed {
            retired: 1,
            ..Executed::default()
        })
    }

    /// The final state of one whole run, to compare runs with each other.
    #[derive(Debug, PartialEq)]
    struct Outcome {
        finished: Finished,
        ap: LongModeState,
        ap_efer: u64,
        ap_retired: u64,
        bsp_retired: u64,
        ram: Vec<u8>,
        now_ns: u64,
    }

    fn run_whole(policy: QuantumPolicy, budget: u64) -> Outcome {
        let mut board = board();
        let mut call = 0;
        let (finished, counters) = {
            let mut host = BoardSmpHost::new(
                &mut board,
                |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                    bsp_or_long(board, cpu, budget, stop, &mut call, true)
                },
            )
            .unwrap();
            let mut scheduler = SmpScheduler::new(2, policy, StopRequest::new()).unwrap();
            let finished = scheduler.run(&mut host, budget).unwrap();
            (finished, scheduler.counters().to_vec())
        };
        let now_ns = board.clock().now_ns();
        let ap = board.vcpu(1).unwrap();
        assert!(ap.legacy.is_none());
        let (state, efer) = (ap.state.clone(), ap.guest_efer);
        Outcome {
            finished,
            ap: state,
            ap_efer: efer,
            ap_retired: counters[1].retired,
            bsp_retired: counters[0].retired,
            ram: ram(&mut board, 0, RAM_IMAGE),
            now_ns,
        }
    }

    // ---- the whole path ------------------------------------------------------------------------

    #[test]
    fn an_ap_started_by_sipi_runs_the_trampoline_to_long_mode_and_the_program_stores_its_marker() {
        let outcome = run_whole(QuantumPolicy::default(), 1_000);
        assert_eq!(outcome.finished, Finished::AllIdle);
        // The long-mode program ran on the state of the hand-over and halted.
        assert_eq!(&outcome.ram[MARKER as usize..][..4], &le32(MARK));
        assert_eq!(outcome.ap.activity, Some(CpuActivity::Halted));
        assert_eq!(outcome.ap.cs_selector, Some(0x10));
        assert_eq!(outcome.ap.cr3, Some(PML4));
        assert_eq!(outcome.ap.cr0, Some(0x8005_0033));
        assert_eq!(outcome.ap_efer, 0xD01);
        assert_eq!(
            outcome.ap.rip,
            LONG_AT + 0x10 + 1,
            "the HLT retired: RIP after it"
        );
        // The count is the length of the path worked out by hand (see the table above); the
        // boot processor retired two (send, halt).
        assert_eq!(outcome.ap_retired, LEGACY_STEPS + LONG_STEPS);
        assert_eq!(outcome.bsp_retired, 2);
        // One nanosecond per retired instruction, nothing else moved the clock.
        assert_eq!(outcome.now_ns, 2 + LEGACY_STEPS + LONG_STEPS);
    }

    #[test]
    fn m1b_ap_ltr_m16_retires_through_the_long_mode_quantum() {
        let mut patches = trampoline(CELLS_AT as u32);
        patches.iter_mut().find(|(at, _)| *at == LONG_AT).unwrap().1 =
            vec![0x0f, 0x00, 0x9f, 0x00, 0x01, 0, 0];
        patches.iter_mut().find(|(at, _)| *at == GDTR_AT).unwrap().1[..2]
            .copy_from_slice(&0x2fu16.to_le_bytes());
        let tss = vec![
            0x67, 0x45, 0x78, 0x56, 0x34, 0x89, 0x91, 0x12, 0x00, 0x80, 0xff, 0xff, 0, 0, 0, 0,
        ];
        patches.push((GDT_AT + 0x20, tss));
        patches.push((0xA100, 0x20u16.to_le_bytes().to_vec()));
        let mut board = board_with(2, &patches);
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        let legacy = run_legacy(&mut board, 1, LEGACY_STEPS, &mut || false).unwrap();
        assert!(legacy.entered_long_mode);
        assert_eq!(board.vcpu(1).unwrap().state.rip, COMPAT_AT);
        board.vcpu_mut(1).unwrap().state.gpr[Register::Rdi as usize] = 0xA000;

        let jump =
            fixture::with_set(|set| board.run_vcpu_set_quantum(1, 1, &mut || false, set)).unwrap();
        assert_eq!(jump.retired, 1);
        assert_eq!(board.vcpu(1).unwrap().state.rip, LONG_AT);

        let executed =
            fixture::with_set(|set| board.run_vcpu_set_quantum(1, 1, &mut || false, set)).unwrap();
        assert_eq!(executed.retired, 1);
        let ap = board.vcpu(1).unwrap();
        assert_eq!(ap.state.rip, LONG_AT + 7);
        let tr = ap.state.tr.expect("LTR m16 loads the AP task register");
        assert_eq!(tr.selector, 0x20);
        assert_eq!(tr.base, 0xffff_8000_1234_5678);
        assert_eq!(tr.access, 0x8b);
        assert_eq!(ram(&mut board, GDT_AT + 0x25, 1), [0x8b]);
    }

    /// The trampoline's bytes run by the models alone on an image (no board): the RAM image and the
    /// protected-mode model at the 64-bit jump, after 14 + 15 steps (the last of them is the
    /// refusal `Mode64TargetEntered`, which retires nothing).
    fn isolated_run() -> (ProtectedCpu, Vec<u8>) {
        let mut image = vec![0u8; RAM_IMAGE];
        for (at, bytes) in trampoline(CELLS_AT as u32) {
            image[at as usize..at as usize + bytes.len()].copy_from_slice(&bytes);
        }
        let mut real = RealModeCpu {
            mode: init_cpu(POWER_ON_CR0).mode.after_sipi(SIPI_VECTOR),
            ..init_cpu(POWER_ON_CR0)
        };
        let mut memory = ImageMemoryMut {
            base: 0,
            bytes: &mut image,
        };
        let run = real.run(&mut memory, 100);
        assert_eq!((run.steps, run.stop.is_some()), (14, true), "{run:?}");
        let mut protected = ProtectedCpu::from_real_entry(&real).unwrap();
        let run = protected.run(&mut memory, 100);
        assert_eq!(run.steps, LEGACY_STEPS - 14, "{run:?}");
        assert!(matches!(
            run.stop,
            Some(ProtectedRefusal::Mode64TargetEntered { rip: LONG_AT })
        ));
        (protected, image)
    }

    #[test]
    fn the_state_at_the_hand_over_is_that_of_the_same_bytes_run_in_isolation() {
        // The budget is the boot processor's two instructions and the AP's legacy path exactly:
        // the AP stops on the hand-over, before the first long-mode instruction.
        let mut board = board();
        // What INIT keeps (`kernel_gs_base`, the FP and SSE state, `syscall`) is taken from the
        // state the vCPU has BEFORE the run, not read back from the vCPU after the hand-over.
        board.vcpu_mut(1).unwrap().state.kernel_gs_base = Some(0x5A5A_0000_1234);
        let preserved = board.vcpu(1).unwrap().state.clone();
        let mut call = 0;
        {
            let mut host = BoardSmpHost::new(
                &mut board,
                |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                    bsp_or_long(board, cpu, budget, stop, &mut call, true)
                },
            )
            .unwrap();
            let mut scheduler =
                SmpScheduler::new(2, QuantumPolicy::default(), StopRequest::new()).unwrap();
            assert_eq!(
                scheduler.run(&mut host, 2 + LEGACY_STEPS).unwrap(),
                Finished::BudgetExhausted
            );
            assert_eq!(scheduler.counters()[1].retired, LEGACY_STEPS);
        }
        let (protected, image) = isolated_run();
        let expected = protected.into_long_mode(&preserved).unwrap();
        let ap = board.vcpu(1).unwrap();
        assert!(ap.legacy.is_none());
        assert_eq!(ap.state, expected);
        // The kept register survived the whole path; the registers the trampoline wrote did not
        // come from `preserved`.
        assert_eq!(ap.state.kernel_gs_base, preserved.kernel_gs_base);
        assert_eq!(ap.state.x87, preserved.x87);
        assert_eq!(ap.state.sse, preserved.sse);
        assert_ne!(ap.state.cr0, preserved.cr0);
        assert_eq!(ap.guest_efer, protected.efer);
        assert_eq!(ap.state.rip, LONG_AT);
        assert_eq!(ap.state.activity, Some(CpuActivity::Running));
        // The RAM is the isolated one too: the accessed bit in the GDT, the lock cell, the
        // accessed and dirty bits of the paging entries the walks of the model used.
        assert_eq!(ram(&mut board, 0, RAM_IMAGE), image);
    }

    #[test]
    fn the_models_writes_advance_the_page_generations_like_a_guest_store() {
        let mut board = board();
        let before = [
            generation(&mut board, LOCK),
            generation(&mut board, GDT_AT),
            generation(&mut board, PD),
            generation(&mut board, MARKER),
        ];
        let mut call = 0;
        let mut host = BoardSmpHost::new(
            &mut board,
            |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                bsp_or_long(board, cpu, budget, stop, &mut call, true)
            },
        )
        .unwrap();
        let mut scheduler =
            SmpScheduler::new(2, QuantumPolicy::default(), StopRequest::new()).unwrap();
        scheduler.run(&mut host, 2 + LEGACY_STEPS).unwrap();
        let after = [
            generation(&mut board, LOCK),
            generation(&mut board, GDT_AT),
            generation(&mut board, PD),
            generation(&mut board, MARKER),
        ];
        // LOCK BTS (the lock cell), the accessed bit of the data descriptor (the GDT page), the
        // accessed bit of the paging entries (the PD page): written; the marker page: not yet.
        assert!(after[0] > before[0], "lock cell page");
        assert!(after[1] > before[1], "GDT page");
        assert!(after[2] > before[2], "page-table page");
        assert_eq!(after[3], before[3], "the marker is stored in long mode");
        assert_eq!(ram(&mut board, LOCK, 4), le32(1));
    }

    #[test]
    fn the_run_is_the_same_under_every_quantum_and_the_same_seed_gives_the_same_run() {
        let whole = run_whole(QuantumPolicy::Fixed(1024), 1_000);
        for quantum in [1, 2, 7, 29, 30] {
            assert_eq!(
                run_whole(QuantumPolicy::Fixed(quantum), 1_000),
                whole,
                "quantum {quantum}"
            );
        }
        let seeded = |seed| QuantumPolicy::Seeded {
            seed,
            min: 1,
            max: 9,
        };
        for seed in [0, 1, 0xDEAD_BEEF, u64::MAX] {
            let first = run_whole(seeded(seed), 1_000);
            assert_eq!(run_whole(seeded(seed), 1_000), first, "seed {seed:#x}");
            // The AP does not depend on how its turns are cut: the same final state as above.
            assert_eq!(first, whole, "seed {seed:#x}");
        }
    }

    // ---- S6-16d: after the hand-over the AP is a vCPU like any other --------------------------------

    /// The boot processor of the test (a long-mode processor of the harness, SMP plan 4.4: it is
    /// not what is proved here) sends INIT and SIPI to the AP with the ICR, waits for the flag the
    /// AP raises in long mode, and sends the first Fixed IPI; its handler sends the next ones.
    fn bsp_program() -> Vec<u8> {
        let mut code = fixture::enable_lapic();
        code.extend(fixture::mov_eax(1 << 24)); // ICR_HIGH: destination APIC ID 1
        code.extend(fixture::imm(&[0x89, 0x83], 0x310));
        code.extend(fixture::mov_eax(INIT_ASSERT));
        code.extend(fixture::store_eax(0x300));
        code.extend(fixture::mov_eax(sipi(SIPI_VECTOR)));
        code.extend(fixture::store_eax(0x300));
        code.extend(fixture::imm(&[0xB9], fixture::FLAG as u32)); // mov ecx, FLAG
        code.extend([0x8B, 0x01, 0x85, 0xC0, 0x74, 0xFA]); // wait: mov eax,[rcx]; test; jz wait
        code.extend(fixture::send_ipi_from_ebx(fixture::TO_AP, 1));
        code.extend(fixture::HLT_LOOP);
        code
    }

    fn lock_add_loop(cell: u64, count: u32) -> Vec<u8> {
        let mut code = fixture::mov_ebx(cell as u32);
        code.extend(fixture::imm(&[0xB9], count)); // mov ecx, count
        code.extend([0xF0, 0x83, 0x03, 0x01]); // lock add dword ptr [rbx], 1
        code.extend([0xFF, 0xC9, 0x75, 0xF8]); // dec ecx; jnz lock add
        code
    }

    const WINDOWS_READY_VECTOR: u8 = 0x32;
    const WINDOWS_READY_HANDLER: u64 = 0x2_4000;

    fn windows_smp_bsp_program() -> Vec<u8> {
        let mut code = fixture::enable_lapic();
        code.push(0xFA); // cli: retain a ready IPI until the atomic sti; hlt
        code.extend(fixture::mov_eax(1 << 24)); // ICR_HIGH: APIC ID 1
        code.extend(fixture::imm(&[0x89, 0x83], 0x310));
        code.extend(fixture::mov_eax(INIT_ASSERT));
        code.extend(fixture::store_eax(0x300));
        code.extend(fixture::mov_eax(sipi(SIPI_VECTOR)));
        code.extend(fixture::store_eax(0x300));
        code.extend(fixture::store_eax(0x300)); // second SIPI is harmless after start
        code.extend([0xFB, 0xF4]); // sti; hlt: wait for AP long mode without burning budget
        code.extend(lock_add_loop(fixture::DATA, 100));
        code.extend(fixture::mov_ebx(LOCAL_APIC_MMIO_BASE as u32));
        code.extend(fixture::send_ipi_from_ebx(fixture::TO_AP, 1));
        code.extend(fixture::HLT_LOOP);
        code
    }

    fn windows_smp_ap_program() -> Vec<u8> {
        let mut code = fixture::enable_lapic();
        code.extend(lock_add_loop(fixture::DATA, 100));
        code.extend(fixture::imm(&[0xB9], fixture::FLAG as u32));
        code.extend(fixture::mov_eax(1));
        code.extend([0x89, 0x01]); // publish AP long-mode readiness
        code.extend(fixture::mov_ebx(LOCAL_APIC_MMIO_BASE as u32));
        code.extend(fixture::send_ipi_from_ebx(WINDOWS_READY_VECTOR, 0));
        code.push(0xFB); // sti
        code.extend(fixture::HLT_LOOP);
        code
    }

    #[derive(Debug, PartialEq)]
    struct WindowsSmpOutcome {
        finished: Finished,
        counters: Vec<crate::smp_scheduler::VcpuCounters>,
        retired: u64,
        vcpus: Vec<crate::vcpu::Vcpu>,
        shared_counter: u32,
        ipis_to_bsp: u32,
        ipis_to_ap: u32,
        now_ns: u64,
        vectors_clear: bool,
    }

    fn windows_smp_board() -> LoadedFirmwareBoard {
        windows_smp_board_from(board())
    }

    fn windows_smp_pci_nvme_board() -> LoadedFirmwareBoard {
        let config = FirmwareBoardConfig {
            nvme: vec![crate::nvme::NvmeConfig::default()],
            nvme_pci: true,
            pci_ecam: true,
            acpi_pm: true,
            acpi_tables: true,
            linux_profile: true,
            vcpu_count: 2,
            ..FirmwareBoardConfig::default()
        };
        let mut board = crate::firmware_board::assemble_board(&config, PciEcam::new(), None, None)
            .unwrap()
            .into_linux_board(BSP_PML4, 0x1000)
            .unwrap();
        board.enable_clock_owner().unwrap();
        for (at, bytes) in trampoline(CELLS_AT as u32) {
            fixture::patch(&mut board, at, &bytes);
        }
        let mut board = windows_smp_board_from(board);
        assert!(board.enable_pit_ioapic_irq());
        assert!(board.enable_uart_ioapic_irq4());
        board
    }

    fn windows_smp_board_from(mut board: LoadedFirmwareBoard) -> LoadedFirmwareBoard {
        const IDT_AP: u64 = 0xE000;
        const PD_L: u64 = 0xC000;
        const PT_L: u64 = 0xD000;
        board.set_cpuid_profile(CpuidProfile::OdX8664V2Windows);
        board.bus_mut().enable_apic_mmio_windows();
        fixture::system(&mut board, true);
        let mut ready_gate = [0u8; 16];
        ready_gate[0..2].copy_from_slice(&(WINDOWS_READY_HANDLER as u16).to_le_bytes());
        ready_gate[2..4].copy_from_slice(&0x08u16.to_le_bytes());
        ready_gate[5] = 0x8E;
        ready_gate[6..8].copy_from_slice(&((WINDOWS_READY_HANDLER >> 16) as u16).to_le_bytes());
        fixture::patch(
            &mut board,
            fixture::IDT_AT + u64::from(WINDOWS_READY_VECTOR) * 16,
            &ready_gate,
        );
        let mut ready_handler = fixture::imm(&[0x41, 0xB8], LOCAL_APIC_MMIO_BASE as u32);
        ready_handler.extend([0x45, 0x31, 0xD2]); // xor r10d, r10d
        ready_handler.extend(fixture::imm(&[0x45, 0x89, 0x90], 0xB0)); // LAPIC EOI
        ready_handler.extend([0x48, 0xCF]); // iretq
        fixture::patch(&mut board, WINDOWS_READY_HANDLER, &ready_handler);
        let cr3_bsp = fixture::tables(&mut board, fixture::TABLES_0, 0x60_0000, 0);
        fixture::patch(&mut board, fixture::CODE_0, &windows_smp_bsp_program());
        fixture::install(
            &mut board,
            0,
            fixture::long_state(fixture::CODE_0, fixture::STACK_0, cr3_bsp, true),
            0xD01,
        );
        let mut idtr = vec![0xFF, 0x0F];
        idtr.extend(le32(IDT_AP as u32));
        fixture::patch(&mut board, IDTR_AT, &idtr);
        fixture::idt(&mut board, IDT_AP, 0x10);
        fixture::patch(&mut board, LONG_AT, &windows_smp_ap_program());
        fixture::patch(&mut board, PDPT + 3 * 8, &(PD_L | 3).to_le_bytes());
        fixture::patch(&mut board, PD_L + 0x1F7 * 8, &(PT_L | 3).to_le_bytes());
        fixture::patch(
            &mut board,
            PT_L,
            &(LOCAL_APIC_MMIO_BASE | 0x13).to_le_bytes(),
        );
        board
    }

    fn run_windows_smp_probe(turbo: bool) -> Option<WindowsSmpOutcome> {
        let mut board = windows_smp_board();
        if turbo {
            let Some(arenas) = crate::turbo::test_arena_parts(2) else {
                assert!(
                    !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                    "the test host must provide two MAP_JIT parts"
                );
                return None;
            };
            if !board.enable_turbo_parts(arenas) {
                assert!(
                    !cfg!(all(target_os = "macos", target_arch = "aarch64")),
                    "the test host must construct one turbo engine per vCPU"
                );
                return None;
            }
        } else {
            board.disable_turbo();
        }
        let (finished, counters, retired, _, long_mode_ns, observations) =
            crate::firmware_board::windows_quantum::run_windows_interleaved(&mut board, 100_000)
                .unwrap();
        assert_eq!(finished, Finished::AllIdle);
        let sipi = counters[1].first_sipi_ns.expect("AP accepted SIPI");
        let long_mode = long_mode_ns[1].expect("AP entered long mode");
        assert!(sipi <= long_mode && long_mode <= board.clock().now_ns());
        assert!(counters[0].halts >= 1);
        assert!(counters[1].halts >= 1);
        let bsp_ipi = board.local_apic_of(0).unwrap().ipi_counts();
        let ap_ipi = board.local_apic_of(1).unwrap().ipi_counts();
        assert_eq!((bsp_ipi.0[0], ap_ipi.1[0]), (3, 3));
        assert_eq!((ap_ipi.0[0], bsp_ipi.1[0]), (4, 4));
        assert!(observations.irq.irqs_delivered >= 7);
        let vectors_clear = (0..2).all(|cpu| {
            [fixture::TO_AP, fixture::TO_BSP, WINDOWS_READY_VECTOR]
                .into_iter()
                .all(|vector| {
                    board.local_apic_of(cpu).unwrap().vector_state(vector) == (false, false)
                })
        });
        if turbo {
            for cpu in 0..2 {
                let stats = board.turbo_engine_for(cpu).unwrap().stats;
                assert!(stats.runs > 0, "vCPU {cpu} turbo engine did not run");
                assert!(stats.compiled_blocks > 0, "vCPU {cpu} did not compile code");
            }
        }
        Some(WindowsSmpOutcome {
            finished,
            counters,
            retired,
            vcpus: (0..2).map(|cpu| board.vcpu(cpu).unwrap().clone()).collect(),
            shared_counter: fixture::dword(&mut board, fixture::DATA),
            ipis_to_bsp: fixture::dword(&mut board, fixture::COUNTER_0),
            ipis_to_ap: fixture::dword(&mut board, fixture::COUNTER_1),
            now_ns: board.clock().now_ns(),
            vectors_clear,
        })
    }

    fn run_windows_tsc_write_probe(
        requested: u64,
        turbo: bool,
        rdtsc_after: bool,
    ) -> Option<(crate::vcpu::Vcpu, crate::vcpu::Vcpu, u64, u64)> {
        let mut board = board();
        board.set_cpuid_profile(CpuidProfile::OdX8664V2Windows);
        board.bus_mut().enable_apic_mmio_windows();
        fixture::system(&mut board, true);
        let cr3_bsp = fixture::tables(&mut board, fixture::TABLES_0, 0x60_0000, 0);
        let mut bsp = fixture::enable_lapic();
        bsp.extend(fixture::mov_eax(1 << 24));
        bsp.extend(fixture::imm(&[0x89, 0x83], 0x310));
        bsp.extend(fixture::mov_eax(INIT_ASSERT));
        bsp.extend(fixture::store_eax(0x300));
        bsp.extend(fixture::mov_eax(sipi(SIPI_VECTOR)));
        bsp.extend(fixture::store_eax(0x300));
        bsp.extend(fixture::HLT_LOOP);
        fixture::patch(&mut board, fixture::CODE_0, &bsp);
        fixture::install(
            &mut board,
            0,
            fixture::long_state(fixture::CODE_0, fixture::STACK_0, cr3_bsp, true),
            0xD01,
        );

        let mut ap = vec![0x90]; // the retired prefix must be accounted before the write is committed
        ap.extend(fixture::imm(&[0xB9], 0x10)); // mov ecx, IA32_TSC
        ap.extend(fixture::mov_eax(requested as u32));
        ap.extend(fixture::imm(&[0xBA], (requested >> 32) as u32));
        ap.extend([0x0f, 0x30]); // wrmsr
        if rdtsc_after {
            ap.extend([0x0f, 0x31]); // rdtsc
        } else {
            ap.extend(fixture::imm(&[0xB9], 0x10));
            ap.extend([0x0f, 0x32]); // rdmsr
        }
        ap.push(0xf4); // hlt
        fixture::patch(&mut board, LONG_AT, &ap);
        if turbo {
            let Some(arenas) = crate::turbo::test_arena_parts(2) else {
                assert!(!cfg!(all(target_os = "macos", target_arch = "aarch64")));
                return None;
            };
            if !board.enable_turbo_parts(arenas) {
                assert!(!cfg!(all(target_os = "macos", target_arch = "aarch64")));
                return None;
            }
        } else {
            board.disable_turbo();
        }
        let (finished, _, retired, _, _, _) =
            crate::firmware_board::windows_quantum::run_windows_interleaved(&mut board, 100_000)
                .unwrap();
        assert_eq!(finished, Finished::AllIdle);
        Some((
            board.vcpu(0).unwrap().clone(),
            board.vcpu(1).unwrap().clone(),
            retired,
            board.clock().now_ns(),
        ))
    }

    #[test]
    fn windows_interleaved_ap_wrmsr_tsc_commits_after_account_and_reads_back() {
        for requested in [0, 0x1234_5678_9abc_def0] {
            for turbo in [false, true] {
                for rdtsc_after in [false, true] {
                    let Some((bsp, ap, retired, now_ns)) =
                        run_windows_tsc_write_probe(requested, turbo, rdtsc_after)
                    else {
                        return;
                    };
                    assert_eq!(bsp.guest_tsc_offset, 0, "the BSP's TSC is independent");
                    assert_eq!(
                        ap.state.gpr[od_isa::Register::Rax as usize],
                        requested as u32 as u64
                    );
                    assert_eq!(
                        ap.state.gpr[od_isa::Register::Rdx as usize],
                        requested >> 32
                    );
                    let read_len = if rdtsc_after { 2 } else { 5 + 2 };
                    assert_eq!(ap.state.rip, LONG_AT + 1 + 5 + 5 + 5 + 2 + read_len + 1);
                    assert!(ap.state.activity == Some(CpuActivity::Halted));
                    assert_ne!(
                        ap.guest_tsc_offset, 0,
                        "the per-AP offset is installed after WRMSR"
                    );
                    assert_eq!(
                        now_ns,
                        retired + 1_000,
                        "the post-write TSC read charges one tick; WRMSR none"
                    );
                }
            }
        }
    }

    #[test]
    fn windows_parallel_starts_ap_and_shares_lock_add_with_fixed_ipis() {
        windows_parallel_exchange_once();
    }

    #[test]
    #[ignore = "long: 1000 Windows 2p Turbo exchanges"]
    fn windows_parallel_exchange_1000_runs() {
        assert!(
            cfg!(all(target_os = "macos", target_arch = "aarch64")),
            "requires native MAP_JIT"
        );
        for _ in 0..1000 {
            windows_parallel_exchange_once();
        }
    }

    fn windows_parallel_exchange_once() {
        let mut board = windows_smp_board();
        board.set_execution_mode(crate::ExecutionMode::Parallel);
        let Some(arenas) = crate::turbo::test_arena_parts(2) else {
            assert!(!cfg!(all(target_os = "macos", target_arch = "aarch64")));
            return;
        };
        assert!(board.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso));
        let (report, observations) =
            crate::firmware_board::windows_quantum::run_windows_parallel(&mut board, 100_000, None)
                .unwrap();
        let ready = fixture::dword(&mut board, fixture::FLAG);
        let shared_counter = fixture::dword(&mut board, fixture::DATA);
        assert_eq!(
            report.finished,
            crate::parallel_run::ParallelFinish::AllIdle,
            "parallel exchange report: {report:?}; ready={ready}; shared_counter={shared_counter}"
        );
        assert_eq!((report.threads_started, report.threads_exited), (2, 2));
        assert_eq!(
            u32::from_le_bytes(ram(&mut board, fixture::DATA, 4).try_into().unwrap()),
            200
        );
        assert_eq!(
            (report.cpus[1].init_applied, report.cpus[1].started),
            (1, 1)
        );
        assert!(report.cpus[1].first_sipi_ns.is_some());
        assert_eq!(report.cpus[1].first_sipi_vector, Some(SIPI_VECTOR));
        assert!(
            report.cpus[1].first_sipi_retired.unwrap()
                <= report.cpus.iter().map(|cpu| cpu.retired).sum()
        );
        assert_eq!(report.cpus[0].first_sipi_vector, None);
        assert_eq!(report.cpus[0].first_sipi_retired, None);
        assert!(report.cpus[1].first_long_mode_ns.is_some());
        assert!(
            observations
                .iter()
                .map(|o| o.smp.irq.irqs_delivered)
                .sum::<u64>()
                >= 7
        );
        for cpu in 0..2 {
            assert_eq!(board.vcpu(cpu).unwrap().activity(), CpuActivity::Halted);
            assert_eq!(
                board.local_apic_of(cpu).unwrap().ipi_counts().0[0],
                if cpu == 0 { 3 } else { 4 }
            );
            for vector in [fixture::TO_AP, fixture::TO_BSP, WINDOWS_READY_VECTOR] {
                assert_eq!(
                    board.local_apic_of(cpu).unwrap().vector_state(vector),
                    (false, false)
                );
            }
            let stats = board.turbo_engine_for(cpu).unwrap().stats;
            assert!(stats.runs > 0 && stats.compiled_blocks > 0);
            assert_eq!(
                board.turbo_engine_for(cpu).unwrap().memory_order(),
                crate::turbo::MemoryOrder::Tso
            );
        }
        assert_eq!(fixture::dword(&mut board, fixture::COUNTER_0), 3);
        assert_eq!(fixture::dword(&mut board, fixture::COUNTER_1), 3);
        assert_eq!(fixture::dword(&mut board, fixture::FLAG), 1);
    }

    #[test]
    #[ignore = "long: 1000 stops during Windows 2p Turbo IPI exchange"]
    fn windows_parallel_stop_during_exchange_1000_runs() {
        use crate::firmware_board::windows_quantum::{
            WindowsParallelObservation, WindowsShared, run_windows_vcpu_quantum,
        };
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ParallelFinish, ThreadRunOptions, run_threads_rooted,
        };
        use crate::smp_scheduler::{QuantumPolicy, SmpScheduler, StopRequest};
        use crate::vm_snapshot::{SnapshotError, VmSnapshot};
        use std::sync::Mutex;
        use std::time::Duration;

        assert!(
            cfg!(all(target_os = "macos", target_arch = "aarch64")),
            "requires native MAP_JIT"
        );
        const ROUNDS: u8 = 100;
        const WAIT: Duration = Duration::from_secs(10);
        let mut stopped_inside = 0;
        for attempt in 0..10_000 {
            let mut board = windows_smp_board();
            let mut handler = fixture::handler_0();
            let cmp = handler
                .windows(4)
                .position(|bytes| bytes == [0x41, 0x83, 0xf9, fixture::ROUNDS as u8])
                .unwrap();
            handler[cmp + 3] = ROUNDS;
            fixture::patch(&mut board, fixture::HANDLER_0, &handler);
            board.set_execution_mode(crate::ExecutionMode::Parallel);
            let arenas = crate::turbo::test_arena_parts(2).expect("two MAP_JIT parts");
            assert!(board.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso));
            let shared = WindowsShared::interleaved(board.efer(), 2);
            let scheduler =
                SmpScheduler::new(2, QuantumPolicy::Fixed(4096), StopRequest::new()).unwrap();
            let observed: Vec<_> = (0..2)
                .map(|_| Mutex::new(WindowsParallelObservation::default()))
                .collect();
            let quantum = |call: crate::parallel_run::QuantumCall<'_, '_>| {
                let mut local = observed[call.cpu].lock().unwrap();
                let WindowsParallelObservation { cpl3_retired, smp } = &mut *local;
                run_windows_vcpu_quantum(call, &shared, cpl3_retired, None, smp, None)
            };
            let (report, inside) = run_threads_rooted(
                &mut board,
                ParallelConfig {
                    quantum: 4096,
                    budget: 1_000_000,
                    ..ParallelConfig::default()
                },
                &quantum,
                None,
                ThreadRunOptions {
                    source_free: true,
                    windows: true,
                    nmi_paging: NmiPaging::Board,
                    discard_startup_port_ticks: true,
                    fetch_cache: true,
                    frame_observer: None,
                    #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                    nvme_scalar: false,
                },
                |control| {
                    let read = |address| {
                        control
                            .bus()
                            .physical_memory()
                            .load_u32(crate::GuestPhysicalAddress::new(address))
                            .unwrap()
                    };
                    assert!(
                        control.wait_until(WAIT, || read(fixture::COUNTER_0) > 0),
                        "attempt {attempt}: exchange did not start"
                    );
                    let proof = match control.stop_all(WAIT) {
                        Ok(proof) => proof,
                        Err(crate::parallel_run::ParallelStopError::Finished) => return false,
                        Err(error) => panic!("attempt {attempt}: STOP failed: {error:?}"),
                    };
                    let first = (
                        read(fixture::COUNTER_0),
                        read(fixture::COUNTER_1),
                        control.retired(),
                        control.now_ns(),
                    );
                    let inside = first.0 > 0 && first.0 < u32::from(ROUNDS);
                    assert_eq!(first.3, proof.now_ns);
                    assert!(VmSnapshot::take_parallel(control, &proof, &scheduler).is_ok());
                    std::thread::sleep(Duration::from_millis(1));
                    assert_eq!(
                        first,
                        (
                            read(fixture::COUNTER_0),
                            read(fixture::COUNTER_1),
                            control.retired(),
                            control.now_ns()
                        )
                    );
                    control.resume();
                    assert_eq!(
                        VmSnapshot::take_parallel(control, &proof, &scheduler),
                        Err(SnapshotError::NotStopped)
                    );
                    assert!(
                        control.wait_finished(WAIT),
                        "attempt {attempt}: resume did not finish"
                    );
                    inside
                },
            )
            .unwrap();
            assert_eq!(
                report.finished,
                ParallelFinish::AllIdle,
                "attempt {attempt}"
            );
            assert_eq!((report.threads_started, report.threads_exited), (2, 2));
            assert_eq!(
                fixture::dword(&mut board, fixture::COUNTER_0),
                u32::from(ROUNDS)
            );
            assert_eq!(
                fixture::dword(&mut board, fixture::COUNTER_1),
                u32::from(ROUNDS)
            );
            for cpu in 0..2 {
                assert_eq!(board.vcpu(cpu).unwrap().activity(), CpuActivity::Halted);
                for vector in [fixture::TO_AP, fixture::TO_BSP] {
                    assert_eq!(
                        board.local_apic_of(cpu).unwrap().vector_state(vector),
                        (false, false)
                    );
                }
                let engine = board.turbo_engine_for(cpu).unwrap();
                assert_eq!(engine.memory_order(), crate::turbo::MemoryOrder::Tso);
                assert!(engine.stats.runs > 0 && engine.stats.compiled_blocks > 0);
            }
            if inside {
                stopped_inside += 1;
                if stopped_inside == 1000 {
                    break;
                }
            }
        }
        assert_eq!(
            stopped_inside, 1000,
            "only {stopped_inside} stops landed inside the exchange"
        );
    }

    #[cfg(all(
        feature = "lock-wait-metrics",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    #[test]
    fn windows_parallel_turbo_warm_irq_cache_delivers_peer_ipi() {
        use crate::firmware_board::windows_quantum::{
            WindowsParallelObservation, WindowsShared, run_windows_vcpu_quantum,
        };
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ParallelFinish, ThreadRunOptions, run_threads_rooted,
        };
        use std::sync::Mutex;
        use std::time::Duration;

        assert!(
            cfg!(all(target_os = "macos", target_arch = "aarch64")),
            "requires native MAP_JIT"
        );
        const WAIT: Duration = Duration::from_secs(10);
        let mut board = windows_smp_board();
        let mut bsp = fixture::enable_lapic();
        bsp.extend(fixture::mov_eax(1 << 24));
        bsp.extend(fixture::imm(&[0x89, 0x83], 0x310));
        bsp.extend(fixture::mov_eax(INIT_ASSERT));
        bsp.extend(fixture::store_eax(0x300));
        bsp.extend(fixture::mov_eax(sipi(SIPI_VECTOR)));
        bsp.extend(fixture::store_eax(0x300));
        bsp.extend(fixture::HLT_LOOP);
        fixture::patch(&mut board, fixture::CODE_0, &bsp);
        let mut ap = fixture::enable_lapic();
        ap.extend(fixture::mov_ebx(fixture::DATA as u32));
        ap.extend(fixture::imm(&[0xb9], fixture::COUNTER_1 as u32));
        ap.push(0xfb); // sti
        ap.extend([0x83, 0x03, 0x01, 0x83, 0x39, 0x00, 0x74, 0xf8]); // count until handler
        ap.extend(fixture::HLT_LOOP);
        fixture::patch(&mut board, LONG_AT, &ap);
        fixture::patch(&mut board, fixture::HANDLER_1, &fixture::handler_1(false));
        board.set_execution_mode(crate::ExecutionMode::Parallel);
        let arenas = crate::turbo::test_arena_parts(2).expect("two MAP_JIT parts");
        assert!(board.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso));
        let shared = WindowsShared::interleaved(board.efer(), 2);
        let observed: Vec<_> = (0..2)
            .map(|_| Mutex::new(WindowsParallelObservation::default()))
            .collect();
        let quantum = |call: crate::parallel_run::QuantumCall<'_, '_>| {
            let mut local = observed[call.cpu].lock().unwrap();
            let WindowsParallelObservation { cpl3_retired, smp } = &mut *local;
            run_windows_vcpu_quantum(call, &shared, cpl3_retired, None, smp, None)
        };
        let (report, ()) = run_threads_rooted(
            &mut board,
            ParallelConfig {
                quantum: 100_000_000,
                budget: 1_000_000_000,
                ..ParallelConfig::default()
            },
            &quantum,
            None,
            ThreadRunOptions {
                // Match `run_windows_parallel`: this still polls the real board source, one scoped
                // source operation at a time, while leaving the source lock free across the quantum.
                source_free: true,
                windows: true,
                nmi_paging: NmiPaging::Board,
                discard_startup_port_ticks: true,
                fetch_cache: true,
                frame_observer: None,
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
            },
            |control| {
                let read = |address| {
                    control
                        .bus()
                        .physical_memory()
                        .load_u32(crate::GuestPhysicalAddress::new(address))
                        .unwrap()
                };
                assert!(
                    control.wait_until(WAIT, || control.cpu_report(0).halts > 0
                        && read(fixture::DATA) > 10_000),
                    "AP did not warm its IRQ cache"
                );
                let apic0 = control.lapic(0).unwrap();
                let apic1 = control.lapic(1).unwrap();
                let before = apic1.0.metrics().acquisition_count;
                let progress = read(fixture::DATA);
                let calls = control.cpu_report(1).calls;
                assert!(
                    control.wait_until(WAIT, || read(fixture::DATA).wrapping_sub(progress)
                        >= 10_000)
                );
                assert_eq!(
                    control.cpu_report(1).calls,
                    calls,
                    "quiet progress crossed a quantum"
                );
                assert_eq!(
                    apic1.0.metrics().acquisition_count,
                    before,
                    "quiet native boundaries acquired APIC lock"
                );
                std::thread::scope(|scope| {
                    scope
                        .spawn(|| apic0.write_icr(0, 1, u32::from(fixture::TO_AP)).unwrap())
                        .join()
                        .unwrap()
                });
                assert!(
                    control.wait_finished(WAIT),
                    "peer IPI was not delivered to AP handler"
                );
            },
        )
        .unwrap();
        assert_eq!(report.finished, ParallelFinish::AllIdle);
        assert_eq!((report.threads_started, report.threads_exited), (2, 2));
        assert_eq!(
            fixture::dword(&mut board, fixture::COUNTER_1),
            1,
            "IDT handler must execute exactly once"
        );
        assert_eq!(
            board.local_apic_of(1).unwrap().vector_state(fixture::TO_AP),
            (false, false),
            "EOI must clear in-service vector"
        );
        assert_eq!(board.vcpu(1).unwrap().activity(), CpuActivity::Halted);
        let engine = board.turbo_engine_for(1).unwrap();
        assert_eq!(engine.memory_order(), crate::turbo::MemoryOrder::Tso);
        assert!(
            engine.stats.runs > 0
                && engine.stats.compiled_blocks > 0
                && engine.stats.retired >= 20_000,
            "AP must execute native Turbo"
        );
        assert!(observed[1].lock().unwrap().smp.irq.irqs_delivered >= 1);
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn windows_parallel_nvme_unknown_source_batches_bsp_turbo_and_delivers_peer_ipi() {
        use crate::firmware_board::windows_quantum::{
            WindowsParallelObservation, WindowsShared, run_windows_vcpu_quantum,
        };
        use crate::parallel_run::{
            NmiPaging, ParallelConfig, ParallelFinish, ThreadRunOptions, run_threads_rooted,
        };
        use std::sync::Mutex;
        use std::time::Duration;

        const ITERATIONS: u32 = 20_000;
        const WAKE_AFTER: u32 = 1_000;
        const WAIT: Duration = Duration::from_secs(10);
        // The PCI NVMe controller stays idle: this covers its unstable composite polling path and
        // peer-IPI accuracy, not NVMe doorbell or completion behavior.
        let mut board = windows_smp_pci_nvme_board();

        let mut bsp = fixture::enable_lapic();
        bsp.push(0xFA); // cli while starting the AP
        bsp.extend(fixture::mov_eax(1 << 24));
        bsp.extend(fixture::imm(&[0x89, 0x83], 0x310));
        bsp.extend(fixture::mov_eax(INIT_ASSERT));
        bsp.extend(fixture::store_eax(0x300));
        bsp.extend(fixture::mov_eax(sipi(SIPI_VECTOR)));
        bsp.extend(fixture::store_eax(0x300));
        bsp.push(0xFB); // sti before the bounded native loop
        bsp.extend(lock_add_loop(fixture::DATA, ITERATIONS));
        bsp.extend(fixture::HLT_LOOP);
        fixture::patch(&mut board, fixture::CODE_0, &bsp);

        let mut ap = fixture::enable_lapic();
        ap.extend(fixture::mov_ebx(fixture::DATA as u32));
        ap.extend(fixture::imm(&[0x81, 0x3B], WAKE_AFTER)); // cmp dword ptr [ebx], WAKE_AFTER
        ap.extend([0x72, 0xF8]); // jb back to the compare
        ap.extend(fixture::mov_ebx(LOCAL_APIC_MMIO_BASE as u32));
        ap.extend(fixture::send_ipi_from_ebx(fixture::TO_BSP, 0));
        ap.extend(fixture::HLT_LOOP);
        fixture::patch(&mut board, LONG_AT, &ap);
        let mut handler = fixture::count_and_eoi(fixture::COUNTER_0);
        handler.extend([0x48, 0xCF]); // iretq; this test sends no reply IPI
        fixture::patch(&mut board, fixture::HANDLER_0, &handler);

        board.set_execution_mode(crate::ExecutionMode::Parallel);
        let arenas = crate::turbo::test_arena_parts(2).expect("two MAP_JIT parts");
        assert!(board.enable_turbo_parts_with_order(arenas, crate::turbo::MemoryOrder::Tso));
        let shared = WindowsShared::interleaved(board.efer(), 2);
        let observed: Vec<_> = (0..2)
            .map(|_| Mutex::new(WindowsParallelObservation::default()))
            .collect();
        let quantum = |call: crate::parallel_run::QuantumCall<'_, '_>| {
            let mut local = observed[call.cpu].lock().unwrap();
            let WindowsParallelObservation { cpl3_retired, smp } = &mut *local;
            run_windows_vcpu_quantum(call, &shared, cpl3_retired, None, smp, None)
        };
        let (report, finished) = run_threads_rooted(
            &mut board,
            ParallelConfig {
                quantum: 100_000_000,
                budget: 1_000_000_000,
                ..ParallelConfig::default()
            },
            &quantum,
            None,
            ThreadRunOptions {
                source_free: true,
                windows: true,
                nmi_paging: NmiPaging::Board,
                discard_startup_port_ticks: true,
                fetch_cache: true,
                frame_observer: None,
                #[cfg(any(test, feature = "s8-20-nvme-fixture"))]
                nvme_scalar: false,
            },
            |control| control.wait_finished(WAIT),
        )
        .unwrap();

        assert!(finished, "parallel run did not finish");
        assert_eq!(report.finished, ParallelFinish::AllIdle);
        assert_eq!((report.threads_started, report.threads_exited), (2, 2));
        assert_eq!(report.cpus[1].first_sipi_vector, Some(SIPI_VECTOR));
        assert_eq!(fixture::dword(&mut board, fixture::DATA), ITERATIONS);
        assert_eq!(fixture::dword(&mut board, fixture::COUNTER_0), 1);
        assert!(observed[0].lock().unwrap().smp.irq.irqs_delivered >= 1);
        assert_eq!(
            board
                .local_apic_of(0)
                .unwrap()
                .vector_state(fixture::TO_BSP),
            (false, false)
        );
        assert_eq!(board.vcpu(0).unwrap().activity(), CpuActivity::Halted);
        assert_eq!(board.vcpu(1).unwrap().activity(), CpuActivity::Halted);

        let engine = board.turbo_engine_for(0).unwrap();
        assert_eq!(engine.memory_order(), crate::turbo::MemoryOrder::Tso);
        assert!(engine.stats.compiled_blocks > 0);
        assert!(engine.stats.retired >= u64::from(ITERATIONS) * 3);
        assert!(
            engine.stats.retired > engine.stats.runs,
            "the BSP's bounded native loop must retire more instructions than Turbo runs: {:#?}",
            engine.stats
        );
    }

    #[test]
    fn windows_interleaved_turbo_starts_ap_and_shares_lock_add_with_fixed_ipis() {
        let Some(turbo_first) = run_windows_smp_probe(true) else {
            return;
        };
        let Some(turbo_second) = run_windows_smp_probe(true) else {
            return;
        };
        let Some(interpreter) = run_windows_smp_probe(false) else {
            unreachable!();
        };
        assert_eq!(turbo_first, turbo_second, "two turbo runs must match");
        assert_eq!(turbo_first, interpreter, "turbo and interpreter must match");
        assert_eq!(turbo_first.shared_counter, 200);
        assert!(
            turbo_first.vectors_clear,
            "Fixed IPI vectors must be consumed"
        );
        assert_eq!(turbo_first.vcpus[0].activity(), CpuActivity::Halted);
        assert_eq!(turbo_first.vcpus[1].activity(), CpuActivity::Halted);
        assert_eq!(
            turbo_first.vcpus[1].cpuid,
            VcpuCpuid::new(CpuidProfile::OdX8664V2Windows, 1, 2),
            "the AP legacy trampoline uses the Windows CPUID topology"
        );
        assert_eq!(
            turbo_first.vcpus[0].state.cr3,
            Some(fixture::TABLES_0),
            "the BSP must retain its own page-table root"
        );
        assert_eq!(
            turbo_first.vcpus[1].state.cr3,
            Some(PML4),
            "the AP must retain the root installed by its trampoline"
        );
        assert_ne!(
            turbo_first.vcpus[0].state.rip, turbo_first.vcpus[1].state.rip,
            "the halted vCPUs must retain separate instruction positions"
        );
        assert!(
            turbo_first.vcpus[1].legacy.is_none(),
            "AP reached long mode"
        );
        assert_eq!(
            (
                turbo_first.counters[1].init_applied,
                turbo_first.counters[1].started
            ),
            (1, 1),
            "INIT/SIPI/SIPI must start the AP exactly once on its boundary"
        );
        assert!(turbo_first.counters[1].retired > LEGACY_STEPS);
        assert_eq!(
            turbo_first.retired,
            turbo_first
                .counters
                .iter()
                .map(|cpu| cpu.retired)
                .sum::<u64>()
        );
        assert_eq!(turbo_first.now_ns, turbo_first.retired);
        assert_eq!(turbo_first.ipis_to_bsp, fixture::ROUNDS);
        assert_eq!(turbo_first.ipis_to_ap, fixture::ROUNDS);
    }

    #[test]
    fn two_vcpus_exchange_fixed_ipis_after_the_ap_was_started_by_sipi_from_guest_code() {
        const IDT_AP: u64 = 0xE000;
        const PD_L: u64 = 0xC000;
        const PT_L: u64 = 0xD000;
        let mut board = board();
        board.bus_mut().enable_apic_mmio_windows();
        // The boot processor: tables, GDT, IDT, handlers and program of its own.
        fixture::system(&mut board, true);
        let cr3_0 = fixture::tables(&mut board, fixture::TABLES_0, 0x60_0000, 0);
        fixture::patch(&mut board, fixture::CODE_0, &bsp_program());
        fixture::install(
            &mut board,
            0,
            fixture::long_state(fixture::CODE_0, fixture::STACK_0, cr3_0, true),
            0xD01,
        );
        // The AP: the trampoline of the tests above with three changes. Its IDTR points at an IDT
        // whose gates select the 64-bit code segment of the trampoline's GDT (0x10); its tables get
        // the page of the Local APIC window; the long-mode code is the AP program, which ends in
        // `sti; hlt` (the trampoline leaves IF clear).
        let mut idtr = vec![0xFF, 0x0F];
        idtr.extend(le32(IDT_AP as u32));
        fixture::patch(&mut board, IDTR_AT, &idtr);
        fixture::idt(&mut board, IDT_AP, 0x10);
        fixture::patch(&mut board, LONG_AT, &fixture::ap_program(true));
        fixture::patch(&mut board, PDPT + 3 * 8, &(PD_L | 3).to_le_bytes());
        fixture::patch(&mut board, PD_L + 0x1F7 * 8, &(PT_L | 3).to_le_bytes());
        fixture::patch(
            &mut board,
            PT_L,
            &(LOCAL_APIC_MMIO_BASE | 0x13).to_le_bytes(),
        );

        let mut host = BoardSmpHost::new(
            &mut board,
            |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                long_quantum(board, cpu, budget, stop)
            },
        )
        .unwrap();
        let mut scheduler =
            SmpScheduler::new(2, QuantumPolicy::Fixed(32), StopRequest::new()).unwrap();
        assert_eq!(
            scheduler.run(&mut host, 100_000).unwrap(),
            Finished::AllIdle
        );
        let counters = scheduler.counters().to_vec();
        // The AP was started by the guest's own ICR writes, once, and ran the trampoline.
        assert_eq!((counters[1].init_applied, counters[1].started), (1, 1));
        assert!(counters[1].retired > LEGACY_STEPS);
        let ap = board.vcpu(1).unwrap();
        assert!(ap.legacy.is_none());
        assert_eq!(ap.guest_efer, 0xD01);
        assert_eq!(
            ap.state.cr3,
            Some(PML4),
            "its own tables, not the board's root"
        );
        assert_eq!(ap.activity(), CpuActivity::Halted);
        assert_eq!(board.vcpu(0).unwrap().activity(), CpuActivity::Halted);
        // ROUNDS Fixed IPIs each way, each handler ended with its EOI.
        assert_eq!(
            fixture::dword(&mut board, fixture::COUNTER_1),
            fixture::ROUNDS
        );
        assert_eq!(
            fixture::dword(&mut board, fixture::COUNTER_0),
            fixture::ROUNDS
        );
        for cpu in 0..2 {
            for vector in [fixture::TO_AP, fixture::TO_BSP] {
                assert_eq!(
                    board.local_apic_of(cpu).unwrap().vector_state(vector),
                    (false, false),
                    "cpu {cpu} vector {vector:#x}"
                );
            }
        }
    }

    // ---- before SIPI, INIT, NMI, refusals -------------------------------------------------------

    #[test]
    fn an_ap_retires_nothing_before_sipi() {
        let mut board = board();
        let mut call = 0;
        let mut host = BoardSmpHost::new(
            &mut board,
            |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                bsp_or_long(board, cpu, budget, stop, &mut call, false)
            },
        )
        .unwrap();
        let mut scheduler =
            SmpScheduler::new(2, QuantumPolicy::default(), StopRequest::new()).unwrap();
        assert_eq!(scheduler.run(&mut host, 1_000).unwrap(), Finished::AllIdle);
        assert_eq!(scheduler.counters()[1].retired, 0);
        assert_eq!(scheduler.counters()[1].turns, 0);
        let ap = host.board().vcpu(1).unwrap();
        assert_eq!(ap.activity(), CpuActivity::WaitForSipi);
        // S6-18a: the AP's CPUID is the Linux AP profile with its APIC ID and the vCPU count; only
        // the `cpuid` source of the model differs from the lone-processor `init_cpu`.
        assert_eq!(
            ap.cpuid,
            VcpuCpuid::new(LINUX_AP_CPUID_PROFILE, 1, 2),
            "the Linux board's AP"
        );
        assert_eq!(
            ap.legacy,
            Some(LegacyCpu::Real(init_cpu_for(POWER_ON_CR0, ap.cpuid)))
        );
        assert_eq!(ram(&mut board, LOCK, 4), le32(0));
    }

    #[test]
    fn sipi_is_applied_only_at_the_target_ap_boundary() {
        let mut board = board();
        let mut host = BoardSmpHost::new(
            &mut board,
            |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                long_quantum(board, cpu, budget, stop)
            },
        )
        .unwrap();
        host.apic(0).write_icr(0, 1, INIT_ASSERT).unwrap();
        host.apic(0).write_icr(0, 1, sipi(SIPI_VECTOR)).unwrap();
        host.apic(0).write_icr(0, 1, sipi(SIPI_VECTOR)).unwrap();

        host.boundary(0).unwrap();
        assert_eq!(
            host.activity(1),
            crate::idle_arbiter::SchedActivity::WaitForSipi
        );
        host.boundary(1).unwrap();
        assert_eq!(
            host.activity(1),
            crate::idle_arbiter::SchedActivity::Running
        );
        let ap = host.board().vcpu(1).unwrap();
        assert!(ap.legacy.is_some(), "the AP starts in the SIPI legacy mode");
        assert!(!ap.interrupts_enabled());
    }

    #[test]
    fn a_started_ap_is_a_real_mode_processor_with_if_clear_until_it_runs() {
        let mut board = board();
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        let ap = board.vcpu(1).unwrap();
        assert_eq!(ap.activity(), CpuActivity::Running);
        assert!(!ap.interrupts_enabled());
        let Some(LegacyCpu::Real(cpu)) = ap.legacy else {
            panic!("{:?}", ap.legacy)
        };
        assert_eq!(cpu.mode.fetch_linear_address(), REAL_AT as u32);
        // EDX holds the signature INIT preserves, the other registers are zero.
        assert_eq!(cpu.gpr, [0, 0, AP_INIT_EDX, 0, 0, 0, 0, 0]);
        assert_eq!(
            cpu.mode,
            RealModeState::after_init(POWER_ON_CR0).after_sipi(SIPI_VECTOR)
        );
    }

    #[test]
    fn init_in_the_middle_of_the_trampoline_returns_the_ap_to_wait_for_sipi_with_the_reset_state() {
        // 8 steps: still real mode, ESP loaded, the lock cell taken; 20 steps: protected mode, the
        // paging registers half written.
        for ap_steps in [8, 20] {
            let mut board = board();
            let mut call = 0;
            let mut host = BoardSmpHost::new(
                &mut board,
                |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                    bsp_or_long(board, cpu, budget, stop, &mut call, true)
                },
            )
            .unwrap();
            let mut scheduler =
                SmpScheduler::new(2, QuantumPolicy::default(), StopRequest::new()).unwrap();
            assert_eq!(
                scheduler.run(&mut host, 2 + ap_steps).unwrap(),
                Finished::BudgetExhausted
            );
            assert_eq!(scheduler.counters()[1].retired, ap_steps);
            let mid = host.board().vcpu(1).unwrap().legacy.unwrap();
            assert_eq!(
                matches!(mid, LegacyCpu::Protected(_)),
                ap_steps == 20,
                "{mid:?}"
            );
            // Not the reset state: something was executed.
            assert_ne!(mid, LegacyCpu::Real(init_cpu(POWER_ON_CR0)));
            // INIT from the boot processor, applied on the AP's own boundary.
            host.apic(0).write_icr(0, 1, INIT_ASSERT).unwrap();
            assert_eq!(
                scheduler.run(&mut host, 1_000).unwrap(),
                Finished::AllIdle,
                "ap_steps {ap_steps}"
            );
            let ap = host.board().vcpu(1).unwrap();
            assert_eq!(ap.activity(), CpuActivity::WaitForSipi);
            assert_eq!(ap.cpuid, VcpuCpuid::new(LINUX_AP_CPUID_PROFILE, 1, 2));
            // The INIT state: CD and NW of the old CR0 kept (the trampoline's `mov cr0` of the
            // 20-step case had cleared them: the old CR0 is the one it wrote), the registers zero
            // but EDX.
            let old_cr0 = if ap_steps == 20 {
                0x0005_0033
            } else {
                POWER_ON_CR0
            };
            assert_eq!(
                ap.legacy,
                Some(LegacyCpu::Real(init_cpu_for(old_cr0, ap.cpuid)))
            );
            assert_eq!(
                ap.real_mode().unwrap().cr0,
                if ap_steps == 20 { 0x10 } else { 0x6000_0010 }
            );
            assert_eq!(ap.guest_efer, 0);
            assert_eq!(scheduler.counters()[1].init_applied, 2);
            // Memory is not reset by INIT: the lock the first steps took stays taken.
            assert_eq!(ram(&mut board, LOCK, 4), le32(1));
        }
    }

    #[test]
    fn an_nmi_to_an_ap_in_a_legacy_mode_is_an_error_and_stays_pending() {
        for ap_steps in [8, 20] {
            let mut board = board();
            let mut call = 0;
            let mut host = BoardSmpHost::new(
                &mut board,
                |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                    bsp_or_long(board, cpu, budget, stop, &mut call, true)
                },
            )
            .unwrap();
            let mut scheduler =
                SmpScheduler::new(2, QuantumPolicy::default(), StopRequest::new()).unwrap();
            scheduler.run(&mut host, 2 + ap_steps).unwrap();
            host.apic(0).write_icr(0, 1, NMI).unwrap();
            assert_eq!(
                scheduler.run(&mut host, 1_000).unwrap_err(),
                SmpError::Host(FirmwareBoardError::Config(
                    "deliver_pending_nmi: NMI in real mode not modelled"
                ))
            );
            assert!(host.apic(1).pending_nmi());
        }
    }

    #[test]
    fn an_nmi_to_an_ap_that_entered_long_mode_is_delivered_on_its_own_cr3() {
        // After the hand-over the AP is a long-mode vCPU on its own CR3 (`PML4` of the trampoline,
        // not the board's `page_table_root` 0x1000): the NMI walk is built on the vCPU's CR3
        // (S6-16f), so the vector-2 gate of the AP's own IDT is read and the NMI is delivered.
        const IDT_AP: u64 = 0xE000;
        const HANDLER: u64 = 0xF000;
        let mut board = board();
        let mut idtr = vec![0xFF, 0x0F];
        idtr.extend(le32(IDT_AP as u32));
        fixture::patch(&mut board, IDTR_AT, &idtr);
        let mut gate = [0u8; 16];
        gate[0..2].copy_from_slice(&(HANDLER as u16).to_le_bytes());
        gate[2..4].copy_from_slice(&0x10u16.to_le_bytes()); // 64-bit code of the trampoline's GDT
        gate[5] = 0x8E; // present, DPL 0, 64-bit interrupt gate
        fixture::patch(&mut board, IDT_AP + 2 * 16, &gate);
        fixture::patch(&mut board, HANDLER, &[0xF4]); // the handler of vector 2: HLT
        let mut call = 0;
        let mut host = BoardSmpHost::new(
            &mut board,
            |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                bsp_or_long(board, cpu, budget, stop, &mut call, true)
            },
        )
        .unwrap();
        let mut scheduler =
            SmpScheduler::new(2, QuantumPolicy::default(), StopRequest::new()).unwrap();
        scheduler.run(&mut host, 2 + LEGACY_STEPS).unwrap();
        assert!(host.board().vcpu(1).unwrap().legacy.is_none());
        assert_eq!(host.board().vcpu(1).unwrap().state.cr3, Some(PML4));
        host.apic(0).write_icr(0, 1, NMI).unwrap();
        scheduler.run(&mut host, 1_000).unwrap();
        // The latch is taken, the handler of vector 2 ran (its HLT retired), NMI stays blocked until
        // an IRETQ that this handler does not execute.
        assert!(!host.apic(1).pending_nmi());
        let ap = host.board().vcpu(1).unwrap();
        assert!(ap.state.nmi_blocked);
        assert_eq!(ap.state.rip, HANDLER + 1);
        assert_eq!(ap.activity(), CpuActivity::Halted);
    }

    #[test]
    fn a_trampoline_access_to_mmio_is_a_typed_error_and_touches_no_device() {
        // `mov eax, ds:LAPIC+0x20` in place of the first read of the protected block.
        let mut board = board_with(2, &trampoline(LOCAL_APIC_MMIO_BASE as u32 + 0x20));
        let mut call = 0;
        let mut host = BoardSmpHost::new(
            &mut board,
            |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                bsp_or_long(board, cpu, budget, stop, &mut call, true)
            },
        )
        .unwrap();
        let mut scheduler =
            SmpScheduler::new(2, QuantumPolicy::default(), StopRequest::new()).unwrap();
        let error = scheduler.run(&mut host, 1_000).unwrap_err();
        let SmpError::Host(FirmwareBoardError::ApLegacyRefused { cpu: 1, refusal }) = error else {
            panic!("{error:?}")
        };
        assert!(
            matches!(
                refusal,
                ApLegacyRefusal::Protected(ProtectedRefusal::DataUnreadable {
                    linear,
                    ..
                }) if linear == LOCAL_APIC_MMIO_BASE as u32 + 0x20
            ),
            "{refusal:?}"
        );
        // The AP keeps the state before the refused instruction: protected mode, at the read.
        let ap = host.board().vcpu(1).unwrap();
        let Some(LegacyCpu::Protected(cpu)) = ap.legacy else {
            panic!("{:?}", ap.legacy)
        };
        assert_eq!(cpu.eip, PROTECTED_AT as u32 + 0x1B);
        assert_eq!(ap.activity(), CpuActivity::Running);
        assert_eq!(ram(&mut board, MARKER, 4), le32(0));
    }

    #[test]
    fn an_unsupported_instruction_is_a_typed_error_with_the_state_kept() {
        let mut board = board_with(2, &[(REAL_AT, vec![0x90])]);
        let mut call = 0;
        let mut host = BoardSmpHost::new(
            &mut board,
            |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                bsp_or_long(board, cpu, budget, stop, &mut call, true)
            },
        )
        .unwrap();
        let mut scheduler =
            SmpScheduler::new(2, QuantumPolicy::default(), StopRequest::new()).unwrap();
        let error = scheduler.run(&mut host, 1_000).unwrap_err();
        let SmpError::Host(FirmwareBoardError::ApLegacyRefused { cpu: 1, refusal }) = error else {
            panic!("{error:?}")
        };
        assert!(matches!(
            refusal,
            ApLegacyRefusal::Real(RealModeRefusal::Unsupported { linear: 0x8000, .. })
        ));
        let cpuid = host.board().vcpu(1).unwrap().cpuid;
        assert_eq!(cpuid, VcpuCpuid::new(LINUX_AP_CPUID_PROFILE, 1, 2));
        // ISSUE-839: the refused run leaves the model with the MISC_ENABLE snapshot of the cell.
        assert_eq!(
            host.board().vcpu(1).unwrap().legacy,
            Some(LegacyCpu::Real(RealModeCpu {
                mode: RealModeState::after_init(POWER_ON_CR0).after_sipi(SIPI_VECTOR),
                msr: od_isa::real_mode_exec::MsrSource::MiscEnable {
                    value: od_isa::msr::IA32_MISC_ENABLE_RESET,
                },
                ..init_cpu_for(POWER_ON_CR0, cpuid)
            }))
        );
    }

    /// S6-18a: an AP that executes `CPUID` leaf 1 in its real-mode model reads its own APIC ID and
    /// the vCPU count in EBX (oracle by hand from the SDM fields: `0x100 | N << 16 | id << 24`),
    /// the feature mask of the Linux AP profile in EDX (`OdX8664V1Neutral`, the contract's
    /// `0x0781A379`) and `0x600` in EAX; the other leaves of the target are read the same.
    #[test]
    fn s6_18a_an_ap_reads_its_apic_id_and_the_vcpu_count_through_cpuid() {
        // 66 b8 01 00 00 00: mov eax,1; 0f a2: cpuid.
        let code = vec![0x66, 0xb8, 0x01, 0, 0, 0, 0x0f, 0xa2];
        for count in [2usize, 4] {
            let mut board = board_with(count, &[(REAL_AT, code.clone())]);
            for ap in 1..count {
                board
                    .local_apic_of(0)
                    .unwrap()
                    .write_icr(0, ap as u8, sipi(SIPI_VECTOR))
                    .unwrap();
                board.apply_pending_startup(ap).unwrap();
                run_legacy(&mut board, ap, 2, &mut || false).unwrap();
                let Some(LegacyCpu::Real(cpu)) = board.vcpu(ap).unwrap().legacy else {
                    panic!("AP {ap} left real mode")
                };
                assert_eq!(cpu.gpr[0], 0x600, "EAX, count {count} AP {ap}");
                assert_eq!(
                    cpu.gpr[3],
                    0x100 | (count as u32) << 16 | (ap as u32) << 24,
                    "EBX, count {count} AP {ap}"
                );
                assert_eq!(cpu.gpr[1], 0, "ECX");
                assert_eq!(cpu.gpr[2], 0x0781_A379, "EDX, count {count} AP {ap}");
            }
        }
    }

    #[test]
    fn m1b2_ap_near_jump_retires_once_at_the_sipi_boundary() {
        let mut board = board_with(2, &[(REAL_AT, vec![0xe9, 0x4d, 0x06])]);
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        let run = run_legacy(&mut board, 1, 1, &mut || false).unwrap();
        assert_eq!(run.executed.retired, 1);
        let Some(LegacyCpu::Real(cpu)) = board.vcpu(1).unwrap().legacy else {
            panic!("AP must remain in real mode")
        };
        assert_eq!(cpu.mode.cs.selector, u16::from(SIPI_VECTOR) << 8);
        assert_eq!(cpu.mode.eip, 0x0650);
        assert_eq!(cpu.mode.fetch_linear_address(), (REAL_AT + 0x0650) as u32);
    }

    #[test]
    fn m1b2_ap_sub_eax_eax_retires_once_after_sipi() {
        let mut board = board_with(2, &[(REAL_AT, vec![0x66, 0x2b, 0xc0])]);
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        let run = run_legacy(&mut board, 1, 1, &mut || false).unwrap();
        assert_eq!(run.executed.retired, 1);
        let Some(LegacyCpu::Real(cpu)) = board.vcpu(1).unwrap().legacy else {
            panic!("AP must remain in real mode")
        };
        assert_eq!(cpu.mode.eip, 3);
        assert_eq!(cpu.gpr[0], 0);
        assert_eq!(cpu.mode.eflags & 0x8d5, 0x44);
    }

    #[test]
    fn m1b2_ap_shl_then_mov_each_retire_once_after_sipi() {
        let mut board = board_with(2, &[(REAL_AT, vec![0x66, 0xc1, 0xe0, 4, 0x66, 0x8b, 0xf8])]);
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        let Some(LegacyCpu::Real(cpu)) = board.vcpu_mut(1).unwrap().legacy.as_mut() else {
            panic!("AP must begin in real mode")
        };
        cpu.gpr[0] = 0x1234_5678;
        assert_eq!(
            run_legacy(&mut board, 1, 1, &mut || false)
                .unwrap()
                .executed
                .retired,
            1
        );
        let Some(LegacyCpu::Real(cpu)) = board.vcpu(1).unwrap().legacy else {
            panic!("real mode")
        };
        assert_eq!((cpu.mode.eip, cpu.gpr[0]), (4, 0x2345_6780));
        let flags = cpu.mode.eflags;
        assert_eq!(
            run_legacy(&mut board, 1, 1, &mut || false)
                .unwrap()
                .executed
                .retired,
            1
        );
        let Some(LegacyCpu::Real(cpu)) = board.vcpu(1).unwrap().legacy else {
            panic!("real mode")
        };
        assert_eq!((cpu.mode.eip, cpu.gpr[7]), (7, 0x2345_6780));
        assert_eq!(cpu.mode.eflags, flags);
    }

    #[test]
    fn m1b2_ap_lgdt_disp32_retires_once_after_sipi() {
        let code = vec![0x66, 0x67, 0x0f, 0x01, 0x15, 0x0c, 0, 0, 0];
        let table = vec![0x34, 0x12, 0x78, 0x56, 0x34, 0x12];
        let mut board = board_with(2, &[(REAL_AT, code), (0x0c, table)]);
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        assert_eq!(
            run_legacy(&mut board, 1, 1, &mut || false)
                .unwrap()
                .executed
                .retired,
            1
        );
        let Some(LegacyCpu::Real(cpu)) = board.vcpu(1).unwrap().legacy else {
            panic!("real mode")
        };
        assert_eq!(cpu.mode.eip, 9);
        assert_eq!((cpu.gdtr.limit, cpu.gdtr.base), (0x1234, 0x1234_5678));
    }

    #[test]
    fn m1b2_ap_post_pe_data_and_far_jump_retire_at_the_sipi_boundary() {
        let code = vec![0xb8, 0x10, 0, 0x8e, 0xd8, 0x66, 0x67, 0xff, 0x6f, 0x60];
        let mut gdt = vec![0; 24];
        gdt[8..16].copy_from_slice(&[0xff, 0xff, 0, 0, 0, 0x9a, 0xcf, 0]);
        gdt[16..24].copy_from_slice(&[0xff, 0xff, 0, 0, 0, 0x92, 0xcf, 0]);
        let mut board = board_with(
            2,
            &[
                (REAL_AT, code),
                (0x9100, gdt),
                (0x9200, vec![0, 0x82, 0, 0, 8, 0]),
            ],
        );
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        let Some(LegacyCpu::Real(cpu)) = board.vcpu_mut(1).unwrap().legacy.as_mut() else {
            panic!("real mode")
        };
        cpu.mode.cr0 |= CR0_PE;
        cpu.gdtr = od_isa::real_mode_exec::TableRegister {
            base: 0x9100,
            limit: 0x17,
        };
        cpu.gpr[7] = 0x91a0;
        let run = run_legacy(&mut board, 1, 3, &mut || false).unwrap();
        assert_eq!(run.executed.retired, 3);
        let Some(LegacyCpu::Protected(cpu)) = board.vcpu(1).unwrap().legacy else {
            panic!("protected mode")
        };
        assert_eq!(cpu.eip, 0x8200);
        assert_eq!(
            (cpu.ds.selector, cpu.ds.base, cpu.ds.limit, cpu.ds.access),
            (0x10, 0, u32::MAX, 0x93)
        );
    }

    #[test]
    fn m1b2_ap_observed_real_and_pm_forms_handoff_to_long_mode() {
        let mut image = vec![0u8; 0x800];
        image[..3].copy_from_slice(&[0xe9, 0x4d, 0x06]);
        image[0x0c..0x12].copy_from_slice(&[0x3f, 0, 0x18, 0x80, 0, 0]);
        image[0x28..0x30].copy_from_slice(&CODE64);
        image[0x38..0x40].copy_from_slice(&DATA_A_CLEAR);
        image[0x48..0x50].copy_from_slice(&FLAT_CODE);
        image[0x58..0x5c].copy_from_slice(&(PML4 as u32).to_le_bytes());
        image[0x60..0x66].copy_from_slice(&[0x7c, 0x86, 0, 0, 0x30, 0]);
        image[0x66..0x6c].copy_from_slice(&[0, 0x83, 0, 0, 0x10, 0]);
        image[0x88..0x90].copy_from_slice(&0x901u64.to_le_bytes());
        image[0x90..0x94].copy_from_slice(&0x8005_0033u32.to_le_bytes());
        image[0xa8..0xac].copy_from_slice(&0xa0u32.to_le_bytes());
        let real = [
            0xfa, 0x66, 0x2b, 0xc0, 0x8c, 0xc8, 0x8e, 0xd8, 0x66, 0xc1, 0xe0, 4, 0x66, 0x8b, 0xf8,
            0x66, 0x67, 0x0f, 1, 0x15, 0x0c, 0, 0, 0, 0x0f, 0x20, 0xc0, 0x66, 0x83, 0xc8, 0x11,
            0x0f, 0x22, 0xc0, 0xb8, 0x20, 0, 0x8e, 0xd8, 0x66, 0x67, 0xff, 0x6f, 0x60,
        ];
        image[0x650..0x650 + real.len()].copy_from_slice(&real);
        // Reachable flag-zero PM path, retaining the observed encodings, with conditional
        // tests omitted here; the complete 0x85-byte PM stub is exercised by od-isa.
        let pm = [
            0x8b, 0x87, 0xa8, 0, 0, 0, 0x25, 0xff, 0xff, 0xfd, 0xf7, 0x0f, 0x22, 0xe0, 0x8b, 0x47,
            0x58, 0x0f, 0x22, 0xd8, 0xb9, 0x80, 0, 0, 0xc0, 0x0f, 0x32, 0x0b, 0x87, 0x88, 0, 0, 0,
            0x0b, 0x97, 0x8c, 0, 0, 0, 0x0f, 0x30, 0x8b, 0x87, 0x90, 0, 0, 0, 0x0f, 0x22, 0xc0,
            0xff, 0x6f, 0x66,
        ];
        image[0x67c..0x67c + pm.len()].copy_from_slice(&pm);
        let mut board = board();
        fixture::patch(&mut board, REAL_AT, &image);
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        let run = run_legacy(&mut board, 1, 100, &mut || false).unwrap();
        assert!(run.entered_long_mode);
        assert_eq!(run.executed.retired, 27);
        let ap = board.vcpu(1).unwrap();
        assert!(ap.legacy.is_none());
        assert_eq!(ap.state.rip, 0x8300);
        assert_eq!(ap.state.cr3, Some(PML4));
        assert_eq!(ap.state.ds_selector, 0x20);
        assert_eq!(ap.state.ds_cache.unwrap().access, 0x93);
        assert_eq!(ap.guest_efer, 0xd01);
    }

    #[test]
    fn m1b2_ap_trampoline_sets_cr4_osxsave_and_hands_off_to_long_mode() {
        let mut patches = trampoline(CELLS_AT as u32);
        let protected = patches
            .iter_mut()
            .find(|(at, _)| *at == PROTECTED_AT)
            .unwrap();
        // `mov eax, 0x6B0` -> `mov eax, 0x406B8` (adds CR4.DE and CR4.OSXSAVE).
        assert_eq!(&protected.1[6..11], &[0xB8, 0xB0, 0x06, 0x00, 0x00]);
        protected.1[7..11].copy_from_slice(&0x406B8u32.to_le_bytes());
        let mut board = board_with(2, &patches);
        board.set_cpuid_profile(CpuidProfile::OdX8664V2Windows);
        board.vcpu_mut(1).unwrap().state.xcr0 = Some(7);
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, INIT_ASSERT)
            .unwrap();
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        let run = run_legacy(&mut board, 1, LEGACY_STEPS, &mut || false).unwrap();
        assert!(run.entered_long_mode);
        assert_eq!(
            run.executed.retired,
            LEGACY_STEPS - 1,
            "the hand-over happens before the 64-bit jump"
        );
        let ap = board.vcpu(1).unwrap();
        assert!(ap.legacy.is_none());
        assert_eq!(ap.state.xcr0, Some(7));
        assert_eq!(ap.state.cr4, Some(0x406B8));
        assert_eq!(ap.state.rip, COMPAT_AT);
    }

    #[test]
    fn m1b_ap_long64_handoff_executes_observed_ltr_m16() {
        let mut board = board();
        let mut gdtr = vec![0x2f, 0];
        gdtr.extend(le32(GDT_AT as u32));
        fixture::patch(&mut board, GDTR_AT, &gdtr);
        fixture::patch(&mut board, COMPAT_AT, &[0x0f, 0x00, 0x9f, 0x00, 0x01, 0, 0]);
        fixture::patch(
            &mut board,
            GDT_AT + 0x20,
            &[
                0x67, 0, 0, 0x50, 0x34, 0x89, 0, 0x12, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        );
        fixture::patch(&mut board, 0xa100, &0x20u16.to_le_bytes());
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        let Some(LegacyCpu::Real(cpu)) = board.vcpu_mut(1).unwrap().legacy.as_mut() else {
            panic!("real mode")
        };
        cpu.gpr[7] = 0xa000;
        let legacy = run_legacy(&mut board, 1, 100, &mut || false).unwrap();
        assert!(legacy.entered_long_mode);
        assert_eq!(legacy.executed.retired, LEGACY_STEPS - 1);
        assert_eq!(board.vcpu(1).unwrap().state.rip, COMPAT_AT);
        let executed = long_quantum(&mut board, 1, 1, &mut || false).unwrap();
        assert_eq!(executed.retired, 1);
        let ap = board.vcpu(1).unwrap();
        assert_eq!(ap.state.rip, COMPAT_AT + 7);
        assert_eq!(ap.state.tr.unwrap().selector, 0x20);
        assert_eq!(ap.state.tr.unwrap().access, 0x8b);
        assert_eq!(ram(&mut board, GDT_AT + 0x25, 1), [0x8b]);
    }

    #[test]
    fn m1a_7_windows_ap_real_mode_cpuid_uses_the_windows_profile_and_topology() {
        let profile = CpuidProfile::OdX8664V2Windows;
        let code = vec![0x66, 0xb8, 1, 0, 0, 0, 0x0f, 0xa2];
        let mut board = board_with(2, &[(REAL_AT, code)]);
        board.set_cpuid_profile(profile);
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        assert_eq!(
            run_legacy(&mut board, 1, 2, &mut || false)
                .unwrap()
                .executed
                .retired,
            2
        );

        let ap = board.vcpu(1).unwrap();
        assert_eq!(ap.cpuid, VcpuCpuid::new(profile, 1, 2));
        let Some(LegacyCpu::Real(cpu)) = ap.legacy else {
            panic!("AP remains in the real-mode trampoline after CPUID");
        };
        let leaf = profile.query_for_vcpu(1, 0, 1, 2);
        assert_eq!(cpu.gpr[0], leaf.eax, "EAX");
        assert_eq!(cpu.gpr[3], leaf.ebx, "EBX topology");
        assert_eq!(cpu.gpr[1], leaf.ecx, "ECX");
        assert_eq!(cpu.gpr[2], leaf.edx, "EDX");
    }

    #[test]
    fn s6_21_long_mode_cpuid_uses_one_profile_and_each_vcpus_topology() {
        let profile = CpuidProfile::X8664V1Stage4AApic;
        let mut patches = trampoline(CELLS_AT as u32);
        patches.iter_mut().find(|(at, _)| *at == LONG_AT).unwrap().1 = vec![0x0f, 0xa2];
        for count in [1usize, 2, 4] {
            let mut board = board_with(count, &patches);
            fixture::patch(&mut board, BSP_PML4, &(PDPT | 3).to_le_bytes());
            fixture::install(
                &mut board,
                0,
                fixture::long_state(LONG_AT, 0x7000, BSP_PML4, false),
                0xD01,
            );
            let ap = count - 1;
            if ap > 0 {
                let bsp_lapic = board.local_apic_of(0).unwrap();
                bsp_lapic.write_icr(0, ap as u8, INIT_ASSERT).unwrap();
                bsp_lapic.write_icr(0, ap as u8, sipi(SIPI_VECTOR)).unwrap();
                board.apply_pending_startup(ap).unwrap();
                assert!(
                    run_legacy(&mut board, ap, 100, &mut || false)
                        .unwrap()
                        .entered_long_mode
                );
                assert_eq!(board.vcpu(ap).unwrap().state.rip, COMPAT_AT);
                assert_eq!(
                    board.vcpu(ap).unwrap().cpuid.profile,
                    LINUX_AP_CPUID_PROFILE
                );
            }

            fixture::with_set(|set| {
                let set = set.with_cpuid(&profile);
                for cpu in std::iter::once(0).chain((ap > 0).then_some(ap)) {
                    for leaf in
                        (0..=1)
                            .chain(0x8000_0000..=0x8000_0008)
                            .chain([0xb, 0x1f, 0x8000_0026])
                    {
                        let state = &mut board.vcpu_mut(cpu).unwrap().state;
                        let flags = state.rflags;
                        state.rip = LONG_AT;
                        state.gpr[Register::Rax as usize] = 0xffff_ffff_0000_0000 | u64::from(leaf);
                        state.gpr[Register::Rbx as usize] = u64::MAX;
                        state.gpr[Register::Rcx as usize] = 0xffff_ffff_0000_0000;
                        state.gpr[Register::Rdx as usize] = u64::MAX;

                        let retired = if cpu == 0 {
                            let report = board
                                .run_linux_boot_cpl0_set(1, &set, false, false, false)
                                .unwrap();
                            assert_eq!(report.run.exit, crate::PagedProbeExit::BudgetExhausted);
                            report.run.retired
                        } else {
                            board
                                .run_vcpu_set_quantum(cpu, 1, &mut || false, &set)
                                .unwrap()
                                .retired
                        };
                        assert_eq!(retired, 1);

                        let mut expected = profile.query(leaf, 0);
                        if leaf == 1 && count > 1 {
                            expected.ebx = 0x100 | (count as u32) << 16 | (cpu as u32) << 24;
                        }
                        let state = &board.vcpu(cpu).unwrap().state;
                        assert_eq!(state.rip, LONG_AT + 2);
                        assert_eq!(state.rflags, flags);
                        assert_eq!(
                            [Register::Rax, Register::Rbx, Register::Rcx, Register::Rdx]
                                .map(|reg| state.gpr[reg as usize]),
                            [expected.eax, expected.ebx, expected.ecx, expected.edx].map(u64::from),
                            "count {count}, vCPU {cpu}, leaf {leaf:#x}",
                        );
                    }
                }
            });
        }
    }

    #[test]
    fn legacy_prefix_is_charged_when_the_next_real_mode_instruction_is_refused() {
        check_legacy_failure_accounting(false);
    }

    #[test]
    fn legacy_prefix_is_charged_when_the_same_call_fails_after_handover() {
        check_legacy_failure_accounting(true);
    }

    #[test]
    fn a_parallel_error_after_handover_charges_both_prefixes() {
        use crate::firmware_board::vcpu_quantum::run_vcpu_set_quantum_shared;
        use crate::parallel_run::{ParallelConfig, ParallelFinish, QuantumCall, run_threads};
        use std::time::Duration;

        let mut board = board();
        // MOV EAX, 0x12345678 followed by an instruction outside the profile.
        fixture::patch(&mut board, LONG_AT, &[0xb8, 0x78, 0x56, 0x34, 0x12, 0xf1]);
        let bsp = board.vcpu_mut(0).unwrap();
        bsp.state.activity = Some(CpuActivity::Halted);
        bsp.state.rflags &= !(1 << 9);
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        let start_ns = board.clock().now_ns();
        let quantum = |call: QuantumCall<'_, '_>| {
            fixture::with_set(|set| {
                run_vcpu_set_quantum_shared(
                    call.env,
                    call.vcpu,
                    call.cpu,
                    call.lapic,
                    call.source,
                    Some(call.gate),
                    call.budget,
                    call.stop,
                    set,
                    call.consecutive_faults,
                    call.machine_stop,
                    call.nvme_pending,
                )
            })
        };
        let (report, ()) = run_threads(
            &mut board,
            ParallelConfig {
                quantum: 1024,
                ..ParallelConfig::default()
            },
            &quantum,
            |control| assert!(control.wait_finished(Duration::from_secs(10))),
        )
        .unwrap();
        assert!(
            matches!(
                report.finished,
                ParallelFinish::Error {
                    cpu: 1,
                    error: FirmwareBoardError::VcpuQuantum { .. }
                }
            ),
            "{:?}",
            report.finished
        );
        assert_eq!(report.cpus[0].retired, 0);
        assert_eq!(report.cpus[1].calls, 1);
        assert_eq!(report.cpus[1].retired, LEGACY_STEPS + 1);
        assert_eq!(
            board.clock().now_ns() - start_ns,
            (LEGACY_STEPS + 1) * crate::clock_owner::NS_PER_RETIRED,
        );
        let ap = board.vcpu(1).unwrap();
        assert!(ap.legacy.is_none());
        assert_eq!(ap.state.rip, LONG_AT + 5);
        assert_eq!(ap.state.gpr[od_isa::Register::Rax as usize], 0x1234_5678);
    }

    #[test]
    fn an_interleaved_error_after_handover_charges_both_prefixes() {
        let mut board = board();
        fixture::patch(&mut board, LONG_AT, &[0xb8, 0x78, 0x56, 0x34, 0x12, 0xf1]);
        let bsp = board.vcpu_mut(0).unwrap();
        bsp.state.activity = Some(CpuActivity::Halted);
        bsp.state.rflags &= !(1 << 9);
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        let start_ns = board.clock().now_ns();
        let mut host = BoardSmpHost::new(&mut board, long_quantum).unwrap();
        let mut scheduler =
            SmpScheduler::new(2, QuantumPolicy::Fixed(1024), StopRequest::new()).unwrap();
        scheduler.record_turns();
        let error = scheduler.run(&mut host, 1024).unwrap_err();
        assert!(
            matches!(
                error,
                SmpError::Host(FirmwareBoardError::VcpuQuantum { cpu: 1, .. })
            ),
            "{error:?}"
        );
        assert_eq!(scheduler.counters()[0].retired, 0);
        assert_eq!(scheduler.counters()[1].retired, LEGACY_STEPS + 1);
        assert_eq!(scheduler.turns().len(), 1);
        assert_eq!(scheduler.turns()[0].steps, LEGACY_STEPS + 1);
        assert_eq!(scheduler.turns()[0].retired, LEGACY_STEPS + 1);
        assert_eq!(
            host.board().clock().now_ns() - start_ns,
            (LEGACY_STEPS + 1) * crate::clock_owner::NS_PER_RETIRED,
        );
        let ap = host.board().vcpu(1).unwrap();
        assert!(ap.legacy.is_none());
        assert_eq!(ap.state.rip, LONG_AT + 5);
        assert_eq!(ap.state.gpr[od_isa::Register::Rax as usize], 0x1234_5678);
    }

    fn check_legacy_failure_accounting(handover: bool) {
        use crate::parallel_run::{ParallelConfig, ParallelFinish, run_threads};
        use std::time::Duration;

        const REFUSED_IP: u32 = 17; // CLI, four MOVs, then LOCK BTS.
        const LONG_MODE_ERROR: FirmwareBoardError =
            FirmwareBoardError::Config("test: long-mode callback failed");
        // The far jump is the last legacy instruction; the following indirect jump belongs to
        // the long-mode interpreter and has not run when the callback itself fails.
        let expected_retired = if handover { LEGACY_STEPS - 1 } else { 6 };
        let check_error = |error| {
            if handover {
                assert_eq!(error, LONG_MODE_ERROR);
            } else {
                assert!(matches!(
                    error,
                    FirmwareBoardError::ApLegacyRefused {
                        cpu: 1,
                        refusal: ApLegacyRefusal::Real(RealModeRefusal::Unsupported {
                            cs: 0x800,
                            ip: REFUSED_IP,
                            linear: 0x8011,
                            bytes,
                        }),
                    } if bytes.first() == Some(&0x90)
                ));
            }
        };

        for parallel in [false, true] {
            for quantum in [1, 1024] {
                let mut board = board();
                if !handover {
                    fixture::patch(&mut board, REAL_AT + u64::from(REFUSED_IP), &[0x90]);
                }
                let bsp = board.vcpu_mut(0).unwrap();
                bsp.state.activity = Some(CpuActivity::Halted);
                bsp.state.rflags &= !(1 << 9);
                board
                    .local_apic_of(0)
                    .unwrap()
                    .write_icr(0, 1, sipi(SIPI_VECTOR))
                    .unwrap();
                let baseline_ns = board.clock().now_ns();
                let lock_generation = generation(&mut board, LOCK);

                if parallel {
                    let (report, ()) = run_threads(
                        &mut board,
                        ParallelConfig {
                            quantum,
                            ..ParallelConfig::default()
                        },
                        &|call| {
                            assert_eq!(call.cpu, 1);
                            assert!(handover);
                            Err(LONG_MODE_ERROR.into())
                        },
                        |control| assert!(control.wait_finished(Duration::from_secs(10))),
                    )
                    .unwrap();
                    let ParallelFinish::Error { cpu: 1, error } = report.finished else {
                        panic!("{:?}", report.finished);
                    };
                    check_error(error);
                    assert_eq!(report.cpus[0].retired, 0);
                    assert_eq!(report.cpus[1].retired, expected_retired);
                    assert_eq!(
                        report.cpus[1].calls,
                        if quantum == 1 { expected_retired } else { 1 }
                    );
                } else {
                    let mut host = BoardSmpHost::new(
                        &mut board,
                        |_: &mut LoadedFirmwareBoard, cpu, _, _: &mut dyn FnMut() -> bool| {
                            assert_eq!(cpu, 1);
                            assert!(handover);
                            Err(LONG_MODE_ERROR.into())
                        },
                    )
                    .unwrap();
                    let mut scheduler =
                        SmpScheduler::new(2, QuantumPolicy::Fixed(quantum), StopRequest::new())
                            .unwrap();
                    scheduler.record_turns();
                    let SmpError::Host(error) = scheduler.run(&mut host, 1_000).unwrap_err() else {
                        panic!("expected the original host error");
                    };
                    check_error(error);
                    assert_eq!(scheduler.counters()[0].retired, 0);
                    assert_eq!(scheduler.counters()[1].retired, expected_retired);
                    assert_eq!(scheduler.counters()[1].steps, expected_retired);
                    assert_eq!(
                        scheduler
                            .turns()
                            .iter()
                            .map(|turn| turn.retired)
                            .sum::<u64>(),
                        expected_retired
                    );
                }

                assert_eq!(board.clock().now_ns() - baseline_ns, expected_retired);
                let ap = board.vcpu(1).unwrap();
                assert_eq!(ap.activity(), CpuActivity::Running);
                if handover {
                    assert!(ap.legacy.is_none());
                    assert_eq!(ap.state.rip, COMPAT_AT);
                } else {
                    let Some(LegacyCpu::Real(cpu)) = ap.legacy else {
                        panic!("expected the real-mode AP");
                    };
                    assert_eq!(cpu.mode.eip, REFUSED_IP);
                    assert_eq!(cpu.mode.ds.selector, 0x800);
                }
                assert_eq!(ram(&mut board, LOCK, 4), [1, 0, 0, 0]);
                // BoardRam tracks the four byte stores of the legacy dword operand.
                assert_eq!(generation(&mut board, LOCK), lock_generation + 4);
            }
        }
    }

    #[test]
    fn stop_is_read_before_every_step() {
        let mut board = board_with(2, &trampoline(CELLS_AT as u32));
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        let mut polls = 0;
        let run = run_legacy(&mut board, 1, 100, &mut || {
            polls += 1;
            polls > 3
        })
        .unwrap();
        // Three steps ran, the fourth poll said stop: no more.
        assert_eq!(run.executed.retired, 3);
        assert!(!run.entered_long_mode);
        // A call with a budget of nothing retires nothing and does not stop the processor.
        let run = run_legacy(&mut board, 1, 0, &mut || false).unwrap();
        assert_eq!(run.executed.retired, 0);
        assert_eq!(board.vcpu(1).unwrap().activity(), CpuActivity::Running);
        // A vCPU that is not in a legacy mode is not run by this module.
        assert_eq!(
            run_legacy(&mut board, 0, 10, &mut || false)
                .unwrap_err()
                .into_parts()
                .1,
            FirmwareBoardError::Config("ap legacy: the vCPU is not in a legacy mode")
        );
        assert_eq!(
            run_legacy(&mut board, 7, 10, &mut || false)
                .unwrap_err()
                .into_parts()
                .1,
            FirmwareBoardError::Config("ap legacy: no such vCPU")
        );
    }

    struct TestDescriptorGate<'a> {
        allow: bool,
        held: std::cell::Cell<bool>,
        on_release: &'a dyn Fn(),
    }

    impl SplitLockGate for TestDescriptorGate<'_> {
        fn acquire(&self) -> Result<(), String> {
            if !self.allow {
                return Err("test lease timeout".into());
            }
            assert!(!self.held.replace(true));
            Ok(())
        }

        fn release(&self) {
            assert!(self.held.get());
            (self.on_release)();
            self.held.set(false);
        }
    }

    fn take_ap_after_steps(board: &mut LoadedFirmwareBoard, steps: u64) -> crate::vcpu::Vcpu {
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        assert_eq!(
            run_legacy(board, 1, steps, &mut || false)
                .unwrap()
                .executed
                .retired,
            steps
        );
        std::mem::replace(board.vcpu_mut(1).unwrap(), crate::vcpu::Vcpu::new_ap(1))
    }

    /// ISSUE-839: `run_legacy_on` gives the real-mode model the `IA32_MISC_ENABLE` snapshot of
    /// the vCPU cell, so the `RDMSR` of the Debian `verify_cpu` executes and the `BTR` of its
    /// `WRMSR`-guard bit reads the cell's value.
    #[test]
    fn the_real_model_reads_misc_enable_from_the_vcpu_cell_snapshot() {
        let mut board = board();
        board.vcpu_mut(1).unwrap().guest_misc_enable = 0x0000_0003_0000_1801;
        // 12 steps: the trampoline is still real mode (step 13 is the `MOV CR0`).
        let mut ap = take_ap_after_steps(&mut board, 12);
        // A small real-mode program in a free RAM area (the trampoline CS base is 0x8000, so
        // the code is stored at the linear address 0x8000 + 0x9500): `mov ecx,0x1a0; rdmsr;
        // btr edx,2; jae +2; hlt; hlt` — the last two are skipped when the bit is clear.
        const CODE_AT: u64 = 0x9500;
        const CODE_LINEAR: u64 = 0x8000 + CODE_AT;
        let program: [u8; 17] = [
            0x66, 0xB9, 0xA0, 0x01, 0x00, 0x00, // mov ecx,0x1a0
            0x0F, 0x32, // rdmsr
            0x66, 0x0F, 0xBA, 0xF2, 0x02, // btr edx,2
            0x73, 0x02, // jae +2 (skip the hlt pair)
            0xF4, 0xF4, // hlt; hlt (skipped when the bit was clear)
        ];
        {
            let (memory, _) = board.bus_mut().split_for_pio_step();
            memory
                .store_bytes(GuestPhysicalAddress::new(CODE_LINEAR), &program, |_| {})
                .unwrap();
        }
        let Some(LegacyCpu::Real(model)) = ap.legacy.take() else {
            panic!("the AP stopped inside the real-mode trampoline");
        };
        ap.legacy = Some(LegacyCpu::Real(RealModeCpu {
            mode: od_isa::legacy_mode::RealModeState {
                eip: CODE_AT as u32,
                ..model.mode
            },
            ..model
        }));
        let (memory, _) = board.bus_mut().split_for_pio_step();
        let run = run_legacy_on(&mut ap, memory, 1, 4, &mut || false, None).unwrap();
        assert_eq!(run.executed.retired, 4);
        let Some(LegacyCpu::Real(real)) = ap.legacy else {
            panic!("expected the real-mode model");
        };
        assert_eq!(real.gpr[0], 0x0000_1801, "RDMSR: EAX (gpr 0)");
        assert_eq!(real.gpr[1], 0x1A0, "RDMSR: ECX (gpr 1) keeps the index");
        assert_eq!(real.gpr[2], 0x0000_0003, "RDMSR: EDX (gpr 2)");
        assert_eq!(real.mode.eflags & 1, 0, "BTR: the old bit 2 was clear");
        assert_eq!(
            real.mode.eip,
            CODE_AT as u32 + 15 + 2,
            "jae skips the hlt pair"
        );
    }

    #[test]
    fn ap_page_fault_stop_diagnostic_reads_physical_chain_without_guest_changes() {
        let mut board = board();
        let mut ap = take_ap_after_steps(&mut board, 15);
        let Some(LegacyCpu::Protected(cpu)) = &mut ap.legacy else {
            panic!("protected mode")
        };
        cpu.cr0 = 0x8005_0033;
        cpu.cr3 = PML4 as u32;
        cpu.cr4 = 0x6b8;
        cpu.efer = 0xd01;
        cpu.eip = 0x16fe;
        *board.vcpu_mut(1).unwrap() = ap;
        let high = 0x1_06ef_0000u64;
        fixture::patch(&mut board, PML4, &(high | 3).to_le_bytes());
        let before = board.vcpu(1).unwrap().legacy;
        let bytes_before = ram(&mut board, PML4, 8);
        let generation_before = generation(&mut board, PML4);
        let error = FirmwareBoardError::ApLegacyRefused {
            cpu: 1,
            refusal: ApLegacyRefusal::Protected(ProtectedRefusal::PageFault {
                eip: 0x16fe,
                linear: 0x16fe,
                access: od_isa::paging::AccessKind::Fetch,
                reason: od_isa::paging::PageRefusal::PhysicalBeyond4GiB { phys: high },
            }),
        };
        let trace = board.diagnostic_ap_page_fault_walk(&error).unwrap();
        assert_eq!((trace.vcpu, trace.linear, trace.cr3), (1, 0x16fe, PML4));
        assert_eq!(
            (trace.entries[0].physical, trace.entries[0].raw),
            (PML4, Some(high | 3))
        );
        assert_eq!(
            (trace.entries[1].physical, trace.entries[1].status),
            (high, "unreadable")
        );
        assert_eq!(board.vcpu(1).unwrap().legacy, before);
        assert_eq!(ram(&mut board, PML4, 8), bytes_before);
        assert_eq!(generation(&mut board, PML4), generation_before);
        assert!(
            board
                .diagnostic_ap_page_fault_walk(&FirmwareBoardError::Config("other"))
                .is_none()
        );
    }

    #[test]
    fn m1b2_ap_pm_msr_writes_follow_the_vcpu_across_quantum_and_refusal() {
        let mut board = board();
        let mut ap = take_ap_after_steps(&mut board, 15);
        let Some(LegacyCpu::Protected(cpu)) = &mut ap.legacy else {
            panic!("expected protected mode");
        };
        cpu.eip = 0x8200;
        cpu.gpr[1] = 0x277;
        cpu.gpr[0] = 0x0606_0606;
        cpu.gpr[2] = 0x0606_0606;
        fixture::patch(&mut board, 0x8200, &[0x0f, 0x30]);
        let (memory, _) = board.bus_mut().split_for_pio_step();
        let run = run_legacy_on(&mut ap, memory, 1, 1, &mut || false, None).unwrap();
        assert_eq!(run.executed.retired, 1);
        assert_eq!(ap.guest_pat, 0x0606_0606_0606_0606);
        let Some(LegacyCpu::Protected(cpu)) = &mut ap.legacy else {
            panic!("expected protected mode");
        };
        cpu.eip = 0x8200;
        cpu.gpr[0] = 0x0202_0202;
        cpu.gpr[2] = 0x0202_0202;
        let err = run_legacy_on(&mut ap, memory, 1, 1, &mut || false, None).unwrap_err();
        assert_eq!(err.into_parts().0.retired, 0);
        assert_eq!(ap.guest_pat, 0x0606_0606_0606_0606);
    }

    /// S2-25: the trampoline's `MOV CR0` with PG = 1, PAE = 1 and EFER.LME = 0 (no `WRMSR`) is PAE
    /// paging of `ProtectedCpu::step` (PDPTEs loaded from CR3), not the former 32-bit-paging refusal;
    /// the next fetches and a load are translated by it, and the AP never reaches long mode.
    /// The trampoline with the protected block of the PAE tests: PAE on, CR3 = the PDPT, `MOV CR0`
    /// with PG and LME = 0, then a load from `CELLS_AT`. PDPTE0 -> PD (2 MiB page at 0), P only.
    fn pae_trampoline_patches() -> Vec<(u64, Vec<u8>)> {
        let mut block = vec![0x8E, 0xD2, 0x8E, 0xDA, 0x8E, 0xC2]; // mov ss/ds/es, edx
        block.extend([0xB8]);
        block.extend(le32(0x6B0));
        block.extend([0x0F, 0x22, 0xE0]); // mov cr4, eax (PAE)
        block.extend([0xB8]);
        block.extend(le32(PML4 as u32));
        block.extend([0x0F, 0x22, 0xD8]); // mov cr3, eax (the PDPT of PAE paging)
        block.extend([0xB8]);
        block.extend(le32(0x8005_0033));
        block.extend([0x0F, 0x22, 0xC0]); // mov cr0, eax (PG, LME = 0)
        block.extend([0xA1]);
        block.extend(le32(CELLS_AT as u32)); // mov eax, ds:CELLS_AT (a translated load)
        let mut patches = trampoline(CELLS_AT as u32);
        patches.push((PROTECTED_AT, block));
        // CR3 = PML4: here a PDPT of four entries; PDPTE0 -> PD (2 MiB page at 0), P only.
        patches.push((PML4, (PD | 1).to_le_bytes().to_vec()));
        patches
    }

    #[test]
    fn an_ap_trampoline_with_pg_and_pae_and_no_lme_runs_on_pae_paging_and_stays_legacy() {
        let mut board = board_with(2, &pae_trampoline_patches());
        // 14 real-mode steps, 9 up to the paging write inclusive, then the load.
        let ap = take_ap_after_steps(&mut board, 24);
        let Some(LegacyCpu::Protected(cpu)) = &ap.legacy else {
            panic!("the AP is still a legacy protected-mode processor");
        };
        assert_eq!(cpu.cr0, 0x8005_0033);
        assert_eq!(cpu.cr3, PML4 as u32);
        assert_eq!(cpu.efer & 0x400, 0, "LMA stays clear");
        assert!(cpu.pae_paging());
        assert_eq!(cpu.pdptes, [PD | 1, 0, 0, 0]);
        assert!(!cpu.target_entered);
        assert_eq!(cpu.gpr[0], 0x901, "EAX: the cell read through the PAE walk");
    }

    /// S2-25h: the board's PAE view of an AP that the trampoline put on PAE paging (the od_isa model
    /// ran the walks that got it there) reads, through the od-machine PAE walk, the bytes the model
    /// fetches; it is read-only, and a vCPU that is not on PAE paging is a typed text, not a read.
    #[test]
    fn the_board_pae_fetch_view_of_an_ap_on_pae_paging_reads_the_bytes_the_model_fetches() {
        use od_isa::memory::PrivilegeLevel;
        let mut board = board_with(2, &pae_trampoline_patches());
        // Before SIPI the AP has no protected model; the BSP never has a legacy one.
        for cpu in [0, 1] {
            let (first, bytes, error) =
                board.fetch_vcpu_view_pae(cpu, PROTECTED_AT as u32, 8, PrivilegeLevel::Ring0);
            assert_eq!((first, bytes.len()), (None, 0), "cpu {cpu}");
            assert!(error.is_some(), "cpu {cpu}");
        }
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        // 14 real-mode steps, 9 up to the paging write inclusive, then the load.
        assert_eq!(
            run_legacy(&mut board, 1, 24, &mut || false)
                .unwrap()
                .executed
                .retired,
            24
        );
        let tables_before = ram(&mut board, PD, 8);
        let (first, bytes, error) =
            board.fetch_vcpu_view_pae(1, PROTECTED_AT as u32, 16, PrivilegeLevel::Ring0);
        assert_eq!(error, None);
        assert_eq!(
            first,
            Some(PROTECTED_AT),
            "the 2 MiB page at 0 is an identity map"
        );
        assert_eq!(bytes, ram(&mut board, PROTECTED_AT, 16));
        assert_eq!(
            ram(&mut board, PD, 8),
            tables_before,
            "the view sets no accessed bit"
        );
        // PDPTE1 is not present: the first byte already fails, with the fault named.
        let (first, bytes, error) =
            board.fetch_vcpu_view_pae(1, 0x4000_0000, 4, PrivilegeLevel::Ring0);
        assert_eq!((first, bytes.len()), (None, 0));
        assert!(error.unwrap().contains("Pdpt"));
        // The snapshot is the model's own registers.
        let config = board.pae_paging_of(1).unwrap();
        assert_eq!(config.pdptes(), [PD | 1, 0, 0, 0]);
        assert_eq!(config.cr3(), PML4);
    }

    /// S2-25h: the PAE view never sets an accessed bit. The tables are re-written with A = 0 (the
    /// model's own walks had set it on PD[0]) for a 2 MiB page (PD[0]) and for a 4 KiB page behind a
    /// PT the model never touched (PD[1] -> PT, PT[0] -> the page of PROTECTED_AT); the bytes of the
    /// PD and PT are compared before and after the views, which commit nothing (a committing walk
    /// would turn 0x83 into 0xA3, 0x03 into 0x23).
    #[test]
    fn the_board_pae_fetch_view_leaves_accessed_and_dirty_bits_clear_in_the_tables() {
        use od_isa::memory::PrivilegeLevel;
        const PT: u64 = 0x7000;
        let mut board = board_with(2, &pae_trampoline_patches());
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        assert_eq!(
            run_legacy(&mut board, 1, 24, &mut || false)
                .unwrap()
                .executed
                .retired,
            24
        );
        {
            let (memory, _) = board.bus_mut().split_for_pio_step();
            let put = |at: u64, value: u64| {
                memory
                    .store_u64(GuestPhysicalAddress::new(at), value, |_| {})
                    .unwrap();
            };
            put(PD, 0x83); // 2 MiB page at 0: P, R/W, PS; A = 0, D = 0
            put(PD + 8, PT | 3); // PD[1] -> PT: P, R/W; A = 0
            put(PT, (PROTECTED_AT & !0xfff) | 3); // PT[0]: P, R/W; A = 0, D = 0
        }
        let pd_before = ram(&mut board, PD, 16);
        let pt_before = ram(&mut board, PT, 16);
        assert_eq!(pd_before[0], 0x83, "A is clear before the view");
        assert_eq!(pd_before[8], 0x03);
        assert_eq!(pt_before[0], 0x03);
        // The 2 MiB page.
        let (first, bytes, error) =
            board.fetch_vcpu_view_pae(1, PROTECTED_AT as u32, 16, PrivilegeLevel::Ring0);
        assert_eq!(error, None);
        assert_eq!(first, Some(PROTECTED_AT));
        assert_eq!(bytes, ram(&mut board, PROTECTED_AT, 16));
        // The 4 KiB page through the PT: linear 0x20_0000 + the offset of PROTECTED_AT in its page.
        let linear = 0x20_0000 + (PROTECTED_AT & 0xfff) as u32;
        let (first, bytes, error) = board.fetch_vcpu_view_pae(1, linear, 16, PrivilegeLevel::Ring0);
        assert_eq!(error, None);
        assert_eq!(first, Some(PROTECTED_AT));
        assert_eq!(bytes, ram(&mut board, PROTECTED_AT, 16));
        assert_eq!(ram(&mut board, PD, 16), pd_before, "no A bit in the PD");
        assert_eq!(
            ram(&mut board, PT, 16),
            pt_before,
            "no A or D bit in the PT"
        );
    }

    /// S2-25k: the board's operand access of an AP that the trampoline put on PAE paging: a store
    /// and a load of RAM through a PT (A and D committed, the written page's code generation
    /// advanced), an MMIO operand (the Local APIC window) served as an access of that vCPU with
    /// the dirty bit set first, a 36-bit physical address outside the memory map as an operand
    /// error, and the #PF error codes of PAE paging; a vCPU not on PAE paging is a typed text.
    #[test]
    fn the_board_pae_operand_access_serves_ram_mmio_and_faults_of_an_ap_on_pae_paging() {
        use crate::{AccessWidth, PaeOperandOperation, TrackedAccessError, TrackedAccessOutcome};
        use od_isa::memory::PrivilegeLevel::{Ring0, Ring3};
        const PT: u64 = 0x7000;
        const OUTSIDE: u64 = 0x8_0000_0000;
        let read4 = PaeOperandOperation::Read {
            width: AccessWidth::Dword,
        };
        let write4 = |value| PaeOperandOperation::Write {
            width: AccessWidth::Dword,
            value,
        };
        let mut board = board_with(2, &pae_trampoline_patches());
        // Before SIPI the AP has no protected model; the BSP never has a legacy one.
        for cpu in [0, 1] {
            assert!(
                board
                    .pae_operand_access(cpu, 0, 0x8000, Ring0, read4)
                    .is_err(),
                "cpu {cpu}"
            );
        }
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        assert_eq!(
            run_legacy(&mut board, 1, 24, &mut || false)
                .unwrap()
                .executed
                .retired,
            24
        );
        {
            let (memory, _) = board.bus_mut().split_for_pio_step();
            let put = |at: u64, value: u64| {
                memory
                    .store_u64(GuestPhysicalAddress::new(at), value, |_| {})
                    .unwrap();
            };
            put(PD + 8, PT | 3); // PD[1] -> PT: P, R/W (supervisor only); A = 0
            put(PT, MARKER | 3); // linear 0x20_0000: RAM
            put(PT + 8, LOCAL_APIC_MMIO_BASE | 0x13); // 0x20_1000: the Local APIC window
            put(PT + 16, OUTSIDE | 3); // 0x20_2000: 36-bit address, no region
        }
        let ap_of = |board: &LoadedFirmwareBoard| board.pae_paging_of(1).unwrap();
        assert_eq!(ap_of(&board).pdptes(), [PD | 1, 0, 0, 0]);
        let q = |board: &mut LoadedFirmwareBoard, at: u64| {
            u64::from_le_bytes(ram(board, at, 8).try_into().unwrap())
        };

        // A store: A of the PDE and the PTE, D of the PTE, then the four bytes.
        let generation_before = generation(&mut board, MARKER);
        let stored = board
            .pae_operand_access(1, 0x8200, 0x20_0010, Ring0, write4(0x600D_F00D))
            .unwrap();
        assert_eq!(stored.report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(stored.report.ad_update_count, 3);
        assert_eq!(
            stored.committed_writes.last().copied(),
            Some(
                crate::GuestPhysicalRange::new(GuestPhysicalAddress::new(MARKER + 0x10), 4)
                    .unwrap()
            )
        );
        assert_eq!(
            ram(&mut board, MARKER + 0x10, 4),
            0x600D_F00Du32.to_le_bytes()
        );
        assert_eq!(q(&mut board, PD + 8), PT | 0x23);
        assert_eq!(q(&mut board, PT), MARKER | 0x63);
        assert!(generation(&mut board, MARKER) > generation_before);
        // The load sees it and commits nothing more.
        let loaded = board
            .pae_operand_access(1, 0x8200, 0x20_0010, Ring0, read4)
            .unwrap();
        assert_eq!(
            loaded.report.outcome,
            Ok(TrackedAccessOutcome::Read(0x600D_F00D))
        );
        assert_eq!(loaded.report.ad_update_count, 0);
        assert!(loaded.committed_writes.is_empty());

        // The Local APIC window: vCPU 1's own ID register, then a TPR write and read back.
        let id = board
            .pae_operand_access(1, 0x8200, 0x20_1020, Ring0, read4)
            .unwrap();
        assert_eq!(id.report.outcome, Ok(TrackedAccessOutcome::Read(1 << 24)));
        assert_eq!(
            q(&mut board, PT + 8),
            LOCAL_APIC_MMIO_BASE | 0x33,
            "A, no D after a read"
        );
        let tpr = board
            .pae_operand_access(1, 0x8200, 0x20_1080, Ring0, write4(0x30))
            .unwrap();
        assert_eq!(tpr.report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(
            q(&mut board, PT + 8),
            LOCAL_APIC_MMIO_BASE | 0x73,
            "A and D"
        );
        let tpr = board
            .pae_operand_access(1, 0x8200, 0x20_1080, Ring0, read4)
            .unwrap();
        assert_eq!(tpr.report.outcome, Ok(TrackedAccessOutcome::Read(0x30)));

        // A 36-bit physical address that no region covers is an operand error, not a fault.
        let outside = board
            .pae_operand_access(1, 0x8200, 0x20_2000, Ring0, write4(1))
            .unwrap();
        assert!(matches!(
            outside.report.outcome,
            Err(TrackedAccessError::OperandPhysical { address, .. })
                if address == GuestPhysicalAddress::new(OUTSIDE)
        ));
        assert_eq!(q(&mut board, PT + 16) & 0x40, 0, "no dirty bit for it");

        // #PF with the PAE error codes: PDPTE 1 not present (write, CPL 0 -> 2); a CPL 3 read of the
        // supervisor-only page (present, user -> 5).
        let fault_code = |board: &mut LoadedFirmwareBoard, linear, privilege, op| {
            let access = board
                .pae_operand_access(1, 0x8200, linear, privilege, op)
                .unwrap();
            match access.report.outcome {
                Err(TrackedAccessError::PageFault { record, .. }) => {
                    (record.fault().error_code.unwrap(), record.cr2_value())
                }
                other => panic!("expected a page fault, got {other:?}"),
            }
        };
        assert_eq!(
            fault_code(&mut board, 0x4000_0000, Ring0, write4(1)),
            (2, 0x4000_0000)
        );
        assert_eq!(
            fault_code(&mut board, 0x20_0010, Ring3, read4),
            (5, 0x20_0010)
        );
    }

    /// S2-25n: the board's `PagedPaeMemoryAdapter` (`pae_memory_adapter`) against the board's own
    /// `pae_operand_access` on two boards with identical PAE tables and the same sequence of operands:
    /// RAM store and load, a Local APIC MMIO read and write (the device of the region, as an access of
    /// that vCPU), a 36-bit address no region covers, and the #PF error codes. Every step has the same
    /// result, the same committed writes in the same order and the same table, device and RAM bytes
    /// afterwards. A vCPU that is not on PAE paging gets no adapter.
    #[test]
    fn the_board_pae_memory_adapter_equals_the_board_operand_access_on_identical_tables() {
        use crate::{AccessWidth, PaeOperandOperation, TrackedAccessError, TrackedAccessOutcome};
        use od_isa::memory::PrivilegeLevel::{self, Ring0, Ring3};
        use od_isa::memory::{AccessContext, AccessOrigin, GuestMemory, InstructionMode};
        const PT: u64 = 0x7000;

        /// What a step produced, in terms both paths can name.
        #[derive(Debug, PartialEq)]
        enum Seen {
            Read(u32),
            Written,
            PageFault { error_code: u32, cr2: u32, rip: u64 },
            Operand(u64),
        }
        type Step = (u32, PrivilegeLevel, Option<u32>);
        // None = a dword load, Some(v) = a dword store of v.
        let steps: Vec<Step> = vec![
            (0x20_0010, Ring0, Some(0x600D_F00D)),
            (0x20_0010, Ring0, None),
            (0x20_1020, Ring0, None),
            (0x20_1080, Ring0, Some(0x30)),
            (0x20_1080, Ring0, None),
            (0x20_2000, Ring0, Some(1)),
            (0x20_2000, Ring0, None),
            (0x4000_0000, Ring0, Some(1)),
            (0x20_0010, Ring3, None),
            (0x20_0014, Ring0, Some(0xCAFE_0001)),
        ];
        let state_of = |board: &mut LoadedFirmwareBoard| {
            let mut bytes = ram(board, PD, 16);
            bytes.extend(ram(board, PT, 24));
            bytes.extend(ram(board, MARKER, 0x40));
            bytes
        };
        let mut a = ap_on_pae();
        let mut b = ap_on_pae();
        // Not on PAE paging: the BSP has no legacy model; the AP of a fresh board is in real mode.
        let mut ignored = |_: crate::GuestPhysicalRange| {};
        assert!(a.pae_memory_adapter(0, 0, &mut ignored).is_err());
        let mut fresh = board_with(2, &pae_trampoline_patches());
        assert!(fresh.pae_memory_adapter(1, 0, &mut ignored).is_err());

        for (index, &(linear, privilege, store)) in steps.iter().enumerate() {
            let operation = match store {
                Some(value) => PaeOperandOperation::Write {
                    width: AccessWidth::Dword,
                    value: u64::from(value),
                },
                None => PaeOperandOperation::Read {
                    width: AccessWidth::Dword,
                },
            };
            // The board's own access.
            let access = a
                .pae_operand_access(1, 0x8200, linear, privilege, operation)
                .unwrap();
            let expected = match access.report.outcome {
                Ok(TrackedAccessOutcome::Read(value)) => Seen::Read(value as u32),
                Ok(TrackedAccessOutcome::Written) => Seen::Written,
                Err(TrackedAccessError::PageFault { record, .. }) => Seen::PageFault {
                    error_code: record.fault().error_code.unwrap(),
                    cr2: record.cr2_value() as u32,
                    rip: record.saved_rip(),
                },
                Err(TrackedAccessError::OperandPhysical { address, .. }) => {
                    Seen::Operand(address.get())
                }
                other => panic!("step {index}: unexpected board outcome {other:?}"),
            };
            // The adapter.
            let mut committed = Vec::new();
            let mut record = |range| committed.push(range);
            let mut adapter = b.pae_memory_adapter(1, 0x8200, &mut record).unwrap();
            let context = AccessContext {
                mode: InstructionMode::Long64,
                privilege,
                origin: AccessOrigin::Explicit,
            };
            let result = match store {
                Some(value) => adapter
                    .write(u64::from(linear), context, &value.to_le_bytes())
                    .map(|()| Seen::Written),
                None => {
                    let mut buffer = [0u8; 4];
                    adapter
                        .read(u64::from(linear), context, &mut buffer)
                        .map(|()| Seen::Read(u32::from_le_bytes(buffer)))
                }
            };
            let seen = match result {
                Ok(seen) => seen,
                Err(error) => {
                    if let Some(record) = adapter.page_fault() {
                        Seen::PageFault {
                            error_code: record.fault().error_code.unwrap(),
                            cr2: record.cr2_value() as u32,
                            rip: record.saved_rip(),
                        }
                    } else {
                        match adapter.memory_error() {
                            Some(TrackedAccessError::OperandPhysical { address, .. }) => {
                                Seen::Operand(address.get())
                            }
                            other => panic!("step {index}: {error:?} / {other:?}"),
                        }
                    }
                }
            };
            drop(adapter);
            assert_eq!(seen, expected, "step {index}: {linear:#x}");
            assert_eq!(
                committed, access.committed_writes,
                "step {index}: committed writes"
            );
            assert_eq!(
                state_of(&mut a),
                state_of(&mut b),
                "step {index}: tables, RAM and device effects"
            );
        }
        // The values the sequence is meant to show.
        let q = |board: &mut LoadedFirmwareBoard, at: u64| {
            u64::from_le_bytes(ram(board, at, 8).try_into().unwrap())
        };
        assert_eq!(ram(&mut b, MARKER + 0x10, 4), 0x600D_F00Du32.to_le_bytes());
        assert_eq!(q(&mut b, PD + 8), PT | 0x23);
        assert_eq!(q(&mut b, PT), MARKER | 0x63);
        assert_eq!(
            q(&mut b, PT + 8),
            LOCAL_APIC_MMIO_BASE | 0x73,
            "A and D from the TPR write"
        );
        assert_eq!(
            q(&mut b, PT + 16) & 0x40,
            0,
            "no dirty bit for the uncovered page"
        );
        // A dword that crosses from the RAM page into the Local APIC page: the operand never reaches the
        // device, and nothing is committed. A load is the typed refusal of the MMIO byte (the walk of
        // the crossing page without device access); a store walks both pages with write intent first,
        // so the refusal comes before the first RAM byte is written: no committed range, the RAM bytes
        // before the boundary keep their value, and the table (A and D of both entries) and RAM
        // are equal to what they were before.
        let before = state_of(&mut b);
        let boundary_before = ram(&mut b, MARKER + 0xffe, 2);
        let context = AccessContext {
            mode: InstructionMode::Long64,
            privilege: Ring0,
            origin: AccessOrigin::Explicit,
        };
        for store in [false, true] {
            let mut committed = Vec::new();
            let mut record = |range| committed.push(range);
            let mut adapter = b.pae_memory_adapter(1, 0x8200, &mut record).unwrap();
            let mut buffer = [0u8; 4];
            let result = if store {
                adapter.write(0x20_0ffe, context, &0xA1B2_C3D4u32.to_le_bytes())
            } else {
                adapter.read(0x20_0ffe, context, &mut buffer)
            };
            assert!(result.is_err(), "store {store}");
            // The load meets the MMIO byte of the operand; the store's walk of the crossing page is
            // refused as an unavailable device. Both name the Local APIC page.
            let refused_at = match adapter.memory_error() {
                Some(TrackedAccessError::OperandPhysical { address, .. }) if !store => {
                    address.get()
                }
                Some(TrackedAccessError::DeviceUnavailable { address }) if store => address.get(),
                other => panic!("store {store}: {other:?}"),
            };
            assert_eq!(refused_at, LOCAL_APIC_MMIO_BASE, "store {store}");
            drop(adapter);
            assert!(committed.is_empty(), "store {store}: committed writes");
            assert_eq!(state_of(&mut b), before, "store {store}: table and RAM");
            assert_eq!(
                ram(&mut b, MARKER + 0xffe, 2),
                boundary_before,
                "store {store}: the bytes before the boundary"
            );
        }
    }

    /// S2-25 remainder: the trampoline of the PAE tests with CR4.PSE (0x10) in place of PAE (0x20) is
    /// 32-bit paging: CR3 = the page directory (PML4's page), PD[0] a 4 MiB page at 0 (P, R/W, PS),
    /// then a load from CELLS_AT. The AP stays a legacy processor and never reaches long mode.
    fn pg32_trampoline_patches() -> Vec<(u64, Vec<u8>)> {
        let mut block = vec![0x8E, 0xD2, 0x8E, 0xDA, 0x8E, 0xC2]; // mov ss/ds/es, edx
        block.extend([0xB8]);
        block.extend(le32(0x10));
        block.extend([0x0F, 0x22, 0xE0]); // mov cr4, eax (PSE)
        block.extend([0xB8]);
        block.extend(le32(PML4 as u32));
        block.extend([0x0F, 0x22, 0xD8]); // mov cr3, eax (the page directory of 32-bit paging)
        block.extend([0xB8]);
        block.extend(le32(0x8005_0033));
        block.extend([0x0F, 0x22, 0xC0]); // mov cr0, eax (PG, LME = 0)
        block.extend([0xA1]);
        block.extend(le32(CELLS_AT as u32)); // mov eax, ds:CELLS_AT (a translated load)
        let mut patches = trampoline(CELLS_AT as u32);
        patches.push((PROTECTED_AT, block));
        // CR3 = PML4: here a page directory of 4-byte entries; PDE0 = a 4 MiB page at 0, P, R/W, PS.
        patches.push((PML4, le32(0x83).to_vec()));
        patches
    }

    fn pg32_board_after_trampoline() -> LoadedFirmwareBoard {
        let mut board = board_with(2, &pg32_trampoline_patches());
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        // 14 real-mode steps, 9 up to the paging write inclusive, then the load.
        assert_eq!(
            run_legacy(&mut board, 1, 24, &mut || false)
                .unwrap()
                .executed
                .retired,
            24
        );
        board
    }

    #[test]
    fn an_ap_trampoline_with_pg_and_pse_and_no_pae_runs_on_32_bit_paging_and_stays_legacy() {
        let mut board = board_with(2, &pg32_trampoline_patches());
        let ap = take_ap_after_steps(&mut board, 24);
        let Some(LegacyCpu::Protected(cpu)) = &ap.legacy else {
            panic!("the AP is still a legacy protected-mode processor");
        };
        assert_eq!(cpu.cr0, 0x8005_0033);
        assert_eq!(cpu.cr3, PML4 as u32);
        assert_eq!(cpu.cr4, 0x10);
        assert_eq!(cpu.efer & 0x400, 0, "LMA stays clear");
        assert!(cpu.paging32() && !cpu.pae_paging());
        assert!(!cpu.target_entered);
        assert_eq!(
            cpu.gpr[0], 0x901,
            "EAX: the cell read through the 32-bit walk"
        );
    }

    /// The board's 32-bit view of an AP that the trampoline put on 32-bit paging (the od_isa model
    /// ran the walks that got it there) reads, through the od-machine walk, the bytes the model
    /// fetches, and sets no accessed or dirty bit; a vCPU that is not on 32-bit paging is a typed text
    /// (and a vCPU on 32-bit paging is not on PAE paging).
    #[test]
    fn the_board_pg32_fetch_view_reads_the_bytes_the_model_fetches_and_writes_no_bits() {
        use od_isa::memory::PrivilegeLevel;
        const PT: u64 = 0x7000;
        let mut board = board_with(2, &pg32_trampoline_patches());
        // Before SIPI the AP has no protected model; the BSP never has a legacy one.
        for cpu in [0, 1] {
            let (first, bytes, error) =
                board.fetch_vcpu_view_pg32(cpu, PROTECTED_AT as u32, 8, PrivilegeLevel::Ring0);
            assert_eq!((first, bytes.len()), (None, 0), "cpu {cpu}");
            assert!(error.is_some(), "cpu {cpu}");
        }
        let mut board = pg32_board_after_trampoline();
        {
            let (memory, _) = board.bus_mut().split_for_pio_step();
            let put = |at: u64, value: u32| {
                memory
                    .store_bytes(GuestPhysicalAddress::new(at), &value.to_le_bytes(), |_| {})
                    .unwrap();
            };
            put(PML4 + 4, (PT | 3) as u32); // PDE1 -> PT: P, R/W; A = 0 (in the high dword of its cell)
            put(PT, ((PROTECTED_AT & !0xfff) | 3) as u32); // PT[0]: P, R/W; A = 0, D = 0
        }
        let pd_before = ram(&mut board, PML4, 8);
        let pt_before = ram(&mut board, PT, 8);
        assert_eq!(pd_before[4], 0x03, "A is clear before the view");
        // The 4 MiB page at 0: an identity map.
        let (first, bytes, error) =
            board.fetch_vcpu_view_pg32(1, PROTECTED_AT as u32, 16, PrivilegeLevel::Ring0);
        assert_eq!(error, None);
        assert_eq!(first, Some(PROTECTED_AT));
        assert_eq!(bytes, ram(&mut board, PROTECTED_AT, 16));
        // The 4 KiB page through the PT: linear 0x40_0000 + the offset of PROTECTED_AT in its page.
        let linear = 0x40_0000 + (PROTECTED_AT & 0xfff) as u32;
        let (first, bytes, error) =
            board.fetch_vcpu_view_pg32(1, linear, 16, PrivilegeLevel::Ring0);
        assert_eq!(error, None);
        assert_eq!(first, Some(PROTECTED_AT));
        assert_eq!(bytes, ram(&mut board, PROTECTED_AT, 16));
        assert_eq!(
            ram(&mut board, PML4 + 4, 4),
            pd_before[4..],
            "no A bit in PDE1"
        );
        assert_eq!(ram(&mut board, PT, 8), pt_before, "no A or D bit in the PT");
        // PDE2 is not present: the first byte already fails, with the fault named.
        let (first, bytes, error) =
            board.fetch_vcpu_view_pg32(1, 0x80_0000, 4, PrivilegeLevel::Ring0);
        assert_eq!((first, bytes.len()), (None, 0));
        assert!(error.unwrap().contains("Pd"));
        // The snapshot is the model's own registers; it is not a PAE one.
        let config = board.pg32_paging_of(1).unwrap();
        assert_eq!((config.cr3(), config.cr4()), (PML4, 0x10));
        assert!(!config.pse36());
        assert!(board.pae_paging_of(1).is_err());
        // And a PAE AP is not on 32-bit paging.
        let mut pae = board_with(2, &pae_trampoline_patches());
        pae.local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        pae.apply_pending_startup(1).unwrap();
        run_legacy(&mut pae, 1, 24, &mut || false).unwrap();
        assert!(pae.pae_paging_of(1).is_ok());
        assert!(pae.pg32_paging_of(1).is_err());
    }

    /// The board's operand access of an AP on 32-bit paging: a store and a load of RAM through a PT
    /// (A and D committed into 4-byte entries, the written page's code generation advanced), an MMIO
    /// operand (the Local APIC window) served as an access of that vCPU with the dirty bit set first,
    /// and the #PF error codes of 32-bit paging.
    #[test]
    fn the_board_pg32_operand_access_serves_ram_mmio_and_faults_of_an_ap_on_32_bit_paging() {
        use crate::{AccessWidth, PaeOperandOperation, TrackedAccessError, TrackedAccessOutcome};
        use od_isa::memory::PrivilegeLevel::{Ring0, Ring3};
        const PT: u64 = 0x7000;
        let read4 = PaeOperandOperation::Read {
            width: AccessWidth::Dword,
        };
        let write4 = |value| PaeOperandOperation::Write {
            width: AccessWidth::Dword,
            value,
        };
        let mut board = board_with(2, &pg32_trampoline_patches());
        for cpu in [0, 1] {
            assert!(
                board
                    .pg32_operand_access(cpu, 0, 0x8000, Ring0, read4)
                    .is_err(),
                "cpu {cpu}"
            );
        }
        let mut board = pg32_board_after_trampoline();
        {
            let (memory, _) = board.bus_mut().split_for_pio_step();
            let put = |at: u64, value: u32| {
                memory
                    .store_bytes(GuestPhysicalAddress::new(at), &value.to_le_bytes(), |_| {})
                    .unwrap();
            };
            put(PML4 + 4, (PT | 3) as u32); // PDE1 -> PT: P, R/W (supervisor only); A = 0
            put(PT, (MARKER | 3) as u32); // linear 0x40_0000: RAM
            put(PT + 4, (LOCAL_APIC_MMIO_BASE | 0x13) as u32); // 0x40_1000: the Local APIC window
        }
        let d = |board: &mut LoadedFirmwareBoard, at: u64| {
            u32::from_le_bytes(ram(board, at, 4).try_into().unwrap())
        };

        // A store: A of the PDE and the PTE, D of the PTE, then the four bytes.
        let generation_before = generation(&mut board, MARKER);
        let stored = board
            .pg32_operand_access(1, 0x8200, 0x40_0010, Ring0, write4(0x600D_F00D))
            .unwrap();
        assert_eq!(stored.report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(stored.report.ad_update_count, 3);
        assert_eq!(
            stored.committed_writes.last().copied(),
            Some(
                crate::GuestPhysicalRange::new(GuestPhysicalAddress::new(MARKER + 0x10), 4)
                    .unwrap()
            )
        );
        assert_eq!(
            ram(&mut board, MARKER + 0x10, 4),
            0x600D_F00Du32.to_le_bytes()
        );
        assert_eq!(d(&mut board, PML4 + 4), (PT | 0x23) as u32);
        assert_eq!(d(&mut board, PT), (MARKER | 0x63) as u32);
        assert_eq!(
            d(&mut board, PML4),
            0x83 | 0x20,
            "PDE0 (A set by the model's own walks)"
        );
        assert!(generation(&mut board, MARKER) > generation_before);
        // The load sees it and commits nothing more.
        let loaded = board
            .pg32_operand_access(1, 0x8200, 0x40_0010, Ring0, read4)
            .unwrap();
        assert_eq!(
            loaded.report.outcome,
            Ok(TrackedAccessOutcome::Read(0x600D_F00D))
        );
        assert_eq!(loaded.report.ad_update_count, 0);
        assert!(loaded.committed_writes.is_empty());

        // The Local APIC window: vCPU 1's own ID register, then a TPR write and read back.
        let id = board
            .pg32_operand_access(1, 0x8200, 0x40_1020, Ring0, read4)
            .unwrap();
        assert_eq!(id.report.outcome, Ok(TrackedAccessOutcome::Read(1 << 24)));
        assert_eq!(
            d(&mut board, PT + 4),
            (LOCAL_APIC_MMIO_BASE | 0x33) as u32,
            "A, no D after a read; the neighbour dword of the cell is untouched"
        );
        assert_eq!(d(&mut board, PT), (MARKER | 0x63) as u32);
        let tpr = board
            .pg32_operand_access(1, 0x8200, 0x40_1080, Ring0, write4(0x30))
            .unwrap();
        assert_eq!(tpr.report.outcome, Ok(TrackedAccessOutcome::Written));
        assert_eq!(
            d(&mut board, PT + 4),
            (LOCAL_APIC_MMIO_BASE | 0x73) as u32,
            "A and D"
        );
        let tpr = board
            .pg32_operand_access(1, 0x8200, 0x40_1080, Ring0, read4)
            .unwrap();
        assert_eq!(tpr.report.outcome, Ok(TrackedAccessOutcome::Read(0x30)));

        // #PF with the 32-bit error codes: PDE 2 not present (write, CPL 0 -> 2); a CPL 3 read of the
        // supervisor-only page (present, user -> 5).
        let fault_code = |board: &mut LoadedFirmwareBoard, linear, privilege, op| {
            let access = board
                .pg32_operand_access(1, 0x8200, linear, privilege, op)
                .unwrap();
            match access.report.outcome {
                Err(TrackedAccessError::PageFault { record, .. }) => {
                    (record.fault().error_code.unwrap(), record.cr2_value())
                }
                other => panic!("expected a page fault, got {other:?}"),
            }
        };
        assert_eq!(
            fault_code(&mut board, 0x80_0000, Ring0, write4(1)),
            (2, 0x80_0000)
        );
        assert_eq!(
            fault_code(&mut board, 0x40_0010, Ring3, read4),
            (5, 0x40_0010)
        );
    }

    #[test]
    fn guarded_legacy_lease_refusal_keeps_real_entry_and_retry_commits_accessed() {
        let mut board = board();
        let mut ap = take_ap_after_steps(&mut board, 13);
        let before = ap.legacy;
        let (memory, _) = board.bus_mut().split_for_pio_step();
        let access = GuestPhysicalAddress::new(GDT_AT + 8 + 5);
        memory.store_bytes(access, &[0x9a], |_| {}).unwrap();
        let denied = TestDescriptorGate {
            allow: false,
            held: false.into(),
            on_release: &|| panic!("failed acquire has nothing to release"),
        };
        assert_eq!(
            run_legacy_on(&mut ap, memory, 1, 1, &mut || false, Some(&denied)),
            Err(FirmwareBoardError::ApLegacyRefused {
                cpu: 1,
                refusal: ApLegacyRefusal::DescriptorGate("test lease timeout".into()),
            }
            .into())
        );
        assert_eq!(ap.legacy, before);
        assert_eq!(memory.load_u8(access).unwrap(), 0x9a);

        let allowed = TestDescriptorGate {
            allow: true,
            held: false.into(),
            on_release: &|| assert_eq!(memory.load_u8(access).unwrap(), 0x9b),
        };
        let run = run_legacy_on(&mut ap, memory, 1, 1, &mut || false, Some(&allowed)).unwrap();
        assert_eq!(run.executed.retired, 1);
        let Some(LegacyCpu::Protected(cpu)) = ap.legacy else {
            panic!("expected protected mode");
        };
        assert_eq!(cpu.cs.access, 0x9b);
        assert!(!allowed.held.get());
    }

    #[test]
    fn guarded_legacy_far_jump_commits_cross_page_descriptor_and_ad_before_release() {
        let mut board = board();
        let mut ap = take_ap_after_steps(&mut board, LEGACY_STEPS - 2);
        let Some(LegacyCpu::Protected(cpu)) = &mut ap.legacy else {
            panic!("expected compatibility mode");
        };
        let linear = 0x9ff9;
        cpu.gdtr.base = linear - 0x10;
        let (memory, _) = board.bus_mut().split_for_pio_step();
        let pt = 0x7000;
        memory
            .store_u64(GuestPhysicalAddress::new(PD), pt | 3, |_| {})
            .unwrap();
        for (page, frame) in [(8, 0x8000), (9, 0xb000), (10, 0xd000)] {
            memory
                .store_u64(GuestPhysicalAddress::new(pt + page * 8), frame | 3, |_| {})
                .unwrap();
        }
        let mut descriptor = CODE64;
        descriptor[5] &= !1;
        memory
            .store_bytes(GuestPhysicalAddress::new(0xbff9), &descriptor[..7], |_| {})
            .unwrap();
        memory
            .store_bytes(GuestPhysicalAddress::new(0xd000), &descriptor[7..], |_| {})
            .unwrap();
        let gate = TestDescriptorGate {
            allow: true,
            held: false.into(),
            on_release: &|| {
                assert_eq!(
                    memory.load_u8(GuestPhysicalAddress::new(0xbffe)).unwrap(),
                    0x9b
                );
                assert_eq!(
                    memory
                        .load_u64(GuestPhysicalAddress::new(pt + 9 * 8))
                        .unwrap(),
                    0xb063
                );
                assert_eq!(
                    memory
                        .load_u64(GuestPhysicalAddress::new(pt + 10 * 8))
                        .unwrap(),
                    0xd023
                );
            },
        };
        let run = run_legacy_on(&mut ap, memory, 1, 1, &mut || false, Some(&gate)).unwrap();
        assert_eq!(run.executed.retired, 1);
        assert!(ap.legacy.is_none());
        assert_eq!(ap.state.cs_cache.unwrap().access, 0x9b);
        assert_eq!(ap.state.rip, COMPAT_AT);
        assert!(!gate.held.get());
    }

    #[test]
    fn guarded_legacy_segment_load_refuses_paging_alias_and_preserves_deferred_ad() {
        for accessed in [0, 1] {
            let mut board = board();
            let mut ap = take_ap_after_steps(&mut board, LEGACY_STEPS - 2);
            let Some(LegacyCpu::Protected(cpu)) = &mut ap.legacy else {
                panic!("expected compatibility mode");
            };
            // The last descriptor byte is the low byte of PML4[0]. Its deferred A bit
            // would change the checked segment base even when the descriptor has A=1.
            let descriptor_at = PML4 - 7;
            cpu.gdtr.base = descriptor_at as u32 - 0x18;
            cpu.gpr[2] = 0x18;
            let eip = cpu.eip;
            let before = ap.legacy;
            let (memory, _) = board.bus_mut().split_for_pio_step();
            memory
                .store_bytes(
                    GuestPhysicalAddress::new(u64::from(eip)),
                    &[0x8e, 0xda],
                    |_| {},
                )
                .unwrap(); // MOV DS, EDX
            let mut descriptor = DATA_A_CLEAR;
            descriptor[5] |= accessed;
            memory
                .store_bytes(
                    GuestPhysicalAddress::new(descriptor_at),
                    &descriptor[..7],
                    |_| {},
                )
                .unwrap();
            let gate = TestDescriptorGate {
                allow: true,
                held: false.into(),
                on_release: &|| {
                    assert_eq!(
                        memory
                            .load_u8(GuestPhysicalAddress::new(descriptor_at + 5))
                            .unwrap(),
                        descriptor[5]
                    );
                    assert_eq!(
                        memory.load_u64(GuestPhysicalAddress::new(PML4)).unwrap(),
                        PDPT | 0x23
                    );
                },
            };
            assert_eq!(
                run_legacy_on(&mut ap, memory, 1, 1, &mut || false, Some(&gate)),
                Err(FirmwareBoardError::ApLegacyRefused {
                    cpu: 1,
                    refusal: ApLegacyRefusal::Protected(
                        ProtectedRefusal::DescriptorCommitRefused {
                            eip,
                            linear: descriptor_at as u32,
                        }
                    ),
                }
                .into())
            );
            assert_eq!(ap.legacy, before);
            assert!(!gate.held.get());
        }
    }

    #[test]
    fn a_call_handed_a_processor_that_has_already_jumped_hands_over_and_goes_on_in_the_same_call() {
        // The scheduler takes a call without a step for lack of progress, so the call that finds
        // the 64-bit jump already retired (a budget that ended exactly on it) must go on in long
        // mode itself, whatever the cut of the quanta.
        let (protected, _) = isolated_run();
        let mut board = board();
        board.vcpu_mut(1).unwrap().legacy = Some(LegacyCpu::Protected(protected));
        board.vcpu_mut(1).unwrap().state.activity = Some(CpuActivity::Running);
        let mut call = 0;
        let mut host = BoardSmpHost::new(
            &mut board,
            |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                bsp_or_long(board, cpu, budget, stop, &mut call, true)
            },
        )
        .unwrap();
        let executed = host.run(1, 100, &mut || false).unwrap();
        assert_eq!(executed.retired, LONG_STEPS);
        let ap = host.board().vcpu(1).unwrap();
        assert!(ap.legacy.is_none());
        assert_eq!(ap.activity(), CpuActivity::Halted);
        assert_eq!(ram(&mut board, MARKER, 4), le32(MARK));
        // The same for every cut of the budget: with a budget of one only the first long-mode
        // instruction runs in the call that hands over.
        let mut board = self::board();
        board.vcpu_mut(1).unwrap().legacy = Some(LegacyCpu::Protected(protected));
        board.vcpu_mut(1).unwrap().state.activity = Some(CpuActivity::Running);
        let mut host = BoardSmpHost::new(
            &mut board,
            |board: &mut LoadedFirmwareBoard, cpu, budget, stop: &mut dyn FnMut() -> bool| {
                long_quantum(board, cpu, budget, stop)
            },
        )
        .unwrap();
        let executed = host.run(1, 1, &mut || false).unwrap();
        assert_eq!(executed.retired, 1);
        assert!(host.board().vcpu(1).unwrap().legacy.is_none());
        assert_eq!(host.board().vcpu(1).unwrap().state.rip, LONG_AT + 5);
    }

    #[test]
    fn the_board_ram_adapter_refuses_everything_that_is_not_ram() {
        let mut board = board();
        let generation_before = generation(&mut board, MARKER);
        let (memory, _) = board.bus_mut().split_for_pio_step();
        let mut ram = BoardRam::new(memory);
        for linear in [
            LOCAL_APIC_MMIO_BASE as u32,
            0xFEC0_0000,
            0xFFFF_FFF0,
            0xF800_0000,
        ] {
            assert_eq!(ram.read_u8(linear), None, "{linear:#x}");
            assert!(!ram.can_write(linear), "{linear:#x}");
            assert!(!ram.write_u8(linear, 1), "{linear:#x}");
        }
        assert_eq!(ram.read_u8(MARKER as u32), Some(0));
        assert!(ram.can_write(MARKER as u32));
        assert!(ram.write_u8(MARKER as u32, 0x5A));
        assert_eq!(ram.read_u8(MARKER as u32), Some(0x5A));
        assert!(generation(&mut board, MARKER) > generation_before);
    }

    // ---- S6-31b: the accessed/dirty update of the AP walk is one host compare-exchange ----------

    mod entry_cas {
        use super::*;
        use crate::{GuestPhysicalRange, MachineMemoryMap, MemoryRegionSpec, RamLimits};
        use od_isa::paging::{self, AccessKind, PagingParams};
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

        const TPML4: u64 = 0x1000;
        const TPDPT: u64 = 0x2000;
        const TPD: u64 = 0x3000;
        const TPT: u64 = 0x4000;
        /// The leaf under test: PT[2], linear 0x2000.
        const LEAF: u64 = TPT + 16;
        const IMAGE: usize = 0x6000;
        const ROM_AT: u64 = 0x2_0000;
        const PARAMS: PagingParams = PagingParams {
            cr3: TPML4 as u32,
            wp: true,
            nxe: true,
        };

        /// RAM below 0x2_0000 and a ROM page above it.
        fn table_memory() -> PhysicalMemory {
            let range = |start: u64, len: u64| {
                GuestPhysicalRange::new(GuestPhysicalAddress::new(start), len).unwrap()
            };
            let regions = vec![
                MemoryRegionSpec::new(range(0, ROM_AT), MemoryRegionKind::Ram),
                MemoryRegionSpec::new(range(ROM_AT, 0x1000), MemoryRegionKind::Rom),
            ];
            PhysicalMemory::new(
                &MachineMemoryMap::new(36, regions).unwrap(),
                RamLimits::new(1 << 20),
            )
            .unwrap()
        }

        #[test]
        fn ia32e_walk_reads_and_commits_touches_in_high_ram_without_aliasing_low_addresses() {
            use od_isa::paging::{AccessKind, commit_touches, translate_with};

            const ROOT: u64 = 0xF3FF_B000;
            const HIGH_PDPT: u64 = 0x1_06EF_0000;
            const LOW_TABLES: u64 = 0x3000;
            const PD: u64 = LOW_TABLES;
            const PT: u64 = LOW_TABLES + 0x1000;
            const PARAMS: PagingParams = PagingParams {
                cr3: ROOT as u32,
                wp: true,
                nxe: true,
            };
            let range = |start: u64, len: u64| {
                GuestPhysicalRange::new(GuestPhysicalAddress::new(start), len).unwrap()
            };
            let memory = PhysicalMemory::new(
                &MachineMemoryMap::new(
                    36,
                    vec![
                        MemoryRegionSpec::new(range(ROOT, 0x1000), MemoryRegionKind::Ram),
                        MemoryRegionSpec::new(range(HIGH_PDPT, 0x1000), MemoryRegionKind::Ram),
                        MemoryRegionSpec::new(range(LOW_TABLES, 0x3000), MemoryRegionKind::Ram),
                    ],
                )
                .unwrap(),
                RamLimits::new(1 << 20),
            )
            .unwrap();
            memory.store_u64(at(ROOT), HIGH_PDPT | 3, |_| {}).unwrap();
            memory.store_u64(at(HIGH_PDPT), PD | 3, |_| {}).unwrap();
            memory.store_u64(at(PD), PT | 3, |_| {}).unwrap();
            memory.store_u64(at(PT + 8), 0x5000 | 3, |_| {}).unwrap();

            let mut ram = BoardRam::new(&memory);
            ram.page_table_reads = Some(RefCell::default());
            let translation =
                translate_with(&ram, PARAMS, Default::default(), 0x16FE, AccessKind::Fetch)
                    .unwrap();
            assert_eq!(translation.phys, 0x56FE);
            assert_eq!(
                ram.page_table_reads.as_ref().unwrap().borrow().as_slice(),
                &[ROOT, HIGH_PDPT, PD, PT + 8]
            );
            assert_eq!(commit_touches(&mut ram, &translation.touches), 0);
            for entry in [ROOT, HIGH_PDPT, PD, PT + 8] {
                assert_eq!(
                    memory.load_u64(at(entry)).unwrap() & 0x20,
                    0x20,
                    "{entry:#x}"
                );
            }
            assert!(memory.load_u64(at(HIGH_PDPT as u32 as u64)).is_err());

            // A high leaf remains explicitly unsupported by the protected-mode 32-bit operand API.
            memory
                .store_u64(at(PT + 8), 0x1_0000_5000 | 3, |_| {})
                .unwrap();
            assert_eq!(
                translate_with(&ram, PARAMS, Default::default(), 0x16FE, AccessKind::Fetch,),
                Err(od_isa::paging::PageRefusal::PhysicalBeyond4GiB {
                    phys: 0x1_0000_56FE
                })
            );
        }

        #[test]
        fn high_table_ram_is_distinct_from_low_descriptor_and_mmio_or_hole() {
            let range = |start: u64, len: u64| {
                GuestPhysicalRange::new(GuestPhysicalAddress::new(start), len).unwrap()
            };
            let high = 0x1_0000_2000u64;
            let mmio = 0x1_0000_3000u64;
            let hole = 0x1_0000_4000u64;
            let memory = PhysicalMemory::new(
                &MachineMemoryMap::new(
                    36,
                    vec![
                        MemoryRegionSpec::new(range(0, 0x10000), MemoryRegionKind::Ram),
                        MemoryRegionSpec::new(range(high, 0x1000), MemoryRegionKind::Ram),
                        MemoryRegionSpec::new(range(mmio, 0x1000), MemoryRegionKind::Mmio),
                    ],
                )
                .unwrap(),
                RamLimits::new(1 << 20),
            )
            .unwrap();
            memory.store_bytes(at(0x2000), &[0xaa; 8], |_| {}).unwrap();
            memory.store_u64(at(high), 0x1234, |_| {}).unwrap();
            let mut ram = BoardRam::new(&memory);
            ram.page_table_reads = Some(RefCell::default());
            assert_eq!(ram.read_u64_phys(high), Some(0x1234));
            let descriptor = [
                0x2000, 0x2001, 0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007,
            ];
            assert!(ram.validate_protected_descriptor(&descriptor, &[0xaa; 8], None));
            assert_eq!(
                ram.read_u64_phys(0x2000),
                Some(u64::from_le_bytes([0xaa; 8]))
            );
            assert!(!ram.validate_protected_descriptor(&descriptor, &[0xaa; 8], None));
            for address in [mmio, hole] {
                assert_eq!(ram.read_u64_phys(address), None);
                assert!(!ram.can_write_phys(address));
                assert_eq!(ram.compare_replace_entry_phys(address, 0, 1), None);
            }
        }

        #[test]
        fn ap_far_jump_through_high_page_table_retires_and_hands_off() {
            const HIGH_PDPT: u64 = 0x1_06ef_0000;
            let mut board = board();
            let mut ap = take_ap_after_steps(&mut board, LEGACY_STEPS - 2);
            let low_image = ram(&mut board, 0, RAM_IMAGE);
            let range = |start: u64, len: u64| {
                GuestPhysicalRange::new(GuestPhysicalAddress::new(start), len).unwrap()
            };
            let memory = PhysicalMemory::new(
                &MachineMemoryMap::new(
                    36,
                    vec![
                        MemoryRegionSpec::new(range(0, 0x10000), MemoryRegionKind::Ram),
                        MemoryRegionSpec::new(range(HIGH_PDPT, 0x1000), MemoryRegionKind::Ram),
                    ],
                )
                .unwrap(),
                RamLimits::new(1 << 20),
            )
            .unwrap();
            memory.store_bytes(at(0), &low_image, |_| {}).unwrap();
            memory.store_u64(at(PML4), HIGH_PDPT | 3, |_| {}).unwrap();
            memory.store_u64(at(HIGH_PDPT), PD | 3, |_| {}).unwrap();
            let generation_before = memory.code_page_generation(at(HIGH_PDPT)).unwrap();
            let gate = TestDescriptorGate {
                allow: true,
                held: std::cell::Cell::new(false),
                on_release: &|| assert_eq!(memory.load_u64(at(HIGH_PDPT)).unwrap() & 0x20, 0x20),
            };
            let run = run_legacy_on(&mut ap, &memory, 1, 1, &mut || false, Some(&gate)).unwrap();
            assert_eq!(run.executed.retired, 1);
            assert!(run.entered_long_mode);
            assert!(ap.legacy.is_none());
            assert_eq!(ap.state.rip, COMPAT_AT);
            assert_eq!(ap.state.cr3, Some(PML4));
            assert_eq!(memory.load_u64(at(HIGH_PDPT)).unwrap() & 0x20, 0x20);
            assert!(memory.code_page_generation(at(HIGH_PDPT)).unwrap() > generation_before);
            assert!(!gate.held.get());
        }

        /// PML4[0] -> PDPT -> PD; PD[0] -> PT (PT[i] = page i, i < 5); PD[1] = 2 MiB page at
        /// 2 MiB. Every entry gets `ad` (0 or 0x60) on top of P and RW.
        fn tables(ad: u64) -> Vec<u8> {
            let mut image = vec![0u8; IMAGE];
            let mut put = |at: u64, value: u64| {
                image[at as usize..at as usize + 8].copy_from_slice(&(value | ad).to_le_bytes());
            };
            put(TPML4, TPDPT | 3);
            put(TPDPT, TPD | 3);
            put(TPD, TPT | 3);
            put(TPD + 8, 0x20_0000 | 0x80 | 3);
            for page in 0..5u64 {
                put(TPT + 8 * page, page << 12 | 3);
            }
            image
        }

        fn load_image(memory: &PhysicalMemory, image: &[u8]) {
            memory
                .store_bytes(GuestPhysicalAddress::new(0), image, |_| {})
                .unwrap();
        }

        fn read_image(memory: &PhysicalMemory) -> Vec<u8> {
            let mut bytes = vec![0u8; IMAGE];
            memory
                .load_bytes(GuestPhysicalAddress::new(0), &mut bytes)
                .unwrap();
            bytes
        }

        fn at(address: u64) -> GuestPhysicalAddress {
            GuestPhysicalAddress::new(address)
        }

        #[test]
        fn the_adapter_reads_an_entry_in_one_load_and_replaces_it_in_one_compare_exchange() {
            let memory = table_memory();
            load_image(&memory, &tables(0));
            let mut ram = BoardRam::new(&memory);
            assert_eq!(ram.read_u64(TPML4 as u32), Some(TPDPT | 3));
            // Not aligned: read byte by byte (the default of the trait), never a host load.
            let image = tables(0);
            let from = TPML4 as usize + 4;
            assert_eq!(
                ram.read_u64(TPML4 as u32 + 4),
                Some(u64::from_le_bytes(
                    image[from..from + 8].try_into().unwrap()
                ))
            );
            assert_eq!(
                ram.read_u64(ROM_AT as u32 - 4),
                None,
                "crosses into ROM: not RAM"
            );
            let generation = memory.code_page_generation(at(LEAF)).unwrap();
            // A mismatch writes nothing and moves no generation.
            assert_eq!(
                ram.compare_replace_entry(LEAF as u32, 1, 2),
                Some(Err(0x2003))
            );
            assert_eq!(memory.code_page_generation(at(LEAF)), Ok(generation));
            // A match writes the replacement and moves the generation once.
            assert_eq!(
                ram.compare_replace_entry(LEAF as u32, 0x2003, 0x2023),
                Some(Ok(()))
            );
            assert_eq!(memory.load_u64(at(LEAF)), Ok(0x2023));
            assert_eq!(memory.code_page_generation(at(LEAF)), Ok(generation + 1));
            // ROM, a hole, a misaligned entry: None, nothing written, no split-lock count.
            let refusals = memory.split_lock_refusals();
            for linear in [ROM_AT as u32, 0x30_0000, LEAF as u32 + 4, LEAF as u32 + 1] {
                assert_eq!(ram.compare_replace_entry(linear, 0, 1), None, "{linear:#x}");
            }
            assert_eq!(memory.split_lock_refusals(), refusals);
            assert_eq!(memory.load_u64(at(LEAF)), Ok(0x2023));
        }

        /// S6-31b (a): the walk and the commit over the board's RAM leave the entries exactly as
        /// the former byte OR did, for two accessed/dirty states and every leaf kind.
        #[test]
        fn the_walk_and_commit_on_board_ram_equal_the_former_byte_or() {
            let leaves = [
                (0x2000u32, AccessKind::Read),
                (0x2000, AccessKind::Write),
                (0x2000, AccessKind::Fetch),
                (0x20_0123, AccessKind::Read),
                (0x20_0123, AccessKind::Write),
                (0x20_0123, AccessKind::Fetch),
            ];
            for ad in [0u64, 0x60] {
                for (linear, kind) in leaves {
                    let memory = table_memory();
                    load_image(&memory, &tables(ad));
                    let mut ram = BoardRam::new(&memory);
                    let walked = paging::translate(&ram, PARAMS, linear, kind).unwrap();
                    let mut expected = tables(ad);
                    for touch in &walked.touches {
                        expected[touch.at as usize] |= touch.mask;
                    }
                    assert_eq!(paging::commit_touches(&mut ram, &walked.touches), 0);
                    assert_eq!(
                        read_image(&memory),
                        expected,
                        "{linear:#x} {kind:?} ad {ad:#x}"
                    );
                    assert_eq!(walked.touches.is_empty(), ad == 0x60);
                }
            }
        }

        /// S6-31b (b), (c) on the board's RAM: another writer changes the leaf between the walk
        /// and the commit.
        #[test]
        fn a_change_between_the_walk_and_the_commit_is_discarded_or_absorbed_on_board_ram() {
            let soft = 0x155u64 << 52 | 0b110 << 9;
            // (value written by the other vCPU, value after the commit, touches discarded). The
            // walk read 0x2023 (A preset) and wants D.
            for (raced, after, discarded) in [
                (0x3003u64, 0x3003u64, 1usize),
                (0x2001, 0x2001, 1),
                (0, 0, 1),
                (0x2003 | soft, 0x2003 | soft | 0x40, 0),
                (0x2003 | 0x20, 0x2003 | 0x60, 0),
                (0x2003 | 0x60 | soft, 0x2003 | 0x60 | soft, 0),
            ] {
                let memory = table_memory();
                load_image(&memory, &tables(0x20));
                let mut ram = BoardRam::new(&memory);
                // Only the leaf lacks D: the one touch of the walk.
                let walked = paging::translate(&ram, PARAMS, 0x2000, AccessKind::Write).unwrap();
                assert_eq!(walked.touches.len(), 1, "A is preset, D is not");
                assert_eq!(walked.touches[0].at, LEAF);
                memory.store_u64(at(LEAF), raced, |_| {}).unwrap();
                assert_eq!(
                    paging::commit_touches(&mut ram, &walked.touches),
                    discarded,
                    "{raced:#x}"
                );
                assert_eq!(memory.load_u64(at(LEAF)), Ok(after), "{raced:#x}");
            }
        }

        /// S6-31b (d): an AP walk with its commit against another thread that rewrites the low
        /// byte (P, RW, US, A, D, PS) and the ignored bits of the same PTE, including zeroing it.
        /// The other thread is the only writer of the bits other than A and D and checks, on
        /// every load, that nothing else changed (a stale value written back would revert its
        /// last change; a zeroed entry must stay zero). Mutation check, made once: replacing the
        /// host compare-exchange in `BoardRam::compare_replace_entry` by a load followed by a
        /// store makes this test fail.
        #[test]
        fn an_ap_walk_against_a_concurrent_writer_of_the_same_entry_loses_no_change() {
            const ROUNDS: u64 = 400_000;
            const SOFT_BITS: [u64; 3] = [0x4, 0x80, 0x200];
            let mut memory = table_memory();
            memory.set_execution_mode(crate::ExecutionMode::Parallel);
            let mut image = tables(0x60);
            image[LEAF as usize..LEAF as usize + 8].copy_from_slice(&0x2003u64.to_le_bytes());
            load_image(&memory, &image);
            let stop = AtomicBool::new(false);
            let (committed, discarded, corrupted) =
                (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
            let last_written = AtomicU64::new(0x2003);
            std::thread::scope(|scope| {
                // The other vCPU: flips bits through compare-exchange, clears A and D so the AP
                // has more to do, now and then zeroes the entry and holds it zero.
                scope.spawn(|| {
                    let mut state = 0x9E37_79B9_7F4A_7C15u64;
                    let mut next = move || {
                        state ^= state << 13;
                        state ^= state >> 7;
                        state ^= state << 17;
                        state
                    };
                    let mut mine = 0x2003u64;
                    let entry = at(LEAF);
                    while !stop.load(Ordering::Relaxed) {
                        let observed = memory.load_u64(entry).unwrap();
                        // A zeroed entry must stay exactly zero: the unmasked check also catches
                        // a zero turned into 0x20 / 0x60 (A/D set on a discarded walk).
                        if observed & !0x60 != mine & !0x60 || (mine == 0 && observed != 0) {
                            corrupted.fetch_add(1, Ordering::Relaxed);
                        }
                        let random = next();
                        let new = if mine == 0 {
                            // Held zero for a while, then restored.
                            if random % 64 != 0 {
                                continue;
                            }
                            0x2003 | SOFT_BITS[(random >> 8) as usize % 3]
                        } else if random % 16 == 0 {
                            0
                        } else {
                            (mine ^ SOFT_BITS[(random >> 8) as usize % 3]) & !0x60 | 0x3
                        };
                        // CAS over what was observed (A/D of the AP may differ from `mine`).
                        if memory
                            .compare_replace_u64(entry, observed, new, |_| {})
                            .unwrap()
                            .is_ok()
                        {
                            mine = new;
                            last_written.store(new, Ordering::Relaxed);
                        }
                    }
                });
                // The AP: walk (write), then commit, ROUNDS times.
                scope.spawn(|| {
                    let mut ram = BoardRam::new(&memory);
                    for _ in 0..ROUNDS {
                        if let Ok(walked) =
                            paging::translate(&ram, PARAMS, 0x2000, AccessKind::Write)
                        {
                            let lost = paging::commit_touches(&mut ram, &walked.touches);
                            discarded.fetch_add(lost as u64, Ordering::Relaxed);
                            committed
                                .fetch_add((walked.touches.len() - lost) as u64, Ordering::Relaxed);
                        }
                    }
                    stop.store(true, Ordering::Relaxed);
                });
            });
            assert_eq!(corrupted.load(Ordering::Relaxed), 0, "a change was lost");
            let last = last_written.load(Ordering::Relaxed);
            let final_value = memory.load_u64(at(LEAF)).unwrap();
            assert_eq!(final_value & !0x60, last & !0x60);
            if last == 0 {
                assert_eq!(final_value, 0, "a zeroed entry stayed zero");
            }
            assert!(committed.load(Ordering::Relaxed) > 0, "the AP set bits");
            assert!(
                discarded.load(Ordering::Relaxed) > 0,
                "the race must be exercised on this host"
            );
        }
    }

    /// An AP that the trampoline put on PAE paging (24 steps), with the tables of the PAE operand tests:
    /// PD[1] -> PT; PT[0] = the marker page, PT[1] = the Local APIC MMIO page, PT[2] = a 36-bit page that
    /// the board's map does not cover, PT[3...] absent.
    fn ap_on_pae() -> LoadedFirmwareBoard {
        const PT: u64 = 0x7000;
        const OUTSIDE: u64 = 0x8_0000_0000;
        let mut board = board_with(2, &pae_trampoline_patches());
        board
            .local_apic_of(0)
            .unwrap()
            .write_icr(0, 1, sipi(SIPI_VECTOR))
            .unwrap();
        board.apply_pending_startup(1).unwrap();
        assert_eq!(
            run_legacy(&mut board, 1, 24, &mut || false)
                .unwrap()
                .executed
                .retired,
            24
        );
        let (memory, _) = board.bus_mut().split_for_pio_step();
        let put = |at: u64, value: u64| {
            memory
                .store_u64(GuestPhysicalAddress::new(at), value, |_| {})
                .unwrap();
        };
        put(PD + 8, PT | 3);
        put(PT, MARKER | 3);
        put(PT + 8, LOCAL_APIC_MMIO_BASE | 0x13);
        put(PT + 16, OUTSIDE | 3);
        board
    }

    /// S2-25o: the board runs the covered instructions of an AP on PAE paging through the adapter over the
    /// whole bus: a Local APIC register read is one MMIO access of that vCPU (the AP's own ID), a store
    /// lands in RAM with the dirty bit and the write list, a `#PF` leaves the model where it was with the
    /// record of the adapter, an operand outside the map and an instruction outside the covered set are
    /// named and change nothing.
    #[test]
    fn the_board_pae_step_runs_covered_instructions_with_mmio_and_leaves_the_model_on_a_stop() {
        use crate::{
            AccessWidth, PaeOperandOperation, PaeProtectedStop, PaeStepOutcome,
            TrackedAccessOutcome,
        };
        use od_isa::memory::MemoryError;
        use od_isa::memory::PrivilegeLevel::Ring0;
        use od_isa::protected_exec::ProtectedInstruction;
        const PT: u64 = 0x7000;
        let mut board = ap_on_pae();
        // The expected ID: the board's own operand access of the same linear address.
        let TrackedAccessOutcome::Read(id) = board
            .pae_operand_access(
                1,
                0,
                0x20_1020,
                Ring0,
                PaeOperandOperation::Read {
                    width: AccessWidth::Dword,
                },
            )
            .unwrap()
            .report
            .outcome
            .unwrap()
        else {
            panic!("a read");
        };
        assert_ne!(id, 0, "the AP's Local APIC ID is not the BSP's");
        let program: [(u64, &[u8]); 3] = [
            (
                LONG_AT,
                &[
                    0xA1, 0x20, 0x10, 0x20, 0x00, // mov eax, [0x201020] (Local APIC ID, MMIO)
                    0xA3, 0x10, 0x00, 0x20, 0x00, // mov [0x200010], eax (marker page)
                    0xA1, 0x00, 0x30, 0x20, 0x00, // mov eax, [0x203000] (absent)
                ],
            ),
            (LONG_AT + 0x40, &[0xA1, 0x00, 0x20, 0x20, 0x00]), // mov eax, [0x202000] (outside the map)
            (LONG_AT + 0x80, &[0x0F, 0x22, 0xD8]),             // mov cr3, eax
        ];
        for (at, bytes) in program {
            board
                .bus_mut()
                .patch_physical_ram(GuestPhysicalAddress::new(at), bytes)
                .unwrap();
        }
        let model_of = |board: &LoadedFirmwareBoard| match board.vcpu(1).unwrap().legacy {
            Some(LegacyCpu::Protected(model)) => model,
            other => panic!("not a protected model: {other:?}"),
        };
        let set_eip = |board: &mut LoadedFirmwareBoard, eip: u64| {
            let Some(LegacyCpu::Protected(model)) = &mut board.vcpu_mut(1).unwrap().legacy else {
                panic!("a protected model");
            };
            model.eip = eip as u32;
        };
        set_eip(&mut board, LONG_AT);
        let writes = RefCell::new(Vec::new());
        let mut sink = |range: crate::GuestPhysicalRange| {
            writes.borrow_mut().push((range.start().get(), range.len()));
        };

        let first = board.pae_step(1, &mut sink).unwrap();
        assert!(matches!(
            first.outcome,
            PaeStepOutcome::Retired(ProtectedInstruction::MovEaxFromDs(0x20_1020))
        ));
        assert_eq!(model_of(&board).gpr[0], id as u32);
        let second = board.pae_step(1, &mut sink).unwrap();
        assert!(matches!(
            second.outcome,
            PaeStepOutcome::Retired(ProtectedInstruction::MovDsFromEax(0x20_0010))
        ));
        assert_eq!(ram(&mut board, MARKER + 0x10, 4), (id as u32).to_le_bytes());
        assert!(
            writes.borrow().contains(&(MARKER + 0x10, 4)),
            "{:?}",
            writes.borrow()
        );
        assert_eq!(
            ram(&mut board, PT, 1)[0] & 0x40,
            0x40,
            "the leaf of the marker page is dirty"
        );

        let before = model_of(&board);
        assert_eq!(before.eip as u64, LONG_AT + 10);
        let third = board.pae_step(1, &mut sink).unwrap();
        let PaeStepOutcome::Fault(fault) = third.outcome else {
            panic!("a page fault, got {:?}", third.outcome);
        };
        assert_eq!(
            (fault.vector, fault.error_code, fault.linear_address),
            (14, Some(0), Some(0x20_3000))
        );
        let record = third.page_fault.expect("the record of the adapter");
        assert_eq!(
            (record.saved_rip(), record.cr2_value()),
            (LONG_AT + 10, 0x20_3000)
        );
        assert_eq!(model_of(&board), before, "a fault leaves the model");

        set_eip(&mut board, LONG_AT + 0x40);
        let before = model_of(&board);
        let outside = board.pae_step(1, &mut sink).unwrap();
        assert!(
            matches!(
                outside.outcome,
                PaeStepOutcome::Stopped(PaeProtectedStop::Memory(MemoryError::Backend(_)))
            ),
            "{:?}",
            outside.outcome
        );
        assert_eq!(model_of(&board), before);

        set_eip(&mut board, LONG_AT + 0x80);
        let before = model_of(&board);
        let uncovered = board.pae_step(1, &mut sink).unwrap();
        assert_eq!(
            uncovered.outcome,
            PaeStepOutcome::Stopped(PaeProtectedStop::Uncovered {
                eip: (LONG_AT + 0x80) as u32,
                instruction: ProtectedInstruction::MovCr3Eax,
                length: 3,
            })
        );
        assert_eq!(model_of(&board), before);

        // The BSP has no legacy model, an AP before SIPI is in real mode.
        assert!(board.pae_step(0, &mut sink).is_err());
        let mut fresh = board_with(2, &pae_trampoline_patches());
        assert!(fresh.pae_step(1, &mut sink).is_err());
        assert!(fresh.pae_step(7, &mut sink).is_err());
    }
}
