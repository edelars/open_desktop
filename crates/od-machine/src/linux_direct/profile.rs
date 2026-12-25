//! Linux CPL0 instruction profiles and their per-vCPU backing state.

use super::LinuxCpl0SetMembers;
use crate::vcpu::{BOOT_VCPU_INDEX, Vcpu};
use od_isa::execute::{ControlRegisterPolicy, Cpl0ProfileSet, GuestFpState, MovCr3Long64V1};
use od_isa::msr::{McaState, MsrProfile, MtrrState};
use od_isa::{CliProfile, HaltProfile, StiProfile};
use std::cell::{Cell, RefCell};
use std::fmt::Arguments;

/// Backs the ISA profile for one vCPU. The caller commits these cells when execution stops,
/// including on an error after a retired prefix.
pub(crate) struct LinuxVcpuCells {
    is_bsp: Cell<bool>,
    efer: Cell<u64>,
    star: Cell<u64>,
    lstar: Cell<u64>,
    cstar: Cell<u64>,
    sysenter_cs: Cell<u64>,
    sysenter_esp: Cell<u64>,
    sysenter_eip: Cell<u64>,
    syscall_mask: Cell<u64>,
    kernel_gs_base: Cell<u64>,
    pat: Cell<u64>,
    misc_enable: Cell<u64>,
    bios_sign_id: Cell<u64>,
    mtrr: Cell<MtrrState>,
    mca: Cell<McaState>,
    tsc_write: Cell<Option<u64>>,
    fp: RefCell<GuestFpState>,
}

impl LinuxVcpuCells {
    pub(crate) fn from_vcpu(vcpu: &Vcpu) -> Self {
        Self {
            is_bsp: Cell::new(vcpu.index == BOOT_VCPU_INDEX),
            efer: Cell::new(vcpu.guest_efer),
            star: Cell::new(vcpu.guest_star),
            lstar: Cell::new(vcpu.guest_lstar),
            cstar: Cell::new(vcpu.guest_cstar),
            sysenter_cs: Cell::new(vcpu.guest_sysenter_cs),
            sysenter_esp: Cell::new(vcpu.guest_sysenter_esp),
            sysenter_eip: Cell::new(vcpu.guest_sysenter_eip),
            syscall_mask: Cell::new(vcpu.guest_syscall_mask),
            kernel_gs_base: Cell::new(vcpu.guest_kernel_gs_base),
            pat: Cell::new(vcpu.guest_pat),
            misc_enable: Cell::new(vcpu.guest_misc_enable),
            bios_sign_id: Cell::new(vcpu.guest_bios_sign_id),
            mtrr: Cell::new(vcpu.guest_mtrr),
            mca: Cell::new(vcpu.guest_mca),
            tsc_write: Cell::new(vcpu.pending_tsc_write),
            fp: RefCell::new(vcpu.guest_fp.clone()),
        }
    }

    pub(crate) fn tsc_write_pending(&self) -> bool {
        self.tsc_write.get().is_some()
    }

    /// Whether the cells hold exactly what `vcpu` holds. A persistent context uses this to
    /// notice an external change (for example an INIT that cleared EFER, or a host write to
    /// the vCPU while the machine was stopped) without copying FP state at every quantum.
    pub(crate) fn matches_vcpu(&self, vcpu: &Vcpu) -> bool {
        self.is_bsp.get() == (vcpu.index == BOOT_VCPU_INDEX)
            && self.efer.get() == vcpu.guest_efer
            && self.star.get() == vcpu.guest_star
            && self.lstar.get() == vcpu.guest_lstar
            && self.cstar.get() == vcpu.guest_cstar
            && self.sysenter_cs.get() == vcpu.guest_sysenter_cs
            && self.sysenter_esp.get() == vcpu.guest_sysenter_esp
            && self.sysenter_eip.get() == vcpu.guest_sysenter_eip
            && self.syscall_mask.get() == vcpu.guest_syscall_mask
            && self.kernel_gs_base.get() == vcpu.guest_kernel_gs_base
            && self.pat.get() == vcpu.guest_pat
            && self.misc_enable.get() == vcpu.guest_misc_enable
            && self.bios_sign_id.get() == vcpu.guest_bios_sign_id
            && self.mtrr.get() == vcpu.guest_mtrr
            && self.mca.get() == vcpu.guest_mca
            && self.tsc_write.get() == vcpu.pending_tsc_write
            && *self.fp.borrow() == vcpu.guest_fp
    }

