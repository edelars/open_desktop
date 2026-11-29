//! M1-0 memory-order microbenchmark for the turbo engine on several vCPUs
//! (`work/s7-32/smp/plan-smp.md`, step M1-0-2; decisions D3 and D4 of the plan, with the decision
//! rules of the coordinator's review of M1-0).
//!
//! The candidates run inside loops shaped like the code the turbo engine generates (ADR-0022,
//! "Расчёт от обратного"): a guest instruction with a memory access is the software-TLB hit path
//! (`ubfx`/`add` index, `ldp tag, addend`, `eor`, `cbnz` to the miss path) and the access itself, in
//! the addressing of today's templates (`ldr dst, [ADDR, x14]`, register offset: `jit.rs`
//! `load_mem_with`/`store_mem_with` through `a64::ldr_reg`/`str_reg`); `LDAPR`, `STLR` and `LDAR`
//! have only the `[Xn]` form, so those candidates pay one more `add` for the host address. Every
//! guest instruction also has four ALU instructions: profile `alu` (a serial `a`/`b` chain, and the
//! table offset is one loop-carried `add`/`and` chain), profile `ind` (the same without the serial
//! chains: they can hide the price of the order) or profile `state` (a load, two ALU instructions
//! and a store of the guest register file, the `LongModeState` traffic of real templates). A body is
//! 40 guest instructions with 20 accesses (12 loads, 8 stores: 60/40, 0.5 access per instruction)
//! to a private table through the software TLB: `l1` (64 KiB, 16 pages, fits L1) or `big` (4 MiB,
//! 1024 pages, out of L1: the typical load of an OS); after every 50 bodies (1000 accesses) one
//! store and one load go to a "flag" word that is private (modes `single`, `two_separate`) or
//! shared by both threads (`two_shared_flag`).
//!
//! Access candidates: C0 `LDR`/`STR` (today's code, not TSO), C1 `LDAPR`/`STLR`, C2 `LDAR`/`STLR`,
//! C3 `LDR; DMB ISHLD` / `DMB ISHST; STR`; C1+check and C2+check are C1 and C2 behind
//! `tst addr, #7; b.ne` (the alignment path they need: across a 16-byte boundary they fault, see
//! the probe), C1+kick is C1 with `ldrb; cbnz` of a kick byte after every 8 guest instructions.
//! RMW: `ldr; add; str` against `LDADDAL`, `SWPAL` and an `ldr; add; CASAL` retry loop. 16 bytes: a
//! CMPXCHG16B increment loop with 8 stores of the order in flight before each operation (`STLR` for
//! C1/C2, `DMB ISHST; STR` for C3), on `CASPAL` (for C3 with `DMB ISH` on the failure branch: a
//! failed CASPAL is only an Acquire read, Arm ARM B2.3.3) against `LDAXP`/`STLXP` with a
//! write-back on failure and `DMB ISH`. The alignment probe runs each unaligned access in a child
//! process (the same binary, `m1-order-probe <case>`) and reports `ok` or the signal. The litmus
//! part runs MP and SB, SB with a locked RMW, with `SWPAL` as the store, with a failing
//! CMPXCHG16B between the store and the load and with a CMPXCHG16B as the store, between two host
//! threads with each order.
//!
//! Inline assembly here is an instruction probe for the decision, not production code: the
//! generated code of the engine is outside the Rust abstract machine in the same way
//! (MEMORY_MODEL, S6-30a).

use serde::Serialize;
use std::hint::black_box;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The guest-virtual base of the table: aligned to the largest table (4 MiB), so `orr` with the
/// masked offset is an addition.
const GUEST_BASE: u64 = 0x1240_0000;
const TLB_ENTRIES: usize = 1024;
const STATE_WORDS: usize = 32;
const BODY_GUEST_INSTRUCTIONS: u64 = 40;
const BODY_ACCESSES: u64 = 20;
const BODY_LOADS: u64 = 12;
const BODY_STORES: u64 = 8;
const INNER_BODIES: u64 = 50;
/// Guest instructions of one outer iteration of an access kernel (per thread).
const GUEST_PER_OUTER: u64 = BODY_GUEST_INSTRUCTIONS * INNER_BODIES;
const LITMUS_SLOTS: usize = 64;
const MAX_RESTARTS: u32 = 8;
/// `QOS_CLASS_USER_INTERACTIVE` of `<sys/qos.h>`.
const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;

/// One 128-byte host cache line (M3 Max: `hw.cachelinesize` = 128).
#[repr(C, align(128))]
struct Line([AtomicU64; 16]);

impl Line {
    fn new() -> Self {
        Self(std::array::from_fn(|_| AtomicU64::new(0)))
    }
    fn word(&self) -> *mut u64 {
        self.0[0].as_ptr()
    }
}

unsafe extern "C" {
    fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
    fn _exit(status: i32) -> !;
}

/// Puts the calling thread in the USER_INTERACTIVE QoS class (P cores first); the result code.
fn set_qos() -> i32 {
    // SAFETY: a plain system call about the calling thread.
    unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) }
}

// ---------------------------------------------------------------------------------------------
// Access kernels (D3).
// ---------------------------------------------------------------------------------------------

/// The software-TLB hit path of one access: the guest address of the next 8-byte slot of the
/// table in `ga`, the addend of its TLB entry in `ad`. `alu`/`state`: the offset is one
/// loop-carried `add`/`and` chain; `ind`: only the `add` is carried.
macro_rules! tlb_hit {
    (ind) => {
        concat!(
            "add {off}, {off}, #264\n",
            "and {ga}, {off}, {mask}\n",
            "orr {ga}, {gb}, {ga}\n",
            tlb_tail!(),
        )
    };
    ($p:ident) => {
        concat!(
            "add {off}, {off}, #264\n",
            "and {off}, {off}, {mask}\n",
            "orr {ga}, {gb}, {off}\n",
            tlb_tail!(),
        )
    };
}

macro_rules! tlb_tail {
    () => {
        concat!(
            "ubfx {e}, {ga}, #12, #10\n",
            "add {e}, {tlb}, {e}, lsl #5\n",
            "ldp {tag}, {ad}, [{e}]\n",
            "eor {tag}, {tag}, {ga}, lsr #12\n",
            "cbnz {tag}, 9f\n",
        )
    };
}

/// A load through the TLB hit: register offset for `LDR`, an `add` for the `[Xn]`-only forms.
macro_rules! ld_tlb {
    (c0) => {
        "ldr {v}, [{ga}, {ad}]\n"
    };
    (c3) => {
        concat!("ldr {v}, [{ga}, {ad}]\n", "dmb ishld\n")
    };
    ($o:ident) => {
        concat!("add {h}, {ga}, {ad}\n", ld_at!($o, "{h}"))
    };
}

macro_rules! st_tlb {
    (c0) => {
        "str {v}, [{ga}, {ad}]\n"
    };
    (c3) => {
        concat!("dmb ishst\n", "str {v}, [{ga}, {ad}]\n")
    };
    ($o:ident) => {
        concat!("add {h}, {ga}, {ad}\n", st_at!($o, "{h}"))
    };
}

/// A load or store at the address in one register (`[Xn]`).
macro_rules! ld_at {
    (c0, $r:literal) => {
        concat!("ldr {v}, [", $r, "]\n")
    };
    (c1, $r:literal) => {
        concat!("ldapr {v}, [", $r, "]\n")
    };
    (c1c, $r:literal) => {
        concat!("tst ", $r, ", #7\n", "b.ne 9f\n", "ldapr {v}, [", $r, "]\n")
    };
    (c1k, $r:literal) => {
        ld_at!(c1, $r)
    };
    (c2, $r:literal) => {
        concat!("ldar {v}, [", $r, "]\n")
    };
    (c2c, $r:literal) => {
        concat!("tst ", $r, ", #7\n", "b.ne 9f\n", "ldar {v}, [", $r, "]\n")
    };
    (c3, $r:literal) => {
        concat!("ldr {v}, [", $r, "]\n", "dmb ishld\n")
    };
}

macro_rules! st_at {
    (c0, $r:literal) => {
        concat!("str {v}, [", $r, "]\n")
    };
    (c1, $r:literal) => {
        concat!("stlr {v}, [", $r, "]\n")
    };
    (c1c, $r:literal) => {
        concat!("tst ", $r, ", #7\n", "b.ne 9f\n", "stlr {v}, [", $r, "]\n")
    };
    (c1k, $r:literal) => {
        st_at!(c1, $r)
    };
    (c2, $r:literal) => {
        st_at!(c1, $r)
    };
    (c2c, $r:literal) => {
        st_at!(c1c, $r)
    };
    (c3, $r:literal) => {
        concat!("dmb ishst\n", "str {v}, [", $r, "]\n")
    };
}

/// The kick check (D5): only the `c1k` kernels have it.
macro_rules! kick {
    (c1k) => {
        concat!("ldrb {tag:w}, [{kick}]\n", "cbnz {tag:w}, 9f\n")
    };
    ($other:ident) => {
        ""
    };
}

/// What happens to a loaded value (`alu`/`ind`: folded into a register; `state`: stored to the
/// guest register file) and where a stored value comes from.
macro_rules! after_load {
    (state, $m:literal) => {
        concat!("str {v}, [{st}, #", $m, "]\n")
    };
    ($p:ident, $m:literal) => {
        "eor {acc}, {acc}, {v}\n"
    };
}

macro_rules! before_store {
    (state, $m:literal) => {
        concat!("ldr {v}, [{st}, #", $m, "]\n")
    };
    ($p:ident, $m:literal) => {
        "add {v}, {acc}, #1\n"
    };
}

/// The guest instruction without an access: four host instructions.
macro_rules! alu {
    (alu, $a1:literal, $a2:literal) => {
        concat!(
            "add {a}, {a}, {b}\n",
            "eor {b}, {b}, {a}, ror #13\n",
            "add {c}, {c}, #7\n",
            "eor {d}, {d}, {c}\n",
        )
    };
    (ind, $a1:literal, $a2:literal) => {
        concat!(
            "add {a}, {a}, #1\n",
            "eor {b}, {b}, #0xff\n",
            "add {c}, {c}, #7\n",
            "eor {d}, {d}, {c}\n",
        )
    };
    (state, $a1:literal, $a2:literal) => {
        concat!(
            "ldr {a}, [{st}, #",
            $a1,
            "]\n",
            "add {a}, {a}, {b}\n",
            "eor {b}, {b}, {a}, ror #13\n",
            "str {a}, [{st}, #",
            $a2,
            "]\n",
        )
    };
}

