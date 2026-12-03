//! Non-default host-only diagnostic fixture for the S8-20 traversal comparison.
use super::*;
use crate::GuestPhysicalAddress;
use crate::firmware_board::vcpu_quantum::{fixture::*, run_vcpu_set_quantum_shared};
const WAIT: Duration = Duration::from_secs(60);
fn fixture_quantum(call: QuantumCall<'_, '_>) -> Result<Executed, RunFailure<FirmwareBoardError>> {
    with_set(|set| {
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
}
// Each run creates its own board; only run_threads is timed, not setup or validation.
pub fn two_nvme_trial(
    scalar: bool,
    commands: u32,
    backends: [Box<dyn crate::NvmeBackend + Send>; 2],
    writes: [bool; 2],
) -> std::time::Duration {
    use crate::{AccessWidth, NvmeConfig, PCI_ECAM_DESCRIPTOR};
    let first = NvmeConfig::default();
    let mut second = first.clone();
    second.serial[0] = b'X';
    second.subsystem_uuid[0] ^= 1;
    second.namespace_uuid[0] ^= 1;
    let mut board = crate::firmware_board::test_parallel_two_nvme_board([first, second]).unwrap();
    let cr3 = tables(&mut board, TABLES_0, 0x20_0000, 0);
    patch(&mut board, cr3 + 0x2000 + 8, &0x20_0083u64.to_le_bytes());
    const PT_NVME: u64 = TABLES_0 + 0x5000;
    assert!((8..=4096).contains(&commands) && commands % 4 == 0);
    for page in 2..=32u64 {
        patch(
            &mut board,
            cr3 + 0x2000 + page * 8,
            &((page << 21) | 0x83).to_le_bytes(),
        );
    }
    let mut expected = Vec::new();
    for (i, (slot, backend)) in [4u64, 8].into_iter().zip(backends).enumerate() {
        let cfg = PCI_ECAM_DESCRIPTOR.base + (slot << 15);
        let phys = GuestPhysicalAddress::new;
        let low = board
            .bus_mut()
            .read_physical(phys(cfg + 0x10), AccessWidth::Dword)
            .unwrap();
        let high = board
            .bus_mut()
            .read_physical(phys(cfg + 0x14), AccessWidth::Dword)
            .unwrap();
        let bar = (high << 32) | (low & !0xf);
        patch(
            &mut board,
            TABLES_0 + 0x3000 + ((bar >> 21) & 0x1ff) * 8,
            &(PT_NVME | 0x63).to_le_bytes(),
        );
        patch(
            &mut board,
            PT_NVME + (((bar + 0x1000) >> 12) & 0x1ff) * 8,
            &((bar + 0x1000) | 0x73).to_le_bytes(),
        );
        let asq = 0x30_0000 + i as u64 * 0x1_0000;
        let acq = asq + 0x1000;
        let io_sq = asq + 0x2000;
        let io_cq = asq + 0x3000;
        let data = 0x80_0000 + i as u64 * 0x100_0000;
        let completions = 0x400_0000 + i as u64 * 0x1_0000;
        let sector: Vec<u8> = (0..commands as usize * 4096)
            .map(|n| {
                let offset = n % 4096;
                if offset < 4 {
                    (((n / 4096) as u32 >> (offset * 8)) as u8) ^ (i as u8 * 71)
                } else {
                    ((n * 17 + (n / 4096) * 31 + i * 71) & 255) as u8
                }
            })
            .collect();
        if writes[i] {
            board.nvme_at(i).unwrap().attach_backend(backend).unwrap();
        } else {
            board
                .nvme_at(i)
                .unwrap()
                .attach_backend_read_only(backend)
                .unwrap();
        }
        if writes[i] {
            patch(&mut board, data, &sector);
        }
        expected.push(sector);
        for (addr, width, value) in [
            (cfg + 4, AccessWidth::Word, 6),
            (bar + 0x24, AccessWidth::Dword, 0x000f_000f),
            (bar + 0x28, AccessWidth::Qword, asq),
            (bar + 0x30, AccessWidth::Qword, acq),
            (bar + 0x14, AccessWidth::Dword, 0x0046_0001),
        ] {
            board
                .bus_mut()
                .write_physical(phys(addr), width, value, |_| {})
                .unwrap();
        }
        for (at, opcode, cid, nsid, prp, cdw10, cdw11) in [
            (asq, 0x05, 0x20u16, 0u32, io_cq, 0x0003_0001u32, 1u32),
            (asq + 64, 0x01, 0x30, 0, io_sq, 0x0003_0001, 0x0001_0001),
        ] {
            let mut command = [0u8; 64];
            command[0] = opcode;
            command[2..4].copy_from_slice(&cid.to_le_bytes());
            command[4..8].copy_from_slice(&nsid.to_le_bytes());
            command[24..32].copy_from_slice(&prp.to_le_bytes());
            command[40..44].copy_from_slice(&cdw10.to_le_bytes());
            command[44..48].copy_from_slice(&cdw11.to_le_bytes());
            patch(&mut board, at, &command);
        }
        for slot in 0..4u64 {
            let mut command = [0u8; 64];
            command[0] = if writes[i] { 1 } else { 2 };
            command[2..4].copy_from_slice(&(0x40u16 + slot as u16).to_le_bytes());
            command[4..8].copy_from_slice(&1u32.to_le_bytes());
            command[24..32].copy_from_slice(&(data + slot * 4096).to_le_bytes());
            command[40..44].copy_from_slice(&(slot as u32 * 8).to_le_bytes());
            command[48..52].copy_from_slice(&7u32.to_le_bytes());
            patch(&mut board, io_sq + slot * 64, &command);
        }
        let mut code = [mov_eax(2), mov_ebx((bar + 0x1000) as u32), vec![0x89, 0x03]].concat();
        for command in 0..commands {
            let next = (command + 1) % 4;
            let slot = u64::from(command % 4);
            {
                for (address, value) in [
                    (
                        io_sq + slot * 64,
                        ((0x40 + command) << 16) | if writes[i] { 1 } else { 2 },
                    ),
                    (
                        io_sq + slot * 64 + 24,
                        (data + u64::from(command) * 4096) as u32,
                    ),
                    (io_sq + slot * 64 + 40, command * 8),
                ] {
                    code.extend(
                        [mov_eax(value), mov_ebx(address as u32), vec![0x89, 0x03]].concat(),
                    );
                }
            }
            code.extend(
                [
                    mov_eax(next),
                    mov_ebx((bar + 0x1008) as u32),
                    vec![0x89, 0x03],
                    mov_ebx((io_cq + slot * 16 + 8) as u32),
                    vec![0x8b, 0x03],
                    mov_ebx((completions + u64::from(command) * 8) as u32),
                    vec![0x89, 0x03],
                    mov_ebx((io_cq + slot * 16 + 12) as u32),
                    vec![0x8b, 0x03],
                    mov_ebx((completions + 4 + u64::from(command) * 8) as u32),
                    vec![0x89, 0x03],
                    mov_eax(next),
                    mov_ebx((bar + 0x100c) as u32),
                    vec![0x89, 0x03],
                ]
                .concat(),
            );
        }
        code.push(0xf4);
        let (code_at, stack) = if i == 0 {
            (0x40_0000, STACK_0)
        } else {
            (0x60_0000, STACK_1)
        };
        assert!(code.len() < 0x20_0000);
        patch(&mut board, code_at, &code);
        let state = long_state(code_at, stack, cr3, false);
        install(&mut board, i, state, 0xd01);
    }
    let started = Instant::now();
    let (report, ()) = run_threads_rooted(
        &mut board,
        ParallelConfig {
            quantum: 64,
            budget: u64::from(commands) * 80 + 4096,
            split_timeout: Duration::from_secs(20),
            ..ParallelConfig::default()
        },
        &fixture_quantum,
        None,
        ThreadRunOptions {
            source_free: true,
            windows: false,
            nmi_paging: NmiPaging::Board,
            discard_startup_port_ticks: true,
            fetch_cache: false,
            frame_observer: None,
            nvme_scalar: scalar,
        },
        |control| assert!(control.wait_finished(WAIT)),
    )
    .unwrap();
    let elapsed = started.elapsed();
    assert_eq!(report.threads_started, 2);
    assert_eq!(report.threads_exited, 2);
    assert_eq!(report.finished, ParallelFinish::AllIdle);
    for (i, sector) in expected.iter().enumerate() {
        let asq = 0x30_0000 + i as u64 * 0x1_0000;
        assert_eq!(dword(&mut board, asq + 0x1000 + 16 + 12), 0x0001_0030);
        for command in 0..u64::from(commands) {
            let completion = 0x400_0000 + i as u64 * 0x1_0000 + command * 8;
            assert_eq!(
                dword(&mut board, completion),
                0x0001_0000 | ((command as u32 + 1) % 4)
            );
            assert_eq!(
                dword(&mut board, completion + 4),
                (if (command / 4) % 2 == 0 {
                    0x0001_0000
                } else {
                    0
                }) | (0x40 + command as u32)
            );
            let offset = command as usize * 4096;
            assert_eq!(
                read(
                    &mut board,
                    0x80_0000 + i as u64 * 0x100_0000 + command * 4096,
                    4096
                ),
                sector[offset..offset + 4096]
            );
        }
    }
    elapsed
}