    /// Reload the cells from `vcpu` when they differ from it. A persistent context calls this
    /// before a quantum; in the steady state the previous [`Self::write_back`] left the two equal.
    pub(crate) fn sync_from_vcpu(&self, vcpu: &Vcpu) {
        if self.matches_vcpu(vcpu) {
            return;
        }
        self.is_bsp.set(vcpu.index == BOOT_VCPU_INDEX);
        self.assign(&Self::from_vcpu(vcpu));
    }

    /// Give every cell the value of the same cell of `other` (S7-32 slice S: the static coverage of
    /// the set resets the cells before each sandbox step). `assign` leaves `is_bsp` unchanged;
    /// [`Self::sync_from_vcpu`] updates it explicitly when the context is reloaded.
    pub(super) fn assign(&self, other: &Self) {
        self.efer.set(other.efer.get());
        self.star.set(other.star.get());
        self.lstar.set(other.lstar.get());
        self.cstar.set(other.cstar.get());
        self.sysenter_cs.set(other.sysenter_cs.get());
        self.sysenter_esp.set(other.sysenter_esp.get());
        self.sysenter_eip.set(other.sysenter_eip.get());
        self.syscall_mask.set(other.syscall_mask.get());
        self.kernel_gs_base.set(other.kernel_gs_base.get());
        self.pat.set(other.pat.get());
        self.misc_enable.set(other.misc_enable.get());
        self.bios_sign_id.set(other.bios_sign_id.get());
        self.mtrr.set(other.mtrr.get());
        self.mca.set(other.mca.get());
        self.tsc_write.set(other.tsc_write.get());
        self.fp.borrow_mut().clone_from(&other.fp.borrow());
    }

    /// The cells a caller seeds for a diagnostic step (S7-32 slice S, see
    /// `UnifiedGuestCellSeed`): FP state, EFER and the SYSCALL MSRs.
    pub(super) fn seed(
        &self,
        fp: &GuestFpState,
        efer: u64,
        star: u64,
        lstar: u64,
        cstar: u64,
        syscall_mask: u64,
    ) {
        self.fp.borrow_mut().clone_from(fp);
        self.efer.set(efer);
        self.star.set(star);
        self.lstar.set(lstar);
        self.cstar.set(cstar);
        self.syscall_mask.set(syscall_mask);
    }

    pub(crate) fn write_back(&self, vcpu: &mut Vcpu) {
        vcpu.guest_efer = self.efer.get();
        vcpu.guest_star = self.star.get();
        vcpu.guest_lstar = self.lstar.get();
        vcpu.guest_cstar = self.cstar.get();
        vcpu.guest_sysenter_cs = self.sysenter_cs.get();
        vcpu.guest_sysenter_esp = self.sysenter_esp.get();
        vcpu.guest_sysenter_eip = self.sysenter_eip.get();
        vcpu.guest_syscall_mask = self.syscall_mask.get();
        vcpu.guest_kernel_gs_base = self.kernel_gs_base.get();
        vcpu.guest_pat = self.pat.get();
        vcpu.guest_misc_enable = self.misc_enable.get();
        vcpu.guest_bios_sign_id = self.bios_sign_id.get();
        vcpu.guest_mtrr = self.mtrr.get();
        vcpu.guest_mca = self.mca.get();
        vcpu.pending_tsc_write = self.tsc_write.get();
        vcpu.guest_fp.clone_from(&self.fp.borrow());
    }

    pub(crate) fn commit(self, vcpu: &mut Vcpu) {
        self.write_back(vcpu);
    }
}

pub(crate) struct LinuxCpl0Profile {
    members: LinuxCpl0SetMembers,
    user_mode: bool,
    windows_tsc_write: bool,
    compatibility32: bool,
    msr: MsrProfile,
}

