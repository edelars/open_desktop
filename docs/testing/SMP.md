# Методика проверок SMP и модели памяти

Статус: **S6-05, S6-08 и полный физический прогон S6-09 приняты после независимого ревью**. Реализация SMP в VM и результаты VM-прогонов отсутствуют. Этот документ задаёт входные данные, оракулы, бюджеты и правила фиксации результата; native runner не доказывает SMP в VM.

## 1. Источники и границы утверждений

- Для инструкций и архитектурных правил используем [Intel 64 and IA-32 Architectures Software Developer’s Manual](https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html), редакция v093, Volume 3A, §8.2 «Memory Ordering» (страница Intel обновлена 2026-10-09; содержимое сборок документа одинаково). При добавлении теста фиксируем конкретный пример/параграф и байты инструкции; ссылка на весь раздел не заменяет точную ссылку.
- Операционная модель x86-TSO и множества поведения берутся из Sewell et al., «x86-TSO: A Rigorous and Usable Programmer’s Model for x86 Multiprocessors», CACM 2010: §1 (SB), §3 (операционная и аксиоматическая модели), §3.2 (примеры SDM), §3.3 (эмпирическая проверка). [Статья и материалы авторов](https://www.cl.cam.ac.uk/~pes20/weakmemory/index3.html), [PDF](https://www.cl.cam.ac.uk/~pes20/weakmemory/cacm.pdf).
- x86-TSO — выбранный проектом программистский оракул для write-back обычной RAM, а не заявление о полной формализации всех устройств, MMIO, DMA, non-temporal/WC accesses или всех вариантов split lock. Эти границы задаёт [план этапа 6](../plans/STAGE_6.md); будущие контракты `MEMORY_MODEL.md` и SMP уточнят их.
- Прогон на физическом x86 проверяет конкретную реализацию теста и способен обнаружить запрещённый исход. Ненаблюдение исхода за конечное число повторов **не доказывает**, что исход невозможен. Статья x86-TSO отдельно предупреждает об этом и приводит редкий исход AMD3: 4 наблюдения на 3.2 млрд запусков (§3.3). Эта частота не переносится на SB или другие тесты.

## 2. Уровни проверки и критерии

| Уровень | Pass | Отказ / недостаточное доказательство |
|---|---|---|
| Unit: ISA и машина | Проверены доступные операции, права и отказ до побочного эффекта; тесты покрывают обе стороны условий и границы ширин. | Только успешный путь или второй vCPU, который фактически не исполняет инструкции. |
| Множества модели | Собственный перебор x86-TSO и SC повторяем; классические исходы совпадают с опубликованным источником. Множества содержат происхождение каждого ожидаемого исхода. | Множество выведено из наблюдений на машине либо у исхода нет источника/свидетеля. |
| Litmus на физическом x86 | Ни один запрещённый исход не наблюдался; SB интересный исход `r0=0, r1=0` был наблюдён. | Запуск только на ARM64 host или эмуляторе; меньшее число повторов без явной записи; считать отсутствие исхода доказательством его невозможности. |
| Режим чередования | Полный перебор даёт в точности множество `SC при неделимости каждой инструкции`; большие тесты покрыты указанным диапазоном seed, а каждый seed воспроизводим. | Один seed, выборочная сверка или утверждение, что это физический x86-TSO: в этом режиме инструкция неделима. |
| Параллельный режим машины | Наблюдаемое множество — подмножество x86-TSO; запрещённых исходов нет; пройдена проверка чувствительности S6-36. | Тест не способен обнаружить намеренно внесённое нарушение порядка или не выполнен полный заданный бюджет. |
| Гостевой SMP-probe и Linux | Проверены собственный INIT/SIPI trampoline, IPI/shootdown, UART-маркеры с nonce, строки лога Linux, `/init` с nonce и счётчики IPI каждого CPU. | Harness сразу создаёт AP в long mode; лог пересказан; проверен только BSP. |
| Длительная нагрузка и масштабирование | Результат внутри гостя проверен, длительность и конфигурация записаны; 1/2/4 vCPU измерены в обоих режимах с повторениями и разбросом по `BENCHMARKS.md`. | Короткий прогон экстраполирован на длительный либо заявлено ускорение по одному числу. |

Полная матрица gates и зависимостей находится в [плане S6](../plans/STAGE_6.md#5-стенд-и-доказательства). При несовпадении между источником, собственным вычислителем и физическим x86 сначала перепроверяются fixture, кодировка и правила модели; результат сохраняется, тест не подгоняется.

## 3. Формат litmus-теста

S6-05 создаёт JSON-файлы по этому формату и отдельный собственный переборщик. Одна запись описывает один конечный машинный тест; поток — упорядоченный список инструкций. Адреса в fixture заданы явно и находятся в обычной общей write-back RAM.

Обязательные поля:

| Поле | Содержание |
|---|---|
| `schema`, `id` | Версия формата `od.smp-litmus.v1` и стабильное короткое имя. |
| `sources` | Название, автор/издатель, редакция/год, раздел или пример и URL. Для каждого ожидаемого исхода указывается источник либо `derived_by` с версией собственного переборщика. |
| `memory` | Размер/ширина каждой ячейки, адрес, начальное значение и класс памяти; aliasing задаётся явно. |
| `threads` | Номер CPU и инструкции по порядку. Для каждой: абстрактная операция, asm, байты, длина, операнды, упорядоченный список `memory_events` и метка границы инструкции. |
| `observe` | Конечные регистры и ячейки, участвующие в ключе исхода; все прочие значения исключены из сравнения явно. |
| `outcomes` | Три множества: `x86_tso`, `sc`, `interleaving_instruction_atomic`. В каждом исходе все наблюдаемые поля заданы явно. |
| `interesting` | Исходы из `x86_tso`, отсутствующие в `sc`; пустой массив, если таких нет. |

Абстрактная операция сохраняет границу **инструкции** и список её доступов к памяти. Например, `inc dword ptr [x]` — одна инструкция read-modify-write с отдельными read и write; без `LOCK` она не атомарна. `lock xadd` — одна LOCK-инструкция и один атомарный эффект. Это различие нужно, чтобы модель чередования не делала доступ атомарным по ошибке.

Минимальный пример SB (поля сокращены только для читаемости; полная fixture включает все обязательные значения):

```json
{
  "schema": "od.smp-litmus.v1",
  "id": "SB",
  "sources": [
    {
      "title": "x86-TSO: A Rigorous and Usable Programmer's Model for x86 Multiprocessors",
      "edition": "CACM 2010",
      "section": "§1, §3.3",
      "url": "https://www.cl.cam.ac.uk/~pes20/weakmemory/cacm.pdf"
    }
  ],
  "memory": {
    "width_bits": 32,
    "initial": {"x": 0, "y": 0},
    "addresses": {"x": "0x1000", "y": "0x1004"},
    "kind": "write_back_ram"
  },
  "threads": [
    {"cpu": 0, "instructions": [
      {"op": "store", "asm": "mov dword ptr [0x1000], 1", "bytes": "c7 04 25 00 10 00 00 01 00 00 00", "writes": {"x": 1}, "memory_events": [{"kind": "write", "location": "x", "value": 1}]},
      {"op": "load", "asm": "mov eax, dword ptr [0x1004]", "bytes": "8b 04 25 04 10 00 00", "reads": {"y": "eax"}, "memory_events": [{"kind": "read", "location": "y", "result": "eax"}]}
    ]},
    {"cpu": 1, "instructions": [
      {"op": "store", "asm": "mov dword ptr [0x1004], 1", "bytes": "c7 04 25 04 10 00 00 01 00 00 00", "writes": {"y": 1}, "memory_events": [{"kind": "write", "location": "y", "value": 1}]},
      {"op": "load", "asm": "mov ebx, dword ptr [0x1000]", "bytes": "8b 1c 25 00 10 00 00", "reads": {"x": "ebx"}, "memory_events": [{"kind": "read", "location": "x", "result": "ebx"}]}
    ]}
  ],
  "observe": ["cpu0.eax", "cpu1.ebx"],
  "outcomes": {
    "x86_tso": [[0, 0], [0, 1], [1, 0], [1, 1]],
    "sc": [[0, 1], [1, 0], [1, 1]],
    "interleaving_instruction_atomic": [[0, 1], [1, 0], [1, 1]]
  },
  "interesting": [[0, 0]]
}
```

The byte sequences are part of the fixture contract, not a request to an assembler at runtime. S6-05 verifies that each byte string decodes to the recorded instruction and operands; code, data, and per-thread register state must not overlap. The full SB set has this provenance: the paper's §1 source explicitly permits `(0,0)` under x86-TSO; `(0,1)`, `(1,0)`, and `(1,1)` each have an SC witness and therefore are also TSO-allowed. Their witnesses, written in global instruction order, are:

- `(0,1)`: `T0: W(x); T0: R(y); T1: W(y); T1: R(x)`.
- `(1,0)`: `T1: W(y); T1: R(x); T0: W(x); T0: R(y)`.
- `(1,1)`: `T0: W(x); T1: W(y); T0: R(y); T1: R(x)`.

Each load can only observe the initial `0` or the other thread's sole write of `1`, so these four outcomes exhaust the value domain. Both-zero is impossible under any SC interleaving: per-thread order plus the two zero reads would require the cycle `W0(x) < R0(y) < W1(y) < R1(x) < W0(x)`. The independent S6-05 enumerator must confirm these analytical sets before the corpus is accepted.

For a memory RMW instruction, store accesses in `memory_events` separately and in instruction order. An ordinary `inc [x]` has a read event followed by a write event; a `LOCK`-prefixed RMW or implicitly locked memory `XCHG` is an indivisible atomic event. A load or store has one event. Register-only work does not create a memory event, but its data dependency remains attached to the corresponding read/write in the fixture.

## 4. Computing the expected sets

For each fixture, record the output of two independent derivations:

1. **Source-derived:** transcribe the allowed/forbidden final states and their polarity from the cited source. Do not infer a complete set from a source that states only one example outcome; mark the set incomplete until the own-model derivation is checked.
2. **Own-model enumeration:** enumerate the finite state space for the x86-TSO operational model with per-CPU FIFO store buffers, forwarding from the local buffer, and explicit flush transitions. Separately enumerate SC as a total order of memory events that preserves each thread's program order; an ordinary RMW contributes read then write events, so another thread may interleave between them. An atomic `LOCK` RMW contributes one indivisible event. Record tool revision, input hash, state count, and canonical sorted outcome set.

For fixtures where the source publishes complete outcomes, the two sets must be equal. A mismatch blocks the corpus: investigate the model, fixture bytes, or transcription. The checker may deduplicate equivalent executions only after preserving their distinct final outcomes; it must not prune a state based on the expected answer.

`interleaving_instruction_atomic` schedules whole guest instructions as indivisible steps. It intentionally differs from both memory-event SC and hardware for unprefixed memory RMW instructions: `inc [x]` cannot be interrupted between its read and write in this harness. Record this set separately even when it happens to equal another oracle, as in SB.

## 5.1. Sensitivity runs required by S6-36

Sensitivity is a two-part check, and each part uses a separate test-only feature. Neither feature may be enabled in a normal product build.

1. **Host memory-order path:** run host threads in tight loops without the interpreter, calling the guest RAM access functions from S6-30/S6-32 on these patterns:
   - MP: P0 writes `x=1` then `y=1`; P1 reads `y` then `x`. The forbidden outcome is `r(y)=1, r(x)=0`.
   - 2+2W: P0 writes `x=1` then `y=1`; P1 writes `y=2` then `x=2`. The forbidden final state is `(x=1,y=2)`; `(x=2,y=1)` is allowed, for example in order `P0:x=1; P1:y=2; P1:x=2; P0:y=1`, and must not be treated as a failure.

   With the normal barriers enabled, neither forbidden outcome may appear. In a separately built test/benchmark profile with those barriers disabled, the forbidden outcome is expected to appear. Record the run count and histogram. If the weakened profile does not produce a forbidden outcome on this ARM64 host, retain that negative result; S6-36 allows G5 to rely on the second sensitivity part, a clean normal run, and the source proof from S6-04.
2. **Guest atomic path:** run a guest counter using `LOCK INC` in a test-only profile that deliberately implements `LOCK` non-atomically. The final count must be below the exact number of increments, demonstrating lost updates. Keep this feature distinct from the host-barrier feature above.

The check fails if either feature leaks into the normal profile, if the normal host path observes a forbidden outcome, if the guest weakened path still produces the exact count, or if outputs/binary hashes are not retained. The host weakened build tests sensitivity; its forbidden result is never an allowed production outcome.

## 5. Exhaustive schedules, seeds, and run budgets

### Gate ownership

The numeric ceilings and run budgets below are candidate planning values except the S6-05 exhaustive schedule threshold and seed range, and the S6-08/S6-09 native physical run budget; each has been measured and recorded below. They are not acceptance gates for this methodology document (S6-01). S6-01 is complete when the evidence levels, fixture format, outcome derivations, concrete initial numeric candidates with their arithmetic derivations and runtime estimates, schedule/seed rules, and task-owned calibration points are documented and reviewed. Each owning task must measure and record its own numeric gate before that task is accepted.

In particular, S6-05 measured the enumerator at the candidate 1,000,000-schedule ceiling and locked the exhaustive threshold and seed range before accepting its corpus. That measurement is an S6-05 gate; it does not retroactively block S6-01. S6-19 consumes the accepted threshold and seed range for exhaustive interleaving runs. S6-08/S6-09 have now measured and completed the native/physical gate; the remaining parallel-mode, STOP, save/restore, and Linux soak budgets belong to S6-36, S6-34, S6-35, and S6-37 respectively.

### Interleaving scheduler

If there are `n_i` shared-memory instructions in thread `i`, the number of order-preserving schedules is

`N = (Σ n_i)! / Π(n_i!)`.

For two threads with three such instructions each, `N = 6!/(3!·3!) = 20`. The calibrated S6-05 ceiling is to enumerate every complete schedule when `N ≤ 1,000,000`; count only memory-touching instructions while preserving per-thread order. Above that ceiling, use deterministic seeds `0…9,999` inclusive (10,000 seeds), with available instruction-step successors shuffled by `random.Random(seed)`. This is a reproducibility budget, not a statistical confidence claim. Never replace a finite enumeration below the accepted threshold with random samples.

S6-05 measured the actual `interleaving_instruction_atomic` enumerator on two threads with 12 shared loads each (`N = C(24,12) = 2,704,156` possible complete schedules). The enumerator disabled state deduplication for path counting, executed every state transition, retained its unique-state set and DFS frontier, and stopped at exactly 1,000,000 completed schedule paths. Three fresh-worker runs took 10.279–10.564 seconds, expanded 3,851,199 states each, retained 149 unique states with 12 pending, and used 27,607,040–27,705,344 bytes peak RSS. The time relative range was 2.72%. The candidate passed the 120-second and 2-GiB bounds, so no lower complete-schedule threshold was needed.

The seed range was measured separately in three fresh workers, each executing one seeded complete path for every seed from 0 through 9,999. Each run completed 10,000 paths / 250,000 expanded states, used 27,607,040–27,770,880 bytes peak RSS, and took 1.097–1.116 seconds (1.77% relative range). A 0–99 seed warm-up was excluded. These measured values lock the threshold and seed range for S6-19; they do not imply that any finite fixture was sampled. All finite S6-05 fixture schedule counts are at or below 1,000,000 and their model outcome sets are exhaustively enumerated. Raw runs, host configuration, and workload hashes: [`s6-05-enumerator-calibration.json`](../reports/data/stage6/s6-05-enumerator-calibration.json).

### Native x86 and physical x86

#### S6-08 native runner

`od-x86-runner --litmus-corpus` is a separate, Linux x86_64-only mode for the S6-05 corpus. It validates every instruction with the `od-isa` long-mode decoder and a corpus-specific exact operation/operand policy before mapping code. It requires the complete finite and formula corpus, pins each OS thread to an allowed logical CPU (preferring distinct physical cores and reporting SMT-sibling fallback), synchronizes round starts with a barrier, resets shared cells on every round, and emits per-process plus combined JSON histograms. The mandatory output path is initialized before child work and retains progress or failure details. Build revision, source fingerprint, dirty state, compiler, target/profile, and extra Rust flags are included in the result.

The mode does not widen `--fixture` or the existing native supervisor admission. Its child limits are 30 seconds CPU, 30 seconds wall time, and 256 MiB address space for each fixture process. It uses three fresh child processes per fixture. `MFENCE` and the supported `LOCK` forms are admitted only by this exact litmus policy after decoded-operation checks; unsupported forms, malformed corpus entries, and out-of-range branches fail before execution. The narrowly decoded bare `LOOP rel8` is allowed only for the formula counter group and remains unsupported by ordinary fixture admission and the interpreter/JIT.

On Linux x86_64, build the runner in release mode, then run the entire corpus with the calibrated S6-09 count. `N` and `K` are formula-counter parameters (`2 <= N <= 4`, `1 <= K <= 4096`):

```sh
cargo build --release -p od-x86-runner --locked
target/release/od-x86-runner --litmus-corpus tests/fixtures/guest/stage6/litmus --iterations 500000 --counter-n 2 --counter-k 2 --json --output work/stage6/s6-09-native-physical.json
```

The command exercises 15 finite cases from 16 JSON files (the sixteenth file defines the formula group) plus three formula identities, with three fresh processes per case. The physical Intel calibration ran all 18 cases at 10,000 rounds/process; all 54 histograms conserved their round counts, no observed outcome was outside the corresponding TSO set, and SB observed `00` once in 30,000 rounds. The ordinary `--fixture` mode also completed its S0-09 regression fixture; Linux `cargo test` passed 9 library tests and 258 runner tests. See [S6-08 calibration evidence](../reports/data/stage6/s6-08-native-calibration.md).

Calibration measured 54 process-throughput samples from 47,160 to 98,115 rounds/s (median 83,592; pooled 79,023). The original 10,000,000 rounds/process candidate would take at least 212 seconds at the slowest observed rate and exceed the 30-second child CPU/wall cap. The calibrated S6-09 budget was therefore **500,000 rounds/test/process × 3 fresh processes = 1,500,000 rounds/test**. The full run completed: 27,000,000 rounds over all 18 cases, 54 process histograms and 18 aggregate histograms conserved, no forbidden outcomes, and SB `00` appeared 19 times. Full-run throughput ranged 40,678–63,885 rounds/s (median 52,440; pooled 51,964); child durations were 7.83–12.29 seconds, and summed child elapsed was 519.592934988 seconds, excluding build and parent overhead. See [S6-09 physical evidence](../reports/data/stage6/s6-09-native-physical.md). Keep failed output under ignored `work/stage6/`; accepted raw runs and summaries belong in `docs/reports/data/stage6/`.

- Calibrated S6-09 base work is `1,500,000 × 18 = 27,000,000` rounds. This count is based on measured per-process rates and the existing 30-second CPU/wall child limits; it is not a probability guarantee. Report actual rounds and elapsed time for every case.
- For SB, an interesting `00` outcome must be observed at least once on the physical Intel x86 stand. The 10,000-round calibration already observed it once; retain that histogram with the full-run histogram. If no `00` is present in cumulative evidence, continue SB to a cumulative `3,200,000,000` rounds and retain both base and extended histograms. If it still does not appear, report the physical-x86 gate as not passed; do not weaken the model or change the expected set. The 3.2-billion ceiling is a bounded search budget informed by the scale of a rare event reported for a *different* test in the paper; it is not a probability estimate for SB.

### Parallel mode on the VM implementation

Run each fixture on the smallest configurations that can host all concurrent test threads: fixtures requiring at most two concurrent threads are exercised on both 2 and 4 vCPU; a four-thread test such as IRIW runs on 4 vCPU only. Record the applicable configurations per fixture; do not report a two-vCPU result for a four-thread test unless the harness explicitly schedules threads onto vCPUs and that schedule is itself under test. Candidate budget is `10,000,000` rounds/test/process in three fresh processes per applicable configuration (`30,000,000` rounds/test/configuration), plus the two deliberate sensitivity parts above. The observed final-state set must be a subset of `x86_tso`; a single forbidden outcome fails the run and is preserved with its binary hash and configuration. No finite run proves an outcome impossible.

### Runtime estimate and calibration

Native physical timing is now calibrated as recorded above. Parallel-mode timing was measured by S6-36 (section "S6-36" below; 66-140 thousand rounds/s on 2 vCPU and 46-66 thousand on 4 vCPU on the Apple M3 Max stand: the mean of three processes per test, from the data in `docs/reports/data/stage6/s6-36/litmus-parallel/`) and the gate is locked at 1,000,000 rounds/test/process in three fresh processes per applicable configuration, instead of the candidate `30,000,000` per configuration. The 500,000 rounds/s assumption does not apply to the Intel S6-08 runner and is not a performance claim.

### Numeric gates still pending

The following test budgets are deliberately not invented before their harnesses and measurements exist. The owning task must write a numeric count, timeout/soak duration, arithmetic or measurement basis, and expected runtime to this document/report before it can pass:

| Task | Quantity still to calibrate | Task cannot pass until |
|---|---|---|
| S6-36 | Parallel-mode rounds/test/configuration and runtime (candidate values above) | Recorded in S6-36 (implemented, awaiting review): 1,000,000 rounds/test/process x 3 fresh processes per applicable configuration (3,000,000/test/configuration), rates and the matrix in "S6-36" below. |
| S6-34 | Repeated STOP/kick/HLT races, participant timeout, and bounded completion time | Recorded in S6-34 (implemented, awaiting review): repetitions, timeouts and race-window coverage are in the table of "S6-34 — параллельный режим" below and in the S6-34 report. |
| S6-35 | Save/restore cycles, pending-event variants, and failure-injection repetitions | Steps 1–3 passed independent review. The matrix below covers restore within the same machine. File-based verification depends on S9-24 and S9-25. |
| S6-37 | Linux boot repetitions, workload duration, and soak duration | S6-37 records counts/duration from a measured run budget; a short run cannot stand in for soak. |

### probe v1 (S6-16e)

The project's own guest `Stage6SmpProbeV1`: the boot processor sends INIT and SIPI with ICR writes, the application processor runs the trampoline to long mode, writes a marker with the nonce to RAM and COM1, raises a flag and halts; on one vCPU the guest prints `SMP PROBE AP ABSENT <nonce>`. Contract: [MACHINE_CONTRACT.md](../specs/MACHINE_CONTRACT.md#s6-16e--probe-v1-старт-ap). Expected UART text and memory cells are derived from the protocol and the SDM and written by the builder into its manifest; the tests read them from there, never from the run.

Build and check (no toolchain besides `python3`; the image is hand-encoded and reproducible, `probe.bin` SHA-256 is the same for every build):

```
python3 tools/build/build_stage6_smp_probe.py --output-dir work/stage6/smp_probe            # normal
python3 tools/build/build_stage6_smp_probe.py --output-dir work/stage6/smp_probe_nlm --variant no_long_mode
python3 tools/build/build_stage6_smp_probe.py --output-dir work/stage6/smp_probe_nf  --variant no_flag
python3 -m unittest tools/build/test_build_stage6_smp_probe.py
cargo test -p od-machine --offline --test stage6_smp_probe -- --test-threads=1
```

The integration test builds the image itself with `python3` (it fails, it does not skip, when the builder cannot run). The nonce is written by the loader into the 64-byte info block at GPA `0x7000`; it is not in the image. The probe is checked under fixed quanta 1, 2, 7, 100, 100000 and seeds 0..16 of the interleaving scheduler (same transcript and cells every time). The seed range of the CLI gate (`od-runner --stage6-smp-probe`) and the IPI exchange are S6-16f (below).

**Limitation (measured at review, N=2).** The order of UART lines and the OK are deterministic for quanta up to about 300 000 steps: `Fixed(100)` gives OK with retired `[825, 195]`, `Fixed(100000)` gives OK `[100125, 195]`, `Fixed(300000)` gives OK `[300125, 195]`. With `Fixed(400000)` and `Fixed(1000000)` the probe gives `FAIL TIMEOUT` (the `AP1 UP` line is printed after the result; BSP retired `[328357, 195]`). The BSP executes about 327 000 steps on the `WAIT_UP` wait for the flag at any quantum (one processor: 326 steps in total without the wait), so for `Fixed` of about 327 000 steps or more (and for any quantum with which the BSP manages to run the whole wait before the AP runs) the probe gives `FAIL TIMEOUT`. There is no false OK. The fix is to raise `WAIT_UP` with a justification through the maximum quantum of the policy; `WAIT_UP` is not changed in v1 (S6-16f did it in the v2 image, below).

### probe v2 (S6-16f)

The same guest with the IPI exchange and the negative cases; the image is chosen when it is built (`--scenario`), the nonce and the number of vCPUs when it is run. Contract: [MACHINE_CONTRACT.md](../specs/MACHINE_CONTRACT.md#s6-16f--обмен-ipi-и-отрицательные-случаи); forms: [CPU_CONTRACT.md](../specs/CPU_CONTRACT.md#s6-16f--формы-кода-probe-v2-обмен-ipi-idt). Expected transcripts and cells are the builder's manifest (protocol and SDM), never a run.

| Scenario | What the BSP does after "AP up" | Expected end |
|---|---|---|
| `normal` | prints the result | `SMP PROBE OK <nonce>`, all idle |
| `exchange` | K rounds: Fixed `0x30` to APIC ID 1, wait for the reply counter (the AP handler counts, writes EOI, sends Fixed `0x31` to APIC ID 0, `IRETQ`; the BSP handler counts, EOI, `IRETQ`), then checks both counters = K and the start counter = 1 | `SMP PROBE OK K=16 <nonce>`, ap_rx = bsp_rx = 16, IRR and ISR of both LAPICs empty |
| `resipi` | a second SIPI to the running AP, then as `exchange` | the same; `started` stays 1, start counter 1 (the AP is not restarted) |
| `bad-ipi` | prints `SMP PROBE BAD-IPI <nonce>`, writes ICR to APIC ID `vcpu_count` | the run ends with a device error of the LAPIC (a `VcpuQuantum` board error whose MMIO write to `0xFEE00000` failed with `UnsupportedConfiguration`); the marker is the last line; IRR and ISR of every LAPIC empty |
| `nmi` | NMI (ICR delivery mode 100b) to APIC ID 1, waits for the cell of the vector-2 handler | `SMP PROBE NMI OK <nonce>`; the board walks the NMI delivery on the CR3 of the AP, so the same holds when the AP's CR3 is not the board's `page_table_root` (a test patches the trampoline to a copy of the PML4; fixed in S6-16f after review) |
| `shootdown` (S6-17, probe v3 below) | K rounds: PTE of a shared page remapped, Fixed `0x32` to the AP, the AP runs `INVLPG` and reads the page again | `SMP PROBE SHOOTDOWN OK K=16 <nonce>`, every value the AP read after its `INVLPG` is the new frame's |
| any, N=1 | `SMP PROBE AP ABSENT <nonce>` | no success line |

```
python3 tools/build/build_stage6_smp_probe.py --output-dir work/stage6/smp_probe --scenario exchange --rounds 16
python3 -m unittest tools/build/test_build_stage6_smp_probe.py
cargo test -p od-machine --offline --test stage6_smp_probe
cargo test -p od-runner --offline --test stage6_smp_probe_cli
od-runner --stage6-smp-probe work/stage6/smp_probe/probe.bin --nonce TOKEN --vcpus 2 --seed 7
```

`od-runner --stage6-smp-probe IMAGE --nonce TOKEN [--vcpus N] [--scenario NAME] [--quantum Q | --seed S | --schedule CPU:STEPS,...] [--budget B] [--record-schedule]` prints one JSON object: retired, turns, steps, wakes, INIT/SIPI/NMI counters and activity per vCPU, COM1 as text and hex, the cells of the protocol, the vectors still set in each Local APIC, the reason the run ended, the quantum policy and the SHA-256 of the image. The same arguments give the same bytes. A schedule names the vCPU of every step and is normally the `schedule` of an earlier `--record-schedule` run with `--quantum 1` (one step per turn: the schedule is then exactly the cutting of the run). `--scenario` is a declaration checked against `build_manifest.json` beside the image.

**K and the waits.** K = 16 rounds (the plan's value; the builder takes `--rounds 1..=100`). The waits are `WAIT_UP = WAIT_RX = 0x100000` iterations of a five-instruction loop, about 5.24 million BSP steps. Rule: a wait cannot run out inside one turn of the BSP while the AP has not had its turn, so the largest `Fixed` quantum of the probe is **4 000 000 steps** (`STAGE6_SMP_PROBE_MAX_FIXED_QUANTUM`); the seeded policy gives at most 256. Measured in release with `--nonce ab`, N=2 (retired [BSP, AP]): `exchange` `Fixed(1)` OK [1333, 419]; `Fixed(7)` [1323, 419]; `Fixed(100)` [2468, 419]; `Fixed(1024)` [17573, 419]; `Fixed(100000)` [1 700 168, 419]; `Fixed(1000000)` [17 000 168, 419]; `Fixed(4000000)` OK [68 000 168, 419] (32 s, needs `--budget` above 68 million); `normal` `Fixed(5000000)` OK, `Fixed(6000000)` `FAIL TIMEOUT` (BSP 5 243 560 steps, `AP1 UP` after the failure line: no false OK). A larger `Fixed` quantum is outside the range of the probe. The budget of a `Fixed(Q)` run is about K·Q plus a small constant.

**Seed ranges (the probe, scenario `exchange`, N=2).**
- CI: seeds `0..=63` through the CLI (`tools/runner/tests/stage6_smp_probe_cli.rs`, `every_seed_gives_the_same_transcript_and_cells_and_the_same_seed_the_same_bytes`): every seed runs twice, the JSON is byte-identical, COM1 is the manifest transcript for every seed, the cells are the manifest's, `started = [0, 1]`, no vector left in any LAPIC, at least two seeds differ in their number of turns. In-process (`crates/od-machine/tests/stage6_smp_probe.rs`) the exchange, the second SIPI and the NMI also run under fixed quanta 1, 2, 7, 100, 1024 (and 100000 for the exchange) and seeds `0..16`, and the missing-APIC-ID case under the same set. Debug build: the CLI test file takes about 70 seconds.
- Proof: seeds `0..=9999` in a release build, `docs/reports/data/stage6/s6-16f-smp-probe-seeds-0-9999.json`: 10 000 runs, 140.7 seconds (14.07 ms per run, the 0..=255 smoke run took 3.6 seconds), one distinct transcript, 21 distinct turn counts (39..59), 816 distinct pairs of retired counts, image SHA-256 `8b45797e...43f0` (nonce `cli-nonce-16f`). The range was not reduced: its time is calibrated by that run, 2.35 minutes. Command: `OD_S6_SMP_SEEDS=0..=9999 OD_S6_SMP_SEEDS_OUT=docs/reports/data/stage6/<file>.json cargo test --release -p od-runner --offline --test stage6_smp_probe_cli -- --ignored seed_proof --nocapture`. This is a reproducibility budget (as in section 5), not a statistical claim.

**Not covered by an oracle.** The expected transcripts and cells come from the protocol and the SDM by hand; there is no independent model of the interleaving of this guest (the S6-05 enumerator covers the litmus corpus only). The second SIPI is proved by `started = 1`, start counter = 1 and an unchanged transcript; the model does not count an ignored SIPI, so "ignored" is not observed directly. The NMI on another CR3 and the ICR device error are recorded as the board behaves, not as a hardware-confirmed rule.

### probe v3 (S6-17, scenario `shootdown`)

The same guest with a guest-run TLB shootdown on shared page tables (`--scenario shootdown`, K by `--rounds`, 16 by default). Contract: [MACHINE_CONTRACT.md](../specs/MACHINE_CONTRACT.md#s6-17--согласование-адресных-пространств-и-shootdown); property and rules for future caches: [MEMORY_MODEL.md](../specs/MEMORY_MODEL.md).

| Step | Who | What |
|---|---|---|
| setup | image | `PD[1] -> PT_L`, `PT_L[1]` maps X = `0x201000` to frame A (`0xC000`, value `0xA1A1A1A1` at `+0x100`); frame B is `0x7000` (value `0xB2B2B2B2`) |
| prime | AP | reads X before the flag "AP up" (first translation, frame A) |
| round r | BSP | stores the PTE of X (frame B for odd r, A for even r), sends Fixed `0x32` to APIC ID 1, waits for the post counter = r |
| shootdown | AP handler | `INVLPG [X]`, reads X (cell `0xC0C0`), counts the acknowledgement (`0xC030`), EOI, `IRETQ` |
| post | AP main loop | `CLI`, compare acknowledgements with posts, `STI; HLT` when equal (no lost wake-up), otherwise reads X (`0xC0C8`) and counts the post (`0xC038`) |
| check | BSP | acknowledgements = r, both values the AP read after its `INVLPG` equal the new frame's value; `SMP PROBE SHOOTDOWN OK K=<K> <nonce>` |

From memory of the SDM (not checked against the source) a processor may use the old translation until its own invalidation and must not after it; the probe asserts only the second. **Sensitivity: not checked.** No translation cache of a vCPU outlives a quantum on the board (the quantum has no fetch cache, data walks are uncached, `INVLPG m` is a no-op in the model without a TLB), so the property holds trivially, and a test with the `INVLPG` cut out of the image gives the same result (`without_the_invlpg_...`): it records this and must start failing when a translation cache that outlives HLT or a quantum exists. What the scenario does prove: the AP really reads through the shared page table (a test with the BSP's PTE store cut out gives `FAIL SHOOTDOWN`), the IPI reaches the AP in every schedule, the handler with `INVLPG [r8]` runs in the AP quantum, and the order "PTE written, IPI, INVLPG, read" gives the new frame for every round and quantum. **Limitation:** when the BSP's wait for the post counter runs out (at most `WAIT_RX` iterations) the probe prints `FAIL SHOOTDOWN`, not `FAIL TIMEOUT`, so a timeout and a mismatch of the values are indistinguishable from the UART in this scenario.

```
python3 tools/build/build_stage6_smp_probe.py --output-dir work/stage6/smp_probe_sd --scenario shootdown --rounds 16
cargo test -p od-machine --offline --test stage6_smp_probe
cargo test -p od-runner --offline --test stage6_smp_probe_cli
OD_S6_SMP_SEEDS=0..=9999 OD_S6_SMP_SCENARIO=shootdown OD_S6_SMP_SEEDS_OUT=docs/reports/data/stage6/s6-17-smp-probe-shootdown-seeds-0-9999.json \
  cargo test --release -p od-runner --offline --test stage6_smp_probe_cli -- --ignored seed_proof
```

**Seed ranges (scenario `shootdown`, N=2).** CI: seeds `0..=63` through the CLI (`the_shootdown_scenario_ends_ok_under_every_seed_and_leaves_the_cells_of_the_manifest`) and quanta 1, 2, 7, 100, 100000 and seeds 0..16 through the library. Proof: seeds `0..=9999` in a release build, `docs/reports/data/stage6/s6-17-smp-probe-shootdown-seeds-0-9999.json`: 10 000 runs, 152.6 seconds (15.3 ms per run), one distinct transcript, 31 distinct turn counts (40..70), 459 distinct pairs of retired counts, image SHA-256 `22e60a47...b0513`. As in v2, the expected transcript and cells come from the protocol and the SDM by hand; there is no independent oracle of the interleaving.

### Итоговые S6-34 и Turbo litmus на 2b09f21

На `2b09f21b5d700a826455d215f3d3e5d2a8f277dd` семь команд выполнены
последовательно; каждая завершилась с кодом 0 и результатом 1 passed, 0 failed,
то есть совпадение с тестом было в каждом запуске. Полные команды, окружение и
результаты записаны в `/private/tmp/m1d-final-remaining-6ad2/long-2b09/summary.jsonl`
на диагностическом host; это временный путь.

| Проверка | Параметр | Время команды, с |
|---|---:|---:|
| parallel probe | 2 000 запусков | 96,677 |
| остановка во время обмена | 1 000 запусков | 289,448 |
| пробуждение | 50 000 раундов | 2,554 |
| split LOCK litmus | 200 запусков | 33,856 |
| release Turbo litmus | три отдельных запуска | 162,581 / 156,280 / 166,821 |

Время stop включает сборку release lib-test. Условия: запрошенный `nice +10`,
`cargo -j1`, один тестовый поток, одновременно работали две функциональные W48-2p VM.
Sol, выполнявший команды, не наблюдал конкуренции за ресурсы; значения не являются
измерением скорости или подтверждением предела CPU для неохваченных выборкой тестов.
Результат W48-2p этими проверками не устанавливается.

### S6-34 — параллельный режим: потоки vCPU, kick, остановка

Параллельный режим (один host-поток на vCPU, [MACHINE_CONTRACT.md](../specs/MACHINE_CONTRACT.md#s6-34--потоки-vcpu-kick-и-остановка)) не детерминирован: seed, кванты и записанное расписание ему не нужны, и результат прогона не равен функции аргументов. Поэтому проверяется результат гостя и инварианты, а не порядок; каждый тест повторяется много раз, каждое ожидание ограничено по времени (зависание или потеря пробуждения — падение теста с причиной, а не зависание), а чувствительность каждой проверки показана заменой кода на неверный (от противного; запись в [контракте](../specs/MACHINE_CONTRACT.md#s6-34--потоки-vcpu-kick-и-остановка) и в отчёте).

```
cargo test -p od-machine --offline --lib parallel_run -- --test-threads=1      # потоки, kick, остановка, шлюз split LOCK, приёмник пробуждения
cargo test -p od-machine --offline --lib -- fetch_translation_cache pte_rewritten set_step_view   # поколения кеша, межпоточный обход, вид набора CPL0 на &MachineBus
cargo test -p od-machine --offline --test stage6_smp_probe parallel            # probe v2/v3 на потоках: все сценарии x кванты 1, 7, 100, 1024
cargo test -p od-runner --offline --test stage6_smp_probe_cli parallel         # CLI --parallel
od-runner --stage6-smp-probe work/stage6/smp_probe/probe.bin --nonce TOKEN --vcpus 2 --parallel --quantum 100 [--timeout-s 120]
# длинная форма (release, `#[ignore]`): probe (exchange и shootdown, кванты по кругу), остановка посреди обмена, пробуждение, litmus split LOCK
OD_S6_PAR_RUNS=2000 cargo test --release -p od-machine --offline --test stage6_smp_probe -- --ignored parallel_probe_many_runs --nocapture
OD_S6_STOP_RUNS=1000 cargo test --release -p od-machine --offline --lib -- --ignored parallel_run::tests::stop_in_the_middle_many_runs --nocapture
OD_S6_WAKE_ROUNDS=50000 cargo test --release -p od-machine --offline --lib -- --ignored parallel_run::tests::wake_up_many_rounds --nocapture
OD_S6_LITMUS_RUNS=200 cargo test --release -p od-machine --offline --lib -- --ignored parallel_run::tests::split_lock_litmus_many_runs --nocapture
```

В JSON параллельного пробника `idle_heals` показывает число решений о пробуждении по готовому вектору LAPIC при повторно наблюдаемом простое без kick. Длинный прогон `parallel_probe_many_runs` проверяет ноль в каждом штатном exchange и shootdown. Тест `the_idle_arbiter_counts_recovery_of_a_pending_vector_without_a_kick` пропускает ровно один kick и проверяет доставку вектора и счётчик 1.

Что и сколько раз (значения записаны в отчёте S6-34, раздел «Тесты»; пределы: ожидание конца прогона 60 с, остановка 5–10 с, шлюз split `LOCK` 20 с, тайм-аут теста остановки 60 мс):

| Проверка | Повторы | Что должно быть |
|---|---|---|
| probe S6-16 на потоках (`normal`, `exchange`, `resipi`, `nmi`, `shootdown`) | 4 кванта x 6 раундов x 5 сценариев по умолчанию (`OD_S6_PAR_RUNS` меняет число раундов); длинная — 2000 пар `exchange`+`shootdown` | транскрипт и ячейки из манифеста сборщика, INIT/SIPI по одному, оба vCPU `Halted`, IRR/ISR всех LAPIC пусты |
| обмен IPI на фикстуре машины (2 vCPU) | 6 квантов x 25 | оба счётчика обработчиков равны числу раундов, LAPIC пусты, потоки соединены |
| остановка посреди обмена IPI (`stopping_in_the_middle_of_an_ipi_exchange_and_resuming_ends_right`) | 100, квант 1, порог остановки 40…4000 retired всех vCPU; не меньше половины остановок попадает внутрь обмена | счётчики инструкций, вызовы, ячейки и часы не растут при остановке (5 мс), после `resume` обмен кончается верно |
| потерянное пробуждение | (а) `a_wake_up_posted_around_the_sleep_is_never_lost`: 3000 IPI спящему vCPU, задержка 0…6000 витков между счётчиком обработчика и следующей постановкой (сканирует путь от `IRETQ` до `park`); (б) `a_wake_up_posted_while_the_vcpu_is_between_its_look_and_its_park_is_never_lost`: 500 раундов, окно «просмотр LAPIC — `park`» удерживается намеренно (тестовая точка `pre_sleep`), IPI ставится внутри окна; BSP занят (`jmp .`), иначе арбитр простоя лечит потерю | каждый IPI обработан (счётчик точен), ожидание каждого ограничено 20 с; от противного: kick без флага и сброс флага после просмотра роняют тесты |
| IPI спящему остановленному vCPU | 50 | до `resume` ни вызова, ни шага, ни часов, вектор в IRR; после — обработан и снят |
| тайм-аут остановки | 1 (+ повтор остановки) | ошибка называет vCPU, запрос снят, вторая остановка проходит |
| остановка спящих | 1 | подтверждение за < 1 с, оба `Asleep(Halted)`, вызовов нет за 100 мс сна |
| состояние и RAM остановленного | 300 остановок | регистр и память согласованы (разность 0 или 1), счётчик не идёт назад |
| конец прогона, ошибка, паника | 1 каждый | первая причина, все потоки соединены (`threads_started == threads_exited`) |
| litmus-счётчик с `LOCK INC` | выровненный: 2 и 4 vCPU x 5 x 1500; split (через границу строки/страницы, 2 МиБ лист и два кадра): 2 и 4 vCPU x 5 x 400; смешанный (split на одних vCPU и выровненный `LOCK INC` на общих байтах у других): 2 и 4 vCPU x 5 x 300, оба режима таблиц | итог точен; `split_locks` каждого vCPU = числу операций; в гонке за шлюз проигрывает кто-то (`split_losses > 0`) |
| кеш перевода | 20 000 переписываний PTE другим потоком | ни одного ответа старее завершённой записи |

Окно гонок: тест остановки сам считает, сколько остановок попало внутрь обмена (порог ≥ 50 %); тест пробуждения заменяет «случайные попадания» сканированием окна задержкой; тест шлюза `simultaneous_split_lock_requests_have_a_loser_and_lose_nothing` проверяет, что проигравшие действительно были.

### S6-35 — состояние на остановленной параллельной машине

Параллельный режим не детерминирован, поэтому проверяется итог гостя и сама остановка, а не побайтное равенство с непрерывным прогоном. Контракт: [MACHINE_CONTRACT.md](../specs/MACHINE_CONTRACT.md#s6-35--состояние-на-остановленной-параллельной-машине). Это состояние vCPU и Local APIC в одной машине, а не снимок машины и не файл (формат — `S9-24`, `S9-25`).

```
cargo test -p od-machine --offline --lib -- parallel_snapshot_tests vm_snapshot                     # таймеры, IRR, отказы, kick остановленного спящего AP, S6-24
cargo test -p od-machine --offline --test stage6_smp_probe -- a_parallel_run_stopped_at_a_random_moment   # probe v2/v3: остановка на потоках, сброс, restore, продолжение в режиме чередования
# длинная форма (release, `#[ignore]`), 50 раундов (seed 0..50), число меняется переменной
OD_S6_SNAP_RUNS=50 cargo test --release -p od-machine --offline --test stage6_smp_probe -- --ignored parallel_stop_and_restore_many_runs --nocapture
OD_S6_SNAP_TIMER_RUNS=50 cargo test --release -p od-machine --offline --lib -- --ignored parallel_snapshot_tests::timers_across_the_stop_many_runs --nocapture
```

Число повторов в `SMP.md` для S6-35 раньше не было задано (строка таблицы «Numeric gates» ссылалась на этот раздел); записано здесь: длинная форма — **50 раундов, seed `0..50`** (probe: exchange и shootdown по очереди; фикстура платы: seed задаёт квант потоков 1/7/64 и момент остановки 5000…100000 ns), обычный прогон — 8 раундов probe и 6 раундов фикстуры. Ожидаемое время: см. раздел S6-35 отчёта (измерено). Моменты остановки и квант потоков берутся из seed; продолжение идёт в режиме чередования с `Seeded(seed)`.

| Проверка | Повторы | Что должно быть |
|---|---|---|
| probe v2 `exchange` и v3 `shootdown` на потоках, остановка по числу retired из seed, сброс комплекса, восстановление, продолжение в режиме чередования | 8 (обычный), 50 (`#[ignore]`) | состояние на остановке == состояние машины после прогона; IRR/ISR до сброса == в снимке, после сброса пусто, после `restore` равно снятому; итог — транскрипт и ячейки из манифеста сборщика, LAPIC пусты, оба vCPU `Halted`; в длинной форме не меньше четверти остановок внутри обмена |
| фикстура платы: таймеры (периодический на BSP, одноразовый на AP) и IPI остановленному спящему AP, сброс, восстановление | 6 (обычный), 50 (`#[ignore]`) | сроки до сброса == после `restore`, очереди после сброса пусты; обработчик AP вызван ровно 2 раза; обработчик BSP + запрос в полёте == `now / период`; одноразовый таймер израсходован |
| снимок без остановки, по `proof` снятой остановки, по `proof` более ранней остановки | в каждом раунде фикстуры | `NotStopped`, `NotStopped`, `StaleSafePoint` |
| kick остановленного спящего AP во время снимка (m2 ревью S6-34) | 300 остановок | окно m2 не воспроизводится; точный тест — S6-36. Снимок взят каждый раз, IPI не потерян |

### S6-36 — litmus в параллельном режиме и чувствительность

Контракт: [MACHINE_CONTRACT.md](../specs/MACHINE_CONTRACT.md#s6-36--litmus-в-параллельном-режиме-и-чувствительность). Данные: [`docs/reports/data/stage6/s6-36/`](../reports/data/stage6/s6-36/). Параллельный режим недетерминирован: проверяется, что наблюдаемое множество — подмножество x86-TSO fixture, а не побайтное равенство. Прогон без проверки чувствительности доказательством не считается (разделы 5.1 и ниже).

**Числовой gate (записан здесь, строка таблицы «Numeric gates» закрыта).** Темп измерен на этом host (Apple M3 Max, 14 ядер, release): 2 vCPU 66–140 тыс. раундов/с, 4 vCPU 46–66 тыс. раундов/с (среднее трёх процессов на тест, по тестам — `litmus-parallel/summary.md`; отдельные процессы по JSON: 59–163 тыс. на 2 vCPU и 11–76 тыс. на 4 vCPU, нижние значения — при занятом хосте). Кандидат 10 000 000 раундов на тест на процесс дал бы около 70–220 с на тест на процесс, то есть свыше двух часов на конфигурацию на каждый процесс; число снижено: **1 000 000 раундов на тест на процесс, три свежих процесса на конфигурацию = 3 000 000 раундов на тест на конфигурацию**; фактическое время одного процесса — 2 vCPU около 3 мин, 4 vCPU около 5–6 мин, счётчики около 2 мин, три процесса вместе около 28 мин. Для host-теста MP и 2+2W — 100 000 000 раундов каждого шаблона на сборку (около 46 с). Гость с `LOCK INC` — 20 000 инкрементов на vCPU, 2 и 4 vCPU.

**Матрица конфигураций.** Тест до двух потоков (14 fixture: `2+2W`, `LB`, `LOCK-CMPXCHG-MUTEX`, `LOCK-XADD`, `MP`, `SB-LOCK-LOCAL`, `SB-LOCK-XADD`, `SB-LOCK`, `SB-MFENCE`, `SB-XCHG`, `SB`, `STORE-FORWARDING`, `UNLOCKED-INC`, `XCHG-MUTEX`; счётчики `LOCK-INC`, `UNLOCKED-INC`, `THREE-INSN-COUNTER` при N = 2, K = 2) — на **2 и 4 vCPU**; `IRIW` (четыре потока) — **только 4 vCPU** (на 2 vCPU — `not_applicable`, результата нет); счётчики N = 4, K = 2 (`LOCK-INC`, `UNLOCKED-INC`) — 4 vCPU. Потоки litmus размещаются на vCPU всеми инъективными отображениями по кругу (раунд `r` берёт размещение `r mod P`).

```
cargo build --release -p od-runner --locked --offline
# три свежих процесса на конфигурацию (--vcpus 2 и 4); для IRIW на 2 vCPU результат not_applicable
target/release/od-runner --stage6-litmus --corpus tests/fixtures/guest/stage6/litmus --parallel --vcpus 2 --iterations 1000000
target/release/od-runner --stage6-litmus --corpus tests/fixtures/guest/stage6/litmus --parallel --vcpus 4 --iterations 1000000
target/release/od-runner --stage6-litmus --formula tests/fixtures/guest/stage6/litmus/counters-formula.json --counter LOCK-INC --threads 2 --rounds 2 --parallel --vcpus 2 --iterations 1000000
cargo test -p od-runner --offline --test stage6_litmus_parallel_cli
cargo test -p od-machine --offline --lib -- litmus_parallel
```

Выход 5 при запрещённом исходе; вывод несёт `build` (`weak_host_ordering`, `nonatomic_lock_test` — оба `false` в штатной сборке), число размещений, гистограмму с первым раундом и размещением каждого исхода, исходы x86-TSO, которых не было, `late_barrier_rounds` (раунды, где стартовый барьер не прошёл до первой инструкции: 0), время и скорость.

**Чувствительность, часть 1 (host).** Штатная сборка: ни одного запрещённого исхода. Сборка с `weak-host-ordering`: MP наблюдается; 2+2W не наблюдался: какой порядок нарушен, тест не различает; 2+2W, которому нужна перестановка записей, не наблюдался.

**Что именно ослаблено в сборке `weak-host-ordering` (ревью S6-36, условие (в)).** Чувствительность показана для порядка пути записи ЦЕЛИКОМ: обычные доступы `SeqCst` -> `Relaxed`, host-fence на гостевые fences не ставятся, а `Release`-подъём поколения страницы (`physical_memory.rs`, `fetch_add`) тоже `Relaxed`. То есть показано, что сломанный путь в сумме виден, а не что каждое из трёх звеньев по отдельности нужно. Кеш кода в такой сборке НЕ гарантирует публикацию записи (читатель, увидевший новое поколение, не обязан видеть данные): допустимо только для тестовой сборки. Предварительный прогон с `Release`-поколением (ослаблены только обычные доступы и fence) не сохранён: решение ослабить и поколение принято по результатам прогона, который не сохранён; данных о нём в `docs/reports/data/stage6/s6-36/` нет, и они здесь не восстанавливаются.

Значения по умолчанию host-теста: `#[ignore]`-прогоны `host_order_litmus` берут 20 000 000 раундов каждого шаблона (`OD_S6_HOST_ORDER_ROUNDS`), а число gate 100 000 000 задаётся этой переменной окружения при запуске; быстрая форма без `--ignored` — 200 000 раундов. Вывод `--parallel` несёт информационное поле `outside_sc` (наблюдённые исходы вне SC-множества fixture, но внутри x86-TSO; пусто для счётчиков, не отказ).

**Статистическая сила gate (ограничение, ревью S6-36, условие (а)).** При 0 запрещённых исходов из 3 000 000 раундов (правило трёх) верхняя граница 95% на раунд — около 1·10^-6 на тест и конфигурацию; при кандидате 30 000 000 — около 1·10^-7. Это не вероятностная гарантия: раунды не независимы (барьеры, цикл размещений, один host), другой host (Intel, другое поколение ARM) не проверялся. Гостевой корпус не измерил чувствительность к перестановкам host: он ловит неатомарный `LOCK` (на 200 000 раундов), но в сборке `weak-host-ordering` не прогонялся; чувствительность к перестановкам показана только host-тестом (MP, 334 и 462 из 100 000 000, то есть около (3–5)·10^-6 на раунд). Основание достаточности барьеров — источники S6-04 (`MEMORY_MODEL.md`) и S6-06 (замер host-примитивов), а не этот gate. Открыто (не обязательно): прогнать корпус в `weak-host-ordering` на тех же 1 000 000 раундов на процесс и записать, видит ли он перестановку.

```
OD_S6_HOST_ORDER_ROUNDS=100000000 cargo test --release -p od-machine --offline --lib -- --ignored host_order_litmus --nocapture
OD_S6_HOST_ORDER_ROUNDS=100000000 cargo test --release -p od-machine --offline --lib --features weak-host-ordering -- --ignored host_order_litmus --nocapture
cargo test -p od-machine --offline --lib -- host_order_litmus         # быстрая форма: 200 000 раундов, штатная сборка
```

Задержка после барьера регулируется `OD_S6_HOST_ORDER_JITTER` (по умолчанию 4 `spin_loop`; при 64 и более MP почти не наблюдался: за 50 000 000 раундов 1, при 256 — 0). Результат записан в контракте и `host-order-*.txt`.

**Чувствительность, часть 2 (гость).**

```
cargo test -p od-machine --offline --lib -- parallel_run::tests::the_lock_inc_counter --nocapture                                # штатная: точный счёт
cargo test -p od-machine --offline --lib --features nonatomic-lock-test -- parallel_run::tests::the_lock_inc_counter --nocapture   # счёт ниже точного
CARGO_TARGET_DIR=/private/tmp/s636/target_nonatomic cargo build --release --offline -p od-runner --features od-machine/nonatomic-lock-test
```

Ослабляющие сборки гоняют только для проверки чувствительности: в них тесты с точным счётом и порядком `SeqCst` падают, так и задумано. Штатный профиль их не включает (`cargo metadata`, `features-check.txt`).

**Условия 1–3 (барьер потока, `READ_WAIT`).** `cargo test -p od-machine --offline --lib -- parallel_snapshot_tests vm_snapshot parallel_run`. Ревью S6-36, M-1: окно барьера сужено, не устранено (поток, разбуженный ДО остановки, на несколько инструкций опускает `safe` под остановкой с доказательством); `READ_WAIT` (2 с) возвращён в `take_parallel`, по истечении — `SnapshotError::SafeFlagTimeout`, не `StaleSafePoint`; тест `a_thread_between_its_two_stores_in_the_barrier_is_waited_for_and_not_refused` (вторая `#[cfg(test)]`-зацепка `standing_window`). Мутация (условие 1 убрано) валит тест окна в 20 раундах из 20, `mutation-barrier-window.txt`.

**Результат корпуса (2026-11-18).** 30 прогонов (3 свежих процесса x (2 vCPU и 4 vCPU) x (корпус, 3 счётчика N = 2, K = 2) + счётчики N = 4 на 4 vCPU), все exit 0: **111 000 000 раундов, запрещённых исходов нет**, `late_barrier_rounds` 0; на 2 vCPU 14 fixture + 3 счётчика, IRIW `not_applicable`; на 4 vCPU 15 fixture + 3 счётчика + 2 счётчика N = 4. Наблюдены все исходы множества x86-TSO, кроме `00` у `SB` и `SB-LOCK-LOCAL` (3 из 4): при `SeqCst` он недостижим, это допустимо; IRIW — 15 из 15. Таблица по тестам: [`litmus-parallel/summary.md`](../reports/data/stage6/s6-36/litmus-parallel/summary.md), сырые JSON рядом.

### S6-19 — litmus в режиме чередования

Реализовано (S6-19; **после S6-20 интерпретатор исполняет и формы `LOCK`/`XCHG` корпуса, все 15 конечных fixture и счётчик LOCK-INC — `equal`**, абзац «S6-20» ниже): `crates/od-machine/src/litmus_interleaving.rs` (драйвер; публичный API поверх него — S6-19b; планировщик S6-15 в крейте `pub(crate)`), тесты там же, данные [`s6-19-litmus-interleaving.json`](../reports/data/stage6/s6-19-litmus-interleaving.json). Контракт: [MACHINE_CONTRACT.md](../specs/MACHINE_CONTRACT.md#s6-19--litmus-в-режиме-чередования). Чекбокс S6-19 не отмечен: S6-19 готов к закрытию (литмусы `equal`), закрывается после ревью S6-20. Флаг `od-runner --stage6-litmus`, публичный API и CLI-тест — S6-19b.

**Что делает драйвер.** Один vCPU на поток теста, сразу в long mode, плоская identity RAM 64 КиБ (код потока по адресу из `code_regions` fixture, ячейки по адресам fixture). Это harness litmus по SMP_CONTRACT 4.4, **не старт AP**; так же записано в JSON (`harness`). Байты берутся из fixture как есть (после последней инструкции потока гость ничего не исполняет: поток кончается, когда RIP равен концу кода). Эталон «SC при неделимости инструкции» — поле `outcomes.interleaving_instruction_atomic` fixture (S6-05, выведено из источников собственным переборщиком), для счётчиков — формула `formula_oracle` из `counters-formula.json`; из прогонов эталон не берётся. Режим памяти, который проверяется: «SC, каждая инструкция неделима» — не x86-TSO и не параллельный режим.

**Полный перебор.** Расписание — последовательность «чей шаг» по **всем** инструкциям (не только по обращающимся к памяти: сокращение, разрешённое S6-01, не использовалось), подаётся планировщику как `QuantumPolicy::Schedule`, шаг = ход в одну инструкцию. Число расписаний `(Σ n_i)! / Π n_i!`; порог 1 000 000 (S6-05). Условие: наблюдённое множество **равно** эталону. Сравнение даёт три класса: «запрещённый» (наблюдён, нет в эталоне — дефект, эталон не подгоняется), «не покрыт перебором» (есть в эталоне, не достигнут — не ошибка машины), «равно».

**Режим seed.** Seed `0..=9999` (SMP.md §5): seed даёт **случайный порядок шагов** (`random_schedule`): на каждом шаге поток выбирается среди ещё не исчерпанных (по `steps_per_thread`) через SplitMix64(seed) (`next_u64() % число_открытых`), итоговая последовательность подаётся планировщику как `QuantumPolicy::Schedule` (одна запись = один шаг). Детерминирован по seed; любой поток может пойти первым. `QuantumPolicy::Seeded` драйвером **не используется** (первая версия среза его использовала; см. объяснение слабого покрытия ниже). Условие: наблюдённое множество — **подмножество** эталона; не достигнутый эталонный исход записывается как «не покрыт seed», не как ошибка. Применён к тестам, чьё число расписаний выше порога, и как перекрёстная проверка на конечных. Драйвер не учитывает `LOOP` (он не обращается к памяти; счётчики шагов — по шагам с памятью; формула fixture учитывает `LOOP`, сокращение записано: тело корпуса повторено K раз).

**Результат (release, 4,4 с на весь корпус после S6-20; 3,7 с до него, без семи заблокированных fixture).** Запрещённых исходов — **0**; эталонных исходов, не достигнутых полным перебором, — **0**. Разрезанных инструкций (вызов интерпретатора кончился не на границе инструкции и не на RIP того же `REP`) — 0, неполных прогонов — 0.

| Тест | vCPU | Расписаний | Исходов (= эталон) |
|---|---|---|---|
| SB | 2 | 6 | 3 (`(0,0)` не достигнут: это только x86-TSO, ожидаемо) |
| MP | 2 | 6 | 3 (запрещённый `eax=1, ebx=0` отсутствует и в fixture `x86_tso`) |
| LB | 2 | 6 | 3 |
| 2+2W | 2 | 6 | 3 |
| IRIW | 4 | 180 | 15 |
| SB-MFENCE | 2 | 20 | 3 |
| STORE-FORWARDING | 2 | 3 | 2 |
| UNLOCKED-INC (fixture) | 2 | 2 | 1 (всегда 2: потери обновления нет) |
| LOCK-CMPXCHG-MUTEX (S6-20) | 2 | 2 | 2 (взаимное исключение: ровно один захват) |
| LOCK-XADD (S6-20) | 2 | 2 | 2 (билеты 0 и 1 в обоих порядках; итог 2) |
| XCHG-MUTEX (S6-20) | 2 | 2 | 2 |
| SB-LOCK, SB-XCHG, SB-LOCK-XADD (S6-20) | 2 | 20 | 3 (`(0,0)` недостижим) |
| SB-LOCK-LOCAL (S6-20) | 2 | 10 | 3 |
| LOCK-INC, N·K = 2·1 … 4·1, 2·3, 3·2 (S6-20) | 2–4 | 2…90 | 1 (`N*K` при любом расписании) |
| UNLOCKED-INC, N·K = 2·1 … 4·1, 2·3, 3·2 | 2–4 | 2…90 | 1 (`N*K`) |
| THREE-INSN-COUNTER N·K = 2·1, 2·2, 2·3, 3·1, 4·1 | 2–4 | 20; 924; 48 620; 1 680; 369 600 | 2; 3; 5; 3; 4 (весь диапазон формулы, включая потерю обновлений) |

Seed (порог превышен): THREE-INSN-COUNTER N=3, K=2 (17 153 136 расписаний) — 10 000 seed, 5 исходов, все в диапазоне формулы; N=4, K=4 (2,36e26 расписаний) — 9 значений из 15 возможных (2…16; 6 остальных seed не достигли, это не ошибка), все в диапазоне; UNLOCKED-INC N=4, K=4 (63 063 000) — один исход 16. Перекрёстная проверка по seed (0..=9999, случайный порядок шагов) на всех исполняемых конечных тестах: запрещённых нет, **покрытие полное** (достигнуты все эталонные исходы: SB 3 из 3, включая `[1,0,1,1]` — cpu1 раньше cpu0; IRIW 15 из 15; MP, LB, 2+2W, SB-MFENCE — 3 из 3; STORE-FORWARDING 2 из 2; UNLOCKED-INC 1 из 1). Тест `seeds_reach_every_expected_outcome_of_every_finite_fixture` проверяет это на всех 15 fixture (до S6-20 — на 8 исполняемых; формы `LOCK` корпуса и LOCK-INC тоже покрыты полностью: seed 0..=9999 достигают все эталонные исходы, запрещённых нет). Конечные тесты по-прежнему принимаются по полному перебору (равенство), seed — подмножество и перекрёстная проверка. Для больших тестов покрытие seed ниже перебора только на THREE-INSN-COUNTER N=4, K=4 (значения 11…16 близки к полностью последовательному исполнению, при равномерном выборе потока на шаге они редки; записано как «не покрыт seed»).

**Причина слабого покрытия в первой версии среза (исправлено).** Первая версия использовала `QuantumPolicy::Seeded` с квантами 1…4. Планировщик обходит vCPU по кругу, начиная с cpu0 (`next_cpu = 0`, `smp_scheduler.rs`), поэтому исходы, в которых поздний поток идёт раньше cpu0, были недостижимы при любом seed: SB `[1,0]` (2 из 3), IRIW — всегда `[1,1,1,1,1,1]` (1 из 15). Прежнее объяснение «короткие программы чаще исполняются потоком целиком» было неверным. Исправление — случайный порядок шагов, описанный выше.

**Повтор и воспроизводимость.** `0..=9999` — один прогон (на больших счётчиках). Побайтный повтор (два прогона, равенство результатов) — `0..=199` на SB, MP, IRIW (`the_same_seed_gives_the_same_exploration_and_every_outcome_is_expected`). Для THREE-INSN-COUNTER N=3, K=2 первый свидетель каждого исхода прогона `0..=99` переигрывается отдельно как явное расписание и даёт тот же исход (`a_big_counter_is_explored_by_seeds_as_a_subset_of_the_formula`). Детерминизм `random_schedule` — тест `random_schedule_is_deterministic_...`.

**Доказательство чередования между инструкциями.** THREE-INSN-COUNTER N=2, K=1 при `Fixed(1)` (круговое чередование по одному шагу): `x = 1` (потеря обновления), при `Fixed(1024)`: `x = 2`; перебор достигает 1 и 2. Каждое пойманное расписание воспроизводится как `Schedule` (тест).

**Отличия от настоящего x86 (записано и в JSON).** `INC [x]` без `LOCK` здесь неделим (всегда `N*K`; на x86 возможна потеря обновления — S6-09 её наблюдал); SB-исход «оба прочитали 0» недостижим (он только в x86-TSO).

**Граница REP (L = 1024, SMP_CONTRACT §8).** Эталон для REP-тестов — отдельный абстрактный перебор в тесте («SC, `REP` режется после L, 2L, … итераций»), не общий код с машиной. `rep stosd` на vCPU 0, две загрузки на vCPU 1; полный перебор всех расписаний: при count = 2500 (3 шага: 1024, 1024, 452) пара ячеек (1023, 1024) даёт `(1,0)`, пара (1022, 1023) — не даёт, пара (2047, 2048) даёт, пара (1024, 2047) — нет; count = 1024 (L) — один шаг, неделим, пустого шага после него нет; count = 0 — один шаг без эффекта; count = L+1 и 2L — два шага. Контрольные значения эталона с другим разрезом (1 итерация, неделимый `REP`) отличаются от эталона L = 1024 (тест). Драйвер не режет инструкцию: каждый вызов интерпретатора кончается на границе инструкции либо на RIP той же `REP` (счётчик `instructions_cut` = 0 на всём корпусе). Корпус S6-05 `REP` не содержит; REP-тесты — дополнение этого среза, не часть корпуса.

**S6-20: формы `LOCK` и `XCHG` корпуса исполняются.** До S6-20 голый `od_isa::execute::run` отказывал в формах корпуса (`LOCK INC dword [abs]`, `LOCK CMPXCHG`, `LOCK XADD dword`, `XCHG dword` с памятью): 7 fixture и формула LOCK-INC были `Unsupported` и в проверку не входили. S6-20 допускает эти формы в голом `run` (CPU_CONTRACT.md, «S6-20 — единый атомарный API LOCK»): каждая обращается к памяти одним вызовом `GuestMemory::atomic_rmw_integer`, который в режиме чередования неделим, потому что vCPU не переключается внутри инструкции. Результат: все 15 конечных fixture и формула LOCK-INC — **`equal`** полным перебором (эталон — поле fixture, не прогон; тест `the_whole_finite_corpus_is_exhaustive_and_equals_its_set`, `the_seven_lock_and_xchg_fixtures_are_equal_to_their_sets`, `the_lock_inc_counter_is_exact_under_every_schedule`), 0 запрещённых, 0 не покрытых; seed 0..=9999 — то же. Байты корпуса и инструкции не подменялись; список «заблокированных» из теста убран. Данные [`s6-19-litmus-interleaving.json`](../reports/data/stage6/s6-19-litmus-interleaving.json) переписаны прогоном-доказательством: 41 запись S6-19, не относившаяся к заблокированным, не изменилась (сравнено по содержимому), добавлено 27 записей (7 fixture и 7 размеров LOCK-INC × перебор и seed; N=4, K=4 — только seed). Остальные `LOCK`-формы (`LOCK DEC`/`OR`/`ADD`/`AND`/`BTS`) в голом `run` остаются `Unsupported` с опкодом, адресом и байтами в выводе раннера (CLI-тест `a_lock_form_outside_the_admitted_set_is_unsupported_with_the_instruction_and_its_bytes`); корпус их не использует. Не покрыто по-прежнему: параллельные host-потоки и x86-TSO-переупорядочение (S6-36); `LOOP` (интерпретатор его не исполняет: счётчики — тело корпуса, повторённое K раз, множество то же по формуле). Различие с настоящим x86, которое это не закрывает: `LOCK INC` здесь равен `INC` без `LOCK` по результату (обе неделимы); проверка LOCK как *барьера* x86-TSO — параллельный режим, не этот.

Команды: `cargo test -p od-machine --offline --lib -- litmus_interleaving`; прогон-доказательство `OD_S6_LITMUS_OUT=$PWD/docs/reports/data/stage6/s6-19-litmus-interleaving.json cargo test --release -p od-machine --offline --lib -- --ignored litmus_interleaving_proof`.

### S6-19b — публичный загрузчик и `od-runner --stage6-litmus`

Реализовано (2026-11-17, ожидает ревью): публичный API `od-machine` (`LitmusCase`, `LitmusPolicy`, `run_litmus`, `LitmusReport`, `LitmusVerdict`; модуль `crates/od-machine/src/litmus.rs`) поверх драйвера S6-19, флаг раннера (`tools/runner/src/stage6_litmus.rs`), CLI-тест `tools/runner/tests/stage6_litmus_cli.rs`. Контракт: [MACHINE_CONTRACT.md](../specs/MACHINE_CONTRACT.md#s6-19b--публичный-загрузчик-и-флаг---stage6-litmus). Планировщик (`SmpScheduler`, `QuantumPolicy`) наружу не открыт. Чекбокс S6-19 не отмечен (S6-19 готов к закрытию после ревью S6-20: литмусы `equal`).

```text
od-runner --stage6-litmus (--fixture FILE | --corpus DIR |
                           --formula FILE --counter ID --threads N --rounds K)
          [--mode exhaustive|seed] [--seeds A..=B] [--budget SCHEDULES]
          [--quantum Q | --schedule CPU:STEPS,...]
```

- `--fixture` — один конечный fixture `tests/fixtures/guest/stage6/litmus/*.json`; `--corpus` — все `*.json` каталога, кроме `counters-formula.json`, в порядке имён файлов; `--formula` — один счётчик (`LOCK-INC`, `UNLOCKED-INC`, `THREE-INSN-COUNTER`) для N потоков (1…14) и K кругов (тело корпуса K раз, `LOOP` не исполняется).
- По умолчанию `--mode exhaustive` (каждое расписание шагов; не больше `--budget` расписаний, по умолчанию 1 000 000, иначе код 3). `--mode seed`: seed из `--seeds` (по умолчанию `0..=9999`), каждый seed — случайный порядок шагов (SplitMix64), как S6-19. `--quantum Q` (круговой обход по Q шагов) и `--schedule` (явное расписание, по записи на шаг; число шагов каждого потока обязано совпасть с `steps_per_thread`) — один прогон одного случая; с `--corpus` не принимаются.
- Вывод — один JSON-объект на stdout (ключи упорядочены, одинаковые аргументы дают одинаковые байты; времени в выводе нет): `schema` (`od.stage6-litmus-run.v1`), `status` (`ok`/`failed`; при отказе `invalid_input`/`loader_error`/`guest_error` и `error{kind,detail}`), `harness`, `memory_model`, `difference_from_x86`, `exploration` (режим, диапазон seed или лимит), `summary` (`cases`, `equal`, `forbidden`, `not_covered`, `unsupported`, `incomplete`), `cases[]`. Случай: `id`, `source`, `fixture_sha256` (SHA-256 байтов файла fixture или формулы; детерминирован), `vcpus`, `threads` (asm), `steps_per_thread`, `complete_schedules`, `runs`, `observe`, `histogram[]` (`outcome`, `runs`, `frequency`, `first` — расписание (`"0011"`), seed или квант, `in_expected_set`), `expected_interleaving_instruction_atomic`, `forbidden_outcomes`, `not_covered_by_exploration`, `x86_tso_only_outcomes`, `instructions_cut`, `rep_slices`, `incomplete_runs`, `verdict`, `unsupported`.
- `verdict`: `equal` (наблюдённое = эталон fixture), `forbidden` (наблюдён исход вне эталона: дефект), `not_covered` (запрещённых нет, но эталонный исход не достигнут: в полном переборе — дефект, в seed и одиночном прогоне — только покрытие), `unsupported` (интерпретатор не исполняет форму; `unsupported{instruction, bytes, cpu, rip, opcode, reason}`; ничего не запускалось, `runs` = 0, гистограмма пуста; в эталон/формулу это не превращается), `incomplete` (поток не закончил или инструкция разрезана; проверяется выше `forbidden`: незавершённый прогон не считается запрещённым исходом, `forbidden_outcomes` при этом всё равно перечисляются, код выхода 5).
- Коды выхода: **0** — все случаи `equal`, `unsupported` (выбрано: известный пробел интерпретатора — не провал, но и не `equal`; после S6-20 на корпусе S6-05 таких случаев нет, путь проверяется копией fixture с формой `LOCK OR`; в `summary.unsupported` отдельно) либо `not_covered` в seed/одиночном прогоне; **3** — неверные аргументы или полный перебор выше `--budget`; **4** — fixture не прочитан или не разобран (в том числе неизвестный счётчик, N вне 1…14); **5** — `forbidden`, `incomplete`, `not_covered` в полном переборе, ошибка гостя.

- Ограничение `REP`: через публичный загрузчик fixture `REP` не нарезается: каждая инструкция — ровно один шаг (`steps = 1`), `steps_per_thread` это отражает. Нарезка `REP` с известным счётчиком на срезы по 1024 итерации (`L = 1024`) есть только в тестовом эталоне (`rep_case` в `litmus_interleaving.rs`), а не в загрузчике; в корпусе S6-05 `REP` нет.
- Состав вывода и §6: вывод `--stage6-litmus` несёт `fixture_sha256` каждого случая, режим и seed/расписание (`exploration`, `first`). Source revision, runner commit, toolchain, CPU/OS, время выполнения в нём нет (вывод побайтно повторяем), поэтому сам по себе он не evidence-файл §6: эти поля записывает отчёт, прикладывающий вывод.

Результат на корпусе S6-05 (`--corpus`, полный перебор): при срезе S6-19b было 8 `equal` и 7 `unsupported` (LOCK-CMPXCHG-MUTEX, LOCK-XADD, SB-LOCK, SB-LOCK-LOCAL, SB-LOCK-XADD, SB-XCHG, XCHG-MUTEX; LOCK-INC счётчик тоже); **после S6-20 — 15 fixture = 15 `equal`**, счётчик LOCK-INC тоже `equal`; ожидания CLI-теста `stage6_litmus_cli.rs` изменены с «unsupported = 7» на «equal = 15, unsupported = 0» (эталон читается из fixture, не из прогона; гистограммы и число расписаний всех 15 совпадают с `s6-19-litmus-interleaving.json`, проверено тестом). Команды: `cargo test -p od-runner --offline --test stage6_litmus_cli`; `od-runner --stage6-litmus --corpus tests/fixtures/guest/stage6/litmus`; `od-runner --stage6-litmus --fixture tests/fixtures/guest/stage6/litmus/sb.json --mode seed --seeds 0..=99`.

### S6-21 — гостевые доказательства запуска Linux SMP

Для одно-vCPU проверки seed соберите штатный `od-runner`. Пример использует зафиксированное ядро S6-10 из локального каталога этапа 4 и initramfs наблюдения, который собирается из исходников фикстуры.

```sh
profile=stage4a
proof_dir="work/stage6/s6-21-seeded-cli/$profile"
mkdir -p "$proof_dir"
python3 tools/build/build_stage6_smp_initramfs.py --out "$proof_dir/initramfs.cpio"
cargo build --release --locked --offline -p od-runner
kernel=work/stage4/linux-7.0.0-38.38/vmlinuz-7.0.0-38-generic
acpi=tests/fixtures/guest/stage4/acpi_blob/stage4_acpi_blob.bin
nonce=SMPUpObservation20261119
for attempt in first second; do
  report="$proof_dir/seed-$attempt.json"
  target/release/od-runner linux-direct --vmlinuz "$kernel" \
    --initramfs "$proof_dir/initramfs.cpio" --acpi-blob "$acpi" \
    --expected-vmlinuz-sha256 9f55ef7253055a9cf68f8a04323c93dead2fca617386d842fbde9ca7b178b27e \
    --expected-initramfs-sha256 5481c1399df1ebce44316a32a2c29857f596ac7e7b5e2c8af3e93cc4e21a276d \
    --expected-acpi-manifest-hash 2bd690ae0817705b1b128675f9628dd7212fee74ab97c88da3599a1ae8e398f2 \
    --ram-mib 128 --nonce "$nonce" --out "$report" --run --budget 2500000000 \
    --set-cpl0 --cpuid-profile "$profile" --user-mode --vcpus 1 --seed 24301
  python3 tools/build/build_stage6_smp_initramfs.py \
    --verify-report "$report" --nonce "$nonce" --expect-online 1
done
cmp "$proof_dir/seed-first.json" "$proof_dir/seed-second.json"
```

Для проверки с IOAPIC установите `profile=stage4a-apic` в этом рецепте. После проверки nonce и CPU0 строка таймера в гостевом `/proc/interrupts` должна содержать `IO-APIC` и `2-edge`. [Результаты с IOAPIC](../reports/STAGE_6_REPORT.md#s6-21-шаг-2--seed-с-ioapic).

Для прогона на двух vCPU используйте те же ядро, initramfs и хеш устройств. Фикстура S6-21 содержит две записи LAPIC. Замените в команде выше профиль, blob, число vCPU и nonce следующими значениями.

```sh
--cpuid-profile stage4a-apic --vcpus 2 --seed 24301 \
  --acpi-blob tests/fixtures/guest/stage6/smp-init/acpi-2-vcpus.bin --nonce smpBoot20261119A
```

Для серии S6-21 запустите отдельные release-процессы с seed `24301`, `24301` и `24302`. Два разных seed проверяют смену расписания, парный запуск `24301` проверяет воспроизводимость полного отчёта. Для обоих значений используйте 2 500 000 000 инструкций. Измеренные 1,84–1,93 млн инструкций/с на macOS arm64 дают около 22–23 минут на запуск и около 68 минут на последовательную серию. Время считалось от создания stderr до записи итогового JSON, отдельно от сборки. После каждого запуска проверьте `--expect-online 2`. Сравните полный JSON и вывод верификатора для пары `24301`. Для `24302` сверяются условия запуска, гостевой вывод и различия счётчиков. [Данные серии](../reports/data/stage6/s6-21-linux-smp-validation.json).

В двухпроцессорном отчёте `interleaved_scheduler.cpu_stats` содержит retired, режим исполнения, RIP, RFLAGS, GPR, CR3 и EFER каждого vCPU. Поле `stop.retired` содержит суммарное число выполненных инструкций. При остановке на инструкции `interleaved_scheduler.terminal_vcpu` указывает процессор, которому принадлежат регистры и байты в `stop`.

Для зачётной проверки передайте raw JSON `linux-direct` и nonce, с которым стартовал гость.

```sh
python3 tools/build/build_stage6_smp_initramfs.py \
  --verify-report work/stage6/s6-21/boot.json \
  --nonce smpBoot20261119A --expect-online 2 --require-smp-evidence
```

Проверка требует один полный блок `/init`, online CPU `0–1`, согласованный заголовок `/proc/interrupts` и единственную строку ядра `smp: Brought up …, 2 CPUs` перед гостевым блоком. На каждом online CPU хотя бы один из рядов `RES`, `CAL` или `TLB` должен иметь ненулевое значение. В строгом режиме верификатор проверяет весь COM1 на `BUG`, oops, panic, lockup, зависание RCU или задач и `APIC ID mismatch`. Для одно-vCPU наблюдения используйте `--expect-online 1`. [План S6-21](../plans/STAGE_6.md#s6-21-запустить-второй-процессор-в-linux) · [Инвентарь S6-02](../reports/data/stage6/ap-start-inventory.json).

### S6-37 — LinuxDirect на одном рабочем потоке

Rust API `run_linux_direct_board_set_user_mode_threaded` проверяется с прежними ядром, ACPI и initramfs наблюдения из S6-21. Интеграционный тест требует точный бюджет в 2,5 млрд retired, один стартовавший и завершившийся поток, исполнение в CPL3, завершённые системные вызовы и полный блок гостевого `/init`.

```sh
cargo test --locked --offline -p od-machine --lib threaded_linux_
out=work/stage6/s6-37-threaded-linux
mkdir -p "$out"
for quantum in 1024 4096; do
  OD_S6_LINUX_QUANTUM="$quantum" cargo test --release --locked --offline -p od-machine \
    --test stage6_linux_seeded -- --ignored --exact a_vcpu_worker_reaches_real_linux_guest_init --nocapture \
    > "$out/boot-$quantum.log" 2>&1 || exit 1
  python3 - "$out/boot-$quantum.log" "$out/guest-$quantum.json" <<'PY'
import json
from pathlib import Path
import sys

transcript = Path(sys.argv[1]).read_text()
Path(sys.argv[2]).write_text(json.dumps({"stop": {"com1_text": transcript}}))
PY
  python3 tools/build/build_stage6_smp_initramfs.py \
    --verify-report "$out/guest-$quantum.json" --nonce SMPUpObservation20261119 --expect-online 1 \
    || exit 1
done
```

Проверки на 2 и 4 online vCPU и длительные гостевые нагрузки относятся к полной приёмке S6-37. [Отчёт запуска](../reports/STAGE_6_REPORT.md#s6-37--linuxdirect-на-рабочем-потоке-vcpu)

### S6-37 — LinuxDirect с IOAPIC

Запуск Stage4AApic использует те же ядро, initramfs и проверку `/init`, что и запуск с 8259. Гостевой `/proc/interrupts` также должен содержать строку таймера через IOAPIC.

```sh
cargo test --locked --offline -p od-machine --lib threaded_linux_ioapic_
out=work/stage6/s6-37-threaded-ioapic
mkdir -p "$out"
for quantum in 1024 4096; do
  OD_S6_LINUX_QUANTUM="$quantum" cargo test --release --locked --offline -p od-machine \
    --test stage6_linux_seeded -- --ignored --exact a_vcpu_worker_reaches_real_linux_guest_init_through_ioapic --nocapture \
    > "$out/boot-$quantum.log" 2>&1 || exit 1
done
```

Каждый лог проверяется тем же `build_stage6_smp_initramfs.py --verify-report`, что и в опыте с 8259 выше. [Результаты](../reports/STAGE_6_REPORT.md#s6-37--linuxdirect-с-ioapic-на-рабочем-потоке).

### S6-22 — проверка гостевых нагрузок

Для запуска подготовленного ELF соберите отдельный `overlay`. Рецепт сверяет хеши ELF и текущего C-исходника. Сценарий в госте выполняет ELF и печатает те же результаты и проверочный хеш исходника. Без этого параметра сценарий собирает нагрузку штатным GCC внутри гостя. [Офлайн-сборка ELF и хеши](../reports/data/stage6/s6-22-prebuilt-workload.txt).

```sh
python3 tools/build/build_stage6_smp_rootfs_initramfs.py \
  --stage5-initramfs "$stage5_initramfs" --prebuilt-workload "$workload_elf" \
  --out "$overlay"
```

Для статического варианта передайте ELF, собранный с `-static` через GCC 15 из принятого RAW, и закреплённый `bin/busybox` из initramfs этапа 5. После `switch_root` этот BusyBox выполняет гостевую обёртку и applet для хеша исходника. [Параметры сборки](../reports/STAGE_6_REPORT.md#s6-22--сквозная-эталонная-трасса-нагрузок).

```sh
python3 tools/build/build_stage6_smp_rootfs_initramfs.py \
  --stage5-initramfs "$stage5_initramfs" --prebuilt-workload "$static_workload_elf" \
  --prebuilt-busybox "$boot_busybox" --out "$overlay"
```

На macOS arm64 передайте `--rootfs-raw` рабочую копию принятого образа ext4. Runner открывает её на запись с эксклюзивной блокировкой, подключает к PCI/NVMe и добавляет `rdinit=/s6-smp-init`. Для каждого повтора создавайте новую копию образа и указывайте свободный путь отчёта. Установите `kernel`, `overlay` и `accepted_raw` в пути проверенных файлов, а `kernel_sha256` и `overlay_sha256` в ожидаемые хеши ядра и initramfs. Соберите release runner и задайте `budget` по длительности прогона. Для статического пакета на 2 vCPU ядро тратит около 2,4·10⁹ инструкций до старта PID 1, поэтому используйте `--budget 6000000000` (около 50 минут на macOS arm64).

```sh
mkdir -p work/stage6/s6-22-rootfs
run_dir=$(mktemp -d work/stage6/s6-22-rootfs/seeded.XXXXXX)
cp -c "$accepted_raw" "$run_dir/working.raw"
nonce=s6-workloads20261119
target/release/od-runner linux-direct \
  --vmlinuz "$kernel" --initramfs "$overlay" \
  --acpi-blob tests/fixtures/guest/stage6/smp-init/acpi-nvme-2-vcpus.bin \
  --expected-vmlinuz-sha256 "$kernel_sha256" --expected-initramfs-sha256 "$overlay_sha256" \
  --expected-acpi-manifest-hash 94ddada367e48ff19c2b79879797829214b533fa97e4ba20a8128c222e6c615a \
  --ram-mib 128 --nonce "$nonce" --out "$run_dir/boot.json" \
  --rootfs-raw "$run_dir/working.raw" --run --budget "$budget" \
  --set-cpl0 --cpuid-profile stage4a-apic --user-mode --vcpus 2 --seed 24301
python3 tools/build/build_stage6_smp_rootfs_initramfs.py \
  --verify-report "$run_dir/boot.json" --nonce "$nonce" --expect-online 2
```

Проверка сверяет сводку ядра о поднятых CPU, SHA-256 исходника из гостя, nonce, пару процессоров и полный результат пяти нагрузок. Она проверяет весь COM1 на те же ошибки ядра, что и строгая проверка S6-21. Перед завершением гостевой сценарий читает `/sys/devices/system/cpu/online`. Для поточного запуска на четырёх vCPU используйте `--expect-online 4`. Длительность, повторяемость и расход памяти проверяются по критериям отдельного прогона.

### S6-37 — поточный запуск гостевых нагрузок

В команде S6-22 замените `--seed 24301` на `--parallel --quantum 1024 --timeout-s "$timeout_s"`. Установите `timeout_s` в предел времени этого прогона в секундах. Для четырёх vCPU укажите `--vcpus 4`, blob `acpi-nvme-4-vcpus.bin` и `--expect-online 4` у верификатора. Хеш дескрипторов плат на 2 и 4 vCPU одинаков. Для каждого запуска используйте отдельный клон RAW.

В `parallel_scheduler` записаны квант и таймаут. При штатной остановке там также указаны число запущенных и завершившихся потоков и состояние каждого vCPU, а в `stop` записаны общий бюджет и число выполненных инструкций. Если остановку вызвала инструкция, поле `terminal_vcpu` указывает, какому vCPU принадлежат регистры и байты из `stop`. При достижении таймаута планировщик запрашивает остановку, ждёт завершения потоков и возвращает `run_failed` с общим `retired`.

### S6-38 — вычислительная нагрузка гостя

`s6_smp_workloads` делит заданное общее число блоков на соседние непересекающиеся диапазоны. Блок `i` начинает со значения `i + 1` и выполняет 256 раундов сдвигов, XOR и умножения `uint64_t`. Контрольная сумма складывает значения блоков по модулю 2⁶⁴. Один, два и четыре рабочих потока выполняют одинаковый объём работы и проверяют число обработанных блоков и ожидаемую контрольную сумму. Каждый поток закреплён на отдельном разрешённом CPU. [Гостевой исходник](../../guest/linux/tests/s6_smp_workloads.c).

Рецепт S6-22 собирает initramfs с обоими режимами. К команде запуска с RAW добавьте `--s6-compute 4,4097,ec4675d8578a4e14`. Runner передаёт `od.s6_compute=<потоки>,<блоки>,<сумма>` вместе с `rdinit` и `od.nonce`. Без параметра вычислений выполняются пять проверок S6-22. Для однопроцессорного сравнения используйте `--vcpus 1`, `--s6-compute 1,4097,ec4675d8578a4e14` и [однопроцессорный ACPI blob](../../tests/fixtures/guest/stage6/smp-init/acpi-nvme-1-vcpu.bin). Хеш устройств тот же, что у плат на 2 и 4 vCPU. Режим `--parallel` на одном vCPU использует отдельный рабочий поток. [Рецепт упаковки](../../tools/build/build_stage6_smp_rootfs_initramfs.py).

```text
rdinit=/s6-smp-init od.nonce=compute od.s6_compute=4,4097,ec4675d8578a4e14
```

Сверьте контрольную сумму для выбранного объёма до прогонов. Для 4097 блоков независимый расчёт выглядит так.

```python
blocks = 4097
mask = (1 << 64) - 1
checksum = 0
for seed in range(1, blocks + 1):
    value = seed
    for _ in range(256):
        value ^= value >> 12
        value ^= (value << 25) & mask
        value ^= value >> 27
        value = (value * 0x2545f4914f6cdd1d) & mask
    checksum = (checksum + value) & mask
print(f"{checksum:016x}")
```

После прогона проверьте параметры, порядок маркеров и online CPU в гостевом отчёте. Число потоков в `--compute` задаётся отдельно от размера платы в `--expect-online`.

```sh
python3 tools/build/build_stage6_smp_rootfs_initramfs.py \
  --verify-report "$report" --nonce compute --expect-online 4 \
  --compute 4,4097,ec4675d8578a4e14
```

Для многопоточной серии используйте 1, 2 и 4 потока при соответствующем числе vCPU. Для цены простаивающих vCPU используйте один рабочий поток при каждом числе vCPU. Границы сбора времени по часам хоста и CPU-времени VM задают `OD_S6_38_BEGIN` и `OD_S6_38_END`. Подготовка потоков и компиляция идут перед `BEGIN`. Интервал включает освобождение барьера, вычисления, проверку привязки и завершение потоков. Сверка суммы идёт после `END`. В сравнение входит прогон с `OD_S6_38_COMPLETE`, ожидаемым nonce и точным результатом. Объём 4097 блоков использован для проверки корректности. Для замеров отдельно калибруйте объём и применяйте правила повторов, разброса и окружения. [Методика замеров](BENCHMARKS.md#сравнительный-протокол) · [Локальная проверка](../reports/data/stage6/s6-38-compute-package.txt).

К вычислительному запуску добавьте `--s6-timing`. Поле `compute_timing` указывает результат сбора. При `status=sampled` сравнивайте `host_elapsed_ns` и `host_process_cpu_ns` только после успешной проверки `--verify-report --compute`. Границы — моменты публикации завершающего перевода строки BEGIN и END в COM1. CPU-время суммируется по всем потокам процесса runner. Пары `begin_wall_bounds_ns` и `end_wall_bounds_ns` ограничивают момент каждого чтения CPU-часов двумя монотонными отсчётами. `host_elapsed_ns` равен разности середин этих интервалов. Незавершённые, повторные и перепутанные маркеры оставляют отчёт без длительности.

### S6-43a — cross-modifying code на двух vCPU с JIT

Проба проверяет два vCPU на одноинструкционном профиле JIT. A пишет код и публикует сигнал. B читает сигнал, в сериализующем варианте исполняет CPUID и затем запускает новую форму X. Эталон CPL0 использует те же байты гостя. [Отчёт](../reports/STAGE_6_S6-43a_2026-11-18.md).

| Проверка | Повторы | Что должно быть |
| --- | --- | --- |
| быстрая форма (`cargo test -p od-host --offline --lib -- s6_43a`) | три протокола: 600 сигналов (чередование) и 2000 сигналов (`run_host_threads`) на протокол | после сигнала B исполняет только новые байты (`stale 0`, `wrong 0`); регистры, RAM и записи данных равны интерпретатору; изменяемая инструкция исполнена нативно до записи и после неё в каждом цикле (иначе прогон не засчитывается), доля интерпретатора записана |
| длинная форма (release, `#[ignore]`) | 2 000 000 сигналов на протокол (6 000 000 всего); не меньше 10 000; число меняет `OD_S6_43A_CYCLES` | то же |

```text
cargo test --release -p od-host --offline --lib -- --ignored s6_43a_long_parallel_run --nocapture
```

Цепочка G-XMC использует правила порядка S6-40. В предыдущей пробе с CLD контроль `weak-host-ordering` дал 0 устаревших исходов, а мутация сверки поколения и байтов обнаруживалась host-wait протоколом. Эти исторические результаты приведены в отчёте.

### M1c — focused turbo litmus gates

The accepted narrow generated-code evidence is MP and SB on `Tso` turbo: 10,000
rounds per litmus (20,000 total), independently reviewed. The command used for
that focused slice was:

```text
cargo test -p od-machine --offline --lib generated_tso_message_passing_and_store_buffering_litmus -- --nocapture
```

The independently reviewed run used the earlier focused version of that test,
containing MP and SB only. The current expanded body, with 15 ordinary fixtures
at 10,000 rounds each, passed in the full `od-machine --lib` rerun. The post-injection rerun passed 2,958/2,958 in 118.54 seconds; its log is
`work/s7-32/smp/m1c-checks/test-machine-post-injections.txt`. The earlier full
rerun passed 2,953/2,953 in 124.01 seconds (`test-machine-rerun.txt`). Final
retained-c7 verification passed `cargo test -p od-machine --lib --offline`:
2,969 passed, 0 failed, 24 ignored in 117.43 seconds (log in local artifact `work/s7-32/smp/m1c-checks/final-test-machine.txt`, absent from this checkout).
`cargo check --workspace --all-targets --offline` also exited 0
(log in local artifact `work/s7-32/smp/m1c-checks/final-cargo-check.txt`, absent from this checkout); format, layout,
and diff checks exited 0. This is the latest full-library result. The earlier 20,000-round
MP/SB review remains the independently reviewed narrow slice; it does not imply
that the expanded body received that same test-specific review. These host tests
exercise generated turbo code on shared RAM and check outcomes against the
fixture's x86-TSO set. They do not prove all x86 ordering behaviors or a Windows
guest run.

Reviewed focused runtime checks also passed for a generated self-loop kick,
both XMC publication protocols (100,000 publications each), remote PTE
invalidation, split LOCK across a 16-byte boundary and a page boundary, and the
CPL3 differential module (64/64). A/D coverage consists of guest-level
concurrency stress plus a separate deterministic stale-walk test; neither
guarantees that a particular CAS-conflict interleaving occurred. Focused
commands:

```text
cargo test -p od-machine --offline --lib remote_code_write_kicks_a_peer_out_of_a_generated_self_loop -- --nocapture
cargo test -p od-machine --offline --lib xmc_guest_flag_cpuid_shared_step_and_call_observe_100k_publications -- --nocapture
cargo test -p od-machine --offline --lib xmc_guest_flag_peer_kick_without_cpuid_observes_100k_publications -- --nocapture
cargo test -p od-machine --offline --lib remote_pte_publish_flag_and_guest_invlpg_load_the_new_frame -- --nocapture
cargo test -p od-machine --offline --lib split_lock_across_sixteen_byte_and_page_boundaries_has_exact_sums -- --nocapture
cargo test -p od-machine --offline --lib ad_bits_guest_walk_races_peer_clear_and_dirty_set -- --nocapture
cargo test -p od-machine --offline --lib ad_helper_rejects_a_stale_pte_and_preserves_peer_dirty -- --nocapture
cargo test -p od-machine --offline --lib tso_turbo_parts_require_parallel_mode_for_multiple_vcpus -- --nocapture
```

The split-lock/code-watch interaction previously reproduced a stochastic
revocation timeout with odd epochs 7, sequence 16, and a five-second deadline.
The reviewed fix scopes the active epoch to the whole `TurboEngine::run`,
including its initial, internal, and final drains. The drain after `run`
returns is outside the epoch, as is the interpreter split-lock gate. The engine
reports `TurboExit::RevocationTimeout`, converted to host
`FirmwareBoardError::CodeWatchRevocationTimeout`; an already retired quantum
prefix is retained. Five focused exact-sum **split-lock** runs passed in
1.23–1.31 seconds. The general LOCK-counter test also passed its focused run
and the single full `od-machine --lib` run; its exact-sum result was not repeated
five times. The focused general LOCK-counter command was:

```text
cargo test -p od-machine --offline --lib generated_tso_locked_counters_have_exact_sums_on_two_and_four_threads -- --nocapture
```

The complete `od-machine --lib` rerun passed
2,953/2,953 in 124.01 seconds (baseline: 112 seconds); full `od-runner` passed
in 740 seconds and `od-x86-runner` passed. `od-host` first hit 17
`PermissionDenied` errors in sandbox NAT setup, then passed when rerun outside
the sandbox. These are test-duration and functional results, not a performance
improvement claim.

The ACPI application in `firmware_boot_smoke.py` also exercises CPUID's
`__cpuid(1)` wrapper, which contains valid `4c 87 c3` (`XCHG R8, RBX`). Before
the fix, this application failed identically on the M1b baseline and M1c:
their bounded firmware execution profiles did not admit this existing qword
register form. A narrow firmware-only qword register-XCHG admission fix in
`od-isa` was independently reviewed; its focused test passed 1/1. The final
release-runner ACPI case returned exit 6 with reason `EFI_STOP 0x21` after
6,580,429 retired instructions, and the full smoke command passed:

```text
python3 tests/system/firmware_boot_smoke.py
```

The script exited 0.

Because M1b baseline and M1c failed at the same existing instruction before
the narrowly scoped profile repair, this was a preexisting firmware-profile
gap, not a turbo regression. Smoke is passed; the final golden and Linux
functional results are recorded below.

The optimized REP differential gate also passed in release mode: CPL0 and CPL3
forms both matched the general step (2/2 tests; test time 0.31 seconds after a
4 minute 34 second build). Command:

```text
cargo test -p od-machine --release --lib rep_string_forms_match_the_general_step --offline
```

The retained log is `work/s7-32/smp/m1c-checks/rep-release.txt`.

#### Linux, golden, and W48 functional evidence

The final release-runner S6-21 Linux check passed its N=1 control (exit 0,
verified one online CPU) and all three N=2 runs: seed 24301 twice and seed
24302 once. Each N=2 report retired exactly 2.5 billion instructions; strict
`--require-smp-evidence` verification passed for all three. The repeated 24301
JSON/verification outputs were byte-identical (report SHA-256 prefix
`cb4bc3a9…`); the 24302 report SHA-256 prefix is `e71c607a…`. The in-process
parallel `stage6_smp_probe` tests passed 3/3, and the serial `parallel_run`
tests passed 44/44.

The final-runner golden comparisons both returned `GOLDEN: MATCH`: G100
(100 million instructions) and G3200 (3.2 billion instructions). The final W48
N=1 Relaxed and TSO runs each retired 48 billion instructions across 972,754
quanta and ended with `budget_exhausted`. `compare_windows.py` exited 0: COM1,
framebuffer, and stop snapshot matched, and the report had 316 paths with zero
differences. Artifacts are under
`work/s7-32/smp/m1c-checks/w48-{relaxed,tso}/`; comparison output is
`work/s7-32/smp/m1c-checks/w48-compare.txt`.

The `wrun-det.sh` wrappers exited 1 after the runner produced complete
artifacts because sandboxed `/usr/bin/time -l` could not read
`sysctl kern.clockrate` (`Operation not permitted`). The reported 118/116-second
elapsed times were collected under concurrent workload and do not form a valid
performance ratio. No speed claim follows from them.

The release long-litmus gate passed in three independent processes. Each ran
`generated_tso_litmus_long_stress` over 15 fixtures with 1,000,000 rounds per
fixture: all three processes exited 0, each reported 1/1 tests and zero
forbidden outcomes. Durations were 412.20, 411.99, and 410.76 seconds. Command:
`cargo test --release -p od-machine --offline --lib generated_tso_litmus_long_stress -- --ignored --nocapture`.
Logs:

```text
work/s7-32/smp/m1c-checks/litmus-long-a.txt
work/s7-32/smp/m1c-checks/litmus-long-b.txt
work/s7-32/smp/m1c-checks/litmus-long-c.txt
```

M1c sensitivity is mutation-only; its results do not describe production
behavior. Run the feature-gated tests with:

```text
cargo test -p od-machine --offline --lib --features turbo-weak-order turbo_weak_order_sensitivity_reports_forbidden_outcomes_and_checks_barriers -- --nocapture
cargo test -p od-machine --offline --lib --features turbo-nonatomic-lock turbo_nonatomic_lock_sensitivity_reports_lost_counter_updates -- --nocapture
```

The final feature-enabled rerun observed 0 forbidden MP outcomes in 100,000
rounds. The measured MP iterations were warmed generated TLB hits, with zero
helper reads/writes, slow exits, or TLB fallbacks. This is **inconclusive
sensitivity evidence** on that host, not proof that the weakened mapping is
correct or a required positive witness. The non-atomic LOCK mutation lost 33
of 40,000 expected updates with two vCPUs and 6,549 of 80,000 with four vCPUs.
These counts are nondeterministic mutation results, not production behavior;
they confirm that the lost-update mutation remains detectable. Final logs are
`work/s7-32/smp/m1c-checks/sensitivity-weak-final.txt` and
`work/s7-32/smp/m1c-checks/sensitivity-nonatomic-final.txt`.

This command identifies the expanded ordinary-litmus test body that passed in
the full `od-machine --lib` rerun above. Its result is evidence for the runtime
gate; the separate MP/SB run remains the independently reviewed narrow slice:

```text
cargo test -p od-machine --offline --lib generated_tso_message_passing_and_store_buffering_litmus -- --nocapture
```

The Stage 6 long stress gates also passed: `parallel_probe_many_runs` with
2,000 runs (1/1, 14.17 seconds), `stop_in_the_middle_many_runs` with 1,000 runs
(1/1, 12.95 seconds), and `wake_up_many_rounds` with 50,000 rounds (1/1,
2.73 seconds). All three processes exited 0; logs are
`work/s7-32/smp/m1c-checks/stage6-{par,stop,wake}.txt`.

**M1c timing update (2026-12-01).** The valid W48-only retry ran at `nice = -5`
with the preserved M1c runner: Relaxed 104.114 s and TSO 105.856 s (TSO/Relaxed
1.0167). Their reports matched: 48 billion retired, `budget_exhausted`, 316
report paths and 0 differences. The earlier 118/116 s wrappers remain invalid
as a ratio because they exited on the sandbox `sysctl kern.clockrate` check.
W48 did not run the performance candidate described below, so its elapsed times
are not a candidate-versus-baseline comparison.

The final retained-c7 W48 pair also ran at `nice = -5`: Relaxed 74.848890125 s,
TSO 80.339291875 s, ratio 1.073353 (+7.335%). Both runs retired 48 billion
and stopped with `rc=5` at the budget. After absolute-path normalization,
`compare_windows.py` exited 0: COM1, framebuffer, and stop matched; 316 report
paths had zero differences. This is the final-c7 Relaxed/TSO order-cost result,
not a candidate-versus-M1b result and not a speed claim. Measurements are in
`work/s7-32/smp/m1c-checks/w48/m1c-w48-{relaxed,tso}-c7final/measurement.json`;
comparison: `work/s7-32/smp/m1c-checks/w48/compare-c7final.txt`.

The first Interleaved warm-reinstall candidate was compared on K3200 against
the preserved M1c runner in two alternating rounds at `nice = -5`. Old M1c
medians were 3.923/3.892 s; candidate medians were 3.554/3.538 s. Both rounds
passed the functional comparison. The candidate recovers about 9% versus old
M1c, but remains about 4–5% slower than the fresh M1b reference at 3.391 s, so
ISSUE-687 stays open. Against M1b, the candidate still has elevated counters:
`helper_writes` 277,980 → 424,434, `leaf_drops` 15,603 → 28,917,
`wtlb_flushes_tables` 17,511 → 30,836, and `general_steps` 825,638 → 838,944.
The matching deltas in general steps, leaf drops and table write-TLB flushes
indicate that another source of table-watch churn remains; it is tracked for a
separate candidate and is not fixed by this reinstall optimization.

The focused warm-reinstall microbenchmark and its exact scope are recorded in
[ISSUE-687](../KNOWN_ISSUES.md#issue-687). Its improvement is limited to that
synthetic cached-block path. The S6-21 Linux probe, G100/G3200 goldens, W48
functional equality, expanded ordinary litmus, release long litmus, and listed
Stage 6 long stress gates passed as described above. The final parallel-cycle
performance measurement belongs to M1d. Functional M1c verification is accepted.
The K3200 `<2%` regression gate failed: retained c7 is +2.63%/+2.57% slower than
M1b in two rounds with disjoint ranges. The user explicitly waived this gate for
M1c closeout and authorized recording the regression and proceeding with the M1c
commit/J2 transition. ISSUE-687 remains open, and J2 must target this K3200
regression; no speed claim is made.

**M1c REP temporary-walk candidate (2026-12-01).** In `Interleaved`, the
temporary source and destination walks used by REP now use `fast_translate`;
`Parallel` retains stabilized walks and full revocation behavior. The walks are
kept local to the REP operation rather than installed in the persistent lookup
cache. The focused regression rewrites the destination PTE between REP calls
and checks `Relaxed`, `Tso`, and `Parallel`; additional checks cover a
destination alias of the page table, REP table-alias rejection, translated-code
stores, PDE dirty-bit behavior, TSO element fences, general-step parity, and
partial progress. Sol review accepted the production delta and the added alias
test.

The same-mode release microbenchmark used five separate ordinary-user
`nice = -5` processes, each with 2,048 iterations × 9 repetitions. Across
processes, the median was 594 ns/call for candidate 1 and 565 ns/call for
candidate 2 (about 4.9% lower); per-process ranges were 572–607 and 545–575
ns/call. The diagnostic samples showed one fewer table write-TLB flush per
sample (2 to 1); leaf drops and helper writes were zero in both. This synthetic
warm REP result does not establish an end-to-end improvement. The separate
candidate 2 runner is staged at
`work/s7-32/smp/m1c-checks/perf-candidate2/od-runner-m1c-perf-candidate2`,
SHA-256 `33cf4a2f598b0e4d1edf337dbf7826f2224ec8fd52c8f8506741cbbe7498780b`.
Two alternating K3200 rounds measured candidate 1 at 3.554236/3.562905 s and
candidate 2 at 3.502992/3.528186 s. Functional reports, COM1 and NVRAM
matched in both comparisons. Candidate 2 improves about 1.0–1.4% against
candidate 1, but remains roughly 3–4% slower than the fresh M1b reference at
3.391 s; ISSUE-687 remains open.
Candidate 2’s first-round counters moved near the M1b baseline relative to
candidate 1: `helper_writes` 424,434→277,967, `leaf_drops` 28,917→15,603,
`wtlb_flushes_tables` 30,836→17,513, `general_steps` 838,944→825,638,
`code_writes` 108,664→95,350, and `tlb_fills` 1,638,345→1,491,259. This is
consistent with reduced REP-related walk churn, though aggregate counters do
not attribute every individual event to REP.

**Rejected M1c active-epoch candidate (2026-12-01).** A reviewed prototype
entered `CodeWatchQuantum` only for `Parallel`; focused checks covered exact
0/2/4 epoch counts across Interleaved→Parallel→Interleaved runs, watched-code
replacement, revocation coalescing/acknowledgement, concurrent registration,
and split-lock boundaries. The release short-quantum comparison used five
ordinary-user `nice = -5` processes, each 4,096 calls × 9 repetitions. The
across-process medians were 306 ns/run for candidate 2 and 305 ns/run for the
prototype; within-process ranges overlapped substantially. This 1 ns (about
0.3%) difference did not confirm a speedup, so the production and test-only
prototype changes were reverted before a runner or K3200 comparison. Raw
process results and the reproduction command are in
`work/s7-32/smp/m1c-checks/perf-candidate3/active-epoch-microbenchmark.md`.

**M1c candidate 4: Interleaved A/D snapshot fast path (2026-12-01).** For
`Interleaved`, `apply_ad` skips a live PTE check only when that walk snapshot
already has the required A/D bits. Missing bits still use the existing live
Acquire load, compatibility check and bounded AcqRel CAS merge; `Parallel`
always revalidates, including saturated snapshots. Focused checks passed for
Interleaved preset and cold A/D snapshots, a Parallel saturated-A/D snapshot
followed by peer PTE remap, the existing stale-PTE/peer-dirty test, and REP
dirty-bit preservation for a shared 2 MiB PDE. Sol review accepted the
production change and benchmark harness.

The same-mode helper microbenchmark ran five ordinary-user `nice = -5`
processes, each with 262,144 four-entry walks × 9 repetitions. Preset-A/D
process medians were 5.503/5.735/5.519/5.481/5.523 ns/walk for candidate 2
and 4.437/4.650/4.430/4.491/4.577 for candidate 4. Across-process medians
were 5.519 and 4.491 ns/walk (18.6% lower); process-median ranges did not
overlap. The cold-A/D control medians were 6.618/6.713/6.486/6.539/6.489 and
6.494/6.757/6.494/6.608/6.497 ns/walk; those ranges overlap and show no
meaningful cold-path change. Raw elapsed values and batch ranges are in
`work/s7-32/smp/m1c-checks/perf-candidate4/ad-helper-microbenchmark.md`.

Two alternating K3200 rounds functionally matched reports, COM1 and NVRAM.
Candidate 2 measured 3.553474/3.483866 s; candidate 4 measured
3.476326/3.466065 s, about 0.5–2.2% faster than candidate 2. The fresh M1b
reference median was 3.389380 s (range 3.383–3.427 s); candidate 4 ranges were
3.436–3.501 s and 3.443–3.501 s, disjoint from that baseline range. Candidate
4 remains about 2.3–2.6% slower than the M1b median, so ISSUE-687 remains open.
Runner:
`work/s7-32/smp/m1c-checks/perf-candidate4/od-runner-m1c-perf-candidate4`,
SHA-256 `3f0176c06eff72c6f4d27aba5ed8af69cf23cf42a0a13acb198f74de2a03ec3b`;
built with `cargo build -p od-runner --release --offline` using workspace
release settings (fat LTO, one codegen unit).

#### M1c candidate 5: skip duplicate table-watch registration

`fill_fast` now uses the caller's stabilized walk to get the leaf table in
Interleaved mode and skips its repeated `watch_tables` pass. The pending-journal
drain, rewalk and comparison remain in place; Parallel retains the original
watch-registration path. Sol review accepted the production change and test
harness. Focused checks passed for pending watched-write draining and remapped
table registration, table-alias refusal, 2 MiB PDE dirty-bit preservation,
Parallel sibling write-TLB revocation and the generated TSO litmus.

Five release benchmark processes ran as the ordinary user at `nice = -5`, each
with 262,144 scalar `mem_helper` calls × 9 alternating batches. Across-process
medians for candidate 2/candidate 5 were 47.403/40.258 ns per read and
56.349/48.743 ns per write. The per-process batch ranges were disjoint in all
ten comparisons. Full raw measurements and reproduction command:
`work/s7-32/smp/m1c-checks/perf-candidate5/scalar-helper-microbenchmark.md`.

Two alternating K3200 rounds functionally matched reports, COM1 and NVRAM.
Candidate 4 measured 3.511017/3.520103 s; candidate 5 measured
3.498664/3.491149 s. The fresh M1b reference median was 3.398810 s (range
3.379–3.434 s); candidate 5 ranges were 3.480–3.520 s and 3.460–3.538 s,
disjoint from the baseline range. Candidate 5 remains 2.72–2.94% slower than
the M1b median, so the `<2%` gate is still unmet and ISSUE-687 remains open.
Runner: `work/s7-32/smp/m1c-checks/perf-candidate5/od-runner-m1c-perf-candidate5`,
SHA-256 `836b8d4413dae2dd052bf3ef000f622bf04cfd62ad8739828b4a888e76f35ad0`;
built with `cargo build -p od-runner --release --offline` using workspace
release settings (fat LTO, one codegen unit).

#### M1c scoped profile and candidate 6

Six alternating K3200 pairs plus two pilots were sampled with `/usr/bin/sample
PID 3 1 -mayDie` immediately after process launch. Each exact 3.2-billion-step
run used ordinary UID at `nice = -5`; each 3-second early sample covers roughly
85–88% of the 3.4–3.5-second run. `register_code_pages` accounted for 1.24% of
self and 2.02% inclusive samples (275 inclusive samples, 218 under `code_for`);
`code_watch_for` added 0.794 percentage points. Candidate 5 recorded 3.825
million cached reinstalls. Native Rust symbols are visible, while generated
JIT PCs appear as `???`; absent M1b frames may be due to inlining/LTO. Treat this
as directional hotspot evidence, not causal attribution or an end-to-end speed
claim. Raw profile: `work/s7-32/smp/m1c-checks/profiling/session.json` and its
`.sample` files.

Candidate 6 attempted a direct single-page `register_code_page` call in the
Interleaved cached-reinstall branch, keeping Parallel and multipage callers on
their existing paths. Sol accepted the production change, a mode-transition
watch-invalidation test, and the benchmark. Five ordinary-user release
processes at `nice = -5` measured 2,048 warm reinstalls × 9 alternating pairs.
Across-process medians were 387.594 ns/reinstall for the wrapper and 384.989 ns
for the direct call (2.605 ns difference); per-process ranges overlapped in all
five pairs. At 3.825 million reinstalls this projects to about 10 ms, below the
~24 ms remaining gate gap and ~6.5 ns/reinstall threshold. Candidate 6 was
reverted; no runner or K3200 comparison was produced. This result does not
confirm a speedup. Raw benchmark: `work/s7-32/smp/m1c-checks/perf-candidate6/single-page-code-watch-microbenchmark.md`.

#### M1c candidate 7: reuse cached code-watch ownership

On an Interleaved cached block hit, candidate 7 removes the repeated
`register_code_pages` call. The existing block already owns its code watch;
invalidation and cache drop remove blocks before clearing that bit. Initial
compilation/registration, Parallel, singles, crossings, multipage paths and
`note_leaf_ref` behavior remain unchanged. Sol accepted the production change,
test-only baseline override and benchmark. Focused tests cover leaf-table write
followed by cached reinstall and a pending code/DMA write, remapping the fetch
to another physical code page, code-page/leaf-table alias with reinstall and
cache-reset watch clearing, and Parallel code-write invalidation.

Five ordinary-user release processes at `nice = -5` measured 262,144 warm
reinstalls × 9 alternating pairs. Across-process medians were 378.701 ns for
the old registration path and 371.647 ns for cached ownership, saving 7.054 ns
per reinstall. Process medians all favored the candidate by 6.339–7.652 ns;
batch ranges were disjoint in four of five processes and narrowly overlapped
in one. At 3.825 million cached reinstalls, this projects about 27.0 ms; this
is a focused projection rather than an end-to-end timing result. Raw protocol:
`work/s7-32/smp/m1c-checks/perf-candidate7/cached-code-watch-ownership-microbenchmark.md`.

Two alternating K3200 rounds functionally matched. M1b measured
3.298171/3.292683 s; candidate 7 measured 3.384804/3.377179 s, +2.63%/+2.57%
with disjoint ranges, so the `<2%` gate remains unmet. An adjacent candidate
5/7 comparison measured 3.401130/3.402347 s with overlapping ranges, giving no
robust end-to-end advantage. Candidate 7 is retained as a narrow safe
simplification supported by the focused microbenchmark; no K3200 speedup is
claimed and ISSUE-687 remains open. Runner:
`work/s7-32/smp/m1c-checks/perf-candidate7/od-runner-m1c-perf-candidate7`,
SHA-256 `622efc0b61844964830cf3bcce999123f82aa6deb3e9fd0fcf1c167991eedeea`;
built with `cargo build -p od-runner --release --offline` using workspace
release settings (fat LTO, one codegen unit).

#### Rejected M1c candidate 8: aligned RAM word pairs

Candidate 8 replaced the dynamic base adjustment with a 16-byte-aligned pair
of `AtomicU64` cells. `lead`, guest extent, and access semantics were intended
to remain unchanged. Sol reviewed the production delta and benchmark. Focused
checks passed across all 16 leads, the final qword in the extent, and an
in-range 16-byte compare-exchange. The paired release microbenchmark called
non-inlined width-8 `RamStorage::operand_ptr` directly, with five ordinary-UID
processes at `nice = -5`, nine alternating pairs per process, and 262,144
lookups per pair. Candidate 8 was slightly slower: process medians were
1.090206–1.091957 ns versus 1.078922–1.079082 ns for a 4 KiB backing, and
1.094978–1.102131 ns versus 1.079559–1.081146 ns for a 2 MiB backing. This
pointer-only benchmark excludes region lookup and `fast_translate`.

Production release disassembly confirmed four base-alignment instructions were
removed from `ram_only_page_host_ptr`, with region lookup, range, and guest
alignment checks retained. Despite that structural reduction, one alternating
K3200 c7/c8 pair at `nice = -5` matched reports, COM1, and NVRAM but was slower
for c8: c7 median 3.350427 s (range 3.343715–3.387650 s); c8 median 3.430197 s
(range 3.428285–3.539273 s). Candidate 8 was reverted; candidate 7 remains.
There was no reverse-order pair or W120 run. Raw samples, exact assembly, and
runner hashes: `work/s7-32/smp/m1c-checks/perf-candidate8/candidate8-rejected.md`.

#### Rejected M1c candidate 9: reuse the stabilized cold-fetch walk

The prototype reused the already stabilized initial walk on a successful
Interleaved fast-fetch miss, retaining table/code-watch registration, A/D and
leaf-reference work while skipping two repeated translations. Parallel and
fallback/crossing paths were unchanged. Sol accepted the production delta and
test-only benchmark fixture. The fixture returned an uncached RDTSC stub after
translation, watch and A/D preparation, before compile/cache insertion, so each
timed call remained a cold `code_for` miss without growing the code arena.

Five ordinary-user release processes at `nice = -5` ran 262,144 calls × 9
alternating pairs. The pre-compilation fetch-preparation medians (old/candidate)
were 115.371–115.987/45.503–46.502 ns per call for 4 KiB pages and
102.311–103.110/41.306–41.634 ns per call for 2 MiB pages. An untimed
diagnostic entry per path confirmed fast translations 3→1, page-pointer
resolutions 15→5 and 12→4 respectively, no stabilization retries, equal A/D
and code-watch state, and no block-cache growth. This isolates translation and
watch preparation; it excludes JIT compilation and is not a full-workload
performance result. The initial invalid fixture attempt is retained separately
under `invalid-initial-run/` and is not timing evidence. Protocol and logs:
`work/s7-32/smp/m1c-checks/perf-candidate9/protocol.md`.

Two alternating K3200 rounds functionally matched. Round 1 measured c7/c9
medians 3.392780/3.353430 s. Round 2 measured c9/c7 medians 3.391390/3.389610 s;
the c9 range was 3.351–3.523 s and the full-run ranges overlapped. The second
round showed no advantage, so candidate 9 was reverted and no end-to-end
speedup is claimed. The separate runner is retained for evidence at
`work/s7-32/smp/m1c-checks/perf-candidate9/od-runner-m1c-perf-candidate9`,
SHA-256 `3ef01fd5c7ccac77afb35a0871f88a6aa37f90e8b6464629f9064efb2654df57`.
ISSUE-687 remains open.

#### Rejected M1c candidate 10: fold allocation bias into the prefix

Candidate 10 retained the `Vec<AtomicU64>` allocation and folded its 0/8-byte
alignment bias into `lead`; allocation sizing still used the original guest
lead and kept the spare cell. Scalar accesses and page-pointer resolution
therefore addressed the same bytes as candidate 7. Both 16-byte primitives
checked the computed host pointer alignment. Sol accepted the production
change. Focused `ram_storage::tests` passed 14/14, including all 16 guest leads,
old/new pointer equivalence, allocation extent, byte-image equivalence, qword,
CAS/RMW/failed CAS and final byte; the existing 16-byte CAS test passed 1/1.

Production release disassembly removed the four dynamic alignment instructions
from `ram_only_page_host_ptr` while retaining region lookup, bounds, and guest
alignment checks. Two alternating K3200 rounds at ordinary UID and `nice = -5`
matched reports, COM1, and NVRAM. Candidate 7/c10 medians were 3.382596/3.422349
s in round 1, and 3.381097/3.423364 s in round 2. Candidate 10 was 39.753 and
42.267 ms slower respectively; round 1 sample ranges were disjoint, with a
narrow overlap in round 2. Candidate 10 was reverted; no W120 run was made.
Raw timing reports, per-run logs, exact assembly, and runner hashes:
`work/s7-32/smp/m1c-checks/perf-candidate10/candidate10-rejected.md`.

#### M1c injection ledger

A passing normal-path test and a mutation test are separate evidence. This ledger
records 14 planned cases: five caught memory mutations, seven caught JIT/STOP
mutations, one passing TSO-interleaved negative API gate, and one caught REP
structural mutant. The structural emitter checks and the runtime weak-order
witness are reported separately. Results are recorded in
`work/s7-32/smp/m1c-checks/injections/memory/REPORT.md`,
`work/s7-32/smp/m1c-checks/injections/memory/results.md`,
`work/s7-32/smp/m1c-checks/injections/jit/results.md`, and the REP trace logs
listed below.

| # / plan | Injected defect | Focused normal-path check and status | Mutation execution and observation | Next step |
|---|---|---|---|---|
| 1 / M1c-1 | Flip the `A`/`R` opcode bit in `LDADDAL`. | A64 local assembler fixture passed. | **Caught structurally:** exact emitted words differed; exit 101. JIT result 01. | No additional mutation work; retain assembler fixture and result log. |
| 2 / M1c-2 | Permit `Tso` on an interleaved engine. | `tso_turbo_parts_require_parallel_mode_for_multiple_vcpus` passed the negative API check. | **Passed negative API gate; N/A as a source mutant.** | Keep this API invariant covered; do not count it as a source-mutant catch. |
| 3 / M1c-3 | Emit `STR` instead of `STLR` for a TSO store. | `tso_scalar_sse_and_fence_templates_emit_expected_barriers` passed. | **Caught structurally** in the actual JIT emitter; expected `STLR X9, [X13]` was missing (JIT result 03a). Separately, the broader weak-order runtime feature observed 0 forbidden MP outcomes in 100,000 rounds: **inconclusive**, not a hardware witness. The run used warmed generated TLB hits with no helper, slow exit, or fallback (`sensitivity-weak-final.txt`). | Keep structural-byte and runtime evidence distinct; retain source mapping rationale. Do not claim a weak-order witness or correctness from 0/100k. |
| 4 / M1c-3 | Remove REP outer fences and weaken REP element atomicity (`turbo-no-rep-fence`). | Production concurrent generated REP MOVSD MP had forbidden=0/10,000 (`rep-mp-default.txt`). Deterministic actual-path test `tso_rep_movsd_keeps_outer_fences_around_atomic_elements` passed and checks before-fence → atomic elements → after-fence. | **Caught structurally; Sol trace review accepted.** Normal and mutant logs: `rep-trace-normal.txt`, `rep-trace-mutant.txt`; the mutant fails the ordering assertion. Separately, `turbo-no-rep-fence` MP had forbidden=0/100,000 and reported the sensitivity fallback (`rep-mp-no-rep-fence.txt`): **inconclusive**, not a hardware witness. It is compound, scoped to isolated unwatched RAM, relaxes element atomicity, and omits generation/Release metadata; it does not test generation-based snapshots. | Keep the test assertion scoped to actual REP ordering; do not attribute generation/snapshot validation to the diagnostic mutant. |
| 5 / M1c-3 | Replace A/D update CAS behavior with `fetch_or`. | `ad_helper_rejects_a_stale_pte_and_preserves_peer_dirty` passed. | **Caught:** assertion failure, memory mutation 3c. | No additional mutation work; retain the deterministic stale-PTE test and log. |
| 6 / M1c-4 | Use `LDADDL` without acquire (`A`) for LOCK ADD. | `tso_locked_templates_match_general_step_and_emit_ordered_lse` passed. | **Caught structurally** in actual JIT emitter; ordered `LDADDAL` was missing (JIT mutation 04a). | Retain exact LSE emission check and result log. |
| 7 / M1c-4 | Implement TSO LOCK CMPXCHG with `ldr`/`str` instead of an atomic. | `generated_tso_locked_counters_have_exact_sums_on_two_and_four_threads` passed. | **Caught:** mutant count 1,985 vs 2,000; JIT mutation 04b. This is CMPXCHG evidence, separate from the `INC` sensitivity run. | Retain the exact counter check and result log. |
| 8 / M1c-4 | Execute a misaligned LOCK in an LSE template rather than exiting before it. | `split_lock_across_sixteen_byte_and_page_boundaries_has_exact_sums` passed. | **Caught:** mutant process received SIGBUS (signal 10); JIT mutation 04c. | Retain both boundary cases and result log. |
| 9 / M1c-5 | Replace parallel `CMPXCHG16B` with a separate read/write pair. | `cmpxchg16b_is_atomic_and_failed_comparisons_write_back` passed. | **Caught:** assertion failure, memory mutation 5a. | Retain atomic primitive check and result log. |
| 10 / M1c-5 | Check write permission after the `CMPXCHG16B` read-first walk. | `cmpxchg16b_is_atomic_in_parallel_and_interleaved_modes` passed. | **Caught:** assertion failure, memory mutation 5b. | Retain W-bit checks and result log. |
| 11 / M1c-6 | Omit the kick-byte check in the generated lookup stub. | `generated_native_stop_kick_is_bounded_and_budget_control_is_finite` passed. | **Caught:** mutant took 25,326,916 ns, exceeding 1,000,000 ns; JIT mutation 06a. | Retain the bounded STOP test and result log. |
| 12 / M1c-6 | Let `rdtsc_helper` extend a run while the kick byte is set. | `rdtsc_helper_does_not_extend_a_stopped_run` passed. | **Caught:** mutant helper returned 23, expected -1; JIT mutation 06b. | Retain the STOP guard test and result log. |
| 13 / M1c-7 | Read code bytes before peer revocation acknowledgement. | `code_snapshot_is_taken_after_peer_revocation_acknowledgement` passed. | **Caught:** assertion failure, memory mutation 7a. | Retain the pre-ack snapshot test and result log. |
| 14 / M1c-7 | Stop servicing the local revocation inbox while waiting for peer acknowledgement. | `active_engines_service_mutual_revocations_while_both_wait` passed, including 10,000 mutual waits. | **Caught:** assertion failure, memory mutation 7b. | Retain the bounded mutual-wait test and result log. |

The non-atomic LOCK mutation separately lost 33 of 40,000 updates with two
vCPUs and 6,549 of 80,000 with four vCPUs. These nondeterministic results cover
the `INC` path only; they do not stand in for the CMPXCHG or CMPXCHG16B catches.
The REP hardware feature run's 0/100,000 is also inconclusive: structural
before-fence/elements/after-fence evidence is the accepted fallback, not a
positive hardware observation. These mutation checks make no performance claim.

The non-atomic LOCK mutation was separately observed to lose 33 of 40,000
updates with two vCPUs and 6,549 of 80,000 with four vCPUs. This is a
nondeterministic lost-update sensitivity result for the tested `INC` path only;
it does not establish sensitivity for CMPXCHG or CMPXCHG16B. No positive
sensitivity result is claimed for unrun injections.

The weak-order run produced no forbidden MP witness on this host, so it is not a
positive observation of the mutation. Per the M1c sensitivity rule, the
0/100,000 result is recorded with its warmed-hit-path limitation and the
source-based D3 mapping rationale ([ADR-0024, D3](../decisions/ADR-0024-windows-smp-turbo.md#решение-d3-порядок-памяти-в-коде-turbo--c1-с-проверкой-выравнивания)); the separate non-atomic LOCK mutation supplies the required lost-update sensitivity control. This satisfies the planned fallback for a host that does not observe a weak-order witness, without claiming that the weakened mapping is correct.
Revocation protocol tests (6/6, including 10,000 mutual waits and the
five-second timeout) and `PhysicalMemory` tests (39/39) remain accepted unit
evidence, not substitutes for those gates. No acceleration claim follows from
these functional checks.

## J2-0: M1c diagnostic profile

The diagnostic release runner was built from M1c commit `6c4a674` plus the
reviewed instrumentation diff; runner SHA-256 is
`e013b0c5829ee7e576d295629eb300c65c44bb58fa36c42f17727a38303643dd`. Both
profiles ran as an ordinary user with verified `nice = -5`. The N=1 workload
used Windows ROM minor 16; N=2 used the distinct M1b i10 ROM minor 17. Their
wall times are not comparable. Inputs and raw evidence were kept in the local directory `work/s7-32/jit/j2/base/`, which is absent from this checkout. The profile summary (`work/s7-32/jit/j2/base/profile-summary.md`) is also a local artifact absent from the checkout.

N=1 W120 completed in 525.393 s with profiling and samples enabled, exit
`budget_exhausted`: 119,996,596,710 retired instructions plus 3,403,290 HLT
wakes reached the 120-billion budget; device errors were zero. The two valid
samples contained 49,707 and 47,004 observations. Diagnostic counters recorded
751,392,318 lookup collisions, 619,106,774 empty slots, zero same-RIP cases,
and 6,598,022,072 repeated watched-frame visits. `code_for` inclusive samples
were 25.9% and 34.3% in the two sample windows. These are profile-window
shares, not full-run averages or causal cost measurements.

N=2 used the Interleaved path and produced two valid 60-second host samples at
elapsed 600 and 18,000 seconds. `single_for` inclusive share was 63.7% and
71.2%; `fast_translate` 28.0% and 32.4%; `ram_only_page_host_ptr` self share
24.0% and 28.2%; `watch_tables` self share 8.8% and 10.0%. The full W120 was
stopped after these samples under the user's authorization because the
remaining run was not needed for immediate J2a selection; there is no final
N=2 TurboStats. An earlier N=2 loader rejection (`handoff_minor_max=16`) ended
in 0.007 s before guest execution and is not profiling evidence. Interleaved
SlowProfile wall gaps include peer-vCPU work, so they do not establish
exclusive per-vCPU costs. Neither profile establishes a J2 speedup or that
J2-0's full W120 gate passed. The exact evidence and limits are recorded in local artifacts `work/s7-32/jit/j2/base/profile-summary.md` and `work/s7-32/jit/j2/base/diagnostics.md`; both are absent from this checkout.

## 6. Evidence and failure handling

Every run records: fixture and corpus SHA-256; test ID; source revision; runner commit; compiler/toolchain and flags; mode; CPU model, OS and thread count; iteration count; seed or explicit schedule; elapsed time; histogram; and exit/result status. Physical-x86 evidence goes in `docs/reports/data/stage6/`; temporary logs and binaries stay under ignored `work/stage6/`.

On a forbidden outcome, set/status mismatch, crash, or timeout: stop the gate, retain the raw output and exact input, and report the smallest reproducible fixture. Do not turn a forbidden result into noise, average it away, update expected outcomes from the run, or claim a pass after a later clean retry. A retry is additional evidence and must keep the first result.

The expected litmus corpus and its own TSO/SC enumerator are S6-05. S6-08's runner implementation, Linux regression tests, and full-corpus calibration are complete. The calibrated full physical run is S6-09; parallel-mode sensitivity is S6-36 (implemented, awaiting review; see "S6-36" above).


## J2a: table-watch memo

Ограниченный срез J2a table-watch memo завершён после независимого ревью.
Сопоставимые K3200 серии не выявили разрешимого изменения времени; короткая
серия N=2 c даёт ограниченное локальное свидетельство без общего вывода об
ускорении. Часть причин пустых слотов остаётся неизвестной, ISSUE-687 открыта;
итоговая матрица всего J2 ожидает выполнения. Длинный N=2 W120 с ожидаемой
длительностью свыше восьми часов пропущен по разрешению пользователя, не пройден;
более короткий N=1 W120 при необходимости допустим для финальной приёмки J2.
`graphify update .` завершился с кодом 0 после изменений кода.

`cargo test -p od-machine --offline table_watch_memo` проверяет реальные
попадания, DMA remap после смены наблюдаемой таблицы и переход роли leaf →
upper с последующими PDE remap, а также операции самого memo. Результаты
коротких K3200 и Windows N=2 серий, отпечатки и ограничения приведены в
[отчёте J2a](../reports/S7-32-J2A-TABLE-WATCH.md). AP в измерительной серии N=2 оставался в `WaitForSipi`; эта серия не
подтверждает работу двух активных vCPU. Отдельные адресные Parallel проверки
двух активных vCPU и их границы описаны в отчёте. W120 прототипа не запускался.


## J2a: двухпутевой lookup

Полный `cargo test -p od-machine --lib --offline` после обновления golden
прошёл: 2976 passed, 0 failed, 24 ignored; первоначальный запуск обнаружил
устаревший word-count эталон stub. Тесты `two_way_lookup` на Relaxed и TSO
проверяют guest state при двух
коллизиях, вытеснении третьим RIP, DMA-коде во втором way, leaf remap и CR3.
Инъекция пропуска инвалидации второго way обнаружена по гостевому RAX в
Relaxed; отдельная инъекция TSO не выполнялась. Дополнительные тесты CPL,
reinstall и memo не гарантируют их размещение во втором way. Измерения K3200,
N=2/100M и W48-det, данные и ограничения описаны в [отчёте](../reports/S7-32-J2A-LOOKUP.md).
N=2 AP оставался в WaitForSipi; W120 не выполнялся, итоговая матрица J2
и прямой M1b gate остаются открытыми.

## J2b: граница RDTSC при owned clock

На базе J2a `1281bda` сравнили прежнюю границу с вариантом без выделения
`Vec<bool>` в board charge: W48-det ABBAAB, по три запуска на сторону,
медианы 76,633 и 76,221 с, диапазоны 73,868–80,492 и 76,176–77,568 с.
Все функциональные отпечатки и бюджет 48 млрд совпали; nice −5, UID 501.
Перекрытие диапазонов и смена знака пар не подтверждают ускорение, поэтому
production-код не менялся. Безопасный слитый переход отложен: на целевом
Windows сценарии одновременно есть NVMe и журнал CR0, а строгие gates
экспериментального прототипа закрывают оба случая. Детали измерения,
независимого ревью и незакрытых проверок — в
[отчёте J2b](../reports/S7-32-J2B-OWNED-CLOCK.md); открытая проблема —
[ISSUE-746](../KNOWN_ISSUES.md#issue-746). W120 для J2b не запускался.

## J2c: HLT и простой

W48 из J2b не содержит HLT, поэтому текущий J2a runner проверен также на
исторических J1 Windows входах: 18 023 HLT wake, но 45-секундный sample
не разрешил подэтапы HLT. Адресный N=1 Owned-clock PIT/PIC fixture дал
1 999 998 wake и короткий профиль; `idle_to` занимает 2,57% inclusive
синтетического цикла. Кандидат со стековым `WakeView` прошёл 87 адресных
тестов и сохранил проверяемое CPU/PIC/clock состояние, но две неполные
ABBAAB серии (суммарно по четыре валидных запуска на сторону) имеют
перекрывающиеся диапазоны, без подтверждённого выигрыша. Он не принят;
код main не менялся. Ограничения, входы, sample и времена — в
[отчёте J2c](../reports/S7-32-J2C-HLT.md); незакрытый performance пункт —
[ISSUE-747](../KNOWN_ISSUES.md#issue-747). W120 J2c не запускался.

## J2d-d1: FS/GS загрузки

Семь постоянных дифференциальных тестов проверяют выбранные byte MOV и legacy
FS/GS MOV, нативное выполнение, смену базы между повторными входами и двумя
состояниями vCPU на одном блоке, SWAPGS, fault и page boundary, CPL3/AM∧AC,
tracked watch/A/D и fallback адресации 0x67. Они сравнивают гостевое состояние
и RAM с общим шагом. Тёплый GS-heavy микросценарий прошёл ABBAAB; это не
результат Windows и не измерение cold JIT. Методика и сохранённые данные —
[отчёт](../reports/S7-32-J2D-D1-FS-GS.md), открытая граница измерений —
[ISSUE-748](../KNOWN_ISSUES.md#issue-748).

## J2d-d2: MXCSR

Тринадцать адресных дифференциальных тестов проверяют flat/GS `LDMXCSR` и
`STMXCSR`, их разные условия CPUID, актуальное FP-состояние при смене vCPU,
ошибки и приоритеты, CPL3/AM∧AC, reserved bits, TSO, ширину записи, code/PTE
watch и однократность MMIO. Измерительный corpus отдельно сравнивает полное
FP/RAM/report состояние с общим путём. Границы и данные — в
[отчёте](../reports/S7-32-J2D-D2-MXCSR.md).

## J2d-d4: IRETQ отложен

Новый шаблон IRETQ не добавлен: J2-0 N=1 показывает оценку около 3,384 с
после выходов за профилированный запуск, а статическое исследование не нашло
узкой безопасной границы без повторной реализации семантики возврата. Это не
A/B-оценка ускорения; новые runtime-тесты и W120 не запускались. Данные и
условия возможного продолжения — [отчёт](../reports/S7-32-J2D-D4-IRETQ.md),
[ISSUE-751](../KNOWN_ISSUES.md#issue-751).

## J2: ограниченная итоговая приёмка и граница M1d

На кодовой базе `b661bb0` golden N=1 G100/G3200 совпал; итоговые K3200 и
W48-det серии проверены независимо. W120 N=1 имеет только три валидных
base/new/new запуска и не является завершённой сравнительной серией; N=2/2p
W120 с ожидаемым временем более 8 ч пропущен по разрешению пользователя.
Узкая interleaved fixture с активным AP прошла два одинаковых turbo run против
интерпретатора; полный Windows W48-2i на финальной J2 базе отдельно не повторялся. Полные границы и передача в M1d — [отчёт](../reports/S7-32-J2-FINAL.md),
[ISSUE-752](../KNOWN_ISSUES.md#issue-752); историческая [ISSUE-687](../KNOWN_ISSUES.md#issue-687)
остаётся открытой. Условный переход к M1d не превращает пропуски в PASS.

## M1d core: ограниченная проверка параллельного Windows-пути

Параметры `--cpu-loop unified --guest windows --vcpus 2 --parallel` выбирают
отдельный поток на vCPU и `Tso` для Turbo. Синтетическая фикстура запускает AP
через INIT/SIPI, проверяет общий результат LOCK ADD, Fixed IPI в обе стороны,
HLT и завершение потоков. Дополнительные тесты проверяют отказ неподдерживаемых
устройств и согласованность записи IA32_TSC после начисления времени. При
естественном завершении runner читает диагностический JSON только после join
всех потоков; для `VmSnapshot::take_parallel` во время выполнения по-прежнему
нужен `stop_all` и действительное `StopProof`.

Это частичная веха, а не приёмка M1d: на момент core-среза D9 ещё не был
подключён к Turbo и D11 не был интегрирован; Windows W48-2p, AP CPL3, Setup и сравнение скорости не
проверены. Значение D10 50 мкс предварительное, без сравнения производительности.
Команды, результаты, границы отказов и ограничение проверки мутации —
[отчёт M1d core](../reports/S7-32-M1D-CORE.md); [ISSUE-742](../KNOWN_ISSUES.md#issue-742)
остаётся открытой.


## M1d D11: кеш границ AP

В параллельном quantum AP ответ LAPIC повторно используется только при совпадении
поколения IRQ и счётчика обращений к устройствам. Публикация поколения следует
за изменением APIC и предшествует native STOP и пробуждению; чтение предшествует
синхронизации CR8 и опросу вектора. При записи CR8, MMIO и сбросе TPR через
IA32_APIC_BASE ответ или readback обновляется. BSP и пути без поколения сохраняют
прежний консервативный опрос. Кеш живёт только в пределах одного quantum.

На локальной ветке D11 с `CARGO_BUILD_JOBS=2` и `--offline` прошли
`cargo check -p od-machine --all-targets`, `cargo fmt --all -- --check`,
`git diff --check` и 58 тестов `irq_source::tests` с feature
`lock-wait-metrics`. Отдельные тесты с той же feature подтвердили отсутствие
дополнительных APIC locks при 100 тихих инструкциях против 10, завершение quantum
после MMIO записи таймера, peer ICR/kick и выбор вектора на следующей границе,
а также доставку через IDT и EOI после прогрева кеша в полном AP quantum.
Проверены отказ IF, STI shadow, CR8 и гонка события во время опроса.

Ревью Sol high принято после исправления сброса TPR через APIC_BASE. Полная
доставка после прогрева проверена интерпретатором; тот же сценарий на нативном
Turbo отдельно не проверялся. Windows W48-2p, итоговые временные замеры и
критерии M1d остаются открытыми; утверждений об ускорении нет.


## M1d-6: устройства, частичная проверка

Локальные fixture-тесты `od-machine` проверяют запись doorbell NVMe из AP
Windows quantum, завершение Identify Controller через общую RAM до следующего
quantum, доставку MSI-X Fixed logical обоим LAPIC и Lowest Priority отдельно
BSP и AP, а также Startup через TPM CRB из AP quantum. Отдельный тест запускает
два Windows worker и проверяет вывод каждого через общий насос UART. Это
проверки модели, не загрузка Windows. AP NVMe и TPM исполняются
интерпретатором; эти тесты и UART fixture выполняются на macOS ARM64, на
других хостах при отсутствии тестовой JIT-области они пропускаются. В исходном срезе зависимость TPM от зеркала времени D9 ещё не проверялась;
контролируемая проверка добавлена в разделе M1d-3 ниже. Полный сценарий
хранения, интерфейса и TPM в Windows 2p не проверен.

`--framebuffer-every` в 2p учитывается в сроках квантов и общем hint D9;
пересёкший срок поток после начисления времени захватывает кадр. Снятие
сериализовано по порядку сроков и не удерживает замок часов. Пиксели могут
быть «рваными», если другой vCPU пишет одновременно; режим, изменившийся при
копировании, пропускается. Метаданные времени и retired относятся к моменту
захвата срока. Пропущенные интервалы объединяются; в idle между настоящими
пробуждениями сохраняется первый срок, затем интервалы объединяются до wake.
Сам срок кадра не создаёт пробуждение гостя. Финальный снимок выполняется после
join. CLI fixture 2p записывает два поколения, отдельные тесты покрывают сроки
квантов, idle и порядок метаданных; это не прогон Windows.
Полная приёмка M1d и Windows 2p остаются открытыми (ISSUE-742).


## M1d-3: проверка интеграции параллельного времени

В Windows N > 1 parallel используются зеркало времени и общий floor TSC;
RDTSC продолжает квант до срока и начисляет 1000 нс за каждое чтение. Запись
IA32_TSC фиксирует смещение относительно того же floor после начисления.
Для корректного отказа при переполнении разрешено узкое исключение из плана
§4.12/§14.11: в `od-isa` добавлены fallible host-входы чтения времени для
CPL0/CPL3. Ошибка останавливает host до изменения регистров, RIP и retirement;
существующие infallible wrappers и архитектурная семантика ISA сохранены.
Это архитектурное решение согласовано пользователем для D9.
Проверки Windows quantum охватывают несколько чтений, per-vCPU offset, границу
срока после тика и отказ при переполнении для generic и Turbo; отдельный тест
домена проверяет happens-before на 100 000 синхронизированных обменов. Гостевой
Windows 2p Turbo ping-pong также выполнил 100 000 обменов. В отдельном тесте
внешняя запись таймера во время длинного кванта будит спящий AP: vector был
поставлен на 1 000 997 нс при сроке 1 000 000 нс и тестовом Q_par=4096;
это один результат, а не общая граница для внешнего arm. При arm во время уже
работающего кванта ранее выполненные RDTSC могут ещё не быть начислены общим
часам; они начисляются одной порцией после кванта. В полном наборе получено
deadline=7 156 288 нс, posted=8 066 099 нс: +909 811 нс, а время запуска AP
хостом отслеживается отдельно. Числа согласуются с накопленными тиками, но
точный prefix кванта в логе не сохранён. Для этой fixture с одним работающим
BSP, петлёй RDTSC/JMP и Q=4096 тест сохраняет проверку ограниченной задержки:
4096 нс retired + ceil(4096/2) × 1000 нс = 2 052 096 нс на один квант.
Это граница конкретного сценария, не всех конфигураций и не точность
произвольного внешнего arm; при нескольких работающих vCPU суммы незачтённых
интервалов могут отличаться. Детерминированные тесты отдельно проверяют срок,
установленный заранее (до одного RDTSC-тика плюс retirement), и arm после
накопления тиков, где прежние 4096 нс недостаточны. Они не моделируют полную
гонку двух работающих vCPU. Стресс проверяет 20 000 уведомлений при
конкурентных arm/cancel/rearm.

Инъекция без проверки срока привела к пяти retirement вместо трёх в тесте
границы. При отключённом `fetch_max` гостевой ping-pong не завершился за 60 с:
AP рано перешёл в HLT, BSP продолжал ждать; точная причина HLT отдельно не
наблюдалась, поэтому это не доказательство конкретного нарушения порядка TSC.
Проверка внешнего arm прошла 20 последовательных повторов. TPM CRB использует
зеркало в 2p, а контролируемый тест проверяет время команды и диагностического
журнала, включая возврат к обычному источнику после снятия зеркала. Runner
снимает зеркало после join всех worker-потоков.

Windows W48-2p и сравнение скорости не выполнены; эти проверки остаются
открытыми для последующего этапа.

## M1d-7/9: параметры предварительных замеров

Параллельный Windows (2 и 4 vCPU; имена переменных исторические) принимает
`OD_WINDOWS_2P_SPIN_US=0|20|50|200`; без переменной остаётся предварительное
значение 50 мкс. `OD_WINDOWS_VCPU_QOS=default|user-interactive`
позволяет отдельно сравнить QoS потоков vCPU на macOS; без переменной класс
потока не меняется. Неверные значения отвергаются до запуска vCPU. Проверены
разбор параметров, установка и чтение QoS в потоке, а также завершение всех
потоков при ошибке установки. Оба переключателя предназначены для A/B на
одном бинаре. Экспериментальная `OD_WINDOWS_2P_QUANTUM=4096|65536`
меняет квант параллельного Windows (2 и 4 vCPU); без неё используется 4096, и
неверное значение отклоняется. Проверен разбор, значение по умолчанию и область применения;
исполнение Windows с 65 536 этой проверкой не подтверждено. Выбор кванта,
spin и сохранение QoS в итоговой конфигурации требуют замеров M1d-9 и проверок;
утверждения об ускорении пока нет.

## M1d-2: стресс Windows 2p Turbo (частичные данные)

На macOS/ARM64 release-тест `windows_parallel_exchange_1000_runs` выполнил
1000 запусков синтетической Windows-профильной фикстуры за 1,76 с после сборки:
каждый запуск стартует AP через INIT/SIPI, выполняет 200 общих LOCK ADD,
обменивается тремя IPI в каждую сторону и заканчивается HLT. Проверены значения
счётчиков обработчиков, очистка IRR/ISR после EOI, компиляция Turbo для обоих
vCPU и join обоих потоков. Циклы LOCK здесь последовательны; это не тест
конкурирующих RMW и не запуск Windows. Команда:

```sh
CARGO_BUILD_JOBS=2 cargo test --release -p od-machine --offline --lib windows_parallel_exchange_1000_runs -- --ignored --nocapture
```

Для повторного выделения тестовых MAP_JIT-областей фикстура освобождает общее
отображение после уничтожения последней части. Итоговый release-прогон с
`lock-wait-metrics` прошёл все шесть выбранных тестов за 10,93 с. В том числе
1000 остановок внутри 100-раундового обмена проверили неизменность счётчиков,
retired и часов при остановке, снимок по актуальному подтверждению и отказ снимка
после resume; после продолжения проверены обработчики, EOI, HLT и join. Пропуски
окончания обмена повторяются; тайм-аут остановки считается ошибкой. Отдельный
тест прогревает работающий AP на TSO Turbo, проверяет отсутствие захватов APIC
на участке гостевого прогресса, затем отправляет IPI из другого потока и проверяет
выполнение обработчика IDT и EOI. Он также проверяет число инструкций Turbo и
отсутствие смены кванта во время тихого участка.

Native kick заканчивает квант и создаёт новый IRQ hook: поэтому эта интеграционная
проверка сама не доказывает инвалидирование ответа внутри прежнего hook. Его
отдельно проверяет `irq_epoch_invalidates_warm_ap_cache_after_peer_ipi` на
итоговом release-бинаре с метриками. Проверка
`generated_code_cache_key_includes_memory_order` прошла на том же итоговом
release-бинаре. Тест без смены epoch не запускался как отдельный
исходный мутант. Команда итогового прогона:

```sh
CARGO_BUILD_JOBS=2 cargo test --release -p od-machine --offline --lib --features lock-wait-metrics windows_parallel_ -- --include-ignored --test-threads=1 --nocapture
```

После изменения кеширования IRQ отдельно проверены шесть регрессий Turbo:
`cr8_writes_next_to_rdtsc_with_and_without_the_fast_transition`,
`diagnostic_counters_count_their_events`,
`rdtsc_with_the_fast_transition_counts_the_refusals_like_the_general_step`,
`relaxed_turbo_words_match_two_way_baselines`,
`tso_scalar_sse_and_fence_templates_emit_expected_barriers`,
`two_way_lookup_dispatch_eviction_and_dma` — каждая прошла изолированно с
`cargo test -j 2 -p od-machine --offline --lib <имя> -- --test-threads=1`.
Тест `rdtsc_helper_does_not_extend_a_stopped_run` дополнительно проверяет
возврат на границу и следующий опрос некешируемого источника после публикации
IRQ для обычного и parallel RDTSC. Это unit-проверка границы, не отдельный
интеграционный тест механизма native kick.

## M1d: состояние интеграции и приёмки (2026-12-02)

D9, D10 и D11 интегрированы в Windows 2p; проверенные синтетические
сценарии, устройства и 1000-повторные stress-прогоны описаны выше. Ранние
упоминания неподключённого D9 и отсутствующего D11 относятся к моменту
core-среза. Чистый итоговый W48-2p и проверка §13.3 после исправления ожидаются. Пропуск W120-2p
с прогнозом свыше 8 ч разрешён пользователем и не является PASS; сравнения
вехи Setup и окончательного выбора spin/QoS нет. Результаты фиксированного
бюджета не заменяют замер вехи. [ISSUE-742](../KNOWN_ISSUES.md#issue-742)
остаётся открытой.

## REP message passing: завершение теста

После зависания полного набора M1d тест `generated_rep_movs_message_passing_obeys_tso`
запрашивает остановку worker при любом unwind координатора; общий deadline раунда — 30 секунд.
Первый вариант с бюджетом 64 000 000 инструкций дал в полном наборе отдельный сбой
ожидания READY; текущий тест вновь использует `u64::MAX`, без пауз в измеряемом окне.
Отдельная finite-budget fixture проверила `Kick` в гостевом polling loop load/test/jz.
Проверяются `Slow` и RIP завершающего HLT; барьер запуска удалён,
гостевой READY сохраняет порядок публикации. Адресный прогон после изменения прошёл:
10 000 раундов, запрещённых исходов 0, вызовов REP helper 10 002. До конкурентных
раундов оба vCPU по очереди прогревают polling backedge и полный путь до HLT; один вызов
helper относится к этому прогреву, ещё один — к первому диагностическому конкурентному
раунду. Проверяется, что после прогрева блоки не компилировались заново. Причина исходного
выхода координатора не установлена; повтор полного набора и диагностика при повторении —
[ISSUE-758](../KNOWN_ISSUES.md#issue-758).

Команда адресной проверки (результат наблюдался в выводе команды, отдельный лог не сохранён):

```sh
cargo test -p od-machine --lib --offline turbo::tests::smp::turbo_litmus::generated_rep_movs_message_passing_obeys_tso -- --exact --nocapture
```

В S8-24 Windows Setup в 2i зафиксировал `ProcessorCount: 2` и `NoIssue`
для `CpuCores`. Запись относится к реальной установке с отключённым для
сравнения CompactOS. Отдельный след SIPI в этом прогоне отсутствует после
таймаута host; машинное наблюдение старта AP ранее получено в M1d.
[Отчёт S8-24](../reports/STAGE_8_REPORT.md#s8-24-первый-сквозной-срез-автоматическая-установка-до-первого-входа).

В следующем полном прогоне `2i` (`s8-24-full-2i-no-wall.AJeq6CHH/s824`)
`stop.json` зафиксировал vCPU 1 в Long64/CPL0, исполняющий код `ntkrnlmp`
при попытке перезагрузки Windows Setup. Для CPU-06 это прямое машинное
наблюдение работы AP. Точное событие INIT/SIPI наблюдалось ранее в M1d.
[Отчёт S8-24](../reports/STAGE_8_REPORT.md#s8-24-первый-сквозной-срез-автоматическая-установка-до-первого-входа), [ISSUE-786](../KNOWN_ISSUES.md#issue-786).

## M1d: политика наблюдения IRQ по режиму

Для N=1 и 2i восстановлено прежнее поведение J2: при наличии счётчика доступов
последний ответ сохраняется для перехода Turbo, даже если источник не
объявляет стабильность. Повторно использовать ответ вместо опроса можно только
при выполнении контракта стабильности или epoch и совпадении счётчика и epoch;
без счётчика ответ не удерживается. В parallel нестабильный источник без epoch
не сохраняет ответ и повторно опрашивается. Источникам не присваивается новая
глобальная гарантия стабильности.

Восстановление N=1/2i сохраняет ранее принятое ограничение: клонируемые host
handles могут менять устройства извне, и историческое допущение эксклюзивного
исполнения при таком конкурентном изменении само по себе не гарантирует
своевременного наблюдения IRQ на быстрой границе. Оно не распространяется на
новый parallel режим; расширенная гарантия для внешних изменений N=1/2i этой
правкой не подтверждается. Замеры и итоговые проверки после правки уточняются.

### D11: регрессия допуска Turbo и исправление

Источнику Windows BSP без стабильности/epoch прежняя версия D11 не оставляла
последний ответ; `polled=None` ограничивал Turbo бюджетом в одну инструкцию.
Механизм и политику по режимам фиксирует [отчёт M1d](../reports/S7-32-M1D-CORE.md#регрессия-допуска-turbo-после-d11).
Семь адресных тестов прошли после исправления, включая N=1 Windows source и
строгий repoll в parallel; N=1 fixture с IF=0 не доказывает IRQ arrival, HLT
wake или RDTSC fast-transition на Windows chain. Мутация не запускалась.
Три W48 (N=1, 2i, 2p) прерваны с внутренним exit 143 и неполными отчётами;
это отвергнутая диагностика, а не приёмка или замер. Чистый W48 и полный
набор после правки ожидают итога.

### BSP: составной epoch параллельного источника

В parallel `NoIrqSource` объявляет неизменный пустой ответ; обёртка источника
передаёт его контракт, а источник BSP публикует epoch своего LAPIC только
если источник платы стабилен между обращениями к устройствам. Неизвестный
асинхронный источник платы остаётся без cache contract. Счётчик доступа для
BSP подключается только при действительном составном epoch; отдельная
оптимизация проверки таймера остаётся AP-only. Это не объявляет все источники
платы стабильными.

После изменения прошли восемь адресных тестов (каждый 1/1): пустой источник,
BSP stable/async и IPI, гонка IPI во время poll, настоящий wake sink → BSP
kick со ScopedBoardSource, многоинструкционный BSP Turbo, AP epoch, CR8 и
`parallel_guest_tsc_ping_pong_100k` (0,64 с при прежнем deadline 60 с). Логи
`/private/tmp/m1d-bsp-epoch-<имя теста>.log`; workspace check —
`/private/tmp/m1d-bsp-epoch-check.log`. Один успешный ping-pong не объясняет
предыдущий интермиттирующий тайм-аут и не закрывает ISSUE-754. Реальная
Windows и производительность этим набором не подтверждены.

### Исправление конкурентных idle-frame проверок

В полном наборе при synthetic wake на 10 нс вместо ожидаемых кадров
`[(3, 0), (10, 0)]` получены `[(3, 0), (6, 0), (10, 0)]`: отметка первого
кадра была локальной для `idle_check`, а во время callback другой вызов мог
переоткрыть её. Состояние перенесено в общий observer и синхронизировано
владельцем часов; оно сбрасывается по подтверждённому wake/startup/NMI или
гостевому прогрессу, а не по самому kick или device-only drain.

Детерминированная fixture удерживает callback кадра на 3 нс и запускает
перекрывающийся `idle_check`: тот достигает synthetic wake на 10 нс без кадра
на 6 нс. Эта fixture не подтверждает отдельный переход Halted → Running
реальным IRQ и его reset. Прошли 5 адресных тестов: новый overlap, прежний
idle frames, frames quantum, sleep wake и idle arbiter recovery; логи
`/private/tmp/m1d-idle-frame-<имя теста>.log` и
`/private/tmp/m1d-frame-overlap.log`. Workspace check прошёл; полный набор
после правки ожидает повторения. Независимое Sol high ревью принято.

### Исправление fixture запуска AP

BSP в синтетической Windows SMP fixture после INIT/SIPI ожидает отдельный Fixed
ready IPI через `STI; HLT`, не расходуя общий бюджет в цикле ожидания. AP
посылает ready после входа в long mode; последующий трёхраундовый обмен IPI
сохранён, бюджет 100 000 не увеличен. Нативный тест и 30/30 повторов прошли;
сверка с interleaved прошла. Sol high ревью принято. Это исправление fixture,
а не подтверждение загрузки реальной Windows.


### Телеметрия первого SIPI в parallel

`cargo test -p od-machine --offline --lib sipi_telemetry_samples_serialized_retirements_and_absence` проверяет вектор AP, счётчик сериализованных инструкций при параллельном работающем BSP и отсутствие значений у BSP и AP без SIPI. Поля runner `first_sipi_vector` и `first_sipi_retired` следует интерпретировать согласно [контракту](../specs/SMP_CONTRACT.md): неучтённые параллельные кванты не входят в значение. Прогон сам по себе не является доказательством Windows W48 или W120.

`--acpi-out` в unified boot сохраняет содержимое ACPI/FACS reservation этой машины после остановки гостя. Файл — сырой снимок, не признак успешной инициализации ACPI: для §13.3 необходимо отдельно проверить подписи, контрольные суммы и содержимое MADT/DSDT. Режим с `--fv-app acpi` по-прежнему требует успешного завершения приложения. Проверка `unified_acpi_output_does_not_invent_uninitialized_tables` подтверждает, что неинициализированная область не получает фиктивную RSDP.


### Короткий Windows 2p probe с SIPI и ACPI telemetry

ROM17 SHA-256 `bad57870fc9dc94e76dc2dc8419b4ab593a49f5a945dc07bb78c105c3a82e985`,
runner `work/s7-32/smp/m1d/od-runner-telemetry` SHA-256
`54aeec1a13ed4861dcfaf2172c9dced402b5a694fd7bd72d3ea14cd363a4fac3`.
В `work/s7-32/smp/m1d/acpi-unified-short-54ae/` сохранены отчёт и снимки одного
запуска: бюджет и retired 100 млн, квант 4096, exit 5, `status=error`,
`exit=budget_exhausted`. AP без SIPI и retired; итог анализатора
`INCOMPLETE / FAIL`. Запуск диагностический, `compatibility_result=false`.

Снимок `acpi.bin` размером 65 536 байт имеет SHA-256
`09f847c94e0a1ba56ed551f1b68f71294ca15ae60a7d8307c5541f1aade167fe`.
Анализатор этого же запуска отметил PASS для RSDP, XSDT, FADT → DSDT, MADT,
контрольных сумм, включённых LAPIC CPU 0/1 и IOAPIC ID 2. В DSDT CPU0/CPU1
проверены поиском известных байтовых последовательностей, без разбора AML
namespace. CPUID evidence к этому запуску анализатор не привязал.

Два прежних W48-2p Q=4096/65536 на `af31a880…` прерваны exit 143 после
3680/3065 с из-за отсутствовавшей отчётной телеметрии; это не PASS. Новый W48
guard отклонил до запуска из-за выполнявшегося Linux runner. Эти наблюдения не
являются сравнением скорости, W48 ожидает выполнения.

Финальные fmt, workspace check, layout и Graphify после telemetry прошли.
`od-machine --lib` (4 test threads) — 3045 passed, 0 failed, 27 ignored,
276,15 с; время не сопоставимо с другими прогонами. Полный `od-runner` —
1148 passed, 0 failed, 5 ignored, 33 test targets. Логи:
`work/s7-32/smp/m1d/od-machine-full-telemetry-threads4.log`,
`work/s7-32/smp/m1d/od-runner-full-telemetry.log`.


### Итоговая функциональная серия S6-21 на runner af31

Закреплённый до telemetry runner SHA-256
`af31a880b1e4613d259b2c4c4d1b8eadbb7092047e80b2f710d389b3edd769e8`
прошёл четыре последовательных Linux запуска: N=1 control, N=2 seed 24301
дважды и N=2 seed 24302. Runner и верификатор для каждого дали exit 0; N=2
проверены с `--require-smp-evidence`, каждый выполнил 2,5 млрд retired.
Длительности в том же порядке: 1210,316 / 1308,581 / 1360,821 / 1286,628 с.
Последующая telemetry не меняет Linux path; результат относится к af31.

Полные отчёты и выводы верификатора пары seed 24301 побайтно совпали. Все четыре
отчёта совпали с M1c после удаления только path-полей внутри `inputs`; выводы
верификатора побайтно равны соответствующим M1c. Команды и полное сравнение:
`/private/tmp/m1d-s621-af31/linux-smp/functional-final-summary.json`.

Фактически nice 0: sandbox отклонил +10 первых трёх команд; последний запуск
унаследовал проверенный nice 0. Перед seed 24302 была пауза из-за нагрузки,
затем условия проверены снова. Auto-review отклонил объединённое изменение
приоритета и отправку сигнала до исполнения; процессы не изменились. На части
серии одновременно работали W48 VM. Это функциональные результаты, не
сопоставимый бенчмарк и не свидетельство успешного Windows W48.


### Финальные проверки telemetry и запуск W48-2p

`od-machine --lib` с обычным параллелизмом harness прошёл: 3045 passed,
0 failed, 27 ignored, 121,98 с; предыдущие результаты того же режима 120,12 и
130,47 с, текущий ниже порога остановки +90 с. Полный `od-runner` прошёл:
1148 passed, 0 failed, 5 ignored, 33 test targets; firmware smoke exit 0.
Логи: `work/s7-32/smp/m1d/od-machine-full-telemetry-default.log`,
`work/s7-32/smp/m1d/od-runner-full-telemetry.log` и
`work/s7-32/smp/m1d/firmware-smoke-telemetry.log`.

Три функциональных W48-2p завершились по бюджету 48 млрд с нулём absorbed
device events: два Q=4096 в `work/s7-32/smp/m1d/w48-2p-telemetry-q4096-54ae-run3/`
и `work/s7-32/smp/m1d/w48-2p-telemetry-q4096-54ae-run4/`, один Q=65536 в
`work/s7-32/smp/m1d/w48-2p-telemetry-q65536-54ae-run1/`. Все три
подтверждают SIPI, AP Long64/CPL3, таймер, IPI в обе стороны, KUSER=2,
ACPI из того же запуска. Автоматические `acceptance.txt` оставлены как
44 PASS / 1 FAIL (`CPUID provenance`), `OVERALL INCOMPLETE`; независимое
Sol high ревью вручную связало сохранённые CPUID тесты §3.9 с неизменённой
сборкой и приняло функциональные пункты §13.3(1–5). Режим device errors
диагностический; событий отказа ноль. Времена 8198/9050/8921 с при
конкурентных VM не сравниваются. Отвергнутая Q=4096 run2 была остановлена
guard до VM при load 13,93. Детали и ограничения —
[отчёт M1d](../reports/S7-32-M1D-CORE.md).

G100/G3200 N1 turbo против `--no-turbo` дали `GOLDEN: MATCH`; финальные
W48 N1 и два 2i находятся в
`work/s7-32/smp/m1d/w48-det-final-20261203-031951-52972ec989/`.
N1 полностью равен M1b baseline, два новых 2i полностью равны друг другу;
§13.1 #8 (повторяемость) PASS. Строгое сравнение 2i с M1b отчётом
завершилось exit 1: только шесть общих счётчиков revocation изменились,
ещё десять telemetry полей добавлены. COM1/framebuffer/stop побайтно
равны; точная причина отличий счётчиков не установлена. Это не
подтверждённый дефект гостя и не полный PASS baseline equality. Команды,
пересчёт и review — в [отчёте](../reports/S7-32-M1D-CORE.md).

K3200 J2/M1d: медианы 3,1775/3,2355 с (+1,8253%), диапазоны
пересекаются; relaxed-host guard не даёт строгого clean-host вывода.
Короткая Q_par ABBA до SIPI: 4096/65536 медианы 233,4476/241,8667 с;
это не Setup или post-SIPI замер. Оба измерения использовали nice −5 и
разобраны в [отчёте](../reports/S7-32-M1D-CORE.md); Q4096 остаётся
предварительным. W120-2p >8 ч пропущен по указанию пользователя.

## perf-exp: сегментный опрос, короткий квант и быстрый REP (2026-12-04)

Механизм — [MACHINE_CONTRACT](../specs/MACHINE_CONTRACT.md#параллельный-windows-сегментный-опрос-короткий-квант-и-быстрый-rep-perf-exp-2026-12-04),
гарантии — [SMP_CONTRACT §8](../specs/SMP_CONTRACT.md#8-время-и-два-режима-исполнения).
Новые тесты (17) запускаются вместе с `cargo test -p od-machine --offline --lib`;
по группам их можно выбрать фильтрами ниже.

| Группа | Тесты | Что фиксирует |
|---|---|---|
| Сегменты (`turbo::tests::smp::turbo_litmus::`) | `segments_poll_where_they_end_and_retire_exactly_the_budget` | Двенадцать пар «сегмент × бюджет» (1, 60, 64, 100, 4096): места опросов равны модели (конец сегмента, досрочный конец перед непомещающимся блоком, хвост бюджета без опросов, без опроса после последней инструкции); `retired`, `stats.retired` и состояние равны прогону без обратного вызова |
| | `a_vector_polled_at_a_segment_end_stops_the_run_at_that_boundary` | Вектор из обратного вызова останавливает прогон на границе опроса (RIP, retired, число опросов) |
| | `a_kick_seen_between_segments_ends_the_run_and_is_consumed` | `native_stop`, выставленный в обратном вызове, завершает прогон `Kick` перед следующим сегментом; kick до прогона — ничего не исполнено, также с коротким квантом |
| | `generated_exits_end_a_long_segment_at_once` | STI, RDTSC, POPF и HLT внутри сегмента 4096 завершают прогон сразу, без опроса |
| | `the_short_quantum_ends_at_a_block_that_does_not_fit_and_never_passes_the_budget` | Бюджеты 1–40, 200, 1003 с флагом и без: `Kick` с целыми блоками, одиночные до бюджета, если ничего не исполнено, бюджет не превышается, stop-byte не трогается; в сегментах — только в последнем, не при сегменте 1 |
| | `a_block_refused_by_the_budget_reuses_the_single_of_its_rip_until_the_page_changes` | Одиночка переиспользуется после цепочки блоков при остатке > 1; запись в кодовую страницу исполняет новую инструкцию; вне `Parallel` переиспользования нет |
| Цикл набора (`turbo::tests::fast_paths::`) | `the_exact_polling_delivers_at_a_segment_end_at_cpl3_through_rsp0` | Точный опрос на CPL3: доставка на конце сегмента (64, 1, 4096) через TSS.RSP0, кадр прерывания, `cpl3_retired` |
| | `a_device_write_ends_the_quantum_unless_the_device_needs_no_service_in_the_parallel_mode` | Запись в «тихое» устройство не завершает квант в `Parallel` (с точным опросом и без), запись в обычное — завершает сразу после записи; в `Interleaved` любая запись завершает квант; `mmio_written` всегда |
| CR8 (`turbo::tests::cr8::`) | `a_cr8_write_marks_the_segment_masked_only_outside_the_exact_polling` | `cr8_helper` не выставляет `ctx.masked` в прогоне с сегментами |
| REP (`turbo::rep_helper_tests::`) | `fast_rep_elements_match_the_scalar_elements` | 128 случаев MOVS/STOS всех ширин (выравнивания, сдвиг источника, перекрытия снизу и сверху, страницы, чанки, хвосты): статус, регистры и байты равны скалярному пути трассируемого прогона; быстрый путь взят там, где разрешён |
| | `fast_rep_raises_each_destination_page_generation_once_per_chunk` | Поколение страницы приёмника +1 на чанк (скалярный путь — на элемент) |
| | `a_kick_between_fast_chunks_commits_the_chunks_before_it` | Kick после первого чанка: статус 2, целый первый чанк, остальное не тронуто |
| | `fast_rep_refuses_a_watched_code_page_and_a_table_frame` | Страница кода другого движка и кадр таблицы обхода: отказ до элементов |
| Память, шина, работник | `physical_memory::tests::turbo_write_generations_rise_once_per_touched_ram_page_in_parallel_mode_only`, `bus::tests::a_set_step_write_asks_for_the_board_only_when_its_device_needs_it`, `parallel_run::tests::device_line_refresh_retries_end_when_the_call_must_end`, `…device_line_refresh_succeeds_once_a_long_holder_releases_the_source` | Поколения только в `Parallel` и только для RAM; `mmio_service_written` и ответ NVRAM; выход повтора по `call_must_end`, успех после освобождения замка с переходом к сну |

Существующий `exact_boundary_batch_polls_each_single_entry_and_skips_the_final_poll`
ставит `engine.poll_segment = 1` и проверяет прежнее поведение (опрос после
каждой инструкции). `tso_rep_movsd_keeps_outer_fences_around_atomic_elements`
по-прежнему видит скалярные элементы между барьерами: трасса отключает
быстрый путь.

Мутации (каждая вносилась временно и откатывалась, затем запускался тест
группы): убран досрочный конец сегмента; следующий сегмент без учёта
бюджета; короткий квант после одиночных; короткий квант в непоследнем
сегменте; одиночка не переиспользуется; точный опрос запрещён на CPL3;
любая запись в устройство завершает квант `Parallel`; любая запись
помечает обслуживание; в сдвинутом слове потеряна верхняя часть; быстрое
копирование над приёмником выше источника; быстрое заполнение пишет
значение без размножения; быстрый чанк не поднимает поколение;
поколения вне `Parallel`; нет проверки kick между чанками; повтор
спрашивает конец до попытки; `cr8_helper` помечает сегмент; NVRAM требует
обслуживания. Все 17 пойманы. Не пойманы две эквивалентные или
недостижимые мутации: отказ от сравнения страницы у одиночки (страница уже
входит в ключ `singles`) и конец сегмента по любой записи в обратном
вызове (обращение к устройству и так выводит из сгенерированного кода, и
квант завершает цикл).

Системные проверки Windows 2p: [WINDOWS.md](WINDOWS.md#perf-exp-windows-2p-в-параллельном-режиме-2026-12-04).

### Compat32 и сегментный опрос после слияния `main`

После слияния `main` в `perf-exp` нативный Compat32 (`--turbo-compat32`) на
загрузочном vCPU в параллельном режиме идёт через
`TurboEngine::run_with_boundary`: точный опрос IRQ работает и на CPL3.
Постоянный тест
`linux_direct::tests::irq_hook::compatibility32_native_irq_is_delivered_at_the_poll_segment_end`
(`crates/od-machine/src/linux_direct.rs`, помощник `compatibility32_poll_run`)
исполняет 300, 5000 и 9000 `INC EAX` (`40`) с плоским CS и `0F` в конце через
`run_cpl0_set_paged_turbo`. Перебор: источник IRQ становится ожидающим после
0, 1 или 2 опросов (пары 5000/0, 5000/1, 300/1, 9000/2), порядок памяти
`Relaxed` и `Tso`, `short_quantum` вкл/выкл, `exact_irq_poll` вкл/выкл;
сегмент задан явно, 4096. Проверяется:

- итоговые EIP (`CODE + count`), EAX (`41 + count`), CS `0x23`, выход на `0F`;
- ровно одна доставка и одно подтверждение, вектор больше не ожидает;
- кадр прерывания под TSS.RSP0: EIP, CS `0x23`, ESP, SS `0x1b`;
- место доставки: с точным опросом — конец сегмента
  (`CODE + min(after × 4096, count)`: при 5000 инструкциях и одном пустом
  опросе сохранённый EIP равен `CODE + 4096`, при 300 — конец прогона), без
  него — после `after` инструкций;
- число ретираций: всего `count`, с точным опросом все нативные
  (`compatibility32_native_retired = count`);
- при IF = 0 вектор не доставляется и остаётся ожидающим, отказы
  маскированного прерывания считаются только на опрашиваемых границах
  (с точным опросом 3, без него 5001).

Задержка доставки до конца сегмента — принятое ограничение
[ISSUE-799](../KNOWN_ISSUES.md#issue-799) (допущение 1): архитектура не
задаёт границу приёма внешнего прерывания.

Мутации 2026-12-04 (каждая вносилась временно и откатывалась):

| Мутация | Исход |
|---|---|
| Сегмент не кончается на границе `poll_segment` (один сегмент на весь бюджет) | поймана: сохранённый EIP `CODE + 5000` вместо `CODE + 4096` |
| Compat32 исключён из точного опроса (`exact_irq_poll && !compatibility32`, состояние до слияния) | поймана: EIP `CODE + 1` вместо `CODE + 4096` |
| Вектор, найденный на конце сегмента, игнорируется (сегмент продолжается) | поймана: EIP `CODE + 5000` |
| Ключ кода без режима (`code_key` всегда `CodeMode::Supervisor`) | новым тестом не поймана: в нём нет кода двух режимов на одном RIP; ловит существующий `compatibility32_native_same_pc_modes_match_interpreter_and_reuse_slots` |
| `ctx.masked` не сбрасывается в прогоне с сегментами | не поймана ни этим тестом, ни 275 тестами `turbo::`; эквивалентна для единственного вызывающего: цикл набора передаёт `masked = true` только при известном ответе источника, а точный опрос включается только при неизвестном, так что в прогон с сегментами `masked` приходит ложным (проверено временной печатью: все входы с точным опросом, включая IF = 0, — `masked = false`) |

### Счётчики LOCK под нагрузкой хоста (ISSUE-800)

`turbo::tests::smp::turbo_litmus::generated_tso_locked_counters_have_exact_sums_on_two_and_four_threads`
(`run_counter` в `crates/od-machine/src/turbo/tests_smp.rs`) повторяет вход
в сгенерированный код в двух законных случаях, установленных под нагрузкой
([ISSUE-800](../KNOWN_ISSUES.md#issue-800)):

- выход `Slow` без retirement на самой LOCK-инструкции (`XCHG`,
  `CMPXCHG16B` — на своей инструкции): атомарный помощник отказал, потому что
  отзыв наблюдения кода соседом между заполнениями записи и чтения пары очистил
  TLB записи; ничего не исполнено, продукт исполнил бы инструкцию общим шагом.
  Не более 1000 повторов на операцию, состояние гостя после отказа обязано
  совпасть с исходным;
- выход `Budget` внутри цикла ожидания замка `XCHG` (владелец вытеснен
  на хосте): продолжение с того же RIP, не более 10 000 входов по 100 000
  инструкций.

Точные итоговые суммы проверяются как раньше. Воспроизведение нагрузки:
12 одновременных процессов тестового бинарника, каждый по 30 запусков
`target/debug/deps/od_machine-<хеш> <полное имя теста> --exact`; 2026-12-04 —
0 отказов на 360 запусках (до правки — 16–23 отказа на 180).

### Биты A/D: заполнение TLB после записи соседа (ISSUE-802)

`TurboEngine::fill_fast` не публикует запись TLB, если перед публикацией ему
пришлось разобрать журнал записей в наблюдаемые страницы или впервые поставить
кадр таблицы под наблюдение: обход вызывающего, для которого уже поставлены
биты A/D, мог устареть (сосед сбросил биты), а запись соседа из журнала взята
([ISSUE-802](../KNOWN_ISSUES.md#issue-802)). Следующий доступ делает обход,
ставит биты и заполняет запись. Атомарный помощник (`fill_atomic_pair_fast`)
публикует записи записи и чтения из одного обхода вызывающего, без второго.

- `turbo::tests::smp::a_fill_publishes_nothing_after_a_logged_write_cleared_the_bits_of_its_walk`
  — детерминированный: обход и `apply_ad`, запись «соседа» со сбросом A/D
  в наблюдаемый кадр, `fill_fast` возвращает отказ, журнал разобран, записи
  в TLB нет, биты чисты; следующий обход ставит биты, и запись публикуется.
  Для чтения и для записи. На прежнем коде тест падает на первом утверждении.
- `turbo::tests::smp::turbo_litmus::ad_bits_guest_walk_races_peer_clear_and_dirty_set`
  — гонка двух потоков; под нагрузкой (12 процессов × 15 запусков) до правки
  11 отказов из 180 на слитом дереве и 19 из 180 на `main` `0ed27f3`, после
  правки 0 из 360 (12 × 30) и 0 из 180 на итоговом коде.
- `turbo::tests::interleaved_scalar_fill_drains_pending_watch_and_registers_remapped_table`
  — доступ, встретивший непустой журнал, выполняется, но записи не публикует
  (`tlb_fills` не растёт); следующий доступ заполняет, и новый кадр таблицы
  к этому моменту под наблюдением.

```text
cargo test -p od-machine --offline --lib a_fill_publishes_nothing_after_a_logged_write -- --nocapture
cargo test -p od-machine --offline --lib ad_bits_guest_walk_races_peer_clear_and_dirty_set -- --nocapture
```
