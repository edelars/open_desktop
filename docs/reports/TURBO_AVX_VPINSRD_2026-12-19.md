# VEX.128 VPINSRD interpreter slice — 2026-12-19

## Scope

Implemented `VPINSRD xmm, xmm, r/m32, imm8` in the long-mode decoder and general
interpreter step. The decoder accepts VEX map `0F3A`, `pp=66`, `W=0`, `L=0`,
parses the `vvvv` merge source and R/B register extensions, and rejects reserved
W/L forms. Register and memory `r/m32` paths are supported. The executor gates
OSXSAVE, XCR0.SSE and SSE state before reading the source, selects the DWORD lane
using `imm8[1:0]`, clears the destination YMM-high half, and commits destination
and RIP after a successful memory read.

The Turbo dispatcher deliberately uses its existing general-step fallback. No
JIT template, instrumentation, benchmark, or performance claim is part of this
change.

## Directed verification

- `vpinsrd_register_extends_registers_merges_vvvv_and_zeroes_upper`: destination
  XMM9, merge XMM10, and source R12D validate VEX.R, VEX.B, vvvv, lane 3, and
  YMM-high clearing.
- `vpinsrd_memory_uses_r13_and_commits_only_after_read`: `[r13]`, immediate lane
  1, and failed source read validate addressing, lane merge, and no partial
  architectural commit.
- `vpinsrd_rejects_reserved_w_and_l_encodings`: invalid W/L decode.
- `vpinsrd_checks_xcr0_before_memory_access_or_state_commit`: missing XCR0.SSE
  produces #UD before an intentionally invalid memory address is accessed.
- `vex_pinsrd_uses_general_step_and_matches_the_reference`: Turbo differential
  harness compares randomized register/memory forms to the reference and
  requires fallback rather than JIT admission.

## Results

Passed:

```text
cargo test --offline -p od-isa --test turbo_avx vpinsrd -- --nocapture
4 passed

cargo test --offline -p od-machine vex_pinsrd_uses_general_step_and_matches_the_reference -- --nocapture
1 passed
```

`cargo fmt --all` and `cargo fmt --all -- --check` completed. The workspace check
`cargo check --workspace --all-targets --offline` passed. Builds reported existing
unrelated warnings in `od-isa`, `od-machine`, host, and firmware.

## ISSUE-861 relation and limits

The earlier run recorded opcode `0x22` but no RIP or instruction bytes. That is
consistent with the newly supported opcode family but does not establish that
the guest instruction was VPINSRD or that this caused the SIGSEGV. The issue
remains open. For the original CPL3 #PF site, use the existing
`--page-fault-signature` diagnostic to capture the matching fault-time RIP and
instruction bytes. Reserve `--stop-snapshot` for an applicable non-clean
terminal stop from the native runner; it is skipped when the guest ends with a
clean Shutdown. Rerun the relevant Geekbench Multi section only after independent
review and required checks.

## CPUID dispatch consistency correction

Static inspection of `work/debian-bench/geekbench/geekbench_x86_64` (SHA-256
`b5e4ca20ed954cd8fc88a9225c74e3fc30ff5fca16aba2447d73af406123e6fa`) found the
following dispatch path; the binary was not executed:

- `convolution_2d_prepare` at `0x4f6f1c` calls `is_avxvnni_available()` and, when true,
  constructs `AVXVNNI_WeightsHandler`; otherwise it checks `is_avx2_available()`.
- `CPUFeatures::get_avxvnni()` at `0x5e85e0` requires `xcr0_bitcheck(0x6)`, max basic
  leaf at least 7, and CPUID.07H:1 EAX[4]. It does not require AVX2 CPUID.07H:0 EBX[5].
- The chosen handler calls `gemmNT_lowp_avxvnni` at `0x5445e0`. Its body includes
  VEX AVX-VNNI `VPDPBUSDS` and AVX2 `VPBROADCASTD` (`c4 62 7d 58 e0`). It also
  contains VEX.128 `VPINSRD`, an AVX instruction supported by the interpreter slice
  above; this form is separate from the AVX2 requirement. AVX-VNNI availability alone
  therefore does not cover the function's full ISA requirements.

The 4-vCPU unified Windows runner configures `OdX8664V2Windows`. That profile reports
CPUID.07H:0 EBX=`0x20000108` (BMI1/BMI2/SHA; AVX2 bit 5 clear), and leaf 7.1 EAX now
reports zero. CPUID.1 declares XSAVE, OSXSAVE, AVX; leaf 0xD describes x87/SSE/YMM
state. The AVX-VNNI predicate's XCR0 mask `0x6` requires SSE and YMM state enabled.
This change withholds the AVX-VNNI bit so Geekbench cannot choose this AVX2-dependent
handler under the current profile. It does not advertise AVX2 or prove the original
ISSUE-861 fault was caused by this dispatch; the issue remains open pending a replay
using `--page-fault-signature` for the CPL3 #PF. Use `--stop-snapshot` only for an
applicable non-clean terminal stop from the native runner.