/// Two guest instructions: one with an access (`L` load, `S` store), one without.
macro_rules! gi {
    (L, $v:ident, $p:ident, $m:literal, $a1:literal, $a2:literal) => {
        concat!(
            tlb_hit!($p),
            ld_tlb!($v),
            after_load!($p, $m),
            alu!($p, $a1, $a2)
        )
    };
    (S, $v:ident, $p:ident, $m:literal, $a1:literal, $a2:literal) => {
        concat!(
            tlb_hit!($p),
            before_store!($p, $m),
            st_tlb!($v),
            alu!($p, $a1, $a2)
        )
    };
}

/// 40 guest instructions, 12 loads and 8 stores, a kick check after every 8 instructions.
macro_rules! body40 {
    ($v:ident, $p:ident) => {
        concat!(
            gi!(L, $v, $p, "0", "64", "128"),
            gi!(S, $v, $p, "8", "72", "136"),
            gi!(L, $v, $p, "16", "80", "144"),
            gi!(L, $v, $p, "24", "88", "152"),
            kick!($v),
            gi!(S, $v, $p, "32", "96", "160"),
            gi!(L, $v, $p, "40", "104", "168"),
            gi!(S, $v, $p, "48", "112", "176"),
            gi!(L, $v, $p, "56", "120", "184"),
            kick!($v),
            gi!(L, $v, $p, "0", "64", "192"),
            gi!(S, $v, $p, "8", "72", "200"),
            gi!(L, $v, $p, "16", "80", "208"),
            gi!(S, $v, $p, "24", "88", "216"),
            kick!($v),
            gi!(L, $v, $p, "32", "96", "224"),
            gi!(L, $v, $p, "40", "104", "232"),
            gi!(S, $v, $p, "48", "112", "240"),
            gi!(L, $v, $p, "56", "120", "248"),
            kick!($v),
            gi!(S, $v, $p, "0", "64", "128"),
            gi!(L, $v, $p, "8", "72", "136"),
            gi!(L, $v, $p, "16", "80", "144"),
            gi!(S, $v, $p, "24", "88", "152"),
            kick!($v),
        )
    };
}

/// The pointers and the table mask one access kernel uses (owned by a [`Lane`] or the shared flag
/// line).
#[derive(Clone, Copy)]
struct KernelArgs {
    tlb: *const u64,
    state: *mut u64,
    kick: *const u8,
    flag: *mut u64,
    mask: u64,
}

/// The registers a kernel carries between calls: `acc`, `a`, `b`, `c`, `d`.
type Regs = [u64; 5];

/// # Safety
/// `args` points into a live [`Lane`] (TLB of `TLB_ENTRIES` 32-byte entries whose hits map the
/// pages of its table at `GUEST_BASE`, `mask` = table bytes − 8, `STATE_WORDS` state words, a kick
/// line) and a live flag line; nobody else writes the lane while the kernel runs.
type AccessKernel = unsafe fn(&KernelArgs, u64, &mut Regs) -> u64;

macro_rules! access_kernel {
    ($name:ident, $v:ident, $p:ident) => {
        /// # Safety
        /// See [`AccessKernel`].
        #[inline(never)]
        unsafe fn $name(args: &KernelArgs, outer: u64, regs: &mut Regs) -> u64 {
            let [mut acc, mut a, mut b, mut c, mut d] = *regs;
            let err: u64;
            // SAFETY: the caller guarantees the pointers (see `AccessKernel`); every access goes
            // to the lane's table through a TLB hit (a miss or a misaligned access of a +check
            // kernel leaves through label 9), its state words or the flag word.
            unsafe {
                std::arch::asm!(
                    concat!(
                        "// {kick} {st} {flag} {acc} {a} {b} {c} {d} {h}\n",
                        "3:\n",
                        "mov {inner}, #50\n",
                        "4:\n",
                        body40!($v, $p),
                        "subs {inner}, {inner}, #1\n",
                        "b.ne 4b\n",
                        "add {v}, {acc}, #1\n",
                        st_at!($v, "{flag}"),
                        ld_at!($v, "{flag}"),
                        "eor {acc}, {acc}, {v}\n",
                        "subs {n}, {n}, #1\n",
                        "b.ne 3b\n",
                        "mov {err}, #0\n",
                        "b 8f\n",
                        "9:\n",
                        "mov {err}, #1\n",
                        "8:\n",
                    ),
                    off = inout(reg) 0u64 => _,
                    n = inout(reg) outer => _,
                    inner = out(reg) _,
                    gb = in(reg) GUEST_BASE,
                    mask = in(reg) args.mask,
                    tlb = in(reg) args.tlb,
                    st = in(reg) args.state,
                    kick = in(reg) args.kick,
                    flag = in(reg) args.flag,
                    ga = out(reg) _,
                    e = out(reg) _,
                    tag = out(reg) _,
                    ad = out(reg) _,
                    h = out(reg) _,
                    v = out(reg) _,
                    acc = inout(reg) acc,
                    a = inout(reg) a,
                    b = inout(reg) b,
                    c = inout(reg) c,
                    d = inout(reg) d,
                    err = out(reg) err,
                    options(nostack),
                );
            }
            *regs = [acc, a, b, c, d];
            err
        }
    };
}

access_kernel!(kernel_c0_alu, c0, alu);
access_kernel!(kernel_c1_alu, c1, alu);
access_kernel!(kernel_c1c_alu, c1c, alu);
access_kernel!(kernel_c1k_alu, c1k, alu);
access_kernel!(kernel_c2_alu, c2, alu);
access_kernel!(kernel_c2c_alu, c2c, alu);
access_kernel!(kernel_c3_alu, c3, alu);
access_kernel!(kernel_c0_ind, c0, ind);
access_kernel!(kernel_c1_ind, c1, ind);
access_kernel!(kernel_c1c_ind, c1c, ind);
access_kernel!(kernel_c1k_ind, c1k, ind);
access_kernel!(kernel_c2_ind, c2, ind);
access_kernel!(kernel_c2c_ind, c2c, ind);
access_kernel!(kernel_c3_ind, c3, ind);
access_kernel!(kernel_c0_state, c0, state);
access_kernel!(kernel_c1_state, c1, state);
access_kernel!(kernel_c1c_state, c1c, state);
access_kernel!(kernel_c1k_state, c1k, state);
access_kernel!(kernel_c2_state, c2, state);
access_kernel!(kernel_c2c_state, c2c, state);
access_kernel!(kernel_c3_state, c3, state);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Order {
    C0,
    C1,
    C1Check,
    C1Kick,
    C2,
    C2Check,
    C3,
}

impl Order {
    const ALL: [Self; 7] = [
        Self::C0,
        Self::C1,
        Self::C1Check,
        Self::C1Kick,
        Self::C2,
        Self::C2Check,
        Self::C3,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::C0 => "c0_ldr_str",
            Self::C1 => "c1_ldapr_stlr",
            Self::C1Check => "c1_ldapr_stlr_align_check",
            Self::C1Kick => "c1_ldapr_stlr_kick_every_8",
            Self::C2 => "c2_ldar_stlr",
            Self::C2Check => "c2_ldar_stlr_align_check",
            Self::C3 => "c3_ldr_dmb_ishld_dmb_ishst_str",
        }
    }

    fn kernel(self, profile: Profile) -> AccessKernel {
        match (profile, self) {
            (Profile::Alu, Self::C0) => kernel_c0_alu,
            (Profile::Alu, Self::C1) => kernel_c1_alu,
            (Profile::Alu, Self::C1Check) => kernel_c1c_alu,
            (Profile::Alu, Self::C1Kick) => kernel_c1k_alu,
            (Profile::Alu, Self::C2) => kernel_c2_alu,
            (Profile::Alu, Self::C2Check) => kernel_c2c_alu,
            (Profile::Alu, Self::C3) => kernel_c3_alu,
            (Profile::Ind, Self::C0) => kernel_c0_ind,
            (Profile::Ind, Self::C1) => kernel_c1_ind,
            (Profile::Ind, Self::C1Check) => kernel_c1c_ind,
            (Profile::Ind, Self::C1Kick) => kernel_c1k_ind,
            (Profile::Ind, Self::C2) => kernel_c2_ind,
            (Profile::Ind, Self::C2Check) => kernel_c2c_ind,
            (Profile::Ind, Self::C3) => kernel_c3_ind,
            (Profile::State, Self::C0) => kernel_c0_state,
            (Profile::State, Self::C1) => kernel_c1_state,
            (Profile::State, Self::C1Check) => kernel_c1c_state,
            (Profile::State, Self::C1Kick) => kernel_c1k_state,
            (Profile::State, Self::C2) => kernel_c2_state,
            (Profile::State, Self::C2Check) => kernel_c2c_state,
            (Profile::State, Self::C3) => kernel_c3_state,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Profile {
    Alu,
    Ind,
    State,
}

impl Profile {
    const ALL: [Self; 3] = [Self::Alu, Self::Ind, Self::State];

    fn name(self) -> &'static str {
        match self {
            Self::Alu => "alu",
            Self::Ind => "ind",
            Self::State => "state",
        }
    }
}

/// The size of the private table of a lane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Table {
    /// 64 KiB, 16 pages: fits the L1 data cache.
    L1,
    /// 4 MiB, 1024 pages (every TLB entry): out of L1.
    Big,
}

impl Table {
    const ALL: [Self; 2] = [Self::Big, Self::L1];

    fn name(self) -> &'static str {
        match self {
            Self::L1 => "l1_64k",
            Self::Big => "big_4m",
        }
    }
    fn bytes(self) -> usize {
        match self {
            Self::L1 => 64 << 10,
            Self::Big => 4 << 20,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Single,
    TwoSeparate,
    TwoSharedFlag,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::TwoSeparate => "two_separate",
            Self::TwoSharedFlag => "two_shared_flag",
        }
    }
    fn threads(self) -> usize {
        match self {
            Self::Single => 1,
            Self::TwoSeparate | Self::TwoSharedFlag => 2,
        }
    }
}

/// The guest register file of a lane, on cache lines of its own.
#[repr(C, align(128))]
struct StateBlock([u64; STATE_WORDS]);

