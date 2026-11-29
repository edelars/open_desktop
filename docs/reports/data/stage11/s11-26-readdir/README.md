# S11-26 readdir performance slice (ISSUE-656(3))

Status: test-only algorithm comparison; **no production implementation or contract decision**.

## Host and build

- Captured on 2026-11-29, macOS 26.7.1, Darwin 25.6.0, `arm64`, kernel build `RELEASE_ARM64_T6031`.
- `rustc 1.99.0 (b940084d7 2026-09-28)`.
- Rust test profile: release, `opt-level=3`, `lto=fat`, `codegen-units=1` (project release profile); compilation of the `od_host` lib-test executable took 26m13s.
- Temp fixtures were created by `std::env::temp_dir()` on `/dev/disk2s5`, mounted at `/System/Volumes/Data`. `diskutil info` was unavailable in the execution sandbox, so the filesystem type and hardware model were not independently identified. The volume reported 99% capacity during the run.
- Each timed test process asserted `getuid() != 0` and `getpriority(PRIO_PROCESS, 0) == -5`; external `ps` snapshots confirmed UID 501 and NI -5.
- CPU model, full-run system load, RSS/peak memory, and actual metadata syscall counts were not captured. The fixture contained ordinary files; dirent classification and skipped/error cases are covered by separate functional tests.

## Variants and workload

`service_sort` calls real `SharedFolder::readdir`, which validates arguments, reopens/re-enumerates the directory, classifies entries, materializes the full `Vec<DirEntry>`, byte-sorts it, and clones the requested page. `test_select` directly uses the private `open_directory` and `list_directory` path, so it bypasses the public page-size validation; it then runs a test-only `select_nth_unstable_by` page selection, sorts the requested page, and moves entries out of its vector. Both variants re-enumerate on each page and retain O(n) entry storage. This is a preliminary whole-path implementation comparison: it does not isolate sorting because the paths also differ in public argument validation and clone-versus-move costs. It does not measure a cache, snapshot, lower-memory algorithm, or changed mutation behavior.

The test creates 64, 4,096, or 65,536 files in a fresh temporary directory. Page sizes are 1, 16, and 64. Each size measures one page from cursor 0. Full traversal is measured for all page sizes at 64 and 4,096 entries, and at the 65,536-entry cap only for page size 64. Full traversal at cap/page1 would require about 4.29 billion entry visits per variant/sample and is deliberately excluded. One process runs the entire matrix, collecting five samples per variant and case. A full-mode row is the total elapsed time for all page calls in that traversal; `operations` and `entries_examined` record the page-call count and `operations × entries`.

The comparator test compares page outputs for a small fixture across page sizes 1/2/3/6/64, including byte ordering, ordinary file/directory/symlink kinds, skipped colon names, next cursor and EOF; it checks a cursor beyond EOF and verifies the duplicate after inserting a name before a later page against both implementations. It does not assert comparator parity for public argument errors, a 65,537-entry `TooManyEntries` result, forced `DT_UNKNOWN` or mutation during one `readdir` call. Existing production/shared-helper tests separately cover public page-size validation, forced `DT_UNKNOWN`, symlink/no-follow and metadata-error fallback, but not over-limit refusal or mutation during a single enumeration; they do not establish selection-comparator parity for the covered behavior.

## Release results

Each cell is `baseline median ms → selection median ms (median paired ratio; min–max ratio; operations per full traversal)`. Ratios below 1 mean the test-only selection time was lower in these samples.

| Entries | Page | One page | Full traversal |
| ---: | ---: | --- | --- |
| 64 | 1 | 0.042 → 0.040 (0.871; 0.366–1.114) | 2.432 → 2.313 (0.951; 0.873–1.113; 64 calls) |
| 64 | 16 | 0.040 → 0.038 (0.857; 0.387–1.027) | 0.168 → 0.145 (0.962; 0.477–1.425; 4 calls) |
| 64 | 64 | 0.039 → 0.037 (0.943; 0.746–1.051) | 0.036 → 0.036 (0.993; 0.985–1.021; 1 call) |
| 4,096 | 1 | 1.573 → 1.393 (0.901; 0.864–0.929) | 6,337.261 → 5,541.334 (0.872; 0.865–0.884; 4,096 calls) |
| 4,096 | 16 | 1.549 → 1.322 (0.852; 0.845–0.871) | 399.624 → 346.063 (0.873; 0.866–0.889; 256 calls) |
| 4,096 | 64 | 1.568 → 1.349 (0.864; 0.848–0.869) | 98.555 → 86.486 (0.879; 0.874–0.880; 64 calls) |
| 65,536 | 1 | 36.207 → 31.145 (0.854; 0.700–0.863) | — |
| 65,536 | 16 | 36.556 → 31.212 (0.855; 0.836–0.875) | — |
| 65,536 | 64 | 36.093 → 30.930 (0.860; 0.843–0.870) | 37,110.787 → 31,635.531 (0.851; 0.843–0.855; 1,024 calls) |

Each table row has five paired samples. The paired ratio ranges are shown instead of confidence intervals; the entire matrix ran in one process, so there are no independent process-level repeats. Small-list timings are short and their ranges cross parity, so they show no reliable improvement. Large-list results show lower elapsed time for the complete test-only selection path on this one host, roughly 12–15% for full traversals. The result is preliminary: fixed order runs baseline before selection, the full traversal is synthetic and immutable, public validation and clone-versus-move work differ between paths, and no memory or cross-volume evidence exists. Do not claim production speedup or change the guest-visible readdir contract from this slice.

## Raw artifacts and reproduction

- Authoritative release samples: [`release.tsv`](release.tsv), 160 data rows (16 workload groups × 2 variants × 5 samples), SHA-256 `008405476b8e0c7d78b9698c6b93cba6499482a33fefd2fff8059ec30be9d831`.
- Debug test-profile pilot: [`raw.tsv`](raw.tsv), same matrix, SHA-256 `a534e20694e67bf621428f3d1ba7ad768e9d87a2e68d3a797ed83afca3b8ae72`; not used for the results above.
- Benchmark implementation source at timing-run SHA-256: `crates/od-host/src/shared_folders/tests.rs` `9a693a057a589d857fa1130c43fb2e88c2d10e0df87e3eb8eb3045ee379b8884`. Review later added an untimed assertion that the selection comparator matches baseline after a mutation between pages; current file SHA-256 is `7a6e783284052dc7b82daa1a77ca5fcb300ef9c3e814f6bb9d5c4f1f04b487ee`. Timing was not repeated because only an untimed parity assertion changed.

Build and run (the username and test binary hash below identify the captured host; the test aborts before timing if the effective UID or nice value is wrong):

```sh
cargo test -p od-host --release --offline --no-run
sudo -n nice -n -5 sudo -n -u senya env \
  OD_S11_26_READDIR_OUTPUT=docs/reports/data/stage11/s11-26-readdir/release.tsv \
  target/release/deps/od_host-a2a5f0c6f5e55cde \
  --ignored --exact shared_folders::tests::s11_26_readdir_benchmark --nocapture
```

Captured command duration: 429.43s; the benchmark itself reported 429.43s. The direct test binary is used so the recorded process is the actual workload PID, not cargo.
