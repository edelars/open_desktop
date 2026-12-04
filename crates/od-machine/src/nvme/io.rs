//! I/O command set of the minimal NVMe controller (S7-16, slice B): `Read`,
//! `Write` and `Flush` over the attached [`NvmeBackend`].
//!
//! See `docs/specs/NVME_DEVICE.md` for the hardware profile and the status
//! values and boundaries verified against the NVMe specifications.

use super::admin::NAMESPACE_ID;
use super::backend::SECTOR_BYTES;
use super::controller::NvmeState;
use super::queues::{
    Command, Completion, GuestDma, Outcome, PAGE_BYTES, Status, read_from_host_into, write_to_host,
};

thread_local! {
    /// The data of the command being executed: kept between commands, so a command neither
    /// allocates nor clears a buffer of its own. It holds no state: each command sets the
    /// length it needs and overwrites every byte before reading one.
    static TRANSFER: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Runs `body` with the transfer buffer set to `len` bytes of unspecified content.
fn with_transfer<R>(len: usize, body: impl FnOnce(&mut Vec<u8>) -> R) -> R {
    TRANSFER.with(|cell| match cell.try_borrow_mut() {
        Ok(mut data) => {
            if data.len() != len {
                data.resize(len, 0);
            }
            let result = body(&mut data);
            // A rare large transfer does not pin its megabyte for the life of the thread.
            if data.capacity() > KEPT_TRANSFER_BYTES {
                *data = Vec::new();
            }
            result
        }
        // Not reachable (a command does not start another one); a fresh buffer is correct.
        Err(_) => body(&mut vec![0u8; len]),
    })
}

/// The largest capacity [`with_transfer`] keeps between commands.
const KEPT_TRANSFER_BYTES: usize = 256 * 1024;

pub(super) const OPC_FLUSH: u8 = 0x00;
pub(super) const OPC_WRITE: u8 = 0x01;
pub(super) const OPC_READ: u8 = 0x02;

const NLB_MASK: u32 = 0xFFFF;
const LR_FUA_MASK: u32 = (1 << 31) | (1 << 30);
const WRITE_DTYPE_MASK: u32 = 0xF << 20;
const WRITE_DSPEC_MASK: u32 = 0xFFFF << 16;
const DSM_MASK: u32 = 0xFF;

/// Counters behind the SMART / Health Information log; they survive a
/// controller reset like the error log.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct IoStats {
    pub(super) read_commands: u64,
    pub(super) write_commands: u64,
    pub(super) sectors_read: u64,
    pub(super) sectors_written: u64,
}

/// Executes one I/O command. Unknown opcodes (including the optional NVM
/// commands the controller does not declare in `ONCS`) complete with
/// `Invalid Command Opcode`; every failure is a status, never a panic.
pub(super) fn execute(state: &mut NvmeState, command: &Command, dma: &mut dyn GuestDma) -> Outcome {
    let result = match command.opcode {
        OPC_FLUSH => flush(state, command),
        OPC_WRITE => write(state, command, dma),
        OPC_READ => read(state, command, dma),
        _ => Err(Status::INVALID_OPCODE),
    };
    Outcome::Done(result.unwrap_or_else(Completion::error))
}

/// Checks common to the three commands: no fused operation, no SGL, NSID 1,
/// backend attached (otherwise `Namespace Not Ready`).
fn check_common(state: &NvmeState, command: &Command) -> Result<(), Status> {
    if let Some(status) = command.unsupported_format() {
        return Err(status);
    }
    if command.nsid != NAMESPACE_ID {
        return Err(Status::INVALID_NAMESPACE.at_field(1, 0));
    }
    if state.backend.is_none() {
        return Err(Status::NAMESPACE_NOT_READY);
    }
    Ok(())
}

/// A validated Read/Write range: first sector and number of sectors.
struct Transfer {
    lba: u64,
    sectors: u64,
}

impl Transfer {
    fn bytes(&self) -> usize {
        (self.sectors as usize) * SECTOR_BYTES
    }
}

/// Decodes and validates `SLBA`/`NLB` of `Read` and `Write`.
fn check_transfer(state: &NvmeState, command: &Command) -> Result<Transfer, Status> {
    check_common(state, command)?;
    // FUA uses the same write-through and uncached read contract as plain I/O.
    // There is no extra retry or recovery path. DSM attributes are hints.
    // No Write directive is enabled, so its DTYPE and DSPEC are ignored.
    let common_control = NLB_MASK | LR_FUA_MASK;
    let (cdw12_mask, cdw13_mask, max_access_frequency) = if command.opcode == OPC_WRITE {
        (
            common_control | WRITE_DTYPE_MASK,
            DSM_MASK | WRITE_DSPEC_MASK,
            6,
        )
    } else {
        (common_control, DSM_MASK, 8)
    };
    let invalid_control = command.cdw12 & !cdw12_mask;
    if invalid_control != 0 {
        let first_bit = invalid_control.trailing_zeros() as u8;
        let field_bit = match first_bit {
            16..=19 => 16, // CETYPE
            20..=23 => 20, // reserved in Read
            26..=29 => 26, // PRINFO
            _ => first_bit,
        };
        return Err(Status::INVALID_FIELD.at_field(12, field_bit));
    }
    if command.cdw13 & !cdw13_mask != 0 {
        return Err(Status::INVALID_FIELD.at_field(13, 8));
    }
    if command.cdw13 & 0xF > max_access_frequency {
        return Err(Status::INVALID_FIELD.at_field(13, 0)); // DSM.AF
    }
    let sectors = u64::from(command.cdw12 & NLB_MASK) + 1;
    // The largest transfer of one command: 2^MDTS pages of 4 KiB.
    if sectors > (PAGE_BYTES << state.config.mdts) / SECTOR_BYTES as u64 {
        return Err(Status::INVALID_FIELD.at_field(12, 0)); // NLB
    }
    let lba = command.start_lba();
    let in_range = lba
        .checked_add(sectors)
        .is_some_and(|end| end <= state.config.namespace_sectors);
    if !in_range {
        let dword = if lba >= state.config.namespace_sectors {
            10 // SLBA itself is outside the namespace.
        } else {
            12 // SLBA is valid, but NLB extends the range past the end.
        };
        return Err(Status::LBA_OUT_OF_RANGE.at_field(dword, 0));
    }
    Ok(Transfer { lba, sectors })
}