impl LinuxCpl0Profile {
    pub(crate) fn new(members: LinuxCpl0SetMembers, user_mode: bool, board_efer: u64) -> Self {
        Self {
            members,
            user_mode,
            windows_tsc_write: false,
            compatibility32: false,
            // The profile names the MSR member; the current guest EFER comes from the vCPU.
            msr: MsrProfile::EferReadOnlyV1(board_efer),
        }
    }

    /// Enable the pending IA32_TSC write only for a multi-vCPU Windows interleaved profile.
    pub(crate) fn with_windows_interleaved_tsc_write(mut self) -> Self {
        self.windows_tsc_write = true;
        self
    }

    pub(crate) fn with_compatibility32(mut self, enabled: bool) -> Self {
        self.compatibility32 = enabled;
        self
    }

    /// Bind the instruction set to one vCPU and, when enabled, the board's PCI address latch.
    /// The member callback records the selections for the LinuxDirect report.
    pub(crate) fn bind<'a>(
        &'a self,
        cpu: &'a LinuxVcpuCells,
        pci_config: &'a Cell<u32>,
        mut record_member: impl FnMut(Arguments<'_>),
    ) -> Cpl0ProfileSet<'a> {
        let members = &self.members;
        record_member(format_args!("cli"));
        let mut set = Cpl0ProfileSet::new(ControlRegisterPolicy::Cpl0BaseLong64V1)
            .with_cli(&CliProfile::NonPviLong64V1);
        if self.compatibility32 {
            set = set.with_iretq_compatibility32();
        }
        if members.cpu_owned_cr3 {
            set = set.with_cpu_owned_cr3(MovCr3Long64V1);
            record_member(format_args!("cpu_owned_cr3"));
        }
        if members.cpuid {
            set = set.with_cpuid(&members.cpuid_profile);
            record_member(format_args!("cpuid:{:?}", members.cpuid_profile));
        }
        if members.rdtsc {
            set = set.with_rdtsc();
            record_member(format_args!("rdtsc"));
        }
        if members.msr {
            set = set.with_msr(&self.msr).with_msr_efer_write(&cpu.efer);
            record_member(format_args!("msr:{:?}", self.msr));
        }
        if members.msr_fs_gs_base {
            set = set.with_msr_fs_gs_base();
            record_member(format_args!("msr:fs_gs_base"));
        }
        if members.msr_star {
            set = set.with_msr_star_write(&cpu.star);
            record_member(format_args!("msr:star_write"));
        }
        if members.msr_lstar {
            set = set.with_msr_lstar_write(&cpu.lstar);
            record_member(format_args!("msr:lstar_write"));
        }
        if members.msr_cstar {
            set = set.with_msr_cstar_write(&cpu.cstar);
            record_member(format_args!("msr:cstar_write"));
        }
        if members.msr_sysenter_cs {
            set = set.with_msr_sysenter_cs_write(&cpu.sysenter_cs);
            record_member(format_args!("msr:sysenter_cs_write"));
        }
        if members.msr_sysenter_stack {
            set = set.with_msr_sysenter_stack_write(&cpu.sysenter_esp, &cpu.sysenter_eip);
            record_member(format_args!("msr:sysenter_stack_write"));
        }
        if members.msr_syscall_mask {
            set = set.with_msr_syscall_mask_write(&cpu.syscall_mask);
            record_member(format_args!("msr:syscall_mask_write"));
        }
        if members.msr_kernel_gs_base {
            set = set.with_msr_kernel_gs_base_write(&cpu.kernel_gs_base);
            record_member(format_args!("msr:kernel_gs_base_write"));
        }
        if members.msr_tdx_keyid_partitioning_read {
            set = set.with_msr_tdx_keyid_partitioning_read();
            record_member(format_args!("msr:tdx_keyid_partitioning_read"));
        }
        if members.msr_apic_base {
            set = set.with_msr_apic_base_for_vcpu(cpu.is_bsp.get());
            record_member(format_args!("msr:apic_base"));
        }
        // S7-32 slice F: the Windows MSR file (IA32_PAT, IA32_MISC_ENABLE, IA32_TSC and read access
        // to the other MSR cells); it needs the other MSR members (checked at entry).
        // An MSR outside the modelled list stops the run (decision M1, ADR-0013: known gaps are
        // stops), IA32_BIOS_SIGN_ID has its cell. S7-32 slice I: the MTRR and MCA files, which the
        // Windows profile declares (CPUID.01H:EDX MTRR, MCA), have theirs.
        if members.msr_windows {
            set = set
                .with_msr_windows(&cpu.pat, &cpu.misc_enable)
                .with_msr_bios_sign_id(&cpu.bios_sign_id)
                .with_msr_mtrr(&cpu.mtrr)
                .with_msr_mca(&cpu.mca);
            if members.msr_windows_unknown_as_stop {
                set = set.with_msr_windows_unknown_as_stop();
            }
            record_member(format_args!("msr:windows"));
            if !members.msr_windows_unknown_as_stop {
                record_member(format_args!("msr:windows_unknown_gp"));
            }
            if self.windows_tsc_write {
                set = set.with_msr_windows_tsc_write(&cpu.tsc_write);
                record_member(format_args!("msr:windows_tsc_write"));
            }
        }
        if members.fp_state {
            set = set.with_fp_state(&cpu.fp);
            record_member(format_args!("fp_state"));
        }
        if members.int3 {
            set = set.with_int3();
            record_member(format_args!("int3"));
        }
        if members.halt {
            set = set.with_halt(&HaltProfile::Long64V1);
            record_member(format_args!("halt"));
        }
        if members.pio_u8 {
            set = set.with_pio_u8();
            record_member(format_args!("pio_u8"));
        }
        if members.sti {
            set = set.with_sti(&StiProfile::NonPviLong64V1);
            record_member(format_args!("sti"));
        }
        if members.popf_cpl0 {
            set = set.with_popf_cpl0();
            record_member(format_args!("popf_cpl0"));
        }
        if members.pci_config {
            set = set.with_pci_config(pci_config);
            record_member(format_args!("pci_config"));
        }
        if members.irq {
            record_member(format_args!("irq"));
        }
        if members.clock_owner {
            record_member(format_args!("clock_owner"));
        }
        if self.user_mode {
            set = set.with_user_mode();
            record_member(format_args!("user_mode"));
            // S4-39e: `SYSCALL` from CPL3 consumes the EFER, STAR, LSTAR and SYSCALL_MASK cells; the
            // member joins only a user-mode set that carries all four (the stage4a members do).
            // Without one of them `SYSCALL` keeps stopping the run as `user_mode_unsupported`.
            if members.msr && members.msr_star && members.msr_lstar && members.msr_syscall_mask {
                set = set.with_syscall();
                record_member(format_args!("syscall"));
            }
        }
        set
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firmware_board::FirmwareBoardError;
    use crate::firmware_board::vcpu_quantum::{
        fixture::{
            CODE_0, CODE_1, FLAG, IDT_AT, STACK_0, STACK_1, TABLES_0, TABLES_1, board,
            board_with_pci, install, long_state, patch, system, tables,
        },
        run_vcpu_set_quantum_shared,
    };
    use crate::parallel_run::{ParallelConfig, ParallelFinish, QuantumCall, run_threads};
    use crate::smp_scheduler::{Executed, RunFailure};
    use crate::{PciEcam, Type0Config};
    use od_isa::cpuid::CpuidProfile;
    use od_isa::real_mode_exec::EFLAGS_IF;
    use od_isa::{CpuActivity, Register};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[test]
    fn cell_write_back_preserves_a_pending_tsc_write_for_parallel_commit() {
        let mut board = board(1);
        let cells = LinuxVcpuCells::from_vcpu(board.vcpu(0).unwrap());
        cells.tsc_write.set(Some(0x1234_5678));

        cells.write_back(board.vcpu_mut(0).unwrap());

        assert_eq!(board.vcpu(0).unwrap().pending_tsc_write, Some(0x1234_5678));
    }