/// The private memory of one thread of an access kernel.
struct Lane {
    mask: u64,
    tlb: Vec<u64>,
    data: Vec<u64>,
    state: Box<StateBlock>,
    kick: Box<Line>,
    own_flag: Box<Line>,
}

impl Lane {
    fn new(table: Table) -> Self {
        let data = vec![0u64; table.bytes() / 8];
        let mut tlb = vec![u64::MAX; TLB_ENTRIES * 4];
        let addend = (data.as_ptr() as u64).wrapping_sub(GUEST_BASE);
        for page in 0..(table.bytes() / 4096) as u64 {
            let guest_page = (GUEST_BASE >> 12) + page;
            let index = (guest_page as usize) & (TLB_ENTRIES - 1);
            tlb[index * 4] = guest_page;
            tlb[index * 4 + 1] = addend;
        }
        Self {
            mask: table.bytes() as u64 - 8,
            tlb,
            data,
            state: Box::new(StateBlock(std::array::from_fn(|i| i as u64 * 0x0101))),
            kick: Box::new(Line::new()),
            own_flag: Box::new(Line::new()),
        }
    }

    fn args(&mut self, flag: Option<&Line>) -> KernelArgs {
        KernelArgs {
            tlb: self.tlb.as_ptr(),
            state: self.state.0.as_mut_ptr(),
            kick: self.kick.word() as *const u8,
            flag: flag.unwrap_or(&*self.own_flag).word(),
            mask: self.mask,
        }
    }
}

struct AccessWorld {
    mode: Mode,
    lanes: Vec<Lane>,
    shared_flag: Box<Line>,
}

impl AccessWorld {
    fn new(mode: Mode, table: Table) -> Self {
        Self {
            mode,
            lanes: (0..mode.threads()).map(|_| Lane::new(table)).collect(),
            shared_flag: Box::new(Line::new()),
        }
    }

    /// Runs `outer` outer iterations of the kernel on every lane at once; the host time from the
    /// release of the threads to the last join, and the number of kernels that left by label 9.
    fn run(&mut self, order: Order, profile: Profile, outer: u64) -> (u128, u64) {
        let kernel = order.kernel(profile);
        let shared = (self.mode == Mode::TwoSharedFlag).then_some(&*self.shared_flag);
        let addresses: Vec<[usize; 5]> = self
            .lanes
            .iter_mut()
            .map(|lane| {
                let a = lane.args(shared);
                [
                    a.tlb as usize,
                    a.state as usize,
                    a.kick as usize,
                    a.flag as usize,
                    a.mask as usize,
                ]
            })
            .collect();
        let gate = std::sync::Barrier::new(addresses.len() + 1);
        std::thread::scope(|scope| {
            let workers: Vec<_> = addresses
                .iter()
                .map(|address| {
                    let gate = &gate;
                    let address = *address;
                    scope.spawn(move || {
                        set_qos();
                        let args = KernelArgs {
                            tlb: address[0] as *const u64,
                            state: address[1] as *mut u64,
                            kick: address[2] as *const u8,
                            flag: address[3] as *mut u64,
                            mask: address[4] as u64,
                        };
                        let mut regs: Regs = [0, 1, 3, 5, 7];
                        gate.wait();
                        // SAFETY: the lane and the flag line outlive the scope; each lane is
                        // used by this thread only (the shared flag word is written only by
                        // kernels, through inline assembly).
                        let err = unsafe { kernel(&args, outer, &mut regs) };
                        black_box(regs);
                        err
                    })
                })
                .collect();
            let start = Instant::now();
            gate.wait();
            let mut errors = 0;
            for worker in workers {
                errors += worker.join().unwrap_or(1);
            }
            (start.elapsed().as_nanos(), errors)
        })
    }
}

/// Every order must compute the same values (they differ only in the order and the addressing of
/// their accesses): single thread, fresh lane, `outer` iterations; registers, state, a checksum of
/// the table, and whether the kernel left by the miss path.
fn access_fingerprint(
    order: Order,
    profile: Profile,
    table: Table,
    outer: u64,
) -> (Regs, Vec<u64>, u64, u64) {
    let mut lane = Lane::new(table);
    let args = lane.args(None);
    let mut regs: Regs = [0, 1, 3, 5, 7];
    // SAFETY: the lane lives until the end of the function and is used by this thread only.
    let err = unsafe { order.kernel(profile)(&args, outer, &mut regs) };
    let data_sum = lane
        .data
        .iter()
        .fold(0u64, |sum, word| sum.rotate_left(5) ^ word);
    (regs, lane.state.0.to_vec(), data_sum, err)
}

// ---------------------------------------------------------------------------------------------
// RMW kernels (D4, LOCK forms).
// ---------------------------------------------------------------------------------------------

/// The ALU filler between two RMWs (one guest instruction without an access).
macro_rules! rmw_filler {
    () => {
        concat!(
            "add {a}, {a}, {b}\n",
            "eor {b}, {b}, {a}, ror #13\n",
            "add {c}, {c}, #7\n",
            "eor {a}, {a}, {c}\n",
        )
    };
}

macro_rules! rmw_kernel {
    ($name:ident, $($line:literal),+ $(,)?) => {
        /// # Safety
        /// `word` is a live, 8-byte aligned word written only through these kernels.
        #[inline(never)]
        unsafe fn $name(word: *mut u64, count: u64) -> u64 {
            let (mut a, mut b, mut c) = (1u64, 3u64, 5u64);
            // SAFETY: the caller guarantees the word; the loop accesses only it.
            unsafe {
                std::arch::asm!(
                    concat!("3:\n", $($line,)+ rmw_filler!(), "subs {n}, {n}, #1\n", "b.ne 3b\n"),
                    p = in(reg) word,
                    n = inout(reg) count => _,
                    o = out(reg) _,
                    t = out(reg) _,
                    x = out(reg) _,
                    a = inout(reg) a,
                    b = inout(reg) b,
                    c = inout(reg) c,
                    options(nostack),
                );
            }
            a ^ b ^ c
        }
    };
}

rmw_kernel!(
    rmw_plain,
    "// {x}\n",
    "ldr {o}, [{p}]\n",
    "add {t}, {o}, #1\n",
    "str {t}, [{p}]\n",
);
rmw_kernel!(
    rmw_ldaddal,
    "// {x}\n",
    "mov {t}, #1\n",
    "ldaddal {t}, {o}, [{p}]\n",
    "add {t}, {o}, #1\n",
);
rmw_kernel!(
    rmw_swpal,
    "// {x}\n",
    "add {t}, {n}, #0\n",
    "swpal {t}, {o}, [{p}]\n",
);
rmw_kernel!(
    rmw_casal_loop,
    "4:\n",
    "ldr {o}, [{p}]\n",
    "add {t}, {o}, #1\n",
    "mov {x}, {o}\n",
    "casal {x}, {t}, [{p}]\n",
    "cmp {x}, {o}\n",
    "b.ne 4b\n",
);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Rmw {
    Plain,
    Ldaddal,
    Swpal,
    CasalLoop,
}

impl Rmw {
    fn name(self) -> &'static str {
        match self {
            Self::Plain => "ldr_add_str",
            Self::Ldaddal => "ldaddal",
            Self::Swpal => "swpal",
            Self::CasalLoop => "ldr_add_casal_retry",
        }
    }
    fn kernel(self) -> unsafe fn(*mut u64, u64) -> u64 {
        match self {
            Self::Plain => rmw_plain,
            Self::Ldaddal => rmw_ldaddal,
            Self::Swpal => rmw_swpal,
            Self::CasalLoop => rmw_casal_loop,
        }
    }
}

/// Runs the RMW kernel on `threads` threads, all on one shared word (`threads > 1`) or the private
/// word of the single thread.
fn rmw_run(line: &Line, rmw: Rmw, threads: usize, count: u64) -> u128 {
    let kernel = rmw.kernel();
    let gate = std::sync::Barrier::new(threads + 1);
    let word = line.word() as usize;
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                let gate = &gate;
                scope.spawn(move || {
                    set_qos();
                    gate.wait();
                    // SAFETY: the line outlives the scope; the word is written only by kernels.
                    black_box(unsafe { kernel(word as *mut u64, count) })
                })
            })
            .collect();
        let start = Instant::now();
        gate.wait();
        for worker in workers {
            let _ = worker.join();
        }
        start.elapsed().as_nanos()
    })
}

// ---------------------------------------------------------------------------------------------
// 16-byte compare-and-swap (D4, CMPXCHG16B).
// ---------------------------------------------------------------------------------------------

/// One CMPXCHG16B on the 16-byte aligned pair at `{p}`: expected RDX:RAX in x9:x8, new RCX:RBX in
/// x11:x10; afterwards x9:x8 hold the value read and Z is set if it was the expected one (and the
/// new value was written). Clobbers x12–x16.
/// * `caspal_c1`: CASPAL (in C1/C2 code a failed CASPAL, an Acquire read, is ordered after the
///   earlier `STLR`s: Arm ARM B2.3.3).
/// * `caspal_c3`: the same plus `DMB ISH` on the failure branch (C3 stores are plain `STR`).
/// * `llsc`: `LDAXP`/`STLXP` writing the read value back on failure (single-copy atomic read:
///   B2.2.1), then `DMB ISH`.
macro_rules! cas16 {
    (caspal_c1) => {
        concat!(
            "mov x12, x8\n",
            "mov x13, x9\n",
            "caspal x8, x9, x10, x11, [{p}]\n",
            "cmp x8, x12\n",
            "ccmp x9, x13, #0, eq\n",
        )
    };
    (caspal_c3) => {
        concat!(cas16!(caspal_c1), "b.eq 7f\n", "dmb ish\n", "7:\n")
    };
    (llsc) => {
        concat!(
            "6:\n",
            "ldaxp x12, x13, [{p}]\n",
            "cmp x12, x8\n",
            "ccmp x13, x9, #0, eq\n",
            "csel x14, x10, x12, eq\n",
            "csel x15, x11, x13, eq\n",
            "stlxp w16, x14, x15, [{p}]\n",
            "cbnz w16, 6b\n",
            "dmb ish\n",
            "mov x8, x12\n",
            "mov x9, x13\n",
        )
    };
}

/// Eight stores of the order in flight, to eight lines of the scratch buffer `{q}`.
macro_rules! store8 {
    ($o:ident) => {
        concat!(
            store1!($o, "0"),
            store1!($o, "128"),
            store1!($o, "256"),
            store1!($o, "384"),
            store1!($o, "512"),
            store1!($o, "640"),
            store1!($o, "768"),
            store1!($o, "896"),
        )
    };
}