Directed profile contract verification after this change:

```text
cargo test --offline -p od-isa --test s2_57_cpuid_windows
19 passed, 0 failed

cargo fmt --all -- --check
passed

cargo check --workspace --all-targets --offline
passed
```

The compiler emitted existing warnings in unrelated `od-isa`, firmware, host, and
machine code. No Geekbench execution or performance claim is included.

## Bounded gate replay — 2026-12-20

Run artifacts are in `work/debian-bench/runs/20261220-012649-firmware-geekbench-4vcpu/`.
This was an incomplete, right-censored run stopped by the host before the observed
HDR interval from run1 would ordinarily have completed. It is not evidence of a guest
hang or fault-free success.

- Firmware path, Geekbench mode, 4 vCPUs, runner profile `debug`, and budget
  `6000000000000` are recorded in `summary.json`. The runner
  `tools/bench/multicore_asset_runner.py` hash was
  `031ad3372b3e36bfd93b145cb4e7d790f1af3d1a1bdeb478b8a9a9f5f29f1479`.
  The preceding gate setup used `OD_SECTION_RUNNER=target/release/od-runner`,
  SHA-256 `82e63d5a6d10ea04d26f14a1858ff996c1be304943a20203e9b8d24bb4d1a494`.
- Host: Apple M3 Max, macOS 26.7.4. The observation header recorded UID 501 and
  nice `-5`. Kernel SHA-256 was
  `14159c607ad9762133db41e479dafecde1d6a5fe715a8d65d292a3262e4b6bed`; initrd
  SHA-256 was `18050198f6ac9df563c293df475a70fe1e704f6e6a8f42717e456789189bc2a6`.
  The configured page-fault signature was
  `410fb64610a8010f85f9feffff`.
- The observation reached Single-Core through HDR (marker 14 at 2993.122 seconds).
  The host sent TERM at approximately 3590.661241 seconds, 597.539063 seconds after HDR
  began. In run1, HDR ran from 2918.537521 to 3887.249360 seconds (968.711840 seconds), so
  run2 was stopped about 371.172777 seconds short of that observed HDR duration. No later
  section marker was recorded, so run2 did not reach Multi-Core. The observation
  wrapper subsequently recorded its child process exit as `natural_exit`, but the
  guest was not observed to exit cleanly: summary exit was 143 and `completed=false`.
- Summary: wall time 3590.749 seconds, exit 143, `completed=false`, no stop kind or
  detail, `retired=null`, no Geekbench score lines, and console SHA-256 equal to the
  empty-content digest. The observation wrapper records runner exit `-15` after the
  external host TERM; this is not a guest completion status.

For comparison, run1 (`work/debian-bench/runs/20261219-233721-firmware-geekbench-4vcpu`)
reached the target Multi-Core Asset Compression marker. Its observation timeline from
HDR onward was:

| Marker | Section | Observed time (s) |
| ---: | --- | ---: |
| 14 | Single-Core HDR | 2918.538 |
| 15 | Single-Core Photo Filter | 3887.249 |
| 16 | Single-Core Ray Tracer | 4449.782 |
| 17 | Single-Core Structure from Motion | 4761.567 |
| 18 | Multi-Core heading | 5747.101 |
| 19 | Multi-Core File Compression | 5747.101 |
| 20 | Multi-Core Navigation | 5812.180 |
| 21 | Multi-Core HTML5 Browser | 5829.854 |
| 22 | Multi-Core PDF Renderer | 5849.635 |
| 23 | Multi-Core Photo Library | 5918.464 |
| 24 | Multi-Core Clang | 6054.779 |
| 25 | Multi-Core Text Processing | 6256.921 |
| 26 | Multi-Core Asset Compression | 6294.597 |

The bounded gate reliability evidence is therefore one run reaching the target Multi-Core
section plus one incomplete repeat censored during Single-Core HDR. Neither the censored
run nor this pair proves fault-free stability, and run2 has no score. A stop snapshot is
useful only when the native runner ends on a non-clean terminal stop; it is skipped for
clean Shutdown, including the normal host-SIGTERM stop path, and cannot capture an
application #PF followed by guest Shutdown. Use the existing page-fault-signature hook
for that CPL3 fault. For the CPUID gate, the next evidence is a run that reaches the
target Multi-Core section or an applicable non-clean terminal diagnostic.