    #[test]
    fn persistent_cells_reload_only_when_the_vcpu_changed() {
        let mut board = board(1);
        let vcpu = board.vcpu_mut(0).unwrap();
        let cells = LinuxVcpuCells::from_vcpu(vcpu);
        assert!(cells.matches_vcpu(vcpu));

        vcpu.guest_star = 0x0023_0010_0000_0000;
        vcpu.guest_fp.sse.xmm[7] = [0x5a; 16];
        assert!(!cells.matches_vcpu(vcpu));

        cells.sync_from_vcpu(vcpu);
        assert!(cells.matches_vcpu(vcpu));
        assert_eq!(cells.star.get(), 0x0023_0010_0000_0000);
        assert_eq!(cells.fp.borrow().sse.xmm[7], [0x5a; 16]);
    }

    #[test]
    fn persistent_cells_reload_the_boot_processor_flag_too() {
        let mut board = board(2);
        let cells = LinuxVcpuCells::from_vcpu(board.vcpu(0).unwrap());
        let ap = board.vcpu(1).unwrap();
        assert!(!cells.matches_vcpu(ap));
        cells.sync_from_vcpu(ap);
        assert!(cells.matches_vcpu(ap));
        assert!(!cells.is_bsp.get());
    }

    fn run_profile_quantum(
        profile: &LinuxCpl0Profile,
        call: QuantumCall<'_, '_>,
        pci_config: &Cell<u32>,
    ) -> Result<Executed, RunFailure<FirmwareBoardError>> {
        let cells = LinuxVcpuCells::from_vcpu(call.vcpu);
        let set = profile.bind(&cells, pci_config, |_| {});
        let outcome = run_vcpu_set_quantum_shared(
            call.env,
            call.vcpu,
            call.cpu,
            call.lapic,
            call.source,
            Some(call.gate),
            call.budget,
            call.stop,
            &set,
            call.consecutive_faults,
            call.machine_stop,
            call.nvme_pending,
        );
        cells.commit(call.vcpu);
        outcome
    }

