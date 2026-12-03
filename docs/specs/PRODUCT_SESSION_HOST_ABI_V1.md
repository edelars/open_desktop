# Product CPU/board session host ABI v1

**Status: proposed contract, 2026-12-02; not implemented or admitted for production.** This draft fixes the proposed C surface for the next bounded S11-27 slice. There is no product header, exported implementation or VMHost control route yet. [ADR-0032](../decisions/ADR-0032-tools-media-session.md) remains unaccepted; S11-27 and Windows guest acceptance remain open. The declarations below are the draft source of truth until the reviewed header is introduced at `include/open_desktop/product_session_abi_v1.h`; that implementation slice must make the header normative and check its layout against this document.

## Scope and admission boundary

This is an in-process ABI for a trusted VMHost caller on 64-bit macOS. One process owns at most one creating or live product session. The profile runs the genuine firmware board and Windows unified CPU semantics, with one vCPU, explicit RAM and RTC base, and optionally the existing prepared tools snapshot. It accepts no ordinary disk FD, pathname, storage backend, catalog, digest, trust object or alternate CPU code. The profile is a bounded engine route, not a promise that Windows boots, installs, discovers tools, or runs the agent.

The ABI does not authenticate its caller or publisher. A tools token comes only from the existing [prepared media registry](TOOLS_MEDIA_HOST_ABI_V1.md), after VMHost's separate admission. `ToolsCatalogTrust.production()` still returns `trustUnavailable`; Developer ID/Team ID and the production helper identity are absent. No positive production admission is authorized until that gate is implemented and reviewed. Neither capability bits nor successful host-only fixtures replace it. Do not add a trust override, caller-supplied token import, fixture/ad-hoc fallback, or production test constructor.

This namespace is independent of [display ABI](DISPLAY_HOST_ABI_V1.md), [S0-09 session ABI](HOST_SESSION_ABI_V1.md), and control wire versions. No existing display profile, 16-byte display configuration, or `OD_SESSION_CAP_S0_09_SAME_CODE_V1` acquires product semantics. There is no fallback through them. No display/input/agent subordinate handle is exported by this v1; adding a reviewed route later requires explicit compatibility and lifetime rules.

## Identification and C declarations

All integers use native host representation. Statuses, profiles and outcomes cross C as fixed-width integers, never C or Rust enums. Structs are naturally aligned, not packed, serialized or cast from wire records.

```c
#include <stdint.h>

typedef struct od_product_session_config_v1 {
    uint32_t struct_size;
    uint32_t flags;
    uint32_t profile;
    uint32_t vcpu_count;
    uint64_t ram_bytes;
    uint64_t rtc_base_unix_seconds;
    uint64_t reserved0;
} od_product_session_config_v1;

typedef struct od_product_session_quantum_result_v1 {
    uint32_t struct_size;
    uint32_t outcome;
    uint64_t instructions_retired;
    uint64_t virtual_ns;
} od_product_session_quantum_result_v1;

uint32_t od_product_session_abi_version(void);
uint64_t od_product_session_abi_capabilities_v1(void);
uint32_t od_product_session_create_v1(
    const od_product_session_config_v1 *config,
    const uint8_t *firmware_bytes,
    uint64_t firmware_len,
    uint64_t *inout_tools_media_handle,
    uint64_t *out_session_handle);
uint32_t od_product_session_run_quantum_v1(
    uint64_t session_handle,
    uint64_t instruction_budget,
    od_product_session_quantum_result_v1 *out_result);
uint32_t od_product_session_request_stop_v1(uint64_t session_handle);
uint32_t od_product_session_destroy_v1(uint64_t session_handle);
```

`od_product_session_abi_version()` returns `OD_PRODUCT_SESSION_ABI_VERSION_V1 = 0x00010000`, an opaque exact-match identifier. The capability function has two assigned bits: `OD_PRODUCT_SESSION_CAP_WINDOWS_UNIFIED_V1 = 1` and `OD_PRODUCT_SESSION_CAP_PREPARED_TOOLS_V1 = 2`; all other bits are zero. The tools bit requires the Windows bit and the transactional transfer described below. Version alone promises neither bit. A build unable to implement a capability clears it and refuses the corresponding create with `UNSUPPORTED_HOST`. The functions may be queried without creating a worker or machine.

