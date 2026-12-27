//! Experiment (branch `exp/turbo-jit`): the turbo loop. A JIT from guest x86-64 to host AArch64 for
//! the hot instructions of the unified boot loop, with an inline software TLB for RAM accesses,
//! guest arithmetic flags kept in the host NZCV register (C inverted: ARM "no borrow" sense),
//! PF/AF in two host registers, and a dispatcher that falls back to the general path of the set
//! loop for everything it does not translate. Not reviewed, not a product decision.
//!
//! Host register convention inside generated code:
//! - x1..x8, x30, x29, x28, x25: the pinned guest registers RAX..RDI, R8, R9, R10, R11
//!   (`jit::PIN`; with feature `turbo-frame-pointer` R9 is not pinned and x29 stays the frame
//!   pointer). The entry trampoline loads them from `LongModeState`, `exit_common` stores them
//!   back, and every call into Rust stores them before and loads them after the call; between
//!   those points their slots in `LongModeState` are stale.
//! - x19: `&mut LongModeState` (R12..R15, RIP, RFLAGS and the rest at fixed offsets)
//! - x20: remaining instruction budget of the run (signed)
//! - x21: `&mut TurboCtx` (the lookup table pointer is read from it at each use; its `nzcv` slot
//!   holds the guest flags across a helper call)
//! - x22: read TLB, x23: write TLB
//! - x24: definedness of the six arithmetic flags (`rflags_defined` bits)
//! - x26: the result whose low byte gives PF (PF = even parity)
//! - x27: bit 4 gives AF
//! - x16: the guest RIP of an exit for `exit_common` (`jit::EXIT_RIP`); otherwise, with x17,
//!   x13..x15 and x9..x12 (`T0`..`T2`, `ADDR`), template scratch
//! - NZCV: N = SF, Z = ZF, C = !CF, V = OF
//!
//! Boundaries of a run: generated code goes on from instruction to instruction and block to block
//! while the loop would do nothing at the boundaries between them (the interrupt source's saved
//! answer stands while no device is reached). It leaves at the loop's boundary after an access to
//! a device that is not quiet (the source may answer otherwise) and after an RDTSC without the
//! fast transition. An access to a device whose accesses are quiet (`BusDevice::quiet_accesses`,
//! NVRAM) changes nothing the loop looks at: the code goes on (`mmio_done_status`). An STI that
//! sets IF polls the boundary after it in `sti_helper`: with no vector the code goes on and the
//! shadow is settled once an instruction retired after the STI (`sti_shadow_settle`: at the end of
//! the run, in the helpers that poll); an RDTSC right after it leaves before itself (the loop runs
//! the instruction of the shadow). The boundary after the STI is the loop's with a vector at it,
//! with a vector held back at the start of the run (`ctx.masked`), with no answer of the source
//! kept in the hook, without a hook, and in a run that polls between segments. A quiet write
//! leaves at the loop's boundary too where the loop ends its quantum after every device write
//! (`stop_after_mmio` outside the parallel mode).

#![allow(dead_code)]
#![allow(clippy::all)]

mod jit;
mod pc_map;
mod profile;
#[cfg(test)]
mod revocation_tests;
#[cfg(test)]
mod tests;

use crate::page_walk::{Long64ProbeConfig, RamAccessOperation, TrackedAccessRequest};
use crate::{GuestLinearAddress, GuestPhysicalAddress, PhysicalMemory};
use od_isa::LongModeState;
use od_isa::memory::{AccessContext, AccessKind, PrivilegeLevel};
use od_jit::exec_arena::ExecutableArena;
use profile::{Refusal, SlowProfile, SlowReason};
use std::collections::HashMap as StdHashMap;
use std::collections::HashSet as StdHashSet;
use std::collections::VecDeque as StdVecDeque;
use std::sync::atomic::Ordering;

/// A multiply-rotate hasher for integer keys (the maps here are keyed by RIPs and pages).
#[derive(Default, Clone, Copy)]
pub(crate) struct FxHasher(u64);

impl std::hash::Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }
    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    #[inline]
    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

type Fx = std::hash::BuildHasherDefault<FxHasher>;
pub(crate) type HashMap<K, V> = StdHashMap<K, V, Fx>;
pub(crate) type HashSet<K> = StdHashSet<K, Fx>;

pub(crate) const TLB_BITS: u32 = 14;
pub(crate) const TLB_SIZE: usize = 1 << TLB_BITS;
pub(crate) const LOOKUP_BITS: u32 = 13;
pub(crate) const LOOKUP_SIZE: usize = 1 << LOOKUP_BITS;
const LOOKUP_WAYS: usize = 2;
const LOOKUP_ENTRIES: usize = LOOKUP_SIZE * LOOKUP_WAYS;
pub(crate) const MAX_BLOCK: usize = 64;

/// Exit reasons of generated code (x0 at `exit_common`).
pub(crate) const EXIT_BUDGET: u64 = 1;
pub(crate) const EXIT_LOOKUP: u64 = 2;
pub(crate) const EXIT_SLOW: u64 = 3;
pub(crate) const EXIT_RDTSC: u64 = 4;
/// A REP string instruction ran `REP_ITERATION_WORK_LIMIT` iterations and did not retire.
pub(crate) const EXIT_REP_PARTIAL: u64 = 6;
/// An RDTSC retired and its boundary belongs to the set loop (no fast transition, or an
/// interrupt to deliver there).
pub(crate) const EXIT_BOUNDARY: u64 = 7;
/// A scheduler kick stopped generated code at a lookup boundary.
pub(crate) const EXIT_KICK: u64 = 8;
/// REG-PIN stage 10: a byte port access retired through the set loop's port view and the
/// boundary after the instruction belongs to the loop (as after an access to a device that is not
/// quiet): the loop polls its stop conditions and the interrupt source there.
pub(crate) const EXIT_PORT_BOUNDARY: u64 = 9;
/// TURBO_GEEKBENCH T6/T7/T8: a privileged/system instruction retired through `privileged_helper`
/// and generated code left at the boundary after it: the loop applies the machine effects of
/// the instruction (CR3/control-change cache flushes, the SYSCALL/SYSRET journal) as after the
/// general step, then runs on from the committed state.
pub(crate) const EXIT_PRIVILEGED: u64 = 10;

/// Memory helper op bits.
pub(crate) const OP_WRITE: u64 = 0x10;
/// The locked walk of a read-modify-write: fill the TLBs, no data access (the instruction runs
/// again).
pub(crate) const OP_ATOMIC: u64 = 0x20;
/// S7-32: the TLB entry of a 16-byte access (the SSE templates): the walk of the general path
/// (accessed/dirty bits) and the fill, no data access (the check runs again). The size bits are 0.
pub(crate) const OP_FILL128: u64 = 0x40;
/// S7-32: a plain load or store whose operand may be a device register: an access the RAM path
/// refuses as not RAM goes to the set loop's MMIO dispatch, as the general step's would, and the
/// helper answers status 2 (done through a device: the template finishes the instruction and the
/// run ends at the boundary after it, where the loop asks the interrupt source again).
pub(crate) const OP_MMIO: u64 = 0x80;

const ARITH: u64 = od_isa::ARITHMETIC_FLAGS;
const CF: u64 = 1;
const PF: u64 = 1 << 2;
const AF: u64 = 1 << 4;
const ZF: u64 = 1 << 6;
const SF: u64 = 1 << 7;
const OF: u64 = 1 << 11;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct TlbEntry {
    /// Linear page number (address >> 12); `u64::MAX` when empty.
    pub tag: u64,
    /// host address = guest linear address + addend.
    pub addend: u64,
    /// The frame of the table that holds the leaf entry of this translation.
    pub leaf: u64,
    /// The guest physical frame of the page (`u64::MAX` when empty); bit 62 ([`SEEN`]) is the
    /// mark of a compaction of the leaf reverse index, set and cleared within it.
    pub frame: u64,
}

const EMPTY_TLB: TlbEntry = TlbEntry {
    tag: u64::MAX,
    addend: 0,
    leaf: u64::MAX,
    frame: u64::MAX,
};

/// Entries of the device translation cache (`mtlb`): the pages of the device registers a guest
/// touches at a time are few.
const MTLB_SIZE: usize = 64;
/// `addend` of an `mtlb` entry: a read walk of the page succeeded (accessed bits set).
const MTLB_READ: u64 = 1;
/// `addend` of an `mtlb` entry: a write walk of the page succeeded (the dirty bit set too).
const MTLB_WRITE: u64 = 2;

/// What the general path's adapter reads of the active translation context.
pub(crate) struct TlbView {
    pub rtlb: *const TlbEntry,
    pub wtlb: *const TlbEntry,
    /// The vCPU whose pending watch journal gates direct accesses through this view.
    pub engine_index: usize,
    /// The paging of the active context (the TLBs hold translations of it alone).
    pub paging: Option<Long64ProbeConfig>,
    /// The page privilege of the accesses that filled the TLBs of the active context: `Ring3`
    /// for the context of CPL3, `Ring0` otherwise (ADR-0023 decision 7, slice C5a).
    pub privilege: PrivilegeLevel,
}

/// The key of a translation context: the walker snapshot (CR0, CR3, CR4, EFER), RFLAGS.AC, the
/// CPL (ADR-0023 decision 7: "the key of the translation slot includes the CPL") and the code
/// mode. The rights of a cached translation are those of the accesses of its context: a context
/// of CPL3 holds only translations filled by user accesses, one of CPL0 only by supervisor ones,
/// so neither generated code nor `view_host` checks U/S or R/W on a hit. The code mode is part of
/// the key itself, so the lookup table of a context never holds code of another code mode (the
/// table is consulted before `code_for`; plan C5, contract 4.9).
#[derive(Clone, Copy, PartialEq, Eq)]
struct SlotKey {
    paging: Long64ProbeConfig,
    ac: bool,
    cpl: u8,
    mode: CodeMode,
}

/// One bitmap bit conservatively tracks all entries in a TLB block.
const BLOCK_ENTRIES: usize = 32;
const BITMAP_WORD_BITS: usize = u64::BITS as usize;
const BITMAP_WORD_ENTRIES: usize = BLOCK_ENTRIES * BITMAP_WORD_BITS;
const BITMAP_WORDS: usize = TLB_SIZE / BITMAP_WORD_ENTRIES;
const _: () = assert!(TLB_SIZE % BITMAP_WORD_ENTRIES == 0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TlbBitmap {
    words: [u64; BITMAP_WORDS],
}

impl TlbBitmap {
    const EMPTY: Self = Self {
        words: [0; BITMAP_WORDS],
    };

    fn bit(index: usize) -> (usize, u64) {
        let block = index / BLOCK_ENTRIES;
        (block / BITMAP_WORD_BITS, 1u64 << (block % BITMAP_WORD_BITS))
    }

    fn include(&mut self, index: usize) {
        let (word, mask) = Self::bit(index);
        self.words[word] |= mask;
    }

    #[cfg(test)]
    fn contains(&self, index: usize) -> bool {
        let (word, mask) = Self::bit(index);
        self.words[word] & mask != 0
    }

    /// Visit the ranges that may still hold translations. Point evictions leave bits
    /// set because the rest of the same block can still be live.
    fn for_each_range(&self, mut visit: impl FnMut(std::ops::Range<usize>)) {
        for (word_index, &word) in self.words.iter().enumerate() {
            if word == u64::MAX {
                let start = word_index * BITMAP_WORD_ENTRIES;
                visit(start..start + BITMAP_WORD_ENTRIES);
                continue;
            }
            let mut bits = word;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                let start = (word_index * BITMAP_WORD_BITS + bit) * BLOCK_ENTRIES;
                visit(start..start + BLOCK_ENTRIES);
                bits &= bits - 1;
            }
        }
    }

    fn clear(&mut self, entries: &mut [TlbEntry]) {
        self.for_each_range(|range| entries[range].fill(EMPTY_TLB));
        *self = Self::EMPTY;
    }
}

/// One cached translation context (TLBs and the lookup table of one [`SlotKey`]).
struct Slot {
    key: Option<SlotKey>,
    rtlb: Box<[TlbEntry]>,
    wtlb: Box<[TlbEntry]>,
    rtlb_bitmap: TlbBitmap,
    wtlb_bitmap: TlbBitmap,
    mtlb: Box<[TlbEntry]>,
    lookup: Box<[LookupEntry]>,
    lookup_page: Box<[LookupPage]>,
    lookup_leaf: Box<[u64]>,
    lookup_victim: Box<[u8]>,
    stamp: u64,
}

impl Slot {
    fn new() -> Self {
        Self {
            key: None,
            rtlb: vec![EMPTY_TLB; TLB_SIZE].into_boxed_slice(),
            wtlb: vec![EMPTY_TLB; TLB_SIZE].into_boxed_slice(),
            rtlb_bitmap: TlbBitmap::EMPTY,
            wtlb_bitmap: TlbBitmap::EMPTY,
            mtlb: vec![EMPTY_TLB; MTLB_SIZE].into_boxed_slice(),
            lookup: vec![EMPTY_LOOKUP; LOOKUP_ENTRIES].into_boxed_slice(),
            lookup_page: vec![LookupPage(0); LOOKUP_ENTRIES].into_boxed_slice(),
            lookup_leaf: vec![u64::MAX; LOOKUP_ENTRIES].into_boxed_slice(),
            lookup_victim: vec![0; LOOKUP_SIZE].into_boxed_slice(),
            stamp: 0,
        }
    }
    fn flush(&mut self) {
        self.rtlb_bitmap.clear(&mut self.rtlb);
        self.wtlb_bitmap.clear(&mut self.wtlb);
        self.mtlb.fill(EMPTY_TLB);
        self.lookup.fill(EMPTY_LOOKUP);
    }
    fn drop_leaf(&mut self, frame: u64) {
        for entry in self
            .rtlb
            .iter_mut()
            .chain(self.wtlb.iter_mut())
            .chain(self.mtlb.iter_mut())
        {
            if entry.leaf == frame {
                *entry = EMPTY_TLB;
            }
        }
        for (entry, leaf) in self.lookup.iter_mut().zip(self.lookup_leaf.iter()) {
            if *leaf == frame {
                *entry = EMPTY_LOOKUP;
            }
        }
    }
}

/// Possible write-TLB indices for one guest physical frame across all contexts.
/// Different linear pages with the same index need only one lookup per context.
#[derive(Clone, Copy, Default)]
struct WritePages {
    indices: [u16; WritePages::INLINE],
    /// Number of indices, or MANY when a scan is required.
    count: u8,
}

const _: () = assert!(TLB_SIZE <= 1 << 16);

impl WritePages {
    // Seven indices and the count fit in 16 bytes.
    const INLINE: usize = 7;
    const MANY: u8 = u8::MAX;

    fn note(&mut self, linear_page: u64) {
        if self.count == Self::MANY {
            return;
        }
        let index = ((linear_page as usize) & (TLB_SIZE - 1)) as u16;
        let count = usize::from(self.count);
        if self.indices[..count].contains(&index) {
            return;
        }
        if count == Self::INLINE {
            self.count = Self::MANY;
        } else {
            self.indices[count] = index;
            self.count += 1;
        }
    }
}

/// A slot can have been replaced since it was recorded. Revoke any alias of the
/// watched frame at this index, preserving mappings of other physical frames.
fn evict_write_frame(wtlb: &mut [TlbEntry], bitmap: &TlbBitmap, frame: u64, pages: &WritePages) {
    if pages.count == WritePages::MANY {
        bitmap.for_each_range(|range| {
            for entry in &mut wtlb[range] {
                if entry.frame == frame {
                    *entry = EMPTY_TLB;
                }
            }
        });
        return;
    }
    for &index in &pages.indices[..usize::from(pages.count)] {
        let entry = &mut wtlb[usize::from(index)];
        if entry.frame == frame {
            *entry = EMPTY_TLB;
        }
    }
}

/// An entry filled through a leaf table frame (the arrays never move).
#[derive(Clone, Copy)]
enum LeafRef {
    Tlb(*mut TlbEntry),
    // The array address identifies the context even after a slot swap.
    // It is only compared, never dereferenced. Resolve the index afresh
    // because the same way can be overwritten many times between scans.
    Lookup(usize, u16),
}

const _: () = assert!(LOOKUP_ENTRIES <= 1 << 16);

/// The shortest list of the leaf reverse index that is compacted.
const MIN_COMPACTION: usize = 256;

/// The mark of a reference seen once during a compaction (a high bit of a TLB entry's frame and
/// of a lookup entry's leaf; frames are far below it). Set and cleared within one compaction.
const SEEN: u64 = 1 << 62;

impl LeafRef {
    /// Keep only the first reference to each slot still owned by this leaf.
    fn mark_first(self, engine: &mut TurboEngine, frame: u64) -> bool {
        match self {
            // SAFETY: the engine owns these fixed TLB arrays for the life of the list.
            LeafRef::Tlb(entry) => unsafe {
                if (*entry).leaf != frame || (*entry).frame & SEEN != 0 {
                    return false;
                }
                (*entry).frame |= SEEN;
            },
            LeafRef::Lookup(array, index) => {
                let leaf = &mut engine.lookup_arrays(array).1[usize::from(index)];
                // A previously marked leaf no longer compares equal.
                if *leaf != frame {
                    return false;
                }
                *leaf |= SEEN;
            }
        }
        true
    }

    fn unmark(self, engine: &mut TurboEngine) {
        match self {
            // SAFETY: same fixed storage as in mark_first.
            LeafRef::Tlb(entry) => unsafe { (*entry).frame &= !SEEN },
            LeafRef::Lookup(array, index) => {
                let leaf = &mut engine.lookup_arrays(array).1[usize::from(index)];
                *leaf &= !SEEN;
            }
        }
    }
}

/// Cached translation contexts besides the active one.
const SLOTS: usize = 3;
/// At most one live frame per entry across the active and saved contexts.
/// Leave one more TLB of headroom so a full set cannot rebuild on every miss.
const WRITE_INDEX_LIMIT: usize = (SLOTS + 2) * TLB_SIZE;

/// The RIP of an empty lookup entry: non-canonical, so no guest RIP ever matches it (generated
/// code checks every RIP it takes from guest data for canonicity, and the general step never
/// leaves a non-canonical RIP).
const EMPTY_LOOKUP_RIP: u64 = 1 << 63;
const EMPTY_LOOKUP: LookupEntry = LookupEntry {
    rip: EMPTY_LOOKUP_RIP,
    code: 0,
};

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct LookupEntry {
    pub rip: u64,
    pub code: u64,
}

/// Host-only metadata. A physical page number has at most 52 bits, leaving
/// room for the instruction count subtracted by the block prologue. Stubs
/// and crossing entries use zero and always take the native path.
#[derive(Clone, Copy)]
struct LookupPage(u64);

impl LookupPage {
    fn new(page: u64, block_len: u8) -> Self {
        debug_assert!(page <= u64::MAX >> 12);
        Self((page << 8) | u64::from(block_len))
    }

    fn page(self) -> u64 {
        self.0 >> 8
    }

    fn block_len(self) -> u8 {
        self.0 as u8
    }
}

/// What generated code reads and writes through x21.
#[repr(C)]
pub(crate) struct TurboCtx {
    pub budget: i64,               // 0
    pub nzcv: u64,                 // 8
    pub pf: u64,                   // 16
    pub af: u64,                   // 24
    pub defined: u64,              // 32
    pub rtlb: *mut TlbEntry,       // 40
    pub wtlb: *mut TlbEntry,       // 48
    pub lookup: *mut LookupEntry,  // 56
    pub mem_helper: usize,         // 64
    pub env: *mut RunEnv<'static>, // 72
    pub status: u64,               // 80
    pub rep_helper: usize,         // 88
    /// The visible ES, CS, SS, DS, FS, GS selectors (bit 16: modelled), copied at the start of a run.
    pub selectors: [u32; 6], // 96
    pub rdtsc_helper: usize,       // 120
    /// The budget at the start of the current segment (after the last RDTSC transition).
    pub seg_start: i64,
    /// Instructions retired by the run in the segments before the current one.
    pub run_retired: u64,
    /// The interrupt source has a vector held back by IF = 0 (every boundary counts a refusal).
    pub masked: u64,
    pub div_helper: usize, // 152
    pub sti_helper: usize, // 160
    /// S7-32: the XMM registers of the FP member (`GuestFpState::sse.xmm`) when the SSE templates
    /// may run (the member is there and its #UD/#NM gate is open), 0 otherwise; set by each run.
    pub xmm: usize, // 168
    pub cmps_helper: usize, // 176
    /// S7-32: the operands of the last compare of a REPE CMPS (`cmps_helper`).
    pub cmp_a: u64, // 184
    pub cmp_b: u64,        // 192
    /// S7-32 J1c: the CR8 cell of the set (`Cpl0ProfileSet::cr8_tpr`, a `Cell<u8>`) when the set
    /// has the member, 0 otherwise; set by each run.
    pub cr8: usize, // 200
    pub cr8_helper: usize, // 208
    /// The current engine's journal bit, checked after INVLPG retires.
    pub watch_pending: usize, // 216
    /// Non-null during generated execution. Points to the scheduler byte or to NO_STOP.
    pub stop: usize, // 224
    /// Live MXCSR pointer, gated by the FP member and SSE control registers.
    pub mxcsr: usize, // 232
    /// As `mxcsr`, additionally gated by the CPUID SSE declaration required by LDMXCSR.
    pub mxcsr_sse: usize, // 240
    /// An STI of this run set IF and the one-instruction shadow and the run went on
    /// ([`sti_helper`]): `state.sti_shadow` is `Blocking` until [`sti_shadow_settle`] sees an
    /// instruction retired after it. Not read by generated code.
    pub sti_pending: u64,
    /// The instructions the run had retired when that STI retired (`run_retired` and the part of
    /// the segment, the STI included).
    pub sti_mark: u64,
    /// REG-PIN stage 4: 1 when the general step would read CR0 and CR4 here (`MOV r64, CR0/CR4`
    /// of generated code), 0 otherwise; set by each run with the two values below.
    pub control_reads: u64, // 264
    pub cr0_value: u64, // 272
    pub cr4_value: u64, // 280
    /// REG-PIN stage 5: REPE SCAS of generated code (`scas_helper`). Its last compare leaves its
    /// operands in `cmp_a` (the accumulator) and `cmp_b` (the element read), as `cmps_helper`.
    pub scas_helper: usize, // 288
    /// REG-PIN stage 6: PCMPISTRI of generated code (`pcmpistri_helper`), both operands in XMM.
    pub pcmpistri_helper: usize, // 296
    /// REG-PIN stage 7: the 16-byte access across a page boundary of an SSE template (`cross128`).
    pub cross128_helper: usize, // 304
    /// REG-PIN stage 9: PCMPISTRI with a 16-byte memory operand (`pcmpistri_memory_helper`).
    pub pcmpistri_memory_helper: usize, // 312
    /// REG-PIN stage 10: the byte port forms (`IN AL, DX`, `OUT DX, AL`, `IN AL, imm8`,
    /// `OUT imm8, AL`) through the set loop's port view ([`port_helper`]).
    pub port_helper: usize, // 320
    /// TURBO_GEEKBENCH T7: 1 when the run's state carries CR3/CR2 the general step would read
    /// (`MOV r64, CR3/CR2` of generated code), 0 otherwise; set by each run with the values.
    pub cr3_reads: u64, // 328
    pub cr3_value: u64, // 336
    pub cr2_reads: u64, // 344
    pub cr2_value: u64, // 352
    /// TURBO_SSE S5: PCMPISTRM/PCMPESTRI/PCMPESTRM of generated code (`pcmpstrx_helper`), both
    /// operands in XMM; `kind` selects the form (0/1/2), `rex_w` the explicit-length width.
    pub pcmpstrx_helper: usize, // 360
    /// TURBO_SSE S5: the same three forms with a 16-byte memory operand (`pcmpstrx_memory_helper`).
    pub pcmpstrx_memory_helper: usize, // 368
    /// TURBO_SSE S4: the x87 register file of the FP member (`GuestFpState::x87`) when the MMX
    /// templates may run (the member is there and the SSE gate is open), 0 otherwise; set by
    /// each run. MMX registers are its low quadwords (see `X87State::mmx_register`).
    pub x87: usize, // 376
    /// TURBO_SSE S4: MASKMOVDQU of generated code (`maskmov_helper`): the merged bytes stored
    /// at the implicit `[rdi]` operand.
    pub maskmov_helper: usize, // 384
    /// TURBO_AVX A6: the upper halves (`GuestFpState::sse.ymm_hi`) when the SSE gate
    /// is open, 0 otherwise; set by each run beside `xmm`.
    pub ymm_hi: usize, // 392
    /// TURBO_AVX A6: 1 when CR4.OSXSAVE is set in the run's state (the VEX templates'
    /// gate; without it the general step raises #UD and Turbo must exit before).
    pub osxsave: u64, // 400
    /// TURBO_AVX A5 completion: bit 2 (YMM) of the modelled XCR0, permissive
    /// (1) when XCR0 is unmodelled — mirrors the interpreter's 256-bit gate.
    pub xcr0_yumm: u64, // 408
    /// TURBO_AVX A5 completion: bit 1 (SSE) of the modelled XCR0, permissive
    /// (1) when unmodelled — every VEX template gates on it (the general step
    /// raises #UD for a modelled XCR0 without SSE).
    pub xcr0_sse: u64, // 416
    /// TURBO_GEEKBENCH T6/T7/T8: the privileged/system helper of generated code
    /// (`privileged_helper`): CR writes, SWAPGS, SYSCALL/SYSRET, FXSAVE/XSAVE and the
    /// descriptor-table family. A refusal (1) leaves before the instruction (the general
    /// step answers); a commit (2/3) retires it and leaves at its boundary.
    pub priv_helper: usize, // 424
    /// TURBO_GEEKBENCH T6/T7/T8: 1 when the run's env carries the privileged plumbing
    /// (`RunEnv::privileged` of the set loop), 0 otherwise; set by each run. Every
    /// privileged template gates on it.
    pub privileged: u64, // 432
    /// TURBO_GEEKBENCH T10: the SS base of a compatibility run (the modeled window base;
    /// `u64::MAX` sentinel when SS is not modeled); set by each run. The compat stack
    /// templates gate on it.
    pub ss_base: u64, // 440
    /// The modeled SS limit paired with `ss_base` (0 with the sentinel).
    pub ss_limit: u64, // 448
    /// TURBO_GEEKBENCH T10: the DS window of a compatibility run (sentinel as `ss_base`);
    /// the compat memory templates gate on it.
    pub ds_base: u64, // 456
    pub ds_limit: u64,  // 464
    /// The ES window pair.
    pub es_base: u64, // 472
    pub es_limit: u64,  // 480
    /// TURBO_GEEKBENCH T10: `compat_string_helper` (the REP compat string loops).
    pub compat_string_helper: usize, // 488
    /// TURBO_GEEKBENCH T10: the CS/FS/GS window pairs (sentinel as `ss_base`).
    pub cs_base: u64, // 496
    pub cs_limit: u64,  // 504
    pub fs_base: u64,   // 512
    pub fs_limit: u64,  // 520
    pub gs_base: u64,   // 528
    pub gs_limit: u64,  // 536
    /// ADR-0023 C2b/T1: budget units the last REP helper call consumed (1 for an ordinary
    /// retire, 0 for a refusal or an unaccounted partial; the iteration count for a
    /// CPL3 budgeted form). The rep template folds it into the x20 budget register.
    pub rep_consumed: u64, // 544
    /// CPUID TZCNT/LZCNT feature bits for this run.
    pub count_features: u64, // 552
    pub xcr0_evex: u64, // 560
    /// FPSR before a deferred packed or approximate operation; bit 63 marks a live save.
    pub deferred_fpsr: u64, // 568
}

pub(crate) const CTX_DEFERRED_FPSR: u32 = std::mem::offset_of!(TurboCtx, deferred_fpsr) as u32;

pub(crate) const CTX_BUDGET: u32 = 0;
pub(crate) const CTX_NZCV: u32 = 8;
pub(crate) const CTX_PF: u32 = 16;
pub(crate) const CTX_AF: u32 = 24;
pub(crate) const CTX_DEFINED: u32 = 32;
pub(crate) const CTX_RTLB: u32 = 40;
pub(crate) const CTX_WTLB: u32 = 48;
pub(crate) const CTX_LOOKUP: u32 = 56;
pub(crate) const CTX_MEM_HELPER: u32 = 64;
pub(crate) const CTX_REP_HELPER: u32 = 88;
pub(crate) const CTX_SELECTORS: u32 = 96;
pub(crate) const CTX_RDTSC_HELPER: u32 = 120;
pub(crate) const CTX_SEG_START: u32 = 128;
pub(crate) const CTX_DIV_HELPER: u32 = 152;
pub(crate) const CTX_STI_HELPER: u32 = 160;
pub(crate) const CTX_XMM: u32 = 168;
pub(crate) const CTX_CMPS_HELPER: u32 = 176;
pub(crate) const CTX_CMP_A: u32 = 184;
pub(crate) const CTX_CMP_B: u32 = 192;
pub(crate) const CTX_CR8: u32 = 200;
pub(crate) const CTX_CR8_HELPER: u32 = 208;
pub(crate) const CTX_WATCH_PENDING: u32 = 216;
pub(crate) const CTX_STOP: u32 = 224;
/// A run without a scheduler still provides a readable byte at every TSO boundary.
static NO_STOP: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
pub(crate) const CTX_MXCSR: u32 = 232;
pub(crate) const CTX_MXCSR_SSE: u32 = 240;
pub(crate) const CTX_CONTROL_READS: u32 = 264;
pub(crate) const CTX_CR0_VALUE: u32 = 272;
pub(crate) const CTX_CR4_VALUE: u32 = 280;
pub(crate) const CTX_SCAS_HELPER: u32 = 288;
pub(crate) const CTX_PCMPISTRI_HELPER: u32 = 296;
pub(crate) const CTX_CROSS128_HELPER: u32 = 304;
pub(crate) const CTX_PCMPISTRI_MEMORY_HELPER: u32 = 312;
pub(crate) const CTX_PORT_HELPER: u32 = 320;
pub(crate) const CTX_CR3_READS: u32 = 328;
pub(crate) const CTX_CR3_VALUE: u32 = 336;
pub(crate) const CTX_CR2_READS: u32 = 344;
pub(crate) const CTX_CR2_VALUE: u32 = 352;
pub(crate) const CTX_PCMPSTRX_HELPER: u32 = 360;
pub(crate) const CTX_PCMPSTRX_MEMORY_HELPER: u32 = 368;
pub(crate) const CTX_X87: u32 = 376;
pub(crate) const CTX_MASKMOV_HELPER: u32 = 384;
pub(crate) const CTX_YMM_HI: u32 = 392;
pub(crate) const CTX_OSXSAVE: u32 = 400;
pub(crate) const CTX_XCR0_YUMM: u32 = 408;
pub(crate) const CTX_XCR0_SSE: u32 = 416;
pub(crate) const CTX_PRIV_HELPER: u32 = 424;
pub(crate) const CTX_PRIVILEGED: u32 = 432;
pub(crate) const CTX_SS_BASE: u32 = 440;
pub(crate) const CTX_SS_LIMIT: u32 = 448;
pub(crate) const CTX_DS_BASE: u32 = 456;
pub(crate) const CTX_DS_LIMIT: u32 = 464;
pub(crate) const CTX_ES_BASE: u32 = 472;
pub(crate) const CTX_ES_LIMIT: u32 = 480;
pub(crate) const CTX_COMPAT_STRING_HELPER: u32 = 488;
pub(crate) const CTX_CS_BASE: u32 = 496;
pub(crate) const CTX_CS_LIMIT: u32 = 504;
pub(crate) const CTX_FS_BASE: u32 = 512;
pub(crate) const CTX_FS_LIMIT: u32 = 520;
pub(crate) const CTX_GS_BASE: u32 = 528;
pub(crate) const CTX_GS_LIMIT: u32 = 536;
pub(crate) const CTX_REP_CONSUMED: u32 = 544;
pub(crate) const CTX_COUNT_FEATURES: u32 = 552;
pub(crate) const CTX_XCR0_EVEX: u32 = 560;
const _: () = assert!(std::mem::offset_of!(TurboCtx, xcr0_evex) == CTX_XCR0_EVEX as usize);
const _: () =
    assert!(std::mem::offset_of!(TurboCtx, count_features) == CTX_COUNT_FEATURES as usize);
// S7-32: the fields generated code reaches by these offsets are where the offsets say.
const _: () = assert!(std::mem::offset_of!(TurboCtx, xmm) == CTX_XMM as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cmps_helper) == CTX_CMPS_HELPER as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cmp_a) == CTX_CMP_A as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cmp_b) == CTX_CMP_B as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cr8) == CTX_CR8 as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cr8_helper) == CTX_CR8_HELPER as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, watch_pending) == CTX_WATCH_PENDING as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, stop) == CTX_STOP as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, mxcsr) == CTX_MXCSR as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, mxcsr_sse) == CTX_MXCSR_SSE as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, control_reads) == CTX_CONTROL_READS as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cr0_value) == CTX_CR0_VALUE as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cr4_value) == CTX_CR4_VALUE as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, scas_helper) == CTX_SCAS_HELPER as usize);
const _: () =
    assert!(std::mem::offset_of!(TurboCtx, pcmpistri_helper) == CTX_PCMPISTRI_HELPER as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, port_helper) == CTX_PORT_HELPER as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cr3_reads) == CTX_CR3_READS as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cr3_value) == CTX_CR3_VALUE as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cr2_reads) == CTX_CR2_READS as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cr2_value) == CTX_CR2_VALUE as usize);
const _: () =
    assert!(std::mem::offset_of!(TurboCtx, cross128_helper) == CTX_CROSS128_HELPER as usize);
const _: () = assert!(
    std::mem::offset_of!(TurboCtx, pcmpistri_memory_helper) == CTX_PCMPISTRI_MEMORY_HELPER as usize
);
const _: () =
    assert!(std::mem::offset_of!(TurboCtx, pcmpstrx_helper) == CTX_PCMPSTRX_HELPER as usize);
const _: () = assert!(
    std::mem::offset_of!(TurboCtx, pcmpstrx_memory_helper) == CTX_PCMPSTRX_MEMORY_HELPER as usize
);
const _: () = assert!(std::mem::offset_of!(TurboCtx, x87) == CTX_X87 as usize);
const _: () =
    assert!(std::mem::offset_of!(TurboCtx, maskmov_helper) == CTX_MASKMOV_HELPER as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, ymm_hi) == CTX_YMM_HI as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, osxsave) == CTX_OSXSAVE as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, xcr0_yumm) == CTX_XCR0_YUMM as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, xcr0_sse) == CTX_XCR0_SSE as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, priv_helper) == CTX_PRIV_HELPER as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, privileged) == CTX_PRIVILEGED as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, ss_base) == CTX_SS_BASE as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, ss_limit) == CTX_SS_LIMIT as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, ds_base) == CTX_DS_BASE as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, ds_limit) == CTX_DS_LIMIT as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, es_base) == CTX_ES_BASE as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, es_limit) == CTX_ES_LIMIT as usize);
const _: () = assert!(
    std::mem::offset_of!(TurboCtx, compat_string_helper) == CTX_COMPAT_STRING_HELPER as usize
);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cs_base) == CTX_CS_BASE as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, cs_limit) == CTX_CS_LIMIT as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, fs_base) == CTX_FS_BASE as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, fs_limit) == CTX_FS_LIMIT as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, gs_base) == CTX_GS_BASE as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, gs_limit) == CTX_GS_LIMIT as usize);
const _: () = assert!(std::mem::offset_of!(TurboCtx, rep_consumed) == CTX_REP_CONSUMED as usize);

/// The code mode of a run: which generated code the engine may run (ADR-0023 decision 7). It is a
/// key of the code cache (`blocks`, `singles`, `crossings`), computed once per run by the set loop
/// from the state; the engine has no field "current mode" (no global CPL state). A function of the
/// translation context's [`SlotKey`] (CPL and AC there, CR0.AM in the walker snapshot): the lookup
/// table of a context holds code of one mode only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CodeMode {
    /// CPL0: every template of `jit::plan`.
    Supervisor,
    /// CPL3 with the templates of the operations whose semantics do not depend on the CPL (slice
    /// C5b, `jit::plan_for`): no CPL check in generated code, the rights are those of the CPL3
    /// translation context.
    User,
    /// CPL3 with CR0.AM = 1 and RFLAGS.AC = 1 (ADR-0023 decision 7, "alignment": the templates do
    /// not check alignment): no generated code; the engine decodes, keeps the code pages and the
    /// tables watched and hands the general step its decode (slice C5a).
    UserNoCode,
    Compatibility32,
}

/// Memory ordering selected when a turbo engine is created. The order is part of every generated
/// code key so cached blocks can never be reused across compilation modes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MemoryOrder {
    #[default]
    Relaxed,
    Tso,
}

type CodeKey = (u64, u64, CodeMode, MemoryOrder);

fn code_key(rip: u64, page: u64, mode: CodeMode, memory_order: MemoryOrder) -> CodeKey {
    (rip, page, mode, memory_order)
}

#[cfg(test)]
mod memory_order_key_tests {
    use super::{CodeMode, MemoryOrder, code_key};

    #[test]
    fn generated_code_cache_key_includes_memory_order() {
        let relaxed = code_key(0x1000, 0x20, CodeMode::Supervisor, MemoryOrder::Relaxed);
        let tso = code_key(0x1000, 0x20, CodeMode::Supervisor, MemoryOrder::Tso);
        assert_ne!(relaxed, tso);
        assert_eq!(
            relaxed,
            (0x1000, 0x20, CodeMode::Supervisor, MemoryOrder::Relaxed)
        );
    }
}

impl CodeMode {
    /// Every mode (the code of a written page is dropped for each).
    pub(crate) const ALL: [CodeMode; 4] = [
        CodeMode::Supervisor,
        CodeMode::User,
        CodeMode::UserNoCode,
        CodeMode::Compatibility32,
    ];

    /// The mode of a run from `state` under `set` with the walker snapshot `paging`: CPL0
    /// `Supervisor`; CPL3 only when the CPL3 entry admits the state with the set
    /// (`od_isa::execute::cpl3_entry_admits`: CS.L = 1, DPL 3, the caches, RPL SS 3, the cells of
    /// the set) — `UserNoCode` with CR0.AM = 1 (`paging`) and RFLAGS.AC = 1, `User` otherwise;
    /// without the admission `None`: the entry refuses before any fetch, so the engine must not
    /// walk, decode or watch either (review F1); CPL 1 and 2 `None` (not reachable: the CPL0 entry
    /// refuses RPL 1 and 2). With `None` the engine does not run.
    pub(crate) fn of(
        state: &LongModeState,
        set: &od_isa::execute::Cpl0ProfileSet<'_>,
        paging: &Long64ProbeConfig,
    ) -> Option<CodeMode> {
        const CR0_AM: u64 = 1 << 18;
        const RFLAGS_AC: u64 = 1 << 18;
        match cpl_of(state) {
            0 => Some(CodeMode::Supervisor),
            3 if od_isa::execute::cpl3_entry_admits(state, set) => Some(
                if paging.cr0() & CR0_AM != 0 && state.rflags & RFLAGS_AC != 0 {
                    CodeMode::UserNoCode
                } else {
                    CodeMode::User
                },
            ),
            _ => None,
        }
    }
}

/// The machine effect of a privileged/system instruction retired by generated code through
/// `privileged_helper`, for the set loop to apply as after the general step (TURBO_GEEKBENCH
/// T6/T7/T8). Plain commits (FXSAVE/XSAVE, SWAPGS, descriptor tables, CR0/CR4 writes) need no
/// per-instruction effect beyond the loop's next-turn re-derivation; CR3 writes and the
/// SYSCALL/SYSRET transitions carry theirs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrivilegedKind {
    /// A retired `MOV CR3`: the loop flushes the fetch cache, records the write and rebuilds
    /// the paging snapshot of the new root, as after the general step's context change.
    Cr3Write {
        rip: u64,
        old_cr3: u64,
        new_cr3: u64,
    },
    /// A retired `SYSCALL` from CPL3 (`SyscallEvent::Enter` of the journal).
    SyscallEnter,
    /// A retired `SYSRET` to CPL3 (`SyscallEvent::Exit` of the journal; the loop continues at
    /// CPL3 as after a committed return).
    SysretExit { rip: u64 },
    /// A retired control-register write (CR0/CR2/CR4): the loop rebuilds the walker
    /// snapshot when CR0 changed (and journals it), as after the general step.
    ControlWrite { rip: u64 },
    /// Any other retired privileged instruction (no loop effect beyond the next turn).
    Plain,
}

/// The privileged plumbing of a run (TURBO_GEEKBENCH T6/T7/T8): what `privileged_helper`
/// needs from the set loop beyond `ram`/`paging`/`context`. The cells are the set's own
/// (`Cpl0ProfileSet` accessors in `od-isa`); a set without a member leaves the pointer `None`
/// and the helper leaves before the instruction, exactly as the general step refuses it.
#[derive(Clone, Copy)]
pub(crate) struct PrivilegedEnv {
    /// The set's control-register policy (the `MOV CRn` write gates).
    pub policy: od_isa::execute::ControlRegisterPolicy,
    /// CPUID.01H:EDX of the set's CPUID member (0 without one): the CR4.DE/MCE gate.
    pub leaf1_edx: u32,
    pub count_features: u64,
    /// Whether the set owns CR3: the `MOV CR3` helper's gate.
    pub cpu_owned_cr3: bool,
    /// Whether the set carries `with_popf_cpl0`: the gate of the `POPFQ` turbo helper (the
    /// general step's CPL0 arm runs only then).
    pub popf_cpl0: bool,
    /// The run's EFER and `iretq_compatibility32` opt-in for the far-transfer turbo helper
    /// (`far_transfer_admitted` and the compat-target allowance of `pre_step`).
    pub efer: u64,
    pub allow_compat_target: bool,
    /// `(EFER, STAR, LSTAR, SYSCALL_MASK)` cells of `with_syscall`, when all are present.
    pub syscall_cells: Option<(
        *const std::cell::Cell<u64>,
        *const std::cell::Cell<u64>,
        *const std::cell::Cell<u64>,
        *const std::cell::Cell<u64>,
    )>,
    /// The IA32_KERNEL_GS_BASE cell `SWAPGS` exchanges with GS, when the set models it.
    pub kernel_gs_base: Option<*const std::cell::Cell<u64>>,
    /// The committed-write note of the set loop's watch (the FXSAVE/XSAVE and descriptor
    /// stores of generated code note their writes as the general step's do).
    pub committed_write: Option<*mut (dyn FnMut(crate::GuestPhysicalRange) + 'static)>,
    /// The FP member's cell (`Cpl0ProfileSet::fp_state`), for the FXSAVE/XSAVE helpers
    /// (the cell the set's own FX step reads and writes; the run's `env.fp` is its contents
    /// pointer for the SSE templates).
    pub fp_cell: Option<*const std::cell::RefCell<od_isa::execute::GuestFpState>>,
}

/// What a run needs from the set loop (borrowed for the duration of one run).
pub(crate) struct RunEnv<'a> {
    pub ram: &'a PhysicalMemory,
    pub paging: Long64ProbeConfig,
    pub context: AccessContext,
    pub engine: *mut TurboEngine,
    /// The RDTSC source of the set loop.
    pub rdtsc: Option<*mut (dyn FnMut() -> u64 + 'static)>,
    /// Parallel RDTSC callback receives the retired prefix, returning value and deadline state.
    pub parallel_rdtsc: Option<*mut (dyn FnMut(u64) -> Result<(u64, bool), ()> + 'static)>,
    /// The board's fast transition between RDTSC quanta.
    pub fast: Option<
        *mut (
            dyn FnMut(
                    FastQuantumEnd,
                    Option<&dyn crate::irq_source::BoardIrqSource>,
                ) -> Option<FastQuantumStart>
                + 'static
        ),
    >,
    /// The interrupt hook of the set loop.
    pub irq: Option<*mut crate::irq_source::IrqBoundaryHook<'static>>,
    /// The set loop's retired count when the run started.
    pub executed_at_start: u64,
    /// The set loop's `quantum_base` and `instruction_budget`.
    pub quantum_base: *mut u64,
    pub instruction_budget: *mut u64,
    pub cpl: usize,
    /// The code mode of the run ([`CodeMode::of`] of the state the run starts from).
    pub mode: CodeMode,
    pub tick: Option<*const std::sync::atomic::AtomicBool>,
    /// The TSC an RDTSC of the current (merged) quantum reads, when the fast transition knows it.
    pub tsc_next: Option<u64>,
    /// S7-32: the cell of the set's FP member (`Cpl0ProfileSet::fp_state`), not borrowed while the
    /// run lasts: the SSE templates run on its XMM registers.
    pub fp: Option<*mut od_isa::execute::GuestFpState>,
    /// LDMXCSR additionally requires the set's CPUID SSE declaration.
    pub fp_sse_declared: bool,
    /// REG-PIN stage 10: the port view of the set loop: `Some(byte)` writes that byte to the
    /// port, `None` reads it (the byte, or an unused 0 for a write). An `Err` (or no view at
    /// all) ends the run before the instruction: the loop runs it in the general step. The port
    /// is the low 16 bits.
    pub port:
        Option<*mut (dyn FnMut(u16, Option<u8>) -> Result<u8, crate::BusAccessError> + 'static)>,
    /// S7-32: the MMIO dispatch of the set loop's step view (the windows and devices the general
    /// step reaches), for the `OP_MMIO` accesses.
    pub mmio: Option<*const (dyn crate::bus::SetStepMmio + 'static)>,
    /// S7-32 J1c: the CR8 cell of the set (`Cpl0ProfileSet::cr8_tpr`), bound to the TPR by the
    /// loop's `Cr8TprLink`; `MOV CR8` of generated code reads and writes it (`cr8_helper`).
    pub cr8: Option<*const std::cell::Cell<u8>>,
    /// Shared scheduler stop byte for generated lookup boundaries and out-of-line helpers.
    pub native_stop: Option<&'a std::sync::atomic::AtomicU8>,
    /// Wakes peers when a watch journal or revocation becomes pending.
    pub kick_peer: Option<&'a (dyn Fn(usize) + Sync)>,
    /// TURBO_GEEKBENCH T6/T7/T8: the privileged plumbing of the set loop (policy, cells,
    /// watch note). `None` outside the paged set loop: every privileged template then leaves
    /// before its instruction, as before this plumbing existed.
    pub privileged: Option<PrivilegedEnv>,
}

impl RunEnv<'_> {
    /// Whether the accesses of the run are user accesses (CPL3): the helpers of the engine make
    /// only explicit and stack accesses, whose page privilege is the privilege of the context
    /// (`AccessContext::page_privilege`); the implicit supervisor accesses to descriptor tables
    /// are general steps.
    pub(crate) fn user(&self) -> bool {
        self.context.privilege == PrivilegeLevel::Ring3
    }
}

#[repr(C)]
pub(crate) struct HelperResult {
    pub value: u64,
    pub status: u64,
}

/// The bytes of executable memory the owner gives the engine ([`TurboEngine::new`]): 96 MiB, well
/// inside the ±128 MiB reach of the direct branches from blocks to the shared stubs.
pub const TURBO_ARENA_BYTES: usize = 96 << 20;

/// The largest arena the engine takes: every direct branch inside it must reach the stubs at its
/// start (`b`/`bl` reach ±128 MiB).
const MAX_ARENA_BYTES: usize = 128 << 20;

/// The executable region of the engine: the owner's [`ExecutableArena`] (the process's MAP_JIT
/// mapping, owned by `od-host`), allocated in order by the engine itself.
struct CodeArena {
    exec: Box<dyn ExecutableArena>,
    base: usize,
    size: usize,
    used: usize,
}

impl CodeArena {
    fn new(exec: Box<dyn ExecutableArena>) -> Option<Self> {
        let (base, size) = (exec.base(), exec.len());
        if size > MAX_ARENA_BYTES || base % 16 != 0 {
            return None;
        }
        Some(Self {
            exec,
            base,
            size,
            used: 0,
        })
    }

    fn reserve(&self, words: usize) -> Option<usize> {
        let bytes = words * 4;
        if self.used + bytes > self.size {
            return None;
        }
        Some(self.base + self.used)
    }

    /// Copy `words` to `at` (from `reserve`) and advance.
    fn commit(&mut self, at: usize, words: &[u32]) {
        debug_assert_eq!(at, self.base + self.used);
        self.exec.write(at, words);
        self.used += words.len() * 4;
        // Keep the next block 16-byte aligned.
        self.used = (self.used + 15) & !15;
    }

    /// Overwrite one word in place.
    fn patch(&mut self, at: usize, word: u32) {
        self.exec.write(at, &[word]);
    }

    fn reset(&mut self, keep: usize) {
        self.used = keep;
    }
}

/// Test only: an executable region for the tests of this crate (production regions come from the
/// owner, `od_host::JitArena`). `None` off macOS/aarch64.
#[cfg(test)]
pub(crate) fn test_arena() -> Option<Box<dyn ExecutableArena>> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        use std::ffi::c_void;
        unsafe extern "C" {
            fn mmap(
                addr: *mut c_void,
                len: usize,
                prot: i32,
                flags: i32,
                fd: i32,
                off: i64,
            ) -> *mut c_void;
            fn pthread_jit_write_protect_np(enabled: i32);
            fn sys_icache_invalidate(start: *mut c_void, len: usize);
        }
        struct TestArena {
            base: usize,
            len: usize,
        }
        // SAFETY: a private mapping the test owns; it is never unmapped (tests are short-lived).
        unsafe impl Send for TestArena {}
        impl ExecutableArena for TestArena {
            fn base(&self) -> usize {
                self.base
            }
            fn len(&self) -> usize {
                self.len
            }
            fn write(&mut self, at: usize, words: &[u32]) {
                let bytes = words.len() * 4;
                assert!(at >= self.base && at + bytes <= self.base + self.len);
                // SAFETY: inside the test's MAP_JIT mapping; write protection is lifted for this
                // thread only while copying.
                unsafe {
                    pthread_jit_write_protect_np(0);
                    std::ptr::copy_nonoverlapping(
                        words.as_ptr().cast::<u8>(),
                        at as *mut u8,
                        bytes,
                    );
                    pthread_jit_write_protect_np(1);
                    sys_icache_invalidate(at as *mut c_void, bytes);
                }
            }
        }
        let len = 16 << 20;
        // SAFETY: an anonymous private MAP_JIT mapping (RWX, MAP_PRIVATE | MAP_ANON | MAP_JIT).
        let raw = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                7,
                0x0002 | 0x1000 | 0x0800,
                -1,
                0,
            )
        };
        if raw as isize == -1 || raw.is_null() {
            return None;
        }
        Some(Box::new(TestArena {
            base: raw as usize,
            len,
        }))
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        None
    }
}

/// Test-only sibling arenas backed by disjoint slices of one executable mapping. Production
/// arenas come from `od_host::JitArena::split`; this fixture lets board wiring tests exercise the
/// same distinct-base contract without making `od-machine` depend on its host owner crate.
#[cfg(test)]
pub(crate) fn test_arena_parts(parts: usize) -> Option<Vec<Box<dyn ExecutableArena>>> {
    test_arena_parts_sized(parts, 16 << 20)
}

#[cfg(test)]
pub(crate) fn test_arena_parts_sized(
    parts: usize,
    part_len: usize,
) -> Option<Vec<Box<dyn ExecutableArena>>> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        use std::ffi::c_void;
        unsafe extern "C" {
            fn mmap(
                addr: *mut c_void,
                len: usize,
                prot: i32,
                flags: i32,
                fd: i32,
                off: i64,
            ) -> *mut c_void;
            fn pthread_jit_write_protect_np(enabled: i32);
            fn sys_icache_invalidate(start: *mut c_void, len: usize);
            fn munmap(addr: *mut c_void, len: usize) -> i32;
        }
        struct TestMapping {
            base: usize,
            len: usize,
        }
        impl Drop for TestMapping {
            fn drop(&mut self) {
                // SAFETY: the last arena part owns the original complete mapping.
                assert_eq!(unsafe { munmap(self.base as *mut c_void, self.len) }, 0);
            }
        }
        struct TestArenaPart {
            base: usize,
            len: usize,
            _mapping: std::sync::Arc<TestMapping>,
        }
        // SAFETY: each value owns a disjoint slice of one mapping; slices never move or overlap.
        unsafe impl Send for TestArenaPart {}
        impl ExecutableArena for TestArenaPart {
            fn base(&self) -> usize {
                self.base
            }
            fn len(&self) -> usize {
                self.len
            }
            fn write(&mut self, at: usize, words: &[u32]) {
                let bytes = words.len() * 4;
                assert!(at >= self.base && at + bytes <= self.base + self.len);
                // SAFETY: inside this part's private test MAP_JIT slice; write protection is
                // lifted only on the current thread while copying the supplied instruction words.
                unsafe {
                    pthread_jit_write_protect_np(0);
                    std::ptr::copy_nonoverlapping(
                        words.as_ptr().cast::<u8>(),
                        at as *mut u8,
                        bytes,
                    );
                    pthread_jit_write_protect_np(1);
                    sys_icache_invalidate(at as *mut c_void, bytes);
                }
            }
        }

        assert!(parts > 0);
        let Some(mapping_len) = part_len.checked_mul(parts) else {
            return None;
        };
        // SAFETY: one private test MAP_JIT mapping, divided into non-overlapping fixed slices.
        let raw = unsafe {
            mmap(
                std::ptr::null_mut(),
                mapping_len,
                7,
                0x0002 | 0x1000 | 0x0800,
                -1,
                0,
            )
        };
        if raw as isize == -1 || raw.is_null() {
            return None;
        }
        let base = raw as usize;
        let mapping = std::sync::Arc::new(TestMapping {
            base,
            len: mapping_len,
        });
        Some(
            (0..parts)
                .map(|index| {
                    Box::new(TestArenaPart {
                        base: base + index * part_len,
                        len: part_len,
                        _mapping: mapping.clone(),
                    }) as Box<dyn ExecutableArena>
                })
                .collect(),
        )
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        let _ = (parts, part_len);
        None
    }
}

/// Offsets inside `LongModeState`.
#[derive(Clone, Copy)]
pub(crate) struct StateOffsets {
    pub gpr: u32,
    pub rip: u32,
    pub rflags: u32,
    pub fs_base: u32,
    pub gs_base: u32,
}

/// Direct-branch patch sites waiting for the same target within one page.
enum PendingLinks {
    One(usize),
    Many(Vec<usize>),
}

impl PendingLinks {
    fn push(&mut self, site: usize) {
        match self {
            Self::One(first) => {
                let mut sites = Vec::new();
                sites.extend([*first, site]);
                *self = Self::Many(sites);
            }
            Self::Many(sites) => sites.push(site),
        }
    }

    fn as_slice(&self) -> &[usize] {
        match self {
            Self::One(site) => std::slice::from_ref(site),
            Self::Many(sites) => sites,
        }
    }
}

struct BlockInfo {
    code: usize,
    page: u64,
    block_len: u8,
    rip_candidates: Option<Box<[BlockRipCandidate]>>,
}

/// A bounded guest instruction address to count in an opt-in retired-RIP diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuestRipHitCandidate {
    pub elf_vaddr: u64,
    pub expected_bytes: Vec<u8>,
    pub form_tag: String,
    pub symbol: Option<String>,
}

/// Immutable, validated input for the diagnostic-only exact guest-RIP counter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuestRipHitSpec {
    pub elf_sha256: String,
    pub load_bias: u64,
    pub candidates: Vec<GuestRipHitCandidate>,
}

impl GuestRipHitSpec {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.elf_sha256.len() != 64
            || !self.elf_sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("ELF SHA-256 must contain 64 hexadecimal digits");
        }
        if self.candidates.is_empty() || self.candidates.len() > 16 {
            return Err("RIP hit spec must contain 1 to 16 candidates");
        }
        for (index, candidate) in self.candidates.iter().enumerate() {
            if candidate.expected_bytes.is_empty() || candidate.expected_bytes.len() > 15 {
                return Err("candidate bytes must contain 1 to 15 bytes");
            }
            if candidate.form_tag.is_empty() {
                return Err("candidate form_tag must not be empty");
            }
            let guest_rip = self
                .load_bias
                .checked_add(candidate.elf_vaddr)
                .ok_or("candidate load-bias plus ELF virtual address overflows")?;
            if (guest_rip & 0xfff) as usize + candidate.expected_bytes.len() > 0x1000 {
                return Err("candidate instruction bytes must not cross a 4 KiB page");
            }
            if self.candidates[..index]
                .iter()
                .any(|earlier| earlier.elf_vaddr == candidate.elf_vaddr)
            {
                return Err("candidate ELF virtual addresses must be unique");
            }
        }
        Ok(())
    }
}

/// One candidate's per-vCPU retired hit counts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuestRipHitCount {
    pub vcpu: usize,
    pub elf_vaddr: u64,
    pub guest_rip: u64,
    pub expected_bytes: Vec<u8>,
    pub form_tag: String,
    pub symbol: Option<String>,
    pub native_retired: u64,
    pub slow_step_retired: u64,
    pub overflowed: bool,
    pub capture_status: &'static str,
}

#[derive(Debug)]
struct GuestRipHitRuntime {
    spec: GuestRipHitSpec,
    native_retired: Vec<u64>,
    slow_step_retired: Vec<u64>,
    runtime_bytes_matched: Vec<bool>,
    runtime_bytes_mismatch: Vec<bool>,
    overflowed: bool,
}

impl GuestRipHitRuntime {
    fn new(spec: GuestRipHitSpec) -> Self {
        let len = spec.candidates.len();
        Self {
            spec,
            native_retired: vec![0; len],
            slow_step_retired: vec![0; len],
            runtime_bytes_matched: vec![false; len],
            runtime_bytes_mismatch: vec![false; len],
            overflowed: false,
        }
    }

    fn report(&self, vcpu: usize) -> Vec<GuestRipHitCount> {
        self.spec
            .candidates
            .iter()
            .enumerate()
            .map(|(index, candidate)| GuestRipHitCount {
                vcpu,
                elf_vaddr: candidate.elf_vaddr,
                guest_rip: self.spec.load_bias + candidate.elf_vaddr,
                expected_bytes: candidate.expected_bytes.clone(),
                form_tag: candidate.form_tag.clone(),
                symbol: candidate.symbol.clone(),
                native_retired: self.native_retired[index],
                slow_step_retired: self.slow_step_retired[index],
                overflowed: self.overflowed,
                capture_status: if self.runtime_bytes_mismatch[index] {
                    "byte_mismatch"
                } else if self.native_retired[index] > 0 || self.slow_step_retired[index] > 0 {
                    "captured"
                } else if self.runtime_bytes_matched[index] {
                    "validated_not_retired"
                } else {
                    "not_observed"
                },
            })
            .collect()
    }
}

/// One opted-in diagnostic candidate within a compiled block. `instruction_index` is the
/// zero-based guest-instruction position in the emitted block; `candidate_index` addresses the
/// bounded per-run candidate table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct BlockRipCandidate {
    instruction_index: u8,
    candidate_index: u8,
}

#[derive(Clone, Copy)]
pub(crate) struct GuestRipHitProbe {
    pub(crate) candidate_index: usize,
    pub(crate) length: u8,
    pub(crate) expected: [u8; 15],
}

/// Number of times one instruction position occurs in a contiguous retired prefix. Resident
/// native loops may retire several complete copies of their block before returning.
#[inline]
fn retired_prefix_occurrences(instruction_index: u8, block_len: u8, retired: u64) -> u64 {
    if block_len == 0 || instruction_index >= block_len {
        return 0;
    }
    retired / u64::from(block_len)
        + u64::from(u64::from(instruction_index) < retired % u64::from(block_len))
}

/// Add a block's candidate hits after native execution. This is called only after the block
/// returns; no generated code or per-instruction logging is involved. Overflow saturates and is
/// reported to the sidecar by the caller.
fn record_retired_prefix_candidates(
    candidates: &[BlockRipCandidate],
    block_len: u8,
    retired: u64,
    counters: &mut [u64],
) -> bool {
    let mut overflowed = false;
    for candidate in candidates {
        let Some(counter) = counters.get_mut(usize::from(candidate.candidate_index)) else {
            continue;
        };
        let occurrences =
            retired_prefix_occurrences(candidate.instruction_index, block_len, retired);
        let (next, overflow) = counter.overflowing_add(occurrences);
        *counter = if overflow { u64::MAX } else { next };
        overflowed |= overflow;
    }
    overflowed
}

#[cfg(test)]
mod guest_rip_prefix_tests {
    use super::{
        BlockRipCandidate, GuestRipHitCandidate, GuestRipHitRuntime, GuestRipHitSpec,
        record_retired_prefix_candidates,
    };

    #[test]
    fn counts_only_candidates_in_the_retired_prefix_and_saturates() {
        let candidates = [
            BlockRipCandidate {
                instruction_index: 0,
                candidate_index: 0,
            },
            BlockRipCandidate {
                instruction_index: 2,
                candidate_index: 1,
            },
        ];
        let mut counters = [0; 2];

        assert!(!record_retired_prefix_candidates(
            &candidates,
            3,
            0,
            &mut counters
        ));
        assert_eq!(counters, [0, 0]);

        // An exit before instruction 1 retired only candidate 0.
        assert!(!record_retired_prefix_candidates(
            &candidates,
            3,
            1,
            &mut counters
        ));
        assert_eq!(counters, [1, 0]);

        // A normal three-instruction completion adds both candidates once.
        assert!(!record_retired_prefix_candidates(
            &candidates,
            3,
            3,
            &mut counters
        ));
        assert_eq!(counters, [2, 1]);

        // A resident loop can retire one complete block and a two-instruction prefix.
        assert!(!record_retired_prefix_candidates(
            &candidates,
            3,
            5,
            &mut counters
        ));
        assert_eq!(counters, [4, 2]);

        counters[0] = u64::MAX - 1;
        assert!(record_retired_prefix_candidates(
            &candidates,
            3,
            6,
            &mut counters
        ));
        assert_eq!(counters, [u64::MAX, 4]);
    }

    #[test]
    fn rip_hit_spec_is_bounded_and_reports_per_vcpu_modes() {
        let candidate = GuestRipHitCandidate {
            elf_vaddr: 0x1234,
            expected_bytes: vec![0xc5, 0xf8, 0xc6, 0xc1, 0x1b],
            form_tag: "VSHUFPS.128".to_owned(),
            symbol: Some("shuffle_kernel".to_owned()),
        };
        let spec = GuestRipHitSpec {
            elf_sha256: "ab".repeat(32),
            load_bias: 0x7f00_0000_0000,
            candidates: vec![candidate.clone()],
        };
        assert_eq!(spec.validate(), Ok(()));
        let mut runtime = GuestRipHitRuntime::new(spec);
        runtime.runtime_bytes_matched[0] = true;
        runtime.native_retired[0] = 17;
        runtime.slow_step_retired[0] = 2;
        let report = runtime.report(3);
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].vcpu, 3);
        assert_eq!(report[0].guest_rip, 0x7f00_0000_1234);
        assert_eq!(report[0].native_retired, 17);
        assert_eq!(report[0].slow_step_retired, 2);
        assert_eq!(report[0].capture_status, "captured");
        assert_eq!(report[0].expected_bytes, candidate.expected_bytes);

        let mut crossing_page = runtime.spec.clone();
        crossing_page.candidates[0].elf_vaddr = 0x1fff;
        crossing_page.candidates[0].expected_bytes = vec![0x90, 0x90];
        assert_eq!(
            crossing_page.validate(),
            Err("candidate instruction bytes must not cross a 4 KiB page")
        );

        let mut non_aligned_bias_crossing = runtime.spec.clone();
        non_aligned_bias_crossing.load_bias = 0xffe;
        non_aligned_bias_crossing.candidates[0].elf_vaddr = 0x1000;
        non_aligned_bias_crossing.candidates[0].expected_bytes = vec![0x90; 4];
        assert_eq!(
            non_aligned_bias_crossing.validate(),
            Err("candidate instruction bytes must not cross a 4 KiB page")
        );

        let mut too_many = runtime.spec.clone();
        too_many.candidates = vec![candidate; 17];
        assert_eq!(
            too_many.validate(),
            Err("RIP hit spec must contain 1 to 16 candidates")
        );
        let mut overflow = runtime.spec.clone();
        overflow.load_bias = u64::MAX;
        assert_eq!(
            overflow.validate(),
            Err("candidate load-bias plus ELF virtual address overflows")
        );
    }
}

/// Outcome of one run of generated code.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TurboExit {
    /// The budget is used up (or less than the next block needs).
    Budget,
    /// The instruction at `state.rip` is not translated: the general path runs it.
    Slow,
    /// `state.rip` is an RDTSC (bare `0F 31`): the loop executes it.
    Rdtsc,
    /// A REP string instruction at `state.rip` stopped at the iteration limit (not retired).
    RepPartial,
    /// S7-32: the device refused the access of the instruction at `state.rip` (not retired);
    /// [`TurboEngine::take_device_error`] gives the error the general step's access would have
    /// returned (the device was reached once).
    DeviceError,
    /// REG-PIN stage 10: the set loop's port view refused the access of the instruction at
    /// `state.rip` (not retired); [`TurboEngine::take_port_error`] gives the error the general
    /// step's access would have returned (the device was reached once).
    PortIo,
    /// REG-PIN stage 10: a port access retired and generated code left at the boundary after it
    /// (`EXIT_PORT_BOUNDARY`): the loop polls its stop conditions there, as after the instruction
    /// of the general step (a port view that keeps the byte of the board's UART holds the
    /// register, so the next byte waits for the loop's pump).
    PortBoundary,
    /// The scheduler stop byte was observed at a generated lookup boundary.
    Kick,
    /// A watch registration could not obtain peer revocation acknowledgements in time.
    RevocationTimeout,
    /// TURBO_GEEKBENCH T6/T7/T8: a privileged/system instruction retired through
    /// `privileged_helper` (`EXIT_PRIVILEGED`); [`TurboEngine::take_privileged_kind`] gives
    /// the machine effect the loop applies as after the general step.
    PrivilegedBoundary,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TurboOutcome {
    pub retired: u64,
    pub exit: TurboExit,
    /// The last boundary observed by an exact-poll run, if any.
    pub boundary: Option<TurboBoundary>,
    /// The run left because the scheduler stop byte was observed.
    pub kicked: bool,
}

/// Result of the paged loop's checks at one exact guest boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TurboBoundary {
    /// Stop/deadline checks passed and the IRQ poll found no deliverable vector.
    Continue,
    /// A stop or parallel deadline ended the batch. `requested` records the stop closure result.
    Stop { requested: bool },
    /// Another board condition ended the batch before the IRQ poll.
    End,
    /// A vector was polled and must be delivered after the engine materializes flags.
    Irq(u8),
}

const TABLE_WATCH_MEMO_SIZE: usize = 1024;

#[derive(Clone, Copy)]
struct TableWatchMemoEntry {
    frame: u64,
    levels: u8,
}

const EMPTY_TABLE_WATCH_MEMO: TableWatchMemoEntry = TableWatchMemoEntry {
    frame: u64::MAX,
    levels: 0,
};

/// A per-engine memo of already-registered page-table frames, direct-mapped by the frame number:
/// one load and one compare answer a frame every walk goes through (the four frames of a walk
/// and those of the other walks of a loop all stay in it). Membership is authoritative in
/// `pt_frames`; callers must forget entries whenever that membership changes.
struct TableWatchMemo {
    entries: Box<[TableWatchMemoEntry; TABLE_WATCH_MEMO_SIZE]>,
    #[cfg(test)]
    hits: usize,
}

impl TableWatchMemo {
    fn new() -> Self {
        Self {
            entries: Box::new([EMPTY_TABLE_WATCH_MEMO; TABLE_WATCH_MEMO_SIZE]),
            #[cfg(test)]
            hits: 0,
        }
    }

    #[inline]
    fn index(frame: u64) -> usize {
        ((frame ^ (frame >> 10)) as usize) & (TABLE_WATCH_MEMO_SIZE - 1)
    }

    #[inline]
    fn levels_for(&self, frame: u64) -> Option<u8> {
        let entry = &self.entries[Self::index(frame)];
        (entry.frame == frame).then_some(entry.levels)
    }

    #[inline]
    fn has_role(&self, frame: u64, role: u8) -> bool {
        let entry = &self.entries[Self::index(frame)];
        entry.frame == frame && entry.levels & role != 0
    }

    #[inline]
    fn remember(&mut self, frame: u64, levels: u8) {
        self.entries[Self::index(frame)] = TableWatchMemoEntry { frame, levels };
    }

    fn forget(&mut self, frame: u64) {
        let entry = &mut self.entries[Self::index(frame)];
        if entry.frame == frame {
            *entry = EMPTY_TABLE_WATCH_MEMO;
        }
    }

    fn clear(&mut self) {
        self.entries.fill(EMPTY_TABLE_WATCH_MEMO);
    }
}

/// The engine: code cache, lookup table, TLBs and watches.
pub(crate) struct TurboEngine {
    /// The vCPU whose page-watch bits and write journal this engine owns.
    engine_index: usize,
    /// Experimental bounded retention of detached upper-table physical watches. Enabled only
    /// by OD_TURBO_RETAIN_UPPER_WATCHES=1; translation state is still fully flushed.
    retain_upper_watches: bool,
    detached_upper_watches: StdVecDeque<u64>,
    detached_upper_watch_set: StdHashSet<u64>,
    /// Experimental all-hit `watch_tables` path; the memo remains authoritative for roles.
    watch_tables_all_hit: bool,
    pub(crate) compatibility32_enabled: bool,
    /// Opt-in retired guest-RIP diagnostic. `None` keeps candidate allocation and comparisons off.
    rip_hits: Option<GuestRipHitRuntime>,
    /// Benchmark-only switch that preserves the pre-candidate revalidation path while keeping
    /// `ExecutionMode::Interleaved` and its host memory ordering identical to the candidate.
    #[cfg(test)]
    test_force_full_revalidation: bool,
    /// Benchmark-only switch that preserves REP's pre-candidate temporary-walk behavior.
    #[cfg(test)]
    test_force_stabilized_rep_walks: bool,
    /// Benchmark-only switch that preserves `fill_fast`'s duplicate stable-table registration.
    #[cfg(test)]
    test_force_duplicate_fast_fill_watch_pass: bool,
    /// Model an ABI-permitted v16 clobber after atomic helpers in a directed test.
    #[cfg(test)]
    test_atomic_helper_clobbers_v16: bool,
    /// Force caller-saved SIMD clobber in directed memory-helper tests.
    #[cfg(test)]
    test_clobber_xmm_homes_on_mem_helper: bool,
    /// Inject a deterministic native stop at the resident loop backedge.
    #[cfg(test)]
    test_force_resident_loop_kick: bool,
    /// Benchmark-only switch that preserves code-watch registration on an Interleaved cached hit.
    #[cfg(test)]
    test_force_code_watch_registration_on_cached_hit: bool,
    /// Benchmark-only switch that preserves the full cold-fetch revalidation path.
    #[cfg(test)]
    test_force_full_cold_fetch_revalidation: bool,
    #[cfg(test)]
    test_host_budget_refusals: u64,
    memory_order: MemoryOrder,
    arena: CodeArena,
    /// The caller takes a run that ends before its budget as the end of the quantum (the
    /// parallel runner: what is left of the budget goes back to the machine). A block that does
    /// not fit in what is left then ends a run that has retired something, as a kick does
    /// ([`TurboExit::Kick`]), instead of running the rest one instruction at a time; a run that
    /// has retired nothing still runs it so, to its budget (a budget cut at a deadline ends exactly
    /// there, in one run and not one instruction per quantum).
    pub(crate) short_quantum: bool,
    /// The instructions of one segment of [`Self::run_with_boundary`] between two polls of its
    /// boundary callback ([`poll_segment`]; 1: a poll after every instruction).
    pub(crate) poll_segment: i64,
    /// The current run polls its boundary callback between segments ([`Self::run_with_boundary`]
    /// with a callback): the callback counts the refusals of the boundaries it polls, and the
    /// boundaries inside a segment are not polled (`cr8_helper` then leaves `ctx.masked` at 0).
    exact_run: bool,
    entry: usize,
    exit_common: usize,
    lookup_stub: usize,
    slow_stub: usize,
    rdtsc_stub: usize,
    stubs_end: usize,
    ctx: Box<TurboCtx>,
    rtlb: Box<[TlbEntry]>,
    wtlb: Box<[TlbEntry]>,
    rtlb_bitmap: TlbBitmap,
    wtlb_bitmap: TlbBitmap,
    /// The device translation cache of the active context: linear pages whose walk ended in a
    /// device window. `frame` is the guest physical page, `addend` the `MTLB_*` marks; entries
    /// live and die as those of `rtlb` do (leaf references, flushes, context slots).
    mtlb: Box<[TlbEntry]>,
    lookup: Box<[LookupEntry]>,
    /// The physical page and prologue budget of each lookup entry.
    lookup_page: Box<[LookupPage]>,
    /// The leaf table frame of each lookup entry's code translation.
    lookup_leaf: Box<[u64]>,
    lookup_victim: Box<[u8]>,
    /// Inactive translation contexts.
    slots: Vec<Slot>,
    view: Box<TlbView>,
    stamp: u64,
    /// Blocks by (RIP, physical page, code mode).
    blocks: HashMap<CodeKey, BlockInfo>,
    /// Physical page -> keys of the blocks on it.
    code_pages: HashMap<u64, Vec<CodeKey>>,
    /// Physical page -> bitmap of its bytes that compiled instructions came from.
    code_bytes: HashMap<u64, Box<[u64; 64]>>,
    /// Physical pages known to be page-table frames of cached translations: bit 0 a leaf
    /// table, bit 1 an upper level.
    pt_frames: HashMap<u64, u8>,
    /// At most one recently invalidated leaf watch retained until its next write or eviction.
    retained_leaf_watch: Option<u64>,
    /// Direct-mapped memo (by frame number) of already-watched frames, kept coherent with
    /// `pt_frames` membership.
    table_watch_memo: TableWatchMemo,
    offsets: StateOffsets,
    paging_key: Option<SlotKey>,
    singles: HashMap<CodeKey, BlockInfo>,
    /// Blocks of one instruction crossing a page, by (RIP, first physical page): the physical
    /// page of the rest and the code. Kept out of `blocks`: every install walks the second page
    /// again.
    crossings: HashMap<CodeKey, (u64, usize)>,
    /// Per physical page: the RIPs of its singles, slow decodes and stub lookups.
    page_extras: HashMap<u64, Vec<u64>>,
    /// Interleaved execution: the entries of the watched table frames of an upper level as the
    /// engine last saw them (`watch_tables`, `table_written`). A write that changes only bits no
    /// walker reads keeps the translations through the frame.
    upper_shadow: HashMap<u64, Box<[u64; 512]>>,
    /// Per guest physical frame: the indices of the write TLB fills since the write TLBs of
    /// every context were last emptied. A superset of what they hold (entries are also dropped
    /// one by one). Table and code watches use it to revoke all local aliases of a frame.
    wtlb_pages: HashMap<u64, WritePages>,
    /// The link sites of the last translation (`jit::compile_limited`): (address of the first
    /// word of the lookup path of a direct jump inside the linear page of the block, target RIP).
    pub(crate) chain_sites: Vec<(usize, u64)>,
    /// Per physical page: the link sites of its blocks and singles whose target block on the
    /// same page is not translated yet, by (target RIP, code mode).
    chain_pending: HashMap<u64, HashMap<(u64, CodeMode), PendingLinks>>,
    /// Per leaf table frame: the index of the list of TLB and lookup entries filled through it.
    leaf_refs: HashMap<u64, u32>,
    ref_lists: Vec<Vec<LeafRef>>,
    /// Per list of `ref_lists`: the length at which it is compacted next.
    ref_compact_at: Vec<usize>,
    free_lists: Vec<u32>,
    /// The frame of the last noted reference and its list.
    last_ref: (u64, u32),
    /// Decodes of instructions the generated code stops before, by (RIP, physical page); without
    /// the code mode: the decoder does not depend on the CPL.
    slow_insns: HashMap<(u64, u64), od_isa::long_decode::Instruction>,
    /// Empty assembler retained after publishing a block. Failed attempts drop their scratch.
    assembly: Option<od_jit::arm64::a64::Asm>,
    /// Decodes made by the last translation (filled by `jit::compile_limited`).
    pending_decodes: Vec<(u64, od_isa::long_decode::Instruction, jit::Plan)>,
    /// The decode of the instruction at which the last run stopped.
    slow_decode: Option<(u64, od_isa::long_decode::Instruction)>,
    /// The physical page of the code the last run was in when it stopped.
    last_page: u64,
    /// The leaf table frame of the last code translation (for `install`).
    last_leaf: u64,
    pub stats: TurboStats,
    /// S7-32: the profile of the slow exits (`enable_profile`; `None` otherwise).
    profile: Option<Box<SlowProfile>>,
    pc_map: Option<Box<pc_map::PcMap>>,
    /// S7-32: why a helper last refused (read and cleared by the profile at a slow exit).
    refusal: Option<Refusal>,
    /// S7-32: the error of a device access of generated code (`OP_MMIO`), for the loop.
    device_error: Option<crate::page_walk::TrackedAccessError>,
    /// REG-PIN stage 10: the error of a port access of generated code, for the loop.
    port_error: Option<crate::BusAccessError>,
    /// TURBO_GEEKBENCH T6/T7/T8: the machine effect of the privileged instruction the last
    /// run retired (`privileged_helper` commits it here; the set loop takes it).
    privileged_kind: Option<PrivilegedKind>,
    /// A watch registration exceeded its bounded peer-wait interval.
    revocation_wait_error: Option<String>,
}

// SAFETY: the raw pointers of the engine point at allocations it owns (its TLB and lookup arrays,
// its context, its code arena) or, only during `run`, at the run's environment; the engine is used
// by one thread at a time (the board that owns it), so moving it to another thread moves all of it.
unsafe impl Send for TurboEngine {}

#[derive(Clone, Copy, Debug, Default)]
pub struct TurboStats {
    /// Coalesced peer watch revocations drained by this engine.
    pub revocations_drained: u64,
    pub runs: u64,
    pub retired: u64,
    pub compiled_blocks: u64,
    pub compiled_instructions: u64,
    pub slow_exits: u64,
    pub lookups: u64,
    pub tlb_fills: u64,
    pub tlb_fallbacks: u64,
    pub flushes: u64,
    pub code_invalidations: u64,
    pub general_steps: u64,
    /// Compatibility-32 instructions retired by the general interpreter.
    pub compatibility32_retired: u64,
    /// Compatibility-32 instructions retired by generated code.
    pub compatibility32_native_retired: u64,
    pub code_writes: u64,
    pub leaf_drops: u64,
    pub slot_switches: u64,
    pub slot_misses: u64,
    pub singles: u64,
    pub rep_calls: u64,
    pub rep_pages: u64,
    pub rdtsc_calls: u64,
    pub fast_transitions: u64,
    pub helper_reads: u64,
    pub helper_writes: u64,
    /// S7-32: accesses of generated code that went to a device (`OP_MMIO`).
    pub mmio_accesses: u64,
    /// Those of them that were quiet (`BusDevice::quiet_accesses`): the run went on after them.
    pub mmio_quiet_accesses: u64,
    /// STI of generated code with IF 0 -> 1 after which the run went on (no vector waited).
    pub sti_inline: u64,
    /// REG-PIN stage 4: scalar RAM accesses of generated code across a page boundary made by the
    /// memory helper (`cross_page_access`) instead of the general step.
    pub cross_page_accesses: u64,
    /// REG-PIN stage 7: 16-byte SSE accesses of generated code across a page boundary made by
    /// their template (`cross128`) instead of the general step.
    pub sse_cross_page_accesses: u64,
    /// S7-32: reads of generated code served from ROM (as the general step's `rom_read`).
    pub rom_reads: u64,
    /// S7-32: REPE/REPNE CMPS executions of generated code (`cmps_helper`).
    pub cmps_calls: u64,
    /// REG-PIN stage 5: REPE/REPNE SCAS executions of generated code (`scas_helper`).
    pub scas_calls: u64,
    /// ADR-0023 slice C5b: the runs of a CPL3 code mode and the instructions they retired (in
    /// generated code; diagnostics of `--turbo-stats` only).
    pub cpl3_runs: u64,
    pub cpl3_retired: u64,
    /// Calls taking the unknown-IRQ-answer budget-one branch outside the STI shadow. If the
    /// caller already had one instruction left, this is branch incidence rather than clipping.
    pub irq_observation_unknown_budget_one: u64,
    /// The same branch incidence whose guest RFLAGS.IF was clear at entry.
    pub irq_observation_unknown_budget_one_if_clear: u64,
    /// Dispatches that reused a cached single from the live lookup after a budget refusal.
    pub single_budget_reuses: u64,
    /// S7-32 J1-0 (diagnostics of `--turbo-stats` only, none of them changes what the engine
    /// does): walks that went through a table frame the engine did not watch yet (`watch_tables`:
    /// the write translations of the frame are dropped in every context).
    pub wtlb_flushes_tables: u64,
    /// Full write-TLB flushes before acknowledging code-watch revocations.
    /// Evicting a single frame during local registration does not count.
    pub wtlb_flushes_code: u64,
    /// S7-32 J1-0: the flushes of every translation (`flushes`) caused by a write to a table frame
    /// of an upper level (or the leaf frame of the second page of a crossing block).
    pub flushes_upper: u64,
    /// S7-32 J1-0: the flushes of every translation (and of the code cache) caused by more writes
    /// to watched pages than the log of `PhysicalMemory` keeps.
    pub flushes_overflow: u64,
    /// S7-32 J1-0: the drops of the whole code cache (a reset, an overflow of the write log, no
    /// space in the arena).
    pub code_drops: u64,
    /// S7-32 J1-0: the drops of the code cache because the arena had no space for a block.
    pub code_drops_nospace: u64,
    /// S7-32 J1-0: lookups (`code_for`) that found the block already translated and only installed
    /// it again in the lookup table.
    pub block_reinstalls: u64,
}

impl TurboStats {
    pub(crate) fn add_assign(&mut self, other: &Self) {
        self.revocations_drained = self
            .revocations_drained
            .saturating_add(other.revocations_drained);
        self.runs = self.runs.saturating_add(other.runs);
        self.retired = self.retired.saturating_add(other.retired);
        self.compiled_blocks = self.compiled_blocks.saturating_add(other.compiled_blocks);
        self.compiled_instructions = self
            .compiled_instructions
            .saturating_add(other.compiled_instructions);
        self.slow_exits = self.slow_exits.saturating_add(other.slow_exits);
        self.lookups = self.lookups.saturating_add(other.lookups);
        self.tlb_fills = self.tlb_fills.saturating_add(other.tlb_fills);
        self.tlb_fallbacks = self.tlb_fallbacks.saturating_add(other.tlb_fallbacks);
        self.flushes = self.flushes.saturating_add(other.flushes);
        self.code_invalidations = self
            .code_invalidations
            .saturating_add(other.code_invalidations);
        self.general_steps = self.general_steps.saturating_add(other.general_steps);
        self.compatibility32_retired = self
            .compatibility32_retired
            .saturating_add(other.compatibility32_retired);
        self.compatibility32_native_retired = self
            .compatibility32_native_retired
            .saturating_add(other.compatibility32_native_retired);
        self.code_writes = self.code_writes.saturating_add(other.code_writes);
        self.leaf_drops = self.leaf_drops.saturating_add(other.leaf_drops);
        self.slot_switches = self.slot_switches.saturating_add(other.slot_switches);
        self.slot_misses = self.slot_misses.saturating_add(other.slot_misses);
        self.singles = self.singles.saturating_add(other.singles);
        self.rep_calls = self.rep_calls.saturating_add(other.rep_calls);
        self.rep_pages = self.rep_pages.saturating_add(other.rep_pages);
        self.rdtsc_calls = self.rdtsc_calls.saturating_add(other.rdtsc_calls);
        self.fast_transitions = self.fast_transitions.saturating_add(other.fast_transitions);
        self.helper_reads = self.helper_reads.saturating_add(other.helper_reads);
        self.helper_writes = self.helper_writes.saturating_add(other.helper_writes);
        self.mmio_accesses = self.mmio_accesses.saturating_add(other.mmio_accesses);
        self.mmio_quiet_accesses = self
            .mmio_quiet_accesses
            .saturating_add(other.mmio_quiet_accesses);
        self.sti_inline = self.sti_inline.saturating_add(other.sti_inline);
        self.cross_page_accesses = self
            .cross_page_accesses
            .saturating_add(other.cross_page_accesses);
        self.sse_cross_page_accesses = self
            .sse_cross_page_accesses
            .saturating_add(other.sse_cross_page_accesses);
        self.rom_reads = self.rom_reads.saturating_add(other.rom_reads);
        self.cmps_calls = self.cmps_calls.saturating_add(other.cmps_calls);
        self.scas_calls = self.scas_calls.saturating_add(other.scas_calls);
        self.cpl3_runs = self.cpl3_runs.saturating_add(other.cpl3_runs);
        self.cpl3_retired = self.cpl3_retired.saturating_add(other.cpl3_retired);
        self.irq_observation_unknown_budget_one = self
            .irq_observation_unknown_budget_one
            .saturating_add(other.irq_observation_unknown_budget_one);
        self.irq_observation_unknown_budget_one_if_clear = self
            .irq_observation_unknown_budget_one_if_clear
            .saturating_add(other.irq_observation_unknown_budget_one_if_clear);
        self.single_budget_reuses = self
            .single_budget_reuses
            .saturating_add(other.single_budget_reuses);
        self.wtlb_flushes_tables = self
            .wtlb_flushes_tables
            .saturating_add(other.wtlb_flushes_tables);
        self.wtlb_flushes_code = self
            .wtlb_flushes_code
            .saturating_add(other.wtlb_flushes_code);
        self.flushes_upper = self.flushes_upper.saturating_add(other.flushes_upper);
        self.flushes_overflow = self.flushes_overflow.saturating_add(other.flushes_overflow);
        self.code_drops = self.code_drops.saturating_add(other.code_drops);
        self.code_drops_nospace = self
            .code_drops_nospace
            .saturating_add(other.code_drops_nospace);
        self.block_reinstalls = self.block_reinstalls.saturating_add(other.block_reinstalls);
    }
}

/// Only a fill immediately following stabilization can rely on the engine's local table
/// watches in Parallel mode. Another walk can wait for peers and drain this engine's log.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FastFill {
    Deferred,
    Immediate,
    /// A 16-byte write may also service a clean peer revocation before publication.
    Immediate128,
}

/// S7-32 J1-0: why the write TLBs of every context are emptied (the counters of [`TurboStats`]).
/// Registering a local table or code watch only evicts the affected frame.
#[derive(Clone, Copy)]
enum WtlbFlush {
    /// A peer's code-watch revocation requires a full flush before acknowledgement.
    Code,
}

impl TurboEngine {
    pub(crate) fn memory_order(&self) -> MemoryOrder {
        self.memory_order
    }

    fn code_key(&self, rip: u64, page: u64, mode: CodeMode) -> CodeKey {
        code_key(rip, page, mode, self.memory_order)
    }

    /// Install one immutable diagnostic spec before the engine starts running.
    pub(crate) fn enable_guest_rip_hits(&mut self, spec: GuestRipHitSpec) -> bool {
        if spec.validate().is_err()
            || self.rip_hits.is_some()
            || !self.blocks.is_empty()
            || !self.singles.is_empty()
            || !self.chain_pending.is_empty()
        {
            return false;
        }
        self.rip_hits = Some(GuestRipHitRuntime::new(spec));
        true
    }

    pub(crate) fn guest_rip_hit_diagnostic_enabled(&self) -> bool {
        self.rip_hits.is_some()
    }

    #[cfg(test)]
    pub(crate) fn clear_guest_rip_hits_for_test(&mut self) {
        self.rip_hits = None;
    }

    /// Candidate metadata for the decoded prefix just compiled at `rip`. This is called only
    /// when the diagnostic is enabled; the common path performs no candidate comparisons.
    fn compiled_rip_candidates(
        &mut self,
        host_page: *const u8,
        block_len: usize,
    ) -> Option<Box<[BlockRipCandidate]>> {
        let runtime = self.rip_hits.as_mut()?;
        let mut matches = Vec::new();
        for (instruction_index, (rip, instruction, _)) in
            self.pending_decodes.iter().take(block_len).enumerate()
        {
            let Some(candidate_index) = runtime.spec.candidates.iter().position(|candidate| {
                runtime.spec.load_bias.checked_add(candidate.elf_vaddr) == Some(*rip)
            }) else {
                continue;
            };
            let candidate = &runtime.spec.candidates[candidate_index];
            let offset = (*rip & 0xfff) as usize;
            let matches_bytes = candidate.expected_bytes.len() == usize::from(instruction.length)
                && offset + candidate.expected_bytes.len() <= 4096
                // SAFETY: `host_page` points to the readable guest code page validated by the
                // fetch walk; the bounds check above keeps this exact instruction in that page.
                && unsafe {
                    std::slice::from_raw_parts(
                        host_page.add(offset),
                        candidate.expected_bytes.len(),
                    ) == candidate.expected_bytes
                };
            if matches_bytes {
                runtime.runtime_bytes_matched[candidate_index] = true;
                matches.push(BlockRipCandidate {
                    instruction_index: instruction_index as u8,
                    candidate_index: candidate_index as u8,
                });
            } else {
                runtime.runtime_bytes_mismatch[candidate_index] = true;
            }
        }
        (!matches.is_empty()).then(|| matches.into_boxed_slice())
    }

    /// Count candidates after one generated entry has returned. `retired` is a contiguous prefix
    /// of the block, including repeated resident-loop copies.
    fn record_native_rip_hits(&mut self, rip: u64, page: u64, mode: CodeMode, retired: u64) {
        if self.rip_hits.is_none() {
            return;
        }
        let key = self.code_key(rip, page, mode);
        let Some(info) = self.blocks.get(&key).or_else(|| self.singles.get(&key)) else {
            return;
        };
        let Some(candidates) = info.rip_candidates.as_deref() else {
            return;
        };
        let runtime = self.rip_hits.as_mut().expect("diagnostic checked above");
        runtime.overflowed |= record_retired_prefix_candidates(
            candidates,
            info.block_len,
            retired,
            &mut runtime.native_retired,
        );
    }

    /// Prepare a no-allocation byte check when the general step is about to run one candidate.
    pub(crate) fn guest_rip_hit_probe(&self, rip: u64) -> Option<GuestRipHitProbe> {
        let runtime = self.rip_hits.as_ref()?;
        let (candidate_index, candidate) =
            runtime
                .spec
                .candidates
                .iter()
                .enumerate()
                .find(|(_, candidate)| {
                    runtime.spec.load_bias.checked_add(candidate.elf_vaddr) == Some(rip)
                })?;
        let mut expected = [0; 15];
        expected[..candidate.expected_bytes.len()].copy_from_slice(&candidate.expected_bytes);
        Some(GuestRipHitProbe {
            candidate_index,
            length: candidate.expected_bytes.len() as u8,
            expected,
        })
    }

    pub(crate) fn record_slow_rip_hit(&mut self, probe: GuestRipHitProbe, bytes_match: bool) {
        let Some(runtime) = self.rip_hits.as_mut() else {
            return;
        };
        if bytes_match {
            runtime.runtime_bytes_matched[probe.candidate_index] = true;
            let counter = &mut runtime.slow_step_retired[probe.candidate_index];
            let (next, overflow) = counter.overflowing_add(1);
            *counter = if overflow { u64::MAX } else { next };
            runtime.overflowed |= overflow;
        } else {
            runtime.runtime_bytes_mismatch[probe.candidate_index] = true;
        }
    }

    pub(crate) fn guest_rip_hit_counts(&self) -> Option<Vec<GuestRipHitCount>> {
        self.rip_hits
            .as_ref()
            .map(|runtime| runtime.report(self.engine_index))
    }

    /// The code modes of the translated code (blocks, singles, crossings) that starts at `rip`.
    #[cfg(test)]
    pub(crate) fn code_modes_at_for_test(&self, rip: u64) -> Vec<CodeMode> {
        let mut modes: Vec<CodeMode> = self
            .blocks
            .keys()
            .chain(self.singles.keys())
            .chain(self.crossings.keys())
            .filter(|key| key.0 == rip)
            .map(|key| key.2)
            .collect();
        modes.sort_by_key(|mode| *mode as u8);
        modes.dedup();
        modes
    }

    #[cfg(test)]
    pub(crate) fn generated_words_for_test(&self) -> Vec<u32> {
        let start = self.arena.base + self.stubs_end;
        let count = (self.arena.used - self.stubs_end) / 4;
        // SAFETY: this live arena owns all initialized bytes between the stubs and used.
        unsafe { std::slice::from_raw_parts(start as *const u32, count) }.to_vec()
    }

    #[cfg(test)]
    pub(crate) fn arena_base_for_test(&self) -> usize {
        self.arena.base
    }

    /// An engine generating code into `arena`; `None` on a host whose code the engine does not
    /// emit (it emits AArch64 only) or for an arena it cannot use.
    pub(crate) fn new(arena: Box<dyn ExecutableArena>) -> Option<Box<Self>> {
        Self::new_for_vcpu_order(0, MemoryOrder::Relaxed, arena)
    }

    /// An engine generating code into the part assigned to vCPU `engine_index`.
    pub(crate) fn new_for_vcpu(
        engine_index: usize,
        arena: Box<dyn ExecutableArena>,
    ) -> Option<Box<Self>> {
        Self::new_for_vcpu_order(engine_index, MemoryOrder::Relaxed, arena)
    }

    pub(crate) fn new_for_vcpu_order(
        engine_index: usize,
        memory_order: MemoryOrder,
        arena: Box<dyn ExecutableArena>,
    ) -> Option<Box<Self>> {
        if !cfg!(target_arch = "aarch64") {
            return None;
        }
        let offsets = StateOffsets {
            gpr: std::mem::offset_of!(LongModeState, gpr) as u32,
            rip: std::mem::offset_of!(LongModeState, rip) as u32,
            rflags: std::mem::offset_of!(LongModeState, rflags) as u32,
            fs_base: std::mem::offset_of!(LongModeState, fs_base) as u32,
            gs_base: std::mem::offset_of!(LongModeState, gs_base) as u32,
        };
        // Generated code reaches the fields with scaled unsigned immediates: bytes of any GPR (the
        // high-byte registers too) below 4096, 8-byte fields 8-aligned below 32768.
        let qword = |offset: u32| offset % 8 == 0 && offset <= 32760;
        if offsets.gpr + 16 * 8 > 4095
            || ![
                offsets.gpr,
                offsets.rip,
                offsets.rflags,
                offsets.fs_base,
                offsets.gs_base,
            ]
            .into_iter()
            .all(qword)
        {
            return None;
        }
        let arena = CodeArena::new(arena)?;
        let mut rtlb = vec![EMPTY_TLB; TLB_SIZE].into_boxed_slice();
        let mut wtlb = vec![EMPTY_TLB; TLB_SIZE].into_boxed_slice();
        let mut lookup = vec![EMPTY_LOOKUP; LOOKUP_ENTRIES].into_boxed_slice();
        let ctx = Box::new(TurboCtx {
            budget: 0,
            nzcv: 0,
            pf: 0,
            af: 0,
            defined: 0,
            rtlb: rtlb.as_mut_ptr(),
            wtlb: wtlb.as_mut_ptr(),
            lookup: lookup.as_mut_ptr(),
            mem_helper: mem_helper as *const () as usize,
            env: std::ptr::null_mut(),
            status: 0,
            rep_helper: rep_helper as *const () as usize,
            selectors: [0; 6],
            rdtsc_helper: rdtsc_helper as *const () as usize,
            seg_start: 0,
            run_retired: 0,
            masked: 0,
            div_helper: div_helper as *const () as usize,
            sti_helper: sti_helper as *const () as usize,
            xmm: 0,
            cmps_helper: cmps_helper as *const () as usize,
            cmp_a: 0,
            cmp_b: 0,
            cr8: 0,
            cr8_helper: cr8_helper as *const () as usize,
            watch_pending: 0,
            stop: &NO_STOP as *const _ as usize,
            mxcsr: 0,
            mxcsr_sse: 0,
            sti_pending: 0,
            sti_mark: 0,
            control_reads: 0,
            cr0_value: 0,
            cr4_value: 0,
            scas_helper: scas_helper as *const () as usize,
            pcmpistri_helper: pcmpistri_helper as *const () as usize,
            cross128_helper: cross128_helper as *const () as usize,
            pcmpistri_memory_helper: pcmpistri_memory_helper as *const () as usize,
            port_helper: port_helper as *const () as usize,
            cr3_reads: 0,
            cr3_value: 0,
            cr2_reads: 0,
            cr2_value: 0,
            pcmpstrx_helper: pcmpstrx_helper as *const () as usize,
            pcmpstrx_memory_helper: pcmpstrx_memory_helper as *const () as usize,
            x87: 0,
            maskmov_helper: maskmov_helper as *const () as usize,
            ymm_hi: 0,
            osxsave: 0,
            xcr0_yumm: 1,
            xcr0_sse: 1,
            priv_helper: privileged_helper as *const () as usize,
            compat_string_helper: compat_string_helper as *const () as usize,
            cs_base: 1,
            cs_limit: 0,
            fs_base: 1,
            fs_limit: 0,
            gs_base: 1,
            gs_limit: 0,
            rep_consumed: 0,
            count_features: 0,
            xcr0_evex: 1,
            deferred_fpsr: 0,
            privileged: 0,
            ss_base: 1,
            ss_limit: 0,
            ds_base: 1,
            ds_limit: 0,
            es_base: 1,
            es_limit: 0,
        });
        let mut engine = Box::new(Self {
            engine_index,
            retain_upper_watches: std::env::var_os("OD_TURBO_RETAIN_UPPER_WATCHES")
                .is_some_and(|value| value == "1"),
            detached_upper_watches: StdVecDeque::new(),
            detached_upper_watch_set: StdHashSet::default(),
            watch_tables_all_hit: std::env::var_os("OD_TURBO_WATCH_TABLES_ALL_HIT")
                .is_some_and(|value| value == "1"),
            compatibility32_enabled: false,
            rip_hits: None,
            #[cfg(test)]
            test_force_full_revalidation: false,
            #[cfg(test)]
            test_force_stabilized_rep_walks: false,
            #[cfg(test)]
            test_force_duplicate_fast_fill_watch_pass: false,
            #[cfg(test)]
            test_atomic_helper_clobbers_v16: false,
            #[cfg(test)]
            test_clobber_xmm_homes_on_mem_helper: false,
            #[cfg(test)]
            test_force_resident_loop_kick: false,
            #[cfg(test)]
            test_force_code_watch_registration_on_cached_hit: false,
            #[cfg(test)]
            test_force_full_cold_fetch_revalidation: false,
            #[cfg(test)]
            test_host_budget_refusals: 0,
            memory_order,
            arena,
            short_quantum: false,
            poll_segment: poll_segment(),
            exact_run: false,
            entry: 0,
            exit_common: 0,
            lookup_stub: 0,
            slow_stub: 0,
            rdtsc_stub: 0,
            stubs_end: 0,
            ctx,
            rtlb,
            wtlb,
            rtlb_bitmap: TlbBitmap::EMPTY,
            wtlb_bitmap: TlbBitmap::EMPTY,
            mtlb: vec![EMPTY_TLB; MTLB_SIZE].into_boxed_slice(),
            lookup,
            lookup_page: vec![LookupPage(0); LOOKUP_ENTRIES].into_boxed_slice(),
            lookup_leaf: vec![u64::MAX; LOOKUP_ENTRIES].into_boxed_slice(),
            lookup_victim: vec![0; LOOKUP_SIZE].into_boxed_slice(),
            slots: (0..SLOTS).map(|_| Slot::new()).collect(),
            view: Box::new(TlbView {
                rtlb: std::ptr::null(),
                wtlb: std::ptr::null(),
                engine_index,
                paging: None,
                privilege: PrivilegeLevel::Ring0,
            }),
            stamp: 0,
            blocks: HashMap::default(),
            code_pages: HashMap::default(),
            code_bytes: HashMap::default(),
            pt_frames: HashMap::default(),
            retained_leaf_watch: None,
            table_watch_memo: TableWatchMemo::new(),
            offsets,
            paging_key: None,
            singles: HashMap::default(),
            crossings: HashMap::default(),
            page_extras: HashMap::default(),
            chain_sites: Vec::new(),
            wtlb_pages: HashMap::default(),
            upper_shadow: HashMap::default(),
            chain_pending: HashMap::default(),
            leaf_refs: HashMap::default(),
            ref_lists: Vec::new(),
            ref_compact_at: Vec::new(),
            free_lists: Vec::new(),
            last_ref: (u64::MAX, 0),
            slow_insns: HashMap::default(),
            slow_decode: None,
            assembly: None,
            pending_decodes: Vec::new(),
            last_page: u64::MAX,
            last_leaf: u64::MAX,
            stats: TurboStats::default(),
            profile: None,
            pc_map: None,
            refusal: None,
            device_error: None,
            port_error: None,
            privileged_kind: None,
            revocation_wait_error: None,
        });
        engine.emit_stubs();
        Some(engine)
    }

    fn emit_stubs(&mut self) {
        use od_jit::arm64::a64::*;
        // entry(state x0, ctx x1, code x2)
        let mut asm = Asm::new();
        asm.emit(stp_pre(29, 30, SP, -96));
        asm.emit(stp(19, 20, SP, 16));
        asm.emit(stp(21, 22, SP, 32));
        asm.emit(stp(23, 24, SP, 48));
        asm.emit(stp(25, 26, SP, 64));
        asm.emit(stp(27, 28, SP, 80));
        asm.emit(mov_sp(29, SP));
        asm.emit(mov_reg(true, 19, 0));
        asm.emit(mov_reg(true, 21, 1));
        asm.emit(str_imm(8, 31, 21, CTX_DEFERRED_FPSR));
        asm.emit(ldr_imm(8, 20, 21, CTX_BUDGET));
        asm.emit(ldr_imm(8, 22, 21, CTX_RTLB));
        asm.emit(ldr_imm(8, 23, 21, CTX_WTLB));
        asm.emit(ldr_imm(8, 24, 21, CTX_DEFINED));
        asm.emit(ldp(26, 27, 21, CTX_PF as i32));
        asm.emit(ldr_imm(8, 9, 21, CTX_NZCV));
        asm.emit(msr_nzcv(9));
        // The code address out of x2 (x2 is a pinned register), then the pinned guest registers
        // of `jit::PIN` from the state.
        asm.emit(mov_reg(true, 16, 2));
        for word in jit::pin_words(self.offsets.gpr, true) {
            asm.emit(word);
        }
        asm.emit(br(16));
        let entry_words = asm.words.len();
        // exit_common (x0 reason, x16 rip): the pinned guest registers go back to the state.
        let exit_at = entry_words;
        for word in jit::pin_words(self.offsets.gpr, false) {
            asm.emit(word);
        }
        asm.emit(str_imm(8, jit::EXIT_RIP, 19, self.offsets.rip));
        asm.emit(str_imm(8, 20, 21, CTX_BUDGET));
        asm.emit(str_imm(8, 24, 21, CTX_DEFINED));
        asm.emit(stp(26, 27, 21, CTX_PF as i32));
        asm.emit(mrs_nzcv(9));
        asm.emit(str_imm(8, 9, 21, CTX_NZCV));
        jit::emit_restore_deferred_fpsr(&mut asm);
        asm.emit(ldp(27, 28, SP, 80));
        asm.emit(ldp(25, 26, SP, 64));
        asm.emit(ldp(23, 24, SP, 48));
        asm.emit(ldp(21, 22, SP, 32));
        asm.emit(ldp(19, 20, SP, 16));
        asm.emit(ldp_post(29, 30, SP, 96));
        asm.emit(ret());
        // lookup (x0 rip)
        let lookup_at = asm.words.len();
        if self.memory_order == MemoryOrder::Tso {
            let stop = asm.label();
            asm.emit(ldr_imm(8, 10, 21, CTX_STOP));
            // LDRB W11, [X10]: the scheduler publishes the atomic byte with a SeqCst store.
            asm.emit(0x3940_0000 | (10 << 5) | 11);
            asm.cbnz_to(false, 11, stop);
            let miss = asm.label();
            asm.emit(eor_reg_shift(true, 9, 0, 0, LSR, 12));
            asm.emit(and_imm(true, 9, 9, (LOOKUP_SIZE - 1) as u64).unwrap());
            asm.emit(ldr_imm(8, 10, 21, CTX_LOOKUP));
            asm.emit(add_reg(true, 9, 10, 9, LSL, 5));
            asm.emit(ldp(10, 11, 9, 0));
            asm.emit(eor_reg(true, 10, 10, 0));
            let second = asm.label();
            asm.cbnz_to(true, 10, second);
            asm.emit(br(11));
            asm.bind(second);
            asm.emit(ldp(10, 11, 9, 16));
            asm.emit(eor_reg(true, 10, 10, 0));
            asm.cbnz_to(true, 10, miss);
            asm.emit(br(11));
            asm.bind(miss);
            asm.emit(mov_reg(true, jit::EXIT_RIP, 0));
            asm.emit(movz(true, 0, EXIT_LOOKUP as u32, 0));
            let exit_rel = exit_at as i32 - asm.words.len() as i32;
            asm.emit(b(exit_rel));
            asm.bind(stop);
            asm.emit(mov_reg(true, jit::EXIT_RIP, 0));
            asm.emit(movz(true, 0, EXIT_KICK as u32, 0));
            let exit_rel = exit_at as i32 - asm.words.len() as i32;
            asm.emit(b(exit_rel));
        } else {
            let miss = asm.label();
            asm.emit(eor_reg_shift(true, 9, 0, 0, LSR, 12));
            asm.emit(and_imm(true, 9, 9, (LOOKUP_SIZE - 1) as u64).unwrap());
            asm.emit(ldr_imm(8, 10, 21, CTX_LOOKUP));
            asm.emit(add_reg(true, 9, 10, 9, LSL, 5));
            asm.emit(ldp(10, 11, 9, 0));
            asm.emit(eor_reg(true, 10, 10, 0));
            let second = asm.label();
            asm.cbnz_to(true, 10, second);
            asm.emit(br(11));
            asm.bind(second);
            asm.emit(ldp(10, 11, 9, 16));
            asm.emit(eor_reg(true, 10, 10, 0));
            asm.cbnz_to(true, 10, miss);
            asm.emit(br(11));
            asm.bind(miss);
            asm.emit(mov_reg(true, jit::EXIT_RIP, 0));
            asm.emit(movz(true, 0, EXIT_LOOKUP as u32, 0));
            let exit_rel = exit_at as i32 - asm.words.len() as i32;
            asm.emit(b(exit_rel));
        }
        // slow stub: the lookup table entry of an untranslatable RIP (x0 rip)
        let slow_at = asm.words.len();
        asm.emit(mov_reg(true, jit::EXIT_RIP, 0));
        asm.emit(movz(true, 0, EXIT_SLOW as u32, 0));
        let exit_rel = exit_at as i32 - asm.words.len() as i32;
        asm.emit(b(exit_rel));
        // rdtsc stub: entry of an RDTSC (x0 rip)
        let rdtsc_at = asm.words.len();
        asm.emit(mov_reg(true, jit::EXIT_RIP, 0));
        asm.emit(movz(true, 0, EXIT_RDTSC as u32, 0));
        let exit_rel = exit_at as i32 - asm.words.len() as i32;
        asm.emit(b(exit_rel));
        let base = self.arena.reserve(asm.words.len()).expect("stubs fit");
        asm.finish(base).expect("stubs resolve");
        self.arena.commit(base, &asm.words);
        self.entry = base;
        self.exit_common = base + exit_at * 4;
        self.lookup_stub = base + lookup_at * 4;
        self.slow_stub = base + slow_at * 4;
        self.rdtsc_stub = base + rdtsc_at * 4;
        self.stubs_end = self.arena.used;
    }

    fn flush_write_tlb(&mut self, cause: WtlbFlush) {
        match cause {
            WtlbFlush::Code => self.stats.wtlb_flushes_code += 1,
        }
        self.wtlb_pages.clear();
        self.wtlb_bitmap.clear(&mut self.wtlb);
        for slot in &mut self.slots {
            slot.wtlb_bitmap.clear(&mut slot.wtlb);
        }
    }

    fn flush_lookup(&mut self) {
        self.lookup.fill(EMPTY_LOOKUP);
        for slot in &mut self.slots {
            slot.lookup.fill(EMPTY_LOOKUP);
        }
    }

    /// Every translation the engine cached (TLBs, lookup tables, page-table watch), in every
    /// context.
    pub(crate) fn flush_translations(&mut self, ram: &PhysicalMemory) {
        self.flush_translations_inner(ram, false);
    }

    fn flush_translations_inner(&mut self, ram: &PhysicalMemory, retain_upper: bool) {
        self.stats.flushes += 1;
        let keep = retain_upper
            && self.retain_upper_watches
            && ram.execution_mode() == crate::ExecutionMode::Parallel;
        if keep {
            const DETACHED_UPPER_WATCH_LIMIT: usize = 32;
            for (&frame, &levels) in &self.pt_frames {
                if levels & 2 != 0 {
                    debug_assert!(!self.detached_upper_watch_set.contains(&frame));
                    while self.detached_upper_watches.len() >= DETACHED_UPPER_WATCH_LIMIT {
                        if let Some(oldest) = self.detached_upper_watches.pop_front() {
                            self.detached_upper_watch_set.remove(&oldest);
                            ram.set_table_watch_for(
                                self.engine_index,
                                GuestPhysicalAddress::new(oldest << 12),
                                false,
                            );
                        }
                    }
                    self.detached_upper_watches.push_back(frame);
                    self.detached_upper_watch_set.insert(frame);
                    continue;
                }
                ram.set_table_watch_for(
                    self.engine_index,
                    GuestPhysicalAddress::new(frame << 12),
                    false,
                );
            }
        } else {
            for &frame in self
                .pt_frames
                .keys()
                .chain(self.detached_upper_watches.iter())
            {
                ram.set_table_watch_for(
                    self.engine_index,
                    GuestPhysicalAddress::new(frame << 12),
                    false,
                );
            }
            self.detached_upper_watches.clear();
            self.detached_upper_watch_set.clear();
        }
        self.rtlb_bitmap.clear(&mut self.rtlb);
        self.wtlb_bitmap.clear(&mut self.wtlb);
        self.mtlb.fill(EMPTY_TLB);
        self.wtlb_pages.clear();
        self.lookup.fill(EMPTY_LOOKUP);
        for slot in &mut self.slots {
            slot.flush();
        }
        self.pt_frames.clear();
        self.retained_leaf_watch = None;
        self.upper_shadow.clear();
        self.table_watch_memo.clear();
        self.leaf_refs.clear();
        self.ref_lists.clear();
        self.ref_compact_at.clear();
        self.free_lists.clear();
        self.last_ref = (u64::MAX, 0);
    }

    /// Bytes `[start, end)` of table frame `frame` were written: the translations through it are
    /// dropped (only those whose leaf it holds when it is a leaf table only; everything
    /// otherwise, unless the write changed nothing a walker reads).
    fn table_written(&mut self, ram: &PhysicalMemory, frame: u64, start: u64, end: u64) {
        match self.pt_frames.get(&frame).copied() {
            None => {}
            Some(levels) if levels & 2 != 0 => {
                if self.upper_write_keeps_translations(ram, frame, start, end) {
                    return;
                }
                self.stats.flushes_upper += 1;
                self.flush_translations_inner(ram, true);
            }
            Some(_) => {
                self.stats.leaf_drops += 1;
                let had_refs = self.clear_leaf_refs(frame);
                if ram.execution_mode() == crate::ExecutionMode::Parallel && had_refs {
                    if let Some(old) = self.retained_leaf_watch.replace(frame)
                        && old != frame
                        && self.pt_frames.get(&old).copied() == Some(1)
                        && !self.leaf_refs.contains_key(&old)
                    {
                        self.forget_leaf_watch(ram, old);
                    }
                } else {
                    if self.retained_leaf_watch == Some(frame) {
                        self.retained_leaf_watch = None;
                    }
                    self.forget_leaf_watch(ram, frame);
                }
            }
        }
    }

    fn forget_leaf_watch(&mut self, ram: &PhysicalMemory, frame: u64) {
        self.pt_frames.remove(&frame);
        self.table_watch_memo.forget(frame);
        ram.set_table_watch_for(
            self.engine_index,
            GuestPhysicalAddress::new(frame << 12),
            false,
        );
    }

    /// Whether the write of bytes `[start, end)` of upper-level table frame `frame` left every
    /// cached translation valid. For each entry the write overlaps, against the entry the engine
    /// last saw (`upper_shadow`): it was not present (no translation went through it), or the
    /// bits the walkers read are the same and the entry has both the accessed and the dirty bit
    /// (a walk of the general path would set neither again). The accessed and dirty bits of the
    /// shadow itself are not compared: the walkers set them without a logged write.
    fn upper_write_keeps_translations(
        &mut self,
        ram: &PhysicalMemory,
        frame: u64,
        start: u64,
        end: u64,
    ) -> bool {
        const AD: u64 = PTE_ACCESSED | PTE_DIRTY;
        if ram.execution_mode() != crate::ExecutionMode::Interleaved {
            // A writer beside the engine: the entries read here need not be the logged write.
            return false;
        }
        let Some(shadow) = self.upper_shadow.get_mut(&frame) else {
            return false;
        };
        let Some(host) = ram.ram_only_page_host_ptr(GuestPhysicalAddress::new(frame << 12)) else {
            return false;
        };
        if start >= end || end > 0x1000 {
            return false;
        }
        let first = (start / 8) as usize;
        let last = ((end - 1) / 8) as usize;
        // Decide first: the shadow changes only when every entry passes.
        let mut values = [0u64; 512];
        for index in first..=last {
            // SAFETY: an aligned u64 entry inside a host RAM page.
            let value = unsafe {
                std::sync::atomic::AtomicU64::from_ptr(host.add(index * 8).cast::<u64>())
                    .load(Ordering::Relaxed)
            };
            let seen = shadow[index];
            let same = (seen ^ value) & !(crate::page_walk::ENTRY_IGNORED | AD) == 0;
            let settled = value & PTE_PRESENT == 0 || value & AD == AD;
            if seen & PTE_PRESENT != 0 && !(same && settled) {
                return false;
            }
            values[index] = value;
        }
        shadow[first..=last].copy_from_slice(&values[first..=last]);
        true
    }

    fn lookup_arrays(&mut self, array: usize) -> (&mut [LookupEntry], &mut [u64]) {
        if self.lookup_leaf.as_ptr() as usize == array {
            return (&mut self.lookup, &mut self.lookup_leaf);
        }
        let slot = self
            .slots
            .iter_mut()
            .find(|slot| slot.lookup_leaf.as_ptr() as usize == array)
            .expect("lookup arrays live as long as their reverse index");
        (&mut slot.lookup, &mut slot.lookup_leaf)
    }

    fn compact_refs(&mut self, index: usize, frame: u64) {
        let mut refs = std::mem::take(&mut self.ref_lists[index]);
        refs.retain(|reference| reference.mark_first(self, frame));
        for reference in &refs {
            reference.unmark(self);
        }
        self.ref_compact_at[index] = MIN_COMPACTION.max(2 * refs.len());
        self.ref_lists[index] = refs;
    }

    fn note_leaf_ref(&mut self, frame: u64, reference: LeafRef) {
        if frame == u64::MAX {
            return;
        }
        let index = if self.last_ref.0 == frame {
            self.last_ref.1
        } else {
            let index = match self.leaf_refs.get(&frame) {
                Some(&index) => index,
                None => {
                    let index = match self.free_lists.pop() {
                        Some(index) => index,
                        None => {
                            self.ref_lists.push(Vec::new());
                            self.ref_compact_at.push(0);
                            (self.ref_lists.len() - 1) as u32
                        }
                    };
                    self.ref_compact_at[index as usize] = MIN_COMPACTION;
                    self.leaf_refs.insert(frame, index);
                    index
                }
            };
            self.last_ref = (frame, index);
            index
        };
        let index = index as usize;
        if self.ref_lists[index].len() >= self.ref_compact_at[index] {
            // Wait for as many new references as survived the last compaction.
            self.compact_refs(index, frame);
        }
        self.ref_lists[index].push(reference);
    }

    /// Drop only entries still using this leaf. A chain of blocks from one
    /// context needs just one array lookup, even when that context is parked.
    fn clear_leaf_refs(&mut self, frame: u64) -> bool {
        let Some(index) = self.leaf_refs.remove(&frame) else {
            return false;
        };
        if self.last_ref.0 == frame {
            self.last_ref = (u64::MAX, 0);
        }
        let mut refs = std::mem::take(&mut self.ref_lists[index as usize]);
        let had_refs = !refs.is_empty();
        let mut rest = refs.as_slice();
        while let Some((&reference, tail)) = rest.split_first() {
            match reference {
                LeafRef::Tlb(entry) => {
                    // SAFETY: the engine owns these fixed TLB arrays for the life of the list.
                    unsafe {
                        if (*entry).leaf == frame {
                            *entry = EMPTY_TLB;
                        }
                    }
                    rest = tail;
                }
                LeafRef::Lookup(array, _) => {
                    let (entries, leaves) = self.lookup_arrays(array);
                    while let Some((&LeafRef::Lookup(next, way), tail)) = rest.split_first() {
                        if next != array {
                            break;
                        }
                        let way = usize::from(way);
                        if leaves[way] == frame {
                            entries[way] = EMPTY_LOOKUP;
                        }
                        rest = tail;
                    }
                }
            }
        }
        // Keep at most one unused allocation for the next refill. The
        // free list is a stack, so the most recently freed slot is next.
        if let Some(&old) = self.free_lists.last() {
            self.ref_lists[old as usize] = Vec::new();
        }
        refs.clear();
        self.ref_lists[index as usize] = refs;
        self.free_lists.push(index);
        had_refs
    }

    /// A write TLB entry of `linear_page` for guest physical frame `frame` was filled.
    fn note_write_page(&mut self, frame: u64, linear_page: u64) {
        self.wtlb_pages.entry(frame).or_default().note(linear_page);
        if self.wtlb_pages.len() > WRITE_INDEX_LIMIT {
            let mut pages = std::mem::take(&mut self.wtlb_pages);
            pages.clear();
            let slots = self.slots.iter().map(|slot| &slot.wtlb[..]);
            for wtlb in std::iter::once(&self.wtlb[..]).chain(slots) {
                for entry in wtlb {
                    if entry.tag != u64::MAX {
                        pages
                            .entry(entry.frame & !SEEN)
                            .or_default()
                            .note(entry.tag);
                    }
                }
            }
            self.wtlb_pages = pages;
        }
    }

    /// `frame` became a table frame of an upper level: keep its entries (`upper_shadow`). Only
    /// in interleaved execution (no writer runs beside the engine) and with no logged write
    /// waiting: the entries kept are then the entries every cached translation was made from.
    fn shadow_upper(&mut self, ram: &PhysicalMemory, frame: u64) {
        if ram.execution_mode() != crate::ExecutionMode::Interleaved
            || ram.watch_pending_for(self.engine_index)
        {
            return;
        }
        let Some(host) = ram.ram_only_page_host_ptr(GuestPhysicalAddress::new(frame << 12)) else {
            return;
        };
        let mut entries = Box::new([0u64; 512]);
        for (index, entry) in entries.iter_mut().enumerate() {
            // SAFETY: an aligned u64 entry inside a host RAM page.
            *entry = unsafe {
                std::sync::atomic::AtomicU64::from_ptr(host.add(index * 8).cast::<u64>())
                    .load(Ordering::Relaxed)
            };
        }
        self.upper_shadow.insert(frame, entries);
    }

    /// Note the table frames of a walk (PML4 first; the last one holds the leaf) and watch the new
    /// ones (every committed write to them is logged by `PhysicalMemory`); `true` when one of them
    /// was not watched before. Returns the leaf frame too (`u64::MAX` without tables).
    fn watch_tables(
        &mut self,
        ram: &PhysicalMemory,
        tables: &[Option<GuestPhysicalAddress>; 4],
    ) -> (bool, u64, u64) {
        if self.watch_tables_all_hit {
            // Long64 2MiB translation: the absent fourth frame makes the third frame the leaf.
            if let [Some(first), Some(second), Some(third), None] = tables {
                let first = first.get() >> 12;
                let second = second.get() >> 12;
                let leaf = third.get() >> 12;
                if self.table_watch_memo.has_role(first, 2)
                    && self.table_watch_memo.has_role(second, 2)
                    && self.table_watch_memo.has_role(leaf, 1)
                {
                    #[cfg(test)]
                    {
                        self.table_watch_memo.hits += 3;
                    }
                    if let Some(profile) = self.profile.as_deref_mut() {
                        profile.repeated_table_watch();
                        profile.repeated_table_watch();
                        profile.repeated_table_watch();
                    }
                    return (false, leaf, 0);
                }
            }
            if let [Some(first), Some(second), Some(third), Some(fourth)] = tables {
                let first = first.get() >> 12;
                let second = second.get() >> 12;
                let third = third.get() >> 12;
                let leaf = fourth.get() >> 12;
                if self.table_watch_memo.has_role(first, 2)
                    && self.table_watch_memo.has_role(second, 2)
                    && self.table_watch_memo.has_role(third, 2)
                    && self.table_watch_memo.has_role(leaf, 1)
                {
                    #[cfg(test)]
                    {
                        self.table_watch_memo.hits += 4;
                    }
                    if let Some(profile) = self.profile.as_deref_mut() {
                        profile.repeated_table_watch();
                        profile.repeated_table_watch();
                        profile.repeated_table_watch();
                        profile.repeated_table_watch();
                    }
                    return (false, leaf, 0);
                }
            }
        }
        let count = tables.iter().flatten().count();
        let mut new = false;
        let mut leaf = u64::MAX;
        let mut sequence = 0;
        let mut fresh = [u64::MAX; 4];
        let mut upper = [u64::MAX; 4];
        for (index, table) in tables.iter().flatten().enumerate() {
            let frame = table.get() >> 12;
            let bit = if index + 1 == count { 1 } else { 2 };
            if self.table_watch_memo.has_role(frame, bit) {
                #[cfg(test)]
                {
                    self.table_watch_memo.hits += 1;
                }
                if let Some(profile) = self.profile.as_deref_mut() {
                    profile.repeated_table_watch();
                }
                leaf = frame;
                continue;
            }
            let levels = self.pt_frames.entry(frame).or_insert(0);
            if *levels == 0 && self.detached_upper_watch_set.remove(&frame) {
                self.detached_upper_watches
                    .retain(|&detached| detached != frame);
            }
            if bit == 2 && *levels & 2 == 0 {
                upper[index] = frame;
            }
            if *levels == 0 {
                new = true;
                fresh[index] = frame;
                sequence = sequence.max(ram.set_table_watch_for(
                    self.engine_index,
                    GuestPhysicalAddress::new(frame << 12),
                    true,
                ));
            } else if let Some(profile) = self.profile.as_deref_mut() {
                profile.repeated_table_watch();
            }
            *levels |= bit;
            self.table_watch_memo.remember(frame, *levels);
            leaf = frame;
        }
        for frame in upper {
            if frame != u64::MAX {
                self.shadow_upper(ram, frame);
            }
        }
        if new {
            // No write entry may point at a table frame: its writes must reach the log of
            // `PhysicalMemory`. The frame was not watched, so a store may have filled one.
            self.stats.wtlb_flushes_tables += 1;
            for frame in fresh {
                if frame == u64::MAX {
                    continue;
                }
                self.evict_write_translations(frame);
            }
        }
        (new, leaf, sequence)
    }

    /// Revoke every local write alias of a newly watched physical frame,
    /// including entries kept in inactive address spaces.
    fn evict_write_translations(&mut self, frame: u64) {
        if let Some(pages) = self.wtlb_pages.remove(&frame) {
            evict_write_frame(&mut self.wtlb, &self.wtlb_bitmap, frame, &pages);
            for slot in &mut self.slots {
                evict_write_frame(&mut slot.wtlb, &slot.wtlb_bitmap, frame, &pages);
            }
        }
    }

    fn kick_pending_peers(&self, ram: &PhysicalMemory, kick_peer: Option<&(dyn Fn(usize) + Sync)>) {
        let Some(kick_peer) = kick_peer else {
            return;
        };
        for peer in 0..crate::physical_memory::WATCH_ENGINE_COUNT {
            // An even epoch skips only the callback; the journal and acknowledgement remain
            // untouched. Every new quantum drains before executing, including after callbacks.
            if peer != self.engine_index
                && ram.watch_pending_for(peer)
                && ram.code_watch_quantum_active(peer)
            {
                kick_peer(peer);
            }
        }
    }

    /// Wait for all peers that were inside a quantum at registration to flush and acknowledge
    /// this snapshot. A waiting engine drains its own inbox while it waits, preventing mutual
    /// registrations from deadlocking.
    fn wait_for_revocation(
        &mut self,
        ram: &PhysicalMemory,
        sequence: u64,
        kick_peer: Option<&(dyn Fn(usize) + Sync)>,
    ) -> bool {
        if ram.execution_mode() != crate::ExecutionMode::Parallel || sequence == 0 {
            return true;
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            self.drain_code_watch(ram);
            self.kick_pending_peers(ram, kick_peer);
            let waiting = (0..crate::physical_memory::WATCH_ENGINE_COUNT)
                .filter(|&peer| peer != self.engine_index)
                .any(|peer| !ram.code_watch_revocation_satisfied(peer, sequence));
            if !waiting {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                let waiting: Vec<_> = (0..crate::physical_memory::WATCH_ENGINE_COUNT)
                    .filter(|&peer| {
                        peer != self.engine_index
                            && !ram.code_watch_revocation_satisfied(peer, sequence)
                    })
                    .map(|peer| {
                        let (ack, epoch) = ram.code_watch_revocation_peer_state(peer);
                        (peer, ack, epoch)
                    })
                    .collect();
                self.revocation_wait_error = Some(format!(
                    "engine {} waiting for sequence {sequence}; peers (engine, ack, epoch): {waiting:?}",
                    self.engine_index
                ));
                return false;
            }
            std::thread::yield_now();
        }
    }

    /// Stabilize a fast translation against newly discovered page-table watches. If registration
    /// forces a peer flush, rewalk before the caller can use this translation or its PTE reads.
    fn stabilize_walk(
        &mut self,
        env: &mut RunEnv<'_>,
        address: u64,
        kind: WalkKind,
    ) -> Option<FastWalk> {
        loop {
            let walk = fast_translate(env.ram, &env.paging, address, kind, env.user())?;
            let (new, _, sequence) = self.watch_tables(env.ram, &walk.tables);
            if !new {
                return Some(walk);
            }
            self.kick_pending_peers(env.ram, env.kick_peer);
            if !self.wait_for_revocation(env.ram, sequence, env.kick_peer) {
                return None;
            }
        }
    }

    /// REP preflights translations into a local vector and does not publish them in the engine's
    /// TLB or lookup cache. In Interleaved mode its subsequent table/A-D/destination checks run on
    /// the same host thread, so a temporary walk needs no persistent table watch. Parallel mode
    /// retains stabilization and peer revocation before REP uses the walk.
    fn rep_walk(&mut self, env: &mut RunEnv<'_>, address: u64, kind: WalkKind) -> Option<FastWalk> {
        #[cfg(test)]
        let interleaved_temporary_walk = env.ram.execution_mode()
            == crate::ExecutionMode::Interleaved
            && !self.test_force_stabilized_rep_walks;
        #[cfg(not(test))]
        let interleaved_temporary_walk =
            env.ram.execution_mode() == crate::ExecutionMode::Interleaved;
        if interleaved_temporary_walk {
            fast_translate(env.ram, &env.paging, address, kind, env.user())
        } else {
            self.stabilize_walk(env, address, kind)
        }
    }

    fn register_code_page(&mut self, env: &mut RunEnv<'_>, physical: GuestPhysicalAddress) -> bool {
        loop {
            // Re-visiting code on a page this engine already owns must not flush writes that
            // were filled after the original registration completed. The watch prevents new
            // write entries from being installed; the original registration did the revoke.
            if env.ram.code_watch_for(self.engine_index, physical) {
                return true;
            }
            let sequence = env
                .ram
                .set_code_watch_for(self.engine_index, physical, true);
            // Only this frame became watched locally. Peers still perform a
            // full flush before acknowledging a revocation snapshot.
            self.evict_write_translations(physical.get() >> 12);
            self.kick_pending_peers(env.ram, env.kick_peer);
            if !self.wait_for_revocation(env.ram, sequence, env.kick_peer) {
                return false;
            }
            // The wait services this engine's journal too. A code hit during that drain can
            // invalidate the just-registered page and clear its watch bit; reassert and wait
            // again before reading bytes or compiling from the page.
            if env.ram.code_watch_for(self.engine_index, physical) {
                return true;
            }
        }
    }

    /// Register a set of code pages as one stable set. Draining the journal while registering a
    /// later page may invalidate an earlier page, so ownership is checked after the last wait and
    /// the set is retried if any bit was cleared.
    fn register_code_pages(
        &mut self,
        env: &mut RunEnv<'_>,
        pages: &[GuestPhysicalAddress],
    ) -> bool {
        loop {
            for &page in pages {
                if !self.register_code_page(env, page) {
                    return false;
                }
            }
            if pages
                .iter()
                .all(|&page| env.ram.code_watch_for(self.engine_index, page))
            {
                return true;
            }
        }
    }

    /// The emitted prefix and the saved decodes both start at the requested RIP.
    /// Compatibility mode saves no decodes. In long mode the decoder can go beyond
    /// the emitted prefix (a rejected instruction or a retry with a shorter prefix).
    /// Every saved instruction must be covered by the code watch as well.
    fn keep_decodes(&mut self, page: u64, start_rip: u64, compiled: &jit::Compiled) {
        let start = start_rip & 0xfff;
        let mut end = match compiled {
            jit::Compiled::Block(_, _, len) => start + len,
            _ => start,
        };
        for &(rip, instruction, _) in &self.pending_decodes {
            let next = (rip & 0xfff) + u64::from(instruction.length);
            if next <= 0x1000 {
                if self.slow_insns.insert((rip, page), instruction).is_none() {
                    self.page_extras.entry(page).or_default().push(rip);
                }
                end = end.max(next);
            }
        }
        self.pending_decodes.clear();
        self.mark_code(page, start, end - start);
        self.code_pages.entry(page).or_default();
    }

    /// Masks for the nonempty parts of a byte range within one physical code page.
    fn code_masks(offset: u64, len: u64) -> impl Iterator<Item = (usize, u64)> {
        let end = (offset + len).min(4096);
        let mut byte = offset;
        std::iter::from_fn(move || {
            if byte >= end {
                return None;
            }
            let word = (byte / 64) as usize;
            let bit = byte % 64;
            let take = (64 - bit).min(end - byte);
            byte += take;
            Some((word, (u64::MAX >> (64 - take)) << bit))
        })
    }

    fn mark_code(&mut self, page: u64, offset: u64, len: u64) {
        let map = self
            .code_bytes
            .entry(page)
            .or_insert_with(|| Box::new([0; 64]));
        for (word, mask) in Self::code_masks(offset, len) {
            map[word] |= mask;
        }
    }

    /// Whether the bytes `[offset, offset + len)` of `page` (clipped to the page) hold code.
    fn overlaps_code(&self, page: u64, offset: u64, len: u64) -> bool {
        let Some(map) = self.code_bytes.get(&page) else {
            return false;
        };
        Self::code_masks(offset, len).any(|(word, mask)| map[word] & mask != 0)
    }

    /// A write of `[address, address + len)` (guest physical): drop the blocks it changes.
    fn note_code_write(&mut self, ram: &PhysicalMemory, address: u64, len: u64) {
        self.stats.code_writes += 1;
        if len == 0 {
            return;
        }
        let first = address >> 12;
        let last = (address + len - 1) >> 12;
        for page in first..=last {
            if !self.code_bytes.contains_key(&page) {
                continue;
            }
            let start = if page == first { address & 0xfff } else { 0 };
            let end = if page == last {
                ((address + len - 1) & 0xfff) + 1
            } else {
                4096
            };
            if self.overlaps_code(page, start, end - start) {
                self.invalidate_code_page(ram, page);
            }
        }
    }

    /// Drop the blocks of physical page `page` (its bytes changed).
    fn invalidate_code_page(&mut self, ram: &PhysicalMemory, page: u64) {
        self.code_bytes.remove(&page);
        // The sites wait in code of this page, dropped below with their targets.
        self.chain_pending.remove(&page);
        if let Some(keys) = self.code_pages.remove(&page) {
            self.stats.code_invalidations += 1;
            for key in keys {
                self.blocks.remove(&key);
                self.crossings.remove(&key);
                self.drop_lookup_of(key.0, key.1);
            }
        }
        if let Some(rips) = self.page_extras.remove(&page) {
            for rip in rips {
                for mode in CodeMode::ALL {
                    self.singles.remove(&self.code_key(rip, page, mode));
                }
                self.slow_insns.remove(&(rip, page));
                self.drop_lookup_of(rip, page);
            }
        }
        ram.set_code_watch_for(
            self.engine_index,
            GuestPhysicalAddress::new(page << 12),
            false,
        );
    }

    /// Flush write translations before acknowledging a captured code-watch revocation.
    fn drain_code_watch_revocation(&mut self, ram: &PhysicalMemory) -> bool {
        let Some(sequence) = ram.code_watch_revocation_snapshot(self.engine_index) else {
            return false;
        };
        let _ = ram.take_code_watch_revocations(self.engine_index);
        self.stats.revocations_drained += 1;
        // A peer began watching a page after this engine may have installed a stale write
        // translation. A full write-TLB flush covers the active and every inactive slot;
        // acknowledge only after those arrays are empty.
        self.flush_write_tlb(WtlbFlush::Code);
        ram.acknowledge_code_watch_revocation(self.engine_index, sequence);
        true
    }

    /// Writes `PhysicalMemory` logged to watched pages since the last call (by the general step,
    /// devices, DMA, any run without the engine): drop the translations through written table
    /// frames and the blocks of written code.
    pub(crate) fn drain_code_watch(&mut self, ram: &PhysicalMemory) {
        self.drain_code_watch_revocation(ram);
        if let Some((ranges, overflowed)) = ram.take_code_watch_hits_for(self.engine_index) {
            if overflowed {
                // More writes than the log keeps: what they changed is unknown, start over.
                self.stats.flushes_overflow += 1;
                self.drop_code(ram);
                self.flush_translations(ram);
                return;
            }
            for (address, len) in ranges {
                if len == 0 {
                    continue;
                }
                let first = address >> 12;
                let last = (address + len - 1) >> 12;
                for page in first..=last {
                    if self.pt_frames.contains_key(&page) {
                        let start = if page == first { address & 0xfff } else { 0 };
                        let end = if page == last {
                            ((address + len - 1) & 0xfff) + 1
                        } else {
                            0x1000
                        };
                        self.table_written(ram, page, start, end);
                    }
                }
                self.note_code_write(ram, address, len);
            }
        }
    }

    fn check_paging(&mut self, state: &LongModeState, paging: &Long64ProbeConfig, mode: CodeMode) {
        let key = SlotKey {
            paging: *paging,
            ac: state.rflags & (1 << 18) != 0,
            cpl: cpl_of(state),
            mode,
        };
        if self.paging_key == Some(key) {
            return;
        }
        self.stamp += 1;
        let index = match self.slots.iter().position(|slot| slot.key == Some(key)) {
            Some(index) => index,
            None => {
                // The least recently used context gives way.
                let index = (0..SLOTS)
                    .min_by_key(|&index| self.slots[index].stamp)
                    .unwrap_or(0);
                self.slots[index].flush();
                self.slots[index].key = Some(key);
                self.stats.slot_misses += 1;
                index
            }
        };
        let slot = &mut self.slots[index];
        std::mem::swap(&mut self.rtlb, &mut slot.rtlb);
        std::mem::swap(&mut self.wtlb, &mut slot.wtlb);
        std::mem::swap(&mut self.rtlb_bitmap, &mut slot.rtlb_bitmap);
        std::mem::swap(&mut self.wtlb_bitmap, &mut slot.wtlb_bitmap);
        std::mem::swap(&mut self.mtlb, &mut slot.mtlb);
        std::mem::swap(&mut self.lookup, &mut slot.lookup);
        std::mem::swap(&mut self.lookup_page, &mut slot.lookup_page);
        std::mem::swap(&mut self.lookup_leaf, &mut slot.lookup_leaf);
        std::mem::swap(&mut self.lookup_victim, &mut slot.lookup_victim);
        let previous = self.paging_key;
        self.paging_key = slot.key;
        slot.key = previous;
        slot.stamp = self.stamp;
        self.ctx.rtlb = self.rtlb.as_mut_ptr();
        self.ctx.wtlb = self.wtlb.as_mut_ptr();
        self.ctx.lookup = self.lookup.as_mut_ptr();
        self.stats.slot_switches += 1;
        self.sync_view();
    }

    fn lookup_index(&self, rip: u64) -> Option<usize> {
        let base = (((rip ^ (rip >> 12)) as usize) & (LOOKUP_SIZE - 1)) * LOOKUP_WAYS;
        (base..base + LOOKUP_WAYS).find(|&index| self.lookup[index].rip == rip)
    }

    fn install(&mut self, rip: u64, code: usize, page: u64, block_len: u8) {
        let set = ((rip ^ (rip >> 12)) as usize) & (LOOKUP_SIZE - 1);
        let base = set * LOOKUP_WAYS;
        let ways = &self.lookup[base..base + LOOKUP_WAYS];
        let way = ways
            .iter()
            .position(|entry| entry.rip == rip)
            .or_else(|| ways.iter().position(|entry| entry.rip == EMPTY_LOOKUP_RIP))
            .unwrap_or_else(|| {
                let victim = self.lookup_victim[set] as usize;
                self.lookup_victim[set] ^= 1;
                victim
            });
        let index = base + way;
        // Each live entry has a reverse reference to this slot, independent
        // of RIP. An empty slot may still contain a stale leaf after a flush.
        let indexed =
            self.lookup[index].rip != EMPTY_LOOKUP_RIP && self.lookup_leaf[index] == self.last_leaf;
        self.lookup[index] = LookupEntry {
            rip,
            code: code as u64,
        };
        self.lookup_page[index] = LookupPage::new(page, block_len);
        if !indexed {
            self.lookup_leaf[index] = self.last_leaf;
            let reference = LeafRef::Lookup(self.lookup_leaf.as_ptr() as usize, index as u16);
            self.note_leaf_ref(self.last_leaf, reference);
        }
        if code == self.rdtsc_stub {
            self.page_extras.entry(page).or_default().push(rip);
        }
    }

    /// Record why a known block had to be reinstalled in the active lookup table. These
    /// diagnostics are profile-only; the production path without `--turbo-profile` does not
    /// inspect or update the extra counters.
    fn note_block_reinstall(&mut self, rip: u64, interleaved_fast: bool) {
        if self.profile.is_none() {
            return;
        }
        let base = (((rip ^ (rip >> 12)) as usize) & (LOOKUP_SIZE - 1)) * LOOKUP_WAYS;
        let ways = &self.lookup[base..base + LOOKUP_WAYS];
        let same = ways.iter().any(|entry| entry.rip == rip);
        let empty = !same && ways.iter().any(|entry| entry.rip == EMPTY_LOOKUP_RIP);
        if let Some(profile) = self.profile.as_deref_mut() {
            profile.block_reinstall(!same && !empty, empty, interleaved_fast);
        }
    }

    /// Every translated block, single and remembered decode (the code cache starts empty).
    fn drop_code(&mut self, ram: &PhysicalMemory) {
        self.stats.code_drops += 1;
        if let Some(map) = self.pc_map.as_deref_mut() {
            map.reset();
        }
        self.arena.reset(self.stubs_end);
        self.blocks.clear();
        self.crossings.clear();
        self.singles.clear();
        self.code_bytes.clear();
        self.slow_insns.clear();
        self.page_extras.clear();
        self.chain_sites.clear();
        self.chain_pending.clear();
        for page in self.code_pages.keys() {
            ram.set_code_watch_for(
                self.engine_index,
                GuestPhysicalAddress::new(page << 12),
                false,
            );
        }
        self.code_pages.clear();
        self.slow_decode = None;
        self.flush_lookup();
    }

    /// Forget everything the engine derived from guest memory and paging: guest memory changed
    /// without passing through the engine (a platform reset, a restored snapshot).
    pub(crate) fn reset(&mut self, ram: &PhysicalMemory) {
        // Writes logged before the reset concern code that is dropped below.
        let _ = ram.take_code_watch_hits_for(self.engine_index);
        self.drop_code(ram);
        self.flush_translations(ram);
        for slot in &mut self.slots {
            slot.key = None;
        }
        self.paging_key = None;
        self.last_page = u64::MAX;
        self.last_leaf = u64::MAX;
        self.device_error = None;
        self.refusal = None;
        self.revocation_wait_error = None;
        self.sync_view();
    }

    /// Overwrite the first word of the lookup path at `site` with a branch to `code`.
    fn patch_link(&mut self, site: usize, code: usize) {
        let words = (code as i64 - site as i64) / 4;
        debug_assert!((-(1 << 25)..(1 << 25)).contains(&words));
        self.arena.patch(site, od_jit::arm64::a64::b(words as i32));
    }

    /// Link the sites of the last translation, code of physical page `page` in `mode`: a site
    /// whose target block exists branches to it now, the others wait for it.
    fn link_sites(&mut self, page: u64, mode: CodeMode) {
        let sites = std::mem::take(&mut self.chain_sites);
        for &(site, target) in &sites {
            let key = self.code_key(target, page, mode);
            match self.blocks.get(&key).map(|info| info.code) {
                Some(code) if code != self.slow_stub && code != self.rdtsc_stub => {
                    self.patch_link(site, code);
                }
                Some(_) => {}
                None => {
                    self.chain_pending
                        .entry(page)
                        .or_default()
                        .entry((target, mode))
                        .and_modify(|sites| sites.push(site))
                        .or_insert(PendingLinks::One(site));
                }
            }
        }
        self.chain_sites = sites;
        self.chain_sites.clear();
    }

    /// The block `(rip, page, mode)` got its code: the sites that waited for it branch to it.
    fn resolve_links(&mut self, rip: u64, page: u64, mode: CodeMode, code: usize) {
        let Some(pending) = self.chain_pending.get_mut(&page) else {
            return;
        };
        if let Some(sites) = pending.remove(&(rip, mode)) {
            for &site in sites.as_slice() {
                self.patch_link(site, code);
            }
        }
    }

    /// Drop the lookup entries (of every context) of the block `(rip, page)`.
    fn drop_lookup_of(&mut self, rip: u64, page: u64) {
        let base = (((rip ^ (rip >> 12)) as usize) & (LOOKUP_SIZE - 1)) * LOOKUP_WAYS;
        for index in base..base + LOOKUP_WAYS {
            if self.lookup[index].rip == rip && self.lookup_page[index].page() == page {
                self.lookup[index] = EMPTY_LOOKUP;
            }
            for slot in &mut self.slots {
                if slot.lookup[index].rip == rip && slot.lookup_page[index].page() == page {
                    slot.lookup[index] = EMPTY_LOOKUP;
                }
            }
        }
    }

    /// The code for `rip`: an existing block, a fresh one, or the slow/RDTSC stub. `None` when
    /// the fetch itself needs the general path (a fault, not RAM).
    fn code_for(&mut self, env: &mut RunEnv<'_>, rip: u64) -> Option<usize> {
        self.stats.lookups += 1;
        if let Some(walk) = self.stabilize_walk(env, rip, WalkKind::Fetch)
            && apply_ad(&walk, false)
        {
            // One host thread owns all writers in Interleaved mode. The walk already
            // watches every table and revokes stale write aliases. Registering code
            // cannot wait for peers or drain the journal here, so the same translation
            // is valid on a miss too. Cached blocks retain their original code watch.
            #[cfg(test)]
            let stable_interleaved = env.ram.execution_mode() == crate::ExecutionMode::Interleaved
                && !self.test_force_full_revalidation;
            #[cfg(not(test))]
            let stable_interleaved = env.ram.execution_mode() == crate::ExecutionMode::Interleaved;
            if stable_interleaved {
                let physical = GuestPhysicalAddress::new(walk.physical);
                let page = walk.physical >> 12;
                let key = self.code_key(rip, page, env.mode);
                self.last_leaf = walk.leaf_frame()?;
                if let Some(info) = self.blocks.get(&key) {
                    let (code, block_len) = (info.code, info.block_len);
                    #[cfg(test)]
                    if self.test_force_code_watch_registration_on_cached_hit
                        && !self.register_code_pages(env, &[physical])
                    {
                        return None;
                    }
                    self.note_block_reinstall(rip, true);
                    self.stats.block_reinstalls += 1;
                    self.install(rip, code, page, block_len);
                    return Some(code);
                }
                if !self.register_code_page(env, physical) {
                    return None;
                }
                return self.compile_for_physical(env, rip, physical, walk.host_page, key);
            }
            return self.code_for_stable_fetch(env, rip, &walk);
        }
        // Only the tracked fallback lacks a stabilized translation.
        let (physical, tables) = Self::tracked_fetch(env, rip)?;
        env.ram
            .ram_frame(GuestPhysicalAddress::new(physical.get() & !0xfff))?;
        let (_, _, sequence) = self.watch_tables(env.ram, &tables);
        if sequence != 0 {
            self.kick_pending_peers(env.ram, env.kick_peer);
            if !self.wait_for_revocation(env.ram, sequence, env.kick_peer) {
                return None;
            }
            // The translation and page-table reads that produced it predate the peer flush.
            return self.code_for(env, rip);
        }
        let stable = self.stabilize_walk(env, rip, WalkKind::Fetch)?;
        if stable.physical >> 12 != physical.get() >> 12 || stable.tables != tables {
            return self.code_for(env, rip);
        }
        self.code_for_stable_fetch(env, rip, &stable)
    }

    fn tracked_fetch(
        env: &RunEnv<'_>,
        rip: u64,
    ) -> Option<(GuestPhysicalAddress, [Option<GuestPhysicalAddress>; 4])> {
        let request = TrackedAccessRequest {
            instruction_rip: rip,
            address: GuestLinearAddress::new(rip),
            context: env.context,
            operation: RamAccessOperation::Fetch,
        };
        let report = crate::page_walk::access_long64_2m_ram(env.ram, &env.paging, request, |_| {});
        report.outcome.ok()?;
        crate::page_walk::data_translation_of_walk_trace(
            &report.trace,
            GuestLinearAddress::new(rip),
        )
    }

    /// The fetch already watched its tables and waited for any resulting
    /// revocation. Registering the code page may wait again and drain the
    /// journal, so always recheck the translation and ownership afterwards.
    /// Some(false) means the caller must restart from a fresh fetch.
    fn confirm_code_fetch(
        &mut self,
        env: &mut RunEnv<'_>,
        rip: u64,
        walk: &FastWalk,
    ) -> Option<bool> {
        let physical = GuestPhysicalAddress::new(walk.physical);
        let owned = env.ram.code_watch_for(self.engine_index, physical);
        if !owned && !self.register_code_page(env, physical) {
            return None;
        }
        let final_walk = fast_translate(env.ram, &env.paging, rip, WalkKind::Fetch, env.user())?;
        if final_walk.physical != walk.physical || final_walk.tables != walk.tables {
            return Some(false);
        }
        // Only this engine can drop its table watches. With an existing
        // code watch we did not drain or wait, and the table path is identical.
        if !owned {
            let (_, _, sequence) = self.watch_tables(env.ram, &final_walk.tables);
            if sequence != 0 {
                self.kick_pending_peers(env.ram, env.kick_peer);
                if !self.wait_for_revocation(env.ram, sequence, env.kick_peer) {
                    return None;
                }
                return Some(false);
            }
        }
        Some(env.ram.code_watch_for(self.engine_index, physical))
    }

    fn code_for_stable_fetch(
        &mut self,
        env: &mut RunEnv<'_>,
        rip: u64,
        walk: &FastWalk,
    ) -> Option<usize> {
        if !self.confirm_code_fetch(env, rip, walk)? {
            return self.code_for(env, rip);
        }
        self.last_leaf = walk.leaf_frame()?;
        let physical = GuestPhysicalAddress::new(walk.physical);
        let page = physical.get() >> 12;
        let mode = env.mode;
        let key = self.code_key(rip, page, mode);
        if let Some(info) = self.blocks.get(&key) {
            let (code, block_len) = (info.code, info.block_len);
            self.note_block_reinstall(rip, false);
            self.stats.block_reinstalls += 1;
            self.install(rip, code, page, block_len);
            return Some(code);
        }
        self.compile_for_physical(env, rip, physical, walk.host_page, key)
    }

    fn compile_for_physical(
        &mut self,
        env: &mut RunEnv<'_>,
        rip: u64,
        physical: GuestPhysicalAddress,
        host_page: *mut u8,
        key: CodeKey,
    ) -> Option<usize> {
        let page = physical.get() >> 12;
        let mode = env.mode;
        let packed32_mxcsr_hint = if env.fp_sse_declared {
            env.fp
                .map(|fp| {
                    // SAFETY: `RunEnv::fp` points to the live `GuestFpState` at its stable address
                    // for this run. No active `Ref`/`RefMut` borrow spans this synchronous read,
                    // and no other vCPU mutates the object concurrently. Only the copied boolean
                    // hint escapes; the raw pointer is not retained by the compiler.
                    unsafe { (*fp).sse.mxcsr & !0x3f == 0x9fc0 }
                })
                .unwrap_or(false)
        } else {
            false
        };
        let compiled = jit::compile(
            self,
            rip,
            page,
            host_page as *const u8,
            env.context,
            mode,
            packed32_mxcsr_hint,
        );
        let rip_candidates = match &compiled {
            jit::Compiled::Block(_, instructions, _) => {
                self.compiled_rip_candidates(host_page, *instructions)
            }
            _ => None,
        };
        self.keep_decodes(page, rip, &compiled);
        let mut block_len = 0;
        let code = match compiled {
            jit::Compiled::Block(code, instructions, _) => {
                block_len = instructions as u8;
                self.stats.compiled_blocks += 1;
                self.stats.compiled_instructions += instructions as u64;
                self.blocks.insert(
                    key,
                    BlockInfo {
                        code,
                        page,
                        block_len,
                        rip_candidates,
                    },
                );
                self.code_pages.entry(page).or_default().push(key);
                self.link_sites(page, mode);
                self.resolve_links(rip, page, mode, code);
                code
            }
            jit::Compiled::Slow => {
                // Remembered like a block, so that a flush of the lookup table does not
                // translate it again. Sites that wait for it keep their lookup path.
                if let Some(pending) = self.chain_pending.get_mut(&page) {
                    pending.remove(&(rip, mode));
                }
                self.blocks.insert(
                    key,
                    BlockInfo {
                        code: self.slow_stub,
                        page,
                        block_len: 0,
                        rip_candidates: None,
                    },
                );
                self.code_pages.entry(page).or_default().push(key);
                self.slow_stub
            }
            jit::Compiled::Rdtsc => self.rdtsc_stub,
            jit::Compiled::Crossing => match self.crossing_block(env, rip, physical) {
                Some(code) => code,
                None => self.slow_stub,
            },
            jit::Compiled::NoSpace => {
                // Start over with an empty code cache.
                self.stats.code_drops_nospace += 1;
                self.drop_code(env.ram);
                return None;
            }
        };
        self.install(rip, code, page, block_len);
        Some(code)
    }

    /// A block of the one instruction at `rip` (for a budget smaller than the block there).
    fn single_for(&mut self, env: &mut RunEnv<'_>, rip: u64) -> Option<usize> {
        let (walk, physical) = loop {
            self.stats.singles += 1;
            let walk = self.stabilize_walk(env, rip, WalkKind::Fetch)?;
            // Preserve the tracked fetch and its Accessed writes. If a peer
            // remapped the instruction in between, watch the new path first.
            let (physical, tables) = Self::tracked_fetch(env, rip)?;
            if walk.physical >> 12 == physical.get() >> 12
                && walk.tables == tables
                && self.confirm_code_fetch(env, rip, &walk)?
            {
                break (walk, physical);
            }
            // A peer racing the fetch must not keep a kicked vCPU retrying.
            if env
                .native_stop
                .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
            {
                return None;
            }
        };
        let page = walk.physical >> 12;
        let mode = env.mode;
        let key = self.code_key(rip, page, mode);
        if let Some(info) = self.singles.get(&key) {
            return Some(info.code);
        }
        let host_page = walk.host_page;
        let compiled = jit::compile_limited(
            self,
            rip,
            page,
            host_page as *const u8,
            env.context,
            mode,
            1,
            None,
        );
        let rip_candidates = match &compiled {
            jit::Compiled::Block(_, _, _) => self.compiled_rip_candidates(host_page, 1),
            _ => None,
        };
        self.keep_decodes(page, rip, &compiled);
        match compiled {
            jit::Compiled::Block(code, _, _) => {
                self.singles.insert(
                    key,
                    BlockInfo {
                        code,
                        page,
                        block_len: 1,
                        rip_candidates,
                    },
                );
                self.page_extras.entry(page).or_default().push(rip);
                self.code_pages.entry(page).or_default();
                self.link_sites(page, mode);
                Some(code)
            }
            jit::Compiled::Slow => None,
            jit::Compiled::NoSpace => {
                // Start over with an empty code cache (the next lookup translates again).
                self.stats.code_drops_nospace += 1;
                self.drop_code(env.ram);
                None
            }
            jit::Compiled::Crossing => self.crossing_block(env, rip, physical),
            jit::Compiled::Rdtsc => Some(self.rdtsc_stub_for(rip)),
        }
    }

    /// A block of the one instruction at `rip` whose bytes continue on the next page.
    fn crossing_block(
        &mut self,
        env: &mut RunEnv<'_>,
        rip: u64,
        physical: GuestPhysicalAddress,
    ) -> Option<usize> {
        // ISSUE-858: an instruction crossing the top page has no next page
        // inside the address space; refusing leaves the fetch to the
        // general step instead of walking linear page 0.
        let next_linear = (rip | 0xfff).checked_add(1)?;
        let report = crate::page_walk::fetch_crossing_long64_2m_ram(
            env.ram,
            &env.paging,
            rip,
            GuestLinearAddress::new(next_linear),
            env.context,
        );
        report.outcome.ok()?;
        let (next_physical, tables) = crate::page_walk::data_translation_of_walk_trace(
            &report.trace,
            GuestLinearAddress::new(next_linear),
        )?;
        let (_, _, sequence) = self.watch_tables(env.ram, &tables);
        if sequence != 0 {
            self.kick_pending_peers(env.ram, env.kick_peer);
            if !self.wait_for_revocation(env.ram, sequence, env.kick_peer) {
                return None;
            }
            return self.code_for(env, rip);
        }
        // A crossing block depends on two translations; its lookup entry names the leaf of the
        // first, so any write to the second's leaf table drops all translations (as a write to an
        // upper level does).
        if let Some(frame) = tables.iter().flatten().last() {
            let frame = frame.get() >> 12;
            let levels = self.pt_frames.entry(frame).or_insert(0);
            *levels |= 2;
            self.table_watch_memo.remember(frame, *levels);
        }
        let page = physical.get() >> 12;
        let next_page = next_physical.get() >> 12;
        let first_stable = self.stabilize_walk(env, rip, WalkKind::Fetch)?;
        let next_stable = self.stabilize_walk(env, next_linear, WalkKind::Fetch)?;
        if first_stable.physical >> 12 != physical.get() >> 12
            || next_stable.physical >> 12 != next_physical.get() >> 12
            || next_stable.tables != tables
        {
            return self.code_for(env, rip);
        }
        if !self.register_code_pages(env, &[physical, next_physical]) {
            return None;
        }
        let final_first = fast_translate(env.ram, &env.paging, rip, WalkKind::Fetch, env.user())?;
        let final_next = fast_translate(
            env.ram,
            &env.paging,
            next_linear,
            WalkKind::Fetch,
            env.user(),
        )?;
        let (new_first, _, first_sequence) = self.watch_tables(env.ram, &final_first.tables);
        let (new_next, _, next_sequence) = self.watch_tables(env.ram, &final_next.tables);
        let sequence = first_sequence.max(next_sequence);
        if new_first || new_next {
            self.kick_pending_peers(env.ram, env.kick_peer);
            if !self.wait_for_revocation(env.ram, sequence, env.kick_peer) {
                return None;
            }
            return self.code_for(env, rip);
        }
        if final_first.physical >> 12 != physical.get() >> 12
            || final_next.physical >> 12 != next_physical.get() >> 12
            || final_first.tables != first_stable.tables
            || final_next.tables != tables
            || !env.ram.code_watch_for(self.engine_index, physical)
            || !env.ram.code_watch_for(self.engine_index, next_physical)
        {
            return self.code_for(env, rip);
        }
        let mode = env.mode;
        // A block translated before for the same two physical pages (the walk above is made on
        // every install, so a changed second translation is never missed).
        let key = self.code_key(rip, page, mode);
        if let Some(&(known_next, code)) = self.crossings.get(&key)
            && known_next == next_page
        {
            return Some(code);
        }
        let host = env.ram.ram_page_host_ptr(physical)?;
        let next_host = env.ram.ram_page_host_ptr(next_physical)?;
        let compiled = jit::compile_limited(
            self,
            rip,
            page,
            host as *const u8,
            env.context,
            mode,
            1,
            Some(next_host as *const u8),
        );
        self.pending_decodes.clear();
        let code = match compiled {
            jit::Compiled::Block(code, _, _) => code,
            jit::Compiled::NoSpace => {
                // Start over with an empty code cache (the next lookup translates again).
                self.stats.code_drops_nospace += 1;
                self.drop_code(env.ram);
                return None;
            }
            _ => return None,
        };
        // Both pages hold its bytes: the tail of the first, the head of the second.
        let offset = rip & 0xfff;
        self.mark_code(page, offset, 0x1000 - offset);
        self.mark_code(next_page, 0, 16);
        for (p, phys) in [(page, physical), (next_page, next_physical)] {
            let keys = self.code_pages.entry(p).or_default();
            if !keys.contains(&key) {
                keys.push(key);
            }
            let _ = (p, phys);
        }
        // Both physical pages were registered and rechecked before compilation.
        // Their watches already exclude write translations in every context.
        self.crossings.insert(key, (next_page, code));
        self.stats.compiled_blocks += 1;
        Some(code)
    }

    fn rdtsc_stub_for(&self, _rip: u64) -> usize {
        self.rdtsc_stub
    }

    /// The engine's TLBs for the general path's adapter.
    pub(crate) fn tlbs(&mut self) -> *const TlbView {
        self.sync_view();
        &*self.view
    }

    fn sync_view(&mut self) {
        self.view.rtlb = self.rtlb.as_ptr();
        self.view.wtlb = self.wtlb.as_ptr();
        self.view.engine_index = self.engine_index;
        self.view.paging = self.paging_key.map(|key| key.paging);
        // Without a key the view has no paging and answers nothing.
        self.view.privilege = match self.paging_key {
            Some(key) if key.cpl == 3 => PrivilegeLevel::Ring3,
            _ => PrivilegeLevel::Ring0,
        };
    }

    /// The decode of the instruction at `rip` the last run ended before, if the engine has it.
    pub(crate) fn take_slow_decode(
        &mut self,
        rip: u64,
    ) -> Option<(u64, od_isa::long_decode::Instruction)> {
        match self.slow_decode.take() {
            Some((at, instruction)) if at == rip => Some((at, instruction)),
            _ => None,
        }
    }

    /// The loop runs one general step at `state.rip` (an instruction the engine leaves to it).
    pub(crate) fn note_general_step(&mut self, state: &LongModeState) {
        self.stats.general_steps += 1;
        if let Some(profile) = self.profile.as_deref_mut() {
            profile.general_step(state.rip, cpl_of(state));
        }
    }

    pub(crate) fn note_compatibility32_retired(&mut self, count: u64) {
        self.stats.compatibility32_retired =
            self.stats.compatibility32_retired.saturating_add(count);
    }

    /// S7-32: the error of the device access the last run ended with ([`TurboExit::DeviceError`]).
    pub(crate) fn take_device_error(&mut self) -> Option<crate::page_walk::TrackedAccessError> {
        self.device_error.take()
    }

    /// REG-PIN stage 10: the error of the port access the last run ended with
    /// ([`TurboExit::PortIo`]).
    pub(crate) fn take_port_error(&mut self) -> Option<crate::BusAccessError> {
        self.port_error.take()
    }

    /// TURBO_GEEKBENCH T6/T7/T8: the machine effect of the privileged instruction the last
    /// run retired, for the set loop to apply as after the general step.
    pub(crate) fn take_privileged_kind(&mut self) -> Option<PrivilegedKind> {
        self.privileged_kind.take()
    }

    pub(crate) fn take_revocation_wait_error(&mut self) -> Option<String> {
        self.revocation_wait_error.take()
    }

    /// S7-32: profile the slow exits from now on (reported by [`Self::report`]).
    pub(crate) fn enable_profile(&mut self, has_peer_vcpus: bool) {
        if self.profile.is_none() {
            self.profile = Some(Box::new(SlowProfile::new(has_peer_vcpus)));
            if let Some(path) = std::env::var_os("OD_TURBO_PC_MAP_OUT") {
                self.pc_map = Some(Box::new(pc_map::PcMap::new(path.into())));
            }
        }
    }

    /// Enable the HDR slow-window diagnostic, including guest MXCSR control observations.
    pub(crate) fn enable_hdr_window_profile(&mut self) {
        self.enable_profile(false);
        if let Some(profile) = self.profile.as_deref_mut() {
            profile.enable_mxcsr("hdr");
        }
    }

    pub(crate) fn enable_object_remover_window_profile(&mut self) {
        self.enable_profile(false);
        if let Some(profile) = self.profile.as_deref_mut() {
            profile.enable_mxcsr("object-remover");
        }
    }

    pub(crate) fn profile_is_enabled(&self) -> bool {
        self.profile.is_some() || self.pc_map.is_some()
    }

    /// Snapshot existing publication history without mutating the engine or map.
    pub(crate) fn snapshot_pc_map(&self) -> Option<String> {
        self.pc_map.as_ref().map(|map| {
            map.serialize(
                self.engine_index,
                self.arena.base,
                self.arena.size,
                self.arena.base + self.stubs_end,
            )
        })
    }

    pub(crate) fn snapshot_pc_detail(&self) -> Option<(u64, Option<String>)> {
        let map = self.pc_map.as_ref()?;
        Some((
            map.detail_target()?,
            map.has_valid_detail()
                .then(|| map.serialize_details(self.engine_index)),
        ))
    }

    pub(crate) fn has_profile_and_pc_map(&self) -> bool {
        self.profile.is_some() && self.pc_map.is_some()
    }

    pub(crate) fn pc_map_has_detail_target(&self) -> bool {
        self.pc_map
            .as_ref()
            .is_some_and(|map| map.detail_target().is_some())
    }

    pub(crate) fn pc_map_checkpoint(&self) -> Option<(u128, u64, u64, u128, usize, usize)> {
        self.pc_map.as_ref().map(|map| {
            let (mono, next_seq, generation, anchor_wall) = map.checkpoint();
            (
                mono,
                next_seq,
                generation,
                anchor_wall,
                self.engine_index,
                self.arena.base,
            )
        })
    }

    #[cfg(test)]
    pub(crate) fn enable_pc_map_for_test(&mut self, path: std::path::PathBuf) {
        self.profile = Some(Box::new(SlowProfile::new(false)));
        self.pc_map = Some(Box::new(pc_map::PcMap::new(path)));
    }

    #[cfg(test)]
    pub(crate) fn add_pc_detail_for_test(&mut self) {
        let map = self.pc_map.as_deref_mut().unwrap();
        let base = self.arena.base + self.stubs_end;
        map.block(
            base,
            1,
            0x4000,
            0x4001,
            7,
            CodeMode::User,
            MemoryOrder::Relaxed,
        );
        map.detail(
            base,
            0x4000,
            &[0],
            vec![(0x4000, 0, 1)],
            vec![],
            Some(vec![0x90]),
        );
    }

    /// Finish and detach a diagnostic profile at a quantum boundary.
    pub(crate) fn finish_window_profile(&mut self, now: std::time::Instant) -> Option<String> {
        let mut profile = self.profile.take()?;
        profile.finish_at_boundary(now);
        Some(profile.report_decoded(40))
    }

    /// The statistics of the engine as text, then the profile of the slow exits when it is on.
    pub(crate) fn report(&self) -> String {
        let mut text = format!("{:?}", self.stats).replacen(
            &format!("revocations_drained: {}, ", self.stats.revocations_drained),
            "",
            1,
        );
        if let Some(profile) = self.profile.as_deref() {
            text.push('\n');
            text.push_str(&profile.report(40));
        }
        if let Some(map) = self.pc_map.as_deref() {
            match map.write(
                self.engine_index,
                self.arena.base,
                self.arena.size,
                self.arena.base + self.stubs_end,
            ) {
                Ok(path) => text.push_str(&format!("\npc-map written: {}", path.display())),
                Err(error) => text.push_str(&format!("\npc-map write error: {error}")),
            }
        }
        text
    }

    /// The memory helper refuses the access at linear `address` for `refusal` (the general step
    /// runs the instruction).
    fn refuse(&mut self, refusal: Refusal, address: u64) {
        self.refusal = Some(refusal);
        if let Some(profile) = self.profile.as_deref_mut() {
            profile.mem_refusal(refusal, address);
        }
    }

    /// The reason and the decode of the slow exit at `rip` the last run ended with (profile only).
    fn slow_site(
        &mut self,
        env: &RunEnv<'_>,
        rip: u64,
        no_code: bool,
    ) -> (SlowReason, Option<od_isa::long_decode::Instruction>) {
        let refusal = self.refusal.take();
        if env.mode == CodeMode::Compatibility32 {
            return (SlowReason::NoCode, None);
        }
        let instruction = match self.slow_decode {
            Some((_, instruction)) => Some(instruction),
            None => crate::paged_memory_adapter::histogram_decode(
                rip,
                env.ram,
                &env.paging,
                env.context,
            ),
        };
        let reason = match instruction {
            _ if no_code => SlowReason::NoCode,
            None => SlowReason::NoCode,
            // A form of a CPL3 run without generated code (CR0.AM and RFLAGS.AC) is classified as
            // in a `User` run: whether a CPL3 template exists for it (its stub is `no-code`); the
            // profile line carries the CPL and the operation.
            Some(instruction)
                if !jit::admitted(
                    &instruction,
                    match env.mode {
                        CodeMode::UserNoCode => CodeMode::User,
                        mode => mode,
                    },
                ) =>
            {
                SlowReason::NoTemplate
            }
            Some(_) => match refusal {
                Some(refusal) => SlowReason::Refused(refusal),
                None => {
                    if self
                        .lookup_index(rip)
                        .is_some_and(|index| self.lookup[index].code as usize == self.slow_stub)
                    {
                        // Admitted, yet the RIP has the slow stub: a page-crossing instruction
                        // without a block.
                        SlowReason::NoCode
                    } else {
                        SlowReason::Refused(Refusal::Check)
                    }
                }
            },
        };
        (reason, instruction)
    }

    /// Run generated code from `state.rip` for at most `budget` instructions.
    pub(crate) fn run(
        &mut self,
        env: &mut RunEnv<'_>,
        state: &mut LongModeState,
        rflags_defined: &mut u64,
        budget: u64,
        masked: bool,
    ) -> TurboOutcome {
        self.run_with_boundary(env, state, rflags_defined, budget, masked, None)
    }

    /// Run generated code while the caller polls an unstable IRQ source (and its stop conditions)
    /// through `boundary` between segments of at most [`Self::poll_segment`] instructions (1: after
    /// every instruction). A segment ends earlier where generated code leaves on its own (an access
    /// to a device whose accesses are not quiet, an RDTSC, an STI that sets IF — in this mode it
    /// always leaves, see [`sti_helper`] —, `MOV CR8`, a kick, anything the general step runs; a
    /// quiet device access, `BusDevice::quiet_accesses`, does not end it) and where a
    /// block does not fit in what is left of it while the run's budget goes on; the boundary after
    /// the run's last instruction is not polled (the caller's loop polls it). What a peer or the
    /// board changes while a segment runs is thus seen at the segment's end, at most
    /// `poll_segment` instructions later; what must be seen sooner kicks the run (`native_stop`).
    /// The engine setup is shared across the segments.
    pub(crate) fn run_with_boundary(
        &mut self,
        env: &mut RunEnv<'_>,
        state: &mut LongModeState,
        rflags_defined: &mut u64,
        budget: u64,
        masked: bool,
        mut boundary: Option<&mut dyn FnMut(&mut LongModeState) -> TurboBoundary>,
    ) -> TurboOutcome {
        // Keep revocation's active epoch scoped to generated execution. The paged set loop can
        // fall back to the interpreter for a split LOCK, whose gate waits for peers to become
        // quiet. Holding the epoch across that wait would prevent a peer from acknowledging a
        // code-watch revocation, creating a gate/revocation deadlock.
        let mut code_watch_epoch = Some(env.ram.begin_code_watch_quantum(self.engine_index));
        self.stats.runs += 1;
        if let Some(profile) = self.profile.as_deref_mut() {
            profile
                .note_execution_mode(env.ram.execution_mode() == crate::ExecutionMode::Interleaved);
            profile.enter();
        }
        self.check_paging(state, &env.paging, env.mode);
        env.engine = self as *mut _;
        // Guest flags into the host form.
        let rflags = state.rflags;
        self.ctx.nzcv = ((rflags & SF != 0) as u64) << 31
            | ((rflags & ZF != 0) as u64) << 30
            | ((rflags & CF == 0) as u64) << 29
            | ((rflags & OF != 0) as u64) << 28;
        self.ctx.pf = if rflags & PF != 0 { 0 } else { 1 };
        self.ctx.af = if rflags & AF != 0 { 0x10 } else { 0 };
        self.ctx.defined = *rflags_defined & ARITH;
        self.ctx.budget = budget.min(i64::MAX as u64) as i64;
        self.ctx.env = (env as *mut RunEnv<'_>).cast();
        self.ctx.watch_pending = env.ram.watch_pending_cell(self.engine_index) as usize;
        self.ctx.stop = env.native_stop.unwrap_or(&NO_STOP) as *const _ as usize;
        let known = |selector: Option<u16>| selector.map_or(0, |value| u32::from(value) | 1 << 16);
        self.ctx.selectors = [
            known(Some(state.es_selector)),
            known(state.cs_selector),
            known(state.ss_selector),
            known(Some(state.ds_selector)),
            known(Some(state.fs_selector)),
            known(Some(state.gs_selector)),
        ];
        self.ctx.seg_start = self.ctx.budget;
        self.ctx.run_retired = 0;
        self.ctx.sti_pending = 0;
        self.ctx.masked = masked as u64;
        let exact_segmenting = boundary.is_some() && budget > 0;
        self.exact_run = exact_segmenting;
        let exact_poll_budget = budget.min(i64::MAX as u64);
        let mut boundary_result = None;
        // The instructions of one native segment between two polls of the boundary callback. A
        // segment ends earlier wherever generated code leaves on its own: an access to a device
        // that is not quiet, an RDTSC, an STI that sets IF (in a run that polls between segments
        // the loop owns the boundary after the shadow; `sti_helper` goes on only outside it), a
        // kick, anything the general step runs. What arrives from another thread while a segment
        // runs is seen at its end: it kicks the run when it must be seen sooner.
        let segment_limit = if exact_segmenting {
            self.poll_segment
        } else {
            0
        };
        if exact_segmenting {
            // The loop below polls between the segments while preserving all of the setup above
            // and the engine's run-local state.
            let first = segment_limit.min(exact_poll_budget as i64);
            self.ctx.budget = first;
            self.ctx.seg_start = first;
            self.ctx.masked = 0;
        }
        // S7-32: the SSE templates run where the general step would run the form: the FP member
        // is there and its gate is open (CR0.EM = 0, CR4.OSFXSR = 1, CR0.TS = 0; CR0 and CR4 do
        // not change inside a run: their writes are general steps; CR8 is written inside a run
        // since S7-32 J1c, and the gate does not read it).
        let fp_open = env.fp.filter(|_| sse_gate_open(state));
        self.ctx.xmm = match fp_open {
            // SAFETY: the cell of the set's FP member, alive and not borrowed for the run.
            Some(fp) => unsafe { (*fp).sse.xmm.as_mut_ptr() as usize },
            _ => 0,
        };
        // TURBO_SSE S4: the x87 register file beside it, under the same gate (the MMX
        // templates exit to the general step when it is closed; the general step decides
        // the #UD/#NM/#MF outcomes, including the pending-exception check of the template).
        self.ctx.ymm_hi = match fp_open {
            // SAFETY: as for XMM above.
            Some(fp) => unsafe { (*fp).sse.ymm_hi.as_mut_ptr() as usize },
            _ => 0,
        };
        self.ctx.count_features = env.privileged.as_ref().map_or(0, |p| p.count_features);
        self.ctx.osxsave = u64::from(state.cr4.is_some_and(|cr4| cr4 & (1 << 18) != 0));
        self.ctx.xcr0_yumm = u64::from(state.xcr0.is_none_or(|xcr0| xcr0 & 0b100 != 0));
        self.ctx.xcr0_sse = u64::from(state.xcr0.is_none_or(|xcr0| xcr0 & 0b010 != 0));
        self.ctx.xcr0_evex = u64::from(state.xcr0.is_none_or(|xcr0| xcr0 & 0xe6 == 0xe6));
        self.ctx.x87 = match fp_open {
            // SAFETY: as for XMM above.
            Some(fp) => unsafe { std::ptr::addr_of_mut!((*fp).x87) as usize },
            _ => 0,
        };
        // SAFETY: the FP cell is alive and exclusively available to this run, as for XMM above.
        self.ctx.mxcsr = match fp_open {
            Some(fp) => unsafe { std::ptr::addr_of_mut!((*fp).sse.mxcsr) as usize },
            _ => 0,
        };
        self.ctx.mxcsr_sse = if env.fp_sse_declared {
            self.ctx.mxcsr
        } else {
            0
        };
        // S7-32 J1c: the CR8 templates run where the general step would run the form: the set has
        // the member (`ctx.cr8 != 0`; CPL0, the only mode with the templates). SAFETY of the
        // pointer: `Cell<u8>` is `repr(transparent)` over `UnsafeCell<u8>` (the layout of a `u8`),
        // the set and its cell live for the whole run, which runs on the loop's thread alone;
        // generated code only reads the byte (`ldrb`), `cr8_helper` writes it through the `Cell`.
        self.ctx.cr8 = env.cr8.map_or(0, |cell| cell as usize);
        // REG-PIN stage 4: `MOV r64, CR0` and `MOV r64, CR4` of generated code read the values the
        // general step reads: the set loop runs the set with its control-register policy
        // (`run_cpl0_profile_set_inner` passes `Some(set.policy)`), which admits both reads on a
        // state that carries both registers. Neither changes inside a run (their writes, CLTS and
        // the other writers of CR0/CR4 are general steps).
        let (cr0, cr4) = (state.cr0, state.cr4);
        self.ctx.control_reads = u64::from(cr0.is_some() && cr4.is_some());
        self.ctx.cr0_value = cr0.unwrap_or(0);
        self.ctx.cr4_value = cr4.unwrap_or(0);
        // TURBO_GEEKBENCH T7: the CR3/CR2 reads of generated code read the same snapshot
        // (neither register changes inside a run: their writes are general steps).
        self.ctx.cr3_reads = u64::from(state.cr3.is_some());
        self.ctx.cr3_value = state.cr3.unwrap_or(0);
        // TURBO_GEEKBENCH T6/T7/T8: the privileged templates run where the set loop carries
        // the plumbing (`env.privileged`); the profile gates inside the helper (policy,
        // cells, modeled registers) mirror the general step's, a refusal leaving before the
        // instruction. CR0/CR4/CR3 do not change inside a run (their writes end it here).
        self.ctx.privileged = u64::from(env.privileged.is_some());
        // TURBO_GEEKBENCH T10: the SS/DS/ES/CS/FS/GS windows of the run for the compat
        // templates — the modeled (base, limit) pair; `u64::MAX` in the base slot is the
        // not-modeled sentinel (the gates leave before the instruction then). Long64 code
        // has no compat templates, so the windows are computed only in that mode.
        if env.mode == CodeMode::Compatibility32 {
            let flat = |segment| match od_isa::compatibility32::segment_window(state, segment) {
                Some((base, limit)) => (u64::from(base), u64::from(limit)),
                None => (u64::MAX, 0),
            };
            let (ss_base, ss_limit) = flat(od_isa::compatibility32::Segment::Ss);
            self.ctx.ss_base = ss_base;
            self.ctx.ss_limit = ss_limit;
            let (ds_base, ds_limit) = flat(od_isa::compatibility32::Segment::Ds);
            self.ctx.ds_base = ds_base;
            self.ctx.ds_limit = ds_limit;
            let (es_base, es_limit) = flat(od_isa::compatibility32::Segment::Es);
            self.ctx.es_base = es_base;
            self.ctx.es_limit = es_limit;
            let (cs_base, cs_limit) = flat(od_isa::compatibility32::Segment::Cs);
            self.ctx.cs_base = cs_base;
            self.ctx.cs_limit = cs_limit;
            let (fs_base, fs_limit) = flat(od_isa::compatibility32::Segment::Fs);
            self.ctx.fs_base = fs_base;
            self.ctx.fs_limit = fs_limit;
            let (gs_base, gs_limit) = flat(od_isa::compatibility32::Segment::Gs);
            self.ctx.gs_base = gs_base;
            self.ctx.gs_limit = gs_limit;
        }
        self.ctx.cr2_reads = u64::from(state.cr2.is_some());
        self.ctx.cr2_value = state.cr2.unwrap_or(0);
        let mut exit = TurboExit::Budget;
        let mut kicked = false;
        // The engine had no code for the RIP (profile only).
        let mut no_code = false;
        // A single instruction ran because a block did not fit ([`Self::short_quantum`]: the run
        // then goes on one instruction at a time to its budget, as without the flag).
        let mut ran_single = false;
        macro_rules! exact_poll_after_budget {
            () => {{
                if let Some(callback) = boundary.as_deref_mut() {
                    let used = (self.ctx.seg_start - self.ctx.budget.max(0)) as u64;
                    let retired = self.ctx.run_retired + used;
                    if retired < exact_poll_budget {
                        drop(code_watch_epoch.take());
                        let observed = callback(state);
                        code_watch_epoch =
                            Some(env.ram.begin_code_watch_quantum(self.engine_index));
                        boundary_result = Some(observed);
                        exit = TurboExit::Budget;
                        match observed {
                            TurboBoundary::Continue => {
                                self.ctx.run_retired += used;
                                let next = segment_limit.min((exact_poll_budget - retired) as i64);
                                self.ctx.budget = next;
                                self.ctx.seg_start = next;
                                Some(true)
                            }
                            TurboBoundary::Stop { .. }
                            | TurboBoundary::End
                            | TurboBoundary::Irq(_) => Some(false),
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            }};
        }
        loop {
            self.drain_code_watch(env.ram);
            if env
                .native_stop
                .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
            {
                exit = TurboExit::Kick;
                kicked = true;
                break;
            }
            if self.ctx.budget <= 0 {
                match exact_poll_after_budget!() {
                    Some(true) => continue,
                    Some(false) => break,
                    None => {
                        exit = TurboExit::Budget;
                        break;
                    }
                }
            }
            let rip = state.rip;
            let lookup = self.lookup_index(rip);
            let code = if let Some(index) = lookup {
                self.lookup[index].code as usize
            } else {
                match self.code_for(env, rip) {
                    Some(code) => code,
                    None => {
                        no_code = true;
                        exit = if self.revocation_wait_error.is_some() {
                            TurboExit::RevocationTimeout
                        } else {
                            TurboExit::Slow
                        };
                        break;
                    }
                }
            };
            if code == self.slow_stub {
                exit = TurboExit::Slow;
                break;
            }
            if code == self.rdtsc_stub {
                exit = TurboExit::Rdtsc;
                break;
            }
            type Entry = unsafe extern "C" fn(*mut LongModeState, *mut TurboCtx, usize) -> u64;
            // SAFETY: `entry` is the trampoline emitted by `emit_stubs`; it saves the callee-saved
            // registers, runs generated code that touches only `state`, the context and guest RAM
            // through the TLB, and returns through `exit_common`.
            let retired_before_entry =
                self.ctx.run_retired + (self.ctx.seg_start - self.ctx.budget.max(0)) as u64;
            // A refusal restores the budget and RIP without executing a guest
            // instruction. Take the same exit here, including poll and stop checks.
            // Only inspect metadata for repeated dispatches in the same tail.
            let reason = if ran_single
                && self.ctx.budget < MAX_BLOCK as i64
                && lookup.is_some_and(|index| {
                    i64::from(self.lookup_page[index].block_len()) > self.ctx.budget
                }) {
                #[cfg(test)]
                {
                    self.test_host_budget_refusals += 1;
                }
                EXIT_BUDGET
            } else {
                unsafe {
                    let f: Entry = std::mem::transmute(self.entry);
                    f(state, &mut *self.ctx, code)
                }
            };
            let retired_after_entry =
                self.ctx.run_retired + (self.ctx.seg_start - self.ctx.budget.max(0)) as u64;
            if self.rip_hits.is_some() {
                let entry_page = self
                    .lookup_index(rip)
                    .map_or(rip >> 12, |index| self.lookup_page[index].page());
                self.record_native_rip_hits(
                    rip,
                    entry_page,
                    env.mode,
                    retired_after_entry.saturating_sub(retired_before_entry),
                );
            }
            if exact_segmenting && retired_after_entry > retired_before_entry {
                boundary_result = None;
            }
            match reason {
                EXIT_LOOKUP => continue,
                EXIT_BUDGET => {
                    // A block that does not fit in what is left of a segment that already ran
                    // something ends the segment here: the next one has room for it (a segment is
                    // not shorter than a block unless the budget of the run ends).
                    // At the end of the run's budget there is no longer segment to start: the
                    // rest runs one instruction at a time and is polled once, at its end.
                    if self.ctx.budget <= 0
                        || (exact_segmenting
                            && self.ctx.budget < self.ctx.seg_start
                            && self.ctx.run_retired + (self.ctx.seg_start as u64)
                                < exact_poll_budget)
                    {
                        match exact_poll_after_budget!() {
                            Some(true) => continue,
                            Some(false) => break,
                            None => {
                                exit = TurboExit::Budget;
                                break;
                            }
                        }
                    }
                    // The block does not fit in what is left of the run's budget: outside the
                    // segments, or in the last segment (a segment shorter than the block, as with
                    // `poll_segment` 1, is not the end of the run's budget).
                    if self.short_quantum
                        && !ran_single
                        && (!exact_segmenting
                            || self.ctx.run_retired + self.ctx.seg_start as u64
                                >= exact_poll_budget)
                        && self.ctx.run_retired + (self.ctx.seg_start - self.ctx.budget) as u64 > 0
                    {
                        exit = TurboExit::Kick;
                        break;
                    }
                    // The block that refused the budget is the one the lookup has for the RIP it
                    // left at (entered from the lookup or through a link): the lookup's page of
                    // that RIP is then as current as the block itself, and so is the single of
                    // that page (the tail of every quantum runs here, one instruction at a time).
                    let refused_rip = state.rip;
                    let cached_single = if self.memory_order == MemoryOrder::Tso
                        || env.ram.execution_mode() == crate::ExecutionMode::Interleaved
                    {
                        // Resolve the single from the live translation after draining writes.
                        // In particular a remap can leave the old physical single cached.
                        self.drain_code_watch(env.ram);
                        if env
                            .native_stop
                            .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
                        {
                            exit = TurboExit::Kick;
                            kicked = true;
                            break;
                        }
                        if state.rip == refused_rip && !env.ram.watch_pending_for(self.engine_index)
                        {
                            self.lookup_index(refused_rip).and_then(|index| {
                                let page = self.lookup_page[index].page();
                                let key = self.code_key(refused_rip, page, env.mode);
                                self.singles
                                    .get(&key)
                                    .filter(|single| single.page == page)
                                    .map(|single| single.code)
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    // Less budget than the block: one instruction at a time.
                    let single = if let Some(code) = cached_single {
                        // Keep `singles` as the count of single-instruction dispatches, whether
                        // the translation was built now or reused after the block refused.
                        self.stats.singles += 1;
                        self.stats.single_budget_reuses += 1;
                        Some(code)
                    } else {
                        self.single_for(env, state.rip)
                    };
                    match single {
                        Some(code) if code == self.rdtsc_stub => {
                            exit = TurboExit::Rdtsc;
                            break;
                        }
                        Some(code) => {
                            ran_single = true;
                            // SAFETY: as above.
                            let retired_before_entry = self.ctx.run_retired
                                + (self.ctx.seg_start - self.ctx.budget.max(0)) as u64;
                            let reason = unsafe {
                                let f: Entry = std::mem::transmute(self.entry);
                                f(state, &mut *self.ctx, code)
                            };
                            let retired_after_entry = self.ctx.run_retired
                                + (self.ctx.seg_start - self.ctx.budget.max(0)) as u64;
                            if self.rip_hits.is_some() {
                                let entry_page = self
                                    .lookup_index(refused_rip)
                                    .map_or(refused_rip >> 12, |index| {
                                        self.lookup_page[index].page()
                                    });
                                self.record_native_rip_hits(
                                    refused_rip,
                                    entry_page,
                                    env.mode,
                                    retired_after_entry.saturating_sub(retired_before_entry),
                                );
                            }
                            if exact_segmenting && retired_after_entry > retired_before_entry {
                                boundary_result = None;
                            }
                            match reason {
                                EXIT_LOOKUP => continue,
                                EXIT_BUDGET if exact_segmenting && self.ctx.budget <= 0 => {
                                    match exact_poll_after_budget!() {
                                        Some(true) => continue,
                                        Some(false) => break,
                                        None => {
                                            exit = TurboExit::Budget;
                                            break;
                                        }
                                    }
                                }
                                EXIT_BUDGET => continue,
                                EXIT_SLOW => {
                                    exit = TurboExit::Slow;
                                    break;
                                }
                                EXIT_RDTSC => {
                                    exit = TurboExit::Rdtsc;
                                    break;
                                }
                                EXIT_REP_PARTIAL if self.ctx.budget <= 0 => {
                                    match exact_poll_after_budget!() {
                                        Some(true) => continue,
                                        Some(false) => break,
                                        None => {
                                            exit = TurboExit::Budget;
                                            break;
                                        }
                                    }
                                }
                                EXIT_REP_PARTIAL => {
                                    exit = TurboExit::RepPartial;
                                    break;
                                }
                                EXIT_BOUNDARY => {
                                    exit = TurboExit::Budget;
                                    break;
                                }
                                EXIT_PORT_BOUNDARY => {
                                    exit = TurboExit::PortBoundary;
                                    break;
                                }
                                EXIT_PRIVILEGED => {
                                    exit = TurboExit::PrivilegedBoundary;
                                    break;
                                }
                                EXIT_KICK => {
                                    exit = TurboExit::Kick;
                                    kicked = true;
                                    break;
                                }
                                other => panic!("turbo: unknown exit {other}"),
                            }
                        }
                        None => {
                            no_code = true;
                            exit = if self.revocation_wait_error.is_some() {
                                TurboExit::RevocationTimeout
                            } else {
                                TurboExit::Slow
                            };
                            break;
                        }
                    }
                }
                EXIT_SLOW => {
                    exit = TurboExit::Slow;
                    break;
                }
                EXIT_RDTSC => {
                    exit = TurboExit::Rdtsc;
                    break;
                }
                EXIT_REP_PARTIAL if self.ctx.budget <= 0 => match exact_poll_after_budget!() {
                    Some(true) => continue,
                    Some(false) => break,
                    None => {
                        exit = TurboExit::Budget;
                        break;
                    }
                },
                EXIT_REP_PARTIAL => {
                    exit = TurboExit::RepPartial;
                    break;
                }
                EXIT_BOUNDARY => {
                    exit = TurboExit::Budget;
                    break;
                }
                EXIT_PORT_BOUNDARY => {
                    exit = TurboExit::PortBoundary;
                    break;
                }
                EXIT_PRIVILEGED => {
                    exit = TurboExit::PrivilegedBoundary;
                    break;
                }
                EXIT_KICK => {
                    exit = TurboExit::Kick;
                    kicked = true;
                    break;
                }
                other => panic!("turbo: unknown exit {other}"),
            }
        }
        // A retired privileged instruction's kind carries the machine effects the caller
        // must apply (a CR3/CR0/CR4 rebuild, the syscall journal) before any stop is
        // reported: overriding this boundary with a kick or a revocation timeout would
        // drop the kind and leave the caller's translation snapshot stale while the
        // guest state has moved on (the Debian parallel-boot #PF in `entry_SYSCALL_64`,
        // whose GS load walked the trampoline CR3 the snapshot still held). The caller
        // stops at the next boundary instead: its loop polls the stop conditions there,
        // and this engine's next run leaves on the pending kick before retiring more.
        if exit != TurboExit::PrivilegedBoundary {
            if self.revocation_wait_error.is_some() {
                exit = TurboExit::RevocationTimeout;
            } else if env
                .native_stop
                .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
                && exit != TurboExit::DeviceError
                && !matches!(boundary_result, Some(TurboBoundary::Irq(_)))
            {
                exit = TurboExit::Kick;
                kicked = true;
            }
        }
        if exit == TurboExit::Kick
            && let Some(stop) = env.native_stop
        {
            stop.store(0, Ordering::SeqCst);
        }
        self.drain_code_watch(env.ram);
        // Host flags back into RFLAGS.
        let nzcv = self.ctx.nzcv;
        let mut flags = state.rflags & !ARITH;
        if nzcv & (1 << 31) != 0 {
            flags |= SF;
        }
        if nzcv & (1 << 30) != 0 {
            flags |= ZF;
        }
        if nzcv & (1 << 29) == 0 {
            flags |= CF;
        }
        if nzcv & (1 << 28) != 0 {
            flags |= OF;
        }
        if (self.ctx.pf as u8).count_ones() % 2 == 0 {
            flags |= PF;
        }
        if self.ctx.af & 0x10 != 0 {
            flags |= AF;
        }
        state.rflags = flags;
        *rflags_defined = (*rflags_defined & !ARITH) | (self.ctx.defined & ARITH);
        let last = (self.ctx.seg_start - self.ctx.budget.max(0)) as u64;
        let retired = self.ctx.run_retired + last;
        // The shadow of an STI the run went on after: over once an instruction retired after it.
        sti_shadow_settle(&mut self.ctx, state, retired);
        // Every boundary between two instructions of the last segment polled the source.
        if self.ctx.masked != 0 && last > 1 {
            if let Some(irq) = env.irq {
                // SAFETY: the hook of the set loop, alive for the run.
                unsafe { (*irq).counters.irq_refused_masked += last - 1 };
            }
        }
        self.ctx.env = std::ptr::null_mut();
        if exit == TurboExit::Slow && self.device_error.is_some() {
            // The device refused the access: the call ends as the general step's would.
            exit = TurboExit::DeviceError;
        }
        if exit == TurboExit::Slow && self.port_error.is_some() {
            // The port view refused the access: the call ends as the general step's would.
            exit = TurboExit::PortIo;
        }
        if exit == TurboExit::Slow && env.mode == CodeMode::Compatibility32 {
            self.slow_decode = None;
        }
        if exit == TurboExit::Slow && env.mode != CodeMode::Compatibility32 {
            self.stats.slow_exits += 1;
            let rip = state.rip;
            let known_page = self
                .lookup_index(rip)
                .map(|index| self.lookup_page[index].page());
            self.slow_decode = if let Some(page) = known_page {
                self.slow_insns
                    .get(&(rip, page))
                    .copied()
                    .map(|instruction| (rip, instruction))
            } else {
                crate::page_walk::translate_long64_2m_ram_read_only(
                    env.ram,
                    &env.paging,
                    rip,
                    GuestLinearAddress::new(rip),
                    env.context,
                    AccessKind::Fetch,
                )
                .ok()
                .and_then(|physical| self.slow_insns.get(&(rip, physical.get() >> 12)).copied())
                .map(|instruction| (rip, instruction))
            };
        }
        if self.profile.is_some() {
            let slow = (exit == TurboExit::Slow).then(|| {
                let (reason, instruction) = self.slow_site(env, state.rip, no_code);
                (state.rip, cpl_of(state), reason, instruction)
            });
            if let Some(profile) = self.profile.as_deref_mut() {
                let observe = profile.wants_mxcsr(slow);
                let mxcsr = if observe {
                    // SAFETY: RunEnv::fp points to the live FP member for this run and is
                    // not borrowed while generated code executes; the run has now returned.
                    env.fp
                        .and_then(|fp| unsafe { fp.as_ref() })
                        .map(|fp| fp.sse.mxcsr)
                } else {
                    None
                };
                profile.leave(exit, slow);
                if observe && let Some((rip, cpl, _, Some(instruction))) = slow {
                    profile.record_mxcsr(rip, cpl, instruction, mxcsr);
                }
            }
        }
        self.stats.retired += retired;
        if env.mode == CodeMode::Compatibility32 {
            self.stats.compatibility32_native_retired = self
                .stats
                .compatibility32_native_retired
                .saturating_add(retired);
        }
        if env.mode != CodeMode::Supervisor {
            self.stats.cpl3_runs += 1;
            self.stats.cpl3_retired += retired;
        }
        TurboOutcome {
            retired,
            exit,
            boundary: boundary_result,
            kicked,
        }
    }

    /// Fill a TLB entry from the caller's stabilized fast walk of `address`, whose accessed and
    /// dirty bits the caller has set. `true`: nothing was published, because this engine's log
    /// had to be drained or a table frame had to be watched first; the walk is then no longer
    /// known to be the one whose bits are set. `false` is not "published": a write entry for a
    /// watched page (a table frame, translated code) is not made either, and a caller that
    /// needs the entry looks for its tag.
    #[inline]
    fn fill_fast(
        &mut self,
        env: &mut RunEnv<'_>,
        address: u64,
        walk: &FastWalk,
        write: bool,
    ) -> bool {
        self.fill_fast_impl(env, address, walk, write, FastFill::Deferred)
    }

    fn fill_fast_impl(
        &mut self,
        env: &mut RunEnv<'_>,
        address: u64,
        walk: &FastWalk,
        write: bool,
        source: FastFill,
    ) -> bool {
        let ram = env.ram;
        if write {
            let physical = GuestPhysicalAddress::new(walk.physical);
            let Some(writable_host) = ram.ram_only_page_host_ptr(physical) else {
                return false;
            };
            if writable_host != walk.host_page {
                return false;
            }
        }
        if ram.watch_pending_for(self.engine_index) {
            // A journal hit can mean the walk's accessed/dirty bits were cleared after the
            // walk. Only a serviced revocation with no pending journal or later revocation may
            // retain the walk; all other cases drain and require a new walk before publication.
            let clean_revocation = source == FastFill::Immediate128
                && write
                && self.drain_code_watch_revocation(ram)
                && !ram.watch_pending_for(self.engine_index);
            if !clean_revocation {
                self.drain_code_watch(ram);
                return true;
            }
            // Only a clean revocation was serviced: no journal was consumed and the walk's
            // accessed/dirty bits remain valid. The normal watch checks still gate publication.
        }
        let page = walk.physical >> 12;
        // A peer can queue a write but cannot remove this engine's watches. A local drain
        // above has already stopped the fill unless it only flushed write translations.
        let stable_tables_already_registered = source != FastFill::Deferred
            || ram.execution_mode() == crate::ExecutionMode::Interleaved;
        #[cfg(test)]
        let stable_tables_already_registered =
            stable_tables_already_registered && !self.test_force_duplicate_fast_fill_watch_pass;
        let (leaf, sequence) = if stable_tables_already_registered {
            let leaf = walk
                .leaf_frame()
                .expect("successful fast walk includes its leaf table");
            (leaf, 0)
        } else {
            let (_, leaf, sequence) = self.watch_tables(ram, &walk.tables);
            (leaf, sequence)
        };
        if sequence != 0 {
            // A table frame of `walk` was not watched: a peer may have written it, unlogged,
            // since the caller set the bits of `walk` (and the wait drains this engine's log).
            // The peers are waited for, so that the watch holds from here on, and nothing is
            // published, as above.
            self.kick_pending_peers(ram, env.kick_peer);
            let _ = self.wait_for_revocation(ram, sequence, env.kick_peer);
            return true;
        }
        if write
            && (self.pt_frames.contains_key(&page)
                || self.code_bytes.contains_key(&page)
                || ram.code_watch_any(GuestPhysicalAddress::new(page << 12)))
        {
            return false;
        }
        let linear_page = address >> 12;
        let index = (linear_page as usize) & (TLB_SIZE - 1);
        let entry = TlbEntry {
            tag: linear_page,
            addend: (walk.host_page as u64).wrapping_sub(linear_page << 12),
            leaf,
            frame: page,
        };
        self.stats.tlb_fills += 1;
        let reference = if write {
            self.wtlb_bitmap.include(index);
            self.wtlb[index] = entry;
            self.note_write_page(page, linear_page);
            LeafRef::Tlb(&mut self.wtlb[index])
        } else {
            self.rtlb_bitmap.include(index);
            self.rtlb[index] = entry;
            LeafRef::Tlb(&mut self.rtlb[index])
        };
        self.note_leaf_ref(entry.leaf, reference);
        false
    }

    /// Fill a TLB entry from a successful walk.
    fn fill(
        &mut self,
        ram: &PhysicalMemory,
        address: u64,
        trace: &crate::page_walk::WalkTrace,
        write: bool,
    ) -> bool {
        let Some((physical, tables)) = crate::page_walk::data_translation_of_walk_trace(
            trace,
            GuestLinearAddress::new(address),
        ) else {
            return false;
        };
        let host = if write {
            ram.ram_only_page_host_ptr(physical)
        } else {
            ram.ram_page_host_ptr(physical)
        };
        let Some(host) = host else {
            return false;
        };
        for table in tables.iter().flatten() {
            if !matches!(
                ram.locate_region_kind(*table, 0x1000),
                Ok(crate::MemoryRegionKind::Ram)
            ) {
                return false;
            }
        }
        let page = physical.get() >> 12;
        let (_, leaf, sequence) = self.watch_tables(ram, &tables);
        if sequence != 0 {
            let _ = self.wait_for_revocation(ram, sequence, None);
            // `trace` contains PTE values read before the revocation completed.
            return true;
        }
        if write
            && (self.pt_frames.contains_key(&page)
                || ram.code_watch_any(physical)
                || self.code_bytes.contains_key(&page))
        {
            return false;
        }
        let linear_page = address >> 12;
        let index = (linear_page as usize) & (TLB_SIZE - 1);
        let entry = TlbEntry {
            tag: linear_page,
            addend: (host as u64).wrapping_sub(linear_page << 12),
            leaf,
            frame: page,
        };
        self.stats.tlb_fills += 1;
        let reference = if write {
            self.wtlb_bitmap.include(index);
            self.wtlb[index] = entry;
            self.note_write_page(page, linear_page);
            LeafRef::Tlb(&mut self.wtlb[index])
        } else {
            self.rtlb_bitmap.include(index);
            self.rtlb[index] = entry;
            LeafRef::Tlb(&mut self.rtlb[index])
        };
        self.note_leaf_ref(entry.leaf, reference);
        false
    }

    /// Fill both entries needed by the general-path atomic helper. If the writable fill discovers
    /// new table watches, the second half must not reuse that same pre-registration trace.
    fn fill_atomic_pair(
        &mut self,
        ram: &PhysicalMemory,
        address: u64,
        trace: &crate::page_walk::WalkTrace,
    ) -> bool {
        if self.fill(ram, address, trace, true) {
            return false;
        }
        let _ = self.fill(ram, address, trace, false);
        true
    }

    /// The walk `trace` of a device access at `address` that was dispatched: keep its translation
    /// in `mtlb`, with the table frames watched and the leaf referenced as [`Self::fill`] does
    /// for RAM. A write walk also stands for a read (the same checks, less the write permission).
    /// Only in interleaved execution: no writer of the tables runs beside the engine.
    fn fill_mmio(
        &mut self,
        ram: &PhysicalMemory,
        address: u64,
        trace: &crate::page_walk::WalkTrace,
        write: bool,
    ) {
        if ram.execution_mode() != crate::ExecutionMode::Interleaved {
            return;
        }
        let Some((physical, tables)) = crate::page_walk::data_translation_of_walk_trace(
            trace,
            GuestLinearAddress::new(address),
        ) else {
            return;
        };
        for table in tables.iter().flatten() {
            if !matches!(
                ram.locate_region_kind(*table, 0x1000),
                Ok(crate::MemoryRegionKind::Ram)
            ) {
                return;
            }
        }
        let (new, leaf, sequence) = self.watch_tables(ram, &tables);
        if sequence != 0 {
            let _ = self.wait_for_revocation(ram, sequence, None);
            return;
        }
        // The walk of `trace` was made before the dispatch, and a device may write guest RAM
        // during it (DMA). A table frame watched only now did not log such a write: its entries
        // in `trace` may be stale. The next access to the page fills the entry (its tables are
        // watched by then, and a later write to them is logged and drops the entry).
        if new || leaf == u64::MAX {
            return;
        }
        let page = physical.get() >> 12;
        let linear_page = address >> 12;
        let index = (linear_page as usize) & (MTLB_SIZE - 1);
        let previous = self.mtlb[index];
        let kept = if previous.tag == linear_page
            && previous.frame & !SEEN == page
            && previous.leaf == leaf
        {
            previous.addend
        } else {
            0
        };
        self.mtlb[index] = TlbEntry {
            tag: linear_page,
            addend: kept
                | if write {
                    MTLB_READ | MTLB_WRITE
                } else {
                    MTLB_READ
                },
            leaf,
            frame: page,
        };
        let reference = LeafRef::Tlb(&mut self.mtlb[index]);
        self.note_leaf_ref(leaf, reference);
    }

    /// Fast-walk counterpart of [`Self::fill_atomic_pair`]: both entries from the caller's one
    /// write walk, whose accessed and dirty bits the caller has set. No second walk stands in
    /// for it: a walk made here would publish the read entry without setting the bits again,
    /// and a fill that had to drain the log or watch a frame publishes nothing by itself.
    fn fill_atomic_pair_fast(
        &mut self,
        env: &mut RunEnv<'_>,
        address: u64,
        walk: &FastWalk,
    ) -> bool {
        !self.fill_fast_impl(env, address, walk, true, FastFill::Immediate)
            && !self.fill_fast_impl(env, address, walk, false, FastFill::Immediate)
    }
}

fn width_of(size: u64) -> crate::AccessWidth {
    match size {
        1 => crate::AccessWidth::Byte,
        2 => crate::AccessWidth::Word,
        4 => crate::AccessWidth::Dword,
        _ => crate::AccessWidth::Qword,
    }
}

/// One scalar RAM access with the same width/alignment atomics as the general memory API.
/// `PhysicalMemory::load_u*`/`store_u*` use one host atomic cell when aligned and ascending byte
/// accesses when misaligned; keep TSO helper misses out of optimizer-visible raw pointer accesses.
fn load_ram_scalar(
    ram: &PhysicalMemory,
    physical: u64,
    size: u64,
) -> Result<u64, crate::MemoryAccessError> {
    let address = GuestPhysicalAddress::new(physical);
    Ok(match size {
        1 => u64::from(ram.load_u8(address)?),
        2 => u64::from(ram.load_u16(address)?),
        4 => u64::from(ram.load_u32(address)?),
        _ => ram.load_u64(address)?,
    })
}

fn store_ram_scalar(
    ram: &PhysicalMemory,
    physical: u64,
    size: u64,
    value: u64,
) -> Result<(), crate::MemoryAccessError> {
    let address = GuestPhysicalAddress::new(physical);
    match size {
        1 => ram.store_u8(address, value as u8, |_| {}),
        2 => ram.store_u16(address, value as u16, |_| {}),
        4 => ram.store_u32(address, value as u32, |_| {}),
        _ => ram.store_u64(address, value, |_| {}),
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RepExecutionEvent {
    BeforeFence,
    ElementRead,
    ElementWrite,
    AfterFence,
}

#[cfg(test)]
std::thread_local! {
    // A Cell keeps this optional test trace thread-local without adding any synchronization to
    // litmus tests when tracing is disabled. The pointer is installed only by the focused test.
    static REP_EXECUTION_TRACE: std::cell::Cell<*mut Vec<RepExecutionEvent>> = const {
        std::cell::Cell::new(std::ptr::null_mut())
    };
}

#[cfg(test)]
std::thread_local! {
    /// Test only: the chunks of `rep_run` on this thread that took the fast elements
    /// ([`rep_fast_copy`], [`rep_fast_fill`]).
    static REP_FAST_CHUNKS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Test only: a stop byte `rep_run` on this thread raises after its next chunk (a kick between
    /// two chunks); null: none.
    static REP_STOP_AFTER_CHUNK: std::cell::Cell<*const std::sync::atomic::AtomicU8> = const {
        std::cell::Cell::new(std::ptr::null())
    };
}

/// Test only: the end of one chunk of `rep_run` (see [`REP_FAST_CHUNKS`], [`REP_STOP_AFTER_CHUNK`]).
#[cfg(test)]
fn rep_test_after_chunk(fast: bool) {
    if fast {
        REP_FAST_CHUNKS.with(|chunks| chunks.set(chunks.get() + 1));
    }
    let stop = REP_STOP_AFTER_CHUNK.with(|stop| stop.replace(std::ptr::null()));
    if !stop.is_null() {
        // SAFETY: the test keeps the byte alive for the synchronous `rep_run` call.
        unsafe { (*stop).store(1, Ordering::SeqCst) };
    }
}

#[cfg(test)]
fn record_rep_execution_event(event: RepExecutionEvent) {
    REP_EXECUTION_TRACE.with(|trace| {
        let events = trace.get();
        if !events.is_null() {
            // SAFETY: `capture_rep_execution_trace` keeps the pointed-to vector alive and
            // exclusively borrowed for the duration of the synchronous TurboEngine run.
            unsafe { (*events).push(event) };
        }
    });
}

/// One element of `size` bytes (1, 2, 4 or 8) from `src` to `dst`: one relaxed atomic load and one
/// relaxed atomic store of its width, as the RAM scalar API moves it.
///
/// # Safety
/// Both pointers are aligned to `size` and point inside live RAM pages.
#[inline(always)]
unsafe fn rep_copy_element(src: *const u8, dst: *mut u8, size: usize) {
    use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64};
    // SAFETY: the caller's: aligned cells of this width inside live pages.
    unsafe {
        match size {
            1 => AtomicU8::from_ptr(dst).store(
                AtomicU8::from_ptr(src.cast_mut()).load(Ordering::Relaxed),
                Ordering::Relaxed,
            ),
            2 => AtomicU16::from_ptr(dst.cast()).store(
                AtomicU16::from_ptr(src.cast_mut().cast()).load(Ordering::Relaxed),
                Ordering::Relaxed,
            ),
            4 => AtomicU32::from_ptr(dst.cast()).store(
                AtomicU32::from_ptr(src.cast_mut().cast()).load(Ordering::Relaxed),
                Ordering::Relaxed,
            ),
            _ => AtomicU64::from_ptr(dst.cast()).store(
                AtomicU64::from_ptr(src.cast_mut().cast()).load(Ordering::Relaxed),
                Ordering::Relaxed,
            ),
        }
    }
}

/// One element of `size` bytes (1, 2, 4 or 8) of `value` at `dst`: one relaxed atomic store.
///
/// # Safety
/// `dst` is aligned to `size` and points inside a live RAM page.
#[inline(always)]
unsafe fn rep_store_element(dst: *mut u8, size: usize, value: u64) {
    use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64};
    // SAFETY: the caller's: an aligned cell of this width inside a live page.
    unsafe {
        match size {
            1 => AtomicU8::from_ptr(dst).store(value as u8, Ordering::Relaxed),
            2 => AtomicU16::from_ptr(dst.cast()).store(value as u16, Ordering::Relaxed),
            4 => AtomicU32::from_ptr(dst.cast()).store(value as u32, Ordering::Relaxed),
            _ => AtomicU64::from_ptr(dst.cast()).store(value, Ordering::Relaxed),
        }
    }
}

/// The elements of one chunk of a REP MOVS with parallel vCPUs, through the host pages and
/// without the scalar memory API (its per-element locate, overflow check and generation raise).
/// The fences around the elements keep them after the stores before the instruction and before
/// those after it; between the fences a fast-string operation may store its elements in any order
/// (SDM Vol. 3A 8.2.4.1, "Fast-String Operation and Out-of-Order Stores"), so the elements need not
/// be stored one by one in program order.
///
/// Every access is a relaxed atomic one, as the RAM scalar API's: the elements up to the first
/// 8-byte boundary of the destination and those after the last one are moved one by one at their
/// own width, the rest as aligned 8-byte stores, each of whole elements (an element aligned to its
/// size never crosses an 8-byte boundary): a peer never sees a part of an element, and no byte is
/// stored twice (a block copy such as `memmove` may store a byte twice, which would order a peer's
/// store to it between two of ours). A source that is not aligned like the destination is read
/// as aligned 8-byte words and shifted (the words stay inside the source's page: the host page is
/// aligned as the guest page, `RamStorage`). The host is little-endian (the engine is aarch64).
///
/// Front to back, which is the order of the elements when the destination is not above the
/// source: every load of a word reads source bytes no earlier store of the chunk has written.
/// `false`: nothing was done (a destination that overlaps the source from above, whose elements
/// feed later ones, or elements that are not aligned: the scalar path runs them one by one).
///
/// # Safety
/// `src` and `dst` point at `count * size` bytes inside live RAM pages.
unsafe fn rep_fast_copy(src: *const u8, dst: *mut u8, size: u64, count: u64) -> bool {
    use std::sync::atomic::AtomicU64;

    let size = size as usize;
    let bytes = count as usize * size;
    let (s0, d0) = (src as usize, dst as usize);
    if !(d0 >= s0 + bytes || s0 >= d0 + bytes || d0 <= s0) || (s0 | d0) % size != 0 {
        return false;
    }
    // A multiple of the element size: the destination is aligned to it.
    let head = (d0.wrapping_neg() & 7).min(bytes);
    let mut done = 0;
    while done < head {
        // SAFETY: aligned elements inside both ranges.
        unsafe { rep_copy_element(src.add(done), dst.add(done), size) };
        done += size;
    }
    let words = (bytes - done) / 8;
    if words > 0 {
        // SAFETY: 8-aligned words inside the destination range.
        let to = unsafe { dst.add(done) }.cast::<u64>();
        // The source's offset from its 8-byte boundary: a multiple of the element size.
        let shift = (s0 + done) & 7;
        // SAFETY: the aligned word holding the first source byte of the words, inside its page.
        let from = unsafe { src.add(done).sub(shift) }.cast::<u64>().cast_mut();
        if shift == 0 {
            for word in 0..words {
                // SAFETY: aligned words inside both ranges.
                unsafe {
                    let value = AtomicU64::from_ptr(from.add(word)).load(Ordering::Relaxed);
                    AtomicU64::from_ptr(to.add(word)).store(value, Ordering::Relaxed);
                }
            }
        } else {
            let (low, high) = (8 * shift as u32, 64 - 8 * shift as u32);
            // SAFETY: the word holds source bytes, so it is inside the source's page.
            let mut lower = unsafe { AtomicU64::from_ptr(from).load(Ordering::Relaxed) };
            for word in 0..words {
                // SAFETY: the next word holds the last source byte of this destination word
                // (`shift` > 0), so it is inside the source's page; `to` as above. The bytes kept
                // from `lower` are not in any destination word stored since its load (the
                // destination is not above the source).
                unsafe {
                    let upper = AtomicU64::from_ptr(from.add(word + 1)).load(Ordering::Relaxed);
                    AtomicU64::from_ptr(to.add(word))
                        .store((lower >> low) | (upper << high), Ordering::Relaxed);
                    lower = upper;
                }
            }
        }
        done += words * 8;
    }
    while done < bytes {
        // SAFETY: aligned elements inside both ranges.
        unsafe { rep_copy_element(src.add(done), dst.add(done), size) };
        done += size;
    }
    true
}

/// The elements of one chunk of a REP STOS with parallel vCPUs; see [`rep_fast_copy`]: the
/// elements up to the first 8-byte boundary and after the last one at their own width, the rest
/// as aligned 8-byte stores of whole elements. `false`: the elements are not aligned (the scalar
/// path runs them one by one).
///
/// # Safety
/// `dst` points at `count * size` bytes inside a live RAM page.
unsafe fn rep_fast_fill(dst: *mut u8, size: u64, count: u64, value: u64) -> bool {
    use std::sync::atomic::AtomicU64;

    let size = size as usize;
    let bytes = count as usize * size;
    let d0 = dst as usize;
    if d0 % size != 0 {
        return false;
    }
    let pattern = match size {
        1 => u64::from(value as u8) * 0x0101_0101_0101_0101,
        2 => u64::from(value as u16) * 0x0001_0001_0001_0001,
        4 => u64::from(value as u32) * 0x0000_0001_0000_0001,
        _ => value,
    };
    let head = (d0.wrapping_neg() & 7).min(bytes);
    let mut done = 0;
    while done < head {
        // SAFETY: aligned elements inside the range.
        unsafe { rep_store_element(dst.add(done), size, value) };
        done += size;
    }
    let words = (bytes - done) / 8;
    // SAFETY: 8-aligned words inside the range.
    let to = unsafe { dst.add(done) }.cast::<u64>();
    for word in 0..words {
        // SAFETY: as above.
        unsafe { AtomicU64::from_ptr(to.add(word)).store(pattern, Ordering::Relaxed) };
    }
    done += words * 8;
    while done < bytes {
        // SAFETY: aligned elements inside the range.
        unsafe { rep_store_element(dst.add(done), size, value) };
        done += size;
    }
    true
}

/// Whether a REP chunk of the TSO engine may take [`rep_fast_copy`] / [`rep_fast_fill`]: always,
/// except in a test that traces the scalar element accesses ([`capture_rep_execution_trace`]),
/// which then runs the scalar path it observes; a trace-free run of the same test takes the fast
/// path, so the two can be compared.
#[inline(always)]
fn rep_fast_elements() -> bool {
    #[cfg(test)]
    {
        REP_EXECUTION_TRACE.with(|trace| trace.get().is_null())
    }
    #[cfg(not(test))]
    {
        true
    }
}

#[inline(always)]
fn rep_before_elements_fence(memory_order: MemoryOrder) {
    if memory_order == MemoryOrder::Tso {
        #[cfg(not(feature = "turbo-no-rep-fence"))]
        {
            #[cfg(test)]
            record_rep_execution_event(RepExecutionEvent::BeforeFence);
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        }
    }
}

#[inline(always)]
fn rep_after_elements_fence(memory_order: MemoryOrder) {
    if memory_order == MemoryOrder::Tso {
        #[cfg(not(feature = "turbo-no-rep-fence"))]
        {
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            #[cfg(test)]
            record_rep_execution_event(RepExecutionEvent::AfterFence);
        }
    }
}

#[cfg(test)]
fn capture_rep_execution_trace<R>(action: impl FnOnce() -> R) -> (R, Vec<RepExecutionEvent>) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            REP_EXECUTION_TRACE.with(|trace| trace.set(std::ptr::null_mut()));
        }
    }

    let mut events = Vec::new();
    REP_EXECUTION_TRACE.with(|trace| {
        assert!(trace.get().is_null(), "REP trace capture cannot be nested");
        trace.set(&mut events);
    });
    let reset = Reset;
    let result = action();
    drop(reset);
    (result, events)
}

/// `turbo-no-rep-fence` sensitivity mutant: one REP element access with the same atomic width and
/// alignment behavior as `RamStorage`, but Relaxed ordering. Keeping the access atomic avoids a
/// Rust data race with the parallel vCPU's accesses to this backing store.
///
/// # Safety
/// `host` must point to the requested 1/2/4/8-byte range within a live RAM page, and naturally
/// aligned for a width-sized access when its address is aligned to that width. `RamStorage`'s
/// backing allocation and page mapping uphold those conditions for the `FastWalk` pointer.
#[cfg(feature = "turbo-no-rep-fence")]
unsafe fn rep_relaxed_load(host: *mut u8, size: u64) -> u64 {
    use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64};

    let ordering = Ordering::Relaxed;
    if (host as usize) % size as usize == 0 {
        // SAFETY: the caller guarantees a live, naturally aligned RAM cell of this width.
        unsafe {
            match size {
                1 => u64::from(AtomicU8::from_ptr(host).load(ordering)),
                2 => u64::from(AtomicU16::from_ptr(host.cast()).load(ordering)),
                4 => u64::from(AtomicU32::from_ptr(host.cast()).load(ordering)),
                _ => AtomicU64::from_ptr(host.cast()).load(ordering),
            }
        }
    } else {
        // Match RamStorage's ascending-byte accesses for a misaligned scalar.
        let mut value = 0u64;
        for byte in 0..size as usize {
            // SAFETY: the caller guarantees the complete scalar range remains in the live page.
            let part = unsafe { AtomicU8::from_ptr(host.add(byte)).load(ordering) };
            value |= u64::from(part) << (byte * 8);
        }
        value
    }
}

/// See [`rep_relaxed_load`].
#[cfg(feature = "turbo-no-rep-fence")]
unsafe fn rep_relaxed_store(host: *mut u8, size: u64, value: u64) {
    use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64};

    let ordering = Ordering::Relaxed;
    if (host as usize) % size as usize == 0 {
        // SAFETY: the caller guarantees a live, naturally aligned RAM cell of this width.
        unsafe {
            match size {
                1 => AtomicU8::from_ptr(host).store(value as u8, ordering),
                2 => AtomicU16::from_ptr(host.cast()).store(value as u16, ordering),
                4 => AtomicU32::from_ptr(host.cast()).store(value as u32, ordering),
                _ => AtomicU64::from_ptr(host.cast()).store(value, ordering),
            }
        }
    } else {
        // Match RamStorage's ascending-byte accesses for a misaligned scalar.
        for byte in 0..size as usize {
            // SAFETY: the caller guarantees the complete scalar range remains in the live page.
            unsafe { AtomicU8::from_ptr(host.add(byte)) }
                .store((value >> (byte * 8)) as u8, ordering);
        }
    }
}

/// The slow path of a guest data access from generated code: one access with the semantics of the
/// general path (walk with A/D, RAM only), and the TLB filled from its walk. Status 0: done (the
/// value of a read is returned); 1: the general path must run the instruction (nothing happened
/// besides accessed/dirty bits the general path sets again).
unsafe extern "C" fn mem_helper(
    ctx: *mut TurboCtx,
    address: u64,
    op: u64,
    value: u64,
    rip: u64,
) -> HelperResult {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    let env = unsafe { &mut *ctx.env };
    let engine = unsafe { &mut *env.engine };
    let size = op & 0xf;
    let write = op & OP_WRITE != 0;
    if write {
        engine.stats.helper_writes += 1;
    } else {
        engine.stats.helper_reads += 1;
    }
    let fallback = HelperResult {
        value: 0,
        status: 1,
    };
    if env
        .native_stop
        .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
    {
        return fallback;
    }
    if op & OP_FILL128 != 0 {
        return fill128(engine, env, address, write, rip);
    }
    if (address & 0xfff) + size > 0x1000 {
        if op & OP_ATOMIC == 0
            && let Some(done) = cross_page_access(engine, env, address, size, write, value)
        {
            return done;
        }
        engine.stats.tlb_fallbacks += 1;
        engine.refuse(Refusal::CrossPage, address);
        return fallback;
    }
    let width = width_of(size);
    if op & OP_MMIO != 0
        && op & OP_ATOMIC == 0
        && let Some(done) = mmio_cached(engine, env, address, size, write, value)
    {
        return done;
    }
    // The fast form of the walk: read-only checks, then the accessed/dirty bits and the access.
    let kind = if write {
        WalkKind::Write
    } else {
        WalkKind::Read
    };
    if let Some(walk) = engine.stabilize_walk(env, address, kind) {
        let page = walk.physical >> 12;
        // SAFETY: the host page of the walk holds the whole access (no page crossing).
        let host = unsafe { walk.host_page.add((address & 0xfff) as usize) };
        if op & OP_ATOMIC != 0 {
            if engine.pt_frames.contains_key(&page)
                || engine.code_bytes.contains_key(&page)
                || env
                    .ram
                    .code_watch_any(GuestPhysicalAddress::new(page << 12))
                || walk
                    .tables
                    .iter()
                    .flatten()
                    .any(|table| table.get() >> 12 == page)
            {
                engine.stats.tlb_fallbacks += 1;
                engine.refuse(Refusal::Watched, address);
                return fallback;
            }
            if !apply_ad(&walk, true) {
                engine.stats.tlb_fallbacks += 1;
                engine.refuse(Refusal::Walk, address);
                return fallback;
            }
            if !engine.fill_atomic_pair_fast(env, address, &walk) {
                engine.stats.tlb_fallbacks += 1;
                engine.refuse(Refusal::Watched, address);
                return fallback;
            }
            let linear_page = address >> 12;
            if engine.wtlb[(linear_page as usize) & (TLB_SIZE - 1)].tag == linear_page {
                return HelperResult {
                    value: 0,
                    status: 0,
                };
            }
            engine.refuse(Refusal::Watched, address);
            return fallback;
        }
        if write {
            if engine.pt_frames.contains_key(&page)
                || engine.overlaps_code(page, walk.physical & 0xfff, size)
                || env
                    .ram
                    .code_watch_any(GuestPhysicalAddress::new(page << 12))
                || walk
                    .tables
                    .iter()
                    .flatten()
                    .any(|table| table.get() >> 12 == page)
            {
                engine.stats.tlb_fallbacks += 1;
                engine.refuse(Refusal::Watched, address);
                return fallback;
            }
            if !apply_ad(&walk, true) {
                engine.stats.tlb_fallbacks += 1;
                engine.refuse(Refusal::Walk, address);
                return fallback;
            }
            #[cfg(not(feature = "turbo-weak-order"))]
            if engine.memory_order == MemoryOrder::Tso {
                std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
            }
            if engine.memory_order == MemoryOrder::Tso {
                if store_ram_scalar(env.ram, walk.physical, size, value).is_err() {
                    engine.stats.tlb_fallbacks += 1;
                    engine.refuse(Refusal::Walk, address);
                    return fallback;
                }
            } else {
                // SAFETY: as above.
                unsafe {
                    match size {
                        1 => *host = value as u8,
                        2 => host.cast::<u16>().write_unaligned(value as u16),
                        4 => host.cast::<u32>().write_unaligned(value as u32),
                        _ => host.cast::<u64>().write_unaligned(value),
                    }
                }
            }
            env.ram
                .note_turbo_write(GuestPhysicalAddress::new(walk.physical), size);
            engine.fill_fast_impl(env, address, &walk, true, FastFill::Immediate);
            return HelperResult {
                value: 0,
                status: 0,
            };
        }
        if !apply_ad(&walk, false) {
            engine.stats.tlb_fallbacks += 1;
            engine.refuse(Refusal::Walk, address);
            return fallback;
        }
        let value = if engine.memory_order == MemoryOrder::Tso {
            match load_ram_scalar(env.ram, walk.physical, size) {
                Ok(value) => value,
                Err(_) => {
                    engine.stats.tlb_fallbacks += 1;
                    engine.refuse(Refusal::Walk, address);
                    return fallback;
                }
            }
        } else {
            // SAFETY: as above.
            unsafe {
                match size {
                    1 => u64::from(*host),
                    2 => u64::from(host.cast::<u16>().read_unaligned()),
                    4 => u64::from(host.cast::<u32>().read_unaligned()),
                    _ => host.cast::<u64>().read_unaligned(),
                }
            }
        };
        #[cfg(not(feature = "turbo-weak-order"))]
        if engine.memory_order == MemoryOrder::Tso {
            std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        }
        engine.fill_fast_impl(env, address, &walk, false, FastFill::Immediate);
        return HelperResult { value, status: 0 };
    }
    if engine.revocation_wait_error.is_some() {
        return fallback;
    }
    if write {
        // Classify first, without effects: a watched page goes to the general path.
        let (physical, tables) =
            match crate::page_walk::translate_long64_2m_ram_read_only_with_tables(
                env.ram,
                &env.paging,
                rip,
                GuestLinearAddress::new(address),
                env.context,
                AccessKind::Write,
            ) {
                Ok(translation) => translation,
                Err(error) => {
                    engine.stats.tlb_fallbacks += 1;
                    engine.refuse(Refusal::of(&error), address);
                    return fallback;
                }
            };
        let page = physical.get() >> 12;
        // Region kind decides whether this is data memory or a device. Host-pointer eligibility
        // is stricter: dynamic PCI framebuffer writes stay on the guarded slow path and must
        // never enter a cached raw-pointer TLB. The tracked store below revalidates the active
        // BAR mapping under the display decode read guard.
        if !matches!(
            env.ram.locate_region_kind(physical, size),
            Ok(crate::MemoryRegionKind::Ram | crate::MemoryRegionKind::Framebuffer)
        ) {
            if op & OP_MMIO != 0
                && let Some(done) = mmio_access(engine, env, address, size, true, value, rip)
            {
                return done;
            }
            engine.stats.tlb_fallbacks += 1;
            engine.refuse(Refusal::NotRam, address);
            return fallback;
        }
        if engine.pt_frames.contains_key(&page)
            || engine.overlaps_code(page, physical.get() & 0xfff, size)
            || tables
                .iter()
                .flatten()
                .any(|table| table.get() >> 12 == page)
        {
            engine.stats.tlb_fallbacks += 1;
            engine.refuse(Refusal::Watched, address);
            return fallback;
        }
    }
    if op & OP_ATOMIC != 0 {
        let request = TrackedAccessRequest {
            instruction_rip: rip,
            address: GuestLinearAddress::new(address),
            context: env.context,
            operation: RamAccessOperation::AtomicTarget { width },
        };
        let report = crate::page_walk::access_long64_2m_ram(env.ram, &env.paging, request, |_| {});
        return match report.outcome {
            Ok(crate::page_walk::TrackedAccessOutcome::Located(_)) => {
                if !engine.fill_atomic_pair(env.ram, address, &report.trace) {
                    engine.refuse(Refusal::Watched, address);
                    return fallback;
                }
                // Filled: run the instruction again (status 0); not filled: the general path.
                let page = address >> 12;
                let index = (page as usize) & (TLB_SIZE - 1);
                if engine.wtlb[index].tag == page {
                    HelperResult {
                        value: 0,
                        status: 0,
                    }
                } else {
                    engine.refuse(Refusal::Watched, address);
                    fallback
                }
            }
            Err(error) => {
                engine.refuse(Refusal::of(&error), address);
                fallback
            }
            _ => {
                engine.refuse(Refusal::Walk, address);
                fallback
            }
        };
    }
    let request = TrackedAccessRequest {
        instruction_rip: rip,
        address: GuestLinearAddress::new(address),
        context: env.context,
        operation: if write {
            RamAccessOperation::Write { width, value }
        } else {
            RamAccessOperation::Read { width }
        },
    };
    let report = crate::page_walk::access_long64_2m_ram(env.ram, &env.paging, request, |_| {});
    match report.outcome {
        Ok(crate::page_walk::TrackedAccessOutcome::Read(value)) => {
            engine.fill(env.ram, address, &report.trace, false);
            HelperResult { value, status: 0 }
        }
        Ok(crate::page_walk::TrackedAccessOutcome::Written) => {
            engine.fill(env.ram, address, &report.trace, true);
            HelperResult {
                value: 0,
                status: 0,
            }
        }
        Err(error) => {
            let refusal = Refusal::of(&error);
            // S7-32: a read of ROM, as the general step's adapter serves it (`rom_read`): the
            // bytes of the region, nothing else happens (the walk set what it sets for any read).
            if !write
                && let crate::page_walk::TrackedAccessError::OperandPhysical {
                    address: physical,
                    source: crate::MemoryAccessError::UnreadableRegion(crate::MemoryRegionKind::Rom),
                } = &error
            {
                let mut bytes = [0u8; 8];
                if env
                    .ram
                    .load_bytes(*physical, &mut bytes[..size as usize])
                    .is_ok()
                {
                    engine.stats.rom_reads += 1;
                    return HelperResult {
                        value: u64::from_le_bytes(bytes),
                        status: 0,
                    };
                }
            }
            if refusal == Refusal::NotRam
                && op & OP_MMIO != 0
                && !write
                && let Some(done) = mmio_access(engine, env, address, size, false, 0, rip)
            {
                return done;
            }
            engine.stats.tlb_fallbacks += 1;
            engine.refuse(refusal, address);
            fallback
        }
        _ => {
            engine.stats.tlb_fallbacks += 1;
            engine.refuse(Refusal::Walk, address);
            fallback
        }
    }
}

/// REG-PIN stage 4: a plain (not locked) scalar access of `size` bytes at `address` whose last
/// bytes are on the next page, made as the general step makes it (`PagedLongModeMemory::read`
/// one translation per byte, `write_crossing_page`): both pages are translated and checked first
/// (RAM, the rights of the access; for a write neither page is a page-table frame, translated or
/// watched code, or a table of either walk), then the accessed/dirty bits of both walks are set
/// and the bytes are read or written, the first page's part first. `None` (nothing done but, at
/// worst, accessed/dirty bits the general step sets again) when either page is refused: the
/// general step runs the instruction. Both pages get their TLB entries.
fn cross_page_access(
    engine: &mut TurboEngine,
    env: &mut RunEnv<'_>,
    address: u64,
    size: u64,
    write: bool,
    value: u64,
) -> Option<HelperResult> {
    let mut bytes = if write { value.to_le_bytes() } else { [0; 8] };
    split_ram_bytes::<false>(engine, env, address, write, &mut bytes[..size as usize])?;
    engine.stats.cross_page_accesses += 1;
    Some(HelperResult {
        value: if write { 0 } else { u64::from_le_bytes(bytes) },
        status: 0,
    })
}

/// Copy a split operand in an interleaved turn. A vector may only take this path on
/// two hits: on a miss its own walker must set accessed bits in span order, and
/// dirty bits before checking generation headroom. A failed read can touch the
/// caller's scratch bytes, so the caller publishes them only on success.
fn split_ram_bytes<const CACHED_ONLY: bool>(
    engine: &mut TurboEngine,
    env: &mut RunEnv<'_>,
    address: u64,
    write: bool,
    bytes: &mut [u8],
) -> Option<()> {
    // Two separate RAM writes are only equivalent to the general step while the engine owns the
    // interleaved memory turn. In particular, never split a parallel-mode write into fragments.
    if env.ram.execution_mode() != crate::ExecutionMode::Interleaved {
        return None;
    }
    let kind = if write {
        WalkKind::Write
    } else {
        WalkKind::Read
    };
    // ISSUE-858: at the top page the next page boundary exits u64; refusing
    // here leaves the access to the general step, whose checked range
    // arithmetic rejects an interval past the end instead of wrapping the
    // second span onto linear page 0.
    let second = (address | 0xfff).checked_add(1)?;
    let first_len = second - address;
    let size = bytes.len() as u64;
    debug_assert!(first_len < size && size <= 16);
    // A matching entry already has the access rights and A/D bits for this operation.
    // Use the pair only within the current interleaved turn, with no outstanding invalidation.
    // On a partial miss walk both pages: stabilizing one can invalidate the other entry.
    let tlb = if write { &engine.wtlb } else { &engine.rtlb };
    let first_page = address >> 12;
    let second_page = second >> 12;
    let first = &tlb[first_page as usize & (TLB_SIZE - 1)];
    let last = &tlb[second_page as usize & (TLB_SIZE - 1)];
    let mut walks = None;
    let (head, tail) = if first.tag == first_page
        && last.tag == second_page
        && !env.ram.watch_pending_for(engine.engine_index)
    {
        ((first.frame << 12) | (address & 0xfff), last.frame << 12)
    } else {
        if CACHED_ONLY {
            return None;
        }
        let pair = [
            engine.stabilize_walk(env, address, kind)?,
            engine.stabilize_walk(env, second, kind)?,
        ];
        let physical = (pair[0].physical, pair[1].physical);
        walks = Some(pair);
        physical
    };
    let parts = [(head, first_len), (tail, size - first_len)];
    if write {
        // Each translated leaf must be ordinary RAM, and each page generation must have room for
        // every byte that the general step would commit there. The virtual pages can alias one
        // physical page, in which case both fragment lengths count against the same generation.
        // Reject before apply_ad or the operand store so the general step handles near-exhaustion
        // cases with its byte-granular commit behavior.
        let alias = head >> 12 == tail >> 12;
        for &(physical, len) in &parts {
            let bytes_to_page = if alias { size } else { len };
            let generation = env
                .ram
                .code_page_generation(GuestPhysicalAddress::new(physical))
                .ok()?;
            generation.checked_add(bytes_to_page)?;
        }
        for &(physical, len) in &parts {
            let page = physical >> 12;
            if engine.pt_frames.contains_key(&page)
                || engine.overlaps_code(page, physical & 0xfff, len)
                || env
                    .ram
                    .code_watch_any(GuestPhysicalAddress::new(page << 12))
                || walks
                    .iter()
                    .flatten()
                    .flat_map(|walk| walk.tables.iter().flatten())
                    .any(|table| table.get() >> 12 == page)
            {
                if !CACHED_ONLY {
                    engine.refuse(Refusal::Watched, address);
                }
                return None;
            }
        }
    } else {
        // A fast translation can also return a framebuffer leaf. The general cross-page
        // path is the fallback for those regions.
        for &(physical, len) in &parts {
            if env
                .ram
                .locate_region_kind(GuestPhysicalAddress::new(physical), len)
                != Ok(crate::MemoryRegionKind::Ram)
            {
                return None;
            }
        }
    }
    if let Some(pair) = &walks
        && (!apply_ad(&pair[0], write) || !apply_ad(&pair[1], write))
    {
        return None;
    }
    let mut at = 0usize;
    if write {
        #[cfg(not(feature = "turbo-weak-order"))]
        if engine.memory_order == MemoryOrder::Tso {
            std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
        }
        for &(physical, len) in &parts {
            let range = at..at + len as usize;
            env.ram
                .store_bytes(GuestPhysicalAddress::new(physical), &bytes[range], |_| {})
                .expect("preflighted interleaved RAM split store must commit");
            at += len as usize;
        }
    } else {
        for &(physical, len) in &parts {
            let range = at..at + len as usize;
            env.ram
                .load_bytes(GuestPhysicalAddress::new(physical), &mut bytes[range])
                .ok()?;
            at += len as usize;
        }
        #[cfg(not(feature = "turbo-weak-order"))]
        if engine.memory_order == MemoryOrder::Tso {
            std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        }
    }
    if let Some(pair) = &walks {
        engine.fill_fast(env, address, &pair[0], write);
        engine.fill_fast(env, second, &pair[1], write);
    }
    Some(())
}

/// S7-32: an `OP_MMIO` access of `size` bytes at `address` that is not RAM, made as the general
/// step makes it: the tracked walk (accessed/dirty bits) and the dispatch of the set loop's step
/// view (its windows, its devices, its `mmio_written` and device-access count). `Some` with status
/// 2 (and the value of a read) when it was done, status 0 when the dispatch was a quiet access the
/// loop has nothing to do after ([`mmio_done_status`]); `Some` with status 1 and the error kept in the
/// engine when the dispatch failed (`MmioBackend`: the run ends with [`TurboExit::DeviceError`]
/// and the loop ends the call as the general step's failed access would, without reaching the
/// device again); `None` when the general path must run the instruction (no dispatch here, an
/// address no window serves, a fault: no device was reached and the walk changed nothing the
/// general step does not set again).
fn mmio_access(
    engine: &mut TurboEngine,
    env: &mut RunEnv<'_>,
    address: u64,
    size: u64,
    write: bool,
    value: u64,
    rip: u64,
) -> Option<HelperResult> {
    // SAFETY: the step view of the set loop, alive and not otherwise used during the run.
    let mmio = unsafe { &*env.mmio? };
    let width = width_of(size);
    let request = TrackedAccessRequest {
        instruction_rip: rip,
        address: GuestLinearAddress::new(address),
        context: env.context,
        operation: if write {
            RamAccessOperation::Write { width, value }
        } else {
            RamAccessOperation::Read { width }
        },
    };
    // Whether this access reached `dispatch`: the quiet flag of the view is that of its last
    // dispatch, which may belong to an earlier access of the run.
    let mut dispatched = false;
    let report = crate::page_walk::access_long64_2m_with_mmio(
        env.ram,
        &env.paging,
        request,
        |_| {},
        mmio.windows(),
        |physical, width, operation| {
            dispatched = true;
            mmio.dispatch(physical, width, operation)
        },
    );
    let value = match report.outcome {
        Ok(crate::page_walk::TrackedAccessOutcome::Read(value)) => value,
        Ok(crate::page_walk::TrackedAccessOutcome::Written) => 0,
        Err(error @ crate::page_walk::TrackedAccessError::MmioBackend { .. }) => {
            engine.device_error = Some(error);
            return Some(HelperResult {
                value: 0,
                status: 1,
            });
        }
        _ => return None,
    };
    engine.stats.mmio_accesses += 1;
    engine.fill_mmio(env.ram, address, &report.trace, write);
    Some(HelperResult {
        value,
        status: if dispatched {
            mmio_done_status(engine, mmio)
        } else {
            2
        },
    })
}

/// The status of a device access that was made (the caller's `dispatch` ran for it, so
/// `last_dispatch_quiet` is this access's): 2 (the template finishes the instruction and the
/// loop owns the boundary after it), or 0 for a quiet access (`BusDevice::quiet_accesses`) the
/// loop has nothing to do after (`SetStepMmio::last_dispatch_quiet`: a quiet read, or a quiet
/// write the loop does not end its quantum after): generated code goes on as after a RAM access.
fn mmio_done_status(engine: &mut TurboEngine, mmio: &dyn crate::bus::SetStepMmio) -> u64 {
    if mmio.last_dispatch_quiet() {
        engine.stats.mmio_quiet_accesses += 1;
        0
    } else {
        2
    }
}

/// [`mmio_access`] for a page whose translation `mtlb` holds: the dispatch alone, without the
/// walks that lead to it (they would find the same device page and set no accessed or dirty bit
/// again: the entry dies with any change of the tables it was made from, as a TLB entry does).
/// `None`: no entry (or nothing may be assumed now), the caller goes on as without the cache.
fn mmio_cached(
    engine: &mut TurboEngine,
    env: &mut RunEnv<'_>,
    address: u64,
    size: u64,
    write: bool,
    value: u64,
) -> Option<HelperResult> {
    let linear_page = address >> 12;
    let entry = engine.mtlb[(linear_page as usize) & (MTLB_SIZE - 1)];
    let need = if write { MTLB_WRITE } else { MTLB_READ };
    if entry.tag != linear_page || entry.addend & need == 0 {
        return None;
    }
    if engine.revocation_wait_error.is_some()
        || env.ram.execution_mode() != crate::ExecutionMode::Interleaved
        || env.ram.watch_pending_for(engine.engine_index)
    {
        return None;
    }
    // SAFETY: the step view of the set loop, alive and not otherwise used during the run.
    let mmio = unsafe { &*env.mmio? };
    let width = width_of(size);
    let physical = GuestPhysicalAddress::new(((entry.frame & !SEEN) << 12) | (address & 0xfff));
    // The windows are the dispatch's own and may move (a reprogrammed BAR): asked every time.
    if !crate::page_walk::mmio_window_serves_with_memory(
        env.ram,
        Some(mmio.windows()),
        physical,
        width.bytes(),
    ) {
        return None;
    }
    let operation = if write {
        RamAccessOperation::Write { width, value }
    } else {
        RamAccessOperation::Read { width }
    };
    match mmio.dispatch(physical, width.bytes(), operation) {
        Ok(read) => {
            engine.stats.mmio_accesses += 1;
            Some(HelperResult {
                value: if write { 0 } else { read },
                status: mmio_done_status(engine, mmio),
            })
        }
        Err(crate::page_walk::MmioDispatchError::Backend(message)) => {
            engine.device_error = Some(crate::page_walk::TrackedAccessError::MmioBackend {
                address: physical,
                message,
            });
            Some(HelperResult {
                value: 0,
                status: 1,
            })
        }
    }
}

/// S7-32: the TLB entry for a 16-byte access at `address` of the SSE templates (`OP_FILL128`):
/// the fast walk with the accessed (and, for a write, dirty) bits the general path's walk sets,
/// then the fill. Status 0: the entry is there (the template checks again); 1: the general path
/// runs the instruction (a crossing, a walk the fast form does not take, a watched page: nothing
/// happened).
fn fill128(
    engine: &mut TurboEngine,
    env: &mut RunEnv<'_>,
    address: u64,
    write: bool,
    rip: u64,
) -> HelperResult {
    let fallback = HelperResult {
        value: 0,
        status: 1,
    };
    if (address & 0xfff) + 16 > 0x1000 {
        engine.stats.tlb_fallbacks += 1;
        engine.refuse(Refusal::CrossPage, address);
        return fallback;
    }
    let kind = if write {
        WalkKind::Write
    } else {
        WalkKind::Read
    };
    let Some(walk) = engine.stabilize_walk(env, address, kind) else {
        if engine.revocation_wait_error.is_some() {
            return fallback;
        }
        engine.stats.tlb_fallbacks += 1;
        let refusal = if engine.profile.is_some() {
            // Why, for the profile only: the read-only walk of the general path.
            match crate::page_walk::translate_long64_2m_ram_read_only_with_tables(
                env.ram,
                &env.paging,
                rip,
                GuestLinearAddress::new(address),
                env.context,
                if write {
                    AccessKind::Write
                } else {
                    AccessKind::Read
                },
            ) {
                Err(error) => Refusal::of(&error),
                Ok((physical, _)) if env.ram.ram_page_host_ptr(physical).is_none() => {
                    Refusal::NotRam
                }
                Ok(_) => Refusal::Walk,
            }
        } else {
            Refusal::Walk
        };
        engine.refuse(refusal, address);
        return fallback;
    };
    let page = walk.physical >> 12;
    if write
        && (engine.pt_frames.contains_key(&page)
            || engine.code_bytes.contains_key(&page)
            || walk
                .tables
                .iter()
                .flatten()
                .any(|table| table.get() >> 12 == page))
    {
        engine.stats.tlb_fallbacks += 1;
        engine.refuse(Refusal::Watched, address);
        return fallback;
    }
    if !apply_ad(&walk, write) {
        engine.stats.tlb_fallbacks += 1;
        engine.refuse(Refusal::Walk, address);
        return fallback;
    }
    engine.fill_fast_impl(env, address, &walk, write, FastFill::Immediate128);
    let linear_page = address >> 12;
    let tlb = if write { &engine.wtlb } else { &engine.rtlb };
    if tlb[(linear_page as usize) & (TLB_SIZE - 1)].tag == linear_page {
        HelperResult {
            value: 0,
            status: 0,
        }
    } else {
        engine.stats.tlb_fallbacks += 1;
        engine.refuse(Refusal::Watched, address);
        fallback
    }
}

/// REG-PIN stage 7: a 16-byte access of an SSE template that crosses a page boundary
/// (`cross128`), made as the general step makes it (`access_long64_2m_ram_vector`): the first
/// span's walk and its region, then the second span's, then, for a store, the dirty bits of both
/// leaves, the room of the code page generations and the two spans of bytes (the first first).
/// The template's XMM register (`ctx.xmm` of `xmm`) is the operand. Status 0: done, both TLB
/// entries filled; 1: the general step runs the instruction (nothing stored; at worst the
/// accessed bit of a page whose walk it repeats).
unsafe extern "C" fn cross128_helper(
    ctx: *mut TurboCtx,
    xmm: u64,
    write: u64,
    address: u64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    let register = ctx.xmm as *mut [u8; 16];
    if register.is_null() {
        return 1;
    }
    // SAFETY: `ctx.xmm` is the XMM array of the run's FP member (16 bytes a register).
    let operand = unsafe { &mut *register.add((xmm & 0xf) as usize) };
    // SAFETY: the run's environment, as in `mem_helper`.
    let env = unsafe { &mut *ctx.env };
    let engine = unsafe { &mut *env.engine };
    if cross128(engine, env, address, write != 0, operand) {
        engine.stats.sse_cross_page_accesses += 1;
        0
    } else {
        1
    }
}

/// [`cross128_helper`] of an access at `address` with the bytes in `operand` (the XMM register of
/// the run). `false`: the general step runs the instruction.
fn cross128(
    engine: &mut TurboEngine,
    env: &mut RunEnv<'_>,
    address: u64,
    write: bool,
    operand: &mut [u8; 16],
) -> bool {
    if env
        .native_stop
        .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
    {
        return false;
    }
    // Two separate RAM writes are only equivalent to the general step while the engine owns the
    // interleaved memory turn, as for a scalar split (`cross_page_access`).
    if write && env.ram.execution_mode() != crate::ExecutionMode::Interleaved {
        engine.stats.tlb_fallbacks += 1;
        engine.refuse(Refusal::CrossPage, address);
        return false;
    }
    // Keep the architectural register untouched until both halves have been read.
    let mut bytes = *operand;
    if split_ram_bytes::<true>(engine, env, address, write, &mut bytes).is_some() {
        if !write {
            *operand = bytes;
        }
        return true;
    }
    if !write {
        // REG-PIN stage 9: the read direction is `read128` itself (the PCMPISTRI memory form
        // reads the same 16 bytes).
        let Some(bytes) = read128(engine, env, address) else {
            return false;
        };
        *operand = bytes;
        return true;
    }
    let Some((walks, lengths)) = lanes(engine, env, address, true) else {
        return false;
    };
    let [Some(first), Some(last)] = walks else {
        return false;
    };
    let [first_len, last_len] = lengths;
    let parts = [(first.physical, first_len), (last.physical, last_len)];
    {
        // The dirty bits come after both pages validated, as the general step commits them after
        // its two walks, and before its `store_bytes` checks the room of the generations.
        if !apply_ad(&first, true) || !apply_ad(&last, true) {
            engine.stats.tlb_fallbacks += 1;
            engine.refuse(Refusal::Walk, address);
            return false;
        }
        // The two spans can alias one physical page: its generation takes both parts.
        for &(physical, _) in &parts {
            let page = physical >> 12;
            let bytes = parts
                .iter()
                .filter(|(other, _)| other >> 12 == page)
                .map(|(_, len)| *len as u64)
                .sum::<u64>();
            let Ok(generation) = env
                .ram
                .code_page_generation(GuestPhysicalAddress::new(physical))
            else {
                engine.stats.tlb_fallbacks += 1;
                engine.refuse(Refusal::NotRam, physical);
                return false;
            };
            if generation.checked_add(bytes).is_none() {
                engine.stats.tlb_fallbacks += 1;
                engine.refuse(Refusal::Walk, address);
                return false;
            }
        }
        // A write the TLB must not make: a table frame, bytes of translated code or a table of a
        // walk (the general step makes it, with the code cache through its journal).
        for &(physical, len) in &parts {
            let page = physical >> 12;
            if engine.pt_frames.contains_key(&page)
                || engine.overlaps_code(page, physical & 0xfff, len as u64)
                || env
                    .ram
                    .code_watch_any(GuestPhysicalAddress::new(page << 12))
                || first
                    .tables
                    .iter()
                    .flatten()
                    .chain(last.tables.iter().flatten())
                    .any(|table| table.get() >> 12 == page)
            {
                engine.stats.tlb_fallbacks += 1;
                engine.refuse(Refusal::Watched, address);
                return false;
            }
        }
        #[cfg(not(feature = "turbo-weak-order"))]
        if engine.memory_order == MemoryOrder::Tso {
            std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
        }
        let mut at = 0usize;
        for &(physical, len) in &parts {
            let range = at..at + len;
            if env
                .ram
                .store_bytes(
                    GuestPhysicalAddress::new(physical),
                    &operand[range],
                    &mut |_| {},
                )
                .is_err()
            {
                // After the preflight the store cannot fail; if it does, the general step
                // repeats the whole access (a store of the same bytes is idempotent).
                engine.stats.tlb_fallbacks += 1;
                engine.refuse(Refusal::Walk, physical);
                return false;
            }
            at += len;
        }
    }
    engine.fill_fast(env, address, &first, true);
    engine.fill_fast(env, address + first_len as u64, &last, true);
    true
}

/// REG-PIN stage 9: the walks, the regions and the accessed bits of the two spans of a 16-byte
/// access at `address`, in the general step's order (`access_long64_2m_ram_vector`): the first
/// span's walk, its region, the second span's walk, its region. A walk that succeeds leaves the
/// accessed bits of the entries it reached (the dirty bit of no leaf); `None`: the general step
/// runs the instruction (the bits of the pages it walked stay as they are).
fn lanes(
    engine: &mut TurboEngine,
    env: &mut RunEnv<'_>,
    address: u64,
    write: bool,
) -> Option<([Option<FastWalk>; 2], [usize; 2])> {
    let kind = if write {
        WalkKind::Write
    } else {
        WalkKind::Read
    };
    // ISSUE-858: a crossing access in the top page would wrap the second
    // span onto linear page 0; refuse it (the general step rejects the
    // range past the end of the address space). Non-crossing accesses in
    // the top page have an empty second span and are unaffected.
    if (address | 0xfff) == u64::MAX && address & 0xfff > 0xFF0 {
        return None;
    }
    let second = (address | 0xfff).wrapping_add(1);
    // A page-aligned access does not cross: its second span is empty and has no walk.
    let first_len = (second.wrapping_sub(address) as usize).min(16);
    let spans = [(address, first_len), (second, 16 - first_len)];
    let mut walks = [None, None];
    for (slot, &(span, len)) in walks.iter_mut().zip(&spans) {
        if len == 0 {
            continue;
        }
        let Some(walk) = engine.stabilize_walk(env, span, kind) else {
            engine.stats.tlb_fallbacks += 1;
            engine.refuse(Refusal::Walk, span);
            return None;
        };
        if !apply_ad(&walk, false) {
            engine.stats.tlb_fallbacks += 1;
            engine.refuse(Refusal::Walk, span);
            return None;
        }
        if !matches!(
            env.ram
                .locate_region_kind(GuestPhysicalAddress::new(walk.physical), len as u64),
            Ok(crate::MemoryRegionKind::Ram)
        ) {
            engine.stats.tlb_fallbacks += 1;
            engine.refuse(Refusal::NotRam, span);
            return None;
        }
        *slot = Some(walk);
    }
    Some((walks, [first_len, 16 - first_len]))
}

/// REG-PIN stage 9: the 16 bytes at the linear `address`, read as the general step's vector
/// read (`access_long64_2m_ram_vector`): both spans' walks and regions (the accessed bits),
/// then the bytes, the first span first (a crossing included). `None`: the general step runs
/// the instruction (no byte of the register changed; at worst an accessed bit of a page whose
/// walk it repeats).
fn read128(engine: &mut TurboEngine, env: &mut RunEnv<'_>, address: u64) -> Option<[u8; 16]> {
    let (walks, lengths) = lanes(engine, env, address, false)?;
    let mut bytes = [0u8; 16];
    let mut at = 0usize;
    for (walk, len) in walks.iter().zip(lengths) {
        let Some(walk) = walk else {
            continue;
        };
        let range = at..at + len;
        if env
            .ram
            .load_bytes(GuestPhysicalAddress::new(walk.physical), &mut bytes[range])
            .is_err()
        {
            engine.stats.tlb_fallbacks += 1;
            engine.refuse(Refusal::Walk, walk.physical);
            return None;
        }
        at += len;
    }
    for (walk, span) in walks
        .iter()
        .zip([address, (address | 0xfff).wrapping_add(1)])
    {
        if let Some(walk) = walk {
            engine.fill_fast(env, span, walk, false);
        }
    }
    Some(bytes)
}

/// The end of a logical quantum the set loop offers the board for a fast transition: the
/// instructions it retired and the CPL of the state.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FastQuantumEnd {
    pub retired: u64,
    pub cpl: usize,
}

/// A new logical quantum the board granted: its budget and whether the deadline cut it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FastQuantumStart {
    pub budget: u64,
    pub cut_by_deadline: bool,
    /// The source was asked again (it caught up with the clock): its saved answer is stale.
    pub fresh_source: bool,
    /// What an RDTSC of the new quantum reads (the clock does not move inside a quantum).
    pub tsc: u64,
}

/// What the board hands the set loop in turbo mode.
pub(crate) struct TurboHook<'a> {
    pub engine: &'a mut TurboEngine,
    /// Permit exact per-instruction IRQ polling batches for the Windows parallel BSP.
    pub exact_irq_poll: bool,
    /// The caller takes a run that ends before its budget as the end of the quantum
    /// ([`TurboEngine::short_quantum`], set from here for every run of the call).
    pub short_quantum: bool,
    /// The kick byte shared with the parallel scheduler and this engine's generated code.
    pub native_stop: Option<&'a std::sync::atomic::AtomicU8>,
    /// The scheduler wake operation used to kick a peer engine.
    pub kick_peer: Option<&'a (dyn Fn(usize) + Sync)>,
    /// The RDTSC tick of the board (raised by every RDTSC).
    pub tick: Option<&'a std::sync::atomic::AtomicBool>,
    /// The board's transition between two quanta ended by an RDTSC tick alone, done without
    /// leaving the loop: `None` when the board must see the boundary itself.
    pub fast_quantum: Option<
        &'a mut dyn FnMut(
            FastQuantumEnd,
            Option<&dyn crate::irq_source::BoardIrqSource>,
        ) -> Option<FastQuantumStart>,
    >,
}

/// Whether the `#UD`/`#NM` gate of the SSE forms of the FP member is open: CR0.EM = 0 and
/// CR4.OSFXSR = 1 (else `#UD`), CR0.TS = 0 (else `#NM`), both registers carried (the set's
/// `sse_cpl0_gate`, `step_xmm_handler_form` and the S2-34/S2-38/S2-39 executors).
fn sse_gate_open(state: &LongModeState) -> bool {
    const CR0_EM: u64 = 1 << 2;
    const CR0_TS: u64 = 1 << 3;
    const CR4_OSFXSR: u64 = 1 << 9;
    matches!(
        (state.cr0, state.cr4),
        (Some(cr0), Some(cr4)) if cr0 & (CR0_EM | CR0_TS) == 0 && cr4 & CR4_OSFXSR != 0
    )
}

/// The CPL of `state` (the RPL of CS; 0 while CS is not modelled).
fn cpl_of(state: &LongModeState) -> u8 {
    state.cs_selector.map_or(0, |selector| (selector & 3) as u8)
}

/// Admission of generated code: no TF/RF, no STI/MOV SS shadow, running (the CPL decides
/// [`CodeMode::of`] in the set loop).
pub(crate) fn admits(state: &LongModeState) -> bool {
    const TF: u64 = 1 << 8;
    const RF: u64 = 1 << 16;
    state.rflags & (TF | RF) == 0
        && state.sti_shadow == Some(od_isa::StiShadow::Clear)
        && state
            .activity
            .is_none_or(|activity| activity == od_isa::CpuActivity::Running)
}

/// REP MOVS/STOS of generated code (forward, 64-bit addresses): the iterations of the general path
/// (`REP_ITERATION_WORK_LIMIT` at most per execution) when every page they touch is plain RAM and
/// no written page is watched. A read-only check of every page first, in the order of the first
/// touch; then the iterations, the first access of every page through the tracked walk (accessed
/// and dirty bits as the general path sets them), the others through the host page. Status 0: done
/// and retired; 1: nothing happened, the general path runs it; 2: the limit was reached (registers
/// moved, not retired).
unsafe extern "C" fn rep_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    params: u64,
    length: u64,
    rip: u64,
    iter_budget: u64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`; the
    // engine is reached through the raw pointer only before and after `rep_run`.
    let engine = unsafe { (*(*ctx).env).engine };
    let started = unsafe { (*engine).profile.is_some() }.then(std::time::Instant::now);
    // SAFETY: as for `rep_helper`.
    let status = unsafe { rep_run(ctx, state, params, length, rip, iter_budget) };
    // SAFETY: `rep_run` returned; nothing else borrows the engine.
    let engine = unsafe { &mut *engine };
    if status == 1 {
        engine.refusal = Some(Refusal::Rep);
    }
    // Only with the profile (`started`): no second test of the engine's profile without it.
    if let Some(started) = started
        && let Some(profile) = engine.profile.as_deref_mut()
    {
        profile.rep_nanos += started.elapsed().as_nanos() as u64;
        match status {
            1 => profile.rep_refused += 1,
            2 => profile.rep_partial += 1,
            _ => {}
        }
    }
    status
}

/// The body of [`rep_helper`].
unsafe fn rep_run(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    params: u64,
    length: u64,
    rip: u64,
    iter_budget: u64,
) -> u64 {
    // REP LODS (params bit 0x40) runs its own element loop after `scas_helper`.
    if params & 0x40 != 0 {
        // SAFETY: called only from generated code during `TurboEngine::run`.
        return unsafe { rep_lods_run(ctx, state, params, length, rip) };
    }
    // SAFETY: called only from generated code during `TurboEngine::run`.
    let ctx = unsafe { &mut *ctx };
    let env = unsafe { &mut *ctx.env };
    let engine = unsafe { &mut *env.engine };
    let state = unsafe { &mut *state };
    ctx.rep_consumed = 0;
    if env
        .native_stop
        .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
    {
        return 1;
    }
    let size = params & 0xf;
    let movs = params & 0x10 != 0;
    engine.stats.rep_calls += 1;
    const DF: u64 = 1 << 10;
    let backward = state.rflags & DF != 0;
    // ADR-0023 C2b/T1: at CPL3 the traced forward forms (`cpl3_rep_string_form`, whose
    // template passes a nonzero `iter_budget`) charge one budget unit per iteration;
    // DF = 1 traced forms keep the whole-string rule, as the CPL3 entry's budgeted path
    // only takes the forward shapes.
    let budgeted = iter_budget > 0 && !backward;
    use od_isa::Register;
    let count = state.gpr[Register::Rcx as usize];
    if count == 0 {
        ctx.rep_consumed = 1;
        state.rip = rip.wrapping_add(length);
        return 0;
    }
    // A budgeted form runs to the iteration budget (no work-limit cut: the CPL3 budgeted
    // path has none, its partials are the budget's); every other form keeps the general
    // path's work limit.
    let limit = if budgeted {
        iter_budget
    } else {
        od_isa::execute::REP_ITERATION_WORK_LIMIT
    };
    let n = count.min(limit);
    let rsi = state.gpr[Register::Rsi as usize];
    let rdi = state.gpr[Register::Rdi as usize];
    // The address of element `idx` of the run (direction from DF).
    let at = |base: u64, idx: u64| {
        if backward {
            base.wrapping_sub(idx * size)
        } else {
            base.wrapping_add(idx * size)
        }
    };
    // Every element inside one page (the general path splits a crossing element).
    if rdi & (size - 1) != 0 && (backward || (rdi & 0xfff) + n * size > 0x1000) {
        let crosses = (0..n).any(|i| {
            let a = at(rdi, i);
            (a & 0xfff) + size > 0x1000
        });
        if crosses {
            return 1;
        }
    }
    if movs && rsi & (size - 1) != 0 && (backward || (rsi & 0xfff) + n * size > 0x1000) {
        let crosses = (0..n).any(|i| {
            let a = at(rsi, i);
            (a & 0xfff) + size > 0x1000
        });
        if crosses {
            return 1;
        }
    }
    // Chunks: runs of elements with one source page and one destination page.
    struct Chunk {
        count: u64,
        src: usize,
        dst: usize,
    }
    let mut walks: Vec<(u64, FastWalk)> = Vec::new(); // (linear page, walk), first touch order
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut i = 0u64;
    let mut src_walk = usize::MAX;
    let mut dst_walk = usize::MAX;
    let mut src_page = u64::MAX;
    let mut dst_page = u64::MAX;
    while i < n {
        let d = at(rdi, i);
        let mut left = if backward {
            (d & 0xfff) / size + 1
        } else {
            (0x1000 - (d & 0xfff)).div_ceil(size)
        };
        if movs {
            let a = at(rsi, i);
            if a >> 12 != src_page {
                src_page = a >> 12;
                let Some(walk) = engine.rep_walk(env, a & !0xfff, WalkKind::Read) else {
                    return 1;
                };
                walks.push((src_page, walk));
                src_walk = walks.len() - 1;
            }
            left = left.min(if backward {
                (a & 0xfff) / size + 1
            } else {
                (0x1000 - (a & 0xfff)).div_ceil(size)
            });
        }
        if d >> 12 != dst_page {
            dst_page = d >> 12;
            let Some(walk) = engine.rep_walk(env, d & !0xfff, WalkKind::Write) else {
                return 1;
            };
            walks.push((dst_page, walk));
            dst_walk = walks.len() - 1;
        }
        let count = left.min(n - i);
        chunks.push(Chunk {
            count,
            src: src_walk,
            dst: dst_walk,
        });
        i += count;
    }
    engine.stats.rep_pages += walks.len() as u64;
    // The table frames of the walks: no element may read or write one of them while an
    // accessed/dirty bit of the walks is still to be set (the general path interleaves them), and
    // none may be written at all (the translation would change between elements).
    let mut tables: Vec<u64> = Vec::new();
    for (_, walk) in &walks {
        for table in walk.tables.iter().flatten() {
            tables.push(table.get() >> 12);
        }
    }
    let mut ad_pending = false;
    for (index, (_, walk)) in walks.iter().enumerate() {
        let write = chunks.iter().any(|chunk| chunk.dst == index);
        if walk.needs_ad(write) {
            ad_pending = true;
        }
    }
    let mut table_writes: Vec<u64> = Vec::new();
    let mut code_writes: Vec<(u64, u64, u64)> = Vec::new(); // (frame, start, end) in the page
    for chunk in &chunks {
        let frame = walks[chunk.dst].1.physical >> 12;
        if env
            .ram
            .code_watch_any(GuestPhysicalAddress::new(frame << 12))
        {
            return 1;
        }
        if tables.contains(&frame) {
            return 1;
        }
        if movs && ad_pending && tables.contains(&(walks[chunk.src].1.physical >> 12)) {
            return 1;
        }
        if engine.pt_frames.contains_key(&frame) && !table_writes.contains(&frame) {
            table_writes.push(frame);
        }
    }
    if env
        .native_stop
        .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
    {
        return 1;
    }
    for (index, (_, walk)) in walks.iter().enumerate() {
        let write = chunks.iter().any(|chunk| chunk.dst == index);
        if !walk.apply(write) {
            engine.refusal = Some(Refusal::Rep);
            return 1;
        }
    }
    if env
        .native_stop
        .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
    {
        return 1;
    }
    rep_before_elements_fence(engine.memory_order);
    // The elements.
    let accumulator = state.gpr[Register::Rax as usize] & width_mask(size);
    let mut i = 0u64;
    let mut interrupted = false;
    for chunk in &chunks {
        if env
            .native_stop
            .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
        {
            interrupted = true;
            break;
        }
        let d = at(rdi, i);
        let dst_walk = &walks[chunk.dst].1;
        // The chunk's lowest destination offset in its page (the first element's offset
        // going forward, the last element's going backward).
        let low = if backward {
            (d & 0xfff) - (chunk.count - 1) * size
        } else {
            d & 0xfff
        };
        // SAFETY: the chunk stays inside the destination's host page.
        let dst = unsafe { dst_walk.host_page.add(low as usize) };
        let bytes = (chunk.count * size) as usize;
        let frame = dst_walk.physical >> 12;
        if engine.code_bytes.contains_key(&frame)
            || env
                .ram
                .code_watch_any(GuestPhysicalAddress::new(frame << 12))
        {
            code_writes.push((frame, low, low + bytes as u64));
        }
        // The chunk took `rep_fast_copy` / `rep_fast_fill` (the TSO engine only).
        let mut fast = false;
        if movs {
            let a = at(rsi, i);
            // SAFETY: as above for the source page.
            let source_walk = &walks[chunk.src].1;
            let source_offset = a & 0xfff;
            if backward {
                // Backward elements copy in iteration order (at() already walks down), one
                // element at a time (a store may feed a later element's load when the ranges
                // overlap); the bulk/fast paths below are forward-only.
                for e in 0..chunk.count {
                    let soff = (at(rsi, i + e) & 0xfff) as usize;
                    let doff = (at(rdi, i + e) & 0xfff) as usize;
                    #[cfg(not(feature = "turbo-no-rep-fence"))]
                    if engine.memory_order == MemoryOrder::Tso {
                        let element =
                            load_ram_scalar(env.ram, source_walk.physical + soff as u64, size)
                                .expect(
                                    "REP MOVS backward source remains in the prevalidated RAM page",
                                );
                        #[cfg(test)]
                        record_rep_execution_event(RepExecutionEvent::ElementRead);
                        store_ram_scalar(
                            env.ram,
                            dst_walk.physical + doff as u64,
                            size,
                            element,
                        )
                        .expect("REP MOVS backward destination remains in the prevalidated RAM page");
                        #[cfg(test)]
                        record_rep_execution_event(RepExecutionEvent::ElementWrite);
                    } else {
                        // SAFETY: both elements stay inside their host pages.
                        unsafe {
                            std::ptr::copy(
                                source_walk.host_page.add(soff),
                                dst_walk.host_page.add(doff),
                                size as usize,
                            )
                        };
                    }
                    #[cfg(feature = "turbo-no-rep-fence")]
                    {
                        // SAFETY: the chunk walk bounds this element to the live pages.
                        let element =
                            unsafe { rep_relaxed_load(source_walk.host_page.add(soff), size) };
                        #[cfg(test)]
                        record_rep_execution_event(RepExecutionEvent::ElementRead);
                        unsafe { rep_relaxed_store(dst_walk.host_page.add(doff), size, element) };
                        #[cfg(test)]
                        record_rep_execution_event(RepExecutionEvent::ElementWrite);
                    }
                }
            } else if engine.memory_order == MemoryOrder::Tso {
                // Aligned elements: relaxed atomic accesses of whole elements through the host
                // pages (`rep_fast_copy`). Otherwise the RAM scalar API, backed by audited
                // AtomicU{8,16,32,64} accesses (or bytewise split accesses when misaligned), one
                // element at a time: optimization cannot widen REP elements into a Q-width vector
                // access that would split one.
                // SAFETY: the chunk stays inside both host pages.
                fast = rep_fast_elements()
                    && unsafe {
                        rep_fast_copy(
                            source_walk.host_page.add(source_offset as usize),
                            dst,
                            size,
                            chunk.count,
                        )
                    };
                for e in 0..if fast { 0 } else { chunk.count } {
                    let offset = source_offset + e * size;
                    #[cfg(not(feature = "turbo-no-rep-fence"))]
                    let source = source_walk.physical + offset;
                    #[cfg(not(feature = "turbo-no-rep-fence"))]
                    let destination = dst_walk.physical + (d & 0xfff) + e * size;
                    #[cfg(feature = "turbo-no-rep-fence")]
                    // SAFETY: the chunk walk bounds this element to the live source page.
                    let element = unsafe {
                        rep_relaxed_load(source_walk.host_page.add(offset as usize), size)
                    };
                    #[cfg(not(feature = "turbo-no-rep-fence"))]
                    let element = load_ram_scalar(env.ram, source, size)
                        .expect("REP MOVS source remains in the prevalidated RAM page");
                    #[cfg(test)]
                    record_rep_execution_event(RepExecutionEvent::ElementRead);
                    #[cfg(feature = "turbo-no-rep-fence")]
                    // SAFETY: the chunk walk bounds this element to the live destination page.
                    unsafe {
                        rep_relaxed_store(
                            dst_walk.host_page.add(((d & 0xfff) + e * size) as usize),
                            size,
                            element,
                        )
                    };
                    #[cfg(not(feature = "turbo-no-rep-fence"))]
                    store_ram_scalar(env.ram, destination, size, element)
                        .expect("REP MOVS destination remains in the prevalidated RAM page");
                    #[cfg(test)]
                    record_rep_execution_event(RepExecutionEvent::ElementWrite);
                }
            } else {
                // Preserve the Relaxed bulk-copy path. For forward-overlapping ranges, copy each
                // element in order so a previous store can feed the next element's load.
                let src = unsafe { source_walk.host_page.add(source_offset as usize) };
                let (s0, d0) = (src as usize, dst as usize);
                if d0 >= s0 + bytes || s0 >= d0 + bytes || d0 <= s0 {
                    // SAFETY: both ranges stay inside their host pages.
                    unsafe { std::ptr::copy(src, dst, bytes) };
                } else {
                    for e in 0..chunk.count as usize {
                        // SAFETY: the chunk stays inside both host pages.
                        unsafe {
                            std::ptr::copy(
                                src.add(e * size as usize),
                                dst.add(e * size as usize),
                                size as usize,
                            )
                        };
                    }
                }
            }
        } else if backward {
            for e in 0..chunk.count {
                let doff = (at(rdi, i + e) & 0xfff) as usize;
                #[cfg(not(feature = "turbo-no-rep-fence"))]
                if engine.memory_order == MemoryOrder::Tso {
                    store_ram_scalar(env.ram, dst_walk.physical + doff as u64, size, accumulator)
                        .expect(
                            "REP STOS backward destination remains in the prevalidated RAM page",
                        );
                    #[cfg(test)]
                    record_rep_execution_event(RepExecutionEvent::ElementWrite);
                } else {
                    // SAFETY: the element stays inside the destination host page.
                    unsafe {
                        match size {
                            1 => *dst_walk.host_page.add(doff) = accumulator as u8,
                            2 => dst_walk
                                .host_page
                                .add(doff)
                                .cast::<u16>()
                                .write_unaligned(accumulator as u16),
                            4 => dst_walk
                                .host_page
                                .add(doff)
                                .cast::<u32>()
                                .write_unaligned(accumulator as u32),
                            _ => dst_walk
                                .host_page
                                .add(doff)
                                .cast::<u64>()
                                .write_unaligned(accumulator),
                        }
                    };
                }
                #[cfg(feature = "turbo-no-rep-fence")]
                {
                    // SAFETY: the chunk walk bounds this element to the live page.
                    unsafe { rep_relaxed_store(dst_walk.host_page.add(doff), size, accumulator) };
                    #[cfg(test)]
                    record_rep_execution_event(RepExecutionEvent::ElementWrite);
                }
            }
        } else {
            if engine.memory_order == MemoryOrder::Tso {
                // SAFETY: the chunk stays inside the destination's host page.
                fast = rep_fast_elements()
                    && unsafe { rep_fast_fill(dst, size, chunk.count, accumulator) };
                for e in 0..if fast { 0 } else { chunk.count } {
                    #[cfg(not(feature = "turbo-no-rep-fence"))]
                    let destination = dst_walk.physical + (d & 0xfff) + e * size;
                    #[cfg(feature = "turbo-no-rep-fence")]
                    // SAFETY: the chunk walk bounds this element to the live destination page.
                    unsafe {
                        rep_relaxed_store(
                            dst_walk.host_page.add(((d & 0xfff) + e * size) as usize),
                            size,
                            accumulator,
                        )
                    };
                    #[cfg(not(feature = "turbo-no-rep-fence"))]
                    store_ram_scalar(env.ram, destination, size, accumulator)
                        .expect("REP STOS destination remains in the prevalidated RAM page");
                    #[cfg(test)]
                    record_rep_execution_event(RepExecutionEvent::ElementWrite);
                }
            } else {
                // SAFETY: inside the destination's host page.
                unsafe {
                    match size {
                        1 => std::ptr::write_bytes(dst, accumulator as u8, bytes),
                        2 => {
                            for e in 0..chunk.count as usize {
                                dst.add(e * 2)
                                    .cast::<u16>()
                                    .write_unaligned(accumulator as u16);
                            }
                        }
                        4 => {
                            for e in 0..chunk.count as usize {
                                dst.add(e * 4)
                                    .cast::<u32>()
                                    .write_unaligned(accumulator as u32);
                            }
                        }
                        _ => {
                            for e in 0..chunk.count as usize {
                                dst.add(e * 8).cast::<u64>().write_unaligned(accumulator);
                            }
                        }
                    }
                }
            }
        }
        if fast {
            // The scalar memory API raises the generation of the page with every element; the
            // fast elements raise it once for the chunk, after the data: the fetch caches of the
            // other vCPUs see a write to a table frame by it.
            env.ram.raise_turbo_write_generations(
                GuestPhysicalAddress::new((frame << 12) | low),
                bytes as u64,
            );
        }
        env.ram
            .note_turbo_write(GuestPhysicalAddress::new((frame << 12) | low), bytes as u64);
        i += chunk.count;
        #[cfg(test)]
        rep_test_after_chunk(fast);
    }
    rep_after_elements_fence(engine.memory_order);
    state.gpr[Register::Rsi as usize] = if movs { at(rsi, i) } else { rsi };
    state.gpr[Register::Rdi as usize] = at(rdi, i);
    state.gpr[Register::Rcx as usize] = count - i;
    let changed = !table_writes.is_empty() || !code_writes.is_empty();
    for frame in table_writes {
        engine.table_written(env.ram, frame, 0, 0x1000);
    }
    for (frame, start, end) in code_writes {
        engine.note_code_write(env.ram, (frame << 12) + start, end - start);
        // A page the engine holds no code of any more stays watched by memory otherwise.
    }
    let retired = !(interrupted || count > limit);
    ctx.rep_consumed = if budgeted {
        if retired { i.max(1) } else { i }
    } else if retired {
        1
    } else {
        0
    };
    if interrupted || count > limit {
        return 2;
    }
    state.rip = rip.wrapping_add(length);
    if changed { 4 } else { 0 }
}

/// REP LODS of generated code (`size` bytes per element, direction from DF, address size 32 when
/// params bit 0x20 is set): the iterations of `od_isa::execute`'s `RepLods` arm — one read of flat
/// `DS:[RSI]` per element into the accumulator's low width, RSI stepped, the count decremented;
/// every completed element's accumulator/RSI/RCX progress is visible at the limit and at a stop
/// between iterations, as the general path commits it. Element reads go through the fast walk as
/// in `scas_helper`. Status: 1 nothing is written and the general step runs the instruction (stop
/// byte at entry or an element the fast walk does not take); 2 the work limit was reached
/// (progress written, not retired); 0 retired (a zero count included, nothing read).
unsafe fn rep_lods_run(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    params: u64,
    length: u64,
    rip: u64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    let env = unsafe { &mut *ctx.env };
    let engine = unsafe { &mut *env.engine };
    let state = unsafe { &mut *state };
    ctx.rep_consumed = 0;
    if env
        .native_stop
        .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
    {
        return 1;
    }
    engine.stats.rep_calls += 1;
    const DF: u64 = 1 << 10;
    let backward = state.rflags & DF != 0;
    use od_isa::Register;
    let size = params & 0xf;
    let address32 = params & 0x20 != 0;
    let mut count = if address32 {
        state.gpr[Register::Rcx as usize] as u32 as u64
    } else {
        state.gpr[Register::Rcx as usize]
    };
    if count == 0 {
        ctx.rep_consumed = 1;
        state.rip = rip.wrapping_add(length);
        return 0;
    }
    let mut rsi = state.gpr[Register::Rsi as usize];
    let mut rax = state.gpr[Register::Rax as usize];
    // The host page of the last element's page (linear page, host page, physical page).
    let mut pages = [(u64::MAX, std::ptr::null::<u8>(), 0u64); 1];
    let ram = env.ram;
    let memory_order = engine.memory_order;
    let host = |engine: &mut TurboEngine,
                env: &mut RunEnv<'_>,
                pages: &mut [(u64, *const u8, u64); 1],
                address: u64,
                size: u64| {
        if (address & 0xfff) + size > 0x1000 {
            return None;
        }
        if pages[0].0 != address >> 12 {
            let walk = engine.stabilize_walk(env, address, WalkKind::Read)?;
            if !apply_ad(&walk, false) {
                return None;
            }
            pages[0] = (address >> 12, walk.host_page, walk.physical & !0xfff);
        }
        // SAFETY: inside the host page of the element's page (no crossing, checked above).
        Some((
            unsafe { pages[0].1.add((address & 0xfff) as usize) },
            pages[0].2 + (address & 0xfff),
        ))
    };
    let read = |(at, physical): (*const u8, u64)| -> u64 {
        if memory_order == MemoryOrder::Tso {
            load_ram_scalar(ram, physical, size)
                .expect("REP LODS element remains in the prevalidated RAM page")
        } else {
            // SAFETY: `size` bytes inside one host RAM page.
            unsafe {
                match size {
                    1 => u64::from(*at),
                    2 => u64::from(at.cast::<u16>().read_unaligned()),
                    4 => u64::from(at.cast::<u32>().read_unaligned()),
                    _ => at.cast::<u64>().read_unaligned(),
                }
            }
        }
    };
    let limit = od_isa::execute::REP_ITERATION_WORK_LIMIT;
    let mut completed = 0;
    let mut ordered = false;
    loop {
        if env
            .native_stop
            .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
        {
            if completed == 0 {
                return 1;
            }
            break;
        }
        // The address of the read: the 32-bit form of `67` ignores the upper half of RSI, as the
        // general step's `access_address_48` does.
        let address = if address32 {
            u64::from(rsi as u32)
        } else {
            rsi
        };
        let Some(source) = host(engine, env, &mut pages, address, size) else {
            if ordered && memory_order == MemoryOrder::Tso {
                std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            }
            engine.refusal = Some(Refusal::Rep);
            // Nothing is written: the general step runs the instruction from the entry state
            // and commits the same completed elements itself (as `scas_helper`).
            return 1;
        };
        if !ordered && memory_order == MemoryOrder::Tso {
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            ordered = true;
        }
        let value = read(source);
        // The accumulator write of the general step (`RegisterView::low`): byte/word forms
        // preserve the bits above the width, dword zero-extends, qword replaces.
        rax = match size {
            1 => (rax & !0xff) | value,
            2 => (rax & !0xffff) | value,
            _ => value,
        };
        rsi = if address32 {
            u64::from(if backward {
                (rsi as u32).wrapping_sub(size as u32)
            } else {
                (rsi as u32).wrapping_add(size as u32)
            })
        } else if backward {
            rsi.wrapping_sub(size)
        } else {
            rsi.wrapping_add(size)
        };
        count -= 1;
        completed += 1;
        if count == 0 {
            break;
        }
        if completed == limit {
            break;
        }
    }
    if ordered && memory_order == MemoryOrder::Tso {
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    }
    state.gpr[Register::Rax as usize] = rax;
    state.gpr[Register::Rsi as usize] = rsi;
    state.gpr[Register::Rcx as usize] = count;
    if count != 0 {
        // The work limit (or a stop between iterations): progress is committed, the
        // instruction at this RIP runs again with the remaining count.
        return 2;
    }
    ctx.rep_consumed = 1;
    state.rip = rip.wrapping_add(length);
    0
}

/// TURBO_GEEKBENCH T10: a repeated compat string instruction (direction from DF, 32-bit
/// ESI/EDI/ECX) as the interpreter's `string` runs it: per element the source read (MOVS/
/// LODS/CMPS), the destination write (MOVS/STOS), the accumulator compare for SCAS, indices
/// stepped and the count decremented; REPE/REPNE CMPS/SCAS end on unequal/equal. The source
/// segment window is params bits 8-10 (0 = DS, 1 = ES, 2 = SS, 3 = CS, 4 = FS, 5 = GS), the destination is ES; the
/// linear address is base+offset (32-bit wrap) against the offset limit; an unmodeled
/// window (base sentinel in the ctx slots) or an element outside the limit refuses
/// before the instruction (status 1, nothing written by this call beyond earlier elements'
/// idempotent stores, which the general replay rewrites identically). Status: 0 retired
/// (zero count included), 4 retired after elements (CMPS/SCAS: bit 2 asks for the last
/// compare's flags), 2 the work limit (progress committed, not retired; CMPS/SCAS return
/// 2|4), 1 refused.
unsafe extern "C" fn compat_string_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    size: u64,
    length: u64,
    rip: u64,
    params: u64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    let env = unsafe { &mut *ctx.env };
    let engine = unsafe { &mut *env.engine };
    let state = unsafe { &mut *state };
    if env
        .native_stop
        .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
    {
        return 1;
    }
    const DF: u64 = 1 << 10;
    let backward = state.rflags & DF != 0;
    use od_isa::Register;
    // Kinds: 0 MOVS, 1 STOS, 2 LODS, 3 CMPS, 4 SCAS.
    let kind = (params >> 4) & 0x7;
    let repeat_while_equal = params & 0x80 != 0;
    let (src_base, src_limit) = match (params >> 8) & 0x7 {
        1 => (ctx.es_base, ctx.es_limit),
        2 => (ctx.ss_base, ctx.ss_limit),
        3 => (ctx.cs_base, ctx.cs_limit),
        4 => (ctx.fs_base, ctx.fs_limit),
        5 => (ctx.gs_base, ctx.gs_limit),
        _ => (ctx.ds_base, ctx.ds_limit),
    };
    let (dst_base, dst_limit) = (ctx.es_base, ctx.es_limit);
    let needs_src = matches!(kind, 0 | 2 | 3);
    let needs_dst = matches!(kind, 0 | 1 | 3 | 4);
    if (needs_src && src_base == u64::MAX) || (needs_dst && dst_base == u64::MAX) {
        engine.refusal = Some(Refusal::Rep);
        return 1;
    }
    match kind {
        3 => engine.stats.cmps_calls += 1,
        4 => engine.stats.scas_calls += 1,
        _ => engine.stats.rep_calls += 1,
    }
    let mut count = state.gpr[Register::Rcx as usize] as u32 as u64;
    if count == 0 {
        state.rip = rip.wrapping_add(length);
        return 0;
    }
    // #AC (the interpreter's per-element `alignment_check`): with AC set and CR0.AM set (or
    // CR0 unmodeled) a misaligned first element faults before any access; later elements
    // step by the element size, so their alignment equals the first's. Refusing here lets
    // the general step deliver #AC(0) itself.
    if size > 1
        && state.rflags & (1 << 18) != 0
        && state.cr0.is_none_or(|cr0| cr0 & (1 << 18) != 0)
        && ((needs_src && ((state.gpr[Register::Rsi as usize] as u32 as u64) & (size - 1)) != 0)
            || (needs_dst && ((state.gpr[Register::Rdi as usize] as u32 as u64) & (size - 1)) != 0))
    {
        engine.refusal = Some(Refusal::Rep);
        return 1;
    }
    let mut rsi = state.gpr[Register::Rsi as usize] as u32 as u64;
    let mut rdi = state.gpr[Register::Rdi as usize] as u32 as u64;
    let mut rax = state.gpr[Register::Rax as usize];
    let mask = width_mask(size);
    // Host pages of the last source/destination pages (linear page, host page, physical page base).
    let mut pages = [(u64::MAX, std::ptr::null::<u8>(), 0u64); 2];
    let ram = env.ram;
    let memory_order = engine.memory_order;
    fn host(
        engine: &mut TurboEngine,
        env: &mut RunEnv<'_>,
        pages: &mut [(u64, *const u8, u64); 2],
        slot: usize,
        offset: u64,
        linear: u64,
        size: u64,
        limit: u64,
        write: bool,
    ) -> Option<(*const u8, u64)> {
        if offset + size - 1 > limit || (linear & 0xfff) + size > 0x1000 {
            return None;
        }
        if pages[slot].0 != linear >> 12 {
            let kind = if write {
                WalkKind::Write
            } else {
                WalkKind::Read
            };
            let walk = engine.stabilize_walk(env, linear, kind)?;
            if !apply_ad(&walk, write) {
                return None;
            }
            pages[slot] = (linear >> 12, walk.host_page, walk.physical & !0xfff);
        }
        // SAFETY: inside the host page of the element's page (no crossing, checked above).
        Some((
            unsafe { pages[slot].1.add((linear & 0xfff) as usize) },
            pages[slot].2 + (linear & 0xfff),
        ))
    }
    let read = |(at, physical): (*const u8, u64)| -> u64 {
        if memory_order == MemoryOrder::Tso {
            load_ram_scalar(ram, physical, size)
                .expect("compat string element remains in the prevalidated RAM page")
        } else {
            // SAFETY: `size` bytes inside one host RAM page.
            unsafe {
                match size {
                    1 => u64::from(*at),
                    2 => u64::from(at.cast::<u16>().read_unaligned()),
                    4 => u64::from(at.cast::<u32>().read_unaligned()),
                    _ => at.cast::<u64>().read_unaligned(),
                }
            }
        }
    };
    let limit = od_isa::execute::REP_ITERATION_WORK_LIMIT;
    let mut completed = 0;
    let mut ordered = false;
    let (mut a, mut b) = (0, 0);
    macro_rules! refuse {
        () => {{
            engine.refusal = Some(Refusal::Rep);
            if ordered && memory_order == MemoryOrder::Tso {
                std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            }
            return 1;
        }};
    }
    loop {
        if env
            .native_stop
            .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
        {
            if completed == 0 {
                return 1;
            }
            break;
        }
        if !ordered && memory_order == MemoryOrder::Tso {
            match kind {
                0 | 3 => {
                    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
                    ordered = true;
                }
                _ => {}
            }
        }
        // Source read (MOVS/LODS/CMPS).
        let mut value = 0;
        if needs_src {
            let src_linear = u64::from((src_base as u32).wrapping_add(rsi as u32));
            let Some(source) = host(
                engine, env, &mut pages, 0, rsi, src_linear, size, src_limit, false,
            ) else {
                refuse!();
            };
            if !ordered && memory_order == MemoryOrder::Tso {
                std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
                ordered = true;
            }
            value = read(source);
            a = value;
        }
        // Destination write (MOVS/STOS) with the watched-page refusal of the mem helper.
        if matches!(kind, 0 | 1) {
            let dst_linear = u64::from((dst_base as u32).wrapping_add(rdi as u32));
            let Some(destination) = host(
                engine, env, &mut pages, 1, rdi, dst_linear, size, dst_limit, true,
            ) else {
                refuse!();
            };
            let page = destination.1 >> 12;
            if engine.pt_frames.contains_key(&page)
                || engine.overlaps_code(page, destination.1 & 0xfff, size)
                || env
                    .ram
                    .code_watch_any(GuestPhysicalAddress::new(page << 12))
            {
                refuse!();
            }
            let stored = value | if kind == 1 { rax & mask } else { 0 };
            if memory_order == MemoryOrder::Tso {
                if store_ram_scalar(env.ram, destination.1, size, stored).is_err() {
                    refuse!();
                }
            } else {
                // SAFETY: inside the destination host page (checked in `host`).
                unsafe {
                    match size {
                        1 => *(destination.0 as *mut u8) = stored as u8,
                        2 => destination
                            .0
                            .cast::<u16>()
                            .cast_mut()
                            .write_unaligned(stored as u16),
                        4 => destination
                            .0
                            .cast::<u32>()
                            .cast_mut()
                            .write_unaligned(stored as u32),
                        _ => destination
                            .0
                            .cast::<u64>()
                            .cast_mut()
                            .write_unaligned(stored),
                    }
                }
                env.ram
                    .note_turbo_write(GuestPhysicalAddress::new(destination.1), size);
            }
            if !ordered && memory_order == MemoryOrder::Tso && kind == 1 {
                std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
                ordered = true;
            }
        }
        // Destination read (CMPS/SCAS).
        if matches!(kind, 3 | 4) {
            let dst_linear = u64::from((dst_base as u32).wrapping_add(rdi as u32));
            let Some(destination) = host(
                engine, env, &mut pages, 1, rdi, dst_linear, size, dst_limit, false,
            ) else {
                refuse!();
            };
            b = read(destination);
            if kind == 4 {
                a = rax & mask;
            }
        }
        if kind == 2 {
            rax = match size {
                1 => (rax & !0xff) | value,
                2 => (rax & !0xffff) | value,
                _ => value,
            };
        }
        match kind {
            0 | 2 | 3 => {
                rsi = u64::from(if backward {
                    (rsi as u32).wrapping_sub(size as u32)
                } else {
                    (rsi as u32).wrapping_add(size as u32)
                })
            }
            _ => {}
        }
        if needs_dst {
            rdi = u64::from(if backward {
                (rdi as u32).wrapping_sub(size as u32)
            } else {
                (rdi as u32).wrapping_add(size as u32)
            });
        }
        count -= 1;
        completed += 1;
        let stop = match kind {
            3 | 4 => count == 0 || (a == b) != repeat_while_equal,
            _ => count == 0,
        };
        if stop {
            break;
        }
        if completed == limit {
            break;
        }
    }
    if ordered && memory_order == MemoryOrder::Tso {
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    }
    if kind == 2 {
        state.gpr[Register::Rax as usize] = rax;
    }
    if needs_src {
        state.gpr[Register::Rsi as usize] = rsi;
    }
    if needs_dst {
        state.gpr[Register::Rdi as usize] = rdi;
    }
    state.gpr[Register::Rcx as usize] = count;
    match kind {
        3 | 4 => {
            ctx.cmp_a = a;
            ctx.cmp_b = b;
            if count != 0 && (a == b) == repeat_while_equal {
                return 2 | 4;
            }
            state.rip = rip.wrapping_add(length);
            4
        }
        _ => {
            if count != 0 {
                return 2;
            }
            state.rip = rip.wrapping_add(length);
            0
        }
    }
}

/// S7-32: REPE/REPNE CMPS of generated code (`size` bytes per
/// element, REPE when `repeat_while_equal` is 1) as the general path runs it: per element the
/// read at RSI, then the one at RDI, the compare, RSI/RDI stepped by DF (32-bit addresses when
/// `address32` is 1, as in `scas_helper`), RCX down; up to the end of
/// the count, the first unequal pair (REPE) or equal pair (REPNE) or
/// `REP_ITERATION_WORK_LIMIT` elements. The iterations run on copies of the registers; every page
/// is reached through the fast walk on its first touch (its accessed bits, as the general path's
/// walk sets them) and must be RAM. Status: bit 0 refused (the registers are untouched; only
/// accessed bits the general path sets again on the same pages in the same order may have been
/// set: the general step runs the instruction); bit 1 the limit was reached (registers moved, not
/// retired); bit 2 an element was compared (`cmp_a`/`cmp_b` of the context hold the last pair,
/// the template sets the flags from them). Without bit 1 the instruction retired (RIP is after
/// it); a zero count compares nothing (status 0).
unsafe extern "C" fn cmps_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    size: u64,
    length: u64,
    rip: u64,
    repeat_while_equal: u64,
    address32: u64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    let env = unsafe { &mut *ctx.env };
    let engine = unsafe { &mut *env.engine };
    let state = unsafe { &mut *state };
    if env
        .native_stop
        .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
    {
        return 1;
    }
    engine.stats.cmps_calls += 1;
    const DF: u64 = 1 << 10;
    let backward = state.rflags & DF != 0;
    let address32 = address32 != 0;
    use od_isa::Register;
    let mut count = if address32 {
        state.gpr[Register::Rcx as usize] as u32 as u64
    } else {
        state.gpr[Register::Rcx as usize]
    };
    if count == 0 {
        state.rip = rip.wrapping_add(length);
        return 0;
    }
    let mut rsi = state.gpr[Register::Rsi as usize];
    let mut rdi = state.gpr[Register::Rdi as usize];
    // The host pages of the last source and destination pages (linear page, host page, physical
    // page). The physical identity supplies the audited scalar atomic path in TSO mode.
    let mut pages = [(u64::MAX, std::ptr::null::<u8>(), 0u64); 2];
    let ram = env.ram;
    let memory_order = engine.memory_order;
    fn host(
        engine: &mut TurboEngine,
        env: &mut RunEnv<'_>,
        pages: &mut [(u64, *const u8, u64); 2],
        slot: usize,
        address: u64,
        size: u64,
    ) -> Option<(*const u8, u64)> {
        if (address & 0xfff) + size > 0x1000 {
            return None;
        }
        if pages[slot].0 != address >> 12 {
            let walk = engine.stabilize_walk(env, address, WalkKind::Read)?;
            if !apply_ad(&walk, false) {
                return None;
            }
            pages[slot] = (address >> 12, walk.host_page, walk.physical & !0xfff);
        }
        // SAFETY: inside the host page of the element's page (no crossing, checked above).
        Some((
            unsafe { pages[slot].1.add((address & 0xfff) as usize) },
            pages[slot].2 + (address & 0xfff),
        ))
    }
    let read = |(at, physical): (*const u8, u64)| -> u64 {
        if memory_order == MemoryOrder::Tso {
            load_ram_scalar(ram, physical, size)
                .expect("REPE CMPS source remains in the prevalidated RAM page")
        } else {
            // SAFETY: `size` bytes inside one host RAM page.
            unsafe {
                match size {
                    1 => u64::from(*at),
                    2 => u64::from(at.cast::<u16>().read_unaligned()),
                    4 => u64::from(at.cast::<u32>().read_unaligned()),
                    _ => at.cast::<u64>().read_unaligned(),
                }
            }
        }
    };
    let limit = od_isa::execute::REP_ITERATION_WORK_LIMIT;
    let mut completed = 0;
    let mut ordered = false;
    let (mut a, mut b) = (0, 0);
    loop {
        if env
            .native_stop
            .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
        {
            if completed == 0 {
                return 1;
            }
            break;
        }
        let source_address = if address32 {
            u64::from(rsi as u32)
        } else {
            rsi
        };
        let Some(source) = host(engine, env, &mut pages, 0, source_address, size) else {
            if ordered && memory_order == MemoryOrder::Tso {
                std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            }
            engine.refusal = Some(Refusal::Rep);
            return 1;
        };
        if !ordered && memory_order == MemoryOrder::Tso {
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            ordered = true;
        }
        a = read(source);
        let destination_address = if address32 {
            u64::from(rdi as u32)
        } else {
            rdi
        };
        let Some(destination) = host(engine, env, &mut pages, 1, destination_address, size) else {
            if ordered && memory_order == MemoryOrder::Tso {
                std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            }
            engine.refusal = Some(Refusal::Rep);
            return 1;
        };
        b = read(destination);
        if address32 {
            rsi = u64::from(if backward {
                (rsi as u32).wrapping_sub(size as u32)
            } else {
                (rsi as u32).wrapping_add(size as u32)
            });
            rdi = u64::from(if backward {
                (rdi as u32).wrapping_sub(size as u32)
            } else {
                (rdi as u32).wrapping_add(size as u32)
            });
        } else if backward {
            rsi = rsi.wrapping_sub(size);
            rdi = rdi.wrapping_sub(size);
        } else {
            rsi = rsi.wrapping_add(size);
            rdi = rdi.wrapping_add(size);
        }
        count -= 1;
        completed += 1;
        // REPE stops on unequal, REPNE on equal (ZF of the compare).
        if count == 0 || (a == b) != (repeat_while_equal != 0) {
            break;
        }
        if completed == limit {
            break;
        }
    }
    if ordered && memory_order == MemoryOrder::Tso {
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    }
    state.gpr[Register::Rsi as usize] = rsi;
    state.gpr[Register::Rdi as usize] = rdi;
    state.gpr[Register::Rcx as usize] = count;
    ctx.cmp_a = a;
    ctx.cmp_b = b;
    if count != 0 && (a == b) == (repeat_while_equal != 0) {
        // The limit: registers moved, the instruction did not retire.
        return 2 | 4;
    }
    state.rip = rip.wrapping_add(length);
    4
}

/// REG-PIN stage 5: REPE/REPNE SCAS of generated code at `rip` (`length` bytes, element width
/// `size`, address size 32 when `address32` is 1, REPE when `repeat_while_zf` is 1), the iterations
/// of `od_isa::execute`'s `rep_scas_iterations`: one width-sized read of flat `ES:[RDI]` per element
/// (`CMP` of AL/AX/EAX/RAX against it, `SetStatusFlags`), RDI stepped by DF and the count
/// decremented; REPE ends when the count is 0 or ZF = 0, REPNE when the count is 0 or ZF = 1. The
/// flags of the last compare are computed in generated code from `ctx.cmp_a` (the accumulator) and
/// `ctx.cmp_b` (the element read) after the call, as for REPE CMPS; with a zero count every flag
/// keeps its value.
///
/// The element is read through the fast walk (`cmps_helper`): the host page of the element's page
/// is taken once per page, the accessed bit is set by the walk, and in TSO mode the reads are the
/// audited scalar ones (`load_ram_scalar`).
///
/// Status: 1, the general step runs the instruction — the scheduler stop byte or an element
/// the fast walk does not take (outside RAM, a crossing element, a non-canonical address, a page the
/// walk does not model). Nothing is written then: the general step runs the whole iteration from the
/// entry state, as the loop would, with its own `REP_ITERATION_WORK_LIMIT` allowance. 0: the count was
/// 0 and nothing ran (every flag keeps its value). 4: the instruction retired. 6 (2 | 4): the iteration
/// limit ended the step, as the loop's `RepIterationBudgetExhausted`; bit 1 is the partial boundary of
/// generated code instead of retirement and bit 2 tells it to load the flags of the last compare.
unsafe extern "C" fn scas_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    size: u64,
    length: u64,
    rip: u64,
    address32: u64,
    repeat_while_zf: u64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    let env = unsafe { &mut *ctx.env };
    let engine = unsafe { &mut *env.engine };
    let state = unsafe { &mut *state };
    if env
        .native_stop
        .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
    {
        return 1;
    }
    engine.stats.scas_calls += 1;
    const DF: u64 = 1 << 10;
    let backward = state.rflags & DF != 0;
    use od_isa::Register;
    let address32 = address32 != 0;
    let accumulator = state.gpr[Register::Rax as usize] & width_mask(size);
    let mut count = if address32 {
        state.gpr[Register::Rcx as usize] as u32 as u64
    } else {
        state.gpr[Register::Rcx as usize]
    };
    if count == 0 {
        state.rip = rip.wrapping_add(length);
        return 0;
    }
    let mut rdi = state.gpr[Register::Rdi as usize];
    // The host page of the last element's page (linear page, host page, physical page).
    let mut pages = [(u64::MAX, std::ptr::null::<u8>(), 0u64); 1];
    let ram = env.ram;
    let memory_order = engine.memory_order;
    let host = |engine: &mut TurboEngine,
                env: &mut RunEnv<'_>,
                pages: &mut [(u64, *const u8, u64); 1],
                address: u64,
                size: u64| {
        if (address & 0xfff) + size > 0x1000 {
            return None;
        }
        if pages[0].0 != address >> 12 {
            let walk = engine.stabilize_walk(env, address, WalkKind::Read)?;
            if !apply_ad(&walk, false) {
                return None;
            }
            pages[0] = (address >> 12, walk.host_page, walk.physical & !0xfff);
        }
        // SAFETY: inside the host page of the element's page (no crossing, checked above).
        Some((
            unsafe { pages[0].1.add((address & 0xfff) as usize) },
            pages[0].2 + (address & 0xfff),
        ))
    };
    let read = |(at, physical): (*const u8, u64)| -> u64 {
        if memory_order == MemoryOrder::Tso {
            load_ram_scalar(ram, physical, size)
                .expect("REPE SCAS element remains in the prevalidated RAM page")
        } else {
            // SAFETY: `size` bytes inside one host RAM page.
            unsafe {
                match size {
                    1 => u64::from(*at),
                    2 => u64::from(at.cast::<u16>().read_unaligned()),
                    4 => u64::from(at.cast::<u32>().read_unaligned()),
                    _ => at.cast::<u64>().read_unaligned(),
                }
            }
        }
    };
    let limit = od_isa::execute::REP_ITERATION_WORK_LIMIT;
    let mut completed = 0;
    let mut ordered = false;
    let mut observed = 0;
    loop {
        if env
            .native_stop
            .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
        {
            if completed == 0 {
                return 1;
            }
            break;
        }
        // The address of the read: the 32-bit form of `67` ignores the upper half of RDI, as the
        // general step's `access_address_48` does.
        let address = if address32 {
            u64::from(rdi as u32)
        } else {
            rdi
        };
        let Some(source) = host(engine, env, &mut pages, address, size) else {
            if ordered && memory_order == MemoryOrder::Tso {
                std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            }
            engine.refusal = Some(Refusal::Rep);
            // The general step runs the instruction from the entry state, as for REPE CMPS: its
            // iterations then start their own `REP_ITERATION_WORK_LIMIT` allowance, so a handover
            // of the completed progress would let one call run more iterations than the loop's
            // budget allows (the reference returns `RepIterationBudgetExhausted`). Nothing is
            // written here. The replay can compare memory that the walk of the refused element
            // changed (a page that aliases its own page tables; ISSUE-826, the same exposure
            // `cmps_helper` has).
            return 1;
        };
        if !ordered && memory_order == MemoryOrder::Tso {
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            ordered = true;
        }
        observed = read(source);
        rdi = if address32 {
            u64::from(if backward {
                (rdi as u32).wrapping_sub(size as u32)
            } else {
                (rdi as u32).wrapping_add(size as u32)
            })
        } else if backward {
            rdi.wrapping_sub(size)
        } else {
            rdi.wrapping_add(size)
        };
        count -= 1;
        completed += 1;
        // REPE stops on unequal, REPNE on equal (ZF of the compare).
        let equal = accumulator == observed;
        if count == 0 || equal != (repeat_while_zf != 0) {
            break;
        }
        if completed == limit {
            break;
        }
    }
    if ordered && memory_order == MemoryOrder::Tso {
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    }
    state.gpr[Register::Rdi as usize] = rdi;
    state.gpr[Register::Rcx as usize] = count;
    ctx.cmp_a = accumulator;
    ctx.cmp_b = observed;
    let equal = accumulator == observed;
    if count != 0 && equal == (repeat_while_zf != 0) {
        // The limit: the registers moved, the instruction did not retire.
        return 2 | 4;
    }
    state.rip = rip.wrapping_add(length);
    4
}

// All four PCMPxSTRx helpers return NZCV in bits 31:28 and the refusal
// status in bit 0. Refusals preserve the flags saved by the caller.
const PCMP_REFUSED: u64 = 1;

fn pcmp_refused(ctx: &TurboCtx) -> u64 {
    ctx.nzcv | PCMP_REFUSED
}

/// REG-PIN stage 6: PCMPISTRI of generated code with both operands in XMM registers (`xmm` and
/// `src`). The general step's PCMPxSTRx computation (`pcmp_string_result`, S2-56 slice B) writes
/// ECX and the six flags: SF, ZF, CF and OF of the comparison, PF and AF cleared (`ctx.pf` is
/// then odd so the run end clears PF, `ctx.af` has no AF). Without XMM state the helper refuses,
/// so the general step runs the instruction.
unsafe extern "C" fn pcmpistri_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    xmm: u64,
    src: u64,
    immediate: u64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    let state = unsafe { &mut *state };
    if ctx.xmm == 0 {
        return pcmp_refused(ctx);
    }
    // SAFETY: `ctx.xmm` is the XMM array of the run's FP member (16 bytes a register).
    let registers = ctx.xmm as *const [u8; 16];
    let first = unsafe { *registers.add(xmm as usize) };
    let second = unsafe { *registers.add(src as usize) };
    pcmpistri_result(ctx, state, first, second, immediate as u8)
}

/// REG-PIN stage 9: PCMPISTRI with the second operand in memory (`xmm`, `[m128]`, imm8): the
/// 16 bytes at the linear `address` read as the general step reads them ([`read128`]; no
/// alignment requirement, a crossing included), then the same computation and the same ECX and
/// flags writes as [`pcmpistri_helper`]. On refusal the general step
/// runs it (a page its read does not cover: not RAM, a fault; the register is unchanged).
unsafe extern "C" fn pcmpistri_memory_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    xmm: u64,
    address: u64,
    immediate: u64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    if ctx.xmm == 0 {
        return pcmp_refused(ctx);
    }
    // SAFETY: the run's environment, as in `mem_helper`.
    let env = unsafe { &mut *ctx.env };
    let engine = unsafe { &mut *env.engine };
    let Some(operand) = read128(engine, env, address) else {
        return pcmp_refused(ctx);
    };
    let state = unsafe { &mut *state };
    // SAFETY: `ctx.xmm` is the XMM array of the run's FP member (16 bytes a register).
    let registers = ctx.xmm as *const [u8; 16];
    let first = unsafe { *registers.add(xmm as usize) };
    pcmpistri_result(ctx, state, first, operand, immediate as u8)
}

/// The computation of PCMPISTRI on `first` and `second` and its effect on the state: ECX and
/// the six arithmetic flags.
fn pcmpistri_result(
    ctx: &mut TurboCtx,
    state: &mut LongModeState,
    first: [u8; 16],
    second: [u8; 16],
    immediate: u8,
) -> u64 {
    let (index, _mask, flags) = od_isa::execute::pcmp_string_result(first, second, immediate, None);
    state.gpr[od_isa::Register::Rcx as usize] = u64::from(index);
    pcmp_flags(ctx, flags)
}

fn pcmp_flags(ctx: &mut TurboCtx, flags: u64) -> u64 {
    ctx.pf = 1;
    ctx.af = 0;
    ctx.defined = od_isa::ARITHMETIC_FLAGS;
    // Host C represents the inverse of guest CF.
    (u64::from(flags & SF != 0) << 31)
        | (u64::from(flags & ZF != 0) << 30)
        | (u64::from(flags & CF == 0) << 29)
        | (u64::from(flags & OF != 0) << 28)
}

/// TURBO_SSE S5: PCMPISTRM (kind 0), PCMPESTRI (kind 1) and PCMPESTRM (kind 2) of generated
/// code with both operands in XMM registers, through [`pcmpstrx_result`]. Without XMM
/// state the general step runs the instruction.
unsafe extern "C" fn pcmpstrx_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    xmm: u64,
    src: u64,
    immediate: u64,
    kind: u64,
    rex_w: u64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    let state = unsafe { &mut *state };
    if ctx.xmm == 0 {
        return pcmp_refused(ctx);
    }
    // SAFETY: `ctx.xmm` is the XMM array of the run's FP member (16 bytes a register).
    let registers = ctx.xmm as *const [u8; 16];
    let first = unsafe { *registers.add(xmm as usize) };
    let second = unsafe { *registers.add(src as usize) };
    pcmpstrx_result(ctx, state, first, second, immediate as u8, kind, rex_w != 0)
}

/// TURBO_SSE S5: the same three forms with the second operand in memory (16 bytes at the linear
/// `address`, no alignment requirement, as [`pcmpistri_memory_helper`]). On refusal the general
/// step runs the instruction.
unsafe extern "C" fn pcmpstrx_memory_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    xmm: u64,
    address: u64,
    immediate: u64,
    kind: u64,
    rex_w: u64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    if ctx.xmm == 0 {
        return pcmp_refused(ctx);
    }
    // SAFETY: the run's environment, as in `mem_helper`.
    let env = unsafe { &mut *ctx.env };
    let engine = unsafe { &mut *env.engine };
    let Some(operand) = read128(engine, env, address) else {
        return pcmp_refused(ctx);
    };
    let state = unsafe { &mut *state };
    // SAFETY: `ctx.xmm` is the XMM array of the run's FP member (16 bytes a register).
    let registers = ctx.xmm as *const [u8; 16];
    let first = unsafe { *registers.add(xmm as usize) };
    pcmpstrx_result(
        ctx,
        state,
        first,
        operand,
        immediate as u8,
        kind,
        rex_w != 0,
    )
}

/// The computation of PCMPISTRM/PCMPESTRI/PCMPESTRM (`kind` 0/1/2) on `first` and `second` and
/// its effect on the state: the index to ECX (kind 1) or the mask to XMM0 (kinds 0 and 2), and
/// the flags exactly as [`pcmpistri_result`]. The explicit lengths come from EAX/EDX, signed
/// 32-bit without REX.W and 64-bit with it (the general step's reading in `step_sse41`).
fn pcmpstrx_result(
    ctx: &mut TurboCtx,
    state: &mut LongModeState,
    first: [u8; 16],
    second: [u8; 16],
    immediate: u8,
    kind: u64,
    rex_w: bool,
) -> u64 {
    let lengths = if kind == 0 {
        None
    } else {
        let length = |register: od_isa::Register| {
            let value = state.gpr[register as usize];
            if rex_w {
                value as i64
            } else {
                i64::from(value as u32 as i32)
            }
        };
        Some((length(od_isa::Register::Rax), length(od_isa::Register::Rdx)))
    };
    let (index, mask, flags) =
        od_isa::execute::pcmp_string_result(first, second, immediate, lengths);
    if kind == 1 {
        state.gpr[od_isa::Register::Rcx as usize] = u64::from(index);
    } else {
        // SAFETY: `ctx.xmm` is the XMM array of the run's FP member; XMM0 is within it.
        let registers = ctx.xmm as *mut [u8; 16];
        unsafe { *registers = mask };
    }
    pcmp_flags(ctx, flags)
}

/// TURBO_SSE S4: one 16-byte store at `address` that does not cross a page: the write walk
/// and region validated by [`lanes`], the watched/code checks of [`cross128`]'s write path,
/// then the bytes. `false`: the general step runs the instruction (nothing written yet, or
/// the idempotent store failed after the preflight and is repeated whole there).
fn write16(engine: &mut TurboEngine, env: &mut RunEnv<'_>, address: u64, bytes: &[u8; 16]) -> bool {
    if env
        .native_stop
        .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
    {
        return false;
    }
    let Some((walks, lengths)) = lanes(engine, env, address, true) else {
        return false;
    };
    let [Some(walk), _] = walks else {
        return false;
    };
    let physical = walk.physical;
    let page = physical >> 12;
    if engine.pt_frames.contains_key(&page)
        || engine.overlaps_code(page, physical & 0xfff, lengths[0] as u64)
        || env
            .ram
            .code_watch_any(GuestPhysicalAddress::new(page << 12))
        || walk
            .tables
            .iter()
            .flatten()
            .any(|table| table.get() >> 12 == page)
    {
        engine.stats.tlb_fallbacks += 1;
        engine.refuse(Refusal::Watched, address);
        return false;
    }
    let Ok(generation) = env
        .ram
        .code_page_generation(GuestPhysicalAddress::new(physical))
    else {
        engine.stats.tlb_fallbacks += 1;
        engine.refuse(Refusal::NotRam, physical);
        return false;
    };
    if generation.checked_add(16).is_none() {
        engine.stats.tlb_fallbacks += 1;
        engine.refuse(Refusal::Walk, address);
        return false;
    }
    if !apply_ad(&walk, true) {
        engine.stats.tlb_fallbacks += 1;
        engine.refuse(Refusal::Walk, address);
        return false;
    }
    #[cfg(not(feature = "turbo-weak-order"))]
    if engine.memory_order == MemoryOrder::Tso {
        std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
    }
    if env
        .ram
        .store_bytes(GuestPhysicalAddress::new(physical), bytes, &mut |_| {})
        .is_err()
    {
        engine.stats.tlb_fallbacks += 1;
        engine.refuse(Refusal::Walk, physical);
        return false;
    }
    engine.fill_fast(env, address, &walk, true);
    true
}

/// TURBO_SSE S4: MASKMOVDQU of generated code: the bytes of XMM `data` whose byte of XMM
/// `mask` has its most significant bit set, stored at the linear `address` (the implicit
/// DS:DI operand; no alignment rule) through [`cross128`]'s write path (both spans checked
/// before any store). Status 0: retired; 1: the general step runs the instruction.
unsafe extern "C" fn maskmov_helper(
    ctx: *mut TurboCtx,
    _state: *mut LongModeState,
    data: u64,
    mask: u64,
    address: u64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    if ctx.xmm == 0 {
        return 1;
    }
    // SAFETY: `ctx.xmm` is the XMM array of the run's FP member (16 bytes a register).
    let registers = ctx.xmm as *const [u8; 16];
    let bytes = unsafe { *registers.add(data as usize) };
    let signs = unsafe { *registers.add(mask as usize) };
    // SAFETY: the run's environment, as in `mem_helper`.
    let env = unsafe { &mut *ctx.env };
    let engine = unsafe { &mut *env.engine };
    // The general step's shape (`step_sse2_maskmov`): the current bytes are read first
    // (any byte faulting refuses here and the general step reports it as the write), the
    // selected lanes overwritten, then the merged sixteen written once — unselected
    // positions keep the memory contents, they are not zeroed.
    let Some(mut merged) = read128(engine, env, address) else {
        return 1;
    };
    for i in 0..16 {
        if signs[i] & 0x80 != 0 {
            merged[i] = bytes[i];
        }
    }
    // A crossing store goes through `cross128` (its two-span write path); a same-page one
    // through `write16` (`cross128`'s write path needs both spans walked).
    let ok = if (address & 0xfff) + 16 > 0x1000 {
        cross128(engine, env, address, true, &mut merged)
    } else {
        write16(engine, env, address, &merged)
    };
    if ok { 0 } else { 1 }
}

fn width_mask(size: u64) -> u64 {
    match size {
        1 => 0xff,
        2 => 0xffff,
        4 => 0xffff_ffff,
        _ => u64::MAX,
    }
}

/// The host address of an access of `len` bytes at `address` with page privilege `privilege`
/// (`AccessContext::page_privilege`) through the view's TLB (`write`: the write TLB) when the
/// view's context is the one of `paging` and of that privilege: an entry of a CPL0 context serves
/// only an access of page privilege `Ring0` (the implicit descriptor-table accesses at CPL3
/// included), an entry of a CPL3 context only a user access (ADR-0023 decision 7: "`view_host`
/// takes the CPL into account"). RFLAGS.AC does not change a translation and is not compared.
#[inline(always)]
pub(crate) fn view_host(
    view: *const TlbView,
    paging: &Long64ProbeConfig,
    privilege: PrivilegeLevel,
    write: bool,
    address: u64,
    len: usize,
) -> Option<*mut u8> {
    // SAFETY: the view of the live engine.
    let view = unsafe { &*view };
    if view.paging.as_ref() != Some(paging) || view.privilege != privilege {
        return None;
    }
    tlb_host(if write { view.wtlb } else { view.rtlb }, address, len)
}

/// The host address of an access of `len` bytes at `address` when `tlb` has its page.
pub(crate) fn tlb_host(tlb: *const TlbEntry, address: u64, len: usize) -> Option<*mut u8> {
    let page = address >> 12;
    if (address & 0xfff) + len as u64 > 0x1000 {
        return None;
    }
    // SAFETY: `tlb` points at the TLB_SIZE entries of the live engine.
    let entry = unsafe { *tlb.add((page as usize) & (TLB_SIZE - 1)) };
    (entry.tag == page).then(|| address.wrapping_add(entry.addend) as *mut u8)
}

/// RDTSC of generated code at `rip` (bare `0F 31`), `remaining` instructions of budget left before
/// it. It retires here (the source of the set loop gives the value and raises the tick), which ends
/// the quantum; the board's fast transition then starts the next one at the boundary after it, and
/// that boundary polls the interrupt source as the loop would. Returns the budget of the new
/// quantum (the generated code goes on), or -1 (the boundary belongs to the loop: an interrupt to
/// deliver, no fast transition, or the RDTSC is the instruction of an STI shadow), or -3 (no
/// source: the general path runs the instruction), or -4 (nothing happened: the RDTSC comes right
/// after an STI the run went on after, [`sti_helper`]; the code leaves at the loop's boundary
/// before it, and the loop runs it in the shadow as it did when the STI ended the run).
///
/// S7-32 J1-B (ISSUE-741, `docs/KNOWN_ISSUES.md`): the RDTSC is the first
/// instruction of the next segment (`seg_start` is the budget before it), so the boundary after it
/// is counted with that segment at the end of the run when the run goes past it, or by the loop's
/// poll when the run ends there; the refusal the poll of the new quantum counts here is taken
/// back (before, a run that ended at that boundary counted an IF = 0 refusal twice), as in
/// `cr8_helper`.
unsafe extern "C" fn rdtsc_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    rip: u64,
    remaining: i64,
) -> i64 {
    // SAFETY: called only from generated code during `TurboEngine::run`.
    let ctx = unsafe { &mut *ctx };
    let env = unsafe { &mut *ctx.env };
    let state = unsafe { &mut *state };
    // The RDTSC right after an STI the run went on after is the instruction of its shadow: the
    // loop owns it (it runs that one instruction on its own), so the code leaves before it at a
    // boundary of the loop, as it left after the STI before the run could go on.
    let retired_before = ctx.run_retired + (ctx.seg_start - remaining) as u64;
    if sti_shadow_settle(ctx, state, retired_before) {
        return -4;
    }
    if env
        .native_stop
        .is_some_and(|stop| stop.load(Ordering::Acquire) != 0)
    {
        // No instruction has retired: generated code must exit before RDTSC.
        return -3;
    }
    // ADR-0023 slice C5b: RDTSC has no template at CPL3 (class `Cr4Gated`).
    debug_assert!(env.cpl == 0, "a turbo RDTSC at CPL{}", env.cpl);
    if let Some(source) = env.parallel_rdtsc {
        let prefix = env.executed_at_start + ctx.run_retired + (ctx.seg_start - remaining) as u64;
        // SAFETY: the set loop keeps this callback alive until generated code returns.
        let Ok((value, deadline)) = (unsafe { (*source)(prefix) }) else {
            return -3;
        };
        // SAFETY: the engine is alive for the duration of this run.
        let engine = unsafe { &mut *env.engine };
        engine.stats.rdtsc_calls += 1;
        if let Some(profile) = engine.profile.as_deref_mut() {
            profile.rdtsc(rip);
        }
        use od_isa::Register;
        state.gpr[Register::Rax as usize] = u64::from(value as u32);
        state.gpr[Register::Rdx as usize] = u64::from((value >> 32) as u32);
        state.rip = rip.wrapping_add(2);
        if deadline
            || env
                .irq
                .is_some_and(|irq| unsafe { (*irq).polled.is_none() })
        {
            // The generated boundary exit uses seg_start - 1. Preserve all prior
            // instructions of this segment exactly as for the ordinary RDTSC exit.
            let segment = (ctx.seg_start - remaining) as u64 + 1;
            if ctx.masked != 0 && segment > 1 {
                if let Some(irq) = env.irq {
                    // SAFETY: the set loop keeps the hook alive during the run.
                    unsafe { (*irq).counters.irq_refused_masked += segment - 1 };
                }
            }
            ctx.run_retired += segment - 1;
            ctx.seg_start = remaining;
            return -1;
        }
        return remaining - 1;
    }
    let Some(source) = env.rdtsc else {
        return -3;
    };
    // SAFETY: the engine of the run.
    let engine = unsafe { &mut *env.engine };
    engine.stats.rdtsc_calls += 1;
    // S7-32 J1-0: the RDTSC sites of generated code (profile only).
    if let Some(profile) = engine.profile.as_deref_mut() {
        profile.rdtsc(rip);
    }
    use od_isa::Register;
    let value = match (env.tsc_next.take(), env.tick) {
        (Some(tsc), Some(tick)) => {
            // SAFETY: the board's tick flag, alive for the run.
            unsafe { (*tick).store(true, std::sync::atomic::Ordering::Relaxed) };
            tsc
        }
        // SAFETY: the source closure of the set loop, alive for the run.
        _ => unsafe { (*source)() },
    };
    state.gpr[Register::Rax as usize] = u64::from(value as u32);
    state.gpr[Register::Rdx as usize] = u64::from((value >> 32) as u32);
    state.rip = rip.wrapping_add(2);
    // The segment that ends with this RDTSC: its boundaries up to the RDTSC.
    let segment = (ctx.seg_start - remaining) as u64 + 1;
    if ctx.masked != 0 && segment > 1 {
        if let Some(irq) = env.irq {
            // SAFETY: the hook of the set loop.
            unsafe { (*irq).counters.irq_refused_masked += segment - 1 };
        }
    }
    // The RDTSC is the first instruction of the next segment (the boundary exit of the generated
    // code takes the budget after it, `seg_start - 1`).
    ctx.run_retired += segment - 1;
    ctx.seg_start = remaining;
    let executed = env.executed_at_start + ctx.run_retired + 1;
    // Without a retained observation, return to the set loop for the next poll.
    // The mode-specific policy determines whether a noncacheable last answer can be
    // retained for the historical fast transition; retaining it does not permit reuse.
    if env
        .irq
        .is_some_and(|irq| unsafe { (*irq).polled.is_none() })
    {
        return -1;
    }
    // The RDTSC in the STI shadow (the loop's run of the one instruction there): the shadow ends
    // at the boundary after it, which the loop owns (it clears the shadow after the run); the
    // next quantum's poll below would still see the shadow and the run would go on in it.
    if state.sti_shadow != Some(od_isa::StiShadow::Clear) {
        return -1;
    }
    let Some(fast) = env.fast else {
        return -1;
    };
    // SAFETY: the loop's locals, alive for the run.
    let quantum_base = unsafe { &mut *env.quantum_base };
    let instruction_budget = unsafe { &mut *env.instruction_budget };
    if executed <= *quantum_base {
        return -1;
    }
    let irq = env.irq.map(|irq| unsafe { &mut *irq });
    let start = {
        let source = irq
            .as_ref()
            .map(|hook| &*hook.source as &dyn crate::irq_source::BoardIrqSource);
        // SAFETY: the board's closure, alive for the run.
        unsafe {
            (*fast)(
                FastQuantumEnd {
                    retired: executed - *quantum_base,
                    cpl: env.cpl,
                },
                source,
            )
        }
    };
    let Some(start) = start else {
        return -1;
    };
    *quantum_base = executed;
    *instruction_budget = executed + start.budget;
    // SAFETY: the engine of the run.
    unsafe { (*env.engine).stats.fast_transitions += 1 };
    env.tsc_next = Some(start.tsc);
    let mut masked = false;
    if let Some(hook) = irq {
        if start.fresh_source {
            hook.polled = None;
        }
        hook.boundary_flags &= !crate::irq_source::BOUNDARY_SKIP_FIRST;
        if start.cut_by_deadline {
            hook.counters.quantum_cut_by_deadline += 1;
        }
        // The first boundary of the new quantum; its refusal is counted with the next segment or
        // by the loop (see above), and a run of several instructions is not in the STI shadow.
        let refused = hook.counters.irq_refused_masked;
        let deliverable = crate::paged_memory_adapter::poll_pending_irq(hook, state).is_some();
        hook.counters.irq_refused_masked = refused;
        debug_assert_eq!(state.sti_shadow, Some(od_isa::StiShadow::Clear));
        if deliverable {
            // Deliverable: the loop delivers it at this boundary (its poll answers the same).
            hook.polled = None;
            ctx.seg_start = start.budget as i64 + 1;
            ctx.masked = 0;
            return -2;
        }
        masked = hook.polled.is_some_and(|polled| polled.vector.is_some())
            && state.rflags & (1 << 9) == 0;
    }
    ctx.masked = masked as u64;
    // The budget before the RDTSC in the new quantum: the RDTSC starts its segment.
    ctx.seg_start = start.budget as i64 + 1;
    start.budget as i64
}

/// S7-32 J1c (plan `work/s7-32/jit/plan-jit.md`, J1c-3, D7): `MOV CR8, r64` of generated code that
/// changes the CR8 cell (`value` 0..=15; a value with bits 63:4 set and a set without the member
/// leave before it, a write of the value the cell holds changes nothing and calls nothing),
/// `remaining` instructions of budget left before it. The write retires here (the general step's
/// `cell.set`); the boundary after it is then the loop's own boundary inside the run: what the
/// loop's poll does there (`poll_pending_irq`: `Cr8TprLink::sync` moves the TPR and drops the saved
/// answer, the source is asked again) happens here, before the next instruction, so a lowered CR8
/// releases a pending vector at the same boundary and a raised one holds it back from there
/// (`irq_source.rs`, `Cr8TprLink`). Returns 1 when a vector is deliverable there (the generated code
/// leaves at that boundary and the loop delivers it; its poll answers the same), 0 otherwise (the
/// generated code goes on). With the budget ending at this instruction (a run in the STI shadow,
/// with the source's answer not known yet, the end of the quantum) the boundary is the loop's
/// after the run, which syncs it (or the board's `flush` after the call); nothing is polled here
/// then, as nothing is polled by the loop before it stops.
///
/// The refusals: the write starts a new segment of the run (`seg_start` is the budget before it),
/// so the boundary after it is one of that segment's and is counted with them at the end of the
/// run when the run goes past it, or by the loop's poll when the run ends there (the next
/// instruction leaves before it); the poll here counts nothing (its refusal is taken back), else
/// a run that ends at that boundary would count it twice.
unsafe extern "C" fn cr8_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    value: u64,
    remaining: i64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env` and the
    // cell (`ctx.cr8`, not 0: the code checked it).
    let ctx = unsafe { &mut *ctx };
    let env = unsafe { &mut *ctx.env };
    let state = unsafe { &mut *state };
    // The write retires here: it ends the shadow of an STI the run went on after, and the
    // boundary polled below is the one after it.
    if ctx.sti_pending != 0 {
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        ctx.sti_pending = 0;
    }
    let state = &*state;
    // ADR-0023 slice C5b: MOV CR8 has no template at CPL3 (class `Privileged`).
    debug_assert!(env.cpl == 0, "a turbo MOV CR8 at CPL{}", env.cpl);
    debug_assert!(ctx.cr8 != 0 && value < 16);
    // SAFETY: the set's CR8 cell, alive for the run (see `run`).
    unsafe { (*(ctx.cr8 as *const std::cell::Cell<u8>)).set(value as u8) };
    // The instructions of the segment before this write and the boundaries between them and up
    // to it (the segment of `rdtsc_helper` without its last instruction).
    let before = (ctx.seg_start - remaining) as u64;
    if ctx.masked != 0 && before > 0 {
        if let Some(irq) = env.irq {
            // SAFETY: the hook of the set loop.
            unsafe { (*irq).counters.irq_refused_masked += before };
        }
    }
    ctx.run_retired += before;
    // The write is the first instruction of the next segment.
    ctx.seg_start = remaining;
    if remaining <= 1 {
        return 0;
    }
    let Some(irq) = env.irq else {
        return 0;
    };
    // SAFETY: the hook of the set loop, alive for the run; the loop does nothing with it while
    // the run lasts.
    let hook = unsafe { &mut *irq };
    let refused = hook.counters.irq_refused_masked;
    let deliverable = crate::paged_memory_adapter::poll_pending_irq(hook, state).is_some();
    // Counted with the next segment, or by the loop (see above); a run of several instructions
    // is not in the STI shadow (`admits`), so the poll counted no shadow refusal.
    hook.counters.irq_refused_masked = refused;
    debug_assert_eq!(state.sti_shadow, Some(od_isa::StiShadow::Clear));
    if deliverable {
        // Deliverable: the loop delivers it at this boundary (its poll answers the same).
        hook.polled = None;
        ctx.masked = 0;
        return 1;
    }
    // A run that polls between segments counts no refusal inside a segment: its callback counts
    // those of the boundaries it polls (a segment may be long, `poll_segment`).
    // SAFETY: the engine of the run.
    let exact_run = unsafe { (*env.engine).exact_run };
    ctx.masked = (!exact_run
        && hook.polled.is_some_and(|polled| polled.vector.is_some())
        && state.rflags & (1 << 9) == 0) as u64;
    0
}

/// DIV/IDIV of generated code: RDX:RAX (EDX:EAX) by `divisor`; params: size | 0x100 signed.
/// Returns 0 (done) or 1 (#DE: the general path raises it; nothing changed).
unsafe extern "C" fn div_helper(state: *mut LongModeState, divisor: u64, params: u64) -> u64 {
    // SAFETY: called only from generated code during a run.
    let state = unsafe { &mut *state };
    use od_isa::Register;
    let size = params & 0xff;
    let signed = params & 0x100 != 0;
    let rax = state.gpr[Register::Rax as usize];
    let rdx = state.gpr[Register::Rdx as usize];
    if size == 8 {
        if signed {
            let dividend = ((u128::from(rdx) << 64) | u128::from(rax)) as i128;
            let divisor = divisor as i64 as i128;
            if divisor == 0 {
                return 1;
            }
            let Some(quotient) = dividend.checked_div(divisor) else {
                return 1;
            };
            if quotient > i128::from(i64::MAX) || quotient < i128::from(i64::MIN) {
                return 1;
            }
            let remainder = dividend - quotient * divisor;
            state.gpr[Register::Rax as usize] = quotient as i64 as u64;
            state.gpr[Register::Rdx as usize] = remainder as i64 as u64;
        } else {
            let dividend = (u128::from(rdx) << 64) | u128::from(rax);
            if divisor == 0 {
                return 1;
            }
            let quotient = dividend / u128::from(divisor);
            if quotient > u128::from(u64::MAX) {
                return 1;
            }
            state.gpr[Register::Rax as usize] = quotient as u64;
            state.gpr[Register::Rdx as usize] = (dividend % u128::from(divisor)) as u64;
        }
    } else if size == 4 {
        let low = rax & 0xffff_ffff;
        let high = rdx & 0xffff_ffff;
        let divisor = divisor & 0xffff_ffff;
        if signed {
            let dividend = ((high << 32) | low) as i64;
            let divisor = divisor as u32 as i32 as i64;
            if divisor == 0 {
                return 1;
            }
            let Some(quotient) = dividend.checked_div(divisor) else {
                return 1;
            };
            if quotient > i64::from(i32::MAX) || quotient < i64::from(i32::MIN) {
                return 1;
            }
            let remainder = dividend - quotient * divisor;
            state.gpr[Register::Rax as usize] = u64::from(quotient as i32 as u32);
            state.gpr[Register::Rdx as usize] = u64::from(remainder as i32 as u32);
        } else {
            let dividend = (high << 32) | low;
            if divisor == 0 {
                return 1;
            }
            let quotient = dividend / divisor;
            if quotient > u64::from(u32::MAX) {
                return 1;
            }
            state.gpr[Register::Rax as usize] = quotient;
            state.gpr[Register::Rdx as usize] = dividend % divisor;
        }
    } else if size == 2 {
        // Word division: DX:AX / r16 -> AX quotient, DX remainder (partial writes).
        let low = rax & 0xffff;
        let high = rdx & 0xffff;
        let divisor = divisor & 0xffff;
        if signed {
            let dividend = ((high << 16) | low) as u32 as i32 as i64;
            let divisor = divisor as u16 as i16 as i64;
            if divisor == 0 {
                return 1;
            }
            let Some(quotient) = dividend.checked_div(divisor) else {
                return 1;
            };
            if quotient > i64::from(i16::MAX) || quotient < i64::from(i16::MIN) {
                return 1;
            }
            let remainder = dividend - quotient * divisor;
            state.gpr[Register::Rax as usize] = (rax & !0xffff) | (quotient as u16 as u64);
            state.gpr[Register::Rdx as usize] = (rdx & !0xffff) | (remainder as u16 as u64);
        } else {
            let dividend = (high << 16) | low;
            if divisor == 0 {
                return 1;
            }
            let quotient = dividend / divisor;
            if quotient > u64::from(u16::MAX) {
                return 1;
            }
            state.gpr[Register::Rax as usize] = (rax & !0xffff) | quotient;
            state.gpr[Register::Rdx as usize] = (rdx & !0xffff) | (dividend % divisor);
        }
    } else {
        // Byte division: AX / r8 -> AL quotient, AH remainder (partial writes).
        let dividend = rax & 0xffff;
        let divisor = divisor & 0xff;
        if signed {
            let dividend = dividend as u16 as i16 as i64;
            let divisor = divisor as u8 as i8 as i64;
            if divisor == 0 {
                return 1;
            }
            let Some(quotient) = dividend.checked_div(divisor) else {
                return 1;
            };
            if quotient > i64::from(i8::MAX) || quotient < i64::from(i8::MIN) {
                return 1;
            }
            let remainder = dividend - quotient * divisor;
            state.gpr[Register::Rax as usize] =
                (rax & !0xffff) | (quotient as u8 as u64) | ((remainder as u8 as u64) << 8);
        } else {
            if divisor == 0 {
                return 1;
            }
            let quotient = dividend / divisor;
            if quotient > u64::from(u8::MAX) {
                return 1;
            }
            state.gpr[Register::Rax as usize] =
                (rax & !0xffff) | quotient | ((dividend % divisor) << 8);
        }
    }
    0
}

/// REG-PIN stage 10: the byte port forms of generated code (`IN AL, DX`, `OUT DX, AL`,
/// `IN AL, imm8`, `OUT imm8, AL`), as the general step's `commit_pio_u8` / `commit_pio_imm8`
/// make them: one call of the set loop's port view, then AL only for a read (RAX[63:8] is kept),
/// no flag and no other register. The view runs before any state change, so a refusal leaves RIP
/// and RAX untouched; the answer 1 ends the run before the instruction (the loop runs it in the
/// general step; the access reached the device once and its error is kept for the loop). The answer
/// 2 (a retired access) leaves the boundary after the instruction to the loop
/// (`EXIT_PORT_BOUNDARY`), as the general step's loop polls its stop conditions there: the board
/// ends its quantum after the byte the UART holds (the loop then pumps it, see `pump_uart_bytes`).
///
/// `write` is 1 for `OUT` and 0 for `IN`; `port` is the immediate or DX[15:0] (the emitter
/// extracts it); the byte of an `OUT` is AL.
unsafe extern "C" fn port_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    write: u64,
    port: u64,
) -> i64 {
    // SAFETY: called only from generated code during `TurboEngine::run`.
    let ctx = unsafe { &mut *ctx };
    let env = unsafe { &mut *ctx.env };
    let state = unsafe { &mut *state };
    let Some(source) = env.port else { return 1 };
    let port = port as u16;
    let outcome = if write != 0 {
        let byte = state.gpr[od_isa::Register::Rax as usize] as u8;
        // SAFETY: the port view of the set loop, alive for the run.
        unsafe { (*source)(port, Some(byte)) }
    } else {
        // SAFETY: as above.
        unsafe { (*source)(port, None) }
    };
    match outcome {
        Ok(value) => {
            if write == 0 {
                // IN AL, DX / IN AL, imm8: AL only.
                state.gpr[od_isa::Register::Rax as usize] =
                    (state.gpr[od_isa::Register::Rax as usize] & !u64::from(u8::MAX))
                        | u64::from(value);
            }
            // Status 2: the access is made and the boundary after the instruction belongs to the
            // loop (every port access of the general step is followed by the loop's boundary:
            // the board ends its quantum after the byte it left in the UART holding register).
            2
        }
        Err(error) => {
            // SAFETY: the engine of the run (`env.engine` is set for its duration).
            unsafe { (*env.engine).port_error = Some(error) };
            1
        }
    }
}

/// TURBO_GEEKBENCH T6/T7/T8: kind tags of [`privileged_helper`] (the `kind` argument the
/// privileged templates pass). The value/next-rip/long-form arguments ride in `arg0`/`arg1`
/// and the instruction RIP in `arg2`.
pub(crate) const PRIV_KIND_CR0: u64 = 0;
/// `MOV CR0, RDI` (`WriteCr0Rdi`): the general step admits it only with the FP member, so
/// the helper leaves before it without one (review P2).
pub(crate) const PRIV_KIND_CR0_RDI: u64 = 13;
pub(crate) const PRIV_KIND_CR4: u64 = 1;
pub(crate) const PRIV_KIND_CR2: u64 = 2;
pub(crate) const PRIV_KIND_CR3: u64 = 3;
pub(crate) const PRIV_KIND_SWAPGS: u64 = 4;
pub(crate) const PRIV_KIND_SYSCALL: u64 = 5;
pub(crate) const PRIV_KIND_SYSRET: u64 = 6;
pub(crate) const PRIV_KIND_FX: u64 = 7;
pub(crate) const PRIV_KIND_XSAVE: u64 = 8;
pub(crate) const PRIV_KIND_LGDT: u64 = 9;
pub(crate) const PRIV_KIND_LIDT: u64 = 10;
pub(crate) const PRIV_KIND_SGDT: u64 = 11;
pub(crate) const PRIV_KIND_SIDT: u64 = 12;
/// `POPFQ` (`9D`/`48 9D`) at CPL0 through `popf_set` (the set's own step, TURBO_GEEKBENCH T9).
pub(crate) const PRIV_KIND_POPF: u64 = 14;
/// Far CALL/RET/IRETD at CPL3 compat (the set's `pre_step` far arms, TURBO_GEEKBENCH T10).
pub(crate) const PRIV_KIND_FAR: u64 = 15;
/// The x87 family of the FP member (`turbo_x87_step`: the set's own x87 executors, T10).
pub(crate) const PRIV_KIND_X87: u64 = 16;

/// Guest arithmetic flags into `state.rflags` from the ctx host form (the run-end sync of
/// `run_with_boundary`, for a helper whose transition reads RFLAGS).
fn ctx_flags_into_state(ctx: &TurboCtx, state: &mut LongModeState) {
    let nzcv = ctx.nzcv;
    let mut flags = state.rflags & !ARITH;
    if nzcv & (1 << 31) != 0 {
        flags |= SF;
    }
    if nzcv & (1 << 30) != 0 {
        flags |= ZF;
    }
    if nzcv & (1 << 29) == 0 {
        flags |= CF;
    }
    if nzcv & (1 << 28) != 0 {
        flags |= OF;
    }
    if (ctx.pf as u8).count_ones() % 2 == 0 {
        flags |= PF;
    }
    if ctx.af & 0x10 != 0 {
        flags |= AF;
    }
    state.rflags = flags;
}

/// `state.rflags` back into the ctx host form (the run-start sync of `run_with_boundary`).
fn ctx_flags_from_state(ctx: &mut TurboCtx, state: &LongModeState) {
    let rflags = state.rflags;
    ctx.nzcv = ((rflags & SF != 0) as u64) << 31
        | ((rflags & ZF != 0) as u64) << 30
        | ((rflags & CF == 0) as u64) << 29
        | ((rflags & OF != 0) as u64) << 28;
    ctx.pf = if rflags & PF != 0 { 0 } else { 1 };
    ctx.af = if rflags & AF != 0 { 0x10 } else { 0 };
}

/// Review P1 (static risk): may the helper store `[addr, addr+size)` itself, or must it
/// leave before the instruction so the general step executes it (once) instead? A refused
/// helper instruction is re-executed by the general step; if the helper's partial stores
/// changed the code bytes at `rip` or the page tables the re-fetch/re-translation would use,
/// the re-execution could lose the original fault. The guard therefore refuses (before any
/// store) when the area's virtual range touches the code page, when any walk on the way
/// fails, or when any area page's physical frame is the code frame or a page-table frame of
/// the rip walk or of the area walks themselves. A permission fault on a verified-distinct
/// RAM page is safe to replay: the re-execution writes the same bytes to the same frames and
/// faults at the same slice.
fn privileged_store_guard(env: &RunEnv<'_>, rip: u64, addr: u64, size: u64) -> bool {
    let Some(end) = addr.checked_add(size) else {
        return false;
    };
    // Half-open overlap without computing `code_page + 0x1000` (overflows at the top page).
    let code_page = rip & !0xfff;
    if addr <= (code_page | 0xfff) && end > code_page {
        return false;
    }
    // Pure walks only (review P1): the tracked walk commits accessed bits through its
    // writer, which would change guest table state before the instruction's own alignment
    // and gate checks get to fault. The read-only translation's writer is a no-op.
    let walk = |va: u64, fetch: bool| -> Option<(u64, [Option<GuestPhysicalAddress>; 4])> {
        let (physical, tables) = crate::page_walk::translate_long64_2m_ram_read_only_with_tables(
            env.ram,
            &env.paging,
            va,
            GuestLinearAddress::new(va),
            env.context,
            if fetch {
                od_isa::memory::AccessKind::Fetch
            } else {
                od_isa::memory::AccessKind::Write
            },
        )
        .ok()?;
        Some((physical.get(), tables))
    };
    let Some((code_phys, code_tables)) = walk(rip, true) else {
        return false;
    };
    let mut forbidden: Vec<u64> = code_tables
        .iter()
        .filter_map(|table| table.map(|frame| frame.get() >> 12))
        .collect();
    // Last area page first (`end > addr` since `size > 0` at every call site): incrementing
    // only below it cannot overflow, even at the top canonical page (review P1).
    let last_page = (end - 1) & !0xfff;
    let mut va = addr & !0xfff;
    loop {
        let Some((phys, tables)) = walk(va, false) else {
            return false;
        };
        forbidden.extend(
            tables
                .iter()
                .filter_map(|table| table.map(|frame| frame.get() >> 12)),
        );
        let page = phys >> 12;
        if page == (code_phys >> 12) || forbidden.contains(&page) {
            return false;
        }
        if va == last_page {
            return true;
        }
        va += 0x1000;
    }
}

/// TURBO_GEEKBENCH T6/T7/T8: a privileged/system instruction of generated code, executed
/// through the set loop's own semantics (`RunEnv::privileged` carrying the policy and cells;
/// the FXSAVE/XSAVE and descriptor families run the interpreter's set step functions on a
/// memory adapter built from the run's ram/paging/io, exactly as the general step's).
///
/// Returns 1 when the instruction must not retire here (a refusal, a fault the general step
/// delivers, a missing profile member): nothing was committed (FXSAVE-class fault slices that
/// were written are the ones the general step writes before the same fault; re-executing the
/// instruction writes the same bytes) and the run ends before it. Returns 2 when it retired
/// falling through (the template leaves at its boundary with the next RIP), 3 when it retired
/// with `state.rip` already final (SYSCALL/SYSRET). The machine effect of a commit is left in
/// the engine's `privileged_kind` for the loop.
unsafe extern "C" fn privileged_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    kind: u64,
    arg0: u64,
    arg1: u64,
    arg2: u64,
) -> i64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    let env = unsafe { &mut *ctx.env };
    let state = unsafe { &mut *state };
    let Some(priv_env) = env.privileged.as_ref() else {
        return 1;
    };

    use od_isa::execute::{
        ControlRegisterPolicy, Cr4Profile, StepOutcome, cr0_write_is_gp,
        cr4_sets_undeclared_feature, turbo_commit_cr3_value, turbo_decode_one, turbo_fx_state_step,
        turbo_load_descriptor_table, turbo_popf_step, turbo_store_descriptor_table,
        turbo_syscall_transition, turbo_sysret_transition, turbo_x87_step, turbo_xsave_step,
    };
    use od_isa::long_decode::Operation;
    let policy: ControlRegisterPolicy = priv_env.policy;
    let mut commit = |effect: PrivilegedKind| {
        // SAFETY: the engine of the run (`env.engine` is set for its duration).
        unsafe { (*env.engine).privileged_kind = Some(effect) };
    };
    match kind {
        PRIV_KIND_CR0_RDI => {
            if env.fp.is_none() {
                return 1;
            }
            if cr0_write_is_gp(arg0) || !policy.accepts_cr0(arg0) {
                return 1;
            }
            state.cr0 = Some(arg0);
            ctx.defined &= !od_isa::ARITHMETIC_FLAGS;
            commit(PrivilegedKind::ControlWrite { rip: arg2 });
            2
        }
        PRIV_KIND_CR0 => {
            if cr0_write_is_gp(arg0) || !policy.accepts_cr0(arg0) {
                return 1;
            }
            state.cr0 = Some(arg0);
            ctx.defined &= !od_isa::ARITHMETIC_FLAGS;
            commit(PrivilegedKind::ControlWrite { rip: arg2 });
            2
        }
        PRIV_KIND_CR4 => {
            if arg0 & Cr4Profile::BASE == 0
                || cr4_sets_undeclared_feature(arg0, priv_env.leaf1_edx)
                || !policy.accepts_cr4(arg0)
            {
                return 1;
            }
            state.cr4 = Some(arg0);
            ctx.defined &= !od_isa::ARITHMETIC_FLAGS;
            commit(PrivilegedKind::ControlWrite { rip: arg2 });
            2
        }
        PRIV_KIND_CR2 => {
            state.cr2 = Some(arg0);
            ctx.defined &= !od_isa::ARITHMETIC_FLAGS;
            commit(PrivilegedKind::ControlWrite { rip: arg2 });
            2
        }
        PRIV_KIND_CR3 => {
            if !priv_env.cpu_owned_cr3 {
                return 1;
            }
            let mut defined = ctx.defined;
            match turbo_commit_cr3_value(state, arg0, arg1, &mut defined) {
                Some(Ok(od_isa::execute::TranslationContextChange::Cr3Write {
                    old_cr3,
                    new_cr3,
                })) => {
                    ctx.defined = defined;
                    commit(PrivilegedKind::Cr3Write {
                        rip: arg2,
                        old_cr3,
                        new_cr3,
                    });
                    2
                }
                _ => 1,
            }
        }
        PRIV_KIND_SWAPGS => {
            let Some(cell) = priv_env.kernel_gs_base else {
                return 1;
            };
            // SAFETY: the set's IA32_KERNEL_GS_BASE cell, alive for the run.
            let cell_ref = unsafe { &*cell };
            if !od_isa::execute::canonical_address(state.gs_base)
                || !od_isa::execute::canonical_address(cell_ref.get())
            {
                return 1;
            }
            let old = state.gs_base;
            state.gs_base = cell_ref.get();
            cell_ref.set(old);
            commit(PrivilegedKind::Plain);
            2
        }
        PRIV_KIND_SYSCALL => {
            let Some((efer, star, lstar, fmask)) = priv_env.syscall_cells else {
                return 1;
            };
            ctx_flags_into_state(ctx, state);
            let mut defined = ctx.defined;
            // SAFETY: the set's MSR cells, alive for the run.
            let outcome = turbo_syscall_transition(
                state,
                env.cpl as u16,
                arg0,
                &mut defined,
                unsafe { &*efer },
                unsafe { &*star },
                unsafe { &*lstar },
                unsafe { &*fmask },
            );
            if !matches!(outcome, StepOutcome::Advanced) {
                return 1;
            }
            ctx.defined = defined;
            ctx_flags_from_state(ctx, state);
            commit(if env.cpl == 3 {
                PrivilegedKind::SyscallEnter
            } else {
                PrivilegedKind::Plain
            });
            3
        }
        PRIV_KIND_SYSRET => {
            let Some((efer, star, _, _)) = priv_env.syscall_cells else {
                return 1;
            };
            ctx_flags_into_state(ctx, state);
            let mut defined = ctx.defined;
            // SAFETY: the set's MSR cells, alive for the run. No boundary cells but
            // boundary presence (see `turbo_sysret_transition`): the state commit is the
            // general step's in every set, and the loop continues at CPL3 as after a
            // committed return (a set without the user-mode member refuses that entry).
            let outcome = turbo_sysret_transition(
                state,
                env.cpl as u16,
                arg0 != 0,
                &mut defined,
                unsafe { &*efer },
                unsafe { &*star },
                None,
                None,
                true,
            );
            if !matches!(outcome, StepOutcome::Advanced) {
                return 1;
            }
            ctx.defined = defined;
            ctx_flags_from_state(ctx, state);
            commit(PrivilegedKind::SysretExit { rip: arg2 });
            3
        }
        PRIV_KIND_FX | PRIV_KIND_XSAVE | PRIV_KIND_LGDT | PRIV_KIND_LIDT | PRIV_KIND_SGDT
        | PRIV_KIND_SIDT | PRIV_KIND_POPF | PRIV_KIND_FAR | PRIV_KIND_X87 => {
            let rip = arg2;
            let mut noop = |_range: crate::GuestPhysicalRange| {};
            let committed: &mut dyn FnMut(crate::GuestPhysicalRange) =
                match priv_env.committed_write {
                    // SAFETY: the set loop's watch note, alive and idle for the run.
                    Some(ptr) => unsafe { &mut *ptr },
                    None => &mut noop,
                };
            // RAM-only adapter (review F5): an MMIO area refuses in the helper and the
            // general step performs it exactly once — a partial MMIO store followed by a
            // fault would otherwise be replayed by the general step's re-execution.
            let mut memory = crate::paged_memory_adapter::set_loop_adapter(
                env.ram, None, env.paging, rip, committed, None, None,
            );
            let Some(instruction) = turbo_decode_one(&mut memory, rip, env.context) else {
                return 1;
            };
            let next_rip = rip.wrapping_add(u64::from(instruction.length));
            let outcome = match (kind, instruction.operation) {
                (PRIV_KIND_FX, _) => {
                    // Store forms only: the overlap guard refuses before any store when a
                    // replay after a late fault could lose the original fault (review P1).
                    let save_area = match instruction.operation {
                        Operation::FxsaveRipRelative(area)
                        | Operation::Fxsave64RaxDisp8(area)
                        | Operation::Fxsave64R12(area)
                        | Operation::Fxsave { area, .. } => Some(area),
                        _ => None,
                    };
                    if let Some(area) = save_area {
                        let Ok(addr) = area.access_range_address_48(state, next_rip, 512) else {
                            return 1;
                        };
                        if !privileged_store_guard(env, rip, addr, 512) {
                            return 1;
                        }
                    }
                    let Some(fp) = priv_env.fp_cell else { return 1 };
                    let cell = unsafe { &*fp };
                    match turbo_fx_state_step(
                        state,
                        &mut memory,
                        env.context,
                        &instruction,
                        next_rip,
                        cell,
                        env.paging.cr0(),
                        env.paging.cr4(),
                    ) {
                        Ok(StepOutcome::Advanced) => 2,
                        _ => return 1,
                    }
                }
                (PRIV_KIND_XSAVE, Operation::Xsave { .. } | Operation::Xrstor { .. }) => {
                    if let Operation::Xsave { area, .. } = instruction.operation {
                        let size = od_isa::execute::turbo_xsave_area_bytes(state);
                        let Ok(addr) = area.access_range_address_48(state, next_rip, size as usize)
                        else {
                            return 1;
                        };
                        if !privileged_store_guard(env, rip, addr, size) {
                            return 1;
                        }
                    }
                    let Some(fp) = priv_env.fp_cell else { return 1 };
                    let cell = unsafe { &*fp };
                    match turbo_xsave_step(
                        state,
                        &mut memory,
                        env.context,
                        instruction.operation,
                        instruction.opcode.byte,
                        next_rip,
                        cell,
                    ) {
                        Ok(StepOutcome::Advanced) => 2,
                        _ => return 1,
                    }
                }
                (PRIV_KIND_POPF, Operation::PopFlags) => {
                    // The CPL0 arm only, and only with the member: the general step's
                    // own shape gate is the template's exact-prefix admission; the
                    // member gate and `popf_set`'s refusals leave before the
                    // instruction (TF in the flags or the image, a stack fault).
                    if !priv_env.popf_cpl0 {
                        return 1;
                    }
                    ctx_flags_into_state(ctx, state);
                    match turbo_popf_step(state, &mut memory, env.context, next_rip) {
                        Ok(StepOutcome::Advanced) => {
                            ctx.defined |= od_isa::POPFQ_INTEGER_FLAGS;
                            ctx_flags_from_state(ctx, state);
                            2
                        }
                        _ => return 1,
                    }
                }
                (PRIV_KIND_FAR, Operation::Compat32(_)) => {
                    ctx_flags_into_state(ctx, state);
                    let iret = matches!(
                        instruction.operation,
                        Operation::Compat32(od_isa::compatibility32::CompatOperation::FarReturn {
                            iret: true,
                            ..
                        })
                    );
                    match od_isa::compatibility32::turbo_far_step(
                        state,
                        &mut memory,
                        env.context,
                        &instruction,
                        next_rip,
                        priv_env.efer,
                        priv_env.allow_compat_target,
                    ) {
                        Ok(StepOutcome::Branched) => {
                            if iret {
                                ctx.defined |= od_isa::POPFQ_INTEGER_FLAGS;
                            }
                            ctx_flags_from_state(ctx, state);
                            commit(PrivilegedKind::Plain);
                            3
                        }
                        _ => return 1,
                    }
                }
                (PRIV_KIND_X87, _) => {
                    let Some(fp) = priv_env.fp_cell else { return 1 };
                    // SAFETY: the FP member's cell, alive for the run.
                    let cell = unsafe { &*fp };
                    ctx_flags_into_state(ctx, state);
                    let mut defined = ctx.defined;
                    match turbo_x87_step(
                        state,
                        &mut memory,
                        env.context,
                        &mut defined,
                        &instruction,
                        next_rip,
                        cell,
                    ) {
                        Ok(StepOutcome::Advanced) => {
                            ctx.defined = defined;
                            ctx_flags_from_state(ctx, state);
                            2
                        }
                        _ => return 1,
                    }
                }
                (PRIV_KIND_LGDT, Operation::LoadGdtr { source }) => {
                    if state.gdtr.is_none() {
                        return 1;
                    }
                    match turbo_load_descriptor_table(
                        state,
                        &mut memory,
                        env.context,
                        next_rip,
                        source,
                        false,
                    ) {
                        Ok(()) => 2,
                        Err(_) => return 1,
                    }
                }
                (PRIV_KIND_LIDT, Operation::LoadIdtr { source }) => {
                    if state.idtr.is_none() {
                        return 1;
                    }
                    match turbo_load_descriptor_table(
                        state,
                        &mut memory,
                        env.context,
                        next_rip,
                        source,
                        true,
                    ) {
                        Ok(()) => 2,
                        Err(_) => return 1,
                    }
                }
                (PRIV_KIND_SGDT, Operation::StoreGdtr { dst }) => {
                    if state.gdtr.is_none() {
                        return 1;
                    }
                    let segment_base = match instruction.prefixes.segment {
                        Some(0x64) => state.fs_base,
                        Some(0x65) => state.gs_base,
                        _ => 0,
                    };
                    let addr = dst
                        .effective_address(state, next_rip)
                        .wrapping_add(segment_base);
                    if !privileged_store_guard(env, rip, addr, 10) {
                        return 1;
                    }

                    match turbo_store_descriptor_table(
                        state,
                        &mut memory,
                        env.context,
                        next_rip,
                        dst,
                        instruction.prefixes.segment,
                        false,
                    ) {
                        Ok(()) => 2,
                        Err(_) => return 1,
                    }
                }
                (PRIV_KIND_SIDT, Operation::StoreIdtr { dst }) => {
                    if state.idtr.is_none() {
                        return 1;
                    }
                    let segment_base = match instruction.prefixes.segment {
                        Some(0x64) => state.fs_base,
                        Some(0x65) => state.gs_base,
                        _ => 0,
                    };
                    let addr = dst
                        .effective_address(state, next_rip)
                        .wrapping_add(segment_base);
                    if !privileged_store_guard(env, rip, addr, 10) {
                        return 1;
                    }

                    match turbo_store_descriptor_table(
                        state,
                        &mut memory,
                        env.context,
                        next_rip,
                        dst,
                        instruction.prefixes.segment,
                        true,
                    ) {
                        Ok(()) => 2,
                        Err(_) => return 1,
                    }
                }
                _ => return 1,
            };
            if outcome == 2 {
                commit(PrivilegedKind::Plain);
            }
            outcome
        }
        _ => 1,
    }
}

/// The default of [`TurboEngine::poll_segment`]: `OD_TURBO_POLL_SEGMENT` (1: a poll after every instruction), 4096 by
/// default; never below a block unless it is 1.
fn poll_segment() -> i64 {
    static SEGMENT: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *SEGMENT.get_or_init(|| {
        match std::env::var("OD_TURBO_POLL_SEGMENT")
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
        {
            Some(1) => 1,
            Some(value) if value > 1 => value.max(MAX_BLOCK as i64),
            _ => 4096,
        }
    })
}

/// The shadow of an STI the run went on after ([`sti_helper`]) at a point where the run has
/// retired `retired` instructions: an instruction retired after the STI ends it, as the loop ends
/// it after the one instruction it runs in the shadow. `true`: the shadow still blocks (nothing
/// retired after the STI).
fn sti_shadow_settle(ctx: &mut TurboCtx, state: &mut LongModeState, retired: u64) -> bool {
    if ctx.sti_pending == 0 {
        return false;
    }
    if retired > ctx.sti_mark {
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        ctx.sti_pending = 0;
        return false;
    }
    true
}

/// STI of generated code (bare `FB` at CPL0), `remaining` instructions of budget left before it:
/// IF = 1, and the one-instruction shadow when IF was 0. In the shadow of another STI (the one
/// instruction the engine runs there) nothing changes and 1 is returned: the general step owns
/// that case (its profile refuses it).
///
/// 0: the generated code goes on. With IF already 1 nothing changed. With IF 0 -> 1 the boundary
/// after the STI is polled here as the loop polls it (`poll_pending_irq`, in the shadow: nothing
/// is delivered); when the source has no vector, the loop has nothing to do at that boundary nor
/// at the one after the next instruction (no device was reached in between: the answer stands,
/// as it stands for every other boundary inside a run), so the run goes on and the shadow is
/// settled where it is looked at ([`sti_shadow_settle`]: the end of the run, the helpers that
/// poll). 2: the boundary is the loop's, as before, with IF and the shadow set: without an
/// interrupt hook, in a run that polls between segments (`exact_run`), with a vector held back
/// at the start of the run (`ctx.masked`), and with no answer of the source kept in the hook
/// (`polled` is `None`: the source is not asked here, the loop asks it at that boundary), all
/// without a poll here; or when the poll here finds a vector (or keeps no answer): the
/// refusals it counted are taken back, the loop polls that boundary again.
unsafe extern "C" fn sti_helper(
    ctx: *mut TurboCtx,
    state: *mut LongModeState,
    remaining: i64,
) -> u64 {
    // SAFETY: called only from generated code during `TurboEngine::run`, which set `env`.
    let ctx = unsafe { &mut *ctx };
    let env = unsafe { &mut *ctx.env };
    let state = unsafe { &mut *state };
    let retired_before = ctx.run_retired + (ctx.seg_start - remaining) as u64;
    sti_shadow_settle(ctx, state, retired_before);
    if state.sti_shadow != Some(od_isa::StiShadow::Clear) {
        return 1;
    }
    let was_enabled = state.rflags & (1 << 9) != 0;
    state.rflags |= 1 << 9;
    if was_enabled {
        return 0;
    }
    state.sti_shadow = Some(od_isa::StiShadow::Blocking);
    // SAFETY: the engine of the run.
    let engine = unsafe { &mut *env.engine };
    let Some(irq) = env.irq else {
        return 2;
    };
    if engine.exact_run || ctx.masked != 0 {
        return 2;
    }
    // SAFETY: the hook of the set loop, alive for the run; the loop does nothing with it while
    // the run lasts.
    let hook = unsafe { &mut *irq };
    // No kept answer (the source is not cacheable, or not asked yet in this call): the loop asks
    // at this boundary itself; asking here too would ask the source twice.
    if hook.polled.is_none() {
        return 2;
    }
    let refused_masked = hook.counters.irq_refused_masked;
    let refused_shadow = hook.counters.irq_refused_shadow;
    let _ = crate::paged_memory_adapter::poll_pending_irq(hook, state);
    if hook.polled.is_some_and(|polled| polled.vector.is_none()) {
        ctx.sti_pending = 1;
        ctx.sti_mark = retired_before + 1;
        engine.stats.sti_inline += 1;
        return 0;
    }
    // The loop polls this boundary itself: what the poll here counted is taken back.
    hook.counters.irq_refused_masked = refused_masked;
    hook.counters.irq_refused_shadow = refused_shadow;
    2
}

/// Admission of one instruction of generated code in the STI shadow (it clears after it).
pub(crate) fn admits_in_shadow(state: &LongModeState) -> bool {
    const TF: u64 = 1 << 8;
    const RF: u64 = 1 << 16;
    state.rflags & (TF | RF) == 0
        && state.sti_shadow == Some(od_isa::StiShadow::Blocking)
        && state
            .activity
            .is_none_or(|activity| activity == od_isa::CpuActivity::Running)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WalkKind {
    Read,
    Write,
    Fetch,
}

/// A successful read-only translation (see [`fast_translate`]).
pub(crate) struct FastWalk {
    /// The physical address of the linear one.
    pub physical: u64,
    /// The table frames of the path (PML4 first; `None` past a 2 MiB leaf).
    pub tables: [Option<GuestPhysicalAddress>; 4],
    entries: [*mut u64; 4],
    values: [u64; 4],
    count: usize,
    /// The physical-memory execution mode selected before this temporary walk began.
    execution_mode: crate::ExecutionMode,
    /// Benchmark-only switch for comparing the pre-candidate live PTE check.
    #[cfg(test)]
    test_force_ad_revalidation: bool,
    /// The host address of the 4 KiB page of `physical`.
    pub host_page: *mut u8,
}

const PTE_PRESENT: u64 = 1;
const PTE_WRITABLE: u64 = 1 << 1;
const PTE_USER: u64 = 1 << 2;
const PTE_ACCESSED: u64 = 1 << 5;
const PTE_DIRTY: u64 = 1 << 6;
const PTE_PS: u64 = 1 << 7;
const PTE_NX: u64 = 1 << 63;
const PTE_ADDRESS_RESERVED: u64 = ((1u64 << 16) - 1) << 36;
const PTE_ADDRESS_MASK: u64 = ((1u64 << 36) - 1) & !0xfff;
const PTE_2M_RESERVED: u64 = 0x1fe000;

/// The translation of `linear` for an access of `kind` of CPL0 (`user == false`) or CPL3
/// (`user == true`) with the checks of the general path's walker, reading the tables through host
/// pointers and writing nothing; `None` for anything the fast form does not cover (a fault, a
/// table outside RAM, an operand outside RAM/framebuffer): the general path's walker decides
/// those. A user access needs U/S = 1 at every level, a user write R/W = 1 at every level
/// regardless of CR0.WP (ADR-0023 decision 7; the walker's `user_denied` and `write_denied`). On
/// success [`apply_ad`] makes the accessed and dirty bits that walker sets.
pub(crate) fn fast_translate(
    ram: &PhysicalMemory,
    paging: &Long64ProbeConfig,
    linear: u64,
    kind: WalkKind,
    user: bool,
) -> Option<FastWalk> {
    if ((linear as i64) >> 47) != 0 && ((linear as i64) >> 47) != -1 {
        return None;
    }
    let mut base = paging.root();
    let mut walk = FastWalk {
        physical: 0,
        tables: [None; 4],
        entries: [std::ptr::null_mut(); 4],
        values: [0; 4],
        count: 0,
        execution_mode: ram.execution_mode(),
        #[cfg(test)]
        test_force_ad_revalidation: false,
        host_page: std::ptr::null_mut(),
    };
    let nxe = paging.nxe();
    let mut writable = true;
    let mut user_ok = true;
    let mut no_execute = false;
    let mut large = false;
    let mut leaf = 0;
    for level in 0..4usize {
        let table = ram.ram_only_page_host_ptr(GuestPhysicalAddress::new(base))?;
        walk.tables[level] = Some(GuestPhysicalAddress::new(base));
        let index = (linear >> (39 - 9 * level)) & 0x1ff;
        // SAFETY: an aligned u64 entry inside a host RAM page.
        let entry = unsafe { table.add((index * 8) as usize).cast::<u64>() };
        let value = unsafe {
            std::sync::atomic::AtomicU64::from_ptr(entry).load(std::sync::atomic::Ordering::Relaxed)
        };
        if value & PTE_PRESENT == 0 {
            return None;
        }
        let mut offending = value & PTE_ADDRESS_RESERVED;
        if !nxe {
            offending |= value & PTE_NX;
        }
        if level < 2 && value & PTE_PS != 0 {
            offending |= PTE_PS;
        }
        let is_large = level == 2 && value & PTE_PS != 0;
        if is_large {
            offending |= value & PTE_2M_RESERVED;
        }
        if offending != 0 {
            return None;
        }
        walk.entries[level] = entry;
        walk.values[level] = value;
        walk.count = level + 1;
        writable &= value & PTE_WRITABLE != 0;
        user_ok &= value & PTE_USER != 0;
        no_execute |= value & PTE_NX != 0;
        leaf = value;
        if is_large {
            large = true;
            break;
        }
        base = value & PTE_ADDRESS_MASK;
    }
    if user && !user_ok {
        return None;
    }
    if kind == WalkKind::Write && !writable && (user || paging.write_protect()) {
        return None;
    }
    if kind == WalkKind::Fetch && nxe && no_execute {
        return None;
    }
    let offset_mask = if large { 0x1f_ffff } else { 0xfff };
    walk.physical = (leaf & PTE_ADDRESS_MASK & !offset_mask) | (linear & offset_mask);
    let page = GuestPhysicalAddress::new(walk.physical & !0xfff);
    walk.host_page = match kind {
        WalkKind::Fetch => ram.ram_only_page_host_ptr(page)?,
        WalkKind::Read => ram.ram_page_host_ptr(page)?,
        WalkKind::Write => ram.ram_only_page_host_ptr(page)?,
    };
    Some(walk)
}

impl FastWalk {
    /// A successful walk ends at the PD (2 MiB) or the PT (4 KiB).
    fn leaf_frame(&self) -> Option<u64> {
        Some(self.tables[self.count - 1]?.get() >> 12)
    }

    fn needs_ad(&self, write: bool) -> bool {
        (0..self.count).any(|level| {
            let leaf = level + 1 == self.count;
            let wanted = if leaf && write {
                PTE_ACCESSED | PTE_DIRTY
            } else {
                PTE_ACCESSED
            };
            self.values[level] & wanted != wanted
        })
    }
    fn apply(&self, write: bool) -> bool {
        apply_ad(self, write)
    }
}

/// The accessed bits of every level (and with `write` the dirty bit of the leaf) that the general
/// path's walker sets on the successful walk `walk`. `false` means a translation bit changed since
/// the read-only walk; callers must abandon all pending guest effects and retry the instruction
/// through a fresh walk.
pub(crate) fn apply_ad(walk: &FastWalk, write: bool) -> bool {
    const AD_BITS: u64 = PTE_ACCESSED | PTE_DIRTY;
    // Keep this in sync with `page_walk::commit_leaf_dirty`: the profile ignores software bits
    // 9..=11 and 52..=62. Bits 59..=62 remain ignored because Long64ProbeConfig rejects CR4.PKE.
    const IGNORED_BITS: u64 = (0b111 << 9) | (0x7ff << 52);
    const COMPATIBLE_BITS: u64 = AD_BITS | IGNORED_BITS;
    #[cfg(test)]
    let may_skip_saturated = walk.execution_mode == crate::ExecutionMode::Interleaved
        && !walk.test_force_ad_revalidation;
    #[cfg(not(test))]
    let may_skip_saturated = walk.execution_mode == crate::ExecutionMode::Interleaved;
    for level in 0..walk.count {
        let value = walk.values[level];
        let leaf = level + 1 == walk.count;
        let wanted = if leaf && write {
            PTE_ACCESSED | PTE_DIRTY
        } else {
            PTE_ACCESSED
        };
        if may_skip_saturated && value & wanted == wanted {
            continue;
        }
        // The walk's address, permissions, and page-size bits must still describe the same
        // translation. A/D and ignored software-bit changes are compatible and are merged by CAS;
        // any other changed bit means the caller must repeat translation before a guest access or
        // TLB publication.
        // SAFETY: the entry pointer of the walk, an aligned u64 in host RAM.
        let entry = unsafe { std::sync::atomic::AtomicU64::from_ptr(walk.entries[level]) };
        if !apply_ad_entry_with(
            value,
            wanted,
            || entry.load(std::sync::atomic::Ordering::Acquire),
            |current, updated| {
                entry
                    .compare_exchange_weak(
                        current,
                        updated,
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                    )
                    .map(|_| ())
            },
        ) {
            return false;
        }
    }
    true
}

fn apply_ad_entry_with(
    snapshot: u64,
    wanted: u64,
    mut load: impl FnMut() -> u64,
    mut compare_exchange: impl FnMut(u64, u64) -> Result<(), u64>,
) -> bool {
    const AD_BITS: u64 = PTE_ACCESSED | PTE_DIRTY;
    const IGNORED_BITS: u64 = (0b111 << 9) | (0x7ff << 52);
    const COMPATIBLE_BITS: u64 = AD_BITS | IGNORED_BITS;
    const RETRY_LIMIT: u32 = crate::page_walk::TABLE_REPLACE_RETRY_LIMIT;

    let mut current = load();
    let mut failed_compares = 0;
    loop {
        if (current ^ snapshot) & !COMPATIBLE_BITS != 0 {
            return false;
        }
        let updated = current | wanted;
        if updated == current {
            return true;
        }
        match compare_exchange(current, updated) {
            Ok(()) => return true,
            Err(observed) => {
                failed_compares += 1;
                if failed_compares > RETRY_LIMIT {
                    return false;
                }
                current = observed;
            }
        }
    }
}

#[cfg(test)]
mod fast_translate_framebuffer_tests {
    use super::{WalkKind, fast_translate};
    use crate::{
        GuestPhysicalAddress, GuestPhysicalRange, MachineMemoryMap, MemoryRegionKind,
        MemoryRegionSpec, PhysicalMemory, RamLimits,
    };

    #[test]
    fn framebuffer_leaf_is_readable_but_never_enters_the_write_tlb() {
        const FB: u64 = 0x1_0000;
        let map = MachineMemoryMap::new(
            36,
            vec![
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(0), FB).unwrap(),
                    MemoryRegionKind::Ram,
                ),
                MemoryRegionSpec::new(
                    GuestPhysicalRange::new(GuestPhysicalAddress::new(FB), 0x1000).unwrap(),
                    MemoryRegionKind::Framebuffer,
                ),
            ],
        )
        .unwrap();
        let memory = PhysicalMemory::new(&map, RamLimits::new(FB)).unwrap();
        for (address, value) in [
            (0x1000, 0x2007),
            (0x2000, 0x3007),
            (0x3000, 0x4007),
            (0x4000, FB | 7),
        ] {
            memory
                .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                .unwrap();
        }
        let paging = crate::page_walk::Long64ProbeConfig::new(
            0x8000_0033,
            0x1000,
            1 << 5,
            (1 << 8) | (1 << 10) | (1 << 11),
        )
        .unwrap();

        let read = fast_translate(&memory, &paging, 0, WalkKind::Read, false)
            .expect("guest display reads retain the framebuffer mapping");
        assert_eq!(read.physical, FB);
        assert!(fast_translate(&memory, &paging, 0, WalkKind::Write, false).is_none());
    }
}

#[cfg(test)]
mod apply_ad_tests {
    use super::{FastWalk, PTE_ACCESSED, PTE_DIRTY, PTE_PRESENT, PTE_WRITABLE, apply_ad};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn walk(entry: &AtomicU64, snapshot: u64, execution_mode: crate::ExecutionMode) -> FastWalk {
        FastWalk {
            physical: 0x4000,
            tables: [None; 4],
            entries: [
                entry.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ],
            values: [snapshot; 4],
            count: 1,
            execution_mode,
            test_force_ad_revalidation: false,
            host_page: std::ptr::null_mut(),
        }
    }

    #[test]
    fn changed_translation_bits_refuse_before_setting_ad() {
        let snapshot = PTE_PRESENT | PTE_WRITABLE | 0x1000;
        let entry = AtomicU64::new(snapshot | PTE_ACCESSED);
        let stale = walk(&entry, snapshot, crate::ExecutionMode::Parallel);
        entry.store(snapshot & !PTE_WRITABLE, Ordering::Relaxed);

        assert!(!apply_ad(&stale, true));
        assert_eq!(entry.load(Ordering::Relaxed), snapshot & !PTE_WRITABLE);
    }

    #[test]
    fn concurrent_accessed_bit_is_preserved_while_dirty_is_added() {
        let snapshot = PTE_PRESENT | PTE_WRITABLE | 0x1000;
        let entry = AtomicU64::new(snapshot | PTE_ACCESSED);
        let stale_ad = walk(&entry, snapshot, crate::ExecutionMode::Parallel);

        assert!(apply_ad(&stale_ad, true));
        assert_eq!(
            entry.load(Ordering::Relaxed),
            snapshot | PTE_ACCESSED | PTE_DIRTY
        );
    }

    #[test]
    fn ignored_page_table_bits_are_preserved_while_ad_is_merged() {
        let snapshot = PTE_PRESENT | PTE_WRITABLE | 0x1000;
        let ignored = (1 << 9) | (1 << 54);
        let entry = AtomicU64::new(snapshot | ignored | PTE_ACCESSED);
        let stale = walk(&entry, snapshot, crate::ExecutionMode::Parallel);

        assert!(apply_ad(&stale, true));
        assert_eq!(
            entry.load(Ordering::Relaxed),
            snapshot | ignored | PTE_ACCESSED | PTE_DIRTY
        );
        assert!(
            crate::page_walk::Long64ProbeConfig::new(
                0x8000_0033,
                0x1000,
                (1 << 5) | (1 << 22),
                (1 << 8) | (1 << 10) | (1 << 11),
            )
            .is_err()
        );
    }

    #[test]
    fn interleaved_preset_accessed_and_dirty_snapshot_is_accepted() {
        let snapshot = PTE_PRESENT | PTE_WRITABLE | 0x1000 | PTE_ACCESSED | PTE_DIRTY;
        let entry = AtomicU64::new(snapshot);
        let saturated = walk(&entry, snapshot, crate::ExecutionMode::Interleaved);

        assert!(apply_ad(&saturated, true));
        assert_eq!(entry.load(Ordering::Relaxed), snapshot);
    }

    #[test]
    fn interleaved_cold_snapshot_sets_accessed_and_dirty() {
        let snapshot = PTE_PRESENT | PTE_WRITABLE | 0x1000;
        let entry = AtomicU64::new(snapshot);
        let cold = walk(&entry, snapshot, crate::ExecutionMode::Interleaved);

        assert!(apply_ad(&cold, true));
        assert_eq!(
            entry.load(Ordering::Relaxed),
            snapshot | PTE_ACCESSED | PTE_DIRTY
        );
    }

    #[test]
    fn parallel_saturated_ad_snapshot_rejects_peer_pte_remap() {
        use std::sync::Barrier;

        let original = PTE_PRESENT | PTE_WRITABLE | 0x1000 | PTE_ACCESSED | PTE_DIRTY;
        let peer_remap = PTE_PRESENT | PTE_WRITABLE | 0x2000 | PTE_ACCESSED | PTE_DIRTY;
        let entry = AtomicU64::new(original);
        let stale = walk(&entry, original, crate::ExecutionMode::Parallel);
        let publish = Barrier::new(2);
        let published = Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                publish.wait();
                entry.store(peer_remap, Ordering::Release);
                published.wait();
            });
            publish.wait();
            published.wait();
        });

        assert!(!apply_ad(&stale, true));
        assert_eq!(entry.load(Ordering::Acquire), peer_remap);
    }

    /// Same-mode A/D-helper comparison for saturated snapshots and a cold A/D control. Run in
    /// release mode under the project's `nice = -5` wrapper; this is a focused decision aid.
    #[test]
    #[ignore = "focused M1c A/D helper microbenchmark"]
    fn m1c_interleaved_ad_helper_microbenchmark() {
        const ITERATIONS: u32 = 262_144;
        const REPETITIONS: usize = 9;

        fn batch(force_revalidation: bool, cold: bool) -> std::time::Duration {
            let snapshot = PTE_PRESENT | PTE_WRITABLE | 0x1000;
            let preset_snapshot = snapshot | PTE_ACCESSED | PTE_DIRTY;
            let entries: [AtomicU64; 4] = std::array::from_fn(|_| AtomicU64::new(preset_snapshot));
            let mut walk = walk(
                &entries[0],
                if cold { snapshot } else { preset_snapshot },
                crate::ExecutionMode::Interleaved,
            );
            walk.entries = std::array::from_fn(|index| entries[index].as_ptr());
            walk.values = [if cold { snapshot } else { preset_snapshot }; 4];
            walk.count = 4;
            walk.test_force_ad_revalidation = force_revalidation;

            for _ in 0..128 {
                if cold {
                    for entry in &entries {
                        entry.store(snapshot, Ordering::Relaxed);
                    }
                }
                let applied = apply_ad(std::hint::black_box(&walk), true);
                assert!(std::hint::black_box(applied));
            }
            let started = std::time::Instant::now();
            for _ in 0..ITERATIONS {
                if cold {
                    for entry in &entries {
                        entry.store(snapshot, Ordering::Relaxed);
                    }
                }
                let applied = apply_ad(std::hint::black_box(&walk), true);
                assert!(std::hint::black_box(applied));
            }
            started.elapsed()
        }

        fn measure(
            cold: bool,
        ) -> (
            [std::time::Duration; REPETITIONS],
            [std::time::Duration; REPETITIONS],
        ) {
            let mut previous = [std::time::Duration::ZERO; REPETITIONS];
            let mut candidate = [std::time::Duration::ZERO; REPETITIONS];
            for repetition in 0..REPETITIONS {
                if repetition % 2 == 0 {
                    previous[repetition] = batch(true, cold);
                    candidate[repetition] = batch(false, cold);
                } else {
                    candidate[repetition] = batch(false, cold);
                    previous[repetition] = batch(true, cold);
                }
            }
            previous.sort_unstable();
            candidate.sort_unstable();
            (previous, candidate)
        }

        let (preset_previous, preset_candidate) = measure(false);
        let (cold_previous, cold_candidate) = measure(true);
        let ns = |sample: std::time::Duration| {
            sample.as_secs_f64() * 1_000_000_000.0 / f64::from(ITERATIONS)
        };
        eprintln!(
            "M1c Interleaved apply_ad median ns/walk: preset candidate2={:.3} ({} ns/{ITERATIONS}) candidate4={:.3} ({} ns/{ITERATIONS}), cold candidate2={:.3} ({} ns/{ITERATIONS}) candidate4={:.3} ({} ns/{ITERATIONS}) ({ITERATIONS} walks x {REPETITIONS} repetitions)",
            ns(preset_previous[REPETITIONS / 2]),
            preset_previous[REPETITIONS / 2].as_nanos(),
            ns(preset_candidate[REPETITIONS / 2]),
            preset_candidate[REPETITIONS / 2].as_nanos(),
            ns(cold_previous[REPETITIONS / 2]),
            cold_previous[REPETITIONS / 2].as_nanos(),
            ns(cold_candidate[REPETITIONS / 2]),
            cold_candidate[REPETITIONS / 2].as_nanos(),
        );
        eprintln!(
            "M1c Interleaved apply_ad ranges ns/walk: preset {:.3}..{:.3} / {:.3}..{:.3}, cold {:.3}..{:.3} / {:.3}..{:.3}",
            ns(preset_previous[0]),
            ns(preset_previous[REPETITIONS - 1]),
            ns(preset_candidate[0]),
            ns(preset_candidate[REPETITIONS - 1]),
            ns(cold_previous[0]),
            ns(cold_previous[REPETITIONS - 1]),
            ns(cold_candidate[0]),
            ns(cold_candidate[REPETITIONS - 1]),
        );
    }

    #[test]
    fn weak_cas_retry_limit_abandons_the_update() {
        let snapshot = PTE_PRESENT | PTE_WRITABLE | 0x1000;
        let mut attempts = 0;

        let updated = super::apply_ad_entry_with(
            snapshot,
            PTE_ACCESSED | PTE_DIRTY,
            || snapshot,
            |current, _| {
                attempts += 1;
                Err(current)
            },
        );

        assert!(!updated);
        assert_eq!(attempts, crate::page_walk::TABLE_REPLACE_RETRY_LIMIT + 1);
    }
}

#[cfg(test)]
mod rep_helper_tests {
    use super::{
        CodeMode, MemoryOrder, RepExecutionEvent, RunEnv, TurboCtx, TurboEngine,
        capture_rep_execution_trace, rep_run, test_arena,
    };
    use crate::{
        ExecutionMode, GuestPhysicalAddress, GuestPhysicalRange, MachineMemoryMap,
        MemoryRegionKind, MemoryRegionSpec, PhysicalMemory, RamLimits,
    };
    use od_isa::LongModeState;
    use od_isa::memory::{AccessContext, AccessOrigin, InstructionMode, PrivilegeLevel};

    const SOURCE: u64 = 0x10_0000;
    const DESTINATION: u64 = 0x10_3000;
    const PAGE_TABLES: [(u64, u64); 3] = [(0x1000, 0x2007), (0x2000, 0x3007), (0x3000, 0x4007)];

    fn memory_and_paging() -> (PhysicalMemory, crate::page_walk::Long64ProbeConfig) {
        let range = GuestPhysicalRange::new(GuestPhysicalAddress::new(0), 0x1_0000).unwrap();
        let map = MachineMemoryMap::new(
            36,
            vec![MemoryRegionSpec::new(range, MemoryRegionKind::Ram)],
        )
        .unwrap();
        let mut memory = PhysicalMemory::new(&map, RamLimits::new(0x1_0000)).unwrap();
        memory.set_execution_mode(ExecutionMode::Parallel);
        for (address, value) in PAGE_TABLES
            .into_iter()
            .chain((0..6).map(|index| (0x4800 + index * 8, 0x5000 + index * 0x1000 + 7)))
        {
            memory
                .store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                .unwrap();
        }
        let paging = crate::page_walk::Long64ProbeConfig::new(
            0x8000_0033,
            0x1000,
            1 << 5,
            (1 << 8) | (1 << 10) | (1 << 11),
        )
        .unwrap();
        (memory, paging)
    }

    fn run_rep(
        memory: &PhysicalMemory,
        paging: crate::page_walk::Long64ProbeConfig,
        size: u64,
        movs: bool,
        count: u64,
        rsi: u64,
        rdi: u64,
        rax: u64,
    ) -> Option<(u64, LongModeState)> {
        let arena = test_arena()?;
        let mut engine = TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena)?;
        Some(run_rep_on(
            &mut engine,
            memory,
            paging,
            Rep {
                size,
                movs,
                count,
                rsi,
                rdi,
                rax,
            },
            None,
        ))
    }

    /// One REP string instruction for [`run_rep_on`]: element size, MOVS (else STOS), RCX, RSI,
    /// RDI, RAX.
    #[derive(Clone, Copy, Debug)]
    struct Rep {
        size: u64,
        movs: bool,
        count: u64,
        rsi: u64,
        rdi: u64,
        rax: u64,
    }

    /// `rep_run` of `rep` on `engine` over `memory`, with the stop byte `native_stop`: its status and
    /// the state after it.
    fn run_rep_on(
        engine: &mut TurboEngine,
        memory: &PhysicalMemory,
        paging: crate::page_walk::Long64ProbeConfig,
        rep: Rep,
        native_stop: Option<&std::sync::atomic::AtomicU8>,
    ) -> (u64, LongModeState) {
        let Rep {
            size,
            movs,
            count,
            rsi,
            rdi,
            rax,
        } = rep;
        let mut env = RunEnv {
            ram: memory,
            paging,
            context: AccessContext {
                mode: InstructionMode::Long64,
                privilege: PrivilegeLevel::Ring0,
                origin: AccessOrigin::Explicit,
            },
            engine: &mut *engine,
            rdtsc: None,
            parallel_rdtsc: None,
            fast: None,
            irq: None,
            executed_at_start: 0,
            quantum_base: std::ptr::null_mut(),
            instruction_budget: std::ptr::null_mut(),
            cpl: 0,
            mode: CodeMode::Supervisor,
            tick: None,
            tsc_next: None,
            fp: None,
            fp_sse_declared: false,
            mmio: None,
            port: None,
            cr8: None,
            native_stop,
            kick_peer: None,
            privileged: None,
        };
        // `rep_run` reads only `env`; the rest of this C-layout context is unused by the helper.
        // SAFETY: all-zero is valid for its integer and nullable raw-pointer fields.
        let mut ctx: TurboCtx = unsafe { std::mem::zeroed() };
        ctx.env = (&mut env as *mut RunEnv<'_>).cast();
        let mut state = LongModeState::default();
        state.gpr[od_isa::Register::Rcx as usize] = count;
        state.gpr[od_isa::Register::Rsi as usize] = rsi;
        state.gpr[od_isa::Register::Rdi as usize] = rdi;
        state.gpr[od_isa::Register::Rax as usize] = rax;
        state.rip = 0x1234;
        let params = size | if movs { 0x10 } else { 0 };
        // SAFETY: the context points at a live RunEnv and both state and engine outlive the call.
        let status = unsafe { rep_run(&mut ctx, &mut state, params, 2, 0x1234, 0) };
        (status, state)
    }

    #[test]
    fn interleaved_rep_refuses_a_destination_alias_of_its_page_table() {
        let Some(arena) = test_arena() else {
            return;
        };
        drop(arena);
        let (mut memory, paging) = memory_and_paging();
        memory.set_execution_mode(ExecutionMode::Interleaved);
        // The destination's PTE maps it onto the physical frame holding the walk's leaf table.
        memory
            .store_u64(
                GuestPhysicalAddress::new(0x4800 + 3 * 8),
                0x4000 | 0x7,
                |_| {},
            )
            .unwrap();
        let mut page_table_before = vec![0; 0x1000];
        memory
            .load_bytes(GuestPhysicalAddress::new(0x4000), &mut page_table_before)
            .unwrap();

        let (status, state) =
            run_rep(&memory, paging, 1, true, 1, SOURCE, DESTINATION, 0).expect("test arena");

        assert_eq!(
            status, 1,
            "REP must refuse a destination that aliases its walker table"
        );
        assert_eq!(state.gpr[od_isa::Register::Rcx as usize], 1);
        assert_eq!(state.gpr[od_isa::Register::Rsi as usize], SOURCE);
        assert_eq!(state.gpr[od_isa::Register::Rdi as usize], DESTINATION);
        assert_eq!(state.rip, 0x1234, "the refused REP does not retire");
        let mut page_table_after = vec![0; 0x1000];
        memory
            .load_bytes(GuestPhysicalAddress::new(0x4000), &mut page_table_after)
            .unwrap();
        assert_eq!(page_table_after, page_table_before);
    }

    #[test]
    fn tso_rep_movsd_keeps_outer_fences_around_atomic_elements() {
        let Some(arena) = test_arena() else {
            return;
        };
        let (memory, paging) = memory_and_paging();
        let source = SOURCE + 0x1000;
        let destination = SOURCE + 0x2000;
        let code = SOURCE + 0x5000;
        let source_bytes = (0..12u8).collect::<Vec<_>>();
        memory
            .store_bytes(GuestPhysicalAddress::new(0x6000), &source_bytes, |_| {})
            .unwrap();
        memory
            .store_bytes(GuestPhysicalAddress::new(0x7000), &[0; 12], |_| {})
            .unwrap();
        // Virtual page 5 in the 1 MiB test window maps to physical page 10.
        memory
            .store_bytes(
                GuestPhysicalAddress::new(0xa000),
                &[0xf3, 0xa5, 0xf4],
                |_| {},
            )
            .unwrap();
        for address in [0x6000, 0x7000] {
            assert!(
                !memory.code_watch_any(GuestPhysicalAddress::new(address)),
                "REP data page {address:#x} must be unwatched RAM"
            );
        }

        let mut engine =
            TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).expect("test arena");
        let mut env = RunEnv {
            ram: &memory,
            paging,
            context: AccessContext {
                mode: InstructionMode::Long64,
                privilege: PrivilegeLevel::Ring0,
                origin: AccessOrigin::Explicit,
            },
            engine: &mut *engine,
            rdtsc: None,
            parallel_rdtsc: None,
            fast: None,
            irq: None,
            executed_at_start: 0,
            quantum_base: std::ptr::null_mut(),
            instruction_budget: std::ptr::null_mut(),
            cpl: 0,
            mode: CodeMode::Supervisor,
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
        };
        let mut state = LongModeState::default();
        state.cr0 = Some(paging.cr0());
        state.cr3 = Some(paging.cr3());
        state.cr4 = Some(paging.cr4());
        state.rip = code;
        state.gpr[od_isa::Register::Rcx as usize] = 3;
        state.gpr[od_isa::Register::Rsi as usize] = source;
        state.gpr[od_isa::Register::Rdi as usize] = destination;
        state.rflags &= !(1 << 10); // CLD: forward MOVSD.
        state.sti_shadow = Some(od_isa::StiShadow::Clear);
        let mut defined = u64::MAX;

        let (outcome, events) = capture_rep_execution_trace(|| {
            engine.run(&mut env, &mut state, &mut defined, 1, false)
        });

        assert_eq!(
            outcome.retired, 1,
            "REP MOVSD retired as one instruction; outcome={outcome:?}, rep_calls={}",
            engine.stats.rep_calls
        );
        assert_eq!(engine.stats.rep_calls, 1, "REP took the TurboEngine helper");
        assert_eq!(state.gpr[od_isa::Register::Rcx as usize], 0);
        assert_eq!(state.gpr[od_isa::Register::Rsi as usize], source + 12);
        assert_eq!(state.gpr[od_isa::Register::Rdi as usize], destination + 12);
        let mut copied = [0; 12];
        memory
            .load_bytes(GuestPhysicalAddress::new(0x7000), &mut copied)
            .unwrap();
        assert_eq!(copied.as_slice(), source_bytes.as_slice());

        assert_eq!(
            events,
            [
                RepExecutionEvent::BeforeFence,
                RepExecutionEvent::ElementRead,
                RepExecutionEvent::ElementWrite,
                RepExecutionEvent::ElementRead,
                RepExecutionEvent::ElementWrite,
                RepExecutionEvent::ElementRead,
                RepExecutionEvent::ElementWrite,
                RepExecutionEvent::AfterFence,
            ],
            "TSO REP MOVSD must place its outer fences around all scalar element accesses"
        );
    }

    #[test]
    fn tso_movs_preserves_forward_overlap_at_each_element_width() {
        let Some(arena) = test_arena() else {
            return;
        };
        drop(arena);
        for size in [1u64, 2, 4, 8] {
            let (memory, paging) = memory_and_paging();
            let source = SOURCE;
            let overlap = if size == 1 { 1 } else { size / 2 };
            let destination = source + overlap;
            let physical = 0x5000;
            let mut initial = (0..96).map(|byte| byte as u8).collect::<Vec<_>>();
            memory
                .store_bytes(GuestPhysicalAddress::new(physical), &initial, |_| {})
                .unwrap();
            let source_offset = (source & 0xfff) as usize;
            let destination_offset = (destination & 0xfff) as usize;
            for index in 0..4usize {
                let from = source_offset + index * size as usize;
                let to = destination_offset + index * size as usize;
                let element = initial[from..from + size as usize].to_vec();
                initial[to..to + size as usize].copy_from_slice(&element);
            }

            let (status, state) = run_rep(&memory, paging, size, true, 4, source, destination, 0)
                .expect("test arena");
            assert_eq!(status, 0, "MOVS width={size}");
            assert_eq!(state.gpr[od_isa::Register::Rsi as usize], source + 4 * size);
            assert_eq!(
                state.gpr[od_isa::Register::Rdi as usize],
                destination + 4 * size
            );
            let mut actual = vec![0; initial.len()];
            memory
                .load_bytes(GuestPhysicalAddress::new(physical), &mut actual)
                .unwrap();
            assert_eq!(actual, initial, "MOVS width={size}");
        }
    }

    #[test]
    fn tso_movsq_work_limit_commits_only_the_element_prefix() {
        let Some(arena) = test_arena() else {
            return;
        };
        drop(arena);
        let (memory, paging) = memory_and_paging();
        let count = od_isa::execute::REP_ITERATION_WORK_LIMIT + 1;
        let mut source = vec![0; (count * 8) as usize];
        for (index, byte) in source.iter_mut().enumerate() {
            *byte = (index as u8).wrapping_mul(37).wrapping_add(11);
        }
        memory
            .store_bytes(GuestPhysicalAddress::new(0x5000), &source, |_| {})
            .unwrap();
        let destination = vec![0xa5; source.len()];
        memory
            .store_bytes(GuestPhysicalAddress::new(0x8000), &destination, |_| {})
            .unwrap();

        let (status, state) =
            run_rep(&memory, paging, 8, true, count, SOURCE, DESTINATION, 0).expect("test arena");
        let completed_bytes = (od_isa::execute::REP_ITERATION_WORK_LIMIT * 8) as usize;
        assert_eq!(status, 2);
        assert_eq!(state.gpr[od_isa::Register::Rcx as usize], 1);
        assert_eq!(
            state.gpr[od_isa::Register::Rsi as usize],
            SOURCE + completed_bytes as u64
        );
        assert_eq!(
            state.gpr[od_isa::Register::Rdi as usize],
            DESTINATION + completed_bytes as u64
        );
        assert_eq!(state.rip, 0x1234, "a partial helper does not retire REP");
        let mut actual = vec![0; destination.len()];
        memory
            .load_bytes(GuestPhysicalAddress::new(0x8000), &mut actual)
            .unwrap();
        assert_eq!(&actual[..completed_bytes], &source[..completed_bytes]);
        assert_eq!(&actual[completed_bytes..], &destination[completed_bytes..]);
    }

    #[test]
    fn tso_stosq_elements_are_atomic_between_helper_threads() {
        if test_arena().is_none() {
            return;
        }
        let (memory, paging) = memory_and_paging();
        let memory = std::sync::Arc::new(memory);
        let address = GuestPhysicalAddress::new(0x8000);
        let values = [0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210];
        memory.store_u64(address, 0, |_| {}).unwrap();
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader_memory = std::sync::Arc::clone(&memory);
        let reader_done = std::sync::Arc::clone(&done);
        let reader = std::thread::spawn(move || {
            while !reader_done.load(std::sync::atomic::Ordering::Acquire) {
                let observed = reader_memory.load_u64(address).unwrap();
                assert!(
                    observed == 0 || values.contains(&observed),
                    "torn qword {observed:#x}"
                );
            }
        });
        let writers: Vec<_> = values
            .into_iter()
            .map(|value| {
                let memory = std::sync::Arc::clone(&memory);
                std::thread::spawn(move || {
                    for _ in 0..32 {
                        let Some((status, _)) =
                            run_rep(&memory, paging, 8, false, 1, 0, DESTINATION, value)
                        else {
                            panic!("test arena disappeared while running STOSQ");
                        };
                        assert_eq!(status, 0);
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        done.store(true, std::sync::atomic::Ordering::Release);
        reader.join().unwrap();
    }
    // ---- the fast elements of the TSO engine (`rep_fast_copy`, `rep_fast_fill`) ----------------

    /// The physical frame of the first of the six linear pages at `SOURCE` (each page `i` maps
    /// frame `DATA_FRAMES + i`).
    const DATA_FRAMES: u64 = 0x5000;
    const DATA_BYTES: usize = 0x6000;

    /// [`memory_and_paging`] with the six data pages filled from `seed`.
    fn data_memory(seed: u64) -> (PhysicalMemory, crate::page_walk::Long64ProbeConfig) {
        let (memory, paging) = memory_and_paging();
        let mut value = seed | 1;
        let bytes: Vec<u8> = (0..DATA_BYTES)
            .map(|_| {
                value ^= value << 13;
                value ^= value >> 7;
                value ^= value << 17;
                value as u8
            })
            .collect();
        memory
            .store_bytes(GuestPhysicalAddress::new(DATA_FRAMES), &bytes, |_| {})
            .unwrap();
        (memory, paging)
    }

    fn data_bytes(memory: &PhysicalMemory) -> Vec<u8> {
        let mut bytes = vec![0; DATA_BYTES];
        memory
            .load_bytes(GuestPhysicalAddress::new(DATA_FRAMES), &mut bytes)
            .unwrap();
        bytes
    }

    fn data_generations(memory: &PhysicalMemory) -> Vec<u64> {
        (0..6)
            .map(|page| {
                memory
                    .code_page_generation(GuestPhysicalAddress::new(DATA_FRAMES + page * 0x1000))
                    .unwrap()
            })
            .collect()
    }

    fn fast_chunks() -> u64 {
        super::REP_FAST_CHUNKS.with(std::cell::Cell::get)
    }

    /// Every REP MOVS and STOS of the TSO engine ends as the scalar elements end it (the path a
    /// traced run takes): status, registers and every byte of the data pages, for every element
    /// width, aligned and unaligned elements, sources aligned and not aligned like the
    /// destination, overlaps from below and from above, page crossings, several chunks and the
    /// tails before and after the 8-byte words. The fast path runs where its rules let it.
    #[test]
    fn fast_rep_elements_match_the_scalar_elements() {
        let Some(arena) = test_arena() else {
            return;
        };
        let mut engine =
            TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).expect("test arena");
        let mut cases = Vec::new();
        for size in [1u64, 2, 4, 8] {
            let elements = |bytes: u64| bytes.div_ceil(size);
            for movs in [true, false] {
                // (RSI, RDI, bytes): small; whole pages; three pages with tails; source not
                // aligned like the destination; elements aligned only to their size; unaligned
                // elements; a destination below the source (front to back is the order) by a few
                // bytes and by words; one above it (the scalar path); the same range; a crossing
                // element; nothing. (At most `REP_ITERATION_WORK_LIMIT` elements per call: the
                // longer ones end partial, status 2, in both runs.)
                for (rsi, rdi, bytes) in [
                    (SOURCE + 0x10, DESTINATION + 0x40, 37 * size),
                    (SOURCE, DESTINATION, 0x2000),
                    (SOURCE + 0x8, DESTINATION + 0x18, 0x2a00),
                    (SOURCE + 0x3, DESTINATION + 0x5, 5000),
                    (SOURCE + 0xe03, DESTINATION + 0xd05, 1000),
                    (SOURCE + size, DESTINATION + 3 * size, 0x1100),
                    (SOURCE + 1, DESTINATION + 2, 300),
                    (SOURCE + 0x1013, SOURCE + 0x1010, 600),
                    (SOURCE + 0x1018, SOURCE + 0x1000, 0x1400),
                    (SOURCE + 0x1001, SOURCE + 0x1000, 0x900),
                    (SOURCE + 0x1000, SOURCE + 0x1003, 600),
                    (SOURCE + 0x1000, SOURCE + 0x1000 + 2 * size, 0x800),
                    (SOURCE + 0x1000, SOURCE + 0x1000, 0x800),
                    (SOURCE + 0xffd, DESTINATION + 0xffd, 3 * size),
                    (SOURCE + 6, DESTINATION + 2, 3),
                    (SOURCE, DESTINATION, 0),
                ] {
                    cases.push(Rep {
                        size,
                        movs,
                        count: elements(bytes),
                        rsi,
                        rdi,
                        rax: 0x1122_3344_5566_7788,
                    });
                }
            }
        }
        let mut fast_cases = 0;
        for (index, rep) in cases.into_iter().enumerate() {
            let (scalar_memory, paging) = data_memory(index as u64);
            engine.reset(&scalar_memory);
            let ((scalar_status, scalar_state), events) = capture_rep_execution_trace(|| {
                run_rep_on(&mut engine, &scalar_memory, paging, rep, None)
            });
            let (fast_memory, _) = data_memory(index as u64);
            engine.reset(&fast_memory);
            let chunks = fast_chunks();
            let (fast_status, fast_state) =
                run_rep_on(&mut engine, &fast_memory, paging, rep, None);
            let case = format!("{rep:x?}: status {scalar_status}");
            assert_eq!(fast_status, scalar_status, "{case}");
            assert_eq!(fast_state.gpr, scalar_state.gpr, "{case}");
            assert_eq!(fast_state.rip, scalar_state.rip, "{case}");
            assert!(
                data_bytes(&fast_memory) == data_bytes(&scalar_memory),
                "{case}: the data differ"
            );
            if scalar_status == 0 && rep.count > 0 {
                assert!(
                    events.contains(&RepExecutionEvent::ElementWrite),
                    "{case}: the traced run took the scalar elements"
                );
            }
            if fast_chunks() > chunks {
                fast_cases += 1;
            }
            // Aligned elements with a destination not above an overlapping source take the fast
            // path.
            let aligned = (rep.rsi | rep.rdi) % rep.size == 0;
            let above = rep.movs && rep.rdi > rep.rsi && rep.rdi < rep.rsi + rep.count * rep.size;
            if fast_status == 0
                && rep.count > 0
                && (aligned || !rep.movs && rep.rdi % rep.size == 0)
                && !above
            {
                assert!(fast_chunks() > chunks, "{case}: no fast chunk");
            }
        }
        assert!(fast_cases > 60, "{fast_cases} cases took the fast path");
    }

    /// The fast elements raise the generation of every destination page once per chunk, after
    /// the data (the scalar elements raise it once per element): the fetch caches of the other
    /// vCPUs see the write. Nothing is raised in a page the instruction does not write.
    #[test]
    fn fast_rep_raises_each_destination_page_generation_once_per_chunk() {
        let Some(arena) = test_arena() else {
            return;
        };
        let mut engine =
            TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).expect("test arena");
        // STOSQ from the middle of linear page 3 to the middle of page 5: chunks in pages 3, 4, 5.
        // MOVSQ from page 0 into pages 1 and 2 with the source crossing too: one chunk in page 1,
        // two in page 2. (At most `REP_ITERATION_WORK_LIMIT` elements per call.)
        for (rep, expected) in [
            (
                Rep {
                    size: 8,
                    movs: false,
                    count: 0x2000 / 8,
                    rsi: 0,
                    rdi: DESTINATION + 0x800,
                    rax: 0x5a,
                },
                [0, 0, 0, 1, 1, 1],
            ),
            (
                Rep {
                    size: 8,
                    movs: true,
                    count: 0x1000 / 8,
                    rsi: SOURCE + 0x400,
                    rdi: SOURCE + 0x1800,
                    rax: 0,
                },
                [0, 1, 2, 0, 0, 0],
            ),
        ] {
            let (memory, paging) = data_memory(5);
            engine.reset(&memory);
            let before = data_generations(&memory);
            let (status, _) = run_rep_on(&mut engine, &memory, paging, rep, None);
            assert_eq!(status, 0, "{rep:x?}");
            let raised: Vec<u64> = data_generations(&memory)
                .iter()
                .zip(&before)
                .map(|(after, before)| after - before)
                .collect();
            assert_eq!(raised, expected, "{rep:x?}");
            // The same instruction through the scalar elements: once per element.
            let (memory, _) = data_memory(5);
            engine.reset(&memory);
            let before = data_generations(&memory);
            let ((status, _), _) =
                capture_rep_execution_trace(|| run_rep_on(&mut engine, &memory, paging, rep, None));
            assert_eq!(status, 0, "{rep:x?}");
            let elements: u64 = data_generations(&memory)
                .iter()
                .zip(&before)
                .map(|(after, before)| after - before)
                .sum();
            assert_eq!(elements, rep.count, "{rep:x?}");
        }
    }

    /// A kick between two chunks of the fast elements: the chunks before it are committed whole
    /// (memory and registers), nothing after it is written, the instruction does not retire.
    #[test]
    fn a_kick_between_fast_chunks_commits_the_chunks_before_it() {
        let Some(arena) = test_arena() else {
            return;
        };
        let mut engine =
            TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).expect("test arena");
        // (At most `REP_ITERATION_WORK_LIMIT` elements per call.)
        for rep in [
            Rep {
                size: 8,
                movs: true,
                count: 0x2000 / 8,
                rsi: SOURCE,
                rdi: DESTINATION,
                rax: 0,
            },
            Rep {
                size: 2,
                movs: false,
                count: 0x800 / 2,
                rsi: 0,
                rdi: DESTINATION + 0xc00,
                rax: 0xbeef,
            },
        ] {
            assert!(rep.count <= od_isa::execute::REP_ITERATION_WORK_LIMIT);
            let (memory, paging) = data_memory(9);
            engine.reset(&memory);
            let before = data_bytes(&memory);
            let stop = std::sync::atomic::AtomicU8::new(0);
            super::REP_STOP_AFTER_CHUNK.with(|hook| hook.set(&stop));
            let chunks = fast_chunks();
            let (status, state) = run_rep_on(&mut engine, &memory, paging, rep, Some(&stop));
            assert_eq!(status, 2, "{rep:x?}");
            assert_eq!(fast_chunks() - chunks, 1, "{rep:x?}");
            // The first chunk ends at the end of the destination's page (the source does not
            // cross a page before it).
            let first = 0x1000 - (rep.rdi & 0xfff);
            assert_eq!(
                state.gpr[od_isa::Register::Rcx as usize],
                rep.count - first / rep.size,
                "{rep:x?}"
            );
            assert_eq!(
                state.gpr[od_isa::Register::Rdi as usize],
                rep.rdi + first,
                "{rep:x?}"
            );
            if rep.movs {
                assert_eq!(
                    state.gpr[od_isa::Register::Rsi as usize],
                    rep.rsi + first,
                    "{rep:x?}"
                );
            }
            assert_eq!(state.rip, 0x1234, "{rep:x?}: a partial REP does not retire");
            let after = data_bytes(&memory);
            // The data pages from linear page 0; the destination in page 3.
            let start = (rep.rdi - SOURCE) as usize;
            let end = start + first as usize;
            let expected: Vec<u8> = if rep.movs {
                let from = (rep.rsi - SOURCE) as usize;
                before[from..from + first as usize].to_vec()
            } else {
                0xbeefu16.to_le_bytes().repeat(first as usize / 2)
            };
            assert_eq!(&after[start..end], expected.as_slice(), "{rep:x?}");
            assert_eq!(&after[end..], &before[end..], "{rep:x?}");
            assert_eq!(&after[..start], &before[..start], "{rep:x?}");
        }
    }

    /// The fast elements never write a page another engine watches as code, nor a table frame of
    /// the instruction's walks: the helper refuses the instruction before any element (the general
    /// step runs it).
    #[test]
    fn fast_rep_refuses_a_watched_code_page_and_a_table_frame() {
        let Some(arena) = test_arena() else {
            return;
        };
        let mut engine =
            TurboEngine::new_for_vcpu_order(0, MemoryOrder::Tso, arena).expect("test arena");
        let stos = Rep {
            size: 8,
            movs: false,
            count: 4,
            rsi: 0,
            rdi: DESTINATION,
            rax: u64::MAX,
        };
        let (memory, paging) = data_memory(11);
        engine.reset(&memory);
        memory.set_code_watch_for(1, GuestPhysicalAddress::new(0x8000), true);
        let before = data_bytes(&memory);
        let chunks = fast_chunks();
        let (status, state) = run_rep_on(&mut engine, &memory, paging, stos, None);
        assert_eq!(status, 1);
        assert_eq!(state.gpr[od_isa::Register::Rcx as usize], 4);
        assert_eq!(data_bytes(&memory), before);
        assert_eq!(fast_chunks(), chunks);

        let (memory, paging) = data_memory(11);
        engine.reset(&memory);
        // The destination's PTE maps it onto the frame of the walk's leaf table.
        memory
            .store_u64(GuestPhysicalAddress::new(0x4800 + 3 * 8), 0x4007, |_| {})
            .unwrap();
        let mut table = vec![0; 0x1000];
        memory
            .load_bytes(GuestPhysicalAddress::new(0x4000), &mut table)
            .unwrap();
        let (status, _) = run_rep_on(&mut engine, &memory, paging, stos, None);
        assert_eq!(status, 1);
        let mut after = vec![0; 0x1000];
        memory
            .load_bytes(GuestPhysicalAddress::new(0x4000), &mut after)
            .unwrap();
        assert_eq!(after, table);
        assert_eq!(fast_chunks(), chunks);
    }
}

#[cfg(all(test, target_arch = "aarch64", target_os = "macos"))]
mod leaf_retention_tests {
    use super::*;
    use crate::GuestPhysicalRange;
    use od_isa::memory::{AccessContext, AccessOrigin, PrivilegeLevel};

    fn fixture(mode: crate::ExecutionMode) -> (PhysicalMemory, Box<TurboEngine>) {
        let range = GuestPhysicalRange::new(GuestPhysicalAddress::new(0), 0x10000).unwrap();
        let map = crate::MachineMemoryMap::new(
            36,
            vec![crate::MemoryRegionSpec::new(
                range,
                crate::MemoryRegionKind::Ram,
            )],
        )
        .unwrap();
        let mut ram = PhysicalMemory::new(&map, crate::RamLimits::new(0x10000)).unwrap();
        ram.set_execution_mode(mode);
        let order = if mode == crate::ExecutionMode::Parallel {
            MemoryOrder::Tso
        } else {
            MemoryOrder::Relaxed
        };
        let engine = TurboEngine::new_for_vcpu_order(0, order, test_arena().unwrap()).unwrap();
        (ram, engine)
    }

    fn watch(engine: &mut TurboEngine, ram: &PhysicalMemory, frame: u64) -> (bool, u64, u64) {
        engine.watch_tables(
            ram,
            &[
                Some(GuestPhysicalAddress::new(frame << 12)),
                None,
                None,
                None,
            ],
        )
    }

    fn reference(engine: &mut TurboEngine, frame: u64, slot: usize) {
        engine.rtlb[slot] = TlbEntry {
            tag: slot as u64,
            leaf: frame,
            ..EMPTY_TLB
        };
        engine.rtlb_bitmap.include(slot);
        let entry = std::ptr::addr_of_mut!(engine.rtlb[slot]);
        engine.note_leaf_ref(frame, LeafRef::Tlb(entry));
    }

    #[test]
    fn tlb_bitmap_edges_word_boundaries_collision_and_refill() {
        let mut entries = vec![EMPTY_TLB; TLB_SIZE];
        let mut bitmap = TlbBitmap::EMPTY;
        assert_eq!(std::mem::size_of::<TlbBitmap>(), 64);
        for index in [0, 31, 32, 2047, 2048, TLB_SIZE - 1] {
            entries[index] = TlbEntry {
                tag: index as u64,
                ..EMPTY_TLB
            };
            bitmap.include(index);
        }
        assert_eq!(bitmap.words[0] & 3, 3);
        assert_ne!(bitmap.words[0] & (1u64 << 63), 0);
        assert_eq!(bitmap.words[1] & 1, 1);
        assert_ne!(bitmap.words[7] & (1u64 << 63), 0);
        entries[0] = EMPTY_TLB;
        entries[2048].tag += TLB_SIZE as u64;
        bitmap.include(2048);
        assert!(bitmap.contains(0) && bitmap.contains(2048));
        bitmap.clear(&mut entries);
        assert!(entries.iter().all(|e| e.tag == u64::MAX));
        assert_eq!(bitmap, TlbBitmap::EMPTY);
        entries[TLB_SIZE - 1] = TlbEntry {
            tag: 42,
            ..EMPTY_TLB
        };
        bitmap.include(TLB_SIZE - 1);
        bitmap.clear(&mut entries);
        assert_eq!(entries[TLB_SIZE - 1].tag, u64::MAX);
        assert_eq!(bitmap, TlbBitmap::EMPTY);
    }

    #[test]
    fn tlb_bitmap_full_word_flush_and_sparse_neighbour() {
        let mut entries = vec![EMPTY_TLB; TLB_SIZE];
        let mut bitmap = TlbBitmap::EMPTY;
        for block in 0..64 {
            let index = block * 32 + 31;
            entries[index] = TlbEntry {
                tag: index as u64,
                ..EMPTY_TLB
            };
            bitmap.include(index);
        }
        let last = TLB_SIZE - 1;
        entries[last] = TlbEntry {
            tag: last as u64,
            ..EMPTY_TLB
        };
        bitmap.include(last);
        assert_eq!(bitmap.words[0], u64::MAX);
        assert_eq!(bitmap.words[7], 1u64 << 63);
        bitmap.clear(&mut entries);
        assert!(entries.iter().all(|e| e.tag == u64::MAX));
        assert_eq!(bitmap, TlbBitmap::EMPTY);
    }

    #[test]
    fn tlb_bitmap_sparse_leaf_invalidation_and_full_flush() {
        let (ram, mut engine) = fixture(crate::ExecutionMode::Parallel);
        assert!(watch(&mut engine, &ram, 4).0);
        for index in [7, 2048, TLB_SIZE - 1] {
            reference(&mut engine, 4, index);
        }
        engine.table_written(&ram, 4, 0, 8);
        for index in [7, 2048, TLB_SIZE - 1] {
            assert_eq!(engine.rtlb[index].tag, u64::MAX);
            assert!(engine.rtlb_bitmap.contains(index));
        }
        reference(&mut engine, 4, 31);
        engine.flush_translations(&ram);
        assert!(engine.rtlb.iter().all(|e| e.tag == u64::MAX));
        assert_eq!(engine.rtlb_bitmap, TlbBitmap::EMPTY);
        assert!(!ram.code_watch_any(GuestPhysicalAddress::new(4 << 12)));
    }

    #[test]
    fn tlb_bitmap_follows_slot_swaps_and_write_flush() {
        let (ram, mut engine) = fixture(crate::ExecutionMode::Parallel);
        let state = LongModeState::default();
        let paging = |n: u64| {
            Long64ProbeConfig::new(
                0x8000_0033,
                (n + 1) << 12,
                1 << 5,
                (1 << 8) | (1 << 10) | (1 << 11),
            )
            .unwrap()
        };
        for n in 0..4 {
            engine.check_paging(&state, &paging(n), CodeMode::Supervisor);
            let index = 10 + n as usize * 2048;
            engine.rtlb_bitmap.include(index);
            engine.wtlb_bitmap.include(index);
            engine.rtlb[index] = TlbEntry {
                tag: index as u64,
                ..EMPTY_TLB
            };
            engine.wtlb[index] = TlbEntry {
                tag: index as u64,
                ..EMPTY_TLB
            };
        }
        assert!(engine.rtlb_bitmap.contains(6154));
        for slot in &engine.slots {
            assert_ne!(slot.rtlb_bitmap, TlbBitmap::EMPTY);
            assert_eq!(slot.wtlb_bitmap, slot.rtlb_bitmap);
        }
        engine.flush_write_tlb(WtlbFlush::Code);
        assert_eq!(engine.wtlb_bitmap, TlbBitmap::EMPTY);
        assert!(
            engine
                .slots
                .iter()
                .all(|slot| slot.wtlb_bitmap == TlbBitmap::EMPTY
                    && slot.wtlb.iter().all(|e| e.tag == u64::MAX))
        );
        assert_eq!(engine.rtlb[6154].tag, 6154);
        assert!(
            engine
                .slots
                .iter()
                .all(|slot| slot.rtlb.iter().filter(|e| e.tag != u64::MAX).count() == 1)
        );
        engine.check_paging(&state, &paging(4), CodeMode::Supervisor);
        engine.flush_translations(&ram);
        assert_eq!(engine.rtlb_bitmap, TlbBitmap::EMPTY);
        assert!(
            engine
                .slots
                .iter()
                .all(|slot| slot.rtlb_bitmap == TlbBitmap::EMPTY
                    && slot.rtlb.iter().all(|e| e.tag == u64::MAX))
        );
    }

    #[test]
    fn enlarged_tlb_collision_preserves_new_write_mapping_during_eviction() {
        let page = 7u64;
        let old_collision = page + 4096;
        let new_collision = page + 16384;
        let index = |p: u64| (p as usize) & (TLB_SIZE - 1);
        assert_ne!(index(page), index(old_collision));
        assert_eq!(index(page), index(new_collision));
        let mut entries = vec![EMPTY_TLB; TLB_SIZE];
        entries[index(page)] = TlbEntry {
            tag: page,
            frame: 11,
            ..EMPTY_TLB
        };
        entries[index(old_collision)] = TlbEntry {
            tag: old_collision,
            frame: 11,
            ..EMPTY_TLB
        };
        let mut pages = WritePages::default();
        pages.note(page);
        pages.note(old_collision);
        // A colliding page replaces the first mapping before frame 11 is invalidated.
        entries[index(new_collision)] = TlbEntry {
            tag: new_collision,
            frame: 12,
            ..EMPTY_TLB
        };
        let mut bitmap = TlbBitmap::EMPTY;
        bitmap.include(index(page));
        bitmap.include(index(old_collision));
        evict_write_frame(&mut entries, &bitmap, 11, &pages);
        assert_eq!(entries[index(new_collision)].tag, new_collision);
        assert_eq!(entries[index(old_collision)].tag, u64::MAX);
    }

    #[test]
    fn enlarged_tlb_leaf_invalidation_skips_replaced_collision() {
        let (ram, mut engine) = fixture(crate::ExecutionMode::Parallel);
        assert!(watch(&mut engine, &ram, 4).0);
        assert!(watch(&mut engine, &ram, 5).0);
        let page = 7usize;
        let old_collision = page + 4096;
        let new_collision = page + 16384;
        let index = |p: usize| p & (TLB_SIZE - 1);
        assert_ne!(index(page), index(old_collision));
        assert_eq!(index(page), index(new_collision));
        reference(&mut engine, 4, index(page));
        engine.rtlb[index(page)].tag = page as u64;
        reference(&mut engine, 4, index(old_collision));
        engine.rtlb[index(old_collision)].tag = old_collision as u64;
        // The old frame's reverse list still has this slot after its replacement.
        reference(&mut engine, 5, index(new_collision));
        engine.rtlb[index(new_collision)].tag = new_collision as u64;
        engine.table_written(&ram, 4, 0, 8);
        assert_eq!(engine.rtlb[index(old_collision)].tag, u64::MAX);
        assert_eq!(engine.rtlb[index(new_collision)].tag, new_collision as u64);
        engine.table_written(&ram, 5, 0, 8);
        assert_eq!(engine.rtlb[index(new_collision)].tag, u64::MAX);
    }

    #[test]
    fn retained_leaf_invalidates_refs_and_releases_on_second_write() {
        let (ram, mut engine) = fixture(crate::ExecutionMode::Parallel);
        let (new, _, first_sequence) = watch(&mut engine, &ram, 4);
        assert!(new);
        reference(&mut engine, 4, 0);
        engine.table_written(&ram, 4, 0, 8);
        assert_eq!(engine.rtlb[0].tag, u64::MAX);
        assert_eq!(engine.retained_leaf_watch, Some(4));
        assert!(ram.code_watch_any(GuestPhysicalAddress::new(0x4000)));
        assert_eq!(watch(&mut engine, &ram, 4), (false, 4, 0));
        engine.table_written(&ram, 4, 0, 8);
        assert_eq!(engine.retained_leaf_watch, None);
        assert!(!ram.code_watch_any(GuestPhysicalAddress::new(0x4000)));
        assert!(!engine.pt_frames.contains_key(&4));
        let (new, _, next_sequence) = watch(&mut engine, &ram, 4);
        assert!(new && next_sequence > first_sequence);
    }

    #[test]
    fn initial_pending_without_refs_is_forgotten_and_retained_leaf_refuses_write_fill() {
        let (ram, mut engine) = fixture(crate::ExecutionMode::Parallel);
        for (address, value) in [
            (0x1000, 0x2023),
            (0x2000, 0x3023),
            (0x3000, 0x6023),
            (0x6040, 0x4063),
        ] {
            ram.store_u64(GuestPhysicalAddress::new(address), value, |_| {})
                .unwrap();
        }
        let frame = GuestPhysicalAddress::new(0x4000);
        assert!(watch(&mut engine, &ram, 4).0);
        // A peer writes before any fill references this watch. Draining that first pending
        // journal entry must remove it rather than turn it into a retained recycled page.
        ram.store_u64(GuestPhysicalAddress::new(0x4010), 1, |_| {})
            .unwrap();
        assert!(ram.watch_pending_for(0));
        engine.drain_code_watch(&ram);
        assert!(!ram.watch_pending_for(0));
        assert_eq!(engine.retained_leaf_watch, None);
        assert!(!engine.pt_frames.contains_key(&4));
        assert!(!engine.table_watch_memo.has_role(4, 1));
        assert!(!ram.code_watch_any(frame));

        assert!(watch(&mut engine, &ram, 4).0);
        reference(&mut engine, 4, 0);
        ram.store_u64(GuestPhysicalAddress::new(0x4010), 2, |_| {})
            .unwrap();
        assert!(ram.watch_pending_for(0));
        engine.drain_code_watch(&ram);
        assert!(!ram.watch_pending_for(0));
        assert_eq!(engine.rtlb[0].tag, u64::MAX);
        assert_eq!(engine.retained_leaf_watch, Some(4));
        assert!(!engine.leaf_refs.contains_key(&4));
        assert!(ram.code_watch_any(frame));

        // A distinct walk maps linear 0x8000 to the retained frame as data. The WTLB must not
        // bypass the physical watch while its final leaf has no remaining references.
        let paging = Long64ProbeConfig::new(
            0x8000_0033,
            0x1000,
            1 << 5,
            (1 << 8) | (1 << 10) | (1 << 11),
        )
        .unwrap();
        let context = AccessContext {
            mode: od_isa::memory::InstructionMode::Long64,
            privilege: PrivilegeLevel::Ring0,
            origin: AccessOrigin::Explicit,
        };
        let mut quantum_base = 0;
        let mut instruction_budget = 1;
        let mut env = RunEnv {
            ram: &ram,
            paging,
            context,
            engine: std::ptr::null_mut(),
            rdtsc: None,
            parallel_rdtsc: None,
            fast: None,
            irq: None,
            executed_at_start: 0,
            quantum_base: &mut quantum_base,
            instruction_budget: &mut instruction_budget,
            cpl: 0,
            mode: CodeMode::Supervisor,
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
        };
        let walk = engine
            .stabilize_walk(&mut env, 0x8000, WalkKind::Write)
            .expect("write walk");
        assert_eq!(walk.physical, 0x4000);
        assert!(apply_ad(&walk, true));
        assert!(!ram.watch_pending_for(0));
        assert!(!engine.fill_fast(&mut env, 0x8000, &walk, true));
        let index = 8 & (TLB_SIZE - 1);
        assert_ne!(
            engine.wtlb[index].tag, 8,
            "retained watch forbids a direct write TLB entry"
        );
        assert_eq!(engine.retained_leaf_watch, Some(4));
        assert!(ram.code_watch_any(frame));
    }

    #[test]
    fn eviction_only_unwatches_leaf_without_new_refs() {
        for reuse in [false, true] {
            let (ram, mut engine) = fixture(crate::ExecutionMode::Parallel);
            watch(&mut engine, &ram, 4);
            reference(&mut engine, 4, 0);
            engine.table_written(&ram, 4, 0, 8);
            if reuse {
                reference(&mut engine, 4, 0);
            }
            watch(&mut engine, &ram, 5);
            reference(&mut engine, 5, 1);
            engine.table_written(&ram, 5, 0, 8);
            assert_eq!(engine.retained_leaf_watch, Some(5));
            assert_eq!(engine.pt_frames.contains_key(&4), reuse);
            assert_eq!(ram.code_watch_any(GuestPhysicalAddress::new(0x4000)), reuse);
            assert_eq!(engine.table_watch_memo.has_role(4, 1), reuse);
            if reuse {
                assert_eq!(engine.rtlb[0].tag, 0);
            }
        }
    }

    #[test]
    fn eviction_keeps_a_leaf_upgraded_to_upper_and_flush_clears_retention() {
        let (ram, mut engine) = fixture(crate::ExecutionMode::Parallel);
        watch(&mut engine, &ram, 4);
        reference(&mut engine, 4, 0);
        engine.table_written(&ram, 4, 0, 8);
        engine.watch_tables(
            &ram,
            &[
                Some(GuestPhysicalAddress::new(0x4000)),
                Some(GuestPhysicalAddress::new(0x6000)),
                None,
                None,
            ],
        );
        assert_eq!(engine.pt_frames.get(&4), Some(&3));
        watch(&mut engine, &ram, 5);
        reference(&mut engine, 5, 1);
        engine.table_written(&ram, 5, 0, 8);
        assert_eq!(engine.pt_frames.get(&4), Some(&3));
        assert!(ram.code_watch_any(GuestPhysicalAddress::new(0x4000)));
        engine.flush_translations(&ram);
        assert_eq!(engine.retained_leaf_watch, None);
        assert!(!ram.code_watch_any(GuestPhysicalAddress::new(0x5000)));
        assert!(!ram.code_watch_any(GuestPhysicalAddress::new(0x4000)));
    }

    #[test]
    fn interleaved_mode_does_not_retain_leaf_watches() {
        let (ram, mut engine) = fixture(crate::ExecutionMode::Interleaved);
        watch(&mut engine, &ram, 4);
        reference(&mut engine, 4, 0);
        engine.table_written(&ram, 4, 0, 8);
        assert_eq!(engine.retained_leaf_watch, None);
        assert!(!ram.code_watch_any(GuestPhysicalAddress::new(0x4000)));
    }
}

#[cfg(all(test, target_arch = "aarch64", target_os = "macos"))]
mod tests_issue869;