    /// ISSUE-836: the Windows MSR file either stops on an unknown MSR (decision M1, ADR-0013) or,
    /// when the member clears the stop, delivers the architectural `#GP(0)` that the guest's
    /// handler takes.
    #[test]
    fn the_windows_msr_file_stops_or_delivers_the_gp_by_member() {
        const EFER: u64 = 0xD00;
        const GP_HANDLER: u64 = CODE_0 + 0x100;
        // mov ecx, 0x1234 (an MSR outside the Windows file); rdmsr; hlt
        let program = [0xB9, 0x34, 0x12, 0x00, 0x00, 0x0F, 0x32, 0xF4];
        // #GP handler: drop the error code, skip the two bytes of RDMSR, return.
        let handler = [
            0x48, 0x83, 0xC4, 0x08, // add rsp, 8
            0x48, 0x83, 0x04, 0x24, 0x02, // add qword ptr [rsp], 2
            0x48, 0xCF, // iretq
            0xF4, // hlt
        ];
        for (unknown_as_stop, expect_halt) in [(true, false), (false, true)] {
            let mut board = board(1);
            system(&mut board, false);
            let cr3 = tables(&mut board, TABLES_0, 0x60_0000, 0);
            patch(&mut board, CODE_0, &program);
            patch(&mut board, GP_HANDLER, &handler);
            let mut gate = [0u8; 16];
            gate[0..2].copy_from_slice(&(GP_HANDLER as u16).to_le_bytes());
            gate[2..4].copy_from_slice(&0x08u16.to_le_bytes());
            gate[5] = 0x8E; // present, DPL 0, 64-bit interrupt gate
            gate[6..8].copy_from_slice(&((GP_HANDLER >> 16) as u16).to_le_bytes());
            patch(&mut board, IDT_AT + 13 * 16, &gate);
            install(
                &mut board,
                BOOT_VCPU_INDEX,
                long_state(CODE_0, STACK_0, cr3, true),
                EFER,
            );
            let cells = LinuxVcpuCells::from_vcpu(board.vcpu(BOOT_VCPU_INDEX).unwrap());
            let profile = LinuxCpl0Profile::new(
                LinuxCpl0SetMembers {
                    msr_windows: true,
                    msr_windows_unknown_as_stop: unknown_as_stop,
                    msr_apic_base: true,
                    halt: true,
                    ..LinuxCpl0SetMembers::linux_default()
                },
                false,
                EFER,
            );
            let pci = Cell::new(0);
            let set = profile.bind(&cells, &pci, |_| {});
            let result = board.run_vcpu_set_quantum(BOOT_VCPU_INDEX, 10, &mut || false, &set);
            cells.commit(board.vcpu_mut(BOOT_VCPU_INDEX).unwrap());
            if expect_halt {
                assert!(result.is_ok(), "the #GP handler returns to HLT: {result:?}");
                assert_eq!(
                    board.vcpu(BOOT_VCPU_INDEX).unwrap().state.activity,
                    Some(CpuActivity::Halted)
                );
            } else {
                let (_, error) = result
                    .expect_err("the unknown MSR stops the run")
                    .into_parts();
                assert!(
                    format!("{error:?}").contains("Unsupported"),
                    "the stop of the MSR, not a delivered fault: {error:?}"
                );
            }
        }
    }