macro_rules! store1 {
    (c1, $o:literal) => {
        concat!("add x17, {q}, #", $o, "\n", "stlr {n}, [x17]\n")
    };
    (c3, $o:literal) => {
        concat!("dmb ishst\n", "str {n}, [{q}, #", $o, "]\n")
    };
}

macro_rules! pair_kernel {
    ($name:ident, $cas:ident, $st:ident) => {
        /// A CMPXCHG16B increment loop with eight stores of the order before every attempt; the
        /// expected value of the next attempt is the value a failed attempt returned (as guest
        /// code does with RDX:RAX).
        ///
        /// # Safety
        /// `pair` is a live, 16-byte aligned pair written only through these kernels; `scratch`
        /// is a live buffer of eight 128-byte lines of this thread.
        #[inline(never)]
        unsafe fn $name(pair: *mut u64, scratch: *mut u64, count: u64) {
            // SAFETY: the caller guarantees the pair and the scratch lines.
            unsafe {
                std::arch::asm!(
                    concat!(
                        "ldp x8, x9, [{p}]\n",
                        "3:\n",
                        store8!($st),
                        "adds x10, x8, #1\n",
                        "adc x11, x9, xzr\n",
                        cas16!($cas),
                        "b.ne 3b\n",
                        "mov x8, x10\n",
                        "mov x9, x11\n",
                        "subs {n}, {n}, #1\n",
                        "b.ne 3b\n",
                    ),
                    p = in(reg) pair,
                    q = in(reg) scratch,
                    n = inout(reg) count => _,
                    out("x8") _, out("x9") _, out("x10") _, out("x11") _, out("x12") _,
                    out("x13") _, out("x14") _, out("x15") _, out("x16") _, out("x17") _,
                    options(nostack),
                );
            }
        }
    };
}

pair_kernel!(pair_caspal_c1, caspal_c1, c1);
pair_kernel!(pair_llsc_c1, llsc, c1);
pair_kernel!(pair_caspal_c3, caspal_c3, c3);
pair_kernel!(pair_llsc_c3, llsc, c3);

macro_rules! cas16_once {
    ($name:ident, $cas:ident) => {
        /// One CMPXCHG16B: whether it succeeded and the value it read.
        ///
        /// # Safety
        /// `pair` is a live, 16-byte aligned pair.
        #[inline(never)]
        unsafe fn $name(pair: *mut u64, expected: (u64, u64), new: (u64, u64)) -> (bool, (u64, u64)) {
            let (lo, hi, ok): (u64, u64, u64);
            // SAFETY: the caller guarantees the pair.
            unsafe {
                std::arch::asm!(
                    concat!(cas16!($cas), "cset {ok:w}, eq\n"),
                    p = in(reg) pair,
                    ok = out(reg) ok,
                    inout("x8") expected.0 => lo,
                    inout("x9") expected.1 => hi,
                    in("x10") new.0,
                    in("x11") new.1,
                    out("x12") _, out("x13") _, out("x14") _, out("x15") _, out("x16") _,
                    options(nostack),
                );
            }
            (ok != 0, (lo, hi))
        }
    };
}

cas16_once!(cas16_once_caspal_c1, caspal_c1);
cas16_once!(cas16_once_caspal_c3, caspal_c3);
cas16_once!(cas16_once_llsc, llsc);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Pair {
    LlScC1,
    CaspalC1,
    LlScC3,
    CaspalC3,
}

impl Pair {
    fn name(self) -> &'static str {
        match self {
            Self::LlScC1 => "ldaxp_stlxp_writeback_dmb_ish_after_8_stlr",
            Self::CaspalC1 => "caspal_after_8_stlr",
            Self::LlScC3 => "ldaxp_stlxp_writeback_dmb_ish_after_8_dmb_ishst_str",
            Self::CaspalC3 => "caspal_dmb_ish_on_failure_after_8_dmb_ishst_str",
        }
    }
    fn kernel(self) -> unsafe fn(*mut u64, *mut u64, u64) {
        match self {
            Self::LlScC1 => pair_llsc_c1,
            Self::CaspalC1 => pair_caspal_c1,
            Self::LlScC3 => pair_llsc_c3,
            Self::CaspalC3 => pair_caspal_c3,
        }
    }
}

fn pair_run(line: &Line, pair: Pair, threads: usize, count: u64) -> u128 {
    let kernel = pair.kernel();
    let gate = std::sync::Barrier::new(threads + 1);
    let word = line.word() as usize;
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                let gate = &gate;
                scope.spawn(move || {
                    set_qos();
                    let scratch: Box<[Line; 8]> = Box::new(std::array::from_fn(|_| Line::new()));
                    gate.wait();
                    // SAFETY: the line (128-byte aligned) outlives the scope and its pair is
                    // written only by kernels; the scratch lines belong to this thread.
                    unsafe { kernel(word as *mut u64, scratch[0].word(), count) };
                    black_box(&scratch);
                })
            })
            .collect();
        let start = Instant::now();
        gate.wait();
        for worker in workers {
            let _ = worker.join();
        }
        start.elapsed().as_nanos()
    })
}

