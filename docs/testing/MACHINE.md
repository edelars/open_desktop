# Методика проверки машины: текущий срез

Методика сбора evidence и критерии гостевых Linux-сценариев этапа 5 вынесены в [LINUX_STAND.md](LINUX_STAND.md). Документ ниже остаётся методикой ограниченных machine/CPU slices и сам по себе не подтверждает Linux guest workloads.

S4-00a evidence capture 2026-11-05 сверяет binary hashes по
[S2-40d](../reports/S2_40D_ARTIFACT_DIGEST_RECHECK.md), фиксирует recovered
Ubuntu 7.0.0-38.38 source/config hashes, совпадающие Build IDs и равенство 38
общих allocated file-backed ELF sections. Это не аутентифицирует mirror download и не
связывает source/config с binary; полный список ограничений и команд находится
в [S4-00a report](../reports/STAGE_4_S4-00A_2026-11-05.md). S4-00/S4-01 и
полная source provenance остаются открытыми.

## Область

Эта методика покрывает S4-02—S4-10a и bounded S4-06b/S4-06c/S4-11b: валидируемую physical
map, production RAM owner, committed-write notification, синхронную MMIO/PIO
bus, диагностический CPU memory bridge, uncached translation probe, bounded
tracked RAM access и два CPU-connected paged MOV forms. Она не проверяет полную
CPU paging matrix, guest exception delivery, APIC, JIT, firmware или Linux.

## Локальный набор

Команды выполняются из корня checkout:

```text
cargo fmt --all -- --check
cargo check -p od-machine --all-targets --offline
cargo test -p od-machine --offline -- --test-threads=1
cargo test -p od-isa --locked --offline page_fault
git diff --check
```

Тесты `od-machine` должны подтверждать:

1. checked range overflow, overlap и physical-width boundary;
2. width 64 с последним адресом `u64::MAX`;
3. общий RAM budget до allocation;
4. zeroed backing и little-endian scalar accesses;
5. hole/ROM/reserved rejection;
6. cross-region access без частичной записи и без callback;
7. ровно одно уведомление после успешной полной RAM-записи;
8. обычные guest-byte accesses, пересекающие детерминированную 16 KiB границу,
   без предположения о host page size.
9. MMIO widths 1/2/4/8, PIO widths 1/2/4 и отказ PIO Qword;
10. PIO endpoint `65536`, oversized range rejection и overlap/binding checks;
11. unknown/misaligned/read-only device accesses без device side effects;
12. отказ до dispatch для cross-window access без partial RAM/device effects.
13. execution regression через `od_isa::execute::run` и
    `IdentityMemoryAdapter`: fetch/load/store, unmapped fault, CPU state/RIP,
    retirement, RAM и committed callback;
14. explicit rejection atomic/fence operations в diagnostic flat mode (S6-20: включая единый `atomic_rmw_integer`, через который идут все LOCK-формы и XCHG m, без чтения и записи).
15. four-level 4 KiB literal page tables: geometry, canonicality before reads,
    physical36/CR3, present/reserved/PS, cumulative permissions, WP/NXE,
    literal PFEC, trace, table-read errors and no A/D mutation;
16. PTE mutation and CR3 changes are observed on the next call, proving no TLB
    or translation cache in the probe.
17. `od-isa` PFEC helper matches literal nonpresent, write, reserved, NX-fetch
    and descriptor-table cases; record vector/error/address/RIP fields stay
    distinct and retain full `AccessContext`.
18. The `od-machine` orchestration converts only probe page faults; translated,
    noncanonical, unsupported-page-size and table-read results remain distinct.
    Page tables (including A/D bits) remain byte-for-byte unchanged.
19. Tracked RAM access commits missing A bits immediately during a valid walk,
    preserves those effects on later nonpresent/reserved/protection/table-read
    failures, commits D only for an allowed write after full RAM operand
    validation, and commits the operand last.
20. The tracked API accepts Read/Write widths 1/2/4/8 and Fetch remains
    byte-only; current success cases cover Read Dword, Write Byte/Word and
    Fetch Byte. Already-set A/D bits do not cause duplicate writes or callbacks,
    ROM/reserved/MMIO errors remain distinct, and cross-page/unsupported
    RAM-only accesses have no operand effect.
21. Present PS entries at PDPT/PD return the exact unsupported-page-size result
    without descendant or operand access; pure probes remain mutation-free, and
    tracked ancestor A updates are retained in order while the rejected entry
    remains unchanged.
22. Nonpresent+PS keeps nonpresent precedence; PML4 bit 7 remains a reserved
    bit, PT bit 7 remains admitted for 4 KiB, and reserved-address/NXE cases do
    not invent huge-page support or change the admission boundary.
23. Same-page Read/Write widths 1/2/4/8 cover the last fitting offsets and exact
    bytes; crossing requests return `CrossesPage` before any walk with empty
    trace/journal, zero A updates, no callback and unchanged RAM.
24. Crossing admission wins over noncanonical or inaccessible-table candidates
    and is independent of prospective RAM/RAM, RAM/hole and RAM/MMIO targets;
    it never splits a device or operand access.
25. A successful same-page call remains committed when a later crossing call is
    rejected. Adjacent caller-issued Fetch bytes use separate reports; a later
    fault does not erase the earlier byte or its A/D/callback effects.
26. `Long64ProbeConfig::from_cpu_state` requires CR0 before CR4, preserves raw
    CR0/CR4/CR3/EFER inputs through existing validation, and returns exact
    missing/invalid configuration errors without changing CPU state or memory.
27. Rebuilding snapshots after CR0/CR4 or explicit CR3 changes observes the new
    translation context while the old snapshot remains unchanged; explicit EFER
    inputs are preserved and validated; distinct roots produce distinct literal
    physical translations.
28. The experimental pure-translation cache passes preflight parity against the
    uncached probe, caches only successful 4 KiB walks, reports Hit versus Walk,
    and leaves pure-probe RAM unchanged; release performance evidence belongs
    to the separate [S4-13a report](../reports/STAGE_4_S4-13a_2026-11-05.md).
29. S4-14a verifies that `TranslationProbeCache::clear` is idempotent and does
    not write page-table RAM or A/D bits; a successful entry follows
    `Walk -> Hit -> clear -> Walk -> Hit` with literal translation metadata.
30. Failed replacement is not retained: the failed request returns `Walk`, the
    cache is empty, and the next matching request walks before becoming a hit.
31. Ending the cache scope permits a page-table remap and construction of a new
    cache, which observes the new physical page; recreated caches also observe
    leaf RW tighten/relax and NX Fetch rights with PFEC `0x07` and `0x15`.
32. Explicit page-table writes report their committed `(address, length)` range;
    cache probe itself produces no callbacks or page-table A/D mutation.
33. S4-21a runs real fetch/load/store bytes through `IdentityMemoryAdapter`,
    preserves CPU state and the `rflags_defined` mask across one budget versus
    multiple quanta, and returns `WorkLimit` without automatic continuation.
34. Pause/resume leaves CPU state unchanged; STOP is idempotent, wins before
    fetch and at an execution poll point, and prevents later `run` calls.
35. S4-21a keeps halted, architectural fault, unsupported instruction, backend
    memory error and stop-address outcomes distinct; it does not claim HLT
    wakeup, reset, IRQ, MMU or JIT lifecycle.
36. S4-22a checks zero/rounding/large virtual-clock conversions, atomic time/TSC
    overflow rejection and split-advance equivalence; time does not advance from
    execution, budgets, polling or host calls.
37. Bounded RDTSC uses the caller-driven clock and preserves EDX:EAX, RIP and
    `rflags_defined` across split budgets. TSD/CPL denial, fetch-boundary failure,
    zero budget and invalid defined masks remain explicit outcomes.
38. S4-23a verifies fixed-capacity one-shot deadlines: equal deadlines preserve
    insertion order, reschedule gets a new position, `deadline <= now` is due,
    and `pop_due` removes at most one event.
39. Duplicate/full/not-found operations, cancellation of due events, `u64`
    extremes and sequence rebasing leave the queue unchanged or ordered by the
    documented contract; VirtualClock readiness does not advance time.
40. S4-23b checks that `EventGeneration` starts at zero, every queue operation
    rejects a stale generation before lookup/capacity checks or mutation, and
    extracted events are validated before use. Successful reset clears pending
    events and sequence while retaining capacity; stale reset and generation
    exhaustion preserve entries, sequence, capacity and clock. Deadline/order
    semantics remain unchanged, and reset never advances `VirtualClock`.
41. S4-23c checks bounded UART RX payload capacity and dispatch ordering:
    generation, STOP, event budget, then readiness. Deadlines and equal-deadline
    order remain owned by `EventQueue`. Successful injection removes exactly one
    event/payload; `ReceiverBusy` preserves the earliest event, payload,
    deadline and order for retry. Reset invalidates stale pending work without
    changing `VirtualClock`, CPU state or HLT state.
42. S4-22b checks that `PagedVcpuSession` owns one explicitly configured
    `VirtualClock`, RX readiness uses only its `now_ns`, and neither run nor
    polling advances time. Split and whole advances match; pause, STOP and
    terminal states reject advancement, while active guest HLT permits clock
    progression without wakeup or RX dispatch. Reset preserves time; invalid
    frequency and checked arithmetic overflow do not mutate state.
43. S4-23d checks the owner-facing RX controls: stale generations are rejected
    before lifecycle/queue admission even after reset and key reuse; cancel and
    reschedule retain `EventQueue` ordering; ReceiverBusy preserves payload
    semantics; duplicate/full/not-found and pause/STOP/HLT/terminal failures
    leave queue contents, CPU and clock unchanged. Next-deadline queries
    are read-only in all states. No event wakes HLT.
44. S4-23e checks private capacity-one replacement, cancellation and
    generation invalidation of previously extracted events. Wrong capacity,
    stale generation and generation exhaustion leave the queue unchanged.

## S4-23d generation-aware paged RX control

`cargo test -p od-machine --lib paged_vcpu_session::tests --offline --
--test-threads=1` passed 11 tests. They check stale schedule/cancel/reschedule
requests after successful reset and key reuse, and that failed reset preserves
the old generation. Due-event cancellation and earlier/later/equal-deadline
rescheduling retain the queue ordering contract. Under `ReceiverBusy`, a
pending payload can be moved or cancelled without duplicate delivery. Stale,
duplicate, full, not-found and lifecycle errors preserve queue contents, CPU
state and clock; a read-only next-deadline query remains available. Paused,
stopped, terminal and halted owners reject current-generation mutations, and no
event wakes HLT. `cargo check -p od-machine --all-targets --offline`, workspace fmt
and diff check passed. Independent Sol/high review found no code findings. See
[S4-23d report](../reports/STAGE_4_S4-23D_2026-11-07.md).

## S4-23e single-slot deadline replacement

`cargo test -p od-machine --lib event_queue::tests --offline` passed 16 tests.
They cover replacing a full single slot, replacing after extraction, cancelling
pending/extracted events, stale generation, wrong capacity and generation
exhaustion atomicity. `cargo check -p od-machine --all-targets --offline`,
`cargo fmt --all -- --check` and `git diff --check` passed. Independent
Sol/high review found no code findings. This private queue operation does not
yet schedule or dispatch a Local APIC timer. See the
[S4-23e report](../reports/STAGE_4_S4-23E_2026-11-07.md).

## Интерпретация

Успешные локальные тесты подтверждают только перечисленный Rust-контракт,
flat identity integration, tracked RAM-only effects и targeted `od-isa`
PFEC/record tests, pure translation probe, S4-10a rejection boundary, S4-11a
cross-page admission and bounded S4-11b qword read, S4-12a snapshot bridge, S4-13a pure-cache experiment,
S4-14a cache lifecycle boundary, S4-21a diagnostic vCPU session и S4-22a
caller-driven clock/RDTSC boundary, S4-22b paged-session time ownership,
S4-23a bounded deadline queue, S4-23b reset-generation boundary, S4-23c
bounded UART RX event delivery and S4-23d owner-facing RX control.
Они не являются physical x86 evidence и не
подтверждают, что guest 4 KiB
страницы уже имеют независимые paging permissions. Отдельные failure values не
являются автоматически архитектурными `#PF`.

После изменения кода Graphify обновляется командой `graphify update .`. При
переходе к MMU/CPU-срезам каждый тест должен дополнительно сохранять fault state,
CR2, A/D effects и source of expected result.

## S4-01a: diagnostic CPU-to-RAM baseline

The [S4-01a report](../reports/STAGE_4_S4-01A_2026-11-05.md) records a fresh
run of the exact CPU-through-RAM integration test and a separate immutable
page-walk snapshot control. Run both exact commands from that report and
require one executed test per command. The integration contract covers
`od_isa::execute::run → IdentityMemoryAdapter → MachineBus → PhysicalMemory`
in diagnostic flat identity mode (`linear == physical`); it is not a Linux
machine manifest. This baseline does not establish CPU-integrated paging,
`#PF` delivery/retry, JIT, privileged hardware behavior or Linux boot. The
captured host page size is metadata only; it does not parameterize guest test
memory.

## S4-06b: bounded CPU-connected paged MOV

Baseline revision: `b2a093c`. The reviewed code files are listed in the
[S4-06b report](../reports/STAGE_4_S4-06B_2026-11-05.md). From the repository
root, reproduce the package-level checks with:

```text
cargo test -p od-isa --locked --offline
cargo test -p od-machine --locked --offline
cargo check --workspace --all-targets --locked --offline
cargo fmt --all -- --check
python3 tools/check_layout.py
git diff --check
```

The independent `gpt-6.1-sol/high` review reran the two package test commands:
`od-isa` passed 2,014 unit tests and `od-machine` passed 85 tests. The author
reported 8 `PagedMov` CPU tests, 3 legacy CR0 tests, 2 legacy CR4 tests, and
the `paged_mov_step` integration target's 8 tests passing; the package-level
runs include these regressions. Workspace check, formatting, layout and diff
checks passed. The review approved the complete code diff with no P0–P3
findings.

Coverage includes both exact encodings, one-step retirement, CR0/CR4 admission,
`Explicit` origin with preserved CPL, `rflags_defined`, literal non-identity
translations, PFEC and saved RIP, A/D and callback ordering, aliasing,
unchanged read buffers on error, non-partial operand writes, and distinct
architectural/backend/unsupported outcomes.

This does not establish full paging, TLB/invalidation, CR2 commit or exception
delivery/retry, cross-page operands, REP/stack/atomic semantics, JIT, IRQ/devices,
SMP or Linux boot. ISSUE-054 remains open for cross-page/partial progress,
REP/RMW and broader rollback consumers.

## S4-06c: CPU-connected paged MOV to MMIO

The [S4-06c report](../reports/STAGE_4_S4-06C_2026-11-05.md) and manifest
record the focused device-dispatch and ordering evidence. The tests use the
existing `step_paged_mov` path with a literal guest mapping from the operand
GVA to a bound MMIO range. The device double records `DeviceAccess`, payload
and event order alongside committed-write callbacks.

The positive cases require a nonzero device read value to reach the MOV
destination, a write to carry the exact qword and device offset/width, exactly
one device operation, and A/D callbacks before MMIO dispatch. Negative cases
require permission failure to avoid the device call and device backend failure
to preserve CPU state and retirement count while retaining prior A/D effects.
The MMIO device contract requires failure before visible device-side effects.

Focused reproduction, check results, reviewer findings, and open boundaries
are recorded in the S4-06c report and JSON manifest. This does not test cross-page
device transactions, retries, device read/modify/write, exception delivery,
TLB/JIT, IRQs or the complete paging matrix.

## S4-11b: CPU-connected cross-page qword load

The [S4-11b report](../reports/STAGE_4_S4-11B_2026-11-05.md) and evidence
manifest record all seven offsets of an 8-byte operand across a 4 KiB boundary.
The fixture maps the two virtual pages to distinct, non-contiguous RAM pages.
Positive cases check the assembled little-endian qword, RAX/RIP, retirement,
preserved flags, no D-bit update and the ordered A-update journal.

Negative cases fault on the second page as not-present or supervisor-only,
verify the exact `PageFaultRecord`/PFEC/address/RIP/context, preserve the CPU
destination and caller buffer, and retain A updates committed by earlier walks.
RAM+hole and RAM+MMIO combinations must fail without device dispatch or a
partial operand value. A page-table alias case confirms both walks and A
updates precede operand sampling. Cross-page stores and device splitting remain
outside this method.

## S4-11c: CPU-connected cross-page dword read

`od_machine::step_paged_mov_dword_read` admits a separate exact Long64 `8B 03`
(`MOV EAX,[RBX]`) profile. Reproduce with
`cargo test -p od-machine --test paged_mov_step --locked --offline s4_11c`.
The same-page RAM case is the control; crossing offsets `0xffd`, `0xffe` and
`0xfff` use two non-contiguous RAM mappings. Tests check zero-extension, RIP+2,
single retirement, unchanged qword profile neighbors, alias sampling after
both A-bit updates, no D update, exact second-page #PF data and refusal of
cross-page MMIO dispatch. This is a synthetic installed-Long64 profile, not a
full guest or hardware acceptance.

## S4-11d: CPU-connected cross-page instruction fetch

Reproduce with `cargo test -p od-machine --test paged_mov_step --locked --offline s4_11d`.
The exact `8B 03` profile places the opcode at linear page offset `0xfff`, the
ModRM byte on a second non-contiguous RAM code page and the dword operand on a
separate RAM page. Success checks the normal single retirement. Second-fetch
nonpresent and NX faults check PFEC `0x10`/`0x11`, the faulting linear byte,
saved RIP, full CPU rollback, no retirement and no operand-page walk. A hole or
MMIO second code page must fail without device callback. A decoder unit control
places one-byte HLT at the last byte of a page and verifies no next-page fetch;
HLT is not admitted by the CPU profile. This does not establish general
cross-page instruction-fetch support.

## S4-11e: CPU-connected cross-page word read

Reproduce with `cargo test -p od-machine --test paged_mov_step --locked --offline s4_11e`
and `cargo test -p od-machine --lib --locked --offline failed_second_cross_page_walk_keeps_caller_buffer_unchanged`.
The exact `66 8B 03` (`MOV AX,[RBX]`) profile checks same-page RAM and an operand
starting at offset `0xfff` across two non-contiguous RAM pages. Success preserves
RAX[63:16], updates AX, advances RIP by 3 and retires once. CPL0 non-present and
CPL3 supervisor-only second-page faults verify exact PFEC, fault byte, saved RIP,
no CPU/buffer commit or retirement, prior A updates and no D update. RAM holes,
same-page/cross-page MMIO, alias walk-then-sample and profile exclusions are
covered. CPL0 and CPL3 require AC=0. This is a synthetic bounded profile, not
general cross-page memory or hardware acceptance.

## S4-11f: CPU-connected cross-page word instruction fetch

Reproduce with `cargo test -p od-machine --test paged_mov_step --locked --offline s4_11f`.
The exact `66 8B 03` profile executes only at CPL0 with AC clear and NXE enabled.
Starts at offsets `0xffe` and `0xfff` fetch from non-contiguous RAM code pages;
the operand remains within a separate RAM page. Offset `0xffd` is the same-page
control with the next page absent. Check exact second-page non-present/NX fetch
faults (`0x10`/`0x11`), original RIP and linear fault byte, saved CPU state, A
updates, no D, and no operand walk or retirement. A missing or MMIO code page
must not dispatch a device. A case with both a fetch fault and unavailable
operand verifies fetch priority. The existing S4-11e profile remains restricted
to same-page instruction fetch. Reject other encodings, CPL3 and AC=1 through
both the specialized and generic profile entries. Reject a word operand at
data offset `0xfff` after decode and before any operand walk; reject CR0-only
profile entry through both run and step APIs before fetch. This is not general
cross-page fetch support.

## S4-24a: bounded COM1 polling TX

Baseline revision: `6aeb2dd` (the reviewed UART changes were present in the
shared worktree after this baseline). The [S4-24a report](../reports/STAGE_4_S4-24A_2026-11-05.md)
records the bounded profile and review result. Reproduce the focused checks
from the repository root:

```text
cargo test -p od-machine --lib uart16550::tests --locked --offline
cargo test -p od-machine --test uart16550_polling --locked --offline
cargo test -p od-machine --lib bus::tests --locked --offline
cargo check -p od-machine --all-targets --locked --offline
cargo fmt --all -- --check
python3 tools/check_layout.py
git diff --check
```

Recorded results: 7 UART unit tests, 2 UART PIO integration tests and 4
existing `MachineBus` tests passed; the package all-targets check, formatting,
layout and diff checks passed. Independent `gpt-6.1-sol/high` review approved
the code diff with no P0–P3 findings.

The integration path binds the device to COM1 and checks byte PIO through the
production bus, DLAB divisor selection without accidental TX, the literal
`THRE/TEMT` transitions, raw byte completion, busy/unsupported access atomicity,
and reset through a handle that aliases the bus-owned state. This verifies only
the synchronous bounded TX endpoint. Baud timing, FIFO, IRQ4, Linux serial
compatibility, guest boot and scheduler behavior are not covered. Parent
S4-24 remains open.

## S4-24b: bounded CPU PIO and COM1 RX

The [S4-24b report](../reports/STAGE_4_S4-24B_2026-11-05.md) records the
accepted CPU-to-PIO slice and independent review. The bounded profile is
`DiagnosticCpl0PioU8V1`: only bare `EC`/`EE` in Long64 CPL0, with CR0/CR4
`None`; fetch uses flat identity RAM. Each successful call performs one byte
PIO callback and one retirement. `IN AL,DX` preserves upper RAX and consumes
the single injected UART RX byte; `OUT DX,AL` uses the existing bounded TX
holding/shift path. Failed fetch or PIO operations do not retire or mutate CPU
state.

Recorded verification from the implementation and independent review:

```text
cargo test -p od-isa --locked --offline                  # 2014 unit + 7 integration passed
cargo test -p od-machine --locked --offline              # 98 passed
cargo check -p od-isa --all-targets --locked --offline   # passed
cargo check --workspace --all-targets --locked --offline # passed
cargo fmt --all -- --check                              # passed
git diff --check                                         # passed
```

The targeted PIO integration tests cover successful byte IN/OUT, exactly one
callback and retirement, upper-RAX preservation, RBR read-clear, `LSR.DR`,
unmapped-port errors, fetch errors, unsupported instructions, CPL rejection
and unchanged CPU state on failures. UART RX accepts one injected byte,
reports data ready while it is pending, rejects a second injection until the
guest reads the first, and returns `DeviceError::WriteOnly` when the empty RBR
is read. The full `od-machine` suite and `od-isa` package tests were reported
successful; the independent `gpt-6.1-sol/high` review approved the complete
code slice with no P0–P3 findings.

These results do not establish IOPL/TSS checks, other I/O widths, immediate or
REP/string forms, IRQ delivery, APIC, Linux serial-driver compatibility or
Linux boot. Parent S4-24 remains open.

## S4-24c: bounded paged CPU PIO

The [S4-24c report](../reports/STAGE_4_S4-24C_2026-11-05.md) records the
accepted paged CPU-to-PIO slice and independent review. `step_paged_pio_u8`
uses profile `PagedCpl0PioU8V1`: bare `EC`/`EE`, Long64 CPL0, with CR3/EFER
validated by the existing `Long64ProbeConfig` four-level 4 KiB configuration.
Fetch follows guest page tables with `AccessOrigin::Explicit`. Literal fault
coverage expects PFEC `0x10` for not-present and `0x11` for NX protection.

The CPU entry accepts an already-selected `GuestMemory` and performs only
CPU-side CR0/CR4 and profile admission. The machine entry validates CR3/EFER
through the existing `Long64ProbeConfig` and supplies the real page-aware
memory adapter. The machine acceptance executes `MOV RAX,[RBX]` then `OUT DX,AL` with no host
mutation between steps and passes the first result's definedness into the
second. UART output is checked against the guest-loaded byte. On a PIO failure,
CPU/definedness are unchanged while already committed A/D writes and callbacks
remain. Full tests passed: `od-isa --all-targets` — 2,014 unit, 6 paged and 7
legacy tests; `od-machine --all-targets` — 105 tests, including 7 paged.

Recorded additional checks: package checks, formatting, diff check and layout
check passed; workspace check, JSON/link validation and independent
`gpt-6.1-sol/high` review also passed with no P0–P3 findings. These checks do not establish a mixed-instruction runner,
exception delivery/CR2 update, IOPL/TSS, IRQ/APIC, scheduler, baud timing, JIT
or Linux behavior. Parent S4-24 remains open.

## S4-24d: guest UART RX→IN→OUT echo

`cargo test -p od-machine --lib paged_vcpu_session::tests --offline --
--test-threads=1` passed 13 tests, including strict profile selection,
profile-preserving reset and receiver release after guest `IN`. The runner CLI
suite passed 9 tests: RX values `0x00`, `0x80`, `0xff`, exact RAX/RIP/TX
prefixes under budgets and cancellation, empty-RBR PIO failure, mismatched or
absent expectation, invalid bytes/options, and filenames equal to option names.
The build CLI suite passed 2 tests, including identical ELF and raw artifacts
from two builds followed by the real builder→runner echo path.

`cargo check -p od-runner --all-targets --offline`, formatting and diff checks
passed. `python3 tools/check_layout.py` remains blocked by the pre-existing
unmapped root `smoke/` (`ISSUE-056`). Independent Sol/high code and documentation
reviews passed without remaining findings. This proves one-shot polling echo;
it does not prove guest LSR polling loops, IRQ/APIC, HLT wakeup, baud timing or
the full S4-24 acceptance. See [report](../reports/STAGE_4_S4-24D_2026-11-07.md).

## S4-25a: fixed-edge Local APIC register core

Run `cargo test -p od-machine --lib local_apic::tests --offline --
--test-threads=1` for the focused register/state matrix. The tests attach the
device through `MachineBus` at `0xFEE00000` and cover reset, software
enable/disable with retained IRR/ISR, TPR/PPR priority classes, pending
inspection, one-time acknowledge, same-vector retrigger while in service, EOI,
read-only banks, unsupported offsets/width/alignment/reserved values and
rejection atomicity. `cargo check -p od-machine --all-targets --offline`,
`cargo fmt --all -- --check` and `git diff --check` also passed.

This is local device evidence only. The xAPIC version register, LVT, base-MSR
control, default board registration, IOAPIC, level interrupts, timers, CPU IRQ
delivery, handler execution, IDT/IF/shadow behavior, HLT wakeup and Linux boot
are not covered. The selected register behavior is based on Intel SDM release
093, Volume 3A, Chapter 13. See the [slice report](../reports/STAGE_4_S4-25A_2026-11-07.md).

## S4-28a1 one-shot Local APIC timer

Run `cargo test -p od-machine --lib local_apic::tests --offline` and
`cargo test -p od-machine --lib io_apic::tests --offline`. The Local APIC tests
cover timer MMIO through `MachineBus`, initial/current count boundaries,
divider encodings and rejection of divider changes while armed, zero/cancel/
rearm, due dispatch, masked expiry, reset and global-disable invalidation,
software-disable mask/rejection behavior, legal/illegal LVT vectors, unmasked
IOAPIC level-vector conflicts, generation exhaustion and atomic failure when
an edge cannot be posted. The IOAPIC tests verify the fallible
pair-reset API preserves the established level-route behavior.

`cargo check -p od-machine --all-targets --offline`,
`cargo fmt --all -- --check` and `git diff --check` passed. Local APIC: 19 passed;
IOAPIC: 11 passed. Independent Sol/high review passed after fixing the software
disable behavior. This device-only slice has no vCPU clock integration,
production event pump, CPU entry, HLT wakeup or periodic mode. See the
[S4-28a1 report](../reports/STAGE_4_S4-28A1_2026-11-07.md).

## S4-28a2 shared vCPU/APIC clock

Run `cargo check -p od-machine --all-targets --offline` and
`cargo test -p od-machine --lib --offline`. The integration case creates one clock handle,
shares it between a session and Local APIC timer, advances only through the
Runnable session, and checks RDTSC, Current Count, deadline dispatch and IRR
at matching timestamps. It verifies exclusive clock advancer ownership,
APIC-local advance rejection, and that due dispatch during Paused/Stopped
leaves the event pending with `Busy`. All 190 package tests passed, including
33 diagnostic session, 19 Local APIC and 6 virtual clock tests. The all-targets
build, formatting and diff checks are recorded in
the [S4-28a2 report](../reports/STAGE_4_S4-28A2_2026-11-07.md). This proves
clock identity for this device path only; automatic dispatch, CPU delivery,
HLT progression/wakeup and production scheduling are outside this slice.

