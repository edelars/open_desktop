# S11-26 readdir A/B slice (ISSUE-656(3))

Status: **bounded production page-selection change retained based on this preliminary Release A/B result; S11-26 and ISSUE-656 remain open.** The measurement is a whole-path comparison on synthetic fixtures, not an isolated sort benchmark. It does not close the full directory-limit, filesystem, concurrency, or guest-path requirements.

## Host and build

- Captured 2026-11-29 on macOS 26.7.1, Darwin 25.6.0, arm64, kernel build `RELEASE_ARM64_T6031`.
- Hardware fingerprint from `system_profiler SPHardwareDataType`: MacBook Pro `Mac15,11`, Apple M3 Max, 14 CPU cores (10 performance, 4 efficiency), 36 GB memory. Attempts to read `hw.model`, `hw.ncpu`, and `machdep.cpu.brand_string` via `sysctl` were denied by the sandbox. Serial number and device identifiers are not retained.
- `rustc 1.99.0 (b940084d7 2026-09-28)`.
- Release test profile: `opt-level=3`, `lto=fat`, `codegen-units=1`; `cargo test -p od-host --release --offline --no-run` completed in 30m09s.
- Release test binary `target/release/deps/od_host-a2a5f0c6f5e55cde`, SHA-256 `0cb6ba231a7cf513a25cf693761604759dadbfcfc59601d3494d032ea96a90f3`.
- Test fixtures were created on `/dev/disk2s5`, mounted at `/System/Volumes/Data`. Filesystem type and disk utilization were not independently established in this run.
- The test asserts UID 501 and nice `-5` for every measured process. External `ps` snapshots also recorded UID 501 / NI -5 for all ten processes. The processes were run independently in alternating order: `full_sort,page_select,page_select,full_sort,full_sort,page_select,page_select,full_sort,full_sort,page_select`.
- Broader host load, peak memory, and metadata syscall counts were not measured. No memory or syscall reduction is claimed.

## Compared paths and workload

Production `SharedFolder::readdir` now keeps the shared public validation, path handling, fresh directory enumeration, entry classification, and error mapping, then selects the requested range with `select_nth_unstable_by`, sorts that page by raw name bytes, and returns it. A test-only full-sort selector uses the same `readdir_using` path and clones the selected page as the old implementation did. There is no runtime selector or cache/snapshot. Both variants re-enumerate on every page and preserve current cursor and mutation behavior, including possible duplicate/skipped entries when the directory changes between calls.

The immutable fixtures contain 64 valid mixed entries (files, directories, symlinks, varying names) plus one skipped colon name, 4,096 files, or 65,536 files. Page sizes are 1, 16, and 64. Each size measures one page from cursor zero. Full traversal is measured at every page size for 64 and 4,096 entries, and only at page size 64 for the 65,536-entry cap. The cap/page1 full traversal was excluded because it would entail about 4.29 billion entry visits per variant and sample. There are five independent process pairs per case. Each process runs the complete scenario matrix. `full` rows report total traversal time; `operations` is the number of page calls and `entries_examined` is calls times directory entries inspected, including the skipped name in the small fixture.

This is a **preliminary whole-path latency comparison**: it includes public `readdir` setup, enumeration/classification, selection/sorting, cloning, test harness and fixture details. It does not isolate sorting cost. It does not establish memory reduction or performance on real user directories.

## Correctness coverage

Parity tests exercise byte ordering, file/directory/symlink kinds, skipped colon names, cursor/EOF, invalid page/path arguments, traversal and common path errors, forced `DT_UNKNOWN` classification with no-follow symlink behavior, the `Other` metadata-error fallback, 65,536 valid entries and 65,537-entry refusal, page boundaries, mutation between separate requests, and the existing duplicate outcome after such a mutation. The deterministic metadata-error fixture compares the shared classifier's `DT_UNKNOWN` + `ENOENT` result (`Other`) in both page algorithms.

Two deterministic live-enumeration seams cover races/errors that were previously untested. First, a reader delegates to the real `readdir` until four real non-dot names have been returned, then injects a NULL result with `errno=EIO`. The shared listing returns `Io(EIO)` without a partial vector/page; the injected closer verifies exactly one `closedir` call on the error path, and a subsequent fresh public `readdir` returns the full listing. The test does not inspect the raw descriptor number, which could have been reused. Second, with `DT_UNKNOWN` forced, a metadata hook unlinks the exact acquired `race-link` name after `readdir` copied it and immediately before the real `metadata_at`/`fstatat` call. The name remains as `EntryKind::Other`; full-sort and page-selection results match, and an external symlink target remains intact. The synthetic reader does not force a host filesystem/library `readdir` syscall itself to fail, and arbitrary concurrent mutation during enumeration is not tested. Full correctness/acceptance of S11-26 remains open.

## Additional host file-handle limit regression (not part of the timing matrix)

The real-filesystem test `open_limit_refusals_do_not_create_or_truncate_and_recover_after_close` fills the service's 64 slots with valid `Read` handles. It then asserts `CreateNew` on an absent path and `Truncate` on a sentinel return `TooManyOpenFiles`, the new path stays absent, the sentinel bytes and length stay unchanged, all existing handles remain readable, and the tracked count remains 64. After freeing one slot, `CreateNew` succeeds and restores the count to 64; after freeing another slot, `Truncate` succeeds and restores the count to 64. `close_all` then makes original and newly acquired handles return `BadHandle`.