/// Every single CMPXCHG16B form compares both halves (a pair that differs only in the high half
/// fails and stays), reports the value read and writes the new value on success.
fn check_cas16_once() -> Result<(), String> {
    let forms: [(
        &str,
        unsafe fn(*mut u64, (u64, u64), (u64, u64)) -> (bool, (u64, u64)),
    ); 3] = [
        ("caspal_c1", cas16_once_caspal_c1),
        ("caspal_c3", cas16_once_caspal_c3),
        ("llsc", cas16_once_llsc),
    ];
    for (name, once) in forms {
        let line = Line::new();
        for (expected, new, want_ok, want_after) in [
            ((5, 8), (9, 10), false, (5, 7)),
            ((6, 7), (9, 10), false, (5, 7)),
            ((5, 7), (9, 10), true, (9, 10)),
        ] {
            line.0[0].store(5, Ordering::SeqCst);
            line.0[1].store(7, Ordering::SeqCst);
            // SAFETY: the line is 128-byte aligned and lives until the end of the loop body.
            let (ok, read) = unsafe { once(line.word(), expected, new) };
            let after = (
                line.0[0].load(Ordering::SeqCst),
                line.0[1].load(Ordering::SeqCst),
            );
            if (ok, read, after) != (want_ok, (5, 7), want_after) {
                return Err(format!(
                    "cmpxchg16b {name}: expected {expected:?} new {new:?} on (5, 7): ok {ok}, read {read:?}, memory {after:?}"
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Paired measurement (S6-06 method: alternating order, calibrated sample length).
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Settings {
    pairs: usize,
    target_sample: Duration,
    min_side_total: Duration,
    rounds: u64,
    jitter: u64,
}

impl Settings {
    fn full(rounds: u64, jitter: u64) -> Self {
        Self {
            pairs: 20,
            target_sample: Duration::from_millis(22),
            min_side_total: Duration::from_millis(300),
            rounds,
            jitter,
        }
    }
    fn quick(rounds: u64, jitter: u64) -> Self {
        Self {
            pairs: 4,
            target_sample: Duration::from_millis(2),
            min_side_total: Duration::ZERO,
            rounds,
            jitter,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Summary {
    min: f64,
    p25: f64,
    median: f64,
    p75: f64,
    max: f64,
}

fn summary(values: &[f64]) -> Summary {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let at = |q: f64| {
        let position = q * (sorted.len() - 1) as f64;
        let low = position.floor() as usize;
        let high = position.ceil() as usize;
        sorted[low] + (sorted[high] - sorted[low]) * (position - low as f64)
    };
    Summary {
        min: sorted[0],
        p25: at(0.25),
        median: at(0.5),
        p75: at(0.75),
        max: sorted[sorted.len() - 1],
    }
}

#[derive(Clone, Debug, Serialize)]
struct Comparison {
    section: &'static str,
    table: &'static str,
    profile: &'static str,
    mode: &'static str,
    threads: usize,
    baseline: &'static str,
    candidate: &'static str,
    unit: &'static str,
    units_per_thread_per_sample: u64,
    baseline_ns_per_unit: Vec<f64>,
    candidate_ns_per_unit: Vec<f64>,
    pair_ratios: Vec<f64>,
    baseline_stats: Summary,
    candidate_stats: Summary,
    pair_ratio_stats: Summary,
    baseline_total_ns: u128,
    candidate_total_ns: u128,
    calibration_restarts: u32,
}

struct Case {
    section: &'static str,
    table: &'static str,
    profile: &'static str,
    mode: &'static str,
    threads: usize,
    baseline: &'static str,
    candidate: &'static str,
    unit: &'static str,
    /// Units (guest instructions, RMWs, CMPXCHG16Bs) per thread in one repetition.
    units_per_rep: u64,
}

/// Measures `run(false, reps)` (baseline) against `run(true, reps)` (candidate): a warmup, a
/// calibration of `reps` to the target sample length, then `pairs` pairs in alternating order;
/// if a side totals less than the minimum, `reps` grows and the series restarts.
fn paired(
    settings: &Settings,
    case: Case,
    initial_reps: u64,
    mut run: impl FnMut(bool, u64) -> Result<u128, String>,
) -> Result<Comparison, String> {
    let mut reps = initial_reps.max(1);
    run(false, reps)?;
    run(true, reps)?;
    let slow = run(false, reps)?.max(run(true, reps)?).max(1);
    reps = ((settings.target_sample.as_nanos() * u128::from(reps) / slow) as u64).max(reps);
    let mut restarts = 0;
    loop {
        let (mut base, mut cand) = (Vec::new(), Vec::new());
        for pair in 0..settings.pairs {
            let (first, second) = if pair % 2 == 0 {
                (false, true)
            } else {
                (true, false)
            };
            let a = run(first, reps)?;
            let b = run(second, reps)?;
            let (b_ns, c_ns) = if first { (b, a) } else { (a, b) };
            base.push(b_ns);
            cand.push(c_ns);
        }
        let base_total: u128 = base.iter().sum();
        let cand_total: u128 = cand.iter().sum();
        let floor = settings.min_side_total.as_nanos();
        if base_total >= floor && cand_total >= floor {
            let units = reps * case.units_per_rep;
            let per_unit = |ns: &u128| *ns as f64 / units as f64;
            let base_unit: Vec<f64> = base.iter().map(per_unit).collect();
            let cand_unit: Vec<f64> = cand.iter().map(per_unit).collect();
            let ratios: Vec<f64> = base
                .iter()
                .zip(&cand)
                .map(|(b, c)| *c as f64 / (*b).max(1) as f64)
                .collect();
            return Ok(Comparison {
                section: case.section,
                table: case.table,
                profile: case.profile,
                mode: case.mode,
                threads: case.threads,
                baseline: case.baseline,
                candidate: case.candidate,
                unit: case.unit,
                units_per_thread_per_sample: units,
                baseline_stats: summary(&base_unit),
                candidate_stats: summary(&cand_unit),
                pair_ratio_stats: summary(&ratios),
                baseline_ns_per_unit: base_unit,
                candidate_ns_per_unit: cand_unit,
                pair_ratios: ratios,
                baseline_total_ns: base_total,
                candidate_total_ns: cand_total,
                calibration_restarts: restarts,
            });
        }
        restarts += 1;
        if restarts > MAX_RESTARTS {
            return Err(format!(
                "{} {} {} {} {}: sides {base_total}/{cand_total} ns stay under {floor} ns",
                case.section, case.table, case.mode, case.baseline, case.candidate
            ));
        }
        let smaller = base_total.min(cand_total).max(1);
        reps = (u128::from(reps) * (floor * 5 / 4) / smaller).max(u128::from(reps) * 2) as u64;
    }
}

/// The comparisons of the access section: the price of each order against C0; C1 against C2 and
/// C3, the alignment path and the kick check; the real choices (C1+check, C2+check) against C3 and
/// against each other (the C1 <-> C2 threshold, rule 15 of the coordinator).
const ACCESS_COMPARISONS: [(Order, Order); 10] = [
    (Order::C0, Order::C1),
    (Order::C0, Order::C2),
    (Order::C0, Order::C3),
    (Order::C1, Order::C2),
    (Order::C1, Order::C3),
    (Order::C1, Order::C1Check),
    (Order::C1, Order::C1Kick),
    (Order::C1Check, Order::C3),
    (Order::C2Check, Order::C3),
    (Order::C1Check, Order::C2Check),
];

fn access_section(settings: &Settings) -> Result<Vec<Comparison>, String> {
    let mut out = Vec::new();
    for table in Table::ALL {
        for profile in Profile::ALL {
            for mode in [Mode::Single, Mode::TwoSeparate, Mode::TwoSharedFlag] {
                let mut world = AccessWorld::new(mode, table);
                for (baseline, candidate) in ACCESS_COMPARISONS {
                    let case = Case {
                        section: "access",
                        table: table.name(),
                        profile: profile.name(),
                        mode: mode.name(),
                        threads: mode.threads(),
                        baseline: baseline.name(),
                        candidate: candidate.name(),
                        unit: "guest_instruction",
                        units_per_rep: GUEST_PER_OUTER,
                    };
                    out.push(paired(settings, case, 64, |is_candidate, reps| {
                        let order = if is_candidate { candidate } else { baseline };
                        match world.run(order, profile, reps) {
                            (ns, 0) => Ok(ns),
                            (_, errors) => Err(format!(
                                "{} {} {} {}: {errors} kernels left by the miss path",
                                order.name(),
                                profile.name(),
                                table.name(),
                                mode.name()
                            )),
                        }
                    })?);
                }
            }
        }
    }
    Ok(out)
}

fn rmw_section(settings: &Settings) -> Result<Vec<Comparison>, String> {
    let line = Line::new();
    let mut out = Vec::new();
    for threads in [1usize, 2] {
        for candidate in [Rmw::Ldaddal, Rmw::Swpal, Rmw::CasalLoop] {
            let case = Case {
                section: "rmw",
                table: "one_word",
                profile: "filler4",
                mode: if threads == 1 {
                    "single"
                } else {
                    "two_same_word"
                },
                threads,
                baseline: Rmw::Plain.name(),
                candidate: candidate.name(),
                unit: "rmw",
                units_per_rep: 1,
            };
            out.push(paired(settings, case, 4096, |is_candidate, reps| {
                let rmw = if is_candidate { candidate } else { Rmw::Plain };
                Ok(rmw_run(&line, rmw, threads, reps))
            })?);
        }
    }
    Ok(out)
}

fn pair_section(settings: &Settings) -> Result<Vec<Comparison>, String> {
    let line = Line::new();
    let mut out = Vec::new();
    for (stores, baseline, candidate) in [
        ("stlr_in_flight", Pair::LlScC1, Pair::CaspalC1),
        ("dmb_ishst_str_in_flight", Pair::LlScC3, Pair::CaspalC3),
    ] {
        for threads in [1usize, 2] {
            let case = Case {
                section: "cmpxchg16b",
                table: "one_pair",
                profile: stores,
                mode: if threads == 1 {
                    "single"
                } else {
                    "two_same_pair"
                },
                threads,
                baseline: baseline.name(),
                candidate: candidate.name(),
                unit: "cmpxchg16b_success",
                units_per_rep: 1,
            };
            out.push(paired(settings, case, 4096, |is_candidate, reps| {
                let pair = if is_candidate { candidate } else { baseline };
                Ok(pair_run(&line, pair, threads, reps))
            })?);
        }
    }
    Ok(out)
}

/// Correctness before timing: every order computes the same values as C0 in every profile and
/// table and no kernel leaves by the miss path; the shared-flag mode runs; the atomic RMWs and the
/// 16-byte loops lose no update with two threads on one word or pair; the 16-byte loops carry;
/// every single CMPXCHG16B form compares both halves.
fn preflight() -> Result<Vec<String>, String> {
    let mut passed = Vec::new();
    for table in Table::ALL {
        for profile in Profile::ALL {
            let reference = access_fingerprint(Order::C0, profile, table, 3);
            if reference.3 != 0 {
                return Err(format!(
                    "c0 {} {} left by the miss path",
                    profile.name(),
                    table.name()
                ));
            }
            for order in Order::ALL {
                if access_fingerprint(order, profile, table, 3) != reference {
                    return Err(format!(
                        "{} {} {} computes other values than c0",
                        order.name(),
                        profile.name(),
                        table.name()
                    ));
                }
            }
            let mut world = AccessWorld::new(Mode::TwoSharedFlag, table);
            for order in Order::ALL {
                if world.run(order, profile, 2).1 != 0 {
                    return Err(format!(
                        "{} {} {} two_shared_flag left by the miss path",
                        order.name(),
                        profile.name(),
                        table.name()
                    ));
                }
            }
        }
    }
    passed.push(
        "access: 7 orders equal to c0 in 3 profiles x 2 tables, two_shared_flag runs".to_owned(),
    );
    let line = Line::new();
    for rmw in [Rmw::Ldaddal, Rmw::CasalLoop] {
        line.0[0].store(0, Ordering::SeqCst);
        rmw_run(&line, rmw, 2, 100_000);
        let total = line.0[0].load(Ordering::SeqCst);
        if total != 200_000 {
            return Err(format!("{} lost updates: {total} of 200000", rmw.name()));
        }
    }
    line.0[0].store(0, Ordering::SeqCst);
    rmw_run(&line, Rmw::Swpal, 2, 1000);
    if line.0[0].load(Ordering::SeqCst) != 1 {
        return Err("swpal: the last exchange of a thread stores 1".into());
    }
    passed.push("rmw: ldaddal and casal loop exact with 2 threads, swpal".into());
    for pair in [Pair::CaspalC1, Pair::LlScC1, Pair::CaspalC3, Pair::LlScC3] {
        let line = Line::new();
        line.0[0].store(u64::MAX - 1, Ordering::SeqCst);
        line.0[1].store(7, Ordering::SeqCst);
        pair_run(&line, pair, 1, 3);
        let one = (
            line.0[0].load(Ordering::SeqCst),
            line.0[1].load(Ordering::SeqCst),
        );
        line.0[0].store(0, Ordering::SeqCst);
        line.0[1].store(0, Ordering::SeqCst);
        pair_run(&line, pair, 2, 100_000);
        let two = (
            line.0[0].load(Ordering::SeqCst),
            line.0[1].load(Ordering::SeqCst),
        );
        if one != (1, 8) || two != (200_000, 0) {
            return Err(format!(
                "{}: carry {one:?} (want (1, 8)), two threads {two:?} (want (200000, 0))",
                pair.name()
            ));
        }
    }
    passed.push("cmpxchg16b loops: 4 forms carry and are exact with 2 threads".into());
    check_cas16_once()?;
    passed.push("cmpxchg16b single: 3 forms compare both halves".into());
    Ok(passed)
}

// ---------------------------------------------------------------------------------------------
// Alignment probe (D3: is the alignment path needed).
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum ProbeOp {
    Ldapr,
    Stlr,
    Ldar,
    Ldaddal,
    Casal,
    Swpal,
    Ldr,
    Str,
}

struct ProbeCase {
    name: &'static str,
    op: ProbeOp,
    width: u8,
    offset: usize,
    within_16: bool,
}

macro_rules! probe_cases {
    ($(($name:literal, $op:ident, $width:literal, $offset:literal)),* $(,)?) => {
        &[$(ProbeCase {
            name: $name,
            op: ProbeOp::$op,
            width: $width,
            offset: $offset,
            within_16: $offset % 16 + $width <= 16,
        }),*]
    };
}

/// Offsets inside a 64-byte aligned buffer: 0 aligned; 1 (2/4 bytes) and 4 (8 bytes) unaligned
/// inside one 16-byte quantity; 15, 13, 12 across a 16-byte boundary (bytes 15–16, 13–16, 12–19).
const PROBE_CASES: &[ProbeCase] = probe_cases![
    ("ldapr-x@0", Ldapr, 8, 0),
    ("ldapr-h@1", Ldapr, 2, 1),
    ("ldapr-w@1", Ldapr, 4, 1),
    ("ldapr-x@4", Ldapr, 8, 4),
    ("ldapr-h@15", Ldapr, 2, 15),
    ("ldapr-w@13", Ldapr, 4, 13),
    ("ldapr-x@12", Ldapr, 8, 12),
    ("stlr-x@0", Stlr, 8, 0),
    ("stlr-h@1", Stlr, 2, 1),
    ("stlr-w@1", Stlr, 4, 1),
    ("stlr-x@4", Stlr, 8, 4),
    ("stlr-h@15", Stlr, 2, 15),
    ("stlr-w@13", Stlr, 4, 13),
    ("stlr-x@12", Stlr, 8, 12),
    ("ldar-h@1", Ldar, 2, 1),
    ("ldar-w@1", Ldar, 4, 1),
    ("ldar-x@4", Ldar, 8, 4),
    ("ldar-h@15", Ldar, 2, 15),
    ("ldar-w@13", Ldar, 4, 13),
    ("ldar-x@12", Ldar, 8, 12),
    ("ldaddal-w@1", Ldaddal, 4, 1),
    ("ldaddal-x@4", Ldaddal, 8, 4),
    ("ldaddal-w@13", Ldaddal, 4, 13),
    ("ldaddal-x@12", Ldaddal, 8, 12),
    ("casal-w@1", Casal, 4, 1),
    ("casal-x@4", Casal, 8, 4),
    ("casal-w@13", Casal, 4, 13),
    ("casal-x@12", Casal, 8, 12),
    ("swpal-x@4", Swpal, 8, 4),
    ("swpal-x@12", Swpal, 8, 12),
    ("ldr-x@12", Ldr, 8, 12),
    ("str-x@12", Str, 8, 12),
];

const SIGILL: i32 = 4;
const SIGBUS: i32 = 10;
const SIGSEGV: i32 = 11;
const SIGNAL_EXIT_BASE: i32 = 100;

extern "C" fn exit_with_signal(signum: i32) {
    // SAFETY: `_exit` is async-signal-safe; the child has nothing to flush.
    unsafe { _exit(SIGNAL_EXIT_BASE + signum) }
}

#[repr(C, align(64))]
struct ProbeBuffer([u8; 128]);

/// # Safety
/// `address .. address + width` lies inside a live buffer of this thread.
unsafe fn probe_access(op: ProbeOp, width: u8, address: usize) -> u64 {
    let p = address as *mut u8;
    let mut value: u64 = 0x5a;
    // SAFETY: the caller guarantees the bytes; an alignment fault kills the (child) process.
    unsafe {
        match (op, width) {
            (ProbeOp::Ldapr, 2) => {
                std::arch::asm!("ldaprh {v:w}, [{p}]", v = out(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Ldapr, 4) => {
                std::arch::asm!("ldapr {v:w}, [{p}]", v = out(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Ldapr, _) => {
                std::arch::asm!("ldapr {v}, [{p}]", v = out(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Stlr, 2) => {
                std::arch::asm!("stlrh {v:w}, [{p}]", v = in(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Stlr, 4) => {
                std::arch::asm!("stlr {v:w}, [{p}]", v = in(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Stlr, _) => {
                std::arch::asm!("stlr {v}, [{p}]", v = in(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Ldar, 2) => {
                std::arch::asm!("ldarh {v:w}, [{p}]", v = out(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Ldar, 4) => {
                std::arch::asm!("ldar {v:w}, [{p}]", v = out(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Ldar, _) => {
                std::arch::asm!("ldar {v}, [{p}]", v = out(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Ldaddal, 4) => {
                std::arch::asm!("ldaddal {s:w}, {v:w}, [{p}]", s = in(reg) 1u64, v = out(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Ldaddal, _) => {
                std::arch::asm!("ldaddal {s}, {v}, [{p}]", s = in(reg) 1u64, v = out(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Casal, 4) => {
                std::arch::asm!("casal {s:w}, {t:w}, [{p}]", s = inout(reg) 0u64 => value, t = in(reg) 1u64, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Casal, _) => {
                std::arch::asm!("casal {s}, {t}, [{p}]", s = inout(reg) 0u64 => value, t = in(reg) 1u64, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Swpal, _) => {
                std::arch::asm!("swpal {s}, {v}, [{p}]", s = in(reg) 1u64, v = out(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Ldr, _) => {
                std::arch::asm!("ldr {v}, [{p}]", v = out(reg) value, p = in(reg) p, options(nostack))
            }
            (ProbeOp::Str, _) => {
                std::arch::asm!("str {v}, [{p}]", v = in(reg) value, p = in(reg) p, options(nostack))
            }
        }
    }
    value
}

/// The child side of the probe (`od-bench m1-order-probe <case>`): the exit code is 0 after the
/// access, `100 + signal` if the access raised SIGBUS, SIGSEGV or SIGILL, 2 for an unknown case.
pub fn probe_child(case: &str) -> i32 {
    let Some(case) = PROBE_CASES.iter().find(|c| c.name == case) else {
        return 2;
    };
    for signum in [SIGILL, SIGBUS, SIGSEGV] {
        // SAFETY: installs an async-signal-safe handler in this short-lived child.
        unsafe { signal(signum, exit_with_signal) };
    }
    let buffer = Box::new(ProbeBuffer([0; 128]));
    let address = buffer.0.as_ptr() as usize + case.offset;
    // SAFETY: offset + width <= 20 < 128: the bytes lie inside the buffer.
    black_box(unsafe { probe_access(case.op, case.width, address) });
    0
}

#[derive(Clone, Debug, Serialize)]
struct ProbeResult {
    case: &'static str,
    width_bytes: u8,
    offset: usize,
    within_16_byte_quantity: bool,
    outcome: String,
}

fn probe_outcome(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(0), _) => "ok".into(),
        (Some(code), _) if code == SIGNAL_EXIT_BASE + SIGBUS => "SIGBUS".into(),
        (Some(code), _) if code == SIGNAL_EXIT_BASE + SIGSEGV => "SIGSEGV".into(),
        (Some(code), _) if code == SIGNAL_EXIT_BASE + SIGILL => "SIGILL".into(),
        (Some(code), _) => format!("exit {code}"),
        (None, Some(signum)) => format!("killed by signal {signum}"),
        (None, None) => "unknown".into(),
    }
}

fn probe_section() -> Result<Vec<ProbeResult>, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    PROBE_CASES
        .iter()
        .map(|case| {
            let status = std::process::Command::new(&exe)
                .args(["m1-order-probe", case.name])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map_err(|error| format!("{}: {error}", case.name))?;
            Ok(ProbeResult {
                case: case.name,
                width_bytes: case.width,
                offset: case.offset,
                within_16_byte_quantity: case.within_16,
                outcome: probe_outcome(status),
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Litmus (correctness of the orders on this host).
// ---------------------------------------------------------------------------------------------

trait LitmusOrder {
    const NAME: &'static str;
    /// # Safety
    /// `p` is a live, 8-byte aligned word.
    unsafe fn store(p: *mut u64, value: u64);
    /// # Safety
    /// As [`Self::store`].
    unsafe fn load(p: *mut u64) -> u64;
}

macro_rules! litmus_order {
    ($ty:ident, $name:literal, $load:literal, $store:literal) => {
        struct $ty;
        impl LitmusOrder for $ty {
            const NAME: &'static str = $name;
            #[inline(always)]
            unsafe fn store(p: *mut u64, value: u64) {
                // SAFETY: the caller guarantees the word.
                unsafe { std::arch::asm!($store, v = in(reg) value, p = in(reg) p, options(nostack)) }
            }
            #[inline(always)]
            unsafe fn load(p: *mut u64) -> u64 {
                let value: u64;
                // SAFETY: the caller guarantees the word.
                unsafe { std::arch::asm!($load, v = out(reg) value, p = in(reg) p, options(nostack)) }
                value
            }
        }
    };
}

litmus_order!(LitmusC0, "c0_ldr_str", "ldr {v}, [{p}]", "str {v}, [{p}]");
litmus_order!(
    LitmusC1,
    "c1_ldapr_stlr",
    "ldapr {v}, [{p}]",
    "stlr {v}, [{p}]"
);
litmus_order!(
    LitmusC2,
    "c2_ldar_stlr",
    "ldar {v}, [{p}]",
    "stlr {v}, [{p}]"
);
litmus_order!(
    LitmusC3,
    "c3_ldr_dmb_ishld_dmb_ishst_str",
    "ldr {v}, [{p}]\ndmb ishld",
    "dmb ishst\nstr {v}, [{p}]"
);

/// The CMPXCHG16B form between the store and the load of SB+cmpxchg16b.
trait LitmusCas16 {
    const NAME: &'static str;
    /// # Safety
    /// `pair` is a live, 16-byte aligned pair.
    unsafe fn once(pair: *mut u64, expected: (u64, u64), new: (u64, u64)) -> (bool, (u64, u64));
}

macro_rules! litmus_cas16 {
    ($ty:ident, $name:literal, $once:ident) => {
        struct $ty;
        impl LitmusCas16 for $ty {
            const NAME: &'static str = $name;
            unsafe fn once(
                pair: *mut u64,
                expected: (u64, u64),
                new: (u64, u64),
            ) -> (bool, (u64, u64)) {
                // SAFETY: the caller guarantees the pair.
                unsafe { $once(pair, expected, new) }
            }
        }
    };
}

litmus_cas16!(CasNone, "none", cas16_once_llsc);
litmus_cas16!(CasCaspalC1, "caspal", cas16_once_caspal_c1);
litmus_cas16!(
    CasCaspalC3,
    "caspal_dmb_ish_on_failure",
    cas16_once_caspal_c3
);
litmus_cas16!(CasLlSc, "ldaxp_stlxp_writeback_dmb_ish", cas16_once_llsc);

/// A spin barrier of two threads (host atomics only).
struct Spin {
    count: AtomicU32,
    generation: AtomicU64,
}

impl Spin {
    fn new() -> Self {
        Self {
            count: AtomicU32::new(0),
            generation: AtomicU64::new(0),
        }
    }
    fn wait(&self) {
        let generation = self.generation.load(Ordering::SeqCst);
        if self.count.fetch_add(1, Ordering::SeqCst) == 1 {
            self.count.store(0, Ordering::SeqCst);
            self.generation.fetch_add(1, Ordering::SeqCst);
        } else {
            while self.generation.load(Ordering::SeqCst) == generation {
                std::hint::spin_loop();
            }
        }
    }
}

fn mix(round: u64, thread: u64) -> u64 {
    let mut x = round
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add((thread + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9));
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn spin_for(count: u64) {
    for _ in 0..count {
        std::hint::spin_loop();
    }
}

#[derive(Clone, Copy, Debug)]
enum Pattern {
    /// P0: x = 1; y = 1. P1: r0 = y; r1 = x. Forbidden by x86-TSO: (1, 0).
    Mp,
    /// P0: x = 1; r0 = y. P1: y = 1; r1 = x. (0, 0) is allowed by x86-TSO (store buffer).
    Sb,
    /// SB with `LDADDAL` on a private word between the store and the load. Forbidden: (0, 0).
    SbLock,
    /// SB whose store is `SWPAL` (XCHG). Forbidden: (0, 0).
    SbXchg,
    /// SB with a failing CMPXCHG16B (expected (1, 1) on a private pair (0, 0)) between the store
    /// and the load. Forbidden: (0, 0) (a LOCK CMPXCHG16B is a full fence also on failure).
    SbCas16,
    /// SB whose store is a successful CMPXCHG16B (`x` (0, 0) -> (1, 0)). Forbidden: (0, 0): the
    /// load must not pass the write of the locked operation.
    SbCas16Store,
}

impl Pattern {
    fn name(self) -> &'static str {
        match self {
            Self::Mp => "mp",
            Self::Sb => "sb",
            Self::SbLock => "sb+ldaddal",
            Self::SbXchg => "sb+swpal_store",
            Self::SbCas16 => "sb+cmpxchg16b_failing",
            Self::SbCas16Store => "sb+cmpxchg16b_store",
        }
    }
    /// The outcome x86-TSO forbids, if any.
    fn forbidden(self) -> Option<(usize, usize)> {
        match self {
            Self::Mp => Some((1, 0)),
            Self::Sb => None,
            Self::SbLock | Self::SbXchg | Self::SbCas16 | Self::SbCas16Store => Some((0, 0)),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
struct LitmusResult {
    pattern: &'static str,
    order: &'static str,
    cmpxchg16b: Option<&'static str>,
    rounds: u64,
    jitter: u64,
    /// `counts[r0][r1]`.
    counts: [[u64; 2]; 2],
    x86_forbidden_outcome: Option<[usize; 2]>,
    x86_forbidden_count: Option<u64>,
    sb_relaxed_count: Option<u64>,
    seconds: f64,
}

/// # Safety
/// `lock` is a live, 8-byte aligned word of this thread.
#[inline(always)]
unsafe fn locked_add(lock: *mut u64) {
    // SAFETY: the caller guarantees the word.
    unsafe {
        std::arch::asm!("ldaddal {s}, {o}, [{p}]", s = in(reg) 1u64, o = out(reg) _, p = in(reg) lock, options(nostack))
    }
}

/// # Safety
/// `p` is a live, 8-byte aligned word.
#[inline(always)]
unsafe fn exchange(p: *mut u64, value: u64) {
    // SAFETY: the caller guarantees the word.
    unsafe {
        std::arch::asm!("swpal {v}, {o}, [{p}]", v = in(reg) value, o = out(reg) _, p = in(reg) p, options(nostack))
    }
}

/// One thread's side of a round: the store (or exchange) to `mine`, the fence-like operation, the
/// load of `other`.
///
/// # Safety
/// `mine`, `other`, `lock` are live words; `mine` and `lock` are 16-byte aligned pairs, `lock` is
/// private to the thread.
#[inline(always)]
unsafe fn sb_side<O: LitmusOrder, C: LitmusCas16>(
    pattern: Pattern,
    mine: *mut u64,
    other: *mut u64,
    lock: *mut u64,
) -> u64 {
    // SAFETY: the caller guarantees the words.
    unsafe {
        match pattern {
            Pattern::Sb | Pattern::Mp => O::store(mine, 1),
            Pattern::SbLock => {
                O::store(mine, 1);
                locked_add(lock);
            }
            Pattern::SbXchg => exchange(mine, 1),
            Pattern::SbCas16 => {
                O::store(mine, 1);
                black_box(C::once(lock, (1, 1), (2, 2)));
            }
            Pattern::SbCas16Store => {
                black_box(C::once(mine, (0, 0), (1, 0)));
            }
        }
        O::load(other)
    }
}

fn litmus<O: LitmusOrder, C: LitmusCas16>(
    pattern: Pattern,
    rounds: u64,
    jitter: u64,
) -> LitmusResult {
    let lines: Vec<Line> = (0..2 * LITMUS_SLOTS + 2).map(|_| Line::new()).collect();
    let (spin, result) = (Spin::new(), AtomicU64::new(0));
    let jitter = jitter.max(1);
    set_qos();
    let started = Instant::now();
    let counts = std::thread::scope(|scope| {
        let (lines, spin, result) = (&lines, &spin, &result);
        let other = scope.spawn(move || {
            set_qos();
            let lock = lines[2 * LITMUS_SLOTS + 1].word();
            for round in 0..rounds {
                let slot = (round as usize) % LITMUS_SLOTS;
                let (x, y) = (lines[2 * slot].word(), lines[2 * slot + 1].word());
                spin.wait();
                spin_for(mix(round, 1) % jitter);
                // SAFETY: `x`, `y`, `lock` are words of `lines`, alive for the scope; `lock` is
                // the private 128-byte aligned line of this thread.
                let r1 = unsafe {
                    match pattern {
                        Pattern::Mp => {
                            let r = O::load(y);
                            (r << 1) | O::load(x)
                        }
                        _ => sb_side::<O, C>(pattern, y, x, lock),
                    }
                };
                result.store(r1, Ordering::SeqCst);
                spin.wait();
            }
        });
        let mut counts = [[0u64; 2]; 2];
        let lock = lines[2 * LITMUS_SLOTS].word();
        for round in 0..rounds {
            let slot = (round as usize) % LITMUS_SLOTS;
            let (x, y) = (lines[2 * slot].word(), lines[2 * slot + 1].word());
            lines[2 * slot].0[0].store(0, Ordering::SeqCst);
            lines[2 * slot + 1].0[0].store(0, Ordering::SeqCst);
            spin.wait();
            spin_for(mix(round, 0) % jitter);
            // SAFETY: as above.
            let r0 = unsafe {
                match pattern {
                    Pattern::Mp => {
                        O::store(x, 1);
                        O::store(y, 1);
                        0
                    }
                    _ => sb_side::<O, C>(pattern, x, y, lock),
                }
            };
            spin.wait();
            let r1 = result.load(Ordering::SeqCst);
            match pattern {
                Pattern::Mp => counts[(r1 >> 1).min(1) as usize][(r1 & 1) as usize] += 1,
                _ => counts[r0.min(1) as usize][r1.min(1) as usize] += 1,
            }
        }
        let _ = other.join();
        counts
    });
    let forbidden = pattern.forbidden();
    LitmusResult {
        pattern: pattern.name(),
        order: O::NAME,
        cmpxchg16b: matches!(pattern, Pattern::SbCas16 | Pattern::SbCas16Store).then_some(C::NAME),
        rounds,
        jitter,
        counts,
        x86_forbidden_outcome: forbidden.map(|(a, b)| [a, b]),
        x86_forbidden_count: forbidden.map(|(a, b)| counts[a][b]),
        sb_relaxed_count: matches!(pattern, Pattern::Sb).then_some(counts[0][0]),
        seconds: started.elapsed().as_secs_f64(),
    }
}

fn litmus_section(settings: &Settings, only_mp: bool) -> Vec<LitmusResult> {
    let (r, j) = (settings.rounds, settings.jitter);
    let mut out = vec![
        litmus::<LitmusC0, CasNone>(Pattern::Mp, r, j),
        litmus::<LitmusC1, CasNone>(Pattern::Mp, r, j),
        litmus::<LitmusC2, CasNone>(Pattern::Mp, r, j),
        litmus::<LitmusC3, CasNone>(Pattern::Mp, r, j),
    ];
    if !only_mp {
        out.extend([
            litmus::<LitmusC0, CasNone>(Pattern::Sb, r, j),
            litmus::<LitmusC1, CasNone>(Pattern::Sb, r, j),
            litmus::<LitmusC2, CasNone>(Pattern::Sb, r, j),
            litmus::<LitmusC3, CasNone>(Pattern::Sb, r, j),
            litmus::<LitmusC1, CasNone>(Pattern::SbLock, r, j),
            litmus::<LitmusC2, CasNone>(Pattern::SbLock, r, j),
            litmus::<LitmusC3, CasNone>(Pattern::SbLock, r, j),
            litmus::<LitmusC1, CasNone>(Pattern::SbXchg, r, j),
            litmus::<LitmusC2, CasNone>(Pattern::SbXchg, r, j),
            litmus::<LitmusC3, CasNone>(Pattern::SbXchg, r, j),
            litmus::<LitmusC1, CasCaspalC1>(Pattern::SbCas16, r, j),
            litmus::<LitmusC1, CasLlSc>(Pattern::SbCas16, r, j),
            litmus::<LitmusC2, CasCaspalC1>(Pattern::SbCas16, r, j),
            litmus::<LitmusC2, CasLlSc>(Pattern::SbCas16, r, j),
            litmus::<LitmusC3, CasCaspalC3>(Pattern::SbCas16, r, j),
            litmus::<LitmusC3, CasLlSc>(Pattern::SbCas16, r, j),
            litmus::<LitmusC1, CasCaspalC1>(Pattern::SbCas16Store, r, j),
            litmus::<LitmusC1, CasLlSc>(Pattern::SbCas16Store, r, j),
            litmus::<LitmusC2, CasCaspalC1>(Pattern::SbCas16Store, r, j),
            litmus::<LitmusC2, CasLlSc>(Pattern::SbCas16Store, r, j),
            litmus::<LitmusC3, CasCaspalC3>(Pattern::SbCas16Store, r, j),
            litmus::<LitmusC3, CasLlSc>(Pattern::SbCas16Store, r, j),
        ]);
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Report and command line.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
struct Features {
    lse: bool,
    lse2: bool,
    rcpc: bool,
    rcpc2: bool,
}

#[derive(Debug, Serialize)]
struct Report {
    schema: u32,
    experiment: &'static str,
    plan: &'static str,
    process_run: u8,
    quick: bool,
    sections: Vec<String>,
    host: super::HostMetadata,
    features: Features,
    sysctl: Vec<(String, String)>,
    qos: String,
    binary_sha256: String,
    model: Model,
    preflight: Vec<String>,
    access: Vec<Comparison>,
    rmw: Vec<Comparison>,
    cmpxchg16b: Vec<Comparison>,
    probe: Vec<ProbeResult>,
    litmus: Vec<LitmusResult>,
    pairs: usize,
    target_sample_ns: u128,
    min_side_total_ns: u128,
    seconds: f64,
    notes: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
struct Model {
    guest_instructions_per_body: u64,
    accesses_per_body: u64,
    loads_per_body: u64,
    stores_per_body: u64,
    bodies_between_flag_accesses: u64,
    table_bytes: [usize; 2],
    tlb_entries: usize,
    kick_check_every_guest_instructions: u64,
    cmpxchg16b_stores_in_flight: u64,
}

fn sysctl_values() -> Vec<(String, String)> {
    [
        "machdep.cpu.brand_string",
        "hw.cachelinesize",
        "hw.perflevel0.physicalcpu",
        "hw.perflevel1.physicalcpu",
        "hw.perflevel0.l1dcachesize",
        "hw.perflevel0.l2cachesize",
        "hw.optional.arm.FEAT_LSE",
        "hw.optional.arm.FEAT_LSE2",
        "hw.optional.arm.FEAT_LRCPC",
        "hw.optional.arm.FEAT_LRCPC2",
        "kern.osproductversion",
        "kern.osversion",
    ]
    .iter()
    .map(|name| {
        let value = std::process::Command::new("sysctl")
            .args(["-n", name])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .unwrap_or_else(|| "unavailable".into());
        ((*name).to_owned(), value)
    })
    .collect()
}

const SECTIONS: [&str; 6] = [
    "access",
    "rmw",
    "cmpxchg16b",
    "probe",
    "litmus",
    "litmus-mp",
];

/// `od-bench m1-order [--process-run 1..3] [--output PATH] [--quick] [--rounds N] [--jitter N]
/// [--only access,rmw,cmpxchg16b,probe,litmus,litmus-mp]`.
pub fn main_with_args(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (mut process_run, mut output, mut quick) = (1u8, None::<String>, false);
    let (mut rounds, mut jitter) = (None::<u64>, 4u64);
    let mut only: Vec<String> = SECTIONS[..5].iter().map(|s| (*s).to_owned()).collect();
    let mut iter = args.iter();
    while let Some(argument) = iter.next() {
        let mut value = || iter.next().ok_or(format!("{argument} needs a value"));
        match argument.as_str() {
            "--process-run" => process_run = value()?.parse()?,
            "--output" => output = Some(value()?.clone()),
            "--quick" => quick = true,
            "--rounds" => rounds = Some(value()?.parse::<f64>()? as u64),
            "--jitter" => jitter = value()?.parse()?,
            "--only" => only = value()?.split(',').map(str::to_owned).collect(),
            other => return Err(format!("m1-order: unknown argument {other}").into()),
        }
    }
    if !(1..=3).contains(&process_run) {
        return Err("--process-run must be 1..=3".into());
    }
    if let Some(unknown) = only.iter().find(|s| !SECTIONS.contains(&s.as_str())) {
        return Err(format!("--only: unknown section {unknown}").into());
    }
    let features = Features {
        lse: std::arch::is_aarch64_feature_detected!("lse"),
        lse2: std::arch::is_aarch64_feature_detected!("lse2"),
        rcpc: std::arch::is_aarch64_feature_detected!("rcpc"),
        rcpc2: std::arch::is_aarch64_feature_detected!("rcpc2"),
    };
    if !(features.lse && features.lse2 && features.rcpc) {
        return Err(format!("the host lacks LSE, LSE2 or LRCPC: {features:?}").into());
    }
    let qos = format!(
        "USER_INTERACTIVE for the main and every worker thread (pthread_set_qos_class_self_np: main {})",
        set_qos()
    );
    let rounds = rounds.unwrap_or(if quick { 200_000 } else { 100_000_000 });
    let settings = if quick {
        Settings::quick(rounds, jitter)
    } else {
        Settings::full(rounds, jitter)
    };
    let started = Instant::now();
    let has = |name: &str| only.iter().any(|s| s == name);
    let preflight = preflight()?;
    let access = if has("access") {
        access_section(&settings)?
    } else {
        Vec::new()
    };
    let rmw = if has("rmw") {
        rmw_section(&settings)?
    } else {
        Vec::new()
    };
    let cmpxchg16b = if has("cmpxchg16b") {
        pair_section(&settings)?
    } else {
        Vec::new()
    };
    let probe = if has("probe") {
        probe_section()?
    } else {
        Vec::new()
    };
    let litmus = if has("litmus") || has("litmus-mp") {
        litmus_section(&settings, !has("litmus"))
    } else {
        Vec::new()
    };
    let mut host = super::HostMetadata::current();
    let sysctl = sysctl_values();
    if let Some((_, brand)) = sysctl.first() {
        host.cpu_model = brand.clone();
    }
    let report = Report {
        schema: 2,
        experiment: "m1-turbo-order",
        plan: "work/s7-32/smp/plan-smp.md M1-0-2 with the coordinator's review of M1-0",
        process_run,
        quick,
        sections: only,
        host,
        features,
        sysctl,
        qos,
        binary_sha256: od_testkit::sha256_hex(&std::fs::read(std::env::current_exe()?)?),
        model: Model {
            guest_instructions_per_body: BODY_GUEST_INSTRUCTIONS,
            accesses_per_body: BODY_ACCESSES,
            loads_per_body: BODY_LOADS,
            stores_per_body: BODY_STORES,
            bodies_between_flag_accesses: INNER_BODIES,
            table_bytes: [Table::L1.bytes(), Table::Big.bytes()],
            tlb_entries: TLB_ENTRIES,
            kick_check_every_guest_instructions: 8,
            cmpxchg16b_stores_in_flight: 8,
        },
        preflight,
        access,
        rmw,
        cmpxchg16b,
        probe,
        litmus,
        pairs: settings.pairs,
        target_sample_ns: settings.target_sample.as_nanos(),
        min_side_total_ns: settings.min_side_total.as_nanos(),
        seconds: started.elapsed().as_secs_f64(),
        notes: vec![
            "Paired samples alternate the order of baseline and candidate; ratios are candidate/baseline per pair.",
            "ns per unit is the wall time of a sample divided by the units one thread executes (both threads run the same count).",
            "Access kernels: 40 guest instructions per body (20 accesses: 12 loads, 8 stores) through the software TLB; C0/C3 use the register-offset form of today's templates, C1/C2 one more add ([Xn] only).",
            "Profiles: alu (serial a/b chain and loop-carried offset chain), ind (no serial chains), state (guest register file loads/stores).",
            "Tables: l1_64k (16 pages, fits L1), big_4m (1024 pages, out of L1).",
            "CMPXCHG16B: 8 stores of the order in flight before every attempt; units are successful increments.",
            "Probe outcomes are those of EL0 on this host (SCTLR_EL1.A/nAA as macOS sets them), not an architectural guarantee.",
            "A litmus result is evidence on this host only; sufficiency of an order comes from the Arm ARM text (MEMORY_MODEL).",
        ],
    };
    let mut bytes = serde_json::to_vec_pretty(&report)?;
    bytes.push(b'\n');
    match output {
        Some(path) => std::fs::write(path, bytes)?,
        None => print!("{}", String::from_utf8(bytes)?),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_order_computes_the_values_of_c0_in_every_profile_and_table() {
        for table in Table::ALL {
            for profile in Profile::ALL {
                let reference = access_fingerprint(Order::C0, profile, table, 2);
                assert_eq!(
                    reference.3, 0,
                    "c0 {profile:?} {table:?} left by the miss path"
                );
                assert_ne!(reference.2, 0, "the stores reached the table");
                for order in Order::ALL {
                    assert_eq!(
                        access_fingerprint(order, profile, table, 2),
                        reference,
                        "{order:?} {profile:?} {table:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_big_table_is_used_whole() {
        let mut lane = Lane::new(Table::Big);
        let args = lane.args(None);
        let mut regs: Regs = [0, 1, 3, 5, 7];
        // 17 outer iterations = 17000 stores 264 bytes apart: more than one sweep of 4 MiB.
        // SAFETY: the lane lives until the end of the test.
        assert_eq!(unsafe { kernel_c0_alu(&args, 17, &mut regs) }, 0);
        let touched_pages = lane
            .data
            .chunks(512)
            .filter(|page| page.iter().any(|word| *word != 0))
            .count();
        assert_eq!(touched_pages, 1024);
    }

    #[test]
    fn a_tlb_miss_leaves_by_the_miss_path() {
        let mut lane = Lane::new(Table::L1);
        lane.tlb.iter_mut().for_each(|word| *word = u64::MAX);
        let args = lane.args(None);
        let mut regs: Regs = [0; 5];
        for profile in Profile::ALL {
            for order in Order::ALL {
                // SAFETY: the lane lives until the end of the test; the first access misses.
                assert_eq!(unsafe { order.kernel(profile)(&args, 1, &mut regs) }, 1);
            }
        }
    }

    #[test]
    fn the_atomic_rmws_and_pairs_lose_no_update_and_the_pairs_carry() {
        let checks = preflight().expect("preflight");
        assert_eq!(checks.len(), 4, "{checks:?}");
    }

    #[test]
    fn a_cmpxchg16b_that_differs_only_in_the_high_half_fails() {
        check_cas16_once().expect("cmpxchg16b compares both halves");
    }

    #[test]
    fn a_short_litmus_run_counts_every_round() {
        for pattern in [
            Pattern::Mp,
            Pattern::Sb,
            Pattern::SbLock,
            Pattern::SbXchg,
            Pattern::SbCas16,
            Pattern::SbCas16Store,
        ] {
            let result = litmus::<LitmusC3, CasCaspalC3>(pattern, 2000, 4);
            assert_eq!(
                result.counts.iter().flatten().sum::<u64>(),
                2000,
                "{pattern:?}"
            );
        }
    }

    #[test]
    fn the_probe_cases_are_named_once_and_lie_in_the_buffer() {
        for (index, case) in PROBE_CASES.iter().enumerate() {
            assert!(case.offset + usize::from(case.width) <= 20, "{}", case.name);
            assert!(
                PROBE_CASES[..index].iter().all(|c| c.name != case.name),
                "{}",
                case.name
            );
        }
        assert_eq!(probe_child("no-such-case"), 2);
    }

    #[test]
    fn the_summary_interpolates_quartiles() {
        let s = summary(&[4.0, 1.0, 3.0, 2.0, 5.0]);
        assert_eq!(
            (s.min, s.p25, s.median, s.p75, s.max),
            (1.0, 2.0, 3.0, 4.0, 5.0)
        );
        assert_eq!(summary(&[1.0, 2.0]).median, 1.5);
    }
}