## S4-28a3 shared timer wake from HLT

Run `cargo test -p od-machine --lib diagnostic_vcpu::tests::shared_timer_advances_and_wakes_halt_wait --offline -- --exact`, then `cargo check -p od-machine --all-targets --offline` and `cargo test -p od-machine --lib --offline`. The integration case verifies `DiagnosticHaltWait` advances the shared clock only in Waiting, overflow preserves time, timer expiry posts IRR, APIC entry wakes HLT, a second due event remains pending while the wake is Entered, and `into_running` reopens dispatch. The guest handler executes IRETQ, after which RDTSC reads the time advanced during HLT. APIC/clock lock order is checked by review; all 191 package tests passed. No automatic polling, host-time source, periodic timer or production scheduler is exercised. See the [S4-28a3 report](../reports/STAGE_4_S4-28A3_2026-11-07.md).

<a id="s4-28a4-caller-driven-periodic-apic-timer"></a>

## S4-28a4 caller-driven periodic APIC timer

Run `cargo test -p od-machine --lib local_apic::tests --offline`, then
`cargo check -p od-machine --all-targets --offline` and
`cargo test -p od-machine --lib --offline`. Verify the initial expiration
boundary, periodic count wrap, fractional interval phase and next deadline
after an overdue dispatch. A large virtual-time advance must yield at most one
IRR edge per dispatch and rearm to the first future boundary. Masked expiry
must rearm without IRR; unmasking must not replay it. Verify repeated periods
while the vector is in ISR and after EOI, zero-count cancel, reprogram, reset,
overflow/generation atomicity, and that a closed shared-clock HLT dispatch gate
retains the due event. `dispatch_timer` remains explicit; tests do not establish
automatic scheduling or Linux timer compatibility. See the [S4-28a4 report](../reports/STAGE_4_S4-28A4_2026-11-07.md).

## S4-25b: CPU-owned IA32_APIC_BASE enable

Run `cargo test -p od-isa --lib apic_base_tests --offline` and
`cargo test -p od-machine --lib local_apic::tests --offline -- --test-threads=1`.
The CPU profile tests bare `RDMSR`/`WRMSR` readback, exact fixed values,
retirement, reserved-bit `#GP(0)`, unsupported relocation/BSP/x2APIC values,
Ring3 privilege fault, STOP/budget/fetch exits, active STI-shadow rejection
before fetch and unrelated decoder forms remaining outside the profile. The
machine tests verify the typed write effect is applied before the helper
returns, disable reset/MMIO blocking, same-value preservation, re-enable and
SVR behavior. `cargo check -p od-isa -p od-machine --all-targets --offline`,
`cargo fmt --all -- --check` and `git diff --check` passed. Independent
Sol/high review found two P2 boundary issues; both were fixed and confirmed
closed. See the [slice report](../reports/STAGE_4_S4-25B_2026-11-07.md).

This does not integrate the profile into `PagedVcpuSession` or default board
wiring. Direct CPU-step callers must apply a returned effect before another
guest/device operation; only `step_apic_base_msr` supplies synchronous device
application. xAPIC base relocation, x2APIC, CPU interrupt delivery, IDT/IF,
handler execution, HLT wakeup and Linux discovery are not covered.

## S4-25c: xAPIC Fixed self-IPI

Run `cargo test -p od-machine --lib local_apic::tests --offline -- --test-threads=1`.
The six focused tests include ICR readback, high-only write without dispatch,
low-write dispatch, the Fixed Self path from IRR through priority eligibility,
acknowledge/ISR and EOI, repeated same-vector commands before and after
acknowledge, TPR priority blocking, software-disable and global-disable
behavior, reset clearing both ICR halves, and rejection atomicity for invalid
delivery/shorthand/vector/trigger/level/reserved/width/alignment. Also run
`cargo check -p od-machine --all-targets --offline`,
`cargo fmt --all -- --check` and `git diff --check`; all passed. Independent
Sol/high review found and closed one P2 issue: the read-only Delivery Status
bit is ignored on write, while it continues to read Idle; reserved bits remain
rejected. The source is Intel SDM release 093, Volume 3A,
§§13.6.1–13.6.2.3 and 13.8.3–13.8.5. See the [slice report](../reports/STAGE_4_S4-25C_2026-11-07.md).

These checks establish only local APIC device-state transitions. They do not
establish APIC bus messaging, CPU interrupt acceptance or handler execution,
IF/IDT semantics, HLT wakeup, external destinations, IOAPIC, default board
wiring or Linux boot.

## S4-25d: bounded CR8 ↔ xAPIC TPR

Run `cargo test -p od-isa --lib cr8::tests --offline` and
`cargo test -p od-machine --lib cr8 --offline -- --test-threads=1`. The focused
coverage checks exact MOV encodings, CPL and reserved-bit faults, LOCK/fetch/
STOP/budget boundaries, canonical48 fetch boundaries, APIC admission, TPR
readback and low-nibble clearing, and self-IPI vector `0x51` blocked at TPR
class 5 then made eligible at class 4 before acknowledge/EOI. It also confirms
pending/ISR persistence and failure non-retirement. Run
`cargo check -p od-isa -p od-machine --all-targets --offline`,
`cargo fmt --all -- --check` and `git diff --check`; record the actual result
in the slice report. Independent Sol/high review must close findings before
acceptance. The profile does not test general CR8 decoding, CPU handler
delivery, `PagedVcpuSession`, JIT, default board wiring or guest boot. See the
[slice report](../reports/STAGE_4_S4-25D_2026-11-07.md).

## S4-25e Local APIC закрытие

Запуск: `cargo test -p od-machine --lib local_apic --offline -- --test-threads=1`
(30 тестов, из них 8 новых; прежние 22 прошли без изменения ожиданий). Новые
тесты: матрица reset (свежее устройство и пути `reset`, `reset_checked`,
`reset_pair`, global disable/enable читают одинаковые значения всех регистров,
включая 3 банка ISR/TMR/IRR по 8 слов и LVT Timer = mask), veto `reset` при
Remote IRR и очистка TMR/route через `reset_pair`, spurious (`SVR[7:0]` при
поднятом TPR, пришедшем выше векторе, software disable, reset и global disable;
spurious не меняет IRR/ISR/TMR/PPR), masked LVT Timer (expiry не меняет
IRR/ISR/TMR и не воспроизводится после снятия маски; маска читается в момент
expiry, а не при arm; periodic), неподдерживаемые LVT/Version/ESR-смещения без
эффекта, таблица eligibility (17 строк TPR/ISR/IRR: класс строго выше PPR,
самый старший вектор IRR, software disable) и EOI самого старшего ISR, а также
перебор всех смещений `0..0x1000` по всем ширинам и пространствам, таблица
reserved-бит/read-only регистров и отказ при global disable: любое отклонение
оставляет `PairState` равным снимку до обращения.

Инъекции регрессий проверяют, что тесты ловят поломку (после каждой код
возвращался): EOI без снятия ISR — 8 падений; EOI снимает наименьший вектор —
2; игнор маски в `dispatch_timer` — 4; сравнение класса `>=` вместо `>` — 6;
фиксированный spurious-вектор — 1. Затем точечно: `--lib diagnostic_vcpu` (34),
`--lib uart` (13), `--lib io_apic` (11), `--test stage4_uart_irq_probe` (10),
`cargo fmt --all -- --check`. Это проверяет только регистровую модель одного
Local APIC; не проверяются x2APIC, NMI/ExtINT, прочие LVT, CPU delivery и Linux.
См. [отчёт](../reports/STAGE_4_S4-25E_2026-11-08.md).

## S4-25f Local APIC для Linux probe

Запуск: `cargo test -p od-machine --lib local_apic --offline -- --test-threads=1`
(39 тестов: 30 прежних и 9 новых). Новые тесты: Version `0x00030014` читается
и read-only (запись `ReadOnly`, состояние не меняется), reset-матрица
LINT0/LINT1/Error LVT = mask `0x10000`, хранение и маска (значения Linux:
LINT0 ExtINT `0x700`, LINT1 NMI `0x400`, Error `0xfe`; все допустимые delivery
mode; Delivery Status и Remote IRR при записи отбрасываются; зарезервированные
биты и delivery mode `001/011/110` — `UnsupportedConfiguration`), отсутствие
влияния на IRR/ISR/TMR, software disable маскирует три LVT, а снятие маски при
software disable отклоняется без изменений, ESR write-then-read (запись
защёлкивает накопленный лог и очищает его; чтение не очищает; записанное
значение игнорируется; запись не меняет IRR/ISR/TMR и прочие регистры), DFR/LDR
(хранение без routing), Perf `0x340`/Thermal `0x330`/CMCI `0x2f0` дают
`UnknownOffset` и не меняют состояние, неверное пространство/ширина/выравнивание
новых регистров не меняют состояние. Источника ошибок ESR в модели нет, поэтому
лог в тестах заполняется прямой записью в `State`; это проверка механизма, а не
реальной ошибки. Прежние тесты расширены только перечнем регистров: ожидания
`UnknownOffset` для `0x30`, `0x280`, `0x350`, `0x360`, `0x370` заменены (см.
[отчёт](../reports/STAGE_4_S4-25F_2026-11-09.md)). Инъекции: LINT0 теряет mask
при записи — 1 падение, Version `0x10` — 1, ESR не очищает лог — 2, software
disable не маскирует LINT0 — 1, reset LINT0 = 0 — 2. Затем `--lib
diagnostic_vcpu` (34), `--lib uart` (13), `--lib io_apic` (11), `--test
stage4_uart_irq_probe` (10), `cargo fmt --all -- --check`. Тесты не проверяют
доставку с LINT-пинов, NMI, Error LVT delivery, CPUID, x2APIC и Linux (S4-38).

### S7-32, срез M: LVT счётчиков производительности `0x340`