VMHost checks all symbols, the exact version, the Windows bit and, for a nonzero tools token, the tools bit before using the route. Missing symbols, a different version or a missing required bit mean the route is unavailable. They do not authorize a retry with another ABI or without requested tools.

## Layout and fixed profile

`od_product_session_config_v1` has size **40**, alignment **8**, with no implicit padding:

| Offset | Field | Required value |
|---:|---|---|
| 0 | `struct_size` | `OD_PRODUCT_SESSION_CONFIG_SIZE_V1 = 40`, exact; larger structs are refused. |
| 4 | `flags` | Zero. |
| 8 | `profile` | `OD_PRODUCT_SESSION_PROFILE_WINDOWS_UNIFIED_V1 = 1`. |
| 12 | `vcpu_count` | Exactly 1. |
| 16 | `ram_bytes` | Multiple of 2 MiB, from 128 MiB through `0xF_F400_0000`, inclusive. |
| 24 | `rtc_base_unix_seconds` | Explicit UTC Unix seconds in `[0, 253402300799]`; zero is the Unix epoch, not “use host time”. |
| 32 | `reserved0` | Zero. |

The fixed board uses the existing Windows unified CPUID/instruction profile, firmware ROM entry, Linux-profile PCI/ECAM/ACPI/PM platform with Windows IOAPIC/LAPIC interrupt routing, and a 1 GHz virtual TSC. The internal name `linux_profile` does not select the Linux CPU runner. RAM and RTC are not inferred from host state. No primary NVMe, NVRAM/TPM persistence, NIC, xHCI, audio, additional vCPU, diagnostic marker or user-selected board options are exposed in this first surface. Existing internal display/device defaults do not create a public display handle or promise a desktop session.