fn flush(state: &mut NvmeState, command: &Command) -> Result<Completion, Status> {
    check_common(state, command)?;
    if state.write_protected {
        // Nothing can be dirty on a protected namespace: success without touching the disk.
        return Ok(Completion::ok(0));
    }
    let backend = state.backend.as_mut().ok_or(Status::NAMESPACE_NOT_READY)?;
    backend.flush().map_err(|_| Status::INTERNAL_ERROR)?;
    Ok(Completion::ok(0))
}

fn read(
    state: &mut NvmeState,
    command: &Command,
    dma: &mut dyn GuestDma,
) -> Result<Completion, Status> {
    let transfer = check_transfer(state, command)?;
    let backend = state.backend.as_mut().ok_or(Status::NAMESPACE_NOT_READY)?;
    if state.write_cache_enabled && command.cdw12 & (1 << 30) != 0 {
        backend.flush().map_err(|_| Status::INTERNAL_ERROR)?;
    }
    with_transfer(transfer.bytes(), |data| {
        backend
            .read_sectors(transfer.lba, data)
            .map_err(|_| Status::INTERNAL_ERROR)?;
        write_to_host(dma, command.prp1, command.prp2, data)
    })?;
    state.io.read_commands += 1;
    state.io.sectors_read += transfer.sectors;
    Ok(Completion::ok(0))
}

fn write(
    state: &mut NvmeState,
    command: &Command,
    dma: &mut dyn GuestDma,
) -> Result<Completion, Status> {
    let transfer = check_transfer(state, command)?;
    // A write-protected namespace refuses the command before the payload is
    // fetched, so neither guest memory nor the disk is touched (NVME_DEVICE.md 14.6).
    if state.write_protected {
        return Err(Status::NAMESPACE_WRITE_PROTECTED);
    }
    // The whole payload is fetched before the backend is touched: a bad PRP
    // leaves the disk unchanged.
    // Without FUA a write may stay in the volatile write cache while it is
    // enabled; FUA writes go through.
    let cached = state.write_cache_enabled && command.cdw12 & (1 << 30) == 0;
    with_transfer(transfer.bytes(), |data| {
        read_from_host_into(dma, command.prp1, command.prp2, transfer.bytes(), data)?;
        let backend = state.backend.as_mut().ok_or(Status::NAMESPACE_NOT_READY)?;
        if cached {
            backend.write_sectors_cached(transfer.lba, data)
        } else {
            backend.write_sectors(transfer.lba, data)
        }
        .map_err(|_| Status::INTERNAL_ERROR)
    })?;
    state.io.write_commands += 1;
    state.io.sectors_written += transfer.sectors;
    Ok(Completion::ok(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept_capacity() -> usize {
        TRANSFER.with(|cell| cell.borrow().capacity())
    }

    /// Each command gets the length it asks for; a capacity above `KEPT_TRANSFER_BYTES` is given
    /// back after the command, a smaller one is kept; a nested use (no command starts another)
    /// would get a zeroed buffer of its own and leave the outer one alone.
    #[test]
    fn the_transfer_buffer_takes_each_length_and_gives_back_a_large_capacity() {
        with_transfer(16, |data| {
            assert_eq!(data.len(), 16);
            data.fill(0xAB);
        });
        with_transfer(4, |data| assert_eq!(data.len(), 4));
        with_transfer(KEPT_TRANSFER_BYTES, |data| {
            assert_eq!(data.len(), KEPT_TRANSFER_BYTES);
        });
        assert!(kept_capacity() >= KEPT_TRANSFER_BYTES, "kept");
        with_transfer(KEPT_TRANSFER_BYTES + 1, |data| {
            assert_eq!(data.len(), KEPT_TRANSFER_BYTES + 1);
        });
        assert_eq!(kept_capacity(), 0, "given back");
        with_transfer(8, |outer| {
            outer.fill(1);
            with_transfer(8, |inner| {
                assert_eq!(inner.as_slice(), &[0; 8]);
                inner.fill(2);
            });
            assert_eq!(outer.as_slice(), &[1; 8]);
        });
    }
}
