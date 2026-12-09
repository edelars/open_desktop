# S2-37: the exact fast lane of binary32 `Add`/`Sub`/`Mul` (ISSUE-839 follow-up)

## What changed

`crates/od-isa/src/sse_fp.rs` gained an integer-only fast lane for the binary32
`Add`/`Sub`/`Mul` elements under the default MXCSR policy (round-to-nearest
ties even, DAZ clear, finite operands). It reproduces the model path
(`Binary32::add_raw_result`/`subtract_raw_result`/`multiply_raw_result`) bit
for bit — the bits, the MXCSR pre-flags (DE), overflow/tiny classification,
the bounded `inexact` of the denormal re-round and `unbounded_inexact` — using
u64/u128 integer arithmetic on the 24-bit significands instead of the generic
normalize-align-round pipeline. Everything else (`Div`, `Sqrt`, `Min`, `Max`,
other rounding modes, DAZ, non-finite operands) returns `None` and the model
path runs unchanged.

## Why (the measured motivation)

Two `sample`(1) snapshots of the release `od-runner` running the Debian
Geekbench guest (firmware path, one vCPU, the ISSUE-837 state):

- before: `step_sse_fp_arith` ≈ 50% of the interpreter samples of the
  FP-heavy sections (`Asset Compression` sat in `sse_fp::arith` →
  `binary_float` round/align helpers);
- after the fast lane: `step_sse_fp_arith` ≈ 7% of the interpreter samples,
  with the remaining interpreter time spread over the other SSE handlers
  (`step_sse41`, `step_sse2_int`, MMX, logic/permute, moves).

## The lane-level measurement (this change)

`cargo test --release -p od-isa --lib bench_fast_lane32 -- --ignored
--nocapture` (Apple M3 Max, release): a fixed 16-operand set rotated through
`Add`/`Sub`/`Mul`, two seconds per path:

- fast lane: **4.6 ns/lane**;
- model path: **11.5 ns/lane**.

The fast lane is 2.5× the model path on the lane call itself. The end-to-end
guest measurement (the Debian Geekbench sample, 1/2/4 vCPU) was skipped by
user decision on 2026-12-09, so the effect on the full run is a hypothesis
supported by the two snapshots above, not a recorded sample.

## Correctness checks

- `sse_fp::tests`: the fast lane is compared lane-for-lane with the generated
  model path (`arith_lane32_slow`) on a boundary operand set (24 values × 3
  operations, all pairs) and on 60 000 random finite operand pairs, plus the
  refusal gates (other rounding modes, DAZ, non-finite operands, `Div`,
  `Sqrt`, `Min`, `Max`) and random MXCSR flag/mask combinations in 0..0x3ff.
- The model path itself is pinned by the S2-37/S2-38 suites against the
  recorded reference data; all of them pass with the fast lane in place
  (`s2_37_cvt_int`, `s2_37_fp_arith`, `s2_38_logic_permute`, `s2_39_*`,
  `s2_54_*`, `s2_55_*`).
- `od-isa --lib`: 2802 passed.

## Known unrelated failure

`c1_cpl0_baseline` (`cpl0_outcomes_match_the_recorded_baseline`) fails
identically when the fast lane is bypassed (checked by temporarily routing
`arith_lane32` to the model path: the differing groups and the encodings counts
do not change): the recorded baseline is from `d3da9c5` (2026-12-05) and the
committed MMX/SSE/IRETQ helper work since then changed the CPL0 set.
Regenerating the baseline is a separate slice.