Verification status: `cargo check -p od-host --all-targets --offline` type-checks the added test. The focused `cargo test` build was attempted but did not reach the test runner before the agreed compile resource/time cap: standard-profile `rustc` reached about 9.4 GiB RSS after 2m37s; a `codegen-units=256` retry spent four minutes rebuilding and still had not started the test process, so it was stopped. The runtime assertions are therefore **not yet confirmed**. This is a correctness-only addition; no timing matrix was rerun or updated.

## Release results

Each row shows the median elapsed time for `full_sort` and `page_select`, then the **median of five paired ratios** (`page_select/full_sort`) and the observed min–max paired ratio. Ratios below 1 mean lower measured elapsed time for page selection. The range is descriptive, not a confidence interval. One-page latency and full traversal are separate measurements.

| Fixture | Page | One page: full sort → selection (ms); paired ratio median [min, max] | Full traversal: full sort → selection (ms); paired ratio median [min, max] |
| ---: | ---: | --- | --- |
| 64 mixed | 1 | 0.099 → 0.095; 0.776 [0.254, 1.213] | 2.346 → 2.273; 0.952 [0.934, 0.990] |
| 64 mixed | 16 | 0.037 → 0.036; 0.987 [0.934, 1.709] | 0.141 → 0.141; 0.992 [0.954, 1.229] |
| 64 mixed | 64 | 0.036 → 0.039; 1.042 [0.984, 1.145] | 0.036 → 0.037; 1.023 [0.965, 1.082] |
| 4,096 | 1 | 2.218 → 1.907; 0.857 [0.619, 1.050] | 6,545.654 → 5,714.337; 0.860 [0.853, 0.900] |
| 4,096 | 16 | 1.586 → 1.365; 0.859 [0.852, 0.929] | 405.464 → 351.724; 0.865 [0.847, 0.912] |
| 4,096 | 64 | 1.586 → 1.391; 0.853 [0.827, 0.913] | 101.110 → 89.114; 0.879 [0.856, 0.957] |
| 65,536 | 64 | 38.231 → 32.659; 0.854 [0.801, 0.892] | 37,966.841 → 32,330.496; 0.841 [0.833, 0.874] |

For cap/page64 one-page reads, medians were 38.231 ms and 32.659 ms; full traversal medians were 37.967 s and 32.330 s (paired ratio 0.841). The matrix does not measure cap/page1 or cap/page16.

The large-list samples consistently favored page selection in the measured cases, with paired median ratios around 0.84–0.88 for most page sizes and traversal cases. For the 64-entry mixed fixture, absolute changes were only a few microseconds: page64 one-page medians were 36 and 39 microseconds, while full traversal medians were 36 and 37 microseconds. The small p1 one-page range crossed 1 widely, so it is noisy. This supports retaining the narrow page-selection implementation as a measured latency change for large immutable directories; it does not imply lower memory use or establish gains for mutable, non-APFS, or real user directories.

All 70 paired scenario fingerprints, operation counts, and entries-examined counts matched between variants. Raw output contains 140 data rows (14 cases × 2 variants × 5 paired samples); the ten process records preserve process order and external identity snapshots.

## Raw artifacts and reproduction

- Release A/B samples: [`release-ab.tsv`](release-ab.tsv), 140 data rows, SHA-256 `3efe8ec83b5795849d683b3130936e6c08f94f215f2615176c8cca2b707fc2a5`.
- External process snapshots: [`processes-ab.tsv`](processes-ab.tsv), 10 process records; all UID 501 / NI -5.
- Older `release-comparable.tsv`, `release.tsv`, and `raw.tsv` are historical test-only pilots and are not used for the production A/B conclusions above.
- Production source hash at the timing run: `shared_folders.rs` `45145e363e7528909a6d046994f334c802c5a557b35ec2c97c8bc7563cde265b`. Current production source hash: `5862b84f8190c87ac27944e66d33af48be7ff87d5700623bd1ab09083c9044d1`.
- Test source hash at the timing run: `shared_folders/tests.rs` `e9a890a227bd45fb846a9103130b11437f0efdc721992ef415209ef5540ca628`. Current test source hash: `06cd87ebf4fbf0de56ebf3db9960fe8eac48ba4b1c520a25caa6d9cf3faa62a9`. Subsequent changes add untimed empty-directory parity, live enumeration error/race tests, and the open-handle-limit regression. The bounded correctness follow-up did not rerun timing or add performance claims.
- The complete timed matrix took 498.8 seconds; the separate Release test-profile build took 30m09s.

Hardware and toolchain details were captured with `sw_vers`, `uname -a`, `system_profiler SPHardwareDataType`, and `rustc --version --verbose`. The `sysctl` reads listed above were blocked by the sandbox.

Build and run:

```sh
cargo test -p od-host --release --offline --no-run
sudo -n nice -n -5 sudo -n -u senya python3 tools/bench/s11_26_readdir_ab.py \
  --test-binary target/release/deps/od_host-a2a5f0c6f5e55cde \
  --output docs/reports/data/stage11/s11-26-readdir/release-ab.tsv \
  --process-output docs/reports/data/stage11/s11-26-readdir/processes-ab.tsv \
  --repeats 5
```

The launcher runs each test binary as a separate process, alternates AB/BA order, verifies its ready-gate PID externally, and writes the process record and raw samples incrementally. The test aborts before timing if its UID or nice value is wrong.