With tools, the board installs exactly one read-only PCI-only tools NVMe under the existing [NVMe tools profile](NVME_DEVICE.md#22-tools-media-s11-27-проект-pci-only-исключения) and [firmware rules](FIRMWARE_BOOT.md). Its identity, PCI/MMIO/IRQ allocation and absence of type-8 storage handoff remain those contracts' responsibility. It is firmware-unmanaged, is not a boot target and does not enable ordinary disks or general multi-NVMe admission. The registry's immutable bytes must also satisfy the board's existing 1–128 MiB, sector-aligned tools bound; a prepared image below 1 MiB is refused by create without consuming it.

`firmware_len` must equal `OD_PRODUCT_SESSION_FIRMWARE_BYTES_V1 = 4194304`. The board's existing ODFWIMG1 parser validates the image/header/version/CRC and profile requirements; this ABI adds no second firmware parser. Firmware is borrowed only during create and copied synchronously into Rust-owned storage before it is sent to the worker and before create returns. On either return the caller may free/change the source. No pointer, FD or path is retained or reopened.

## Pointer validation and outputs

For create, `config` names 40 readable bytes aligned to 8; firmware names `firmware_len` readable bytes aligned to 1; each handle slot names 8 live bytes aligned to 8. The media slot is readable and writable even when its input is zero. All four ranges must be pairwise disjoint. Inputs remain live and unchanged and outputs are exclusively borrowed for the complete call. The caller must not overwrite its only live session token by reusing the output slot.

Before dereferencing or writing any create argument, check all pointers for NULL/alignment, address-plus-length overflow, a firmware length representable as a Rust slice (`<= ISIZE_MAX`), and pairwise overlap. A pointer/range refusal returns `INVALID_ARGUMENT` and writes nothing. Non-NULL addresses do not prove allocation, accessibility or extent: dangling, unmapped, undersized or concurrently modified memory violates the host contract and is not a recoverable status.

After those checks, create writes zero to `*out_session_handle`, copies the config and reads the media input, then validates contents. Every safely returned error after that point leaves the output zero and the media slot bit-for-bit unchanged. The caller initializes the media slot to zero for no tools, or to its sole live prepared token. Only success writes one nonzero session token and zeroes a nonzero media slot. There is no safe status that both refuses create and consumes media.

For quantum, `out_result` names 24 readable/writable bytes aligned to 8, with `struct_size = OD_PRODUCT_SESSION_QUANTUM_RESULT_SIZE_V1 = 24`. Check pointer, address range and exact size before reserving execution. Every non-OK return leaves all 24 bytes unchanged. On success the implementation writes the complete result only after worker execution has finished; it retains no caller output pointer. The result has offsets 0/4/8/16 for the four declared fields and no implicit padding.

## Transactional create and token ownership

Session handles are opaque nonzero `uint64_t` registry identifiers, not pointers or authentication capabilities. They are process-local, never reused during the process lifetime, and separate from the media-token namespace. Do not serialize, duplicate ownership by copying the number, transfer across processes/control, or use either registry after `fork`. Zero, unknown, destroyed and already-consumed session tokens return `INVALID_HANDLE`, without dereferencing caller-supplied addresses. The caller must use the right namespace; scalar handles cannot detect accidental numerical equality with an unrelated live token.

Create checks, in order: pointer/ranges; zero session output; config/firmware length; required capabilities; reservation of the single session slot and available session identifier; optional reservation of the matching Ready media token; firmware validation and fallible worker/board construction; commit. A nonzero media token must match the existing registry's Ready entry. A matching token already reserved by create is `BUSY`; zero is the explicit no-media input. Unknown, released or transferred tokens are `INVALID_HANDLE`. No raw token may manufacture or reconstitute a snapshot.

The session reservation is not externally usable. With tools, reservation prevents release, preparation and another transfer from taking the snapshot while create is in progress. Existing media release keeps its specified status domain: a token temporarily reserved by create is not Ready and release returns its existing `OD_TOOLS_MEDIA_INVALID_HANDLE_V1`, consuming nothing; prepare remains `OD_TOOLS_MEDIA_BUSY_V1`. The legitimate owner must not concurrently release or reuse the borrowed media slot. These checks protect internal invariants, not concurrent mutation of caller memory.

All recoverable failure points must precede irreversible ownership transfer, or use an ownership-preserving rollback. The same original owned snapshot, including its bytes and token, remains available on every safely returned refusal. Building topology/resources with borrowed metadata and transferring the backend only after preflight is one permissible design; an attach operation returning its input on refusal is another. The original consuming `ToolsDiskSnapshot::attach(self, ...)` loses the snapshot on refusal and does not meet this contract; the internal `try_attach` seam returns it on safe refusal. Do not copy the image as a substitute for transaction design, reopen the source or recapture/reverify it.

On a safe failure, the Rust worker first destroys every temporary board/backend reference, exits and is joined; the media reservation then restores the original Ready token, the session slot is released, and only then may create return. No unpublished token or worker remains for the caller to clean up. Exhaustion, spawn and setup refusals follow the same rule.

On success a single commit consumes the media entry, transfers its exact owned snapshot to the session, publishes the session identifier and completes the handle writes. No safe failure is permitted after that commit. The media registry becomes empty and may prepare a later resource; that new token does not alter the active session. After commit, only session teardown releases the attached snapshot. VMHost still owns the sole returned session token, including when a START response cannot be delivered. On any failed attempt VMHost releases its retained media token and requires new explicit admission for another START; refusal does not authorize automatic retry.

## Worker, execution and STOP

The ABI uses a Rust proxy and one dedicated Rust owner thread. The proxy/registry and owned command data may cross threads; the board, bound CPU cells, JIT resources and other `!Send`/`!Sync` values are created, used and destroyed on that owner. No `unsafe impl Send/Sync` may move the machine or bypass its contracts. Swift need not preserve native thread identity across calls. There are no ABI callbacks.

Create prepares the machine in idle state and never fetches or executes a guest instruction, starts an automatic quantum, or schedules a timer that executes CPU. The owner waits for an explicit quantum command after publishing create completion. The future VMHost route must finish writing the successful START RESULT before submitting its first quantum; failure to write it triggers destroy with no guest execution. Existing control v2 is unchanged and currently offers no negotiated product/tools route that satisfies this rule.

`run_quantum` synchronously submits exactly one bounded execution request and waits for its result. `instruction_budget` is in `[1, OD_PRODUCT_SESSION_MAX_QUANTUM_BUDGET_V1 = 65536]`; zero or a larger value is `INVALID_ARGUMENT`, never an unlimited run. Budget units and partial REP progress follow the existing unified CPU loop; they are not a wall-clock deadline. No instruction is replayed between calls, and CPU/MSR/descriptor/PCI/interrupt/clock state and bindings persist. The one-shot diagnostic `run_firmware_unified_guest` wrapper must not be invoked afresh for each quantum: entry descriptor modelling and binding initialization occur once per session.

The proxy reserves at most one quantum until execution and result delivery to the calling thread finish. Another quantum or destroy while that reservation is live returns `BUSY` promptly, without queueing a second execution or waiting to destroy the machine. Independent caller threads may query identification or request STOP. Callers synchronize handle-slot ownership and prevent new operations before destroy; no call may retain a pointer into the machine.

`request_stop` looks up the live proxy and atomically sets its sticky stop flag outside the owner command queue. It does not wait for quantum completion, join, free resources, or claim that CPU has stopped. It is safe concurrently with a running quantum; repeating it on a live stopped or terminal session returns `OK`. It is not an async-signal-safe API because registry lookup may lock. The owner polls before the first fetch and at the existing cooperative instruction/REP boundaries during execution. A request arriving after a quantum has completed is retained for the next quantum; once observed no subsequent quantum executes instructions. There is no maximum wall-clock STOP latency or preemption of an individual host operation.

The result's `instructions_retired` is the current call's retired count, not a cumulative instruction counter or RIP; `virtual_ns` is the board's cumulative virtual time at return. No host time, exception object, debug string or borrowed pointer crosses this result. At offsets 0 and 4, the implementation writes 24 and one of these outcomes:

| Value | Constant suffix (`OD_PRODUCT_SESSION_QUANTUM_*_V1`) | Meaning |
|---:|---|---|
| 1 | `BUDGET_EXHAUSTED` | Nonterminal; bounded execution yielded and may resume. |
| 2 | `STOPPED` | Sticky host STOP was observed; terminal. |
| 3 | `HALTED` | The engine reported a terminal HLT; interruptible HLT handled inside the engine is not this outcome. |
| 4 | `SHUTDOWN` | Existing board stop reason is guest S5/shutdown; terminal. |
| 5 | `RESET_REQUESTED` | Existing board stop reason is guest reset; terminal, with no automatic reboot or replay. |
| 6 | `GUEST_FAILED` | An unhandled guest fault, unsupported instruction or guest execution refusal ended the engine run; terminal. |

A delivered guest exception that continues execution is not `GUEST_FAILED`. An internal integration/backend invariant error, host panic, ABI violation or memory corruption must not be mapped to a guest outcome. A safely reportable engine integration failure returns `MACHINE_ERROR`, leaves result unchanged and permanently marks the session failed; execution state may have progressed and must not be retried. There are no structured failure-detail fields in v1. Process-fatal failures follow VMHost termination policy; no unwind crosses C and no catch-all recovery is introduced.

After a successful terminal result, later quantum calls return `OK` with the same terminal outcome, zero retired instructions and unchanged virtual time. Host STOP does not overwrite an already established guest terminal outcome. A failed session instead refuses quantum with `INVALID_STATE`; request_stop remains harmless and destroy remains required. When STOP races a terminal guest boundary, the first terminal condition actually observed by the owner wins; the result must not report both or fabricate a shutdown acknowledgement.

## Destroy and status domain

Destroy on an idle, terminal or failed live proxy closes further admission, sends teardown to its owner, waits for all CPU/device activity to cease, drops bindings/board/backend/snapshot on that thread and joins it. Only after teardown does it remove the registry entry and return `OK`. It never runs CPU to make progress, flushes an ordinary disk, publishes guest completion, or retries create. No recoverable teardown failure may silently free a live worker or token: `MACHINE_ERROR` retains the handle in failed state for explicit teardown policy; a fatal internal failure terminates VMHost. Registry lookup/STOP store and destroy retirement are synchronized so a racing stop either affects the still-live flag or returns `INVALID_HANDLE` after retirement.

After successful destroy the caller clears its local slot; double destroy and stale quantum/STOP return `INVALID_HANDLE`. No subordinate API is implied. Failed destroy consumes nothing; `BUSY` requires the active quantum caller to finish before teardown. A disconnected VMHost first closes new admission, requests STOP, drains its one outstanding quantum, and destroys/joins; losing transport never authorizes reconnection to, or replay of, the old session.

All functions with status returns use this closed product namespace; these numbers are not media, display, S0-09 or wire statuses:

| Value | Constant (`OD_PRODUCT_SESSION_*_V1`) | Meaning |
|---:|---|---|
| 0 | `OK` | Requested operation completed under its stated rules. |
| 1 | `INVALID_ARGUMENT` | Invalid pointer/range, config/result layout/content, firmware length or quantum budget. |
| 2 | `UNSUPPORTED_HOST` | Required product/profile/tools capability is unavailable. |
| 3 | `INVALID_HANDLE` | Zero/unknown/stale session token, or nonzero tools token not available for transfer. |
| 4 | `BUSY` | Session slot/quantum/teardown or matching media transfer is already reserved. |
| 5 | `HANDLE_EXHAUSTED` | No never-reused session identifier remains. |
| 6 | `INVALID_FIRMWARE` | Existing firmware image validation refused its contents or required version. |
| 7 | `MACHINE_ERROR` | Safely reportable worker creation, board setup, execution integration or teardown failure. |
| 8 | `INVALID_STATE` | Quantum requested on a failed session. |

Quantum checks result/budget before handle lookup, then live state and admission reservation. Stop returns only `OK` or `INVALID_HANDLE`; destroy returns only `OK`, `INVALID_HANDLE`, `BUSY` or safely reportable `MACHINE_ERROR`. Create never returns a nonzero session output on refusal. No `errno`, trusted-publisher, durable-storage or guest-compatibility result is provided. A raw wire status must be mapped explicitly by a future adapter.

## Implementation and verification gates

This document is a draft, not evidence that the current internals already satisfy it. The internal media registry has an ownership-preserving transfer reservation and attach commit connected to a private session registry; no public product session is exported. The original `ToolsNvmeConfig` couples owned bytes with topology and its consuming snapshot attach loses the snapshot on refusal; a separate empty tools topology and `try_attach` seam that returns ownership on validation refusal are now present. A successful attach cannot be detached or rolled back. Product-session integration and its independent review are still required before the tools bit can be set. The internal Windows unified executor retains board and profile cells across calls; its private registry is not connected to the product ABI, and the complete quantum and reset gates below remain open. Existing host-stop machinery is a building block, not evidence for this proxy's concurrency contract.

Implementation slices must check C/Rust layout and offsets; pointer alignment/overflow/all overlaps and untouched outputs on refusal; all config/firmware/budget bounds; zero-media and genuine prepared-registry transfer; exact snapshot/token rollback at each fallible create boundary; create reservation/exhaustion and stale/double token behavior; one worker's construction/execution/destruction identity without unsafe Send; no CPU before create return and first explicit quantum; state-preserving multi-quantum execution; early/in-flight/late/repeated STOP; simultaneous quantum/destroy/STOP; failure-state teardown and no leaked reservations. Private failure/pause seams may be used only in tests, never exported admission or trust overrides.

The future negotiated control extension needs separate normative work for product profile/configuration, prepared-media admission and START ordering. Do not change [CONTROL_PROTOCOL_V2](../../protocols/control/CONTROL_PROTOCOL_V2.md), its fixed layouts or ordinary-disk `unsupported_durability` policy as part of this draft. Positive production trust, firmware storage-handle exclusion on a tools image, Windows boot/driver discovery and guest-agent gates require separate evidence, including [ISSUE-736](../KNOWN_ISSUES.md#issue-736--s11-27-pci-only-tools-ещё-не-подключён-к-product-session). No builds, runtime tests, guest runs or performance results are claimed by this document.
