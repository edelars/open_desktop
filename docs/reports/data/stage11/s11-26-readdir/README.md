# S11-26 readdir performance slice (ISSUE-656(3))

Status: test-only algorithm comparison; **no production implementation or contract decision**.

## Host and build

- Captured on 2026-11-29, macOS 26.7.1, Darwin 25.6.0, `arm64`, kernel build `RELEASE_ARM64_T6031`.
- `rustc 1.99.0 (b940084d7 2026-09-28)`.
- Rust test profile: release, `opt-level=3`, `lto=fat`, `codegen-units=1` (project release profile). The follow-up lib-test build took 24m35s.
- Temp fixtures were created by `std::env::temp_dir()` on `/dev/disk2s5`, mounted at `/System/Volumes/Data`. `diskutil info` was unavailable in the execution sandbox, so filesystem type and hardware model were not independently identified. The volume reported 99% capacity during the run, with 10 GiB free.
- Each timed test process asserted `getuid() != 0` and `getpriority(PRIO_PROCESS, 0) == -5`; external `ps` confirmed UID 501 and NI -5 during the run.
- CPU model, full-run system load, RSS/peak memory, and actual metadata syscall counts were not captured. Fixtures contained ordinary files; metadata/error cases below are functional parity tests, not timing cases.

## Variants and workload

`service_sort` invokes real `SharedFolder::readdir`. `test_select` uses a test-only wrapper that performs the same page-size validation, path parsing, directory opening, fresh enumeration, entry classification and error mapping before selecting the requested range with `select_nth_unstable_by`; it then sorts that page and clones the result. Both paths enumerate on each call and retain O(n) entry storage. The intended algorithmic difference is full-list sorting versus selecting and sorting only the requested page. This is a **preliminary whole-path comparison**, not an isolated sort benchmark: the test-only wrapper has its own call/dispatch work and instrumentation. It does not measure a cache, snapshot, lower-memory algorithm, or changed mutation behavior.

The fixture has 64, 4,096, or 65,536 files; page sizes are 1, 16, and 64. Each size measures one page from cursor 0. Full traversal is measured for all page sizes at 64 and 4,096 entries, and at the 65,536-entry cap only for page size 64. Full traversal at cap/page1 would require about 4.29 billion entry visits per variant/sample and is excluded. One process runs the entire matrix with five paired samples per variant and case; `service_sort` is run before `test_select` in each pair. A full-mode row is the total elapsed time for the whole traversal; `operations` is its page-call count and `entries_examined` is `operations × entries`.

### Correctness comparison

The test compares candidate and baseline results for byte ordering, file/directory/symlink kinds, skipped colon names, cursor/EOF behavior, and mutation between separate page calls (including the resulting duplicate). The wrapper compares public validation and error behavior for invalid page sizes, invalid/traversal paths, missing paths, non-directory paths, and symlink-to-directory paths. It also compares forced `DT_UNKNOWN` classification including no-follow symlink behavior, metadata-error fallback to `Other`, refusal at 65,537 entries, and representative page boundaries at exactly 65,536 entries. A deterministic common-helper fixture verifies that `dir_entry_kind(DT_UNKNOWN, Err(ENOENT))` retains the name as `Other`, then compares full-sort and page-selection outputs for that entry. This covers helper error mapping, but does not inject an entry disappearing during actual enumeration. The tests also do not inject a failure from the host `readdir` syscall or prove behavior under arbitrary concurrent filesystem races. Production still re-enumerates on every page, and mutations can cause duplicates or skips under the existing cursor contract.

## Release results

Each cell is `baseline median ms → selection median ms (median of the five paired selection/baseline ratios; paired ratio min–max)`. Ratios below 1 mean lower elapsed time for the selection test path in that set of five samples. One-page timing and full traversal are separate cases.

| Entries | Page | One page | Full traversal |
| ---: | ---: | --- | --- |
| 64 | 1 | 0.085 → 0.064 (0.744; 0.607–0.788) | 2.214 → 2.141 (0.967; 0.937–0.998; 64 calls) |
| 64 | 16 | 0.034 → 0.034 (1.000; 0.973–1.001) | 0.133 → 0.130 (0.975; 0.966–0.993; 4 calls) |
| 64 | 64 | 0.035 → 0.034 (0.974; 0.960–1.025) | 0.034 → 0.034 (0.987; 0.920–1.222; 1 call) |
| 4,096 | 1 | 1.570 → 1.379 (0.877; 0.849–0.887) | 6,289.991 → 5,397.662 (0.858; 0.846–0.868; 4,096 calls) |
| 4,096 | 16 | 1.540 → 1.307 (0.840; 0.830–0.871) | 391.201 → 339.407 (0.867; 0.861–0.877; 256 calls) |
| 4,096 | 64 | 1.555 → 1.321 (0.846; 0.841–0.860) | 99.372 → 85.318 (0.859; 0.857–0.865; 64 calls) |
| 65,536 | 1 | 35.245 → 29.914 (0.849; 0.831–0.849) | — |
| 65,536 | 16 | 35.229 → 29.842 (0.849; 0.780–0.853) | — |
| 65,536 | 64 | 35.682 → 29.962 (0.855; 0.800–0.871) | 36,224.444 → 30,566.853 (0.844; 0.844–0.846; 1,024 calls) |

There are five paired samples per case; the ranges are observed minima and maxima, not confidence intervals. Small-directory results are close to parity and some ranges cross 1. Larger synthetic directories show lower elapsed time for the test-only path in this single-process run. These observations are preliminary and specific to this host and fixture. They do not establish a production speedup, reduced memory use, or suitability for real user directories, and do not justify changing the guest-visible readdir behavior. The comparator intentionally keeps the current fresh-listing semantics.

## Raw artifacts and reproduction

- Follow-up release matrix: [`release-comparable.tsv`](release-comparable.tsv), 160 data rows (16 workload groups × 2 variants × 5 samples), SHA-256 `b07d4dad884965eb918a9f4474fd1eab8f86fb10ceb37e85046b794ed40a7a85`.
- Earlier release matrix: [`release.tsv`](release.tsv), historical pilot using a comparator that bypassed validation and moved entries; superseded by `release-comparable.tsv` and not used for the results above.
- Earlier debug test-profile pilot: [`raw.tsv`](raw.tsv), also predates the parity wrapper and is not used for these results.
- Test source SHA-256 at the timing run: `crates/od-host/src/shared_folders/tests.rs` `4deebc5bca2da66d67e9716d885324d0ca59315fe4e3555039de716ac685809d`. Current source SHA-256: `20997031cc6dcc60a7470b12c06b68f7ffa663e227d7d6e6050a98403bbe8f4e`; the only post-run change replaces a nondeterministic metadata-error test fixture, outside the benchmark function. Timing was not rerun for this untimed fixture correction.
- The full matrix test took 417.96s. The compile was a separate 24m35s and is not included in timing samples.

Build and run:

```sh
cargo test -p od-host --release --offline --no-run
sudo -n nice -n -5 sudo -n -u senya env \
  OD_S11_26_READDIR_OUTPUT=docs/reports/data/stage11/s11-26-readdir/release-comparable.tsv \
  target/release/deps/od_host-a2a5f0c6f5e55cde \
  --ignored --exact shared_folders::tests::s11_26_readdir_benchmark --nocapture
```

The direct test binary is used so the recorded process is the actual workload PID, not cargo. The test aborts before timing if the effective UID or nice value is wrong.