    #[test]
    fn linux_profile_reports_and_accepts_each_vcpus_own_apic_base() {
        const EFER: u64 = 0xD00;
        let mut board = board(2);
        let code = [0xB9, 0x1B, 0, 0, 0, 0x0F, 0x32, 0x0F, 0x30, 0xF4];
        for (cpu, code_address, stack, page_tables, phys) in [
            (BOOT_VCPU_INDEX, CODE_0, STACK_0, TABLES_0, 0x60_0000),
            (1, CODE_1, STACK_1, TABLES_1, 0x80_0000),
        ] {
            let cr3 = tables(&mut board, page_tables, phys, 0);
            patch(&mut board, code_address, &code);
            install(
                &mut board,
                cpu,
                long_state(code_address, stack, cr3, false),
                EFER,
            );
        }
        let profile = LinuxCpl0Profile::new(
            LinuxCpl0SetMembers {
                cpuid: false,
                cpuid_profile: CpuidProfile::X8664V1Stage4AApic,
                msr_apic_base: true,
                halt: true,
                pci_config: false,
                ..LinuxCpl0SetMembers::linux_default()
            },
            false,
            EFER,
        );
        let quantum =
            |call: QuantumCall<'_, '_>| run_profile_quantum(&profile, call, &Cell::new(0));
        let (report, ()) =
            run_threads(&mut board, ParallelConfig::default(), &quantum, |control| {
                assert!(control.wait_finished(Duration::from_secs(5)));
            })
            .unwrap();
        assert_eq!(report.finished, ParallelFinish::AllIdle);
        for (cpu, expected) in [(BOOT_VCPU_INDEX, 0xFEE0_0900), (1, 0xFEE0_0800)] {
            assert_eq!(report.cpus[cpu].retired, 4);
            let state = &board.vcpu(cpu).unwrap().state;
            assert_eq!(state.gpr[Register::Rax as usize], expected, "vCPU {cpu}");
            assert_eq!(state.gpr[Register::Rdx as usize], 0);
        }
    }

