# Prepared tools media host ABI v1

**Status: preparatory ABI implemented and independently reviewed, 2026-12-02; no VMHost product caller.** The header `include/open_desktop/tools_media_abi_v1.h` is the sole source of C declarations and numeric constants. This document does not accept S11-27, [ADR-0032](../decisions/ADR-0032-tools-media-session.md), product admission or session attachment.

The boundary has one purpose: a trusted in-process VMHost caller supplies release metadata and a borrowed read-only FD; Rust returns an opaque handle owning a bounded, verified `ToolsDiskSnapshot`. Only `od-vmhost` links `libod_host.a` for product use, as required by [ARCHITECTURE §3](../ARCHITECTURE.md#3-границы-процессов) and [PROJECT_LAYOUT](../PROJECT_LAYOUT.md). The proposed symbols are built on macOS only, consistently with [storage ABI v1](STORAGE_HOST_ABI_V1.md). The underlying [tools disk implementation](../../crates/od-host/src/tools_disk.rs) remains reusable on Unix.

## Trust and scope

This ABI checks integrity against the metadata supplied by its caller. It does **not** authenticate a publisher, running helper, catalog, catalog pin or caller. A successful prepare means that the owned snapshot matches those metadata; it is not permission to attach it to a machine.

Before any future production call, VMHost MUST establish the [ADR-0032 tools-only chain](../decisions/ADR-0032-tools-media-session.md#доверие-к-выпуску-до-attach): source-pinned Developer ID/Team ID/helper identity for the running process, the pin from its loaded main Mach-O, and the exact bounded owned catalog bytes authenticated by that pin. Metadata for this ABI MUST come from that authenticated catalog. A control client, image manifest, filename or arbitrary caller-provided digest cannot supply that authority. Catalog selection and signature checks remain in Swift; GPT/FAT verification remains in Rust. No duplicated verifier is needed in Swift.

`ToolsCatalogTrust.production()` currently always throws `trustUnavailable` in [ToolsBundleVerifier.swift](../../apps/vmhost/Sources/ToolsBundleVerifier.swift). Implementing this ABI MUST NOT change that gate, expose the private verifier as a policy injection point, or introduce a fixture/ad-hoc fallback. Owner Developer ID/Team ID are absent. The [test-only raw bridge](../../tools/build/tools_trust_snapshot_fixture.rs) is not this ABI and MUST NOT be linked as a production substitute.

This version exports no attach, read, probe, FD extraction, backend pointer, session creation, hotplug or trust-configuration function. It adds no control role/profile and changes no display/session ABI, boot order or ordinary-disk `unsupported_durability` rule. A future session consumer needs its own reviewed contract; this draft grants it no access to the registry. Windows Authenticode, offline revocation and guest installation checks remain separate and open/deferred.

## Identification and proposed declarations

```c
uint32_t od_tools_media_abi_version(void);
uint32_t od_tools_media_prepare_v1(
    int32_t source_fd,
    const od_tools_media_metadata_v1 *metadata,
    uint64_t *out_handle);
uint32_t od_tools_media_release_v1(uint64_t handle);
```

`od_tools_media_abi_version()` returns `OD_TOOLS_MEDIA_ABI_VERSION_V1 = 0x00010000`, an exact-match identifier in this ABI's own namespace, not a control wire version. A caller MUST NOT call prepare/release when the symbol is missing or the value differs. There are no optional capabilities. Statuses have type `uint32_t`; no C enum representation crosses the ABI. `source_fd` is a signed 32-bit host descriptor, never a wire descriptor number.

## Metadata layout

`od_tools_media_metadata_v1` is a C struct of exactly **288 bytes**, alignment **8**, using native host integer representation. It contains no pointers and is not packed or serialized. Proposed header constants are `OD_TOOLS_MEDIA_METADATA_SIZE_V1 = 288`, `OD_TOOLS_MEDIA_MAX_RELEASE_BYTES_V1 = 128`, `OD_TOOLS_MEDIA_MAX_IMAGE_BYTES_V1 = 134217728`, and `OD_TOOLS_MEDIA_BLOCK_BYTES_V1 = 512`.

| Offset | C field | Required value / meaning |
|---:|---|---|
| 0 | `uint32_t struct_size` | Exactly 288; larger structs are not accepted. |
| 4 | `uint32_t flags` | Zero. |
| 8 | `uint64_t image_size_bytes` | Nonzero, at most 128 MiB, a multiple of 512. |
| 16 | `uint32_t release_len` | 1 through 128 inclusive. |
| 20 | `uint32_t reserved0` | Zero. |
| 24 | `uint8_t release[128]` | Exactly `release_len` ASCII bytes, followed by zero padding. |
| 152 | `uint8_t image_sha256[32]` | SHA-256 of the entire raw image. |
| 184 | `uint8_t clipboard_bridge_sha256[32]` | SHA-256 of `ODTOOLS/WINDOWS/X64/OpenDesktopClipboardBridge.exe`. |
| 216 | `uint8_t guest_agent_sha256[32]` | SHA-256 of `ODTOOLS/WINDOWS/X64/OpenDesktopGuestAgent.exe`. |
| 248 | `uint8_t installer_sha256[32]` | SHA-256 of `ODTOOLS/WINDOWS/X64/install.ps1`. |
| 280 | `uint8_t reserved1[8]` | All zero. |

Release bytes are ASCII letters, digits, `.`, `_` or `-`; `.` and `..` alone are rejected, matching the host catalog. This is a length-delimited field, not a C string: a 128-byte release has no trailing NUL; NUL inside the declared length is invalid. All unused release bytes MUST be zero. All four digests are the raw 32 SHA-256 bytes, not hexadecimal strings; every 32-byte value, including all zero, is structurally legal and still must match the captured bytes. There are no caller-selected paths, file counts, target or per-file sizes. The only target is `windows-x64`; the three paths and their digest correspondence are fixed above. Catalog digest/pin is deliberately absent from this integrity boundary.

The implementation constructs the existing `ReleaseManifest` from these three fixed paths and release, and calls `ToolsDiskSnapshot::capture_file`; it MUST NOT copy GPT/FAT or manifest semantics into a second verifier. Existing verification requires the ODTOOLS label/basic-data partition, exact directories and four-file inventory, the three payload hashes, and exact canonical `ODTOOLS/manifest.json` bytes derived from release, target, payload sizes and digests. This ABI additionally requires the completed snapshot's byte size to equal `image_size_bytes` before publishing a handle. A pre-capture `fstat` size alone is insufficient.

## Pointer and output rules

The caller owns all pointed-to memory, keeps it live for the complete call, and prevents concurrent mutation. `metadata` points to 288 readable bytes aligned to 8; `out_handle` points to 8 writable bytes aligned to 8. Their ranges MUST NOT overlap. The implementation checks NULL, alignment, integer address-range overflow and range overlap before accessing either object. On failure of these pointer/range checks it returns `INVALID_ARGUMENT` and writes nothing. It cannot validate the allocation or accessibility of a non-NULL address: a dangling, unmapped, undersized or concurrently mutated allocation is a host contract violation, not a recoverable status.

Once both pointer/range checks pass, prepare writes zero to `*out_handle` before validating the metadata contents, FD or registry state. Thus every safely returned error after this point leaves zero; success writes exactly one nonzero handle. No uninitialized output, partial handle or library-owned pointer is returned. All 288 metadata bytes are borrowed only during the call and are never retained; Rust copies validated values before capture. The caller need not initialize `*out_handle` but MUST NOT overwrite its only live handle by reusing that slot without release.

## FD and capture ownership

`source_fd` is borrowed for the duration of prepare. A negative value is `INVALID_ARGUMENT`. The caller MUST keep a nonnegative descriptor open and referring to the same open file description until prepare returns; concurrent close/reuse of that descriptor number is a contract violation. The implementation privately duplicates it with close-on-exec before taking Rust `File` ownership; duplication failure is `IO_ERROR`. It never constructs an owning `File` from the caller's original descriptor.

The duplicate is checked with the existing capture code: actual access mode MUST be `O_RDONLY`, and the object MUST be a regular file. `O_RDWR` and `O_WRONLY` are refused even if permissions or intended use are read-only. Directories, devices, FIFOs and sockets are refused. A pathname, symlink policy and descriptor acquisition belong to the caller; this ABI takes no path and reopens none. Positioned reads begin at byte zero and leave the shared file offset unchanged, even though the duplicate shares the original open file description. The caller may close its FD after the call returns on either success or failure.

`capture_file` consumes only the duplicate and closes it before returning. Capture enforces the 128 MiB bound while copying, including a growing source, then verifies the private owned bytes. The source may be changed through another writable descriptor; such modification yields either bytes satisfying the expected full digest/inventory or an error. Advisory locks, original pathname, and `fstat` are not used as an immutability guarantee. A successful handle retains neither FD nor pathname nor references to caller buffers. Later replacement or mutation of the source cannot alter its bytes.

The 128 MiB bound is a bound on one image, not total process memory, allocator overhead or verifier scratch memory. It is not a latency bound on regular-file I/O. Prepare is synchronous; future VMHost integration MUST run it off the control loop using the cancellation/generation rules of ADR-0032. There is no asynchronous cancellation function here, and closing a borrowed FD from another thread is not cancellation.

## Registry, lifetime and concurrency

The registry is process-local Rust state and holds at most **one** slot: a preparation reservation, one ready owned snapshot, or a private transfer reservation. It never stores a caller pointer. A second prepare returns `BUSY` while any of these states occupies the slot; validation of the new request occurs first. The single slot bounds concurrent capture/ready image storage and matches one VMHost per machine. It is not a complete admission state machine: future VMHost routing must also exclude preparation during an active session and bind results to control/configuration generations.

A successful preparation receives a monotonically allocated nonzero `uint64_t` token. Tokens MUST never be reused within the process, including after release. Allocation stops with `HANDLE_EXHAUSTED` rather than wrapping; that failure releases the preparation reservation and snapshot. Zero, arbitrary unknown tokens, already released tokens and stale tokens all produce `INVALID_HANDLE` on release, without dereferencing the numeric value or affecting any other snapshot. A slot/generation scheme that wraps and revives old handles is not an implementation of this contract. This avoids raw-pointer use-after-free and allocator-address ABA without retaining released snapshots or tombstones.

Tokens are identifiers, not unguessable capabilities or an authentication mechanism. The caller MUST NOT serialize them, use them in another process, inherit/use the registry after `fork`, duplicate ownership by copying the integer, or pass them through control. A new process has a new registry and may reuse numeric values; cross-process stale-token safety is outside this in-process ABI. VMHost retains responsibility for releasing its sole live token, including late results after cancellation. Ordinary return from prepare never implicitly attaches it.

All three functions may be called from any thread. The registry serializes reservation, publication and release; it MUST NOT hold its mutex while duplicating/reading/verifying the image. No board or `!Send` session object lives in the registry. Concurrent release calls for the same token yield exactly one `OK` and `INVALID_HANDLE` for the others. Release of an old token while a different preparation is underway returns `INVALID_HANDLE` and cannot cancel that preparation. A preparation error drops its temporary bytes/duplicate, clears its reservation and publishes no handle. A ready snapshot remains owned until successful release, internal transfer commit or process termination; it has no timeout.

`od_tools_media_release_v1(handle)` atomically removes a matching ready snapshot and destroys its owned bytes before returning `OK`. It takes the token by value; the caller MUST clear its local ownership slot after success. An error consumes nothing. Release performs no file I/O and closes no caller descriptor. There is no promised maximum wall-clock duration. A private transfer guard reserves a matching token, restores the same snapshot on safe refusal, and commits it through ownership-preserving attachment. The public [product session ABI](PRODUCT_SESSION_HOST_ABI_V1.md) now invokes this transfer through the owner worker; a deferred receipt keeps the reservation until the session registry publishes the live session. Independent review of this integration is pending. While reserved, release returns INVALID_HANDLE and prepare returns BUSY. Integration must satisfy the separately specified product create lifecycle.

Host panic, poisoned internal invariants, memory corruption, invalid live-memory contracts or allocation failure under the existing host allocation policy MUST NOT be disguised as integrity failure, a guest exception or successful release. No unwind crosses C. This draft adds no catch-all panic recovery or guarantee of recovery from process-fatal failure.

## Statuses and failure ordering

The closed proposed status namespace is:

| Value | Name | Meaning |
|---:|---|---|
| 0 | `OD_TOOLS_MEDIA_OK_V1` | Prepared exactly one owned handle, or released the matching handle. |
| 1 | `OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1` | Invalid pointer/range, metadata contents or negative FD. |
| 2 | `OD_TOOLS_MEDIA_IO_ERROR_V1` | Duplicate, descriptor query or capture read failed; no `errno` output. |
| 3 | `OD_TOOLS_MEDIA_NOT_READ_ONLY_V1` | Actual FD access mode is not `O_RDONLY`. |
| 4 | `OD_TOOLS_MEDIA_NOT_REGULAR_FILE_V1` | Actual object is not a regular file. |
| 5 | `OD_TOOLS_MEDIA_TOO_LARGE_V1` | Capture exceeds 128 MiB. |
| 6 | `OD_TOOLS_MEDIA_INVALID_IMAGE_V1` | Empty/non-sector-aligned captured bytes, malformed GPT/FAT, wrong inventory/payload/embedded manifest, or verifier failure other than full image digest. |
| 7 | `OD_TOOLS_MEDIA_IMAGE_HASH_MISMATCH_V1` | Full raw snapshot SHA-256 differs. |
| 8 | `OD_TOOLS_MEDIA_SIZE_MISMATCH_V1` | Otherwise verified snapshot byte size differs from metadata. |
| 9 | `OD_TOOLS_MEDIA_BUSY_V1` | Registry slot is reserved or ready. |
| 10 | `OD_TOOLS_MEDIA_INVALID_HANDLE_V1` | Release token is zero, unknown or already consumed. |
| 11 | `OD_TOOLS_MEDIA_HANDLE_EXHAUSTED_V1` | No further never-reused token can be allocated. |

Prepare checks, in order: pointer/ranges; zero output; metadata and negative FD; reserve an empty registry slot (`BUSY` otherwise); duplicate FD; existing `capture_file` checks/capture/verification; completed snapshot size; token publication. `capture_file` checks access mode before regular-file type, bounds during copy before image verification, and full image hash before GPT/FAT inventory. In particular a bad payload digest with a correct full image hash is `INVALID_IMAGE`; a wrong expected size for an otherwise valid image is `SIZE_MISMATCH`. An invalid nonnegative FD whose duplication fails is `IO_ERROR`. Successful release is the only successful operation accepting a handle; release returns only `OK` or `INVALID_HANDLE` on safe returns.

Every safely returned prepare error owns no published snapshot and leaves the caller's FD open. After a reservation was acquired, cleanup completes before the error returns. No error asks the caller to release an unpublished token. No status promises publisher authentication, guest compatibility, durable storage, session readiness or recovery from a process-fatal failure.

## Required implementation evidence

Before claiming this ABI implemented, independent review must compare the header, Rust layouts/exports, registry and this contract. Compile a C layout/symbol smoke against the same `libod_host.a` used by VMHost. Verify version, struct size/alignment/offsets, NULL/misalignment/overlap, reserved bytes, release bounds/padding/characters, image bounds, and zero output on safe errors. Exercise a real generated GPT/FAT tools disk with positive capture/release, each digest/size mismatch, wrong FD modes/types, nonzero source offset, source replacement/mutation, oversized growth, duplicate/released/unknown tokens, a new token after release, and concurrent preparation/release. Token exhaustion and a paused preparation may use private Rust test seams, never exported production overrides.

The existing host-only raw fixture establishes some underlying capture behavior; it does not verify this registry or ABI. The new implementation and ABI tests passed independent Sol/high review and the focused checks listed in the stage report. Production authentication/admission and deferred Windows guest gates need their own evidence. The bounded public product transfer/attachment checks are recorded separately in the stage report and await independent review; they do not establish VMHost/control routing. Documentation review and passing this ABI's tests alone cannot close them.