## Full workload replay — 2026-12-20

Run artifacts are in `work/debian-bench/runs/20261220-024804-firmware-geekbench-4vcpu/`.
The run used the release native runner
`82e63d5a6d10ea04d26f14a1858ff996c1be304943a20203e9b8d24bb4d1a494`, firmware
`3e5c0db8bd22ff41da28ee4cc5aa5b639da4e34f43c92431b520b7826c9e7887`, rootfs input
`a012fe776c4889069061d895f49ec1203655778513c60930bf0b87e01fa4c86d`, kernel
`14159c607ad9762133db41e479dafecde1d6a5fe715a8d65d292a3262e4b6bed`, initrd
`18050198f6ac9df563c293df475a70fe1e704f6e6a8f42717e456789189bc2a6`, and guest
Geekbench ELF `b5e4ca20ed954cd8fc88a9225c74e3fc30ff5fca16aba2447d73af406123e6fa`.
Host was Apple M3 Max/macOS 26.7.4, 4 vCPUs, UID 501, nice `-5`, instruction budget
`6000000000000`. The optional host cap was set to 10800 seconds and was not hit.

COM1 contains all 16 Single-Core and all 16 Multi-Core workload start markers. The native
runner then exited 0 with `Shutdown`; summary records 8629.871 host seconds and
`retired=5819844485725`. Geekbench failed its final upload with
`unable to resolve host browser.geekbench.com` and printed
`ODBENCH-END mode=geekbench seconds=6034 status=255`. Summary has `completed=false` and
no score lines. This proves the run reached all workload markers, but it is not a valid
Geekbench score sample and supports no score or performance claim. This full run did not
record per-section wall intervals.

One non-score Multi-Core Asset Compression interval is available from the earlier bounded
observer run1 (`20261219-233721-firmware-geekbench-4vcpu`) with the same native runner
SHA: marker 26 began at 6294.596968416 seconds and the next Object Detection marker at
6435.373064958 seconds, an observed interval of 140.776096542 seconds. This is one
section-latency observation, not a score or a robust range.

The original plan after the first observation was to collect two more bounded
Asset Compression A-window observations with the safe profile. Astra's updated decision
is that these two measurements are enough to enter a narrow prototype/ABBA gate. They
do not localize time to GEMM lowp: each interval covers the entire Multi-Core Asset
Compression section. No hotspot attribution or performance claim follows from these
section timings. The failed-upload run is not used as a performance result.

## Second bounded Asset Compression A-window — 2026-12-20

Run artifacts are in `work/debian-bench/runs/20261220-051813-firmware-geekbench-4vcpu/`.
The observer summary records firmware path, Geekbench mode, 4 vCPUs, budget
`6000000000000`, page-fault signature `410fb64610a8010f85f9feffff`, Apple M3
Max/macOS 26.7.4, and no configured host timeout. UID 501 and nice `-5` are recorded
in the observation header/launch event.
The benchmark wrapper script SHA-256 was
`031ad3372b3e36bfd93b145cb4e7d790f1af3d1a1bdeb478b8a9a9f5f29f1479`; observed native
runner SHA-256 was `82e63d5a6d10ea04d26f14a1858ff996c1be304943a20203e9b8d24bb4d1a494`.
The firmware, kernel, initrd and Geekbench ELF hashes were respectively
`3e5c0db8bd22ff41da28ee4cc5aa5b639da4e34f43c92431b520b7826c9e7887`,
`14159c607ad9762133db41e479dafecde1d6a5fe715a8d65d292a3262e4b6bed`,
`18050198f6ac9df563c293df475a70fe1e704f6e6a8f42717e456789189bc2a6`, and
`b5e4ca20ed954cd8fc88a9225c74e3fc30ff5fca16aba2447d73af406123e6fa`.

The observer marked Multi-Core Asset Compression at monotonic
6376444418875 ns (6376.444418875 s), then the next Object Detection marker at
6515245135416 ns (6515.245135416 s). The interval is exactly
138800716541 ns (138.800716541 s). The observer recorded
`reason=next_running`, `final_valid=true`, native runner exit `-15`, and wrapper
exit 143/`completed=false`: it deliberately stopped after the next marker, with a
valid bounded section observation. This is not a full run or score sample.

The two non-score A-window observations are 140.776096542 s and 138.800716541 s, a
1.4% difference. They are section-latency observations, not Geekbench scores, and do not
show that GEMM lowp is the hotspot. Astra approved using them to gate a narrowly scoped
prototype/ABBA measurement, with the section marker delta as the comparison metric.
Each marker delta covers the entire Multi-Core Asset Compression section, not GEMM-lowp
execution time.