    #[test]
    fn threaded_linux_profile_shares_pci_config_address_and_data() {
        const EFER: u64 = 0xD00;
        let mut pci = PciEcam::new();
        pci.add_function(
            0,
            3,
            0,
            Box::new(Type0Config::new(0xD1A6, 1, 1, 0xFF_0000, Some(4096)).unwrap()),
        )
        .unwrap();
        let mut board = board_with_pci(2, pci);
        let bsp = [
            0xBA, 0xF8, 0x0C, 0, 0, // mov edx, CONFIG_ADDRESS
            0xB8, 0x03, 0x18, 0, 0x80, // mov eax, enabled bus 0/slot 3, with reserved bits
            0xEF, // out dx, eax
            0xB8, 1, 0, 0, 0, // mov eax, 1
            0x89, 0x07, // mov [rdi], eax: release the AP
            0xF4, // hlt
        ];
        let ap = [
            0x8B, 0x07, // mov eax, [rdi]
            0x85, 0xC0, // test eax, eax
            0x74, 0xFA, // jz back to the flag load
            0xBA, 0xF8, 0x0C, 0, 0,    // mov edx, CONFIG_ADDRESS
            0xED, // in eax, dx
            0x89, 0xC3, // mov ebx, eax
            0xBA, 0xFC, 0x0C, 0, 0,    // mov edx, CONFIG_DATA
            0xED, // in eax, dx
            0xF4, // hlt
        ];
        for (cpu, code, entry, stack, page_tables, phys) in [
            (
                BOOT_VCPU_INDEX,
                bsp.as_slice(),
                CODE_0,
                STACK_0,
                TABLES_0,
                0x60_0000,
            ),
            (1, ap.as_slice(), CODE_1, STACK_1, TABLES_1, 0x80_0000),
        ] {
            let cr3 = tables(&mut board, page_tables, phys, 0);
            patch(&mut board, entry, code);
            let mut state = long_state(entry, stack, cr3, false);
            state.gpr[Register::Rdi as usize] = FLAG;
            install(&mut board, cpu, state, EFER);
        }
        let profile = LinuxCpl0Profile::new(
            LinuxCpl0SetMembers {
                halt: true,
                pci_config: true,
                ..LinuxCpl0SetMembers::linux_default()
            },
            false,
            EFER,
        );
        let legacy_latch_written = AtomicBool::new(false);
        let quantum = |call: QuantumCall<'_, '_>| {
            let sentinel = 0x8000_0000 | ((call.cpu as u32 + 1) << 11);
            let pci_config = Cell::new(sentinel);
            let result = run_profile_quantum(&profile, call, &pci_config);
            if pci_config.get() != sentinel {
                legacy_latch_written.store(true, Ordering::Relaxed);
            }
            result
        };
        let (report, ()) =
            run_threads(&mut board, ParallelConfig::default(), &quantum, |control| {
                assert!(control.wait_finished(Duration::from_secs(5)));
            })
            .unwrap();
        assert_eq!(report.finished, ParallelFinish::AllIdle);
        assert_eq!(report.cpus[BOOT_VCPU_INDEX].retired, 6);
        let ap = &board.vcpu(1).unwrap().state;
        assert_eq!(ap.gpr[Register::Rbx as usize], 0x8000_1800);
        assert_eq!(ap.gpr[Register::Rax as usize], 0x0001_D1A6);
        assert!(!legacy_latch_written.load(Ordering::Relaxed));
    }

    #[test]
    fn windows_cpl0_set_runs_popfq_in_the_sti_shadow() {
        const EFER: u64 = 0xD00;
        let mut board = board(1);
        let cr3 = tables(&mut board, TABLES_0, 0x60_0000, 0);
        let code = [0xFB, 0x9D, 0x90]; // sti; popfq; nop
        patch(&mut board, CODE_0, &code);
        patch(&mut board, STACK_0, &0x246u64.to_le_bytes());
        let mut state = long_state(CODE_0, STACK_0, cr3, true);
        state.rflags &= !u64::from(EFLAGS_IF);
        install(&mut board, BOOT_VCPU_INDEX, state, EFER);
        let profile = LinuxCpl0Profile::new(
            crate::linux_direct::UnifiedGuest::Windows.cpl0_set_members(),
            true,
            EFER,
        );
        let pci = Cell::new(0);
        let run = |board: &mut crate::LoadedFirmwareBoard, budget| {
            let cells = LinuxVcpuCells::from_vcpu(board.vcpu(BOOT_VCPU_INDEX).unwrap());
            let set = profile.bind(&cells, &pci, |_| {});
            let result = board.run_vcpu_set_quantum(BOOT_VCPU_INDEX, budget, &mut || false, &set);
            cells.commit(board.vcpu_mut(BOOT_VCPU_INDEX).unwrap());
            result
        };
        // STI retires in the first quantum and carries the Blocking shadow; the next quantum
        // runs POPFQ in the shadow (the bootmgfw sequence of ISSUE-796) and clears it.
        let first = run(&mut board, 1).unwrap();
        assert_eq!(first.retired, 1);
        let vcpu = board.vcpu(BOOT_VCPU_INDEX).unwrap();
        assert_eq!(
            vcpu.state.rflags & u64::from(EFLAGS_IF),
            u64::from(EFLAGS_IF)
        );
        assert_eq!(vcpu.state.sti_shadow, Some(od_isa::StiShadow::Blocking));
        let second = run(&mut board, 2).unwrap();
        assert_eq!(second.retired, 2);
        let vcpu = board.vcpu(BOOT_VCPU_INDEX).unwrap();
        assert_eq!(vcpu.state.rflags, 0x246);
        assert_eq!(vcpu.state.sti_shadow, Some(od_isa::StiShadow::Clear));
        assert_eq!(vcpu.state.rip, CODE_0 + 3);
        assert_eq!(vcpu.state.gpr[Register::Rsp as usize], STACK_0 + 8);
    }