Запуск: `cargo test -p od-machine --lib local_apic --offline -- --test-threads=1`
(86 тестов фильтра: 81 модуля `local_apic` — 76 прежних и 5 новых — и 5 тестов других модулей с
`local_apic` в имени). Новые тесты: `pmc_lvt_resets_masked_and_stores_vector_delivery_mode_and_mask`
(сброс `0x10000`, при software disable маскированная запись хранится, снятие маски отклоняется;
Fixed/SMI/NMI с маской и без; Delivery Status отбрасывается; вектор < 16 хранится; значение Linux
`0x400`), `windows_hal_local_unit_initialisation_is_accepted` (записи HAL Windows `ntkrnlmp` +
`0x569990` по порядку и линия PMI `0x100FF`/`0xFE`, запросов нет),
`linux_maxlvt_four_paths_are_accepted` (`lapic_setup_esr` и `clear_local_APIC` Linux 7.0 при
Max LVT = 4), `linux_ap_startup_with_maxlvt_four_clears_esr_around_init_and_startup` (запуск AP
Linux 7.0 при Max LVT > 3 на двух LAPIC: ESR = 0 и чтение, INIT assert/deassert, дважды ESR / STARTUP /
ESR, всего пять записей ESR; у AP ждут INIT и SIPI), `absent_thermal_and_cmci_lvts_match_the_cpu_identity`
(ни один CPUID-профиль не объявляет ACPI/TM/TM2, HWP/HFI листа 6, `IA32_MCG_CAP.MCG_CMCI_P`; профили
перечисляет `every_cpuid_profile` — цепочка исчерпывающего `match`, новый вариант не скомпилируется,
пока его туда не добавят). Изменены: Version
`0x00040014` и согласованность Max LVT + 1 = числу реализованных LVT на устройстве с таймером
(`version_reads_integrated_five_lvt_and_is_read_only`); `LVT_REGS` включает `0x340`, поэтому
сброс, маскирование при software disable и отсутствие влияния на IRR/ISR/TMR проверяются и для
PMC (`storage_lvts_reset_masked_and_store_mask_and_vector`, `storage_lvts_have_no_effect_on_requests`,
`software_disable_masks_new_lvts_and_unmask_is_refused_until_enable`); перебор ошибочных обращений
содержит `0x340` в реализованных и 14 отвергаемых записей PMC (режимы `001/011/101/110/111`, в том
числе маскированные INIT/ExtINT, биты 11, 13, 14, 15, 17, 31, выше 32); `0x340` добавлен в
`dirty`, reset-матрицу (с ревью — и путь `reset_all`), INIT-сброс и проверку ширины/выравнивания;
состояние снимков `vm_snapshot` содержит немаскированный PMC (`dirty`: `0x400`), поэтому сброс платы и
восстановление снимка проверяют и его; перебор режимов доставки LINT (`000/010/100/101/111`) идёт для
`0x350` и `0x360`; `UnknownOffset` закреплён только
за `0x2f0`/`0x330` (`lvt_entries_without_a_model_are_unsupported_without_effect`,
`thermal_and_cmci_stay_unknown_offset`). Литерал Version обновлён в
`without_the_linux_profile_the_lapic_has_no_timer_as_before` (`firmware_board.rs`) и
`the_guest_reads_the_lapic_version_and_the_ioapic_version_under_the_apic_profile`
(`linux_direct.rs`). Инъекции (после каждой файл возвращался копией): Version `0x00030014` — 1
падение, software disable не маскирует PMC — 1, PMC принимает INIT/ExtINT — 1, сброс PMC = 0 — 3,
Delivery Status хранится — 1, PMC никогда не снимает маску — 9, LINT теряет ExtINT — 5; по ревью:
`reset_all` сохраняет PMC — 1 (`local_apic`) и 2 (`vm_snapshot`), восстановление снимка маскирует PMC —
1 (`vm_snapshot`), LINT1 сужен до Fixed/SMI/NMI — 1. Гостевые
проверки (Windows, Linux `stage4a-apic`, единый цикл Linux) — в [отчёте этапа 7, срез M](../reports/STAGE_7_REPORT.md#срез-m-lvt-счётчиков-производительности-локального-apic-2026-11-26).

## S4-26a: fixed-edge IOAPIC route

Run `cargo test -p od-machine --lib io_apic::tests --offline -- --test-threads=1`
and `cargo test -p od-machine --lib local_apic::tests --offline -- --test-threads=1`.
The four IOAPIC tests cover reset and selector/readback, independent route
halves, read-only status writes, masked edge loss, no dispatch on unmask or
high-to-high, new-edge vector updates, pending IRR behavior, TPR blocking,
acknowledge/EOI, disabled-destination retry, and failure atomicity. Nine Local
APIC tests provide adjacent device regression coverage. Also run
`cargo check -p od-machine --all-targets --offline`,
`cargo fmt --all -- --check` and `git diff --check`; all passed. Independent
Sol/high review found and closed the P2 on read-only Delivery Status/Remote IRR
writes; no findings remain. The tests do not establish level delivery, other
IOAPIC routes, default board wiring, CPU handler execution or Linux boot. See
the [slice report](../reports/STAGE_4_S4-26A_2026-11-07.md).

## S4-26b: fixed-level IOAPIC route

Run `cargo test -p od-machine --lib io_apic::tests --offline -- --test-threads=1`
and `cargo test -p od-machine --lib local_apic::tests --offline -- --test-threads=1`.
The eleven IOAPIC tests cover level acceptance and TMR/Remote IRR state, TPR
eligibility, acknowledge/EOI retrigger, asserted/deasserted and masked/unmasked
transitions, nested edge compatibility, route-change conflict rejection,
disabled-destination edge retry, vector reservation while a level route is
masked/inactive, SVR-disabled assert/unmask rejection, software-disable veto,
and independent versus coordinated reset.
The reset regression verifies that each independent reset preserves the other
controller and that outstanding Remote IRR vetoes both without mutation. Ten
Local APIC tests cover adjacent register, priority, self-IPI, CR8 and APIC-base
behavior. `cargo check -p od-machine --all-targets --offline`,
`cargo fmt --all -- --check` and `git diff --check` passed. Independent
Sol/high review initially found a P2 reset-state regression; it was fixed and
the changed slice passed repeat review. Graphify and layout results are in the
[S4-26b report](../reports/STAGE_4_S4-26B_2026-11-07.md). This does not
establish guest CPU interrupt/handler delivery, board registration or Linux
discovery.

## S4-26c IOAPIC ID/Version и окно

Запуск: `cargo test -p od-machine --lib io_apic --offline -- --test-threads=1`
(19 тестов: 11 прежних и 8 новых). Новые тесты: чтение ID (`0x01000000`),
Version (`0x00170020`: версия `0x20`, MRE 23) и Arbitration ID (`0x01000000`) через
IOREGSEL/IOWIN; ID пишется только в битах 27:24 (Arbitration ID следует за ним,
reset возвращает 1), запись reserved-битов ID и любая запись в Version/Arbitration
ID — `UnsupportedConfiguration` без изменения снимка `PairState` (с S7-32, срез N, запись в
Version/Arbitration ID принимается без изменений, см. ниже); чтение и запись
всех 24 redirection entries (low/high), независимость входов, запись high только
0, отсутствие входа 24; записи через окно меняют маску, vector и trigger INTIN4 и
реально меняют доставку, а остальные входы никогда не доставляют и не имеют
Remote IRR; неизвестные селекторы (`0x03..=0x0F`, `0x40`, `0x41`, `0x80`, `0xFE`,
`0xFF`) дают `UnknownOffset` на чтение и запись без изменения снимка; недопустимые
vector (0, 1, 15, 0xFF при unmasked), все семь не-Fixed delivery mode (в том числе
зарезервированные `011`/`110`; masked и unmasked), logical destination mode
(бит 11), polarity, reserved-биты и ненулевой high dword отклоняются для входов 0,
4 и 23 без изменения снимка; политика: masked entry допускает любой vector; на входах без линии под маской
хранится active-low (бит 13, pin 9), без маски — отказ без изменения снимка (кроме формы
level/active-low pin 9, принимаемой S4-38L8e; тесты `sci_*` и `other_unsupported_entry_fields_stay_refused_with_the_sci_form_accepted`
в `io_apic.rs`, гостевые `the_sci_rte_write_is_accepted_under_the_apic_profile` и
`stage4a_keeps_the_sci_rte_write_a_typed_error` в `linux_direct.rs`),
INTIN4 по-прежнему отказывает active-low.
Согласование с MADT: тест `model_agrees_with_the_firmware_madt` читает ID из байтов
MADT в реальном blob-фикстуре S4-31d/g, число входов из константы прошивки
`IOAPIC_PIN_COUNT` (в MADT его нет) и сверяет с ID/MRE модели.
Ожидание одного прежнего теста изменено (см.
[отчёт](../reports/STAGE_4_S4-26C_2026-11-09.md)): `reset_registers_and_rejected_accesses_are_atomic`
использовал селектор 1 как «неизвестный», теперь это Version, и тест берёт
селектор 3 (и ожидает его при чтении IOREGSEL). Инъекции: MRE 22 — 3 падения,
reset-ID 2 — 3, Version `0x17_0011` — 3, vector < 16 допущен — 2, delivery mode
допущен — 2, Version стал записываемым — 1, `IOAPIC_PIN_COUNT` 16 в прошивке — 1. Затем `--lib apic_pair`, `--lib local_apic`, `--lib uart`,
`--test stage4_uart_irq_probe`, `cargo fmt --all -- --check`. Тесты не
проверяют logical destination routing, несколько IOAPIC, MSI, доставку с входов
кроме INTIN4 и приём Linux (S4-38).

### S7-32, срез N: запись в Version и Arbitration ID IOAPIC

Запуск: `cargo test -p od-machine --lib io_apic --offline -- --test-threads=1` (57 тестов: 56
прежних и 1 новый). Тест `id_is_writable_in_27_24_only_and_version_arbitration_ignore_writes`
(прежде `…_are_read_only`): запись reserved-битов ID по-прежнему отказ без изменений; запись `0`,
`0x00170020` и `0xFFFFFFFF` в Version и `0`, `0x06000000`, `0xFFFFFFFF` в Arbitration ID принимается,
снимок `PairState` не меняется, чтения Version и Arbitration ID прежние (перед записями состояние далеко от сброса: INTIN4 — немаскированный уровневый маршрут `0x51` с поднятой линией и Remote IRR, вход 7 — `MASK | 0x77` с адресатом 3; в конце они читаются прежними); значение `0x1_0000_0000`
прямо в устройство на этих селекторах — `UnsupportedConfiguration` без изменений (82093AA Table 2,
§3.2.1–3.2.3). Новый `windows_hal_io_unit_initialisation_is_accepted` повторяет инициализацию IOAPIC
HAL Windows (`ntkrnlmp` + `0x5697b0`, ISSUE-701): две записи 0 в Version с чтением (оба —
`0x00170020`), запись ID `чтение | 1 << 24`, для всех 24 входов чтение low, low `0x000100FF`, high `0`;
итог — ID `0x01000000`, все входы `0x000100FF`/`0`, запросов в LAPIC нет, подъём INTIN4 под маской
ничего не доставляет. Инъекции (файл возвращался копией): отказ снова — 2 падения, запись в Version
меняет ID — 1, без проверки ширины — 1, правило только для Version — 1; по ревью — запись сбрасывает
таблицу перенаправления, снимает Remote IRR INTIN4, маскирует INTIN4, обнуляет адресат входа 7 — по 1. Затем полный
`cargo test -p od-machine --lib`, `cargo fmt --all -- --check`, `cargo check --workspace --all-targets`;
комментарии `IOAPIC_ID`/`IOAPIC_PIN_COUNT` прошивки (`acpi/madt.rs`) исправлены без изменения числа
строк — host-тесты прошивки и SHA-256 ROM (`5e47acc1…`, совпадает с `fw-l.bin`) проверены. Гостевой
прогон — [отчёт этапа 7, срез N](../reports/STAGE_7_REPORT.md#срез-n-запись-в-read-only-регистры-ioapic-2026-11-26).

### S7-32, срез O: ICW2 8259 в режиме 8086 и листы CPUID 2–6 Windows-профиля

**8259** (`cargo test -p od-machine --lib pic_8259 --offline`, 41 тест: 38 прежних с переделанным
тестом ICW2/ICW3 и 3 новых). `every_icw2_is_accepted_and_stored_as_written` — все 256 значений ICW2
у обоих кристаллов принимаются, хранятся как записаны и переводят автомат к ICW3, остальное
состояние ICW1 не меняется (IMR 0); `unsupported_icw3_is_refused_and_the_step_can_be_retried`
(бывший `unsupported_icw2_icw3_…`) — ICW3 по-прежнему строгий, после ICW2 `0xD8`;
`windows_hal_init_sequence_is_accepted_on_both_chips` — последовательность HAL Windows
(`ntkrnlmp` + `0x56a500`: ICW1 `0x11`, ICW2 `0xD8`, ICW3 `0x04`/`0x02`, ICW4 `0x01`, OCW1 `0xFF`)
через реальные привязки портов шины, полный снимок обоих кристаллов, IMR читается `0xFF`, фронт под
маской ничего не даёт; `irq_tests::the_vector_is_t7_t3_of_icw2_with_the_line_in_bits_2_to_0` — для
ICW2 `0xD8`, `0xDF`, `0x30`, `0x37`, `0xFF`, `0x07` и каждой линии 0–7 вектор `(ICW2 & 0xF8) | line`
(оракул по таблице «Content of Interrupt Vector Byte for 8086 System Mode» даташита 8259A
231468-003), сумма `ICW2 + line` при ненулевых битах 2:0 не подтверждается и ничего не меняет, INTA
ставит ISR, EOI снимает. Прежние тесты пути Linux (ICW2 `0x30`/`0x38`, векторы `0x30`–`0x35`,
`stage4_pit_irq0_probe`) проходят без правок ожиданий. Инъекции (файл возвращался копией): вектор
`ICW2 + line` в обеих функциях — 1 падение, только в `acknowledge` — 1, маска `0xF0` — 1, ICW2 снова
строгий — 4, ICW2 хранится маскированным — 1, ICW3 без проверки — 1.

**CPUID** (`cargo test -p od-isa --lib cpuid --offline`, 31 тест, 3 новых;
`cargo test -p od-isa --test s2_57_cpuid_windows --test s2_58_cpuid_windows --offline`, 19 и 13).
`windows_leaves_2_3_5_and_6_are_the_slice_o_values` — лист 2 по байтам (AL = 01H, единственный
ненулевой дескриптор FFH, бит 31 регистров 0), листы 3 и 5 нули (MONITOR не объявлен), лист 6 —
только ARAT; `windows_leaf_4_enumerates_the_caches_of_the_identity_and_ends` — тип, уровень,
self-initializing, строка 64 (= строке `CLFLUSH` листа 1), разделы, ассоциативность, наборы и
размер каждого кэша по формуле SDM Vol. 1 Table 21-14, под-листы 4, 5, `0x100`, `u32::MAX` —
нули; `windows_leaf_4_follows_the_vcpu_topology` — для 2, 4, 64, 65, 255 vCPU поля EAX[31:26] и
EAX[25:14] (L1 — 0; числа больше 4 — выше предела платы `MAX_VCPUS` — закрепляют только границу 6-битного поля ядер, 63) и три слова, посчитанные вручную; у прочих профилей листа 4 нет.
Обновлены ожидания максимального листа (6), список нулевых листов и `CPUID` в Long64 (`mov ecx`
под-листа для листа 4). Инъекции: максимум 5 — 1 падение (и `cpuid_in_long64_…` интеграционного
теста), без ARAT — 1, под-лист 4 и выше повторяет L3 (цикл гостя не кончится) — 2, лист 4 без
под-листа — 2 (и интеграционный тест), общий L1 — 1, без границы поля ядер — 1, дескриптор FEH —
1, лист 5 как у идентичности — 2, `query_for_vcpu` без под-листа — 2, HWP в листе 6 —
`absent_thermal_and_cmci_lvts_match_the_cpu_identity` (`od-machine`). Затем полные `cargo test -p od-isa`,
`cargo test -p od-machine --lib`, `cargo test -p od-runner`, `cargo check --workspace --all-targets`,
`cargo fmt --all -- --check`, `python3 tests/system/firmware_boot_smoke.py`. Гостевой прогон Windows —
[отчёт этапа 7, срез O](../reports/STAGE_7_REPORT.md#срез-o-icw2-8259-и-arat-в-cpuid-windows-профиля-2026-11-26); Linux не повторялся: путь Linux (ICW2
`0x30`/`0x38`, Linux-профили CPUID) не изменился.

### S7-32, срез Q: доставка исключений гостю по SDM

**Модель SDM** (`cargo test -p od-isa --test s7_32_exception_delivery --offline`, 12 тестов). Модель доставки
написана в тесте заново по Intel SDM 325462-093US (Vol. 3A Table 7-1, 7-4, 7-5, §7.12–§7.14, Vol. 3B §20.3.1.1,
порядок проверок псевдокода Vol. 2A «INT n») и проходит те же проверки по виду памяти только на чтение; память
теста — страницы с отсутствием и защитой от записи (`#PF` с кодом P/W/U) и инъекцией backend-ошибки.
`every_vector_from_cpl0_and_cpl3_matches_the_model` — 16 событий (fault-векторы 0, 5, 6, 7, 10–14, 16, 17, 19,
20, 21; trap `#DB`; abort `#MC`) × CPL0/CPL3 × шлюзы `0x8E`/`0x8F`/`0xEE` × IST 0/1/7 × три смещения RSP × три
набора RFLAGS × бит Accessed: 5 184 доставки, результат, состояние целиком, кадр по словам, CR2;
`a_broken_delivery_raises_the_sdm_exception_and_table_7_5_decides` — 16 событий × 22 поломки доставки × шлюз `#DF`
(IST 1, сломан так же, нулевой) × CPL0/CPL3 против модели, достигнуты serial-доставки `#GP`/`#NP`/`#TS`/`#SS`/`#PF`,
`#DF` и shutdown; `two_broken_checks_raise_the_exception_of_the_earlier_one` — пары поломок в порядке псевдокода (стек и неканонический текущий RSP раньше RIP обработчика, DPL раньше P дескриптора, бит S и тип раньше P шлюза и др.: первое вложенное исключение названо явно); сверка записей — без вложенных исключений ровно слова кадра и бит Accessed по порядку; ручные кадры `#DE`, `#PF` с CPL3 и `#DB`; конструкторы по Table 7-1; классические цепочки;
кадр поперёк страницы; отказы модели без записи; тень `Blocking`; backend-ошибки; shutdown через IST-`#DF`; форма
`#DE` Windows. В модуле — `interrupt::exception::tests::table_7_5_pairs`. Прежние тесты доставок
(`cpl0_profile_set`, 1 682) проходят без правок ожиданий.

**Плата и turbo** (`cargo test -p od-machine --lib --offline`). Новые: `cpl0_set_board_windows_divide_error_under_try_continues_at_the_scope_target`
(функция ядра `+0xbed1a0` байт в байт с данными, обработчик делает то, что SEH ядра: 23 ретирации, RAX/RDX/R8 не
тронуты, кадр с RIP `idiv` и RF = 1), `cpl0_set_board_a_not_present_divide_gate_is_a_double_fault_on_the_ist_stack`,
`cpl0_set_board_delivers_a_ud_through_its_gate`, `cpl0_set_board_page_fault_through_a_gate_beyond_the_idt_limit_is_a_triple_fault`,
`cpl0_set_board_page_fault_with_an_unmapped_stack_is_a_triple_fault`,
`user_mode_facade_a_cpl3_ud_is_delivered_through_rsp0_and_through_an_ist`,
`guest_only_a_nested_page_fault_drops_the_cache_too`, по ревью — `guest_only_a_triple_fault_with_a_page_fault_in_its_chain_drops_the_cache`, `cpl0_set_board_page_fault_observations_are_for_a_page_fault_entered_as_itself`, `native_fault_delivery_needs_the_page_fault_record_of_the_instruction`; od-host — `paged_host_loop::tests::s6_42c::s7_32q_a_native_triple_fault_is_the_shutdown_of_the_vcpu`; `turbo::tests::exceptions_after_generated_code_match_the_general_step`
(шесть исключений после сгенерированного кода, обработчик `HLT` и обработчик с возвратом: turbo равен общему шагу).
Переписаны тесты прежних остановок, которые по SDM — вложенные исключения или тройная ошибка (список — в
[отчёте этапа 7, срез Q](../reports/STAGE_7_REPORT.md#срез-q-доставка-исключений-гостю-по-sdm-2026-11-27)).

**Инъекции** (16, исходный файл возвращался): RF кадра fault, правило contributory → `#PF`, бит EXT, порядок тип/P,
IST, CR2 вложенного `#PF`, RF кадра trap, `activity` shutdown, селектор `#TS`, код `#DF`, `#GP` 32-битного
обработчика, `#SS` неканонического стека TSS, сохранённый RIP вложенного исключения, счётчик `#GP` платы, доставка
только `#PF`/`#GP` на плате — пойманы; сброс кэша при вложенном `#PF` — пойман после добавления
`guest_only_a_nested_page_fault_drops_the_cache_too`. По ревью ещё 9, все пойманы: тройная ошибка нативного шага как «не доставлено», RIP обработчика раньше стека, без проверки текущего RSP, P дескриптора раньше DPL, тип не present шлюза без бита S, без `FaultRipMismatch`, тройная ошибка без сброса кэша, наблюдения для любого доставленного `#PF` (после проверки `first_page_fault` регистратора), бит Accessed пишется при A = 1.

**Итоговые проверки** (свой `CARGO_TARGET_DIR`; после доработки по ревью — один раз на итоговом коде): `cargo test -p od-isa` —
7 140 тестов, 53 бинарника, 0 отказов (`s7_32_exception_delivery` 12, `cpl0_profile_set` 1 682);
`cargo test -p od-machine --lib` — 2 720, 18 ignored, 0 отказов (из них `cpl0_set_board*` 69, `guest_only*` 15,
`user_mode_facade*` 14, `set_facade*` 29, `irq_hook` 18, `nmi::` 8); `cargo test -p od-host --lib paged_host_loop` — 93,
1 ignored, 0 отказов; `cargo test -p od-runner` — 1 118, 5 ignored, 0 отказов;
`cargo check --workspace --all-targets --offline` — чисто (предупреждения прежние: `s7_31i_ldmxcsr`, `page_walk.rs`,
`bus.rs`, od-host); `cargo fmt --all -- --check` — чисто; `python3 tests/system/firmware_boot_smoke.py` — код 0
(до доработки; транскрипты прошивки не менялись, доработка путь прошивки не трогает). Linux (рецепт S6-21 `stage4a-apic`, `--seed 24301`, бюджет 2,5·10⁹, 1 296 с):
до доработки (доработка путь Linux не меняет: см. отчёт) запись остановки совпадает со срезом M поле в поле (`budget_exhausted`, 2 499 983 194 ретирации, 11 286 в CPL3, 18 072
прерывания, 35 исключений — 34 `#PF` и 1 `#GP`), COM1 тот же (23 101 байт, SHA-256 `0ca15a89…`), проверка
`build_stage6_smp_initramfs.py --verify-report` — код 0. Гостевой прогон Windows —
[отчёт этапа 7, срез Q](../reports/STAGE_7_REPORT.md#срез-q-доставка-исключений-гостю-по-sdm-2026-11-27); запись данных —
[`s7-32q-exception-delivery.json`](../reports/data/stage7/s7-32q-exception-delivery.json). Независимое ревью — «доработать»,
после исправлений повторное — «принять».

### S7-32, срез R: CR0.WP = 0 в наборе CPL0, снимок обходчика и журнал `MOV CR0`

**ISA** (`cargo test -p od-isa --test cpl0_profile_set --offline`). Новые:
`s7_32_slice_r_cr0_wp_is_cleared_and_restored_by_every_mov_cr0_form` (формы RAX, RCX, R14; CR0 с AM/CD и без; состояние
целиком, RIP, неопределённость флагов, без обращений к памяти), `s7_32_slice_r_a_cr0_without_wp_is_admitted_at_the_entry_and_pe_pg_stay_outside`,
`s7_32_slice_r_the_windows_wp_window_clears_and_restores_cr0_and_cr8` (окно ядра `+0xc185d8…+0xc18635` байт в байт с
членом CR8). Ожидания изменены только в пунктах WP: `cr0_write_outside_policy_is_unsupported_without_mutation`,
`cr0_am_does_not_widen_the_policy_to_other_bits`, `mov_cr0_rdi_follows_the_set_policy_...`.

**Плата, адаптер, turbo** (`cargo test -p od-machine --lib --offline`). Плата (`linux_direct`):
`cpl0_set_board_a_cleared_wp_writes_a_read_only_page_and_the_restored_wp_faults` (страница супервизора и пользовательская
страница только для чтения, один квант: запись при WP = 0, `#PF` с кодом 3 после восстановления; контроль без снятия WP),
`cpl0_set_board_a_quantum_split_inside_the_wp_window_changes_nothing` (вызовы по k = 1…7 инструкций с постоянным кэшем
выборки `WriteWatch` и `GuestOnly`), `cpl0_set_board_every_cr0_of_the_set_policy_is_a_walker_cr0` (48 значений CR0 политики),
`cpl0_set_board_the_windows_wp_smc_probe_returns_zero_and_the_journal_shows_it` (проба `+0xc17394…+0xc17434` байт в байт
на цикле платы с членами CR8 и FP, цель `33 c0 ff c0 c3` в странице только для чтения: EAX = 0, байт восстановлен, журнал —
две записи с ECX = 0 и равным числом исключений), `cpl0_set_board_the_patchguard_wp_window_writes_ptes_and_read_only_pages`
(окно 2.4 сокращённое: PDE страницы 2 MiB R/W 0 → 1 → 0 через окно таблиц, переключение CR4.PGE после каждой записи,
16 байт в страницу только для чтения, `ret` в неё же, восстановление WP, вызов записанного `ret`; затем запись — `#PF` с
кодом 3 и CR2 на последней инструкции; проверяются RIP остановки, 31 ретирация, CR0 и CR4, 16 байт, байт `c3`, PDE снова
только для чтения), `cpl0_set_board_the_journal_records_a_faulting_and_a_refused_mov_cr0` (записи `#GP(0)` и `Unsupported`;
тот же прогон без журнала даёт то же состояние, выход, ретирации и исключения).
Адаптер: `s7_32_slice_r_write_rights_follow_cr0_wp_for_the_supervisor_only` (PTE супервизора/пользователя × WP × CPL;
ошибки 3 и 7, бит D). Turbo против общего шага (`turbo::tests::s7_32_slice_r_*`, 9): окно ядра (CR8 — NOP той же длины),
запись в страницу только для чтения сгенерированным кодом и формой с GS без шаблона, кванты по 1, 2, 3, 5, 8 инструкций,
проба SMC (кванты 1, 2, 3, 7), цель с медленно декодируемой формой (`65 8b 04 25 …`: до записи её декод лежит в `slow_insns`,
после — декод новых байтов), `REP STOSB`, окно PatchGuard (запись PTE, переключение CR4.PGE, копирование, `ret` в код), PTE
между двумя окнами (перенос на другой кадр и снятие P), представление TLB для общего шага. Модуль: `cr0_journal::tests`.
Сравнение с общим шагом не ловит ошибку, общую для обоих путей (снимок обходчика не пересобран — оба исполняют окно с WP = 1
одинаково), поэтому тесты окна PatchGuard, PTE между окнами (оба варианта) и разбиения кванта (программа с записью)
проверяют и абсолютный итог по RAM машины turbo (`Outcome::turbo`): записи окна в кадре страницы только для чтения, байт
`c3`, PTE, CR0 и CR4 после остановки, код ошибки, сохранённый RIP кадра `#PF` (инструкция после окна, а не запись внутри
него) и CR2. Окно ядра (`+0xc185d8…`) пишет только в стек (страница для записи): ошибку снимка в нём видит только
инвариант `debug_assert` на границе (в инъекции он снят).

**Runner** (`cargo test -p od-runner --offline`): `cr0_log_needs_the_unified_loop_and_a_limit_from_1_to_4096`,
`a_cr0_log_run_reports_the_journal_and_is_no_diagnostic_run`.

**Инъекции** (файл возвращался исходным, `work/s7-32/r/mut/`, второй прогон — после ревью на усиленных тестах): политика без
WP — 14 + 4 падения (od-machine + od-isa); цикл без пересборки снимка (инвариант снят) — 12, в том числе окно PatchGuard
turbo и платы, PTE между окнами только с вариантом «снятие P» (отдельный прогон: 1) и разбиение кванта turbo только с
программой записи (отдельный прогон: 1); окно ядра turbo при ней не падает (записей в страницы только для чтения нет, см. выше), тестов ISA она не касается (цикл — в od-machine);
пересборка только по CR4 — 12; ключ слота turbo без WP — 4; `view_host` без сравнения снимков — 1; политика допускает и
PG = 0 — 4 (od-isa, первый прогон: od-isa не менялся); блоки не удаляются при записи в код — 1 (проба SMC; в первом прогоне
падал и тест медленного декода — до его переделки при разборе следующей инъекции); `fast_translate` без WP — 4;
`table_written` пропускает листовой кадр — 1 (первый прогон); журнал без формы RAX — 1. Не пойманы и записаны с причиной: запись
`slow_insns` не удаляется при записи в код — не наблюдаема (следующий прогон компилирует цель заново, и `keep_decodes`
заменяет запись; тест проверяет, что запомнен декод новых байтов); листовой кадр сбрасывает только записи поиска — маскируется
(кадр снимается с наблюдения, следующий обход ставит его как новый, и `flush_write_tlb` очищает TLB записи всех слотов).

**Итоговые проверки** (один раз, свой `CARGO_TARGET_DIR`): `cargo fmt --all -- --check` — чисто;
`cargo check --workspace --all-targets --offline` — чисто (предупреждения прежние: `page_walk.rs`, `bus.rs`, od-host,
`s7_31i_ldmxcsr`); `cargo test -p od-isa` — 7 143, 0 отказов; `cargo test -p od-machine --lib` — 2 736, 18 ignored,
0 отказов; `cargo test -p od-runner` — 1 120, 5 ignored, 0 отказов; `cargo test -p od-testkit -p od-host -p od-jit` — 2 046,
15 ignored, 0 отказов; `python3 tests/system/firmware_boot_smoke.py` — код 0. Linux (рецепт S6-21 `stage4a-apic`, `--seed 24301`, 2,5·10⁹, 1 293 с,
`work/s7-32/r/lrun.sh`): запись совпадает со срезом Q во всех 177 полях (`budget_exhausted`, 2 499 983 194 ретирации,
11 286 в CPL3, 18 072 прерывания, 35 исключений — 34 `#PF` и 1 `#GP`, COM1 тот же); `--verify-report` — код 0.
Статистических полей (счётчиков кэша выборки и обходов) запись `linux-direct` без `OD_FETCH_CACHE_STATS` не содержит, сравнивать
нечего. Turbo против `--no-turbo` того же runner (`tools/bench/linux_boot_perf.py record` и `compare`, Linux через прошивку, ядро Linux патчит свой код в turbo): G100 и G3200 — `GOLDEN: MATCH` (G3200: 3,5 с turbo и 1 440 с общим шагом, строка `Run /init` в COM1, 21 005 прерываний, 190 инструкций CPL3). Прогоны Windows — [отчёт этапа 7, срез R](../reports/STAGE_7_REPORT.md#срез-r-cr0wp--0-в-наборе-cpl0-2026-11-27).
После ревью (только затронутые наборы, свой `CARGO_TARGET_DIR`): `cargo fmt --all -- --check` и `cargo check --workspace
--all-targets --offline` — чисто; `cargo test -p od-machine --lib` — 2 737, 18 ignored; `cargo test -p od-runner` — 1 120,
5 ignored; 0 отказов.

## S4-27a: caller-driven APIC interrupt entry

Run `cargo test -p od-machine --lib diagnostic_vcpu::tests --offline -- --test-threads=1`,
`cargo test -p od-machine --lib local_apic::tests --offline -- --test-threads=1`,
`cargo test -p od-machine --test diagnostic_vcpu_api --offline -- --test-threads=1`,
and `cargo test -p od-isa --lib interrupt::tests::every_stack_store_failure_keeps_cpu_state_and_prior_memory_writes --offline -- --test-threads=1`.
The end-to-end fixture configures INTIN4 as an active level route, accepts it
into the Local APIC, enters through the selected IDT gate, and successfully
retires the one-budget handler instruction that reads a RAM sentinel. It checks the exact same-CPL
five-qword frame, cleared IF, IRR→ISR transition, and Remote IRR retention until
EOI. Adjacent cases cover no eligible/masked route, IF masking, blocking STI
shadow, TPR ineligibility and a partial stack-write abort; the abort preserves
the pending APIC request, makes the session terminal and prevents retry.
`cargo check -p od-machine --all-targets --offline`, formatting and diff
validation passed. Independent Sol/high review found no remaining findings.
The caller must also certify no pending synchronous exception, debug/NMI event
or other interrupt inhibition, as required by the underlying ISA delivery
contract. A handler fault after successful entry does not roll back the entry
or APIC acknowledgement.
This does not test automatic instruction-boundary polling, IRET, guest EOI,
HLT wakeup, paged delivery or JIT. See the
[S4-27a report](../reports/STAGE_4_S4-27A_2026-11-07.md).

## S4-27b. Guest EOI, same-CPL IRETQ and resume

Run `cargo test -p od-machine --lib diagnostic_vcpu::tests --offline -- --test-threads=1`,
`cargo test -p od-machine --lib local_apic::tests --offline -- --test-threads=1`,
`cargo test -p od-machine --test diagnostic_vcpu_api --offline -- --test-threads=1`,
and the existing `od-isa` same-CPL IRETQ frame/failure tests. The 12 diagnostic
session cases include guest `MOV dword [0xFEE000B0],EAX` EOI through the
MachineBus MMIO path, the fixed IRETQ profile, and resumption of one interrupted
instruction. All 16 original RSP low-nibble alignments must restore the exact
RSP, RIP, CS, SS and RFLAGS; the resumed instruction reads a RAM sentinel.
Further cases cover deasserted and held level lines, one new request accepted
into IRR at EOI with CPU delivery deferred until the next caller boundary, and fetch/frame/CS/SS IRETQ read aborts after
EOI without CPU commit or repeat EOI; aborted sessions become terminal.
`cargo check -p od-machine --all-targets --offline`, fmt/diff, and independent
Sol/high review passed. This remains a caller-driven flat identity profile; it
does not establish paged IRETQ, automatic polling, HLT wakeup, JIT or Linux
acceptance. See the [S4-27b report](../reports/STAGE_4_S4-27B_2026-11-07.md).

## S4-27c: caller-driven STI-profile APIC quantum

Run `cargo test -p od-machine --lib diagnostic_vcpu::tests --offline -- --test-threads=1`,
`cargo check -p od-machine --all-targets --offline`, `cargo fmt --all -- --check`,
and `git diff --check`. The 18 diagnostic session tests cover a pending level
IRQ across `CLI; STI; NOP` caller quanta, selection only after the shadow
clears, TPR-blocked eligibility, the STI profile's restricted handler
instruction, delivery abort, and no-mutation admission rejection for
insufficient flag definedness, missing shadow, configured TSC, non-Running
activity, wrong CPL, paused state, CR0/CR3/CR4 and invalid Blocking+IF=0. A
partial REP iteration-budget exit must block APIC delivery and IRETQ until an
ordinary run retires the REP instruction. Successful entry remains
acknowledged if the handler attempt is unsupported. Independent Sol/high
review passed with no findings.

The caller certifies the instruction boundary and absence of pending
synchronous/debug/NMI/MOV-SS inhibition, serializes the complete CPU/APIC/IOAPIC
operation, and supplies the private synchronous RAM and ISA entry guarantees.
This method does not cover arbitrary instructions or the rest of the guest
instruction stream; it is a bounded bridge over the existing exact STI
profile. HLT wakeup, MOV SS/NMI, TSC/RDTSC, REP continuation inside the quantum,
JIT, automatic EOI/IRET and Linux acceptance remain open. See the
[S4-27c report](../reports/STAGE_4_S4-27C_2026-11-07.md).

## S4-27d: explicit HLT wait and maskable APIC wake

Run `cargo test -p od-machine --lib diagnostic_vcpu::tests --offline -- --test-threads=1`,
`cargo check -p od-machine --all-targets --offline`, `cargo fmt --all -- --check`,
and `git diff --check`. The 22 diagnostic session tests include exact bare-HLT
retirement, failed HLT profile/fetch with original session recovery, repeated
Waiting without state mutation for IF=0/no request/TPR blocking, APIC wake with
the post-HLT RIP in the exact five-qword frame, and caller-controlled handler,
guest EOI, IRETQ and post-HLT sentinel resume across all 16 RSP alignments.
Further cases cover eligibility gating for `into_running`, STOP before wake and
after committed entry, delivery abort with pending IRQ/no retry, and REP
partial boundary rejection. The post-entry STOP test confirms that committed
frame and APIC acknowledgement remain while handler execution is forbidden.
Independent Sol/high review passed after one P2 STOP-lifecycle fix.

The caller serializes CPU/APIC/IOAPIC access, supplies the private synchronous
RAM and ISA entry guarantees, and polls explicitly. No background wakeup,
asynchronous event arrival, NMI/debug/MOV-SS, timer, general scheduler, JIT or
automatic handler/EOI/IRET is implemented. See the
[S4-27d report](../reports/STAGE_4_S4-27D_2026-11-07.md).

## S4-27e: ordinary APIC quantum

Run `cargo test -p od-machine --lib diagnostic_vcpu::tests --offline -- --test-threads=1`,
`cargo check -p od-machine --all-targets --offline`, `cargo fmt --all -- --check`,
and `git diff --check`. The 29 diagnostic-session tests cover ordinary-run
parity for RFLAGS definedness and configured TSC, IF=0 and TPR-blocked pending
vectors, explicit STOP before APIC/memory, profile rejection without fallback,
entry delivery and handler terminal outcomes, frame-write abort/no retry, and
REP partial-boundary rejection. The end-to-end pending-during-handler case
posts vector B while handling vector A; B remains in IRR with IF clear, then
the next quantum after guest EOI/IRETQ enters B before fetching the interrupted
instruction. A second EOI/IRETQ resumes the original stream. Independent
Sol/high review passed after fixing STOP to persist the Stopped session state.

This is explicit one-budget interpreter polling. It does not provide automatic
arbitration inside longer runs or JIT blocks, general event-queue dispatch,
MOV-SS/NMI, HLT integration or Linux acceptance. See the
[S4-27e report](../reports/STAGE_4_S4-27E_2026-11-07.md).

## S4-27f1: bounded JIT event handoff

Run `cargo test -p od-machine --lib diagnostic_vcpu::tests --offline -- --test-threads=1`
(32 passed), `cargo test -p od-jit --lib --offline` (412 passed), and
`cargo test -p od-host --test diagnostic_jit_event --offline -- --test-threads=1`
(2 passed on ARM64). The host tests execute the actual `PublishedBlockExecutor`:
one observes an event during publication and proves no native entry; the other
executes a native prefix, yields before NOP on a persistent event, then resumes
after the owner clears it and verifies continuation through NOP and the native
suffix without re-executing the prefix. The dispatcher unit regression covers
executor `Yield(EventPending)` and zero progress counters.

The machine tests check stable full-range resume, backward branch context,
instruction-boundary admission, byte revalidation, RAM-only preflight,
overflow, cross-page and MMIO/unmapped rejection, no rejected device callback,
pre-executor profile rejection without session mutation, and no CPU commit
after dispatch error. Also run
`cargo check -p od-machine -p od-jit -p od-host --all-targets --offline`,
`cargo fmt --all -- --check`, and `git diff --check`. The layout checker currently
reports the pre-existing unmapped root `smoke/` directory (ISSUE-056).

This is cooperative event handoff at dispatcher boundaries. It does not
interrupt an executing native block asynchronously or deliver the event via
APIC. See the [S4-27f1 report](../reports/STAGE_4_S4-27F1_2026-11-07.md).

## S4-27f2: JIT/APIC/EOI/IRETQ resume

Run `cargo test -p od-host --test diagnostic_jit_event --offline -- --test-threads=1`
(3 passed on ARM64). The end-to-end case uses a real `PublishedBlockExecutor`:
native prefix → `EventPending` before NOP → caller posts one eligible APIC
vector → interrupt entry stores the JIT boundary → handler reads saved RIP and
ISR bit → guest Dword EOI MMIO write clears ISR → same-CPL IRETQ restores the
boundary → caller clears its event flag → the same full code range resumes
through one interpreter NOP and a native suffix without repeating the prefix.
It asserts the JIT budget/counters, selected and pending vector, saved frame,
pre/post-EOI ISR observations, RIP/RSP/RFLAGS restoration and final registers.
Pause/resume before entry preserves CPU state and the pending caller-owned
event.

Also run `cargo check -p od-host --all-targets --offline`,
`cargo fmt --all -- --check`, and `git diff --check`. This is synchronous
caller-driven composition at a completed boundary; it does not prove async
interruption during native execution or general scheduler/event-queue behavior.
See the [S4-27f2 report](../reports/STAGE_4_S4-27F2_2026-11-07.md).

## S4-27g: queued IRQ and JIT/interpreter parity

Run `cargo test -p od-host --test diagnostic_jit_event --offline -- --test-threads=1`
(4 passed on ARM64). The new paired scenario schedules a due IRQ and a future
event before execution. On the JIT path, the real `PublishedBlockExecutor`
returns from the native prefix and the synchronous test caller pops the due
queue entry, requests APIC and sets notification; dispatcher exits
`EventPending` before NOP. The interpreter path executes the same two-instruction
prefix, then consumes the same due entry. Both continue through APIC entry,
handler saved-RIP/ISR reads, guest EOI, IRETQ, and the same resumed suffix.

The test compares action order and complete final `LongModeState`, checks one
queue pop and one acknowledged vector, and verifies notification plus future
event survive pause/resume before entry. This validates caller-owned bounded
composition only; it does not implement a production queue-to-APIC pump or
queue-driven HLT wake. Also run `cargo check -p od-host --all-targets --offline`,
`cargo fmt --all -- --check`, and `git diff --check`. See the
[S4-27g report](../reports/STAGE_4_S4-27G_2026-11-07.md).

## S4-32a: reproducible flat probe

The [S4-32a report](../reports/STAGE_4_S4-32A_2026-11-05.md) records the
artifact-to-runner acceptance path. The freestanding fixture is assembled and
linked into ELF64, then converted to a fixed raw image by the active Rust
toolchain's `ld.lld` and `rust-objcopy`. The build validator checks the entry,
three PT_LOAD segments, exact page-table entries, code bytes and zero padding,
payload bytes, raw size and hashes. Two clean builds with payload
`0x1122334455667788` produced the same raw SHA-256
`e78a7af7306e31fa316f1d64332ea4bd64abf0e854883106b1933f68bef97204`.

`od_machine::load_stage4_flat_probe` accepts only the exact image layout,
copies it verbatim to GPA `0x1000`, installs the fixed Long64/CPL0 handoff and
binds the bounded COM1 polling UART. It rejects short/oversized images, aliases,
NX code and unexpected present page-table entries. `od-runner --stage4-probe`
passes the loaded image to the existing `run_paged_probe` quantum; it does not
inject an expected byte or dispatch the guest instructions itself. A real CLI
run retired `MOV`, `OUT` and `HLT`, reported the payload's low byte on serial,
and a budget of `2` returned a nonzero `budget_exhausted` result after two
retirements with the partial UART byte visible.

Focused verification passed: loader integration **4/4**, runner CLI tests
**5/5**, runner package check, formatting and diff check. The full runner
all-targets suite was started but not completed in this slice, so no aggregate
pass count is claimed. This remains a bounded interpreter probe: no Linux boot
protocol, general kernel loader, exception delivery, IRQ/APIC, scheduler,
physical hardware or full S4-32 acceptance is established.

## S4-32b: freestanding store/load probe

The [S4-32b report](../reports/STAGE_4_S4-32B_2026-11-05.md) records a second
real-artifact path after S4-32a. The builder's explicit `store-load-probe`
profile produces the eight-byte guest sequence
`MOV [RBX],RCX; MOV RAX,[RBX]; OUT DX,AL; HLT` and stores distinct initial and
store-value qwords in the image. `od-machine` reads the artifact-owned
store-value into the documented `RCX` handoff, while the runner only invokes
the existing `run_paged_probe` quantum.

The permanent `stage4_store_load_build_cli` integration test builds two
identical inputs and one different input, compares same-input raw bytes,
executes both real `flat_probe.bin` outputs through
`--stage4-store-load-probe`, and checks the full data/RAX/UART/HLT result. It
also checks budget 1/2/3 partial state, a corrupted code artifact and an
equal-data artifact rejected by the loader. The focused machine test checks
the same handoff and committed store independently, including the exact page
table A/D and target-data committed-write callback sequence. The builder's
negative test rejects an ELF/raw pair with a substituted opcode, and the CLI
rejects repeated budget options.

This slice remains bounded interpreter evidence. It does not establish stack
execution, exception delivery/repair, alias or cross-page behavior, IRQ/APIC,
HLT wakeup, JIT integration, Linux boot or full S4-32/S4-33 acceptance.

## S4-21b: bounded paged probe quantum

The [S4-21b report](../reports/STAGE_4_S4-21B_2026-11-05.md) and
[machine contract](../specs/MACHINE_CONTRACT.md#bounded-paged-probe-quantum-s4-21b)
record the accepted `PagedCpl0ProbeV1` boundary. `step_paged_probe` accepts
only `48 8B 03` (`MOV RAX,[RBX]`), `48 89 0B` (`MOV [RBX],RCX`), bare `EC`
(`IN AL,DX`), bare `EE` (`OUT DX,AL`) and bare `F4` (`HLT`). CPU admission
checks CR0/CR4; `run_paged_probe` validates CR3/EFER and uses page-aware memory.

The quantum owns a finite instruction budget and decodes once at each boundary.
STOP wins before budget exhaustion; an exhausted budget wins before fetch.
The store→load→OUT→HLT probe is checked both in one quantum and across
single-instruction quanta. STOP/resume checks that committed store/PIO effects
are not repeated. HLT retires and enters the halted state; a repeated call is a
no-op with no fetch. It is not interpreted as guest success.

Recorded verification: `od-isa` has 2,014 unit plus 25 integration tests;
`od-machine` has 116 passing tests. Workspace all-targets check, formatting,
layout and diff passed. `graphify update .` refreshed the code graph; the
docs-aware semantic extraction was not completed. The tests cover page-aware instruction
fetch/data, literal PFEC and fault records, saved RIP/access context, prior
retirements, tracked A/D bits and callback ranges, plus distinct backend and
PIO errors. No exception delivery or CR2 update is claimed. The evidence is
local Rust testing; it does not establish kernel/Linux boot, IRQ/APIC, or full
S4-21/S4-24/S4-32 acceptance. Stage 4 remains open.

## S4-32c: bounded freestanding stack probe

The `stack-probe` builder profile assembles a real ELF64 fixture and converts it
to the exact `0x9000`-byte raw image used by the S4-32b loader. Its code is
`51 58 EE F4`; the payload qword is artifact-owned at raw offset `0x8000`.
`od-machine::load_stage4_stack_probe` validates the same fixed page-table
layout, code bytes and image size, then hands the payload to `RCX`. The runner
invokes the opt-in `run_paged_stack_probe` path and reports stack qword, `RAX`,
`RSP`, retirement count, UART bytes and exit/activity as JSON.

The focused machine test checks budgets 0…4, split PUSH/POP/OUT/HLT calls,
stack canaries, qword handoff, `RAX/RSP/RIP`, `rflags_defined`, UART output and
an inert repeated call after HLT. The builder-to-runner test builds two equal
payloads and one different payload, verifies reproducibility, runs every budget,
and rejects corrupted code and page-table artifacts. Direct ISA regression
also verifies that the legacy `PagedCpl0ProbeV1` still rejects `PUSH RCX` and
`POP RAX`. Stack-fault tests cover nonpresent PUSH/POP and read-only PUSH
PFEC/CPU-commit boundaries. This is bounded local
Long64/CPL0 interpreter evidence only: stack exception delivery/repair, CR2,
cross-page transactions, IRQ/APIC, HLT wakeup, JIT, Linux, privileged hardware
and parent S4-32/S4-33 remain unclaimed until separate evidence exists.

## S4-33a: guest RAM alias

The strict `alias-probe` builder profile places a distinct initial qword and
store value in its image and maps data GVA `0x800000` plus stack GVA `0xa00000`
to GPA `0x9000`. Machine tests check that budget zero preserves the initial
value, guest store changes the shared physical qword, POP reads the new value
through the stack alias, each leaf PTE receives the expected A/D bits, and
committed callback ranges occur in exact order. Builder/runner tests compare
multiple payloads and reject an injected remapping that still reaches HLT but
does not satisfy the alias-result oracle. The manifest's `mappings` and `stack`
fields must agree. This is uncached interpreter evidence; TLB/JIT, Linux and
physical hardware claims are outside the case.

## S4-33b CPL3 SYSCALL/SYSRETQ кейс

Кейс `Stage4Cpl3SyscallProbeV1` проверяет системный случай собственного ядра
«CPL3 syscall/return» поверх принятого примитива S4-20c (его семантика не
менялась). Builder `tools/build/build_stage4_cpl3_syscall_probe.py` собирает
fixture `tests/fixtures/guest/stage4/cpl3_syscall/` (`entry.S`, `layout.ld`) в
raw image 0x9000 байт с явными `--initial-value` / `--store-value`. Образ
содержит user-код `SYSCALL; MOV RAX,[RBX]` (GVA `0x400000`), kernel-код
`MOV [RDI],R10; SYSRETQ` (LSTAR GVA `0x600000`, supervisor) и одну data-страницу
GPA `0x9000`, видимую как supervisor RW (GVA `0x800000`) и user RO (GVA
`0x801000`). Runner `od-runner --stage4-cpl3-syscall-probe IMAGE [--budget N]
[--inject-kernel-no-write | --inject-sysret-cpl0]` печатает один JSON: guest
state (RIP, RSP, CPL, CS/SS, RAX, RCX, R11, RFLAGS, CR3), `event_trace` по
шагам (инструкция, exit, RIP, CS, CPL после шага, committed writes),
бюджет, `stop_reason`, `checks` и `failed_checks`. Принятие требует, чтобы
все четыре инструкции завершились, qword ядра оказался в RAM и в user RAX,
CPL после SYSRETQ был 3, RIP равнялся `0x400005`, а RSP не менялся.

Injected regressions: `kernel_no_write` отправляет kernel store на другой qword
той же страницы — кейс доходит до CPL3, но `observed_kernel_qword` и RAX равны
initial, провалены `kernel_qword_written` и `user_load_observed_kernel_qword`,
код выхода 7. `sysret_cpl0` оставляет гостя в CPL0 после SYSRETQ — примитив
отказывает user load (`unsupported`), `retired` 3, CPL 0, код выхода 5.
Покрытие: 5 machine-тестов, 3 теста builder, 1 builder→runner CLI-тест. Команды:

```sh
cargo test -p od-machine --test stage4_cpl3_syscall_probe --offline
cargo test -p od-runner --test stage4_cpl3_syscall_build_cli --offline
python3 -m unittest tools.build.test_build_stage4_cpl3_syscall_probe
```

Граница: uncached interpreter и только четыре инструкции S4-20c. OUT/HLT,
UART, timer, IRQ, HLT wakeup, self-modifying code, huge pages, TLB-on/JIT,
exception delivery из CPL3 и Linux не проверяются; родитель S4-33 не закрыт.

## S4-33c Права (запись в supervisor RO, CPL0, WP=1) и #PF repair/retry кейс

Кейс `Stage4PfRepairProbeV1` проверяет системный случай собственного ядра
«права и #PF repair/retry» поверх принятых S4-19b–e2 (их семантика не менялась).
Builder `tools/build/build_stage4_pf_repair_probe.py` собирает fixture
`tests/fixtures/guest/stage4/pf_repair/` (`entry.S`, `layout.ld`) в raw image
0xd000 байт с явными `--initial-value` / `--store-value` / `--canary-value`.
Образ: main-код `MOV [RBX],RCX; MOV RAX,[RBX]` (GVA `0x401000`), handler
`MOV [RDI],RSI; INVLPG [RBX]; LEA RSP,[RSP+8]; IRETQ` (GVA `0x402000`, шлюз IDT
вектор 14), IDT/GDT, две страницы стека и data-страница GPA `0xd000`,
отображённая как supervisor RO (PTE `0xd001`, GVA `0x800000`). Таблица страниц
data доступна через RW-alias GVA `0x403000` (RDI). Гостевых LIDT/LGDT нет:
GDTR/IDTR, CR0 (WP=1), CR3, CR4, EFER, RBX/RCX/RDI/RSI/RSP задаёт loader
(явный handoff, как в S4-32b), RSI = `0xd023` (PTE после repair).

Sequencer из 8 шагов: fault -> delivery -> repair -> INVLPG -> discard -> IRETQ ->
retry -> load. На каждом шаге фиксируются RIP, RSP, RFLAGS (RF), CR2, PTE, data и
canary qword, #PF-запись, A/D-обновления и committed writes. Runner
`od-runner --stage4-pf-repair-probe IMAGE [--budget N] [--inject-pte-readonly |
--inject-skip-lea | --inject-pte-writable]` печатает один JSON; бюджет считается в
шагах sequencer (по умолчанию 16, максимум 1024). Коды выхода: 0 принято, 7
завершено, но oracle не принят, 5 остановка до конца, 3/4 ошибки
аргументов/образа. Принятие требует: #PF (вектор 14, код 3, CR2 `0x800000`) на
первой записи, доставки в handler с кодом 3 на стеке, PTE `0xd021 -> 0xd023`,
IRETQ с RIP = fault RIP (не код ошибки) и RF=1, повтор записи (RF сброшен, PTE
`0xd063`), load = store qword, canary цел, RSP и итоговый RIP `0x401006`.

Injected regressions (каждая со своим исходом, все код 5): `pte_stays_readonly`
(handler пишет RO PTE) — `second_page_fault` на шаге retry, steps 7, retired 4;
`skip_lea` (в handler перезаписаны байты LEA, шаг Discard убран из плана) — IRETQ
стоит на `0x402006` и читает кадр, сдвинутый на один слот; вершина стека
(`iretq_frame_rip` = 3) - это код ошибки, который IRETQ трактует как RIP.
Примитив IRETQ возвращает `Unsupported` (исход `unsupported`, steps 5, retired 2);
архитектурный #GP(0x1000) (в слоте CS лежит `0x401000`) не моделируется;
`pte_writable_at_load` — первая запись
выполняется без #PF, `no_page_fault`, steps 1. Покрытие: 7 machine-тестов,
4 теста builder, 1 builder->runner CLI-тест.

Границы кейса. Права: только запись в supervisor RO при CPL0 и WP=1 (#PF с P|W);
контрольного прогона с CR0.WP=0 в кейсе нет (что #PF вызван именно WP,
подтверждают тесты примитивов `paged_probe_quantum.rs` `cr0_wp_clear_*` и
`page_walk.rs`); не покрыты U/S, SMEP/SMAP, NX, CPL3. Исключён cross-page доступ
к данным кейса; кадр доставки исключения `0x701ff0..0x702020` пересекает две
страницы стека (D ставится на обоих PTE стека, `0x5810` и `0x5808`). Открыто:
четвёртая инъекция для кода выхода 7 (loader кладёт в RCX не store-qword,
например canary) не сделана; проверки после успешного sequencer
(`retry_store_committed`, `load_observed_stored_value`, `canary_intact`,
`pte_accessed_dirty`, `final_rip`, `rsp_preserved`) в текущих прогонах не падают,
это не блокер; вопрос A-бита на PTE при отказе по правам унаследован от S4-19b
(SDM это допускает, но поведение не единственно возможное; помнить для S4-34).

Команды:

```sh
cargo test -p od-machine --test stage4_pf_repair_probe --offline
cargo test -p od-runner --test stage4_pf_repair_build_cli --offline
python3 -m unittest tools.build.test_build_stage4_pf_repair_probe
```

Граница: uncached tracked walker; TLB-on не проверяется, необходимость INVLPG не
заявляется. U/S, NX, #PF из CPL3, IST/TSS, другие пары исключений, cross-page,
JIT, IRQ не проверяются; родитель S4-33 не закрыт.

## S4-33d Cross-page read и fetch на собственном ядре

Кейс `Stage4CrossPageProbeV1` проверяет системный случай «cross-page effects»
(только чтение и fetch) поверх принятых S4-11b/c/d/e/f (семантика не менялась).
Builder `tools/build/build_stage4_cross_page_probe.py` собирает fixture
`tests/fixtures/guest/stage4/cross_page/` (`entry.S`, `layout.ld`) в raw image
0xd000 байт с явным `--value`. Данные: qword разрезан — байты 0..2 в конце
data-страницы 0 (GVA `0x800ffd`, кадр `0xb000`), байты 3..7 в начале data-страницы
1 (GVA `0x801000`, кадр `0xd000`); кадры несмежные. Код: `66 8B 03` стоит на стыке
двух несмежных кодовых кадров (`0x7000`, `0x9000`; GVA `0x400ffe`), далее
`48 8B 03`, `8B 03`, `66 8B 03`, `EE`, `F4`. Handoff задаёт loader: CPL0, AC=0,
NXE=1 (EFER `0xd00`), RAX = sentinel, RBX `0x800ffd`, RDX `0x3f8`.

Sequencer из 6 шагов: word fetch-cross (S4-11f) -> qword (S4-11b) -> dword
(S4-11c) -> word (S4-11e) -> OUT (`step_paged_pio_u8`) -> HLT (quantum). Runner
`od-runner --stage4-cross-page-probe IMAGE [--budget N] [--same-page-control |
--inject-data-pte-not-present | --inject-code-pte-nx | --inject-swap-data-frames
| --inject-data-hole]` печатает один JSON (guest state, `event_trace` с RIP, RAX,
CPL, CR2, #PF-записью, A/D всех четырёх leaf PTE и committed writes по шагам,
`stop_reason`, `checks`). Бюджет считается в шагах (по умолчанию 16, максимум
1024). Коды выхода: 0 принято, 7 завершено без принятия, 5 остановка до конца,
3/4 ошибки аргументов/образа. Принятие: RAX по шагам `(sentinel & ~0xffff) | word`,
qword, dword, dword, dword, dword; UART-байт = младший байт значения; A на code1
после шага 1, на data1 с шага 2, D нигде; итоговый RIP `0x40100b`, CPU halted.

Предусловие среза: путь S4-11b (`48 8B 03`) при NXE=1 уже покрыт существующими
тестами (`paged_mov_step.rs` использует EFER с NXE, включая все смещения
cross-page qword; профиль S4-32 использует EFER `0xd00`); в этом кейсе добавлен
явный тест `qword_read_keeps_its_behaviour_when_nxe_is_set_in_efer` (NXE=0 и NXE=1
дают одинаковый результат, при NXE=0 PTE без NX).

Injected regressions (каждая со своим исходом): `second_data_pte_not_present` —
#PF на шаге 2 (qword), PFEC `0x00`, CR2 `0x801000`, steps 2, retired 1, код 5;
`second_code_pte_nx` — #PF на шаге 1 (fetch), PFEC `0x11`, CR2 `0x401000`, steps
1, retired 0, data-страницы не тронуты, код 5; `data_frames_swapped` — все 6
шагов выполнены, RAX неверный, код 7; `second_data_page_hole` — отказ backend на
шаге 2 без #PF и без retirement, код 5. Покрытие: 12 machine-тестов, 5 тестов
builder, 1 builder->runner CLI-тест.

Команды:

```sh
cargo test -p od-machine --test stage4_cross_page_probe --offline
cargo test -p od-runner --test stage4_cross_page_build_cli --offline
python3 -m unittest tools/build/test_build_stage4_cross_page_probe.py
```

Граница: uncached tracked walker; TLB-on не проверяется. Cross-page store, RMW,
stack, REP и RAM/MMIO split, fetch-cross для `8B 03` (S4-11d) и word-операнд на
смещении `0xfff` вместе с fetch-cross (примитив S4-11f его отвергает) не входят;
CPL3, доставка #PF, huge pages и JIT не входят; родитель S4-33 не закрыт.

## S4-33e Huge pages на собственном ядре: 2 MiB позитив и 1 GiB негатив

Кейс `Stage4HugePagesProbeV1` проверяет системный случай «huge pages заявленного
профиля» поверх принятых S4-10b (`step_paged_mov_2m_ram`), S4-10c (PDPTE.PS →
гостевой #PF RSVD) и профиля S4-32 (семантика примитивов не менялась). Builder
`tools/build/build_stage4_huge_pages_probe.py` собирает fixture
`tests/fixtures/guest/stage4/huge_pages/` (`entry.S`, `layout.ld`) в raw image
`0x400000` байт (RAM 6 MiB) с явными `--start-value`, `--middle-value`,
`--end-value`. Код — на одной 4 KiB-странице (GVA `0x400000`); данные — один 2 MiB
leaf (PDE PS=1, GVA `0x800000`, кадр `0x200000`, A/D сброшены) с тремя разными qword
на смещениях `0`, `0x100000`, `0x1ffff8`; PDE[5] (GVA `0xa00000`) отображает соседний
кадр `0x400000` с sentinel. Негатив идёт через отдельный PML4E[1] -> PDPT с PS=1
(GVA `0x8000000000`). Handoff задаёт loader: CPL0, AC=0, NXE=1 (EFER `0xd00`),
RAX = `0xdeadbeefcafebabe` (начальное значение), RCX = значение store, RDX `0x3f8`; RBX на шаге ставит sequencer. Sentinel `0xfeedface0badf00d` лежит в кадре `0x400000`.

Sequencer `TwoMiB` из 7 шагов: load смещения 0 -> load `0x100000` -> load `0x1ffff8`
-> store `0x1fff00` (D на PDE) -> load обратно -> OUT -> HLT. `GibNegative` — один
шаг `step_paged_mov` через PDPTE.PS=1. Runner `od-runner --stage4-huge-pages-probe
IMAGE [--budget N] [--negative-1gib] [--inject-pde-4k-table |
--inject-pdpte-host-error | --inject-offset-past-page]` печатает один JSON (guest
state, `event_trace` с RIP, RAX, RBX, CPL, CR2, #PF-записью, восемью наблюдаемыми
записями страниц с A/D/PS и committed writes по шагам, `stop_reason`, `checks`).
Бюджет считается в шагах (по умолчанию 16, максимум 1024). Коды выхода: 0 принято,
7 завершено без принятия, 5 остановка до конца, 3/4 ошибки аргументов/образа.

Принятие позитива: RAX по шагам = три значения, затем без изменений, затем значение
store; A на PML4E, PDPTE, PD[2], code PTE и PDE с шага 1, D на PDE только с шага 4
(`0x80000000002000a3` -> `0x80000000002000e3`); UART-байт `0xab`; итоговый RIP
`0x400011`, CPU halted. Принятие негатива: #PF вектор 14, PFEC `0x09` (P|RSVD, чтение
CPL0), CR2-запись `0x8000000000`, steps 1, retired 0, RIP и RAX не меняются, A только на
PML4E[1] (`0x5023`), PDPTE `0x40000083` без A и D. Ожидаемые значения выведены из
Intel SDM Vol. 3A гл. 4 (форматы записей §4.5, PFEC §4.7, A/D §4.8), источники — в
[отчёте](../reports/STAGE_4_S4-33E_2026-11-09.md).

Injected regressions (каждая со своим исходом): `pde_ps_cleared` — load смещения 0
возвращает decoy, load `0x100000` даёт #PF PFEC `0x00`, steps 2, retired 1, код 5;
`offset_past_page` — все 7 шагов, RAX шага 3 = sentinel, код 7; `pdpte_ps_host_error`
(только с `--negative-1gib`) — host-ошибка `UnsupportedPageSize` без #PF, steps 1,
retired 0, код 5 (подстановка класса исхода, не откат walker). Покрытие: 10
machine-тестов, 4 теста builder, 1 builder->runner CLI-тест.

Команды:

```sh
cargo test -p od-machine --test stage4_huge_pages_probe --offline
cargo test -p od-runner --test stage4_huge_pages_build_cli --offline
python3 -m unittest tools/build/test_build_stage4_huge_pages_probe.py
```

Граница: uncached tracked walker; TLB-on не проверяется. 1 GiB позитив (Page1GB=0),
MMIO, JIT, CPL3, доставка #PF и коммит CR2, cross-page, PAT не входят; PDE PS=1 в
4 KiB API остаётся `UnsupportedPageSize`; смещения выбирает sequencer, не гость;
родитель S4-33 и S4-10 не закрыты.

## S4-10c PDPTE.PS → гостевой #PF RSVD

Срез заменяет host-ошибку `UnsupportedPageSize` для PDPT PS (S4-10a) на гостевой
`#PF` с PFEC P|RSVD (плюс W/R, U/S, I/D по доступу) в 4 KiB и 2 MiB RAM-профилях;
PD PS=1 (S4-10b), PML4 bit 7 и PT bit 7 не меняются. Ожидаемые значения заданы
литералами из Intel SDM (vol. 3, Page-Fault Error Code) и принятого S4-10a, а не
выводом кода: CPL0 read/write/fetch(NXE=1)/fetch(NXE=0) = `0x09/0x0b/0x19/0x09`,
CPL3 = `0x0d/0x0f/0x1d/0x0d`; CR2 = адрес доступа; A только на PML4E, не на PDPTE;
D нигде; нет retirement и записей операнда.

Тесты: `page_walk::tracked_access_tests::s4_10c_pdpte_ps_is_guest_rsvd_fault_with_a_only_on_pml4e`
(матрица доступ × CPL × NXE × 4 KiB/2 MiB API) и переписанные тесты S4-10a
(`present_ps_*`, `unsupported_ps_does_not_read_an_unmapped_descendant_or_operand`,
`rejected_write_preserves_preset_accessed_and_dirty_bits`,
`large_leaf_does_not_admit_pdpt_ps_and_rejects_mmio_operand`) с пометкой «S4-10c:
заменяет host-ошибку S4-10a»; `tests/paged_mov_step.rs`
`s4_10c_pdpte_ps_on_fetch_*` и `s4_10c_pdpte_ps_on_data_access_*` (CPU-уровень:
saved RIP, CR2, PFEC, состояние CPU без изменений, порядок A-callbacks).
Инъекция (возврат к `UnsupportedPageSize` для PDPT PS) валит 8 lib-тестов
`page_walk` (включая новый) и оба `s4_10c_*` CPU-теста.

```sh
cargo test -p od-machine --lib --offline page_walk
cargo test -p od-machine --test paged_mov_step --offline
cargo test -p od-machine --test paged_probe_quantum --offline
```

Граница: без 1 GiB позитивного пути, MMIO, TLB-on, записи через такую PDPTE и
cross-page; не закрывает S4-10 и S4-33. Отчёт:
[S4-10c](../reports/STAGE_4_S4-10C_2026-11-09.md).

## S4-17a: paged MOV differential harness

Run the cross-component harness with:

```text
cargo test -p od-host --test stage4_memory_fault --offline -- --test-threads=1
cargo test -p od-testkit --lib --offline memory_fault::tests -- --test-threads=1
```

The integration target runs on Apple Silicon macOS, the platform supported by
`PublishedCode` executable-memory publication. On other hosts this target is
compiled out; the testkit comparator unit tests remain portable.

The deterministic Long64/CPL0 case is exact `48 8B 03` (`MOV RAX,[RBX]`),
with code linear address `0x00401000` and operand linear address
`0x8000000120` mapping to a separate physical RAM page. The harness creates an
independent `MachineBus` from the same case descriptor for the uncached
interpreter and published JIT. It checks both a successful qword load and a
non-present leaf PTE fault. Code-side page-table A bits are initialized before
execution so interpreter instruction fetch does not add effects absent from
the published JIT path; data-side A updates remain observable in physical RAM
deltas and ordered callbacks. The test verifies that each changed entry differs
by exactly the Accessed bit, and that each backend's complete #PF exit agrees
with its `PageFaultRecord`.

`od_testkit::memory_fault::MemoryFaultObservation` records the case digest,
all GPRs, RIP, RFLAGS plus its definedness mask, retirement, outcome, intended
fault CR2 value, actual architectural CR2 availability, table-byte deltas,
ordered physical write ranges, and device-event availability. This bounded
RAM-only case declares an observed empty device-event list. The page-fault
record supplies a CR2 value but these step APIs do not commit architectural
CR2, so that state is recorded unavailable. A post-execution injected
missing-A-bit result must compare unequal at its physical address and bit.
Cached interpreter execution is explicitly unsupported: the current cached
translation probe is not a cached instruction interpreter and does not carry
tracked A/D effects. This compares two local paths that share the page walker;
it is not independent hardware evidence. Reducer coverage and broader
S4-17 cases remain open. See the [S4-17a report](../reports/STAGE_4_S4-17A_2026-11-06.md).

## S4-18c: target descriptor Accessed update

Reproduce the bounded delivery checks with:

```text
cargo test -p od-isa --lib interrupt::tests:: --offline -- --test-threads=1
cargo test -p od-machine --lib paged_exception_delivery::tests --offline -- --test-threads=1
cargo test -p od-host --test stage4_exception_delivery --offline -- --test-threads=1
```

The system target covers guest `LIDT → LGDT → MOV [RBX],RCX → #PF` delivery
through the guest-loaded tables with target descriptor A=0, exact six-qword
frame, tracked GDT PTE Accessed/Dirty transitions, a one-byte descriptor update
and handler load. Negative controls cover an A=1 descriptor on a read-only GDT,
an invalid A=0 target, and a read-only A=0 update fault with its secondary PFEC,
CR2, retained frame and no CPU entry commit. A distinct-linear-address
GDT/stack physical alias is rejected before frame stores. Additional cases
make the saved RIP overwrite the GDT leaf PTE with a read-only mapping and a
redirect to another RAM page; preflight preserves the PTE and redirected
target, with no frame write committed. Another case makes an earlier frame
slot rewrite a stack PTE used by a later slot, which is rejected before any
frame write. Missing-page and physical-hole cases confirm the first stack
failure keeps its original fault/backend classification even when an
unreachable later slot aliases the descriptor. The emulator's chosen store order is not claimed as
universal hardware fault ordering; a secondary #PF would require #DF, which
remains unsupported here. This does not demonstrate recovery, restartability,
physical-hardware equivalence, or the rest of Stage 4. Results are recorded in
the [S4-18c report](../reports/STAGE_4_S4-18C_2026-11-06.md).

<a id="s4-19c-secondary-pf-double-fault-delivery-and-shutdown"></a>

## S4-19c: secondary #PF, double-fault delivery, and shutdown

Run the bounded delivery checks with:

```text
cargo test -p od-isa --lib interrupt::tests:: --offline -- --test-threads=1
cargo test -p od-machine --lib paged_exception_delivery::tests --offline -- --test-threads=1
cargo test -p od-host --test stage4_exception_delivery --offline -- --test-threads=1
```

The positive system case makes the target #PF code descriptor's Accessed-bit
write fault on a read-only GDT. It checks the original and secondary page-fault
records, exactly one vector-8 delivery, zero #DF error code, no forced RF in the
#DF frame, preserved CR2, all six frame slots, and execution of the first
handler MOV. The shutdown case faults while writing the #DF frame to an absent
stack page; it checks the newest CR2, retained frame-prefix writes, shutdown
activity, no handler step, and a subsequent paged step with zero fetches,
accesses, A/D updates, or writes. Existing IDT/GDT/stack failure cases also
check their final attempt outcomes. The focused ISA group covers #DF frame
construction and failure ordering.

This is local emulator evidence for #PF → #DF and #DF-delivery #PF → shutdown
inside the bounded profile. It does not establish other exception-pair
precedence, hardware ordering, handler repair, INVLPG, IRETQ, or retry. Results
are recorded in the [S4-19c report](../reports/STAGE_4_S4-19C_2026-11-06.md).

<a id="s4-19d-guest-pte-repair-and-invlpg"></a>

## S4-19d: guest PTE repair and INVLPG

The system scenario raises a real write-protection #PF, delivers it through
the IDTR/GDTR values set in its initial fixture state, then executes guest
`MOV [RDI],RSI` to change the selected writable alias PTE-page mapping's leaf
data PTE from read-only to read-write while retaining A and supervisor-only
U/S=0. It next executes guest `INVLPG [RBX]` for the
original faulting address. Checks cover unchanged faulting data, unchanged
RBX/RCX, CR2, retired instruction count, exact PTE value, invalidation address,
and tracked A/D and callback order. No host PTE patch occurs after the initial
fixture setup.

This stops before IRETQ and retry. Since the tracked paged path does not keep a
translation cache, the scenario demonstrates guest invalidation execution but
not stale-TLB eviction or that the invalidation is needed. Results are recorded
in the [S4-19d report](../reports/STAGE_4_S4-19D_2026-11-06.md).

<a id="s4-19e1-guest-error-code-discard-and-paged-iretq"></a>

## S4-19e1: guest error-code discard and paged IRETQ

The system scenario extends the actual #PF → guest PTE repair → INVLPG path.
Guest `LEA RSP,[RSP+8]` removes the error-code slot and guest `IRETQ` reads the
five-qword frame plus real CS/SS descriptors through the tracked Long64 walker.
It checks return to the original faulting RIP, exact restoration of the
unaligned RSP and RF=1, unchanged CR2/control registers/GPR and unchanged data.
The fixture provides a real pre-accessed writable CPL0 SS descriptor. No host
instruction patches the frame or return state.

Read page faults update CR2 and retain already completed tracked A/D effects;
backend failures remain separate. Paged IRETQ validates CS before checking
saved SS selector/bounds and does not commit partial CPU state. This stops at
the original MOV before retry. The tracked path has no translation cache.
Results are recorded in the
[S4-19e1 report](../reports/STAGE_4_S4-19E1_2026-11-06.md).

<a id="s4-19e2-faulting-mov-retry-and-data-commit"></a>

## S4-19e2: faulting MOV retry and data commit

After the guest return in S4-19e1, the exact original `MOV [RBX],RCX` is
executed again from its faulting RIP. The test checks one retirement, one
qword data write, the preceding tracked D-bit update (`0xe023 → 0xe063`), RF=0
after the retried instruction, and a following guest `MOV RAX,[RBX]` readback.
The adjacent qword canary is unchanged before and after the readback. No host
instruction patches RIP, RSP or PTE after the guest fault begins.

RF-clear tests cover successful MOV, operand #GP, data #PF/backend error and
pre-start exits. `rflags_defined` remains unchanged. This is the bounded
Long64 CPL0/WP=1 private-RAM profile; the tracked path has no translation
cache, so stale-TLB behavior is not claimed. See the
[S4-19e2 report](../reports/STAGE_4_S4-19E2_2026-11-06.md).

<a id="s4-20a-synthetic-paged-iretq-outer-return"></a>

## S4-20a: synthetic paged IRETQ outer return to CPL3

This CPU-only profile checks the outer-privilege return path for exact paged
`48 CF`. The initial state is the synthetic four-level Long64 profile with
`CR4.LA57=0`, CPUID leaf 7 zero, a CPL0 CS cache and null DS/ES/FS/GS selectors.
The guest frame contains RIP, CS, RFLAGS, RSP and SS. User CS/SS descriptors
are the bounded flat, already-Accessed GDT forms recorded in the
[machine contract](../specs/MACHINE_CONTRACT.md#synthetic-paged-iretq-outer-return-to-cpl3-s4-20a).

Unit tests verify exact CPU state after success, atomic rejection of malformed
selectors/descriptors/addresses/flags, separate guest paging faults and backend
read errors, and first-fault ordering across the frame and CS/SS descriptor
reads. Run:

```sh
cargo test -p od-isa --lib iretq::tests --offline -- --test-threads=1
```

This slice does not execute the next user instruction or prove machine
`AccessContext` derives CPL from CS; that integration is S4-20b. It does not
establish Linux boot or implement #GP/#SS classification for rejected return
state. See the [S4-20a report](../reports/STAGE_4_S4-20A_2026-11-06.md).

<a id="s4-20b-machine-iretq-and-cpl3-load"></a>

## S4-20b: machine IRETQ followed by one CPL3 load

The machine wrapper returns from CPL0 to CPL3 and executes exactly
`48 8B 03` (`MOV RAX,[RBX]`) using CR3 from CPU state and CPL derived from the
committed CS selector/cache. It does not accept caller-supplied privilege or
CR3 values. The bounded instruction fetch must fit in one guest page; offset
`0xffd` is covered, while cross-page instruction fetch is outside this slice.

System tests cover successful user fetch/data read, supervisor-only fetch and
data mappings at every page-table level, PFEC `0x15`/`0x05`, exact CR2 and saved
RIP, Accessed updates, no Dirty or operand write, a physical-hole backend abort,
and a late SS-descriptor page fault before IRETQ state commit. A second
instruction fault preserves the already completed CPL3 transition; an IRETQ
fault does not run the load. ISA profile tests reject nearby encodings without
operand reads or retirement; instruction fetch may already have occurred
during bounded decoding. The MOV clears RF before operand access, so that
defined flags effect remains if the later data access aborts.

Run the focused admission test and the complete machine system target:

```sh
cargo test -p od-isa --lib cpl3_load_ --offline -- --test-threads=1
cargo test -p od-host --test stage4_exception_delivery --offline -- --test-threads=1
```

The profile does not support cross-page instruction fetch, user stores,
exceptions delivered from CPL3, syscalls, or Linux boot. See the
[S4-20b report](../reports/STAGE_4_S4-20B_2026-11-06.md) and
[machine contract](../specs/MACHINE_CONTRACT.md#machine-iretq-followed-by-one-cpl3-load-s4-20b).

## S4-20c: paged SYSCALL → kernel store → SYSRETQ → user load

The four-step machine test exercises the exact instruction bytes through
tracked paging, with a supervisor RW mapping and a user RO alias to one data
qword. It verifies the nonce written by the kernel in CPL0 is observed by the
final CPL3 load, the CPL transitions and selector caches, RCX/R11/FMASK and
RFLAGS definedness, and unchanged RSP/CR3. STAR selector derivation, SYSRETQ's
`0x3c7fd7` flags mask, reserved-bit handling and definedness are covered by ISA
tests.

Failure tests cover SCE-disabled #UD, invalid SYSRETQ CPL/canonical address,
saved TF rejection, live TF/RF admission, page permissions and fetch/data
faults, physical backend aborts, and instruction/operand page boundaries. The
ISA test checks that saved-TF rejection occurs after required fetch with no CPU
commit. A separate machine-level probe during independent review (outside the
33-test target) confirmed the exact fetch A-bit PTE update and
`committed_write` callback on that path. Exact A/D PTE values and callback
order are checked by the system target for success, kernel-store #PF/backend
abort, and late user fetch/read failures; already committed SYSCALL state and
kernel-store writes remain visible.

Run the focused ISA, complete machine-system, and affected machine checks:

```sh
cargo test -p od-isa --lib syscall --offline -- --test-threads=1
cargo test -p od-host --test stage4_exception_delivery --offline -- --test-threads=1
cargo check -p od-machine --all-targets --offline
```

All 5 focused ISA tests and all 33 system tests passed. Formatting and the
machine all-target check passed; the build reports the existing unrelated
`od-jit::block::CodeMemory::one_instruction` dead-code warning. Graphify was
updated after code changes (27,525 nodes, 69,045 edges). Independent
Sol/high review accepted the slice with no P0–P3 findings. Cross-page accesses,
single-step/debug behavior, asynchronous events, stack switching, exception
delivery from CPL3 and Linux boot remain outside this slice. See the
[S4-20c report](../reports/STAGE_4_S4-20C_2026-11-06.md),
[plan](../plans/STAGE_4.md#s4-20-cpl3-и-системные-вызовывозвраты), and
[machine contract](../specs/MACHINE_CONTRACT.md#paged-syscall-kernel-store-sysretq-and-user-load-s4-20c).

<a id="s4-20d-paged-cpl3-mov-store-load-after-iretq"></a>

## S4-20d: paged CPL3 MOV store/load after IRETQ

The end-to-end sequence performs paged IRETQ, the accepted S4-20b user load,
then exact `48 89 0B` store and `48 8B 03` reload. The nonce is different from
initial data. Checks cover separate retirement and RIP progression, CPL3
selector caches, unchanged RSP/CR3, one operand write, and the nonce in RAX.
The legacy load-only entry still rejects the store encoding.

The system target tests user RO and supervisor-only stores with PFEC `0x07`,
supervisor-only read `0x05`, supervisor-only fetch on every page-table level
and NX fetch `0x15`, non-present instruction fetch `0x14`, and non-present
read/store `0x04`/`0x06`. It checks exact CR2/saved RIP, no retirement or
operand/D write on faults, and physical backend failure as `OperandPhysical`.
A clean first user fetch-fault fixture independently checks expected A-bit PTE
values and ordered callback ranges. Exact A/D readbacks and callback order are
also checked for non-present data and store-fault paths. Supervisor-only read
and late non-present fetch cases verify fault records and retention of earlier
committed effects without a separate exact A/D/callback assertion.

Run the focused ISA group, full machine-system target and affected machine
check:

```sh
cargo test -p od-isa --lib cpl3_ --offline -- --test-threads=1
cargo test -p od-host --test stage4_exception_delivery --offline -- --test-threads=1
cargo check -p od-machine --all-targets --offline
```

All 9 matching ISA tests and 35 system tests passed, as did formatting, the
machine all-target check and `git diff --check`. Graphify was updated after
code changes (27,540 nodes, 69,099 edges). Independent Sol/high review accepted
the slice with no P0–P3 findings. Live TF/RF/AC, cross-page accesses, privileged
instructions, invalid-selector IRETQ and CPL3 exception delivery remain outside
this slice. See the [S4-20d report](../reports/STAGE_4_S4-20D_2026-11-06.md),
[plan](../plans/STAGE_4.md#s4-20-cpl3-и-системные-вызовывозвраты), and
[machine contract](../specs/MACHINE_CONTRACT.md#paged-cpl3-mov-store-load-after-iretq-s4-20d).

<a id="s4-20e-paged-cpl3-mov-cr0-after-iretq"></a>

## S4-20e: paged CPL3 MOV CR0 after IRETQ

`cpl3_mov_cr0_first_fetch_enforces_user_page_permissions` executes the new
`step_paged_cpl3_mov_cr0` entry as the first user instruction after paged
IRETQ. The matrix covers supervisor-only fetch at each paging level, NX, and a
non-present leaf. For the non-present case it asserts `PFEC=0x14`, linear
address/CR2 and saved RIP equal to the user instruction address, zero
retirement, and unchanged CPU state except CR2. It checks the three completed
A-bit updates, exact readbacks of the three present ancestor entries, and
ordered write callbacks; no D-bit update or operand write occurs. The
non-present leaf is not read back after the fault.

`cpl3_mov_cr0_faults_without_committing_cpu_state` checks `#GP(0)` for the
bare instruction for varied RAX and IOPL values, and `#UD` for the exact LOCK
form. It verifies no retirement, no partial CPU commit, and preservation of
the CR2 sentinel. The same fixture checks rejection before fetch/callbacks for
invalid CS, CR0/CR4, TF/RF/AC and active STI shadow, and checks an unlisted
instruction without operand access. `cpl3_mov_cr0_instruction_offset_boundary_is_exact`
checks `0xff1` acceptance and `0xff2` pre-fetch rejection.
`cpl3_mov_cr0_physical_fetch_failure_keeps_walk_effects_without_retirement`
checks `OperandPhysical` at GPA `0x30000` and retention of successful earlier
A updates. ISA fetch-fault tests inject a fault at each byte of bare and LOCK
encodings to verify fetch precedence over #GP/#UD. The page-walk test
`fetch_accessed_write_failures_are_tracked_before_physical_fetch` injects
`TableWrite` failures at each A-bit level through the internal writer seam;
this validates the shared walker, not the machine-entry report projection.

The established S4-20e evidence includes 10 `cpl3_` ISA tests and 39 system
test functions, with one additional non-present-fetch assertion case added
inside the system suite. The targeted first-fetch test also passed separately.
The page-walk A-write matrix and its new fetch-specific case passed, as did
`cargo check -p od-machine --all-targets --offline`, formatting and
`git diff --check`. Graphify was updated after the code changes in the primary
checkout (27,555 nodes, 69,202 edges). Sol review identified that non-present PFEC `0x14` needed to
exercise the new entry; the direct system case was added and its targeted test
passed. Independent Sol code and documentation reviews passed with no
remaining findings. See the
[S4-20e report](../reports/STAGE_4_S4-20E_2026-11-07.md),
[machine contract](../specs/MACHINE_CONTRACT.md#paged-cpl3-mov-cr0-after-iretq-s4-20e),
and [plan](../plans/STAGE_4.md#s4-20-cpl3-и-системные-вызовывозвраты).

## S4-21c bounded paged vCPU owner

`cargo test -p od-machine --lib --offline` passed 120 unit tests, including the
four `paged_vcpu_session` tests. `cargo test -p od-machine --test
paged_probe_quantum --test uart_rx_events --offline` passed 21 paged-quantum
and 7 UART RX tests. They cover STOP before fetch and between instructions,
pause/resume, HLT, fixed-image reset from paused/stopped/halted/faulted, stale
generation, pending due/future RX, replacement UART and invalid-image
atomicity. The store/OUT case patches code through private test access after
loading; the public fixed image remains load/OUT/HLT. Generation exhaustion is
covered by the existing EventQueue unit test, not injected through this owner.
Independent Sol/high review found no P0–P3 issues. No runner, IRQ or hardware
reset acceptance is claimed. See [report](../reports/STAGE_4_S4-21C_2026-11-07.md).

## S4-21d runner completion and cancellation

`cargo test -p od-runner --test stage4_probe_cli --offline -- --test-threads=1`
passed 8 tests; the corresponding `stage4_probe_build_cli` command passed 1.
They cover exact nonce and byte completion, absent and mismatched expectation,
STOP before fetch and after load and OUT, work limit, malformed arguments and
loader refusal. The `PagedVcpuSession::drain_tx` unit test passed, as did
`cargo check -p od-runner --all-targets --offline`, workspace formatting and
diff checks. A separate runner unit test checks error category mapping. The
fixed loader does not expose fault injection through the CLI. Independent
Sol/high review passed. See [report](../reports/STAGE_4_S4-21D_2026-11-07.md).

## S4-22b Paged session clock and UART RX

`cargo test -p od-machine --lib --offline` passed 123 unit tests. The new
`clock_drives_rx_and_split_advances_match` test verifies that RX dispatch reads
the session clock, advancement is explicit, and split advancement matches a
single advancement. `clock_guards_halt_reset_and_overflow` checks zero frequency,
pause/STOP/terminal guards, active guest HLT progression without RX dispatch,
reset time preservation, and atomic time/TSC overflow. The run and polling path
does not move time. Stage 4 runner CLI tests passed 8 cases and the artifact
build CLI passed 1; runner all-targets check, formatting, and diff checks also
passed. The independent Sol/high review found no code findings. The runner's
frequency is diagnostic and is not advertised to the guest. See [report](../reports/STAGE_4_S4-22B_2026-11-07.md).
## S4-30a PCI ECAM window and type-0 function model

45. S4-30a checks the ECAM window decode, width/alignment errors, absent-function
all-ones reads and ignored writes, a `#[cfg(test)]` diagnostic type-0 endpoint
(read-only fields, Command mask, BAR0 sizing) and MMIO dispatch through
`MachineBus`: `cargo test -p od-machine pci_ecam`. BAR-to-MMIO mapping and
MCFG are not covered. See [report](../reports/STAGE_4_S4-30A_2026-11-08.md).

## S4-30b Legacy conf1

46. S4-30b checks legacy conf1 ports 0xCF8..0xCFF over the same function table as
ECAM, always through `MachineBus::read_port`/`write_port` with a real
`PortRegionBinding`: the Linux `pci_check_type1` sequence (outb 0xCFB, outl
0x80000000 to 0xCF8, inl 0xCF8 reads it back, latch restored), latch bit mask
`0x80FF_FFFC`, bit31=0 and bus>0 giving all ones with dropped writes,
bus/device/function/register decode, byte and word access through 0xCFC+n,
rejection of qword and misaligned accesses with no state change, byte/word
access to 0xCF8 (ignored writes, all-ones reads), explicit behaviour of 0xCF9
(reset control not implemented: `UnknownOffset`) and 0xCFA/0xCFB (writes
ignored, all-ones reads), the Linux conf2 probe being rejected for any latch
state, and equivalence with ECAM for BAR0 sizing and Command in both
directions. The bus>0 difference (absent through conf1, `UnknownOffset` through
ECAM) is a test. `cargo test -p od-machine pci_ecam`. Host bridge, MCFG, BAR
mapping, conf2 and reset control are not covered. See
[report](../reports/STAGE_4_S4-30B_2026-11-08.md).

## S4-30c ECAM на плате (opt-in)

47. S4-30c checks the board-level registration of the ECAM window and conf1 ports
behind `FirmwareBoardConfig::pci_ecam` (off by default): the default handoff stays
byte for byte identical to the golden reference with code 7 `PRESENT = 0`; with the
flag code 7 is `PRESENT = 1` (base `0xFC10_0000`, length `0x10_0000`, segment 0,
buses 0-0) inside handoff v1.0 with one extra MMIO region owned by entry 6; the
window is a non-RAM `Mmio` region disjoint from RAM, ROM, both framebuffers, display
registers, NVMe, IOAPIC and LAPIC, below 4 GiB and inside physical36;
`patch_physical_ram` on the window is rejected; all 32 devices of the empty bus 0
read all ones through `MachineBus::read_physical`; the Linux type1 probe passes and
type2 is rejected through `read_port`/`write_port` on the board instance; a conf1 write
is visible through ECAM on a `#[cfg(test)]` diagnostic endpoint. Firmware side:
`cd firmware/uefi && cargo test` includes the exact 48 bytes of entry 7 being accepted
by the DSDT builder (`PCIE_ECAM`). `cargo test -p od-machine firmware_board` and
`cargo test -p od-machine pci_ecam`. MCFG, E820, host bridge, functions and BAR
mapping are not covered. See [report](../reports/STAGE_4_S4-30C_2026-11-08.md).

## S7-14a ACPI fixed hardware

48. S7-14a checks the ACPI PM block (`0x0600..0x0610`, opt-in `FirmwareBoardConfig::acpi_pm`, off by default). Unit tests per register in `acpi_pm.rs`: `PM1_CNT.SCI_EN` is 1 from reset and cannot be cleared; `SLP_TYP`/`BM_RLD` are stored and `GBL_RLS`/`SLP_EN` read zero; `SLP_TYP = 5` with `SLP_EN` (word write, or high-byte write alone) latches `Shutdown`, another `SLP_TYP` does nothing; `RESET_VALUE = 0x06` in the one-byte reset register latches `Reset`, other values do nothing, reads are `WriteOnly`, wider writes `CrossesRegister`; S5 and reset give different reasons and the first stays; `PM1_STS` is write-one-to-clear, `PM1_EN` keeps only defined bits; the PM timer is `floor(ns * 3579545 / 1e9)` of the virtual clock, 24 bits wide, monotonic, read-only, and two reads after a clock shift differ by the expected ticks; space/width/alignment/crossing/gap errors leave no side effect. Through a real `PortRegionBinding` on `MachineBus`: `read_port`/`write_port` reach every register, device errors surface as `BusAccessError::Device`, ports past the block are `UnmappedPort`. Board tests (`firmware_board.rs`): the handoff with and without the flag is identical and equals the golden reference; without the flag the ports are `UnmappedPort`; the block does not overlap COM1 and conf1 on a board with every optional device, COM1 and conf1 still answer, `0xCF9` is still `UnknownOffset` and does not stop the machine; the memory map is identical with the flag; guest `OUT` code run through `run_boot` stops after the `OUT` with `PagedProbeExit::Stopped` and `stop_reason` `Shutdown` or `Reset`, a stop on the last budgeted instruction is not `BudgetExhausted`, a second `run_boot` retires nothing; `run_boot` moves the clock by the retired instructions and `PM_TMR` sees it after the run (the timer is frozen inside a quantum, ISSUE-067). `cargo test -p od-machine acpi_pm` and `cargo test -p od-machine firmware_board`. FADT, MADT/MCFG, SCI routing, GPE, reset operation (S7-26) and a Linux guest (S4-38) are not covered. See [report](../reports/STAGE_4_S7-14A_2026-11-08.md).

## S4-31a MCFG

49. S4-31a checks the MCFG serializer in the firmware crate (`firmware/uefi/src/acpi/mcfg.rs`, host tests only; `od-machine` is untouched). The 48-byte PCIe ECAM entry as the board emits it with `pci_ecam` (base `0xFC10_0000`, length `0x10_0000`, segment 0, buses 0-0) gives a 60-byte table that equals a reference written by hand field by field (signature `MCFG`, length 60, revision 1, OEM ID `OPNDSK`, OEM table ID `ODFWMCFG`, 8 reserved bytes, base, segment, start/end bus, 4 reserved bytes, checksum `0x4C` computed independently); all bytes sum to zero modulo 256; a dirty output buffer does not leak into reserved bytes and bytes past the table are untouched; two calls and two buffer histories give identical bytes. Rejections: no ECAM (`PRESENT = 0`, also through `BoardManifest`), `start_bus > end_bus`, another device type, a PIO window, zero length or any length other than 1 MiB for buses 0-0, reserved `param1` bits, segment above 16 bits, zero or unaligned base, a window ending above 4 GiB (Linux `acpi_mcfg_valid_entry` would drop it without SMBIOS), segment 1 and buses 0-1 (outside the stage-4 contract), a short output buffer (no write). The validator reports bad signature, length, checksum, and an entry area that is empty or not a whole number of 16-byte structures. `cd firmware/uefi && cargo test --offline` (90 passed, 12 of them `acpi::mcfg`). XSDT/RSDP, FADT, FACS, MADT, the DSDT with PNP0C02, blob assembly, placement and a Linux guest (S4-38) are not covered. See [report](../reports/STAGE_4_S4-31A_2026-11-08.md).

## S4-31b0 const ACPI

50. S4-31b0 checks that the ACPI serializers of the firmware crate are `const fn` and write the same bytes as before (host tests only, `cd firmware/uefi && cargo test --offline`; `od-machine` is untouched). Rewritten without changing a byte: the AML layer (`aml/{encoder,names,resource,builder,validate}.rs`), the table helpers (`write_header`, `finish_checksum`, `validate_table`, `byte_sum`), `build_dsdt` / `validate_dsdt` and `build_mcfg` / `build_mcfg_from_entry` / `validate_mcfg`; the manifest accessors `BoardManifest::device`, `BoardManifest::from_entries`, `DeviceEntry::is_present`, `DeviceEntry::is_pio` became `const fn` only because the serializers take the manifest. The closure form of the AML builder (`scope`, `device`, `method`, `package`, `name`, ...) is kept for the existing tests and is wrapped around the new explicit `begin_*` / `end` pair, which is the `const fn` form; one implementation writes both. Gate: all 90 earlier tests pass with `acpi/aml/tests.rs` and `acpi/dsdt/tests.rs` byte-identical to the previous commit (golden DSDT: both devices, COM2 level/active-low, empty; every AML construct) and the inline tests of `mcfg.rs`, `table.rs`, `manifest.rs` unchanged. The hand-written 60-byte MCFG reference is the golden for the const form: `build_mcfg_from_entry` evaluated in a `const` item and `build_mcfg` (const `BoardManifest::from_entries`) in a `static` both equal it byte for byte, equal the run-time call, and `validate_mcfg` accepts the const table in a const assertion. `build_dsdt` evaluated in a `const` item (manifest with COM1 and a PCIe root with buses 0-0xFF) equals the run-time call and the golden reference of the DSDT test byte for byte (length `0xB0`, checksum `0x0E`). `cargo test --offline` gives 94 passed (90 before, +2 `acpi::mcfg`, +2 `acpi::dsdt::const_tests`); `cargo fmt --check` clean; `cargo clippy --lib --tests` has only the one warning that existed before (`too_many_arguments` in `dsdt/tests.rs`); `cargo check --offline --target x86_64-unknown-none` clean. Not covered: FADT, FACS, MADT, RSDP, XSDT, blob assembly and placement, manifest/handoff extension, PNP0C02 in the DSDT (S4-31b), a Linux guest (S4-38). See [report](../reports/STAGE_4_S4-31B0_2026-11-08.md).

## S4-31b DSDT для ECAM

51. S4-31b проверяет DSDT для ECAM (только host-тесты прошивки, `cd firmware/uefi && cargo test --offline`; `od-machine` не тронут). Один `build_dsdt` (const fn): если запись PCIE_ECAM `PRESENT`, она проходит те же проверки, что MCFG (общий `EcamWindow::from_entry`: окно в памяти, длина `(end_bus - start_bus + 1) << 20`, ненулевая база, кратная 1 MiB, конец не выше 4 GiB, сегмент 0, шины 0..=0, биты `param1`; ошибка — `DsdtError::Ecam(McfgError)`, прежний `BadPcieEcam` удалён); `\_SB.PCI0._CRS` = `WordBusNumber 0..0` + `IO(Decode16, 0xCF8, 0xCF8, 1, 8)`; после PCI0 выводится `\_SB.ECAM` (`_HID` PNP0C02, `_UID` 0, `_CRS` = `Memory32Fixed(ReadWrite, base, 0x10_0000)`); затем COM1. Без записи ECAM таблица прежняя (нет PCI0, IO и PNP0C02). Golden `reference_both` (S7-12) заменён: прежний эталон описывал запись вне контракта платы S4-30c (база `0xC000_0000`, 256 MiB, шины 0..=0xFF; длина `0xB0`, сумма `0x0E`), новая проверка MCFG его отвергает. Новый эталон — плата: база `0xFC10_0000`, 1 MiB, шины 0..=0, с COM1: 230 байт (`0xE6`), контрольная сумма `0xFE`; без COM1 — 179 байт (`0xB3`), сумма `0xD9`. Эталоны собраны вручную по грамматике AML (DefDevice, PkgLength, DefName, Buffer, Memory32Fixed, IO, WordBusNumber, EISA-id) и независимо пересчитаны отдельным Python-скриптом, который вычисляет PkgLength и суммы из частей и не делит код с Rust (совпадение побайтно, скрипт не сохранён); побайтное сравнение в run-time и в `const`, `validate_dsdt` принимает, длина и сумма проверены отдельно. Golden COM2-only и empty и все AML-тесты не менялись. Сохранены вариационные и отрицательные тесты на `build_dsdt`: байты `_CRS` PCI0 (ровно один IO 0xCF8), байты PNP0C02, сдвиг базы, окно ровно до 4 GiB допустимо, отказы с причиной MCFG (PIO, неверная и нулевая длина, база выше 4 GiB, нулевая и невыровненная база, сегмент выше 16 бит и сегмент 1, обратный порядок шин, шины вне 0..=0, биты `param1`), отсутствие PCI0/IO/PNP0C02 без записи ECAM. `cargo test --offline`: 99 passed (94 до среза; заменено 2 теста: `pci_entries_that_cannot_be_described_are_rejected` и `bus_range_reaches_bbn_seg_and_crs`, добавлено 5 новых в `acpi/dsdt/tests.rs` и `dsdt/const_tests.rs`); `cargo fmt --check` чисто; `cargo clippy --lib --tests` — только прежнее `too_many_arguments`; `cargo check --target x86_64-unknown-none` чисто. Не покрыто: FADT, FACS, `\_S5`, MADT, RSDP, XSDT, сборка blob, ресурсы PM-блока, окна MMIO PCI (aperture нет), manifest/handoff, фактическое принятие ECAM Linux (S4-38). См. [отчёт](../reports/STAGE_4_S4-31B_2026-11-08.md).

## S4-31c расширение manifest

52. S4-31c проверяет расширение manifest под opt-in флагом `FirmwareBoardConfig::acpi_tables` (по умолчанию выключен; требует `acpi_pm`, иначе `FirmwareBoardError::Config`). Без флага handoff остаётся прежним байт в байт: golden-тест `handoff_block_is_byte_identical_to_the_reference` не менялся, и с `acpi_pm` один handoff равен эталону, с `pci_ecam` + `acpi_pm` и с NVMe версия и число записей прежние. С флагом (образ с `handoff_minor_max ≥ 2`, иначе `ImageHeader`): `version_minor = 2`, `device_count` 8 (9 с NVMe), `region_count` +3, `total_size` +144, CRC верный; запись кода 9 равна 48 байтам, написанным вручную (`PRESENT|PIO`, порт `0x0600`, длина `0x10`, GSI 9, `irq_flags = 0b11`, `param0 = 0x060C_0608_0604_0600`, `param1 = 0x0506`) и совпадает с `ACPI_PM_DESCRIPTOR`; семь записей v1.0 не меняются; таблица регионов равна прежней с первой RAM-частью, разрезанной на RAM `[0, 0xE_0000)`, `ACPI_TABLES` `[0xE_0000, 0xE_F000)`, `ACPI_NVS` `[0xE_F000, 0xF_0000)` и RAM `[0xF_0000, 0x10_0000)` (регион 11 проверен по 32 байтам вручную), сумма длин не меняется, RAM-части не накрывают новые диапазоны. Карта платы (`MachineMemoryMap`) и число boot page tables с флагом и без одинаковы при `R = 128 MiB` и `R = 0xF_F400_0000` на полностью заполненной плате; область лежит внутри единственной нижней RAM и не пересекается с ROM, ECAM, NVMe, IOAPIC, LAPIC, регистрами дисплея, обоими framebuffer и верхней RAM по реальным константам; читается нулями; ниже handoff. С `pci_ecam` + NVMe + второй экран + `acpi_pm`: индексы 6/7/8 = коды 7/8/9, `owner_device` ECAM = 6, NVMe = 7, framebuffer = дисплей, область таблиц без владельца; без NVMe запись 9 получает индекс 7; PM-порт, ECAM и NVMe продолжают отвечать. Прошивка: `cd firmware/uefi && cargo test --offline` (`acpi::manifest`) — `AcpiPmEntry::from_entry` разбирает те же 48 байт (в том числе в `const`), отвергает неверный тип, флаги, длину, базу, GSI, `irq_flags`, биты `param1`, `SLP_TYP > 7` и регистры вне блока/не по порядку; `BoardManifest` на семь записей код 9 по-прежнему не принимает. `cargo test -p od-machine firmware_board`. Не покрыто: сами таблицы (FADT, FACS, MADT, RSDP, XSDT), blob, E820 (S4-37), SCI-доставка, разбор всего handoff-блока в прошивке (S7-04). См. [отчёт](../reports/STAGE_4_S4-31C_2026-11-08.md).

## S4-31d путь сборки blob

53. S4-31d проверяет путь сборки blob ACPI-таблиц и machine-side валидатор. Blob собирается без исполнения прошивки: отдельная freestanding-цель `od-acpi-blob` (`firmware/uefi/src/acpi_blob_main.rs`, `x86_64-unknown-none`, свой `acpi_blob.ld`) кладёт в секцию `.acpi_blob` статический массив, который компилятор вычисляет из `const fn` (`build_dsdt`, `build_mcfg`, заголовок blob в `acpi/blob.rs`). `tools/build/build_stage4_acpi_blob.py` только запускает `cargo build`, вырезает секцию по section header ELF и читает заголовок (version, manifest hash, load range, RSDP address, каталог таблиц); сериализатора в скрипте нет. Формат — шапка 0x60 байт (magic `ODACPIB1`, версия 1, SHA-256 manifest, `load_base` 0xE_0000, `payload_offset/len`, `rsdp_address` = 0, число таблиц, полная длина), каталог по 16 байт, payload: первые 0x40 байт — пустой слот RSDP, затем DSDT и MCFG по 16-выравниванию, промежутки нулевые. Manifest hash = SHA-256(`ODACPI-MANIFEST1` ‖ 48-байтовые записи таблицы устройств в порядке кода типа); фирменная версия — `const fn` (`acpi/sha256.rs`), машинная — `od_machine::acpi_manifest_hash` / `FirmwareBoardConfig::acpi_manifest_hash()`. Проверки. Прошивка (`cd firmware/uefi && cargo test --offline`): SHA-256 по векторам FIPS (в том числе миллион `a`) и в `const`; `const`-blob равен blob, построенному во время выполнения, побайтно; байты DSDT и MCFG внутри blob равны вызовам `build_dsdt`/`build_mcfg` для той же конфигурации; заголовок читается по зашитым смещениям; сумма каждой таблицы равна нулю, поля длины верны, выравнивание, нулевые промежутки; результат не зависит от того, чем был заполнен буфер (0x00/0xFF/0xA5); manifest hash равен SHA-256 из тега и записей по порядку типов и не зависит от порядка таблицы; любая правка base/length/gsi/irq_flags/param0/param1 COM1 или PM-записи меняет hash, сдвинутое окно ECAM меняет и hash, и байты MCFG; неизвестный/повторный тип, отсутствие записи PM, малый буфер, неверная запись PM отвергаются; без ECAM blob содержит один DSDT; зафиксированный fixture `tests/fixtures/guest/stage4/acpi_blob/stage4_acpi_blob.bin` равен blob времени выполнения. Packaging (`python3 -m unittest tools/build/test_build_stage4_acpi_blob.py`): две чистые сборки в разные `CARGO_TARGET_DIR` дают одинаковые байты секции, одинаковый `blob_sha256` и даже одинаковый ELF; секция равна fixture; metadata содержит version, manifest hash, load range 0xE_0000.., RSDP 0, таблицы DSDT/MCFG; порча контрольной суммы, magic, версии, длины, усечение, чужой ELF, отсутствующая секция и выход `e_shoff` за файл отвергаются. Машина (`cargo test -p od-machine --lib acpi_blob`): fixture принимается с hash, посчитанным из реальной конфигурации платы (`pci_ecam`+`acpi_pm`+`acpi_tables`) — это сверка таблицы устройств прошивки с `board_devices`; MCFG в blob описывает `PCI_ECAM_DESCRIPTOR`; чужой manifest (плата без ECAM, плата с NVMe) и изменение manifest без пересборки (бит hash) — `ManifestMismatch`; перекрытие двух таблиц (включая обратный порядок каталога) — `TableOverlap`; payload ниже, выше региона `[0xE_0000, 0xF_0000)`, с переходом через `0xF_0000` и с переполнением u64 — `OutOfRegion`, заход в NVS-часть `>= 0xE_F000` — `PayloadIntoNvs`, граница ровно `0xE_F000` принимается; неверная контрольная сумма, расхождение длины в заголовке таблицы и в каталоге, длина за payload, таблица короче заголовка SDT, неверная полная длина и `payload_len`, усечение; чужая сигнатура (FACP), повтор, несовпадение сигнатуры каталога и таблицы, невыровненная таблица и `load_base`, таблица в слоте RSDP, ненулевой RSDP, ненулевые зарезервированные поля и ненулевой промежуток; инверсия любого бита в полях заголовка и в любом байте любой таблицы fixture отвергается; SHA-256 машины по тем же векторам FIPS. Дефолтный handoff не менялся: golden `handoff_block_is_byte_identical_to_the_reference` и остальные тесты `firmware_board` без правок ожиданий. Не покрыто: FADT/FACS/MADT/RSDP/XSDT (S4-31e..g), разметка blob полным набором таблиц, loader и размещение в RAM, E820 (S4-37); проверка содержимого DSDT/MCFG сверх контрольной суммы и длины (содержимое сверено с ECAM-дескриптором платы только для MCFG); фактическое обнаружение Linux (S4-38). См. [отчёт](../reports/STAGE_4_S4-31D_2026-11-08.md).

## S4-31e FADT, FACS, _S5

54. S4-31e проверяет FADT ревизии 6 (без `HW_REDUCED_ACPI`), FACS и пакет `\_S5` (только host-тесты прошивки, `cd firmware/uefi && cargo test --offline`; `od-machine` и корень не тронуты). `firmware/uefi/src/acpi/fadt.rs`: `build_fadt(&AcpiPmEntry, &FadtAddresses { facs, dsdt }, out)` (`const fn`, 276 байт, сигнатура `FACP`, OEM-поля `OPNDSK`/`ODFWFACP`/`ODFW`), `build_facs(out)` (64 байта, `FACS`, версия 2, остальное 0, без checksum), `validate_fadt`/`validate_facs`. Эталоны FADT и FACS собраны вручную по смещениям полей (независимым Python-скриптом; checksum `0x6B` дополнительно просуммирован вручную) и сверены побайтно: Length `0x114`, PM1a_EVT/CNT/TMR `0x600/0x604/0x608` и длины 4/2/4, `RESET_REG` (SystemIO, 8 бит, байтовый доступ, адрес `0x60C`) и `RESET_VALUE = 6`, `SCI_INT = 9`, `Preferred_PM_Profile = 1` (Desktop), `IAPC_BOOT_ARCH = 0x24` (`VGA_NOT_PRESENT`, `CMOS_RTC_NOT_PRESENT`; `8042 = 0`), `Flags = 0x470` (`PWR_BUTTON`, `SLP_BUTTON`, `FIX_RTC`, `RESET_REG_SUP`; `TMR_VAL_EXT = 0`, `HW_REDUCED_ACPI = 0`), нули в SMI/PM1b/PM2/GPE, `X_FIRMWARE_CTRL`/`X_DSDT` равны 32-битным полям, `X_PM1a_EVT/CNT`, `X_PM_TMR` равны 32-битным блокам. Адреса таблиц передаются параметрами: DSDT `0xE_0040` берётся из каталога blob S4-31d (тест `fixture_layout_gives_the_dsdt_address` читает его из реального blob), FACS `0xE_F000` — решение S4-31c; вне региона `[0xE_0000, 0xE_F000)` для DSDT и вне 64-выровненного слота NVS для FACS сборка отказывает, не записав ни байта. `\_S5`: `build_dsdt_with_s5(manifest, slp_typ, out)` — отдельный вариант, `Name(\_S5, Package(){5,5,0,0})` = `08 5C 5F 53 35 5F 12 08 04 0A 05 0A 05 00 00` (15 байт после области `\_SB`); эталон ECAM-only DSDT с `\_S5` (`0xC2` байт, checksum `0xE4`) собран вручную. Прежний `build_dsdt` не менялся: golden DSDT (`reference_both`, `reference_ecam_only`) и все прежние 114 тестов проходят без правок. Валидаторы отвергают плохие сигнатуру, Length, checksum, ревизию, `HW_REDUCED_ACPI`, расхождение 32/64-битных полей, неверные версию/резерв FACS. Результат: 129 тестов прошивки (114 прежних + 15), `cargo fmt --check` и `cargo check --target x86_64-unknown-none` чистые. Не покрыто: MADT (S4-31f), RSDP/XSDT и включение FADT/FACS/`\_S5` в blob (S4-31g), E820 и loader (S4-37), SCI-доставка и события PM1, фактическое принятие FADT Linux (S4-38); текст ACPI 6.6 не читался (6.4 через Context7). См. [отчёт](../reports/STAGE_4_S4-31E_2026-11-08.md).

## S4-31f MADT

55. S4-31f проверяет MADT ревизии 5 для платы с одним CPU (только host-тесты прошивки, `cd firmware/uefi && cargo test --offline`; `od-machine`, корень, blob S4-31d и `docs/plans/STAGE_4.md` не тронуты). `firmware/uefi/src/acpi/madt.rs`: `build_madt(&BoardManifest, &AcpiPmEntry, out)` (`const fn`, 84 байта, сигнатура `APIC`, OEM-поля `OPNDSK`/`ODFWAPIC`/`ODFW`) и `validate_madt`. Состав: Local APIC address `0xFEE00000` (из записи кода 2), Flags = 1 (`PCAT_COMPAT`); один Processor Local APIC (тип 0, длина 8, UID 0, APIC ID 0, Enabled); один I/O APIC (тип 1, длина 12, ID 1, адрес `0xFEC00000` и GSI base 0 из записи кода 3); два Interrupt Source Override (тип 2, длина 10): IRQ 0 -> GSI 2 с flags `0x0000` (ISA: edge, active high) и IRQ 9 -> GSI 9 с flags `0x000F` (уровень `0b11 << 2`, active low `0b11`, MPS INTI flags, ACPI 6.4 Table 5.26; значение `0x000D` из текста задачи — уровень и active HIGH, поэтому не взято). Нет NMI, x2APIC и Local APIC address override. Эталон собран вручную по раскладке независимым Python-скриптом (`python3 -I`) и сверен побайтно; checksum `0x4D` просуммирован отдельно (сумма остальных байт 0xAB3, остаток `0xB3`). Проверки: поля по зашитым смещениям; список структур ровно `[0, 1, 2, 2]`; кодировка INTI flags и все четыре комбинации level/polarity; другие значения манифеста и SCI (Local APIC, I/O APIC, GSI base 1, SCI GSI 10 edge/high) двигают поля; два вызова и буфер, заполненный `0x00/0xA5/0xFF`, дают одинаковые байты; `const`-результат равен эталону; валидатор отвергает плохие сигнатуру, Length, checksum, ревизию (0, 3, 4, 6), флаги, нулевой/невыровненный Local APIC address, GSI base, не покрывающий GSI 2 (3) или GSI SCI (24), переполнение base + 24, override с bus != 0, source > 15, повтором source, неверным GSI IRQ 0, без IRQ 0, с зарезервированными INTI flags, неизвестный тип (NMI 3, x2APIC 9), нулевую и неверную длину структуры, второй Local APIC и второй I/O APIC, отсутствие каждого, усечённую структуру; сборка отказывает без записи в буфер: нет/PIO/невыровненное/не 4 KiB окно APIC, GSI base 3 и выше 32 бит, SCI GSI > 15, SCI на IRQ 0 или GSI 2, малый буфер. Результат: 143 теста прошивки (129 прежних без правок + 14), `cargo fmt --check` и `cargo check --target x86_64-unknown-none` чистые. Не покрыто: включение MADT в blob, RSDP/XSDT (S4-31g), E820 и loader (S4-37), маршрут SCI/GSI 9 в модели `IoApic` (S4-26a даёт только INTIN4), число входов IOAPIC и его ID (не из манифеста, константы 24 и 1), принятие MADT Linux (S4-38); текст ACPI 6.6 не читался, раскладки типов 0 и 1 не вернулись из Context7 и закреплены только эталоном. См. [отчёт](../reports/STAGE_4_S4-31F_2026-11-08.md).

## S4-31g RSDP, XSDT, полный blob

56. S4-31g проверяет RSDP ревизии 2, XSDT и полный blob версии 2 (прошивка: `cd firmware/uefi && cargo test --offline`; машина: `cargo test -p od-machine --lib acpi_blob`; упаковка: `python3 -m unittest tools/build/test_build_stage4_acpi_blob.py`). `firmware/uefi/src/acpi/rsdp.rs`: `build_rsdp`/`validate_rsdp` (36 байт, `RsdtAddress = 0`, две суммы) и `build_xsdt`/`validate_xsdt` (FADT, MADT, MCFG), все `const fn`; эталоны собраны независимым Python-скриптом (суммы RSDP 0x10 и 0x4D, XSDT 0x6C). Раскладка blob: RSDP на 0xE_0000 (слот 0x40), DSDT с `\_S5` на 0xE_0040, MADT 0xE_0140, FADT 0xE_01A0, MCFG 0xE_02C0, XSDT 0xE_0300, payload до 0xE_0340; FACS — отдельный 64-байтовый сегмент за payload, грузится на 0xE_F000. Fixture 1072 байта, SHA-256 `b1ba6078a4d9bc7a8d224980713d8242e4a708743ce4f56093b00a07c631ffaf`, пересчитана независимо через `python3 -I` без кода Rust (manifest hash, суммы всех таблиц и RSDP, ссылки RSDP -> XSDT -> таблицы, FADT -> DSDT и FACS). Валидатор `od-machine` принимает только `load_base == 0xE_0000`, `rsdp_address == load_base`, `facs_address == 0xE_F000`; проверяет RSDP (сигнатура, обе суммы, revision, RSDT = 0, XsdtAddress = XSDT blob), XSDT (записи ровно на FADT/MADT/MCFG blob), FADT (`X_DSDT`, `X_FIRMWARE_CTRL` и 32-битные формы), FACS, нулевые промежутки (в том числе между каталогом и payload); инверсия любого бита шапки, каталога и payload на fixture отвергается. Закрыт долг S4-31d/e (подробно в отчёте): комментарии границ, нулевой промежуток, жёсткий `load_base`, единый `to_bytes` в `firmware_board.rs`, `declared` в `validate_fadt`, doc `validate_facs`. Граница: не проверяются loader, E820, размещение в RAM (S4-37) и принятие таблиц Linux (S4-38). Отчёт: `docs/reports/STAGE_4_S4-31G_2026-11-08.md`, данные: `docs/reports/data/stage4/s4-31g-full-blob.json`.

## S4-24e UART IRQ4

57. S4-24e проверяет ограниченную цепочку COM1 RX → IRQ4 → IOAPIC INTIN4 (edge, `set_intin4`) → Local APIC → гостевой обработчик на плоском профиле `Stage4UartIrqProbeV1` (identity-память, без paging). Устройство: `cargo test -p od-machine --lib uart` (IER RDA/THRE; приоритет RDA над THRE; RDA снимается только чтением RBR; повторное чтение IIR без побочных эффектов; THRE снимается чтением IIR, только если он источник, или записью THR; OUT2 гейтит только линию, но не IIR; в IER принимаются биты 0–1, в MCR только OUT2, остальное `UnsupportedConfiguration`). CPU: `cargo test -p od-isa --lib lidt` (новый `step_flat_lidt` делит тело с `step_paged_lidt`; CR0/CR3/CR4 должны отсутствовать). Машина: `cargo test -p od-machine --test stage4_uart_irq_probe` (10 тестов; образ собирается в тесте побайтно, toolchain не нужен): позитив RX → IRR → ISR → чтение IIR (0x04) и RBR → OUT → EOI → IRETQ → HLT с порядком в trace; RX до записи IER (ребро ждёт при IF=0, вход после STI;HLT); два байта с EOI между; негативы: IER=0 (нет `uart_line`, IRR, входа в обработчик; байт остаётся в RBR), маска INTIN4 (ребро при маске теряется, снятие маски при всё ещё высокой линии ничего не доставляет: S4-26a/b не воспроизводят замаскированное ребро), второй IRQ без EOI (IRR=2, вход=1, ISR остаётся, вторая доставка не происходит), HLT при IF=0; injected regressions «без EOI» и «без чтения RBR» ломают предикат приёмки `accepts`; бюджет, STOP раньше бюджета, разбиение на куски с тем же trace/state, повтор после idle, отказы загрузчика (размер, GDT, лишний gate, тип и селектор gate, LIDT на входе, IDTR, посторонние байты). Host-side мутация (убран вызов `set_intin4`) провалила 6 из 10 тестов. Builder: `python3 -m unittest tools/build/test_build_stage4_uart_irq_probe.py` (5 тестов: две сборки идентичны и совпадают с manifest; варианты отличаются и помечены `accepted_profile=false`; валидатор отвергает подмену кода при совпадающих ELF и raw, лишний gate и посторонний байт, несовпадение варианта). Builder → runner: `cargo test -p od-runner --test stage4_uart_irq_cli` (6 тестов на реальном clang/lld ядре: позитив и порядок trace; два байта; `--budget`, `--cancel-after`; IER=0; поздняя маска; регрессии `--omit-eoi` и `--omit-rbr-read` дают `completion_mismatch` и код 5; воспроизводимость; отказы загрузчика и аргументов). Измерено на `--rx 0x41@1000`: 42 шага (`quanta`), 40 retired, `clock_ns=1000`, trace из 21 события; на двух байтах — 55 шагов и 51 retired. Не заявлено: FIFO, baud timing (передача завершается сразу после OUT), прерывания LSR и modem status, level route, JIT, совместимость с Linux 8250, production scheduler, IRQ из CPL3, paged-вход в IRQ; S4-24 остаётся открытым. Отчёт: [S4-24e](../reports/STAGE_4_S4-24E_2026-11-08.md).

## S4-28b Гостевой periodic timer

58. S4-28b проверяет периодический LVT timer на общем virtual clock от гостевого handler до resume. Вложенный IRETQ (CS=0x20) не поддерживается (`IretqUnsupported`); второе прерывание доставляется после IRETQ. Запуск: `cargo test -p od-machine --lib diagnostic_vcpu::periodic_timer_tests --offline` (12 тестов), `cargo test -p od-isa --lib cpuid --offline`, затем `cargo check -p od-machine --all-targets --offline` и один полный `cargo test -p od-machine --lib --offline` (484 теста). Guest-профиль собран прямо из CPU-state в тестовом модуле `crates/od-machine/src/diagnostic_vcpu/periodic_timer_tests.rs` (плоская identity-память, interrupt gate вектора 0x40; handler `inc qword [r8]; nop; mov [rdi], esi; iretq`, EOI записью в MMIO 0xFEE000B0, счётчик в RAM 0x5000; основной поток `inc rax`). Kernel fixture с build-скриптом и загрузчиком (путь S4-24e) не использован: тесту нужен контроль над IF/TPR/IDTR и временем между квантами, а fixture-владелец (`Stage4*Probe`) не поддерживает shared clock. Цикл N=8: advance 100 нс → `dispatch_timer` → `run_apic_quantum` (Delivered) → handler → EOI → IRETQ → resume; счётчик = 8, RAX/RIP основного потока и стек восстановлены, второй `dispatch_timer` в тот же момент даёт `false`. Из HLT: три wake подряд без перепрограммирования (periodic re-arm), на половине периода dispatch даёт `false`. Повторный expiry при vector в ISR: три dispatch подряд дают одну IRR-запись (IRR=1, ISR=1), до EOI не eligible, после записи EOI eligible, итог два прерывания; большой скачок 10,5 периода даёт один edge, фаза сохраняется от момента взвода таймера (следующая граница через полпериода). Пути gate: IF=0 (IRR остаётся, Waiting, gate открыт), TPR выше класса вектора (Waiting, затем wake после снижения TPR), masked LVT periodic и one-shot (событие съедено, IRR нет, нет wake, размаскирование не воспроизводит), `HaltWait::stop` в Waiting (dispatch → `Busy`, `poll_apic` → `Stopped`), `OutsideProfile` (нет IDTR; вектор не подтверждён, gate открыт, после исправления wake). Pause → due → resume: dispatch при Paused даёт `Busy`, `run_apic_quantum` даёт `ProfileRejected`, после resume ровно одно прерывание и следующая граница на 4-м периоде. Lock order pair → clock: тест удерживает pair lock и требует, чтобы все операции только с clock (advance, gate, snapshot, drop advancer) завершились в другом потоке, то есть clock-операции не ждут pair lock; обратный порядок (clock → pair) в коде отсутствует, это проверено чтением `dispatch_timer`. TSC-deadline: запись LVT с битом 18 отвергается, CPUID.01H:ECX[24] равен нулю (`od-isa` тест `diagnostic_v1_does_not_declare_tsc_deadline`). Мутации: EOI-запись заменена на no-op — 5 из 12 тестов красные; `dispatch_timer` перевзводит periodic на `now` (burst) — 6 из 12; убран возврат gate при IF=0 — красный `halt_gate_if_clear_…`. Не заявлено: автоматический event pump и scheduler, PIT/PIC/RTC, подключение к firmware board, JIT async, MOV SS/NMI, paged delivery, Linux-профиль таймера; STI в handler не исполняется (при shared clock STI-профиль недоступен, IF=1 в handler моделируется записью в состояние). Отчёт: [S4-28b](../reports/STAGE_4_S4-28B_2026-11-09.md).

## S4-29a Минимальная пара 8259

59. S4-29a проверяет пару 8259A (`crates/od-machine/src/pic_8259.rs`): master `0x20/0x21`, slave `0xA0/0xA1`, без входных линий и выхода INTR; на плату не подключена. 19 unit-тестов: reset-матрица (IMR `0xFF`, фаза `Uninitialized`, ICW не заданы, чтение команды-порта — 0); `probe_8259A` (запись `0xFF` в slave и `0xFB` в master, обратное чтение, пара не инициализируется); последовательность `init_8259A` Linux (ICW1 `0x11`, ICW2 `0x30`/`0x38`, ICW3 `0x04`/`0x02`, ICW4 `0x01`, затем OCW1) с восстановлением IMR; ICW1 очищает IMR и выбирает IRR; игнорируемые в 8086 биты ICW1 (A7:A5, ADI) принимаются; рестарт ICW1 посреди последовательности; отказы ICW1 (SNGL, LTIM, IC4=0), ICW2 (любой вектор кроме `ISA_IRQ_VECTOR`, в том числе PC `0x08/0x70`), ICW3, ICW4 (AEOI, BUF, SFNM, MCS-80, reserved) и OCW3 (poll, ESMM/SMM, бит 7) — `DeviceError::UnsupportedConfiguration` без изменения снимка, шаг можно повторить; OCW2/OCW3 посреди инициализации — `Busy`; OCW2 (EOI всех видов) без эффекта; OCW3 `0x0A/0x0B` выбирают IRR/ISR, оба читаются 0; пространство/ширина/смещение — без побочного эффекта. Через реальные `PortRegionBinding` на `MachineBus::read_port`/`write_port`: probe и init, ошибка устройства как `BusAccessError::Device`, слово — `UnsupportedWidth`, соседние порты `0x1F/0x22/0x9F/0xA2` — `UnmappedPort`. Карта: порты не пересекаются с COM1 `0x3F8`, conf1 `0xCF8`, PM-блоком `0x600`; одна `MachineBus` с парой, `AcpiPm` и заглушками COM1/conf1 собирается; NVMe/ECAM/LAPIC/IOAPIC — MMIO выше 64 KiB, в шкале портов их нет. `cargo test -p od-machine --lib pic_8259`. Инъекции (тест краснеет): возврат `0xFF` вместо IMR — 6 из 19; снятие отказа SNGL — 3 из 19; снятие отказа BUF в ICW4 — 1 из 19. Не заявлено: ELCR, ExtINT/LINT0, AEOI, IRQ-линии, poll, SMM, PIT, CMOS, INTIN2, подключение к плате, Linux. Отчёт: [S4-29a](../reports/STAGE_4_S4-29A_2026-11-09.md).

## S4-29b Явно отсутствующие порты

60. S4-29b проверяет явно отсутствующие порты (`crates/od-machine/src/absent_ports.rs`): CMOS `0x70/0x71` (привязка 2 порта) и `0xED` (привязка 1 порт); чтение `0xFF`, запись игнорируется; на плату не подключено. 11 unit-тестов: константы; чтение каждого порта даёт `0xFF`; запись всех 256 значений в каждый порт не меняет снимок (чтение всех портов до и после совпадает; устройство без состояния); последовательность Linux `CMOS_READ`/`CMOS_WRITE` (индексы с битом NMI и без) и `outb_p` в `0xED` через реальные `PortRegionBinding` на `MachineBus`; политика ширин: только байт, слово/dword/qword — `DeviceError::UnsupportedWidth` (на шине: слово на `0x70` — `Device{UnsupportedWidth}`, остальные широкие обращения пересекают границу привязки — `CrossesRegion`, qword — `UnsupportedWidth`), MMIO — `UnsupportedSpace`, смещение за привязкой — `UnknownOffset`; ловушка: `0x60`, `0x64`, `0x80` (и соседние `0x6F/0x72/0x73/0xEC/0xEE`) остаются `UnmappedPort` на чтение и запись, решение пользователя по 8042/`0x80` открыто; карта: нет пересечений с PIC, COM1, PM-блоком, conf1, PIT (`0x40..0x43`, `0x61`), одна `MachineBus` со всеми привязками собирается; согласованность с FADT: `IAPC_BOOT_ARCH` бит 5 (`CMOS_RTC_NOT_PRESENT`) в байтах закоммиченного ACPI-blob (смещение 109) равен `!CMOS_RTC_PRESENT`, биты 0 (`LEGACY_DEVICES`) и 1 (`8042`) равны 0, константа `IAPC_CMOS_RTC_NOT_PRESENT` в `firmware/uefi/src/acpi/fadt.rs` (читается как текст) имеет тот же номер бита и входит в `IAPC_BOOT_ARCH`. `cargo test -p od-machine --lib absent_ports`. Инъекции (тест краснеет): запись в `0x71` сохраняется и читается обратно — 2 из 11; `CMOS_RTC_PRESENT = true` — 1 из 11. Не заявлено: RTC, CMOS RAM, NMI-бит `0x70`, 8042, `0x80`, подключение к плате, Linux. Отчёт: [S4-29b](../reports/STAGE_4_S4-29B_2026-11-09.md).

## S4-29c PIT 8254 и порт 0x61

61. S4-29c проверяет PIT 8254 (каналы 0 и 2) и порт B `0x61` (`crates/od-machine/src/pit_8254.rs`, тесты в `pit_8254/tests.rs`): привязки `0x40..=0x43` (длина 4) и `0x61` (длина 1); линий IRQ и событий нет, на плату не подключено. 26 unit-тестов: константы и формула `pit_ticks` (`floor(t_ns * 1 193 182 / 10^9)`, обратная функция теста попадает точно на фронты); reset-матрица и `Pit8254Handle::reset` (счётчики не инициализированы, чтение/запись данных и латч до загрузки — `UnsupportedConfiguration`, OUT низкий, gate2 = 0); принятые управляющие слова (режимы 0 и 2, доступы LSB/MSB/LSB+MSB, каналы 0 и 2); отказы (BCD, режимы 1, 3, 4, 5, 6, 7, канал 1 со всеми доступами и латчем, read-back `0xC0..0xFF`) — `UnsupportedConfiguration` без изменения снимка, при заранее запрограммированных каналах и латче; `0x41` и чтение `0x43`; загрузка reload и счёт: три шага по 333 333 нс дают 1193 такта (не 1191), выравнивание на сетку тактов (запись в 0,9 мс, чтение в 1,1 мс: 239 фронтов, не 238), reload 0 = 65 536, байтовые доступы LSB и MSB; режим 0 (OUT низкий до `e >= N`, высокий на нуле, счёт идёт дальше `0xFFFF`, первый байт нового счёта опускает OUT и останавливает счёт, второй стартует на текущем такте); режим 2 (на тактах 0..12 счётчик `N - e mod N`, OUT низкий ровно на одном такте, `N = 65 536`, счёт 1 отвергается и повторяется, новый счёт вступает на границе периода); counter latch (ровно одна выдача, далее живое значение, второй латч до выдачи игнорируется, LSB/MSB-латчи, управляющее слово снимает латч, латч без счёта отвергается); триггер живого чтения LSB+MSB; политика ширины/пространства/смещений обоих устройств; порт B (биты 0/1 хранятся, 2/3/6/7 читаются 0, 4/5 запись игнорируется, read-modify-write Linux; бит 5 = OUT2 и только OUT2, запись не снимает его; бит 4 переключается каждые 18 тактов и не хранится); привязки через реальные `PortRegionBinding` на `MachineBus` вместе с PIC, CMOS, `0xED`, PM-блоком, COM1 и conf1 (сборка шины отвергла бы пересечение; соседние `0x3F/0x44/0x60/0x62` — `UnmappedPort`); последовательность `pit_calibrate_tsc` Linux (gate, `0xB0`, reload 11 931, опрос бита 5 `0x61`: OUT2 поднимается в пределах 1 мкс от расчётного такта, латч после нуля). `cargo test -p od-machine --lib pit_8254`. Инъекции (тест краснеет): округление вверх в `pit_ticks` — 18 из 26; бит 5 порта `0x61` берёт OUT канала 0 — 3 из 26; сдвиг низкого такта режима 2 (`N - 2` вместо `N - 1`) — 4 из 26. Решение по биту 4: производный от часов, переключение каждые 18 тактов (15,085 мкс), не хранится. Не заявлено: IRQ и события (S4-29f), канал 1, BCD, read-back, режимы 1/3/4/5, влияние gate на счёт, подключение к плате, гостевая калибровка и продвижение времени при PIO-опросе (S4-29d, ISSUE-067), Linux. Отчёт: [S4-29c](../reports/STAGE_4_S4-29C_2026-11-09.md).

## S4-29d Гостевая калибровка PIT и порт-тик

63. S4-29d проверяет гостевую калибровку TSC по PIT на virtual time и порт-тик порта `0x61` (решения консультации Opus п. 5 и 6). `pit_8254::tests` (31 тест, из них 5 новых): отказы по gate 2 (загрузка канала 2, чтение счётчика/латч/порт B при загруженном канале, запись, опускающая gate) без изменения снимка; счёт не останавливается; каждое чтение порта B ставит 1000 нс в очередь и считается, устройство часы не двигает, значение снято до тика, reset очищает очередь; существующие тесты S4-29c получили `setup()` с поднятым gate 2 (загрузка канала 2 при gate 2 = 0 теперь отвергается). `crates/od-machine/tests/stage4_pit_calibrate_probe.rs` (8 тестов): калибровка завершается (HLT, бюджет не исчерпан), запись гостя равна байтам эталонной модели builder, значения выведены из формулы и порт-тика (`pitcnt` 10000, частота A 1 000 000 кГц, 214/213 проходов MSB, частота B 997 425 кГц, 10432 чтения `0x61`, 10 432 000 нс); отрицательный контроль порогов (`CoarsePortTick`); injected regression `NoPortTick` (бюджет исчерпан, часы 0, число чтений `0x61` выведено из длины цикла гостя); вариант без gate high отвергается моделью; детерминизм, resume по бюджету, STOP; валидация образа; строгий декодер записи. `tools/build/test_build_stage4_pit_calibrate_probe.py` (8 тестов): воспроизводимость, независимая кодировка кода, эталонная модель против ручных формул, привязка hex-констант Rust-теста к builder. `tools/runner/tests/stage4_pit_calibrate_build_cli.rs` (4 теста): реальная сборка clang/lld -> runner, сравнение с ожиданиями manifest, инъекция (код 5), вариант без gate, неверные входы. Отчёт: [S4-29d](../reports/STAGE_4_S4-29D_2026-11-09.md).

## S4-29e Вход IOAPIC INTIN2 (edge)

62. S4-29e проверяет вход IOAPIC INTIN2 (GSI 2, redirection entry 2, селекторы `0x14`/`0x15`) только в режиме edge (`crates/od-machine/src/apic_pair.rs`: `set_line2`, `set_low2`, поле `Route::intin2_high`; `crates/od-machine/src/io_apic.rs`: `IoApicHandle::set_intin2`, `valid_low`; тесты в `io_apic::tests`). 7 новых unit-тестов: маскированный edge теряется, unmask при высокой линии ничего не доставляет, high-to-high не фронт, новый фронт при разрешённой маске ставит IRR в Local APIC (`pending`/`acknowledge`), Remote IRR на entry 2 не выставляется (`REMOTE_IRR` в чтении `0x14` = 0, `route.remote_irr` = false), повторное маскирование снова теряет фронты; отказы `UnsupportedConfiguration` без изменения снимка (LEVEL при unmask, вектор `0x0F`/`0xFF`/`0`, любой non-Fixed delivery, logical destination, active-low при unmask, масочный LEVEL хранится, но unmask с LEVEL отказ; high dword принимает только 0), границы вектора `0x10/0x11/0xFD/0xFE`; конфликт с INTIN4 level: unmask entry 2 с тем же вектором, что у level-маршрута INTIN4, — отказ (политика S4-26b: level резервирует вектор против edge, в том числе под маской), маскированный entry 2 хранит любой вектор, другой вектор принимается; обратное направление: запись INTIN4 с LEVEL (с маской и без) на вектор unmasked entry 2 — отказ, edge INTIN4 на тот же вектор допустим (edge сливаются); недоступный получатель (`set_global_enabled(false)`): фронт отклонён и не потреблён (`intin2_high` не меняется), после включения доставляется; reset (`IoApicHandle::reset` и `reset_pair`): entry 2 masked, high dword 0, линия низкая, `Route` равен `Route::default()` (кроме селектора), следующий фронт теряется; независимость от INTIN4 (level INTIN4 ждёт EOI с Remote IRR, edge entry 2 с другим вектором доставляется, `intin2_high` и `high_line` не влияют друг на друга). Существующие тесты S4-26a/b/c, S4-24e, S4-28* не менялись и зелёные. `cargo test -p od-machine --lib io_apic` (26 из 26: 19 прежних + 7 новых), `--lib apic_pair`, `--lib local_apic`, `--lib diagnostic_vcpu`, `--test stage4_uart_irq_probe`. Инъекции (тест краснеет): вектор `0x0F` допустим для entry 2 при unmask — 2 из 26; edge-событие при маске (убрана проверка маски) — 2 из 26; повторный edge при уже высокой линии (убрана проверка `!intin2_high`) — 1 из 26; снят отказ LEVEL на entry 2 (в `valid_low` и `set_low2`) — 1 из 26; снят отказ конфликта вектора с level INTIN4 при unmask entry 2 — 1 из 26; снят отказ INTIN4 level на вектор unmasked entry 2 — 1 из 26. Не заявлено: level и Remote IRR на INTIN2, другие пины, PIT и IRQ0 (S4-29f), насос событий, подключение к плате, MADT/FADT, Linux. Отчёт: [S4-29e](../reports/STAGE_4_S4-29E_2026-11-09.md).

## S4-27h Paged IRQ entry и IRETQ (разовый handler)

64. S4-27h проверяет один внешний APIC-вектор `0x41` на paged Long64/CPL0 профиле (4 KiB, CR0/CR4=BASE, EFER=`0xD00`): стек, IDT, GDT и handler на отдельных paged-страницах, EOI — dword-запись в Local APIC через страницу, отображённую на `0xFEE00000`, возврат — `IRETQ` на paged коде. Все ожидания выведены из Intel SDM (Vol. 3A 6.14.2 кадр 64-bit режима: выравнивание RSP по 16, пять qword SS/RSP/RFLAGS/CS/RIP, сброс IF интерруптным gate; Vol. 3A 4.8 A/D; Vol. 3A 13.8–13.9 IRR/ISR/EOI/PPR) и из принятого S4-33c (supervisor-запись в RO при WP=1: #PF с кодом 3, A выставляется, D нет), а не из вывода проверяемого кода. `crates/od-machine/tests/stage4_paged_irq_probe.rs` (9 тестов, образ собран в тесте независимо от загрузчика): handoff (RIP `0x401000`, RFLAGS `0x202`, RBX `0x6020B0`, RSP `0x700FF8`, IDTR limit `0x41F`); успех — 5 шагов, 4 инструкции, RIP/RSP/RFLAGS/IRR/ISR после каждого шага (доставка: RIP `0x402000`, RSP `0x700FC8`, RFLAGS `0x002`, ISR=1; EOI: ISR=0, IRR=0; IRETQ: RIP `0x401003`, RSP `0x700FF8`, RFLAGS `0x202`; итог RIP `0x401006`), кадр `[0x401003, 0x08, 0x202, 0x700FF8, 0x10]` в памяти и в committed writes, PTE A/D после каждого шага (IDT/GDT/main/handler — A, стек и страница APIC — A и D); injected regressions: `IdtGateNotPresent` (`OutsideProfile(InvalidGate)`, CPU не меняется, IRR=1, ISR=0, стек не тронут), `StackReadOnly` (`StackWrite{OldSs}` с архитектурным #PF, код 3, линейный `0x700FE8`, CR2 не меняется, PTE стека `0xA021`), `HandlerWithoutEoi` (ISR=1, повторный запрос не eligible, `SecondDeliveryBlocked`); попарная различимость четырёх прогонов по (stop, steps, retired, IRR, ISR, RSP, RIP); бюджет; валидация образа (размер, PTE по GPA, страницы кода/IDT/GDT/стека); граничные случаи профиля `89 03` (retire и неизменные регистры/флаги, #GP(0) при не-каноническом RBX, dword через границу страницы, чужие байты кода, EFER/CR0/CR4 вне профиля, #PF при незамапленном адресе). `od-isa` `interrupt::tests` (28, из них 2 новых: paged-фронт пишет тот же кадр как `ImplicitStack`, отказ вне профиля до обращения к памяти; flat-фронт по-прежнему отвергает paged-состояние). `tools/build/test_build_stage4_paged_irq_probe.py` (3 теста): воспроизводимость и manifest (mappings, IDT-вход, ожидаемые PTE/A/D), валидатор отвергает потерю EOI, gate с P=0, read-only PTE стека, сдвиг PTE APIC. `tools/runner/tests/stage4_paged_irq_build_cli.rs` (1 тест): реальная сборка clang/lld -> runner, бюджеты 0..5, три инъекции (код 5), неверные входы. Регрессии: `stage4_pf_repair_probe`, `stage4_cross_page_probe`, `stage4_huge_pages_probe`, `stage4_pit_calibrate_probe`, `paged_mov_step`, `diagnostic_vcpu` (lib), `stage4_uart_irq_probe`. Модель: отказы доставки терминальны (аппаратный исход — последовательный #PF/#NP, вложенная доставка — S4-33); тип памяти страницы APIC не моделируется; запись A-бита дескриптора не выполняется. Не заявлено: вложенные исключения, #DF, CPL3, IST, paged STI/HLT, `run_apic_quantum` на paged, event pump (S4-27i), JIT, несколько векторов, 2 MiB, TLB, Linux. Отчёт: [S4-27h](../reports/STAGE_4_S4-27H_2026-11-09.md).

## S4-27i1 Flat event pump (граница инструкции, STI/HLT/wake, IRQ от caller)

65. S4-27i1 проверяет `InterruptPump` на плоском Long64/CPL0 профиле `Stage4InterruptPumpProbeV1` (вектор `0x41` и `0x51`, образ `0x4000` байт). `crates/od-machine/tests/interrupt_pump_flat.rs` (12 тестов, образы собраны по байтам независимо от builder): запрос до `STI; HLT` принимается после HLT (RIP в кадре — после HLT, RSP `0x6FC8`, RFLAGS кадра `0x202`, в handler `0x2`, IRR/ISR по шагам); запрос при IF=1 перед HLT принимается на границе (RIP в кадре — HLT); `CLI; HLT` даёт `IdleHalt`, вектор остаётся в IRR; self-IPI B из handler A принимается после EOI и IRETQ в правильном порядке (трасса, `eligible() == None` до EOI); без EOI второй вектор не принимается, повторный запрос того же вектора не принимается; инъекции `SkipShadowCheck` (`Rejected(ApicQuantumProfile)`), `HltAsOrdinary` (terminal, не wait); частичный REP откладывает приём до конца инструкции (RCX, граница); STOP на границе и в wait, бюджет 0, отказы загрузчика. `tools/build/test_build_stage4_interrupt_pump_probe.py` (7 тестов): воспроизводимость, manifest с SDM-ожиданиями, все сценарии, вариант `--omit-eoi`, валидатор отвергает подмену кода, лишний gate и постороннюю ненулевую запись, несовпадение варианта. `tools/runner/tests/stage4_interrupt_pump_build_cli.rs` (4 теста): реальная сборка clang/lld -> runner, сравнение с manifest для четырёх сценариев и nested, `--omit-eoi`, обе инъекции (код 5), бюджет и неверные входы. Регрессии: `diagnostic_vcpu_api`, `stage4_uart_irq_probe`, `stage4_paged_irq_probe`, `stage4_pf_repair_probe`, `diagnostic_vcpu` (lib). Отклонения: частичный REP откладывает прерывание до конца инструкции; первая инструкция handler — внутри `run_apic_quantum`. Не заявлено: часы, таймер, очередь, paged, JIT, `run_boot`, Linux, миграция UART-probe (S4-27i5). Отчёт: [S4-27i1](../reports/STAGE_4_S4-27I1_2026-11-09.md).

## S4-27i2 Owner-driven таймер в pump (dispatch, idle advance, gate S4-27c по clock)

66. S4-27i2 проверяет `InterruptPump` с общим clock сессии и periodic-таймером Local APIC на плоском Long64/CPL0 профиле `Stage4InterruptTimerProbeV1` (вектор `0x61`, образ `0x4000` байт, счётчик dword по `0x5000`). `crates/od-machine/tests/interrupt_timer_pump.rs` (7 тестов, образы собраны по байтам независимо от builder): periodic-таймер (Divide Configuration `0x3` = делитель 16, Initial Count 625, 100 МГц: период P = 100000 нс по SDM Vol. 3A 10.5.4) даёт N = 5 пробуждений `STI; loop: HLT; JMP`, счётчик 5, время N·P = 500000 нс, время на каждом входе k·P, каждый вход `Entry{HaltWake}` с RIP handler, кадр (RIP после HLT, RFLAGS `0x202`), IRR/ISR пусты после EOI, `next_timer_deadline()` равен `Some(100000)` до первого срабатывания и `None` после отмены гостем; инъекция `NoTimerDispatch` даёт `(IdleHalt, wakeups 0, counter 0, time 0)` при взведённом таймере и отличается от принятого `(IdleHalt, 5, 5, 500000)`; idle без срока (таймер не взведён, LVT замаскирован) — `IdleHalt` без продвижения времени, `next_timer_deadline() == None`; `CLI; HLT` при взведённом таймере — `IdleHalt` без продвижения времени (уточнение: IF=0); gate: STI-квант принимает сессию с clock (`sti_quantum_accepts_a_session_clock`), RDTSC первой инструкцией в STI shadow отвергается (`Rejected(StiQuantumProfile)`, состояние не меняется), RDTSC вне shadow исполняется обычным путём. Переписан тест принятого S4-27c `sti_apic_rejects_invalid_admission_without_mutation` (случай 2: «S4-27i2: ослаблен clock gate»): отказ по clock заменён отказом RDTSC на сессии с clock; тест не удалён. `tools/build/test_build_stage4_interrupt_timer_probe.py` (9 тестов): воспроизводимость, таблица делителей SDM, ожидания по формуле (период, N·P, времена пробуждений, кадр, трасса), вариант `--wakeups`, сценарии `periodic` и `unarmed`, границы `--wakeups`, валидатор отвергает подмену кода, лишний gate и постороннюю ненулевую запись, несовпадение варианта. `tools/runner/tests/stage4_interrupt_timer_build_cli.rs` (3 теста): реальная сборка clang/lld -> runner, сравнение с manifest (счётчик, время, времена пробуждений, трасса, кадр), `--wakeups 3`, `unarmed`, `--inject-no-dispatch`, бюджет и неверные входы. Регрессии: `interrupt_pump_flat`, `diagnostic_vcpu_api`, `stage4_uart_irq_probe`, `stage4_paged_irq_probe`, `diagnostic_vcpu` (lib). Отклонения: gate S4-27c ослаблен по clock (запрет RDTSC выражен проверкой байтов по RIP); при IF=0 в Waiting время не продвигается; время по инструкциям 0 нс. Не заявлено: очередь (i3), paged (i4), `run_boot` и плата, время по инструкциям (S4-37a), TSC-deadline, Linux. Отчёт: [S4-27i2](../reports/STAGE_4_S4-27I2_2026-11-09.md).

## S4-27i3 Очередь IRQ-событий в pump и арбитраж простоя (ISSUE-070)

67. S4-27i3 проверяет `InterruptPump` с очередью IRQ-событий на плоском Long64/CPL0 профиле `Stage4InterruptQueueProbeV1` (вектор `0x62`, образ `0x4000` байт, счётчик dword по `0x5000`). `crates/od-machine/tests/interrupt_queue_pump.rs` (8 тестов, образы собраны по байтам независимо от builder): due-событие (срок 0) доставляется сразу, future-событие (250000 нс) ждёт срока и будит CPU в момент срока (входы на 0 и 250000 нс, кадр RIP после HLT, RSP `0x6FC8`, RFLAGS `0x202`); due-событие при IF=1 перед HLT (`STI; NOP; HLT`) принимается на границе, RIP кадра — HLT; pause/resume (бюджет 0 и 1 шаг) сохраняет future-событие и доставляет его ровно один раз; после `reset_irq_queue` старый токен отвергается (`StaleGeneration`) для `schedule_irq` и `cancel_irq`, старые события не доставляются, время не движется, тот же ключ в новой generation доставляется один раз; два due-события с одним вектором дают один `Irr`, один `Coalesced`, один вход, счётчик 1; инъекция `PopBeforeRequest` (APIC отключён caller, `request_fixed_edge` отказывает): принятый запуск сохраняет событие (в очереди 2) и даёт `(IdleHalt, 2, 2, 250000)`, инъекция теряет E1 (в очереди 1) и даёт `(IdleHalt, 1, 1, 250000)`; ISSUE-070 (вектор таймера в ISR без EOI, образ таймера S4-27i2 с handler без EOI) — `IdleHalt` при бюджетах 100 и 10000, `(IdleHalt, 1, 1, 2P)`, `(IRR, ISR) = (true, true)`, время не уходит на budget·P (мутация: без проверки IRR тест даёт `Budget`); срок очереди (P/2) меньше первого срока таймера (P = 100000 нс): входы на P/2, P, 2P, 3P, 4P. `tools/build/test_build_stage4_interrupt_queue_probe.py` (4 теста): воспроизводимость, manifest с ожиданиями по правилам очереди и SDM, валидатор отвергает подмену кода, лишний gate и постороннюю ненулевую запись. `tools/runner/tests/stage4_interrupt_queue_build_cli.rs` (3 теста): реальная сборка clang/lld -> runner (три фазы), сравнение с manifest, `--inject-pop-before-request`, бюджет и неверные входы. Регрессии: `interrupt_timer_pump`, `interrupt_pump_flat`, `diagnostic_vcpu_api`, `stage4_uart_irq_probe`, `stage4_paged_irq_probe`, `diagnostic_vcpu` (lib). Отклонения: `Rejected(QueueRequest)` — возобновляемый отказ; сброс очереди не связан со сбросом APIC и CPU; время по инструкциям 0 нс. Не заявлено: реестр устройств, асинхронные producer, paged (i4), `run_boot` и плата, Linux. Отчёт: [S4-27i3](../reports/STAGE_4_S4-27I3_2026-11-09.md).

## S4-27i4a Paged STI/HLT-шаги и paged wake из HaltWait

68. S4-27i4a проверяет точные paged-шаги `STI` (`FB`) и `HLT` (`F4`) и вход APIC-вектора `0x41` на paged Long64/CPL0 профиле `Stage4PagedStiHltProbeV1` (образ S4-27h, main `STI; HLT; HLT`). `crates/od-machine/tests/paged_sti_hlt_wake.rs` (9 тестов, образ собран по байтам независимо от builder; ожидания выведены из Intel SDM Vol. 2B STI, Vol. 2A HLT, Vol. 3A 6.14.2/6.14.3, 13.8.4, 4.8): wake из HLT при IF=0 на входе (STI ставит IF и shadow, HLT в shadow завершается, гасит shadow и останавливает CPU; холостой poll ничего не меняет; запрос будит CPU, кадр: RIP `0x401002` (после HLT), CS `0x08`, RFLAGS `0x202`, RSP `0x700FF8`, SS `0x10`, новый RSP `0x700FC8`, живой RFLAGS `0x002`, IRR 0 / ISR 1; EOI очищает ISR, IRETQ возвращает в `0x401002`, второй HLT); вход на границе при IF=1 (STI без shadow, кадр RIP `0x401001` = адрес HLT, возврат в HLT); A/D по шагам (`0x6023`, затем IDT `0x8023`, GDT `0x9023`, стек `0xA063`, затем handler `0x7023`, APIC `0xFEE00063`); инъекции «IDT P=0» (`OutsideProfile(InvalidGate)` до коммита, CPU остаётся Halted, IRR сохранён, ISR пуст, A только на IDT) и «стек RO» (`DeliveryAborted{StackWrite{OldSs}}`, #PF P|W `0x700FE8`, CR2 не меняется, стек `0xA021`); различимость исходов по (stop, steps, IRR/ISR, RSP, RIP, A/D); бюджет 0..7; точные шаги (чужой байт, STI в shadow, HLT в shadow при IF=0, halted CPU, CR0 вне BASE, EFER != `0xD00`); отказ загрузчика на чужом образе. CLI: `tools/runner/tests/stage4_paged_sti_hlt_build_cli.rs` (1 тест: сборка дважды, бюджеты 0..7, обе инъекции, валидация аргументов и образа), `python3 -m unittest tools/build/test_build_stage4_paged_sti_hlt_probe.py` (5 тестов, ожидания по SDM). Регрессии: `stage4_paged_irq_probe` 9, `interrupt_queue_pump` 8, `interrupt_timer_pump` 7, `interrupt_pump_flat` 12, `stage4_uart_irq_probe` 10, `diagnostic_vcpu_api` 8, `--lib diagnostic_vcpu` 46. Отчёт: [S4-27i4a](../reports/STAGE_4_S4-27I4A_2026-11-09.md).
## S4-34a Метод: реальное CPL0 исполнение через KVM на Mac mini

69. S4-34a фиксирует метод независимого исполнения на реальном железе для S4-34/S4-34b; это не приёмка S4-34. Хост-раннер `tools/kvm-runner/kvm_runner.c` (C11, один файл, `gcc -O2 -Wall -Wextra -Werror -std=c11`) на mini (Linux, `/dev/kvm`, VT-x) создаёт VM (`KVM_CREATE_VM`), мапит 2 MiB анонимной RAM в GPA 0, кладёт raw-образ по GPA `0x1000`, строит собственные identity page tables гостя (PML4 `0x2000`, PDPT `0x3000`, PD `0x4000`, один 2 MiB лист) и GDT (`0x5000`: null, code64 `0x08`, data `0x10`), задаёт CPUID хоста (`KVM_GET_SUPPORTED_CPUID`; без него KVM отвергает `EFER.LME`), `CR0 = 0x80000033`, `CR3 = 0x2000`, `CR4 = 0x20`, `EFER = 0x500`, RIP `0x1000`, RSP `0x8000`, RFLAGS `2`, и читает состояние обратно через `KVM_GET_SREGS/GET_REGS` как entry state. Цикл `KVM_RUN` собирает OUT на порт `0x3f8` (порт только для записи; IN возвращает все единицы), останавливается на `KVM_EXIT_HLT` (успех), `SHUTDOWN`/`FAIL_ENTRY`/`INTERNAL_ERROR` (ошибка) или по бюджету (1000 запусков либо 2000 мс wall; периодический `SIGALRM` выводит `KVM_RUN` из зависшего гостя). Вывод — одна JSON-строка. Исполнение идёт только на VT-x гостя; наш MMU/CPU не участвует, irqchip не создаётся.

Образ `tests/fixtures/guest/stage4/kvm_method/` (`entry.S`, `layout.ld`, 16 байт): `mov $0x3f8,%dx`, `out` байтов `O`,`K`,`\n`, `hlt`; сборка `clang --target=x86_64-unknown-none-elf`, `ld.lld`, `objcopy -O binary` на Mac. Оркестратор `tools/build/build_stage4_kvm_method.py` собирает образы, считает SHA-256, копирует их и `kvm_runner.c` по scp в `/home/senya/od-kvm/`, компилирует раннер gcc на mini, запускает, сверяет с локальным sha256 и пишет evidence `docs/reports/data/stage4/s4-34a-kvm-method.json`. Принято, если `exit == "hlt"`, `uart_text == "OK\n"`, `entry.rip == 0x1000`, `rsp == 0x8000`, `cr0 == 0x80000033`, `cr3 == 0x2000`, `cr4 == 0x20`, `efer == 0x500`, `cs_selector == 0x8`, `cs_l == 1`, `cs_db == 0`, `cs_dpl == 0`, `ss_selector == 0x10`, `kvm_api == 12`, sha256 образа на хосте равен локальному, а exit'ы строго `OUT 0x3f8` size 1 данные `0x4f`, `0x4b`, `0x0a`, затем `hlt` (без лишних и `exits_dropped == 0`). Верхний статус evidence — `method_status: "accepted"` и `s4_34: "not_accepted"`; EINTR от watchdog считается отдельно (`intr_count`), `run_count` — возвраты с настоящим exit. Инъекции (отдельные образы, по одному на прогон): `no_hlt` (`jmp .` вместо `HLT`) даёт `exit == "budget"`, `wrong_str` (`NO\n`) даёт другой `uart_text`; обе отклоняются и различимы друг от друга и от основного прогона. Тесты без железа: `python3 tools/build/test_build_stage4_kvm_method.py` (разбор JSON, каждый критерий, инъекции, оркестрация на поддельном ssh/scp). Реальный прогон: `python3 tools/build/build_stage4_kvm_method.py` (нужен ssh по ключу на mini).

Граница S4-34a: один образ, без прерываний, без нашего MMU-кейса, без guest OS и reboot, без изменения загрузки; HLT доходит до userspace без in-kernel irqchip. Hardware identity берётся из вывода раннера на хосте. Последующие архитектурные fixtures S4-34cde описаны ниже; отчёт о базовом методе: [S4-34a](../reports/STAGE_4_S4-34A_2026-11-09.md).

## S4-34cde Независимые system fixtures через KVM

70. Fixtures `tests/fixtures/guest/stage4/kvm_system/` используют общий little-endian result block по GPA `0x18000` (максимум 512 bytes); формат и карта 14 cases документированы в локальном `README.md`. Локальный builder собирает freestanding images и по SSH отправляет их вместе с runner в `/home/senya/od-kvm/`. Каждый запуск — новая KVM VM; builder проверяет image/source/runner hashes вокруг каждого invocation, валидирует полный result header и case payload, entry/final CPU state, exit trace, CPUID и host identity, а затем сравнивает 3 повтора. Raw JSON и result-block bytes сохраняются как evidence и при rejection.

14 cases: IDs 101–108 проверяют 4 KiB reads/writes, page faults, CR0.WP, NX, CR3 switching и INVLPG remap; ID 201 — CR0/CR3/CR4; IDs 0x21–0x22 — GDT/TSS/IDT и same-CPL interrupt frame/IRETQ; IDs 0x23–0x24 — CPL3 entry/return и privileged #GP recovery; ID 0x31 — vector 0x41 через userspace `KVM_INTERRUPT` после HLT. Последний случай проверяет только KVM-injected CPU delivery в этой конфигурации; он не моделирует physical APIC/IOAPIC/PIT/timer topology.

На Mini 2026-11-14 все 42 invocation (3 на case) приняты; result blocks и normalized CPUID identity стабильны. Host: Intel Core i5-3210M, microcode `0x21`, KVM API 12, VMX enabled. Образы 281–870 bytes. Полный evidence и per-attempt hashes: [S4-34cde JSON](../reports/data/stage4/s4-34cde-kvm-system.json); методический отчёт: [S4-34cde report](../reports/STAGE_4_S4-34CDE_2026-11-14.md). Это VT-x guest execution через KVM, не bare-metal и не исполнение нашего CPU/MMU. Guest OS и host reboot не запускались. Parent S4-34 не принят: prerequisites S4-00 и S4-01 остаются открытыми.

## S4-27i5 UART-probe на pump, общий загрузчик, закрытие оговорок S4-27

70. S4-27i5 проверяет, что `Stage4UartIrqProbe` (S4-24e), переведённый на `InterruptPump` с хостом `UartOwner`, ведёт себя как прежде, а три загрузчика flat-probe (S4-27i1/i2/i3) сведены к одному модулю `stage4_interrupt_probe_common.rs`. Регрессия — тесты S4-24e без правки ожиданий: `cargo test -p od-machine --offline --test stage4_uart_irq_probe` (10: порядок `Lidt, Sti, Hlt, IdleAdvance, RxDelivered, UartLine, Irr, IrqEntry, PortIn, PortIn, UartLine, PortOut, Eoi, Iretq`, `rip` входа равен адресу handler, RX до IER, два байта с EOI между входами, IER=0, замаскированный INTIN4, второй IRQ без EOI не доставляется при ISR, инъекции «без EOI» и «без чтения RBR», бюджет/STOP/раздельные запуски с равными трассой, состоянием, quanta и retired, HLT при IF=0 не просыпается и оставляет IRR=1, отказ загрузчика). Для эквивалентности временный тест (удалён, в репозиторий не входит) печатал для семи сценариев выход, quanta, retired, `clock_ns`, RIP/RFLAGS/IRR/ISR и всю трассу (seq, clock_ns, rip, kind), запускался на коде до и после; выводы идентичны (нормальный: `IdleHalt`, quanta 42, retired 40, clock 1000; два байта: 55 и 51, clock 2000). Регрессии pump по одному: `interrupt_pump_flat` 12, `interrupt_timer_pump` 7, `interrupt_queue_pump` 8, `paged_sti_hlt_wake` 9, `stage4_paged_irq_probe` 9, `diagnostic_vcpu_api` 8, `--lib diagnostic_vcpu` 46. Runner: `cargo test -p od-runner --offline --test` `stage4_uart_irq_cli` 6, `stage4_interrupt_pump_build_cli` 4, `stage4_interrupt_timer_build_cli` 3, `stage4_interrupt_queue_build_cli` 3. Builder-тесты (`python3 tools/build/test_build_stage4_{interrupt_pump,interrupt_timer,interrupt_queue,uart_irq}_probe.py`): 7, 9, 4 и 5 OK. Различимость: инъекции S4-24e (`--omit-eoi`, `--omit-rbr-read`) по-прежнему ломают предикат приёмки; инъекции pump (`SkipShadowCheck`, `HltAsOrdinary`, `NoTimerDispatch`, `PopBeforeRequest`) проверяются существующими тестами без изменений. Граница: нет новых тестов ISA и нового guest fact; расширение pump (`PumpHost`, `with_entry_only_delivery`) покрыто только через UART-probe; текст `Rejected`/`IntegrationError` не сравнивался; перевод не меняет S4-24e в `[x]`. Отчёт: [S4-27i5](../reports/STAGE_4_S4-27I5_2026-11-09.md).

## S4-27i4b Pump поверх paged-бэкенда

71. S4-27i4b вводит трейт `PumpBackend` и проверяет, что `InterruptPump` работает через один интерфейс поверх flat (`FlatBackend`, S4-27i1–i3, i5) и paged (`PagedBackend`, S4-27h/S4-27i4a) профиля. Образ `Stage4InterruptPumpPagedProbeV1` — раскладка S4-27h с main `STI; HLT; HLT; HLT` (вектор `0x41`, handler `89 03 48 CF`). Тесты: `cargo test -p od-machine --offline --test interrupt_pump_paged` (14: due и future на paged — два пробуждения на 0 нс и 250000 нс с кадром RIP после HLT и итоговыми A/D `0x6023, 0x7023, 0x8023, 0x9023, 0xFEE00063, 0xA063`; future остаётся в очереди после первого пробуждения; вход на границе перед HLT при IF=1 с RIP кадра = адрес HLT; pause/resume сохраняет future; reset отвергает старую generation; два due с одним вектором — один IRR-фронт и один вход; отказ request при отключённом caller APIC оставляет событие, принятое `(IdleHalt, 2, 2, 250000)` против инъекции `PopBeforeRequest` `(IdleHalt, 1, 1, 250000)`; равенство flat и paged по полям (имена и источники событий трассы, часы, источник и время входа, RIP кадра относительно HLT, CS/RFLAGS/SS, выравнивание нового RSP, IRR/ISR, число возвратов handler и EOI, схлопывание, длина очереди) для четырёх сценариев; IDT P=0 даёт `Rejected(HaltWake(InvalidGate))` с сохранённым IRR; код после последнего HLT — terminal `Unsupported`; STOP финален). Ожидания взяты из правил очереди S4-27i3 и Intel SDM (Vol. 3A 6.14.2 кадр и выравнивание, 4.8 A/D, 10.8.3.1 EOI), не из вывода интерпретатора. Регрессии по одному, без правки ожиданий: `interrupt_pump_flat` 12, `interrupt_timer_pump` 7, `interrupt_queue_pump` 8, `paged_sti_hlt_wake` 9, `stage4_paged_irq_probe` 9, `stage4_uart_irq_probe` 10, `diagnostic_vcpu_api` 8, `--lib diagnostic_vcpu` 46; runner `stage4_interrupt_queue_build_cli` 3, `stage4_uart_irq_cli` 6, `stage4_paged_sti_hlt_build_cli` 1. Runner: `cargo test -p od-runner --offline --test stage4_interrupt_pump_paged_cli` (4: очередь с фазой отказа request, инъекция, `--request` в том числе после idle, бюджет и ошибки ввода; образ собирается в тесте независимо от загрузчика). Граница: счётчик flat (RAM) на paged заменён числом возвратов handler; сравнение с flat идёт в `with_entry_only_delivery`; вектор paged `0x41`, не `0x62`; Python-builder образа не создан; нет вложенных событий (S4-33), `run_boot` (S4-37a), paged-таймера (владелец — S4-37a) и JIT; S4-27 уже закрыт в плане, S4-27i принят по подсрезам i1–i5. Отчёт: [S4-27i4b](../reports/STAGE_4_S4-27I4B_2026-11-09.md).

72. S4-29f подключает PIT канал 0 к INTIN2: мост `PitIrq0Owner` (владелец-хук `InterruptPump`) держит `EventQueue` с поколениями, считает фронты OUT0 по формуле `T(t) = floor(t · 1 193 182 / 1e9)` (режим 2 — фронты `k·N`, режим 0 — один на `N`, срок `ceil(E · 1e9 / 1 193 182)` нс), каждый due-фронт предъявляет IOAPIC импульсом `set_intin2`; reprogram, shutdown (`0x30`) и сброс PIT начинают новое поколение и снимают события; PIC IR0 не получает доставки. Образ `Stage4PitIrq0ProbeV1` (вектор `0x60`, счёт 1790 заменяется счётом 1193, три входа). Тесты: `cargo test -p od-machine --offline --test pit_irq0_pump` (12: режим 2 — три входа в 999 848/1 999 695/2 999 543 нс, счётчик 3, EOI на каждый, IRR/ISR чисты, статистика моста 3/5/5/2; режим 0 — один вход; reprogram — токен старого поколения устарел, фронт 1 500 191 нс не доставлен; shutdown `0x30` и сброс PIT снимают событие; PIC — образ мастера и чтение IRR = 0, ни одного события вектора `0x30`; инъекции `MaskedEntry2` `(budget, 0, 0, 156 976 053)`, `NoEoi` `(budget, 1, 1, 143 978 036)`, `NoGeneration` `(idle_halt, 4, 4, 2 999 543)`; отказ Local APIC оставляет событие в очереди; загрузчик проверяет образ и места правки), `cargo test -p od-machine --offline --lib stage4_pit_irq0` (4: формулы следующего фронта, в том числе отложенный счёт), `python3 -m unittest tools/build/test_build_stage4_pit_irq0_probe.py` (6; реальная сборка clang/lld, воспроизводимость, ожидаемые значения из формулы PIT), `cargo test -p od-runner --offline --test stage4_pit_irq0_cli` (4; сборка → CLI → сравнение с manifest builder, режим 0, три инъекции при `--budget 200`, fail-closed). Evidence: [s4-29f-pit-irq0.json](../reports/data/stage4/s4-29f-pit-irq0.json). Контракт — раздел «PIT канал 0 → INTIN2 (GSI 2) (S4-29f)» в `MACHINE_CONTRACT.md`.

## S4-44 — воспроизводимый локальный набор этапа 4

Подсрезы S4-44a (набор) и S4-44b (набор доведён до зелёного, `--no-fail-fast`, сводка по целям). S4-44 в целом открыт: Linux boot, Mac mini и сборка guest/firmware artifacts здесь не выполняются (см. «Что не запускается»).

**Как запустить** (из корня checkout, один раз; оркестрация только вызывает существующие команды и не содержит CPU-семантики):

```text
bash tools/stage4/run_local_set.sh
```

Переменные: `STAGE4_STEP_TIMEOUT` (секунды на шаг, по умолчанию 1200), `STAGE4_LOG_DIR` (по умолчанию `work/stage4/s4-44b/`, игнорируется Git), `STAGE4_SUMMARY` (по умолчанию `docs/reports/data/stage4/s4-44b-local-set.json`). Код возврата: 0 — все шаги `passed`/`known_divergence`; 1 — есть `failed`/`timeout` (набор при этом доходит до конца, а сводка пишется всегда); 2 — ошибка запуска/сводки. Шаг не пропускается молча: он либо выполнен, либо записан в `not_run`.

**Что входит** (шаги по порядку; `--locked --offline` кроме fmt, все `cargo test` — с `--no-fail-fast`: упавшая цель не скрывает остальные цели шага):

| id | команда |
| --- | --- |
| `fmt` | `cargo fmt --all -- --check` |
| `check-workspace` | `cargo check --workspace --all-targets` |
| `test-od-isa`, `test-od-machine`, `test-od-jit`, `test-od-host`, `test-od-runner`, `test-od-bench` | `cargo test -p <пакет> --no-fail-fast` |
| `test-rest-of-workspace` | `cargo test --workspace` без шести пакетов выше (od-storage, od-tpm, od-testkit, od-x86-runner, od-image-tool, od-power-loss) |

Состав включает kernel system suite (`tests/system/stage4_memory_fault.rs`, `stage4_exception_delivery.rs` как цели `od-host`), local contracts (`od-isa`, `od-machine`, `od-jit`), CLI-тесты runner (в том числе `linux_direct_lifecycle_cli.rs`, lifecycle/STOP) и S4-42/S4-43 (`od-bench`). `cargo fmt --check` допускает только известные расхождения в `crates/od-host/src/storage_abi_v1.rs` (1 блок, 9 изменённых строк) и `tools/image-tool/tests/cli.rs` (1 блок, 5 строк). Статус `known_divergence` ставится, только если отпечаток всего диффа (файлы, число блоков `Diff in`, число и sha256 изменённых строк `+`/`-`, `tools/stage4/fmt_fingerprint.py`) в точности равен списку `KNOWN_FMT_DIFFS` в скрипте; новый блок или любое иное изменение, в том числе внутри известного файла, даёт `failed`. Ограничение: хеш зависит от версии rustfmt (она записана в сводке), при её смене список надо перепроверить и обновить осознанно.

**Что НЕ запускается локально** (в сводке — секция `not_run`, в выводе скрипта — строки `NOT RUN: ...`):

| id | статус | требуется |
| --- | --- | --- |
| `linux-boot-positive-negative` | not_run | vmlinuz, initramfs, ACPI manifest/blob (нет в репозитории) |
| `linux-direct-gate-real-kernel` | not_run | `od-runner linux-direct-gate` с настоящим ядром и теми же артефактами |
| `mac-mini-hardware-cases` | blocked | только bare-metal: стенд Mac mini и его владелец (hardware gate этапа 3 — в своём scope). KVM-прогоны на Mini (S4-34a, S4-34b, S4-34cde) выполнены вне этого набора — см. ниже |
| `guest-firmware-artifacts-build` | not_run | отдельная сборка `tools/build/*.py`, `firmware/uefi` и их `tools/build/test_*.py` (toolchain `x86_64-unknown-none`/uefi; не входит в S4-44a/b) |
| `vmhost-system-smokes` | not_run | собранный VMHost app bundle и desktop-сессия (`tests/system/*.py`, `*.swift`, `*.c`; scope этапа 3) |
| `runner-stress-mode` | not_run | stress mode runner в `tests/system/` (передано из S4-43; владелец S4-44) |
| `reboot-cycles` | partial | `--reboot-cycles` для прошивки реализован в S7-26a (`boot-firmware --fv-app reboot --reboot-cycles N`, `tests/system/firmware_reset_smoke.py`, [FIRMWARE.md](FIRMWARE.md)); для Linux-платы и режима stress не сделан |
| `guest-ram-limit` | not_run | явный лимит guest RAM (в S4-43 проверены только host heap/RSS; владелец S4-44) |
| `executable-cache-limit` | not_run | лимит executable cache (`crates/od-jit/src/dispatch.rs`; S4-42 или S4-44) |

Выполнено вне локального набора: **KVM-прогоны на Mac mini** (S4-34a, S4-34b, S4-34cde; Linux-хост, VT-x guest execution через KVM, не bare-metal, наш CPU/MMU не участвует; evidence `docs/reports/data/stage4/s4-34b-kvm-repeatability.json`, `s4-34cde-kvm-system.json`); набор их не повторяет. Родитель S4-34 не принят.

Строки `runner-stress-mode`, `reboot-cycles`, `guest-ram-limit`, `executable-cache-limit` и секция `executed_outside_local_set` внесены в `s4-44b-local-set.json` документарно (ревью S4-46); список `NOT_RUN` в `tools/stage4/run_local_set.sh` не менялся, поэтому заново сгенерированная сводка их не содержит, пока скрипт не обновлён (код этим срезом не менялся).

**Как читать сводку** (`s4-44b-local-set.json`, схема `od.stage4.s4-44b.local-set.v2`): `environment` — commit, ветка, `git status --porcelain` на старте, sha256 скрипта, `rustc`, `cargo`, macOS, arch; `steps[]` — `id`, `command`, `status` (`passed`/`failed`/`known_divergence`/`timeout`), `returncode`, `duration_seconds`, `log` (путь в `work/`, не в Git) и `log_sha256`; для шагов `cargo test` — `targets[]` (результат каждой цели: `target`, `binary`, `status` `passed`/`failed`/`no_result`, `passed`/`failed`/`ignored`, `failed_tests`) и `targets_total`/`targets_failed`, разобранные из лога cargo; `totals`; `not_run[]`; `overall_local` = `passed` только при нуле `failed`/`timeout`. Логи в Git не лежат: sha256 позволяет сверить ваш лог только при том же окружении, сравнивать надо статусы и счётчики тестов. Ошибка компиляции цели обрывает `cargo test` даже с `--no-fail-fast`: тогда у шага нет результата для не собранных целей, и он `failed`.

**Ожидаемый результат** на чистом checkout: `fmt` — `known_divergence`; остальные шаги — `passed`. Результат прогона S4-44b (2026-11-15T02:08Z, UTC — `generated_utc` сводки; commit `3e8467d`: 8 `passed`, 1 `known_divergence`, 0 `failed`) и разбор падений S4-44a — в `docs/reports/STAGE_4_REPORT.md`, разделы «S4-44 — результат локального прогона» и «S4-44b — результат».

**Известные ограничения набора.**

1. Набор не запускает ничего из таблицы «Что НЕ запускается локально»: зелёный `overall_local` означает только «локальный набор прошёл», а не «этап 4 принят».
2. Все 9 тестов `native_register_v1_corpus` (`od-host`, включая `cached_*`, `retained_hit_failure_reducer_and_selfcheck`, `saved_case_round_trip_and_replay`, `reduce_saved_native_register_v1_case`) не зависят от порядка тестов и от содержимого `work/`: если нужных файлов (`native-register-v1-{observations,cache-trace,saved-case}.json`) нет в `work/stage3-native-register-v1/manual/` (или в `OD_JIT_NATIVE_REGISTER_V1_CORPUS_DIR`), фикстура детерминированно генерируется (около 1 с) и сохраняется туда. Существующий файл читается и валидируется; явные пути `OD_JIT_NATIVE_REGISTER_V1_REPLAY_CASE`/`..._REDUCE_CASE` используются как заданы. Проверено на пустом `OD_JIT_NATIVE_REGISTER_V1_CORPUS_DIR`: каждый тест отдельно и все вместе. Оговорка: при заданном `OD_JIT_NATIVE_REGISTER_V1_CORPUS_DIR` повторный запуск `reduce_saved_native_register_v1_case` падает (`refusing to overwrite` в каталоге reducer, так задумано); без переменной используется временный каталог.
3. `stage4_probe_cli::uart_echo_profile_checks_rx_expectation_budgets_and_stop`: чтение RBR пустого приёмника UART с S4-38L9z возвращает последний принятый байт (0 после сброса), а не ошибку порта; тест обновлён (`--expect-byte 1` без `--rx-byte` — `completion_mismatch`, код 5; `--expect-byte 0` — `guest_completed`). Связку `PortIo` → код 6 на уровне CLI проверить нельзя: загрузчик пробы принимает только фиксированный код (в echo-профиле `in/out/hlt` на COM1), а произвольный гостевой код отвергается как `loader_error` (код 4). Ближайшая проверка — unit-тест `stage4_probe::tests::exit_categories_remain_distinct` через `exit_code()`.

## Воспроизведение Linux direct boot (S4-39j)

Раздел описывает, как повторить зачётный результат S4-39j и что без артефактов повторить нельзя. Результат узкий: Linux userspace на пути интерпретатора под CPUID-профилем `stage4a` (`--user-mode`, без APIC и SSE/SSE2, 8259 PIC), сценарий `/init` с фиксированным nonce `s4-38l4a`; JIT не использовался. Это не воспроизведение «стабильного Linux» и не приёмка этапа 4 (S4-44 открыт, Linux boot и `linux-direct-gate` на настоящем ядре в локальный набор не входят — строки `linux-boot-positive-negative` и `linux-direct-gate-real-kernel` выше).

**Требуемые артефакты.** Большие артефакты в репозитории не хранятся (каталог `work/` игнорируется Git).

| артефакт | идентичность | в Git | как получить |
| --- | --- | --- | --- |
| `vmlinuz-7.0.0-38-generic` (Ubuntu 7.0.0-38.38) | 17 320 328 байт, sha256 `9f55ef7253055a9cf68f8a04323c93dead2fca617386d842fbde9ca7b178b27e` | нет | `python3 tools/build/stage_linux_artifact.py`: проверяет и кладёт файлы по манифесту S4-00a (`docs/reports/data/stage4/s4-00a-source-audit-2026-11-05.json`) из каталога `work/vms/s2-00-ubuntu-26.04.1` в `work/stage4/linux-7.0.0-38.38/`. Сам входной каталог с пакетами Ubuntu **требует уточнения**: в репозитории его нет, способ получения описан в материалах S2-00/S4-00a, в этом срезе не восстанавливался. Подлинность не подтверждена (проверяется только content hash, S4-35) |
| `initramfs.cpio` (настоящий `/init`) | 4688 байт, sha256 `ee9183a4eded3c16a8c6a7a81c6d5bb79be8bb023f793f7cd61694ea2bd3e588` | нет (исходник — `tests/fixtures/guest/stage4/initramfs/init.S`) | `python3 tools/build/build_stage4_initramfs.py` (по умолчанию `work/stage4/initramfs/initramfs.cpio`; нужен тулчейн для сборки фикстуры). Совпадение пересобранного архива с этим sha256 в S4-46 не проверялось: сверять по `--expected-initramfs-sha256` |
| ACPI blob | 1072 байта, sha256 `b1ba6078a4d9bc7a8d224980713d8242e4a708743ce4f56093b00a07c631ffaf` | да: `tests/fixtures/guest/stage4/acpi_blob/stage4_acpi_blob.bin` | уже в checkout; пересборка и сравнение — `python3 tools/build/build_stage4_acpi_blob.py --compare tests/fixtures/guest/stage4/acpi_blob/stage4_acpi_blob.bin` |
| ACPI manifest hash | `2bd690ae0817705b1b128675f9628dd7212fee74ab97c88da3599a1ae8e398f2` | значение, не файл | передаётся аргументом `--expected-acpi-manifest-hash`; отдельного файла манифеста нет |

**Сборка.** `cargo build --release --locked --offline -p od-runner`, бинарь `target/release/od-runner`.

**Прогон (два независимых холодных процесса).** Аргументы взяты из раздела S4-39j `docs/specs/CPU_CONTRACT.md` и из `inputs`/`stop` сохранённых отчётов; пути входов — относительные, из корня checkout (как в сохранённых отчётах). Для N = 1, 2:

```text
target/release/od-runner linux-direct \
  --vmlinuz work/stage4/linux-7.0.0-38.38/vmlinuz-7.0.0-38-generic \
  --initramfs work/stage4/initramfs/initramfs.cpio \
  --acpi-blob tests/fixtures/guest/stage4/acpi_blob/stage4_acpi_blob.bin \
  --nonce s4-38l4a \
  --expected-vmlinuz-sha256 9f55ef7253055a9cf68f8a04323c93dead2fca617386d842fbde9ca7b178b27e \
  --expected-initramfs-sha256 ee9183a4eded3c16a8c6a7a81c6d5bb79be8bb023f793f7cd61694ea2bd3e588 \
  --expected-acpi-manifest-hash 2bd690ae0817705b1b128675f9628dd7212fee74ab97c88da3599a1ae8e398f2 \
  --ram-mib 128 --out <каталог>/coldN.json \
  --run --budget 3000000000 --set-cpl0 --cpuid-profile stage4a --user-mode

target/release/od-runner linux-direct-gate \
  --report <каталог>/coldN.json --nonce s4-38l4a \
  --expected-vmlinuz-sha256 9f55ef7253055a9cf68f8a04323c93dead2fca617386d842fbde9ca7b178b27e \
  --expected-initramfs-sha256 ee9183a4eded3c16a8c6a7a81c6d5bb79be8bb023f793f7cd61694ea2bd3e588 \
  --expected-acpi-manifest-hash 2bd690ae0817705b1b128675f9628dd7212fee74ab97c88da3599a1ae8e398f2 \
  --out <каталог>/verdictN.json
```

Не передавать `--diagnostic-past-c7` (иначе `acceptance` = `diagnostic_not_counted` и гейт даст `FAIL`) и `--allow-diagnostic-acceptance`. Коды гейта: 0 `PASS`, 5 `FAIL`, 6 `PASS_DIAGNOSTIC_NOT_COUNTED`, 3 ошибка аргументов или отчёта. Точное время зачётных прогонов в документах не зафиксированы (в записях S4-38 прогон с тем же бюджетом на release занимал порядка 10 минут; **требует уточнения**); хост зачётных прогонов в отчёте не записан (разработка велась на macOS/arm64; другие хосты не проверялись).

**Ужесточённый гейт (ISSUE-098, ISSUE-092; ветка `worktree-s4-gate-hardening`).** Помимо 18 прежних проверок гейт проверяет `cpuid_profile` (по умолчанию `X8664V1Stage4A`, другой — `--expected-cpuid-profile <имя>`), `acceptance_consistent` (`counted` несовместим с `diagnostic_past_c7` = true), `exit_kind` = `budget_exhausted`, `no_machine_fault` (поля `machine_stop_reason`, `memory_error`, `unsupported_opcode`, `page_fault`, `cpuid_divergence_leaf` присутствуют и равны `null`), `timer_irq` (`irq0_edges`, `irqs_delivered`, `cpl3_retired` не меньше 1; `irq0_edges` — фронты источника IRQ0, `irqs_delivered` — все внешние IRQ, включая UART IRQ4), `journal_nanosleep` (`nanosleep` вернул 0) и `nonce_fresh`. Для свежести nonce: `--used-nonces <файл>` (по nonce на строку; всё после `#` — комментарий, BOM и CRLF допустимы; запись с пробелом, `,` или `;` — ошибка аргументов, код 3). Гейт файл только читает, ведёт его оператор, и каждый новый прогон должен брать nonce, которого в файле нет. Без опции проверка `nonce_fresh` не падает, но её detail начинается с `NOT CHECKED`, а в вердикте `expected.used_nonces_checked` = `false`: такой `PASS` свежесть nonce не подтверждает (решение «требовать `--used-nonces` для `counted`» не принято). Отчёт не разделяет IRQ по CPL и не считает доставки именно IRQ0, поэтому ни «IRQ0 доставлен», ни «IRQ принят из CPL3» гейтом не доказываются. На сохранённых отчётах ужесточённый гейт даёт `PASS`, 25 проверок, run ID прежний (`9d34785c…92c2`); вердикт — `docs/reports/data/stage4/s4-39j-gate-hardened-verdict.json` (прежний `s4-39j-gate-counted-verdict.json` с 18 проверками не менялся и остаётся историческим). Новые холодные прогоны ядра с новым nonce не выполнялись: нужны vmlinuz и initramfs.

**Ожидаемый результат.** Оба гейта: `verdict` = `PASS`, `counted` = `true`, `failures` пусты, код выхода 0. Сохранённые зачётные прогоны: отчёты `docs/reports/data/stage4/s4-39j-gate-counted-cold1-stage4a-run.json` и `…-cold2-…` побайтно равны (sha256 `d99b1898da27fd283568b2c8bad4270233e75d103e20a19da2380842cf53bd2a`), вердикт `s4-39j-gate-counted-verdict.json`, run ID `9d34785cdd85762428ba69873dd543700d87a50af5391e49d1728e79709b92c2`. Run ID — функция nonce, хешей входов и sha256 байтов отчёта: тот же ID получается только при побайтно том же отчёте (проверка — `shasum -a 256 <отчёт>` против значения выше); другой хост, сборка или путь могут дать иной отчёт и иной ID при том же `PASS`. Критерий воспроизведения — `PASS` на двух холодных прогонах с одинаковой последовательностью журнала syscall (83, 165, 257, 0, 3, 1, 39, 35, 60), строкой `OD_NONCE=s4-38l4a` в COM1 и строкой паники `Attempted to kill init! exitcode=0x00000000`; прогон кончается `budget_exhausted` в цикле паники (штатно; гейт после ужесточения ISSUE-098 требует именно `exit_kind` = `budget_exhausted`).

**Что воспроизводится локально без артефактов.** Только гейт на сохранённых отчётах: `od-runner linux-direct-gate --report docs/reports/data/stage4/s4-39j-gate-counted-cold1-stage4a-run.json --nonce s4-38l4a` с теми же тремя `--expected-*` и `--out` даёт `PASS` и вердикт, побайтно равный `s4-39j-gate-hardened-verdict.json` (25 проверок, run ID `9d34785c…92c2`; прежний `s4-39j-gate-counted-verdict.json` с 18 проверками получен до ужесточения и с текущим гейтом не совпадает); проверено при подготовке S4-46 на release-сборке `od-runner` из этого checkout. Это проверка самосогласованности отчёта, а не повторное исполнение Linux: хеш отчёта входит в run ID, подписи нет.

**Что НЕ воспроизводится без артефактов.** Сам прогон ядра (`linux-direct --run`), положительный и негативные Linux-прогоны, проверка хешей входов против реальных файлов, повторение двух холодных запусков и сравнение их отчётов. Для них нужны vmlinuz и initramfs, которых в репозитории нет, и входной каталог пакетов Ubuntu (см. «требует уточнения»). Не подтверждены повтор на другом хосте, release/debug-различия, JIT, новый nonce на прогон (nonce фиксированный, ISSUE-092), live IRQ из CPL3 на Linux-госте (моделируемый путь ISSUE-090 реализован и покрыт board test), профили кроме `stage4a` (ISSUE-091). Связанные записи реестра: ISSUE-088, ISSUE-090…ISSUE-099 в [KNOWN_ISSUES](../KNOWN_ISSUES.md).

## Тестовая двухконтроллерная плата для parallel run

`cargo test -p od-machine --offline --lib test_only_two_nvme_board_supplies_both_controllers_to_threads` проверяет test-only сборку Linux-profile платы без ROM: `thread_parts` получает два vCPU и два NVMe-контроллера с разными идентификаторами. Тест не запускает I/O, не измеряет производительность и не подтверждает S8-20. Производственный запрет сборки нескольких контроллеров и проверка версии ROM не меняются.

## perf-exp: тесты после ревью коммита `d588b79` (2026-12-04)

Тесты запускаются вместе с `cargo test -p od-machine --offline --lib`; по группам их выбирают фильтрами ниже. Таблица тестов, мутации и непокрытые случаи — в [отчёте](../reports/S7-32-PERF-EXP.md#тесты-после-ревью-коммита-d588b79).

| Группа | Фильтр | Что фиксирует |
|---|---|---|
| Кадр, который одновременно верхняя таблица и лист | `turbo::tests::fast_paths::a_self_mapped`, `turbo::tests::fast_paths::stores_into_a_self` | Запись игнорируемых битов сохраняет трансляции, запись битов, которые читает обход (P, R/W, U/S, адрес, XD, D листа), сбрасывает их; новая трансляция действует сразу, в роли листа и в роли верхней таблицы |
| Связи внутри одиночек | `turbo::tests::fast_paths::links_inside_singles` | Бюджеты по 1, затем больше; переписанный `JMP` не исполняется по старой связи; `retired` точен |
| Кеш устройств и CPL | `turbo::tests::fast_paths::the_device_cache_of_cpl0`, `turbo::tests::fast_paths::a_write_after_cached_reads_of` | Заполнение на CPL0 не обслуживает CPL3 без U/S; запись в страницу только для чтения после кешированных чтений даёт #PF; число обращений к устройству |
| Сдвиг по CL перед выходом | `turbo::tests::fast_paths::shifts_by_cl_before` | Флаги равны общему шагу при #PF, обращении к устройству и границе блока сразу после сдвига, при каждом бюджете |
| NVMe: контракт backend и MDTS | `nvme::tests::a_read_after_a_longer`, `nvme::tests::a_smaller_mdts`, `nvme::tests::config_is_validated` | Повторно используемый буфер не отдаёт гостю чужих байтов ни для одного backend `od-machine`; тестовый `NvmeConfig::mdts` ограничивает Read, Write и Get Log Page |

Backend RAW-образа в `od-host` проверяет `cargo test -p od-host --offline --lib -- persistent_nvme::tests::raw_image_reads` (только macOS). Кейсы прошивки с передачей 257 секторов и MDTS 1, 2, 4 — в [FIRMWARE.md](FIRMWARE.md).