    #[test]
    fn linux_profile_commits_the_ap_msr_and_fp_state_before_a_worker_error() {
        const AP: usize = 1;
        const EFER: u64 = 0xD00;
        const BSP_STAR: u64 = 0x0043_0030_0000_0000;
        const AP_STAR: u64 = 0x0023_0010_0000_0000;
        let mut board = board(2);
        let cr3 = tables(&mut board, TABLES_1, 0x80_0000, 0);
        let code = [
            0xB9, 0x81, 0x00, 0x00, 0xC0, // mov ecx, IA32_STAR
            0xB8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0
            0xBA, 0x10, 0x00, 0x23, 0x00, // mov edx, high half of AP_STAR
            0x0F, 0x30, // wrmsr
            0xDB, 0xE3, // fninit
            0xF1, // outside the admitted profile
        ];
        patch(&mut board, CODE_1, &code);
        install(
            &mut board,
            AP,
            long_state(CODE_1, STACK_1, cr3, false),
            EFER,
        );

        let bsp = board.vcpu_mut(BOOT_VCPU_INDEX).unwrap();
        bsp.state.activity = Some(CpuActivity::Halted);
        bsp.state.rflags &= !u64::from(EFLAGS_IF);
        bsp.guest_star = BSP_STAR;
        bsp.guest_fp.x87.control_word = 0x027F;
        let bsp_fp = bsp.guest_fp.clone();
        let ap = board.vcpu_mut(AP).unwrap();
        ap.guest_fp.x87.control_word = 0x007F;
        ap.guest_fp.sse.xmm[15] = [0xEE; 16];

        let members = LinuxCpl0SetMembers {
            cpuid_profile: CpuidProfile::X8664V1Stage4A,
            msr_star: true,
            fp_state: true,
            pci_config: false,
            ..LinuxCpl0SetMembers::linux_default()
        };
        let profile = LinuxCpl0Profile::new(members, false, EFER);
        let quantum = |call: QuantumCall<'_, '_>| {
            assert_eq!(call.cpu, AP);
            run_profile_quantum(&profile, call, &Cell::new(0))
        };
        let config = ParallelConfig {
            quantum: 64,
            budget: 64,
            ..ParallelConfig::default()
        };
        let (report, ()) = run_threads(&mut board, config, &quantum, |control| {
            assert!(control.wait_finished(Duration::from_secs(5)));
        })
        .unwrap();

        assert!(
            matches!(
                report.finished,
                ParallelFinish::Error {
                    cpu: AP,
                    error: FirmwareBoardError::VcpuQuantum { .. },
                }
            ),
            "{report:?}"
        );
        assert_eq!(report.threads_exited, 2);
        assert_eq!(report.cpus[BOOT_VCPU_INDEX].retired, 0);
        assert_eq!(report.cpus[AP].retired, 5);
        let ap = board.vcpu(AP).unwrap();
        assert_eq!(ap.state.rip, CODE_1 + code.len() as u64 - 1);
        assert_eq!(ap.guest_star, AP_STAR);
        assert_eq!(ap.guest_fp.x87.control_word, 0x037F);
        assert_eq!(ap.guest_fp.sse.xmm[15], [0xEE; 16]);
        let bsp = board.vcpu(BOOT_VCPU_INDEX).unwrap();
        assert_eq!(bsp.guest_star, BSP_STAR);
        assert_eq!(bsp.guest_fp, bsp_fp);
    }
}
