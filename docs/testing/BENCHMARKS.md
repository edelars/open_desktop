# Протокол измерений и отчёта

Статус: протокол подготовлен для S0-06; S0-13/E04 baseline выполнен в границах текущего headless прототипа на основном M3 Max. Измерены CPU pilot по четырём fixtures, VMHost до/после completion signal, public C ABI execute, busy-helper STOP и peak-RSS для одного/двух helper processes; данные и ограничения записаны в [отчёте S0-13](../reports/STAGE_0_CPU_BASELINE_2026-10-22.md). Это не benchmark полной VM. Отложены контролируемые повторы, сравнение пакетного и мелкого ABI вызова (пакетного API пока нет), длительная нагрузка и JIT code-mapping size.

Для ограниченного CPU-среза [`od-runner --benchmark`](../../tools/runner/README.md#reproducible-cpu-benchmark) собирает decode, translation/lowering, executable publication, повторный interpreter и повторный JIT с чередованием порядка и 20 samples по умолчанию. Каждая серия калибруется отдельно до batch не короче 200 ms; raw samples включают объём работы и elapsed time. Это не покрывает cold process/VMHost launch, ABI/IPC и resource measurements.

## S3-40al. Решения и измеренные профили

Итог по проверенным профилям связывает выбор флагов,
аллокатора, переходов и lowering с условиями замеров. Сохраняйте
раздельные границы таймера для первого вызова, прогретого
диспетчера и проверки ресурсов. Для фаз публикуйте отношение
инструментированного времени к штатному и доли от собственного
времени инструментированного вызова. Фиксируйте эффективный
nice −5 бенчмарка и реального пользователя процесса. Отдельно
отмечайте исключения из автоматического порога простоя CPU.
[Решения и исходные отчёты S3-40al](../reports/STAGE_3_S3-40al_2026-11-20.md)

## S3-29f: single-block eager/demand-flags comparison

`od-bench flags-compare` is an opt-in Apple Silicon macOS release measurement
with a fixed seven-case profile of already accepted S0-09 W64 register-only
forms. Cases cover replaced flag writers observed by JNZ, a budget exit between
writers, aliased ADD operands, and both taken and not-taken JZ/JNZ outcomes.
The exact instruction forms are `48 03 C0`, `48 03 C3`, and `48 3B C3` with
short JZ/JNZ. The report binds case bytes and initial states to a deterministic
profile SHA-256 and embeds source fingerprints for the harness, compiler, host
execution and interpreter; callers cannot select arbitrary programs.

Before timing any case, the harness compiles and interpreter-checks all seven
cases, then compares eager and uncached candidate execution with the
interpreter for complete
`LongModeState`, branch continuation, exit accounting, retirement, and
remaining budget. Therefore a late-case preflight failure cannot leave a
partial timed series. Each pair uses the same number of executions and alternates
variant order. The 20 pairs are calibrated to at least 200 ms of summed
`execute_block` call durations per variant. State reset, compilation, code
validation, publication, post-sample comparison, and mapping drop are outside
the timed intervals. Repeated executions within a sample use the same live
published mapping. One `PublishedCode` mapping is published at a time and is
dropped before its paired variant is published; compile time, emitted code
size, and publication duration are reported separately.

Reproduce one process with:

```sh
cargo run --release -p od-bench --offline -- flags-compare \
  --process-run 1 \
  --output work/tmp/stage3/s3-29f/flags-compare-1.json
```

The earlier rejected preflight used ADD/SUB encodings outside this fixed
subset. It produced no timing or output artifact and is recorded in the S3-29f
method report as a rejected attempt, not a benchmark result. Its exact command,
source revision, and profile hash were not preserved; successful run JSON does
not synthesize this historical record.

Timed calls include the `execute_block` safe wrapper, runtime state
materialization/snapshot, and arithmetic-flags helper work. This path does not
include dispatcher lookup, shared-cache admission, interpreter fallback,
checked-memory helpers, guest-memory workloads, physical x86, or Mini. It is
single-block strategy evidence only and does not establish a production
default or full warm-runtime result. Three sequential release processes
completed the seven-case profile. Across the three process-level paired-ratio
medians, candidate/eager ratios ranged from 1.003352 to 1.085941 by case; all
seven were above 1, with aliased ADD near parity. Candidate code was 40–47%
larger. This bounded result does not prove a general slowdown or support a
default choice. Source/profile fingerprints, raw samples, code sizes and
process details are in the [S3-29f report](../reports/STAGE_3_S3-29f_2026-10-30.md).

## S3-29g: cached NativeRegisterV1 dispatcher comparison

`od-bench cached-flags-compare` is a fixed-profile Apple Silicon macOS
release measurement of the complete cached NativeRegisterV1 dispatcher. It
calls the existing eager and opt-in demand-flags-candidate cached entrypoints
with the same `SingleEntryBlockCache` policy and `PublishedBlockExecutor`.
The workload is versioned and embedded in the benchmark: ADD→CMP writer
replacement with JNZ outcomes, SUB→INC partial-writer preservation with JNZ
and a bare-NOP fallthrough, CMP→LEA flag preservation with JZ outcomes, and a
bounded SUB/JNZ back-edge loop. Instructions use the exact admitted
NativeRegisterV1 forms; no caller-supplied code is admitted.

Every case is admitted and compared with the interpreter before any sample.
The comparison checks the full `LongModeState`, exit, total retirement and
remaining budget. A direct compile probe records emitted code sizes and hashes;
the demand-flags candidate must expose its pending-flags PC-map witness. The
timed call uses the actual cached dispatcher, including lookup, cold compile
and publication, branch redispatch, native execution, and bare-NOP
interpreter fallback. State reset, CodeView creation, prewarm, cache creation,
result validation, and mapping drop are outside each timed interval.

Cold samples create a fresh empty single-entry cache for each guest call and
require exactly one miss, compile, and publication. The bounded loop may then
record hits after that first cold miss. Resident samples first execute the
same case to populate the cache; measured calls must record at least one hit
per call and zero miss, compile, publication, or replacement deltas. The
resident cache and its MAP_JIT mapping are dropped before the other strategy
is published. A multi-block/capacity-churning sequence is never described as
resident or warm.

Each case/mode has 20 paired eager/candidate samples with alternating order,
identical input and call counts, and summed dispatch duration of at least
200 ms per variant. Calibration raises a common call count when needed; a
short sample causes the whole paired series to restart at that common count.
Run three sequential release processes on the same host:

First run the explicit release preflight. It checks all admissions, compiler
probes, full interpreter parity, cache miss/compile/publication and resident
execution counters for both strategies, and writes `timing_started: false`.
Only after this artifact is valid should the timed runs start:

```sh
cargo run --release -p od-bench --offline -- cached-flags-compare \
  --preflight-only \
  --output work/tmp/stage3/s3-29g/preflight.json

cargo run --release -p od-bench --offline -- cached-flags-compare \
  --process-run 1 \
  --output work/tmp/stage3/s3-29g/cached-flags-compare-1.json
```

The report preserves raw samples, paired ratios, cache counters, native and
interpreter retirements, block count, resident code/metadata bytes, fixed
profile and source hashes, host/toolchain data, timer boundaries and mapping
policy. Results apply only to this fixed register fixture profile and current
host; they do not select a global default or establish memory-helper, physical
x86, Mini, or full Stage 3 performance behavior.
Three M3 Max release runs completed after preflight. The
[S3-29g report](../reports/STAGE_3_S3-29g_2026-10-31.md) records the bounded
result and links the raw preflight and process artifacts.

## S3-40d: cached composed NativeRegisterV1 eager/demand-flags comparison

`od-bench cached-native-flags-compare` is a separate, opt-in Apple Silicon
release harness over the exact S3-34p generated-corpus inputs. It accepts only
the 1,200 ordered cases with frozen input digest
`fnv1a64:172fb17b01c502df`, and validates each input digest, seed/index order,
the enclosing observation-envelope digest, and the stored interpreter
observation before preparing the profile. The S3-34n generator prefixes two
or three generated native forms (with a RIP-relative LEA in position two),
then appends a JZ/MOV/JNZ control-flow suffix, an optional bare NOP, and an
optional bounded back-edge. Input zero is a separate four-native-form anchor.
This is composed-corpus evidence and does not repeat the S3-29f seven-case
single-block comparison or the smaller S3-29g fixed profile.

Before timing, both cached entrypoints run against a recomputed interpreter
oracle for all cases. The gate checks complete `LongModeState`, exit, total
retirement and remaining budget. Preflight also records exact first-dispatch
and immediate-repeat cache deltas for each input and strategy. A composed call
can compile several blocks, hit a block again, or replace the one cache entry
during control-flow redispatch. Timed samples must match those frozen deltas.
The dispatch uses the same immutable bytes, input state, execution context,
dependency span and capacity-one `SingleEntryBlockCache` policy for eager and
candidate.

Cold samples create an empty one-entry cache per input and time its first
dispatch, including all block compiles and publications. Repeat samples execute
the same input once to prepare the cache, then time its second complete
dispatch; this is a repeat-dispatch measurement, not a hit-only claim. The
published mapping is dropped before moving to the next input or strategy, so
there is no cross-input residency claim. Twenty paired samples alternate
strategy order. Both sides use the same number of complete corpus sweeps, and
calibration/restarts require at least 200 ms of summed entrypoint time on each
side. `CodeView`, admission, cache construction, stop/control setup, state
reset, first dispatch in repeat mode, oracle validation and teardown are
outside timed intervals. The timer wraps the cached dispatcher entrypoint.

Reports include raw sample durations and work totals, exact aggregate
hit/miss/compile/publication/replacement counts and total bytes emitted by
successful publications, separately from peak resident code/metadata and final
per-case resident code sizes. The bench-only `phase-observation` feature adds
one checked cumulative byte addition after each successful publication; it
does no work on cache hits. That publication-path instrumentation cost is
included for both strategies and has not been separately latency-measured.
Raw eager/candidate calibration sweeps and each discarded short sample series
are retained in the JSON report with trigger pair, previous/next sweep counts,
and the shortest sample duration, so the selected sweep count and restart
decisions can be audited.
Reports also include frozen input digest and file SHA-256, source fingerprints,
host and toolchain metadata. All samples include all 1,200 inputs; the exact
per-sweep counter baselines for eager and candidate are reported separately.
Guard-only inputs retain their observed zero-cache behavior, while composed
branch paths can record multiple misses, compiles, publications, replacements
and internal hits.
Eager remains the reference/default regardless of outcome. This profile does
not cover owner/MMU/SMC integration, a retained working set, Mini, physical
x86, Stage 2 integration or the full Stage 3 performance gate. Mini checks
remain deferred to the end of Stage 3.

Run an explicit preflight before any scored process:

```sh
cargo run --release -p od-bench --offline -- cached-native-flags-compare \
  --corpus work/stage3-native-register-v1/manual/native-register-v1-observations.json \
  --preflight-only --output work/tmp/stage3/s3-40d/preflight.json
```

After independent source review, collect three release processes sequentially.
A Stage 2 test launch alone is not a reason to stop a run. Record observed
processes and host-load snapshots. If actual concurrent work materially changes
load or is associated with a timing disturbance, retain the run as diagnostic
evidence and repeat the full process; do not trim individual pairs after
seeing their results.

```sh
for run in 1 2 3; do
  cargo run --release -p od-bench --offline -- cached-native-flags-compare \
    --corpus work/stage3-native-register-v1/manual/native-register-v1-observations.json \
    --process-run "$run" \
    --output "work/tmp/stage3/s3-40d/cached-native-flags-$run-reproduced.json"
done
```

Use a fresh output path for every reproduction attempt so prior reports and
their evidence bindings remain immutable.

Three scored M3 Max release processes completed against the frozen corpus.
Candidate/eager paired-ratio medians were 1.020–1.029 in cold mode and
1.014–1.025 in repeat mode; paired ranges cross parity and their spread is
larger than the central differences. Candidate published 14.27% more code
bytes in cold mode and 13.07% more in repeat mode. No strategy winner or default
change is supported. Run 2 is accepted as noisy bounded evidence after a
high-load attempt was retained separately as diagnostic; run 3 included
low-load Stage 2 activity. Stage 2 snapshots are point-in-time, and numeric
executor exits for accepted runs 2 and 3 were not captured. See the
[S3-40d result report](../reports/STAGE_3_S3-40d_2026-10-31.md) and its
[raw data](../reports/data/stage3/s3-40d/).

## S3-40g: aliased W64 ADD allocator diagnostic A/B

This ledger entry records the S3-32a bounded diagnostic on one frozen
27-byte distinct-JZ fixture containing `ADD RAX,RAX` W64. The measurement release
binary was built from source revision
`958be7edf97dd0e421454630285dc4d6e711b2a7` (source SHA-256
`97d0130cb448f4834840fcbbeadb449067c6b05a0d664c4d99d03e7f1a4898c3`), with
binary SHA-256
`98e7fafa0a548e4eb56d77639949527be0b6c8b0b2fb076feb8e96d7b6165a65`.
Measurements ran on Apple M3 Max, macOS 26.7.1, aarch64, rustc 1.99.0. The
release build source tree was clean; runtime `working_tree_dirty` is `null`
because Git status timed out, so runtime-tree cleanliness is not asserted.

Three sequential release processes retained 20 paired samples per JZ stratum
and process (60 pooled pairs per set). All 360 timed sides met the 200 ms
floor. Candidate/baseline ratios from pooled pair totals were:

| Set | Median (range), n=60 |
|---|---:|
| Compile | 0.9832762133712801 (0.9488835862269013–1.062649364816329) |
| JZ taken | 0.9878736671103938 (0.9749361861693031–1.0766848438450791) |
| JZ fallthrough | 0.9975100869584979 (0.9322534409534861–1.0375123643358157) |

Every range crosses 1. The candidate's lower pooled medians are observations
on this fixture only; they support no speedup, allocator winner, or default
claim. The profile changed code bytes from 3,052 to 3,032, frame size from
288 B to 272 B, and `ReadGpr` / temporary-definition / spill counts from
10/14/10 to 9/13/9; helper capture/save/reload counts stayed 3/3/3. This is
not general workload evidence. The broader S3-32 gate remains open; S3-40 and
S3-41 remain open. Mini checks remain deferred until the end of Stage 3.
The exact fixture, boundaries, raw samples, and manifest are preserved in the
[S3-32a source report](../reports/STAGE_3_S3-32a_2026-11-01.md) and its
[suite manifest](../reports/data/stage3/s3-32a/suite-manifest.json); the
[S3-40g report](../reports/STAGE_3_S3-40g_2026-11-01.md) summarizes this
ledger update without duplicating raw data.

## S3-40j: offline validator for saved S3-31c reports

`tools/bench/validate_s3_31c.py` audits only the S3-31c NativeRegisterV1
prepared-key profile. It checks the frozen profile/workload and sample
schedule, validates the optional preflight schema and build identity, then
recomputes candidate/baseline and candidate/interpreter ratios and ranges from
the raw elapsed samples. It is an offline report audit and does not start a
benchmark or select a production policy.

Run it against the archived process reports and untimed preflight:

```sh
python3 -u tools/bench/validate_s3_31c.py \
  docs/reports/data/stage3/s3-31c-20261101/process-1.json \
  docs/reports/data/stage3/s3-31c-20261101/process-2.json \
  docs/reports/data/stage3/s3-31c-20261101/process-3.json \
  --preflight docs/reports/data/stage3/s3-31c-20261101/preflight-release-final.json \
  > docs/reports/data/stage3/s3-31c-20261101/validator-audit.json
```

The saved audit returned `status: passed`: six strata, 60 pairs each, all
retained sides at or above 200 ms, and source revision
`dcd1bfe5db813a2647c100c4c64a008dca9bd21c` with clean build metadata. The
correctness-only preflight uses the same source/fingerprints but preserves its
own clean detached work directory. The focused Python test suite passed 16
tests and independent code review passed. See the [bounded S3-31c report](../reports/STAGE_3_S3-31c_2026-11-01.md) and [saved audit JSON](../reports/data/stage3/s3-31c-20261101/validator-audit.json). This does not complete full S3-40 or Stage 3.

## Подготовка прогона

Перед измерением закрепить:

- сценарий и критерий корректности результата;
- commit исходников, чистоту/состояние дерева и параметры сборки;
- машину, ОС/build, SDK/compiler/runtime и режим питания;
- точную версию приложения, входные данные и SHA-256 каждого файла;
- seed, настройки сценария, число потоков и ограничения памяти;
- команду запуска, метод измерения и путь к сырым данным.

Сначала проверяется корректность. Неверный результат исключает замер из сравнения. Для сценария, который меняет входные данные, использовать отдельную идентичную копию или восстанавливать fixture перед каждым прогоном.

## Сравнительный протокол

1. Прогреть/откалибровать harness и убедиться, что его стоимость мала относительно измеряемой работы. Как начальный ориентир, операция должна занимать сотни миллисекунд или дольше; более короткую операцию пакетировать без изменения семантики.
2. Сравнивать варианты A/B на одной машине, с одинаковыми входами, настройками и критерием корректности. Чередовать порядок A/B или рандомизировать его, чтобы снизить влияние дрейфа температуры и фоновой нагрузки.
3. Выполнить не менее 20 пар прогонов после калибровки. Сохранять каждое сырое значение; публиковать число выборок, медиану и разброс, а не только среднее.
4. Измерять холодный запуск/холодный кэш отдельно от прогретого режима. Не смешивать их в одной статистике.
5. Записывать температуру/thermal throttling, состояние питания, заметную фоновую нагрузку и существенное изменение потребления памяти. Прервать и повторить серию, если условия существенно изменились.
6. Не делать вывод о p95 по нескольким десяткам общих прогонов. Указывать ограничения выборки; для p95 заранее собирать достаточное число независимых наблюдений.

Скорость признаётся улучшенной только при повторяемой разнице, превышающей наблюдаемый разброс, и при сохранении корректности. При недостаточных данных вывод обозначается предварительной гипотезой. Не принимать архитектурное решение по скорости без подходящих замеров.

## JIT этапа 3: workload и уровни прогрева

Замеры S0-13 относятся к direct fragment path и host wrapper на указанной
машине. Для block JIT используются отдельные серии `od-bench`. При сравнении
вариантов сохранять fingerprints исходников, фикстур и порядка обхода корпуса.

| Workload | Состав | Доступность сравнения |
|---|---|---|
| Linear integer | `MOV`/`ADD`/`SUB`/`CMP` из S0-09 без memory | Interpreter и legacy fragment через `od-runner`; сравнения block JIT ограничены корпусами конкретных серий |
| Conditional branch | `JZ`/`JNZ`, taken и not taken | [S3-36b](#s3-36b-bounded-branchhelper-warm-profile) использует замороженный набор из пяти S3-14 cases |
| Short/long loop | Одни и те же guest instructions с разным числом итераций | [S3-36f](#s3-36f-cached-nativeregisterv1-register-recurrence-full-call-profile) проверяет две register recurrences при 1, 64 и 4 096 итерациях |
| Multi-block | Связанные basic blocks и повторные переходы | [S3-35a](#s3-35a-cold-first-full-corpus-execution) измерял dispatcher на замороженном S3-17 trace; оригинальные list и trace требуются для повтора |
| Helper-heavy | Частые записи флагов с одинаковой x86 semantics | S3-36b покрывает только свои branch/helper cases; общий helper-heavy workload и сопоставимые счётчики для всех вариантов не измерены |
| Memory/fallback/invalidation | Checked accesses, interpreter exits, изменённый guest code | Использовать узкие серии с собственной проверкой корректности. Например, [S3-35c](#s3-35c-cold-direct-entry-checked-memory-comparison) измеряет direct-entry memory, а [S3-36c](#s3-36c-resident-warm-nop-fallback-comparison) — resident NOP fallback |

Для каждого workload сохранить exact guest bytes, initial CPU state, число
исполняемых guest instructions, instruction budget, exit/branch behavior и
ожидаемое состояние. До timing подтвердить корректность каждого сравниваемого
варианта на том же input. Физический x86 oracle — обязательная correctness
проверка там, где её требует план, но его время на отдельной Ubuntu-машине не
является прямым A/B performance comparison с ARM64 host.

Для проверки общего register-only входа можно прогнать одну и ту же
[S0-09 fixture](../../tests/fixtures/x86/s0_09_add_overflow.case.json).

```sh
cargo build --release --offline -p od-runner
for engine in interpreter jit jit-block jit-dispatch; do
  target/release/od-runner --fixture tests/fixtures/x86/s0_09_add_overflow.case.json \
    --engine "$engine" --json
done
```

Сверять `input_sha256`, `status`, `exit_reason`, `instructions_executed` и
`snapshot`; поле `backend` подтверждает путь каждого прогона. Этот preflight
проверяет общий вход и выход для поддержанной формы и оставляет таймеры
самим benchmark-командам.

Различать три измеряемых уровня:

1. **Cold process:** отдельный запуск и startup целевого runner; измерять
   внешним supervisor, поскольку `od-runner --benchmark` не включает старт
   процесса.
2. **Cold compilation/code cache:** `od-bench cold-first-run` измеряет первый
   sweep при пустом in-process cache, в том числе decode, compilation, ARM64
   emission, publication и guest execution. Поле compile/publish/drop у
   `od-runner --benchmark` относится к legacy fragment без постоянного block
   cache и покрывает подготовку и освобождение mapping. Первое исполнение
   требует отдельного замера с соответствующими границами таймера.
3. **Warm execution:** уже опубликованный код и одинаковые повторные inputs.
   Время нового block JIT включает предусмотренные dispatcher/cache lookup и
   state materialization; время interpreter включает decode при каждом вызове,
   если так устроен сравниваемый API.

Runner калибрует серии до batch не короче 200 ms, сохраняет 20 повторных
samples по умолчанию и чередует порядок двух сравниваемых вариантов. Для
нескольких вариантов сохранять сбалансированный переменный порядок, счётчики
guest work и raw duration каждого sample. Раздельно фиксировать median,
разброс, code size и существенные изменения RSS. M3 Max и M1 Pro сравнивать
только внутри одной машины и одной конфигурации. Если вариант, workload или
уровень прогрева недоступен, отметить его `not available` и указать
задачу-prerequisite; не подменять его старым числом S0-13.

## Шаблон результата

```text
Сценарий / версия:
Дата и оператор:
Исходники (commit, состояние дерева):
Хост (модель, CPU, RAM, OS/build, toolchain):
Сборка и параметры:
Приложение / runtime и версия:
Входы и SHA-256:
Seed / настройки / число потоков:
Проверка корректности и ожидаемый результат:
Метрика и способ измерения:
Режим: холодный / прогретый
Условия: питание, температура, фоновые процессы:
Число пар / сырые результаты A / сырые результаты B:
Медиана и разброс A / B:
Пиковая или измеренная память A / B:
Отклонённые прогоны и причина:
Вывод и ограничения:
Путь к сырым данным:
```

## Хранение

Сырые данные хранить вне Git в `work/` с именем, включающим сценарий, дату и commit. Краткий отчёт, ссылки на данные и выводы по незавершённым измерениям хранить в `docs/reports/` после появления конкретного результата. Пока результат не получен, отчёт не создавать и производительность продукта не заявлять.

## S3-17: translation-key lookup prototype

`tools/bench` содержит отдельный prototype, не production cache. На ARM64
macOS `record` читает newline-separated список путей к frozen fixture-v1
JSON, запускает interpreter и текущий iterative dispatcher для correctness,
а `RecordingExecutor` записывает `state.rip` при каждом реальном входе в
`execute_one_block` до вызова `PublishedBlockExecutor`. Trace не выводится из
финальных snapshots. На других платформах `record` явно отказывает; готовый
trace можно проверить и измерить через portable `measure`.

Пример после подготовки неизменённого списка case paths и создания `work`
директории:

```sh
cargo run --release -p od-bench --offline -- record \
  --case-list work/s3-17/cases.txt --output work/s3-17/dispatch-trace.json
cargo run --release -p od-bench --offline -- measure \
  --trace work/s3-17/dispatch-trace.json --process-run 1 \
  --output work/s3-17/measure-1.json
```

Для независимых process-level repeats запускать measure с `--process-run 2`
и `3` и разными output paths. Trace и key construction выполняются до timing.
Каждый suite чередует Vec/HashMap порядок на 20–100 paired samples; все четыре
kernel (cold Vec, cold HashMap, warm Vec, warm HashMap) калибруются отдельно до
batch не короче 200 ms. Сохраняются raw elapsed/operation samples и
median/min/max/IQR. Оба варианта ищут полный `TranslationKey` и выполняют один
и тот же `dependencies_match_snapshot`; stale scenarios сначала находят старый
key, затем обнаруживают mismatch текущей версии/permission.
Cold construction uses bounded micro-batches. Each raw sample sums only the
table-construction timer intervals; it drops each batch between intervals.
`elapsed_ns` excludes destruction and pauses, while report `total_elapsed_ns`
includes them. Raw report schema 3 records the number of micro-batches per
sample. Calibration retains the 200 ms minimum by increasing total repetitions
across bounded batches. Before cloning execution tables, admission accounts
for resident suite storage and the execution Vec/HashMap copies, then limits
one cold batch to the remaining 128 MiB logical budget. This accounting includes
inline key/table slots and owned key buffers; cold HashMaps reserve for their
known entry count before insertion. HashMap control bytes, allocator metadata,
runtime overhead, and process RSS are not measured.
Три завершённых process runs на frozen corpus и их ограничения записаны в
[отчёте S3-17](../reports/STAGE_3_S3-17-lookup-measurements-2026-10-26.md).
Полная fixture-v1 decode/admission проверяется до построения сценариев;
каждый replay entry и каждый record принадлежат известным instruction
boundaries. Сценарий observed unique keys сохраняет исходное fixture
соответствие, включая несколько разных block keys одной программы. Полный
30-minute limit включает подготовку/replay validation; report отдельно
показывает `preparation_elapsed_ns`, которое не входит в timed series. Trace
schema хранит capture host (OS/version, architecture/CPU), build-bound
compiler/revision/source fingerprint/profile и отдельный runtime
cwd/repository-revision/dirty context. Measure report сохраняет SHA-256 точных
trace JSON bytes и соответствующую build/runtime metadata самого измерения.

### S3-18d1: bounded native dispatch/cache measurements

`od-bench dispatch-cache` is opt-in and requires Apple Silicon macOS. It accepts
only the frozen S3-17 case list and dispatcher trace (checked by exact SHA-256),
loads all fixture-v1 inputs, validates full decode/admitted trace boundaries,
and computes the interpreter oracle before timing. No substitutes or generated
inputs are accepted. Scenario selection is deterministic and written into the
report: the original 1010-case cold sweep, two/four repeated corpus sweeps,
hot single-block sets of 1/8/16, a recorded multi-block fixture with at most 16
distinct entries, the 17-key capacity edge, and hot-8/hot-16 sequences followed
by a distinct cold insertion.

The four variants are uncached `PublishedBlockExecutor`, one-entry cache over a
16-slot arena, multi-entry FIFO(16), and opt-in LRU(16). `MultiEntryBlockCache::new`
continues to select FIFO. Preflight, interpreter oracle, state reset and result
validation are outside timed intervals; each timed call includes dispatch
decode/key work, compile/publication misses, eviction and native execution.
Each paired sample runs the same input sequence the same number of times across
all variants. Per-variant calibration chooses one common repetitions count for
the scenario; every measured sample must accumulate at least 200 ms or the
entire run fails without writing a result. Samples rotate variant order and
record elapsed nanoseconds, calls, sweeps, cache counters/high-water, median,
min/max, IQR and paired ratios. The report also records arena slots, free slots,
slot size and actual page-rounded mapping bytes. Output is written atomically.
`corpus-cold-sweep` starts each measured sweep with an empty cache. The 17-key
capacity sequence is warmed once and retained between timed sweeps to measure
steady churn. Arena construction/destruction itself is outside timed intervals;
the cold label refers to an empty code cache, not cold-process or full mapping
lifecycle cost.

The exact frozen inputs are `work/tmp/stage3/s3-17/cases.txt` and
`work/tmp/stage3/s3-17/dispatch-trace.json`; their accepted SHA-256 values are
`b9276b52556b3692552de074e83cd8aef0c777f29861bd19ab09c188e41615d3` and
`bf8d5efe0c52a47cbb4682f67ea73a82e684d463733aff3be60fed0b280bd5b3`.
Collect three separate release process runs after the benchmark path has been
reviewed:

```sh
for run in 1 2 3; do
  cargo run --release -p od-bench --offline -- dispatch-cache \
    --case-list work/tmp/stage3/s3-17/cases.txt \
    --trace work/tmp/stage3/s3-17/dispatch-trace.json \
    --process-run "$run" \
    --output "work/tmp/stage3/s3-18/dispatch-cache-$run.json"
done
```

Three sequential release process runs were collected on 2026-10-30. Raw reports,
host/revision/input hashes, cold-sweep medians and limits are recorded in the
[S3-18d1 report](../reports/STAGE_3_S3-18d1_2026-10-30.md). This is bounded
dispatch/cache evidence only; it does not measure interpreter or legacy-fragment
timing, arena/cache construction/destruction, or a single cold compile+first
execution. No product speed or cache-policy conclusion is made. Full Stage 3
performance acceptance and S3-18 remain open.

### S3-30a: bounded register-home allocator cost probe

`od-bench allocator-cost` is an opt-in Apple Silicon macOS release diagnostic.
It compares the existing `register_homes` budget4 baseline against budget0
spill-only configuration on one frozen six-instruction register-only
multi-helper block. Two initial states produce ZF=1 and ZF=0; the final `JZ +0`
converges to `code_end` on both outcomes, so the fixture does not measure
distinct branch routing. The command changes neither the allocation algorithm
nor the production default.

Build the release runner in an isolated target directory, run its non-scored
preflight, then use a distinct output path for each sequential process:

```sh
CARGO_TARGET_DIR=/tmp/od-bench-s3-30a-target cargo build --release --offline -p od-bench
/tmp/od-bench-s3-30a-target/release/od-bench allocator-cost \
  --preflight-only --output work/tmp/stage3/s3-30a/preflight-current.json
for run in 1 2 3; do
  /tmp/od-bench-s3-30a-target/release/od-bench allocator-cost \
    --process-run "$run" \
    --output "work/tmp/stage3/s3-30a/run${run}-fa0c132.json"
done
```

The archived standalone preflight report was built from the earlier reviewed
source revision `80d4bd3289727b211a620ba08965efc9bf57bea1`. Each scored process
at `fa0c1329a432885432bb8ada3e45c50edc69b830` performs its own correctness
preflight and per-sample validation. Full CPU state, exit, retired count and
remaining budget must match; only the specified `BlockComplete` versus
`InstructionBudgetExhausted` end-of-block result is normalized. One published
mapping is retained at a time. Compile batches have 32,768 calls and include
destruction of each unpublished `CompiledBlock`; publication and published
mapping destruction are reported separately. Repeated interpreter calls and
direct `PublishedCode::execute_block` native block-entry calls are timed; cache
lookup and dispatcher work are excluded. State setup/reset and validation are
outside the interval. The shared calibrated count is 8,388,608 calls per side,
with a 200 ms floor; each process records 20 alternating-order paired compile
samples comparing the two budgets and 20 interpreter/native execution pairs
for each case and budget. Every pair in all three reports passed the floor.

Three sequential release processes on Apple M3 Max were reviewed at source
revision `fa0c1329a432885432bb8ada3e45c50edc69b830`. Across 60 retained samples
per case/budget, raw-total-derived native medians were 43.5195 ns/call
(41.9681–44.9925) at budget4 and 44.3761 (42.5741–46.0665) at budget0 for
ZF=1; for ZF=0 they were 43.2271 (41.3485–47.8473) and 45.2711
(43.4873–46.5666), respectively. Paired compile budget0/budget4 ratio median
was 0.99284 (range 0.95969–1.03218, 60 pairs). Budget4 emitted 3,052 bytes
with four register-home values and ten spilled temporaries; budget0 emitted
3,040 bytes with no homes and fourteen spills. These overlapping, bounded
measurements do not select an allocator or a production default. Stage2
cargo/rustc activity appeared in point-in-time snapshots during all three
processes; there are no per-pair timestamps to attribute timing variation.
Runtime `working_tree_dirty` is unknown because metadata collection timed out;
run1's numeric executor exit was unavailable, although its report completed
without failure and all sample floors passed. Mac mini checks remain deferred
until the end of Stage 3. See the [S3-30a report](../reports/STAGE_3_S3-30a_2026-11-01.md)
and [reviewed raw evidence](../reports/data/stage3/s3-30a/).

### S3-30b: bounded distinct-branch allocator-configuration profile

`od-bench allocator-cost-branch-routing` is a separate opt-in Apple Silicon
macOS release diagnostic. It preserves the S3-30a six-instruction prefix and
frozen input states, but changes the final `JZ` displacement to `+10` and adds
an admitted `MOV RBX,imm64` fallthrough suffix. The exact 27 bytes are
`48 03 C0 48 2B D2 48 03 C3 48 2B C9 48 3B C3 74 0A 48 BB 11 00 FF EE DD CC BB AA`;
SHA-256 is
`72210fb82b0ffa9f88f10f63697a1051347d07587e3569028947119726fac8c7`. At base
RIP `0x1000`, the JZ-taken input (ZF=1) exits at `0x101b`; the not-taken input
(ZF=0) exits at the fallthrough RIP `0x1011`. The suffix is outside the
Jcc-terminated emitted block and outside the timed native call. This measures
the configuration cost of `register_homes=4` versus diagnostic `0`; it does
not isolate marginal spill cost, choose an allocator algorithm, or select a
production default.

Build the release runner in an isolated target directory. Run a correctness
preflight and an unscored calibration-only pass before collecting three
sequential scored process reports:

```sh
CARGO_TARGET_DIR=/tmp/od-bench-s3-30b-target cargo build --release --offline -p od-bench
/tmp/od-bench-s3-30b-target/release/od-bench allocator-cost-branch-routing \
  --preflight-only --process-run 1 \
  --output work/tmp/stage3/s3-30b/preflight.json
/tmp/od-bench-s3-30b-target/release/od-bench allocator-cost-branch-routing \
  --calibration-only --process-run 1 \
  --output work/tmp/stage3/s3-30b/calibration-only.json
for run in 1 2 3; do
  /tmp/od-bench-s3-30b-target/release/od-bench allocator-cost-branch-routing \
    --process-run "$run" \
    --output "work/tmp/stage3/s3-30b/run${run}.json"
done
```

The preflight checks both exact branch targets, full-state parity, exit and
retirement accounting, and allocation limits before timing. Calibration-only
emits no scored samples; each scored process independently repeats correctness
preflight and calibrates interpreter/native repetition counts for both budgets
and branch cases, writing its own adjacent calibration journal. The standalone
calibration report is a feasibility check and does not supply repetition
counts to the scored runs.
All durations are retained raw. A pair is one sequential budget4/budget0
comparison for the same branch input; pair order alternates, and each side is
published, warmed, timed, then dropped before the other side is published.
There are 20 such native allocator-configuration pairs per branch input per
process. Every timed compile or execution side must meet the 200 ms floor; any
short side leaves the full process diagnostic-only rather than trimming or
scoring only passing pairs.
The profile also records 20 paired compile samples per process. Scored reports
include the per-side warm-up count (64 calls per publication) and the pair
orders so the protocol can be audited.

Timer boundaries remain separate: compile samples time block construction,
lowering, allocation, ARM64 emission/finalization, and destruction of each
unpublished compiled block; publication and published-mapping drop are timed
and reported separately. Warm-up calls are outside the execution timer. The
execution timer covers repeated direct `PublishedCode::execute_block` calls,
including safe host wrapper/context setup, generated entry, and result copy/
decode; state setup and full-state/exit validation are outside it. The harness
retains only one `MAP_JIT` mapping at a time. It does not measure cache lookup,
dispatcher traversal, or the fallthrough suffix, and the execution timing is
not pure guest-instruction time. This profile adds no allocator/runtime policy
change. Three release runs on Apple M3 Max completed with all 360 measured
compile/execution sides above the 200 ms floor; each native side used
8,388,608 calls. From the 60 raw budget0/budget4 pair totals per set, compile
ratio median/range was 0.996036170827 (0.962808301520–1.045968410700), JZ-taken
was 1.019455351209 (0.981907318288–1.048155961189), and JZ-fallthrough was
1.038610853426 (1.008862994910–1.086055631502). These are pooled raw-pair
ratios, not ratios of run medians. Budget4 used four home values and ten spills
with 3,052 emitted bytes; budget0 used no homes and fourteen spills with 3,040
bytes; both frames were 288 bytes. This remains a bounded configuration-cost
comparison, not marginal spill cost, allocator algorithm/winner/default
evidence, or downstream dispatcher behavior. Runtime Git status timed out
after two seconds, so runtime `working_tree_dirty` is unknown (`null`); the
three runtime revisions differ while the built source revision/fingerprint is
common. Mac mini checks remain deferred until the end of Stage 3. See the
[S3-30b report](../reports/STAGE_3_S3-30b_2026-11-01.md) and
[suite manifest with checksums and raw-derived summaries](../reports/data/stage3/s3-30b/suite-manifest.json).

### S3-30e. Strict register-home reuse on M1 Pro

Compare fixed homes and strict reuse with eager flags on the five S3-36l
fixtures. Run signed `allocator-compare-s3-30` in the separate `compile`
and `warm-direct-entry` profiles. Each mode uses three independent process
rounds of 20 alternating pairs. Calibrate a common count per side and
verify actual nice −5, load coverage, full guest state and the 200 ms
side floor. The warm mode times calls into code published before the
window. [Procedure, measured bounds and archive](../reports/STAGE_3_S3-30e_2026-11-20.md)

### S3-30f. Strict register-home reuse through warm FIFO16 dispatch

Use `allocator-compare-s3-30 --profile warm-fifo16-dispatch` on the same
five eager S3-36l cases. The variants fill separate FIFO16 caches using
the normal prepared miss path. Timed sides repeat the five-case sweep
through the same dispatcher and verify all hits, five resident blocks
and stable cache geometry. The selected M1 Pro series uses three process
rounds at nice −5. [Protocol, decision and raw data](../reports/STAGE_3_S3-30f_2026-11-20.md)

### S3-35a: cold first full-corpus execution

`od-bench cold-first-run` is an opt-in Apple Silicon macOS release benchmark
for the full frozen S3-17 register-only case list and trace. It validates the
exact input hashes and admitted trace boundaries, decodes/admit-checks all
1,010 cases, and computes the interpreter oracle before timing. It also runs
and discards a native correctness preflight before timed samples.

Each sample consists of complete corpus sweeps. Interpreter and default
FIFO(16) block dispatcher samples use the same cases, input states, sweep
count, and output validation. Sample order alternates within pairs. Every cold
dispatcher sweep starts with a newly initialized runtime, arena, and empty
code cache. Its timed total includes runtime/cache/arena initialization plus
dispatch lookup, decode/key work, compilation, publication, and first corpus
execution. Cache reuse within that same corpus sweep is intentional and is
part of the workload. Interpreter timing includes its full case execution.
Fixture loading, interpreter oracle/preflight, state cloning/reset,
post-execution validation, process launch, and runtime/cache/arena teardown are
outside the timed intervals; teardown remains included in whole-run wall time.
Reports persist build/revision/fingerprint and host/toolchain metadata, input
hashes, exact timing scope, calibrated/common sweep counts, raw samples and
counters, median/range/IQR, and paired per-sweep interpreter/FIFO ratios.
After the independent per-variant calibration, a paired calibration pass
measures both variants at the same sweep count and raises that count until
each timed sample reaches 200 ms. Measured pairs retain that fixed common
count. If either side of any measured pair falls below the threshold, the
partial series is discarded, the shared count is raised from that pair's
observed duration, and the full series restarts. The report records these
series restarts with the short pair's timings and old/new sweep counts; no
short pair is accepted into reported statistics. This restart metadata is part
of the cold-first-run report schema 2.

After review, collect three separate release process runs:

```sh
for run in 1 2 3; do
  cargo run --release -p od-bench --offline -- cold-first-run \
    --case-list work/tmp/stage3/s3-17/cases.txt \
    --trace work/tmp/stage3/s3-17/dispatch-trace.json \
    --process-run "$run" \
    --output "work/tmp/stage3/s3-35/first-run-$run.json"
done
```

Three release process runs were collected on 2026-10-30. The cold FIFO
dispatcher measured 6.64–6.69 ms per 1,010-case sweep; interpreter measured
0.164–0.166 ms. The [S3-35a report](../reports/STAGE_3_S3-35a_2026-10-30.md)
records normalized medians, raw JSON, source/input hashes, calibration
restarts, and two earlier failed calibration attempts. Those attempts produced
no result report and are excluded from the statistics. This is one bounded
cold register-only workload; it does not support speed claims for other
workloads. Full pipeline component timings, warm execution and resource gates
remain open. Legacy fragment timing remains omitted because equivalent
admission and semantics were not established for this corpus.

### S3-35b: cold dispatcher pipeline attribution

`od-bench cold-phases` uses the same frozen S3-17 case list and trace on the
real FIFO16 dispatch/cache/compiler path. With
`--relocated-s3-17-paths`, pass the recovered `relocated-cases.txt` and exact
historical `dispatch-trace.json`. The trace SHA-256, 1,010 ordered fixture
identities and raw hashes, and 1,322 visits remain binding. The report's
`case_list_sha256` records the replacement list, alongside
`historical_case_list_sha256` and `case_list_mode`. The original case list
SHA-256 remains required by default.
[S3-17 recovery bundle and hashes](../reports/STAGE_3_S3-17-lookup-measurements-2026-10-26.md#exact-input-recovery-2026-11-19)

The benchmark reports distinct intervals for
block build/decode and admission, key/snapshot/lookup, IR lowering, allocation,
emission plus byte encoding/finalization, publication, and host execution
boundary. Normal lookup includes block build and key lookup. When the
dispatcher reuses the index for the current or previous RIP, the build
phase checks the saved index and the lookup phase records the hit. Hit
handling includes adjusting the saved index after LRU reordering. Guards,
cache install and other accounting remain in `other_dispatch_ns`.
Stage intervals are non-overlapping and are components of the
instrumented dispatch pass, not standalone end-to-end measurements.
An observed phase spans the `Instant` sample taken by `begin` through the clock
read taken by `end`; it includes the wrapped operation and callback/wrapper
transit between those samples. Recorder bookkeeping after the end sample is
outside that phase. The paired ordinary/observed totals measure overall
instrumentation overhead.

The ordinary path uses a statically selected no-op observer; only the bench
dependency enables `od-jit/phase-observation`, and wall-clock phase timestamps
are available through a separate observed dispatcher entry point. Each sweep
constructs a fresh FIFO16 runtime/cache/arena. Input parsing, interpreter-oracle
checking, per-case state clone and output validation are outside dispatch-call
intervals; initialization is recorded separately and teardown is outside them.
Ordinary and observed preflight must match each case's interpreter result for
all `LongModeState` fields, masking only fixture-declared undefined RFLAGS bits,
and match aggregate calls, retirement, native blocks and all cache counters
before sampling. Phase event counts are checked against visits, cache
misses/compiles, publications and host executions.

Each paired sample must independently contain at least 200 ms of dispatch
intervals; short samples discard and restart the series at a larger common
sweep count, persisting each floor-triggering pair and restart decision in the
report. Collect three sequential release processes after independent source
review and during a quiet host window. Preserve raw samples,
source/input hashes, host/toolchain metadata and pair order. Report paired
observer overhead and uncertainty across all 60 pairs. Do not sum phase medians
or compare phase components with differently scoped whole-path reports as an
exact total. This slice does not select a cache policy or change a default.

```sh
for run in 1 2 3; do
  cargo run --release -p od-bench --offline -- cold-phases \
    --case-list work/tmp/stage3/s3-17/cases.txt \
    --trace work/tmp/stage3/s3-17/dispatch-trace.json \
    --process-run "$run" \
    --output "work/tmp/stage3/s3-35/pipeline-clean-$run.json"
done
```

Three clean release process runs completed on 2026-10-31 after independent
source review. Across 60 accepted paired samples the ordinary FIFO16 dispatch
median was 6.752 ms per 1,010-case sweep and the observed median was 6.986 ms.
The observed/ordinary ratio median was 1.0301 (IQR 1.0261–1.0342; range
0.9831–1.1075). Per-phase event medians, spread, host/source/input hashes, and
raw JSON hashes are in the [S3-35b report](../reports/STAGE_3_S3-35b_2026-10-31.md).
An initial provisional series was excluded when a Stage 2 test appeared during
that window; the test was not stopped, and the complete three-run series was
repeated after it exited. This evidence covers only the frozen register-only
corpus and does not select an optimization or default.

### S3-31: bounded warm dispatcher phase harness

`od-bench warm-dispatch-phases` is an opt-in bounded measurement harness for the
accepted S3-17 frozen case list and dispatch trace. It checks the case-list
SHA-256 `b9276b52556b3692552de074e83cd8aef0c777f29861bd19ab09c188e41615d3`
and trace SHA-256
`bf8d5efe0c52a47cbb4682f67ea73a82e684d463733aff3be60fed0b280bd5b3`
(1,010 inputs, 1,322 visits). The two strata stay separate:

| Stratum | Frozen input and visits | Fixture SHA-256 |
|---|---|---|
| `recorded_multiblock` | case index 9, `gen_v1_000000005eedcafe_00000009`, entry RIPs `[0, 15]` | `bb7f1c493a7d7ef128e87fc0b1b3b10c58f176d292bd8d186adc33a1f9424913` |
| `self_loop` | case index 1003, `s0_09_sub_jnz_loop`, entry RIPs `[0, 0, 0]` | `720abcca7c3bbc11593b1b6a1a908cb24206eadb7df3d3eeed14b2340091227c` |

Each stratum uses one shared warmed FIFO(16) engine and arena. An ordinary
cold prewarm compiles and admits the resident entries; then ordinary and
observed hit-only preflight calls run on that same cache, compare full result
and state against the interpreter oracle (masking only fixture-declared
undefined RFLAGS bits), and check per-call counter deltas.
Calibration and measurements alternate the two paths on the shared runtime.
Each sample records cumulative cache counter snapshots before and after its
sweep and the resulting delta; expected hits equal visits per call times
sweeps, with no misses, compiles, publications, or evictions. Full result/state
validation is outside each timed call.

For each of three release process runs, the harness collects 20 paired samples
per stratum. Each side of every pair must reach a 200 ms timer floor; if not,
the paired series restarts with a larger common sweep count. The `order` field
records which path ran first. Keep stratum results separate. Three bounded
release process runs are complete; cross-run synthesis is in the
[S3-31 report](../reports/STAGE_3_S3-31_2026-11-01.md) and
[suite manifest](../reports/data/stage3/s3-31/suite-manifest.json). Broad
S3-31 acceptance, total lookup attribution, and any linking claim remain open.

The full timed interval wraps `Variant::call` or `Variant::call_observed`, so
it includes adapter setup (CodeView, dependency and control/context setup) as
well as the complete dispatcher call. State cloning/reset, PhaseRecorder
construction/reset, full result/state validation, and phase-total extraction
are outside the interval. Warm active phases are block build/admission,
`key_snapshot_and_initial_lookup`, and the host execution boundary. The lookup
phase covers minimum sizing, key construction, initial snapshot validation,
one `cache.find`, and its hit/miss update for normal lookup. When reusing
the current or previous RIP, the build phase checks the saved index and
the lookup phase records the hit. Hit handling includes adjusting the
saved index after LRU reordering. Next-entry selection at continuation, cached-snapshot
and code-view revalidation, guards, accounting, other cache bookkeeping,
and adapter and recorder work contribute to the
unattributed residual. The host boundary includes backend
and arena checks, host context, generated entry, and result decoding, so it is
not pure guest execution time.

Observed/ordinary ratios are the net difference between the two full call
paths, including recorder work and any generic-instantiation differences;
they are not a pure observer-cost estimate. The phase split does not isolate
total lookup cost, pure generated-code host-execution time, or a linking
benefit. High-water resident counters and capacity-derived available slots
are not live occupancy. No linking, cache-policy, production-default, or
performance conclusion follows from the harness alone.

```sh
for run in 1 2 3; do
  cargo run --release -p od-bench --offline -- warm-dispatch-phases \
    --case-list work/tmp/stage3/s3-17/cases.txt \
    --trace work/tmp/stage3/s3-17/dispatch-trace.json \
    --process-run "$run" \
    --output "work/tmp/stage3/s3-31/warm-dispatch-$run.json"
done
```

### S3-35c: cold direct-entry checked-memory comparison

`od-bench two-site-memory-cold` is an opt-in Apple Silicon release profile for
the exact two-sequence S3-34a subset from the shared `od-testkit` provider:
three fixed seeds and 400 cases for each sequence/seed combination, 2,400
unique inputs total. The third S3-34a sequence is excluded. Every input gets
two preflight executions per backend. Preflight and every result compare full
CPU state, RAM, normalized exit, retirement, remaining budget, and exact
ordered callback records (addresses and widths), including deterministic
same-backend equality across the two trials.

For each native timing repetition, the timer starts before IR memory-block
compile and includes publication, direct typed entry execution, and explicit
destruction of `PublishedCode` and the IR block. The interpreter timer includes
only interpreter execution. Fixture construction, state/RAM reset, and full
result validation are outside both timers. This path has no dispatcher,
VMHost, or cache/artifact reuse across inputs/repetitions.

Each process calibrates independently, then runs 20 alternating pairs at 1,024
repetitions per side. Both sides must meet the 200 ms floor in every pair; a
failed floor classifies the whole process diagnostic-only and preserves all
samples without trimming. A previous lower-cap calibration that missed the
interpreter floor is retained as diagnostic; the separate calibration-only run
met the floor at 1,024. The projection artifact estimates 16.7555 minutes for
cumulative calibration through the reserve cap of 2,048 plus 20 pairs at 2,048.
This is linear inference, not a measured full-run duration; it excludes setup,
teardown, and other overhead. Scored runs calibrated and measured at 1,024.

Scored commands, each with a distinct output path:

```sh
for run in 1 2 3; do
  cargo run --release -p od-bench --offline -- two-site-memory-cold \
    --process-run "$run" \
    --output "work/tmp/stage3/s3-35c/run$run.json"
done
```

Three reviewed release process runs completed on 2026-11-01. All 60 timing
pairs passed the floor. The raw-total native/interpreter ratio median was
71.4765 (range 66.7736–93.9423); run medians were 70.0309, 71.7841, and
71.1482. No sample was trimmed. Stage 2 compiler activity overlapped sampled
intervals in all runs, with Graphify activity sampled in runs 1 and 3. Monitoring
is point-in-time, reports have no per-pair timestamps, and exact impact on
individual pairs is unknown. Run1/run2 numeric executor exits were not retained
(success is inferred from report status/all-floor gate); run3 exit0 was captured.
Runtime dirty-tree status is unknown in all reports. This is a bounded fixture
result only; it does not select a production default or general winner. See the
[S3-35c report](../reports/STAGE_3_S3-35c_2026-11-01.md),
[reviewed suite manifest](../reports/data/stage3/s3-35c/suite-manifest.json),
and [raw evidence archive](../reports/data/stage3/s3-35c/).

### S3-35d: fresh runner process comparison

The process benchmark runs interpreter, legacy fragment JIT
(`--engine jit`) and the uncached IR dispatcher (`--engine jit-dispatch`)
on the same five S3-14 branch/helper fixtures. The case list, trace and
each fixture's bytes must match the recorded S3-36b digests. The trace
binds the inputs. The interpreter output from the current build provides
the comparison state. All variants pass a preflight, and every timed
launch must match that output, including exit, retirement and snapshot.

Each fixture starts a fresh release `od-runner` process. The timed interval
includes spawn, fixture parsing, engine execution, JSON transfer and child
exit. JSON parsing and validation in the benchmark controller are outside
the timer. Each sweep sums five intervals and retires 14 guest instructions.
No guest code survives between processes. macOS file caches are left in
their normal state. These timings include startup and cannot replace the
in-process cold or warm measurements above.

From the repository root:

```sh
OPEN_DESKTOP_GIT_REVISION="$(git rev-parse HEAD)" \
  RUSTC_VERSION="$(rustc --version)" cargo build --release --offline -p od-runner
mkdir -p work/tmp/s3-35d
for run in 1 2 3; do
  python3 tools/bench/stage3_cold_process.py --output "work/tmp/s3-35d/run-$run.json"
done
```

The script needs local macOS host-model information from `sysctl`. It
calibrates a common sweep count to at least 300 ms per engine, then repeats
every engine order four times across 24 groups. Each scored sample must
reach 200 ms. Three sequential runs on Mac15,11 / Apple M3 Max, macOS
26.7.1 (25G241), used release revision `31ecf35` and 32 sweeps per sample.
All 34,560 scored child launches passed the input and parity checks. The
shortest sample was 404.262 ms. One-minute host load averages measured
at the start and end of each run ranged from 8.02 to 12.04. Power and
thermal state were not sampled.

Median ms per five-process sweep, with observed minima and maxima:

| Run | Interpreter | Legacy fragment JIT | IR dispatcher |
| --- | ---: | ---: | ---: |
| 1 | 14.073 [12.964, 35.738] | 14.082 [12.633, 31.541] | 14.314 [13.099, 17.561] |
| 2 | 15.459 [13.879, 35.571] | 15.277 [13.680, 36.319] | 15.587 [13.780, 36.734] |
| 3 | 14.168 [13.573, 35.639] | 14.150 [13.644, 36.686] | 14.277 [13.843, 36.749] |

Across the 72 paired observations, the legacy/interpreter median time
ratio was 0.9877 [0.5010, 1.5477] and dispatcher/interpreter was 1.0065
[0.3829, 1.3372]. The observed spread crosses parity for both comparisons.
The measurements do not establish a speed difference or a default policy.
A pilot under the workspace sandbox did not write a report because
`sysctl` was denied. The measured runs queried the host before calibration.
Raw evidence is archived as [run 1](../reports/data/stage3/s3-35d-cold-process/run-1.json),
[run 2](../reports/data/stage3/s3-35d-cold-process/run-2.json) and
[run 3](../reports/data/stage3/s3-35d-cold-process/run-3.json).

### S3-36a: bounded resident warm register-only execution

`od-bench warm-first-run` is an opt-in Apple Silicon macOS release benchmark
for a deterministic prefix of the frozen S3-17 cases that fits within the
FIFO(16) cache. It validates and admits the full frozen case list and trace,
then selects complete cases from the prefix until their summed per-case
`unique_entries` budget reaches the cache capacity. This conservative sum is
an upper bound, not the global count of distinct cache keys. It prewarms one FIFO runtime outside timed
samples and retains that runtime through calibration and measurement. Timed
dispatcher calls must report cache hits with zero additional misses, compiles,
publications, or evictions. Each sample resets guest state from the same
fixture values and validates full outcomes outside the timed call intervals.
Interpreter samples run the same selected cases and work. Samples alternate
order, use a common calibrated sweep count, and report raw counts, normalized
medians/range/IQR, cache counters and paired per-sweep ratios.

The complete 1,010-case frozen corpus is unsuitable as a resident warm sample:
FIFO(16) capacity is smaller than the active working set. A recorded cold
corpus sweep observed 1,320 misses/compiles and only 2 hits, so repeating the
whole corpus would measure churn/recompilation, not steady-state cache hits.
Three release runs measured the warm FIFO dispatcher at 12.129–12.343 µs per
14-case sweep and the interpreter at 2.019–2.053 µs. The interpreter was about
6.0× faster on this slice; this does not support a result for other workloads.
The raw JSON, hashes, counter checks, restart data and timing boundaries are in
the [S3-36a report](../reports/STAGE_3_S3-36a_2026-10-30.md). This path covers
only a bounded register-only resident slice; S3-36b records separate narrow
branch/helper evidence. Memory and the full workload/resource matrix remain
open.

### S3-36b: bounded branch/helper warm profile

`od-bench warm-branch-helper` is an opt-in Apple Silicon macOS release
benchmark bound to the exact case-list and trace digests for the five accepted
S3-14 fixtures: four conditional-branch boundary cases and
`s3_14_live_through_helpers`. It validates interpreter/JIT outcomes and
retirements before timing, selects a deterministic prefix that fits FIFO(16),
prewarms one retained FIFO runtime, and rejects timed dispatcher samples unless
they contain hits with zero miss/compile/publication/eviction deltas. Calibrated
interpreter and dispatcher samples alternate over the same reset inputs. Raw
sample durations, paired ratios, counters, input hashes and timer boundaries
are recorded. Three release runs measured FIFO at 3.736–3.959 µs/sweep and
interpreter at 0.726–0.751 µs/sweep; the interpreter was about 5.3× faster on
these fixtures. The fixed list, trace, raw results, hashes and timer scope are
in the [S3-36b report](../reports/STAGE_3_S3-36b_2026-10-30.md). This is
bounded branch/helper evidence; it does not cover memory, fallback or
invalidation workloads and does not complete S3-36.

### S3-56: generic register cold and warm on the same resident corpus

The existing `cold-first-run` and `warm-first-run` commands accept
`--generic-register` on Apple Silicon macOS release builds. This opt-in
selects the same frozen five S3-14 cases and trace used by S3-36b and runs
`NativeRegisterV1Admission` through `run_multi_cached_native_register_v1_controlled`
with eager flags and FIFO(16). Without the flag both commands retain their
S3-17 profiles. The default FIFO `cold-first-run` also accepts the exact
S3-14 case list and trace. Use `warm-branch-helper` for the corresponding
resident FIFO profile on those inputs. Other commands reject the flag.

Both list and trace SHA-256 values, each fixture/program hash, trace visits,
interpreter outcome and retirement are validated before timing. The generic
admission is built before timing. Preflight rejects a bare NOP: it is the only
current NativeRegisterV1 interpreter handoff, and each successful measured
generic dispatch also requires `retired_interpreter == 0`. Thus the recorded
zero fallback-helper calls are inferred from this checked eligibility and
successful dispatch, not from an instrumented helper-call counter. This is a
native-only workload; it does not exercise the blocked S3-55 mixed fallback.

Cold samples sum fresh FIFO arena/cache initialization and calls over all five
cases; warm samples use one prewarmed resident FIFO cache and reject any
measured miss, compilation, publication or eviction. The interpreter runs the
same cases and reset states. State cloning, fixture/trace loading, admission,
oracle preparation and result validation remain outside timed call intervals.
Each timed generic `Variant::call` includes benchmark-wrapper selection,
`CodeView`/dependency and fixture-context construction, and initialization of
the stop byte as well as the dispatch itself; it is not a bare dispatcher-only
latency. The generic/legacy comparison therefore includes these harness costs.
Each process uses the existing common-sweep calibration: 20 alternating pairs,
at least 200 ms for each side; an under-duration sample discards and restarts
the series. Reports include raw sample times, retirement split, cache counters,
derived hit rate, median/range/IQR, source fingerprint and host configuration.

For example, from the repository root, use fresh output paths:

```sh
mkdir -p work/tmp/s3-56-repro
for run in 1 2 3; do
  cargo run --release -p od-bench --offline -- cold-first-run --generic-register \
    --case-list tests/fixtures/x86/stage3/s3_14_branch_helper_case_list.txt \
    --trace docs/reports/data/stage3/s3-36b/trace.json --process-run "$run" \
    --output "work/tmp/s3-56-repro/cold-$run.json"
  cargo run --release -p od-bench --offline -- warm-first-run --generic-register \
    --case-list tests/fixtures/x86/stage3/s3_14_branch_helper_case_list.txt \
    --trace docs/reports/data/stage3/s3-36b/trace.json --process-run "$run" \
    --output "work/tmp/s3-56-repro/warm-$run.json"
done
```

For a FIFO comparison on this same corpus, run `cold-first-run` with the
paths above and omit `--generic-register`. Run `warm-branch-helper` with
those paths for the warm side.
[Matched FIFO/generic runs](../reports/STAGE_3_S3-56_MATCHED_2026-11-19.md)

The [S3 Core report](../reports/STAGE_3_CORE_REPORT.md)
records the six process runs and their limitations. S3-35a's 1,010-case cold
corpus has its own direct comparison below. S3-36b uses the same five-case
digests as the bounded historical warm observation. The reports record the
build differences. Stage 3 acceptance is tracked separately in S3-41.

#### S3-56 cold comparison on the recovered S3-17 corpus

The `cold-first-run --relocated-s3-17-paths` opt-in accepts an explicit
list of alternate fixture paths for the exact historical S3-17 trace.
The trace hash, 1,010 ordered fixture identifiers and hashes, 1,322 visits,
outcomes and retirements remain binding. Reports record the actual list
hash, the expected historical list hash and `case_list_mode`. The original
list check remains the default for S3-17. Both FIFO and `--generic-register`
accept the opt-in. The generic cold path requires native-only admission
for all inputs.

Recover the trace, list and fixtures at the paths in the recovery report.
Build `od-bench` in release mode, sign it for Hardened Runtime with
`apps/vmhost/Configuration/vmhost-smoke.entitlements`, and use its absolute
path as `OD_BENCH`. The following example runs round 1 from the repository
root and assumes the launching shell has nice 0. Check that each benchmark
process runs under the caller's UID with effective nice −5. The archived
launcher checks those values and user-interactive QoS in the benchmark
process itself. Use the archived build and launcher to repeat the measured
series with the same QoS, input and ordering controls.

```sh
input_dir=work/tmp/s3-17-exact-recovery/verified
benchmark_uid=$(/usr/bin/id -u)
run_cold_s3_17() {
    /usr/bin/sudo -n /usr/bin/nice -n -5 /usr/bin/sudo -n -u "#$benchmark_uid" -- \
        "$OD_BENCH" cold-first-run --relocated-s3-17-paths \
        --case-list "$input_dir/relocated-cases.txt" \
        --trace "$input_dir/dispatch-trace.json" "$@"
}
run_cold_s3_17 --process-run 1 --output work/tmp/s3-56-cold-fifo-1.json
run_cold_s3_17 --process-run 1 --output work/tmp/s3-56-cold-generic-1.json --generic-register
```

Use fresh output paths and reverse process order in round 2, then repeat
round 1 order in round 3. Each process times 20 paired JIT/interpreter
intervals with the same number of sweeps per side and a 200 ms floor per
interval. Compare the same-binary processes first, and report the historical
S3-35a comparison with its own interpreter baseline. The S3-36b comparison
uses the five S3-14 inputs described above.
[Recovered inputs](../reports/STAGE_3_S3-17-lookup-measurements-2026-10-26.md#exact-input-recovery-2026-11-19)
[Cold results, exact release build and archived launcher](../reports/STAGE_3_S3-56_S3-17_2026-11-19.md)

### S3-36c: resident warm NOP-fallback comparison

`od-bench warm-native-fallback` selects 19 seed/index identities from the
frozen S3-34p NativeRegisterV1 corpus. The preflight recomputes all 1,200
interpreter observations, binds the exact corpus bytes and input digest, and
checks both seed and index for the selected set. It rejects a selected input
unless it reaches `BudgetExhausted`, consumes one interpreter-retired NOP at
the budget boundary after either two or three native instructions (later code
bytes can remain unexecuted), and its eager repeat
dispatch performs exactly one cache hit with zero misses, compiles,
publications, or replacements. The ten two-native cases and nine three-native
cases remain separate strata.

For each input in turn, the release runner creates one capacity-one cache,
executes and validates one untimed prewarm, and retains that single executable
mapping throughout calibration and measurement. It drops the mapping before
moving to the next case. Twenty interpreter/cached pairs alternate order for
each case; a shared repetition count is calibrated to at least 200 ms per
side, with the whole series restarted if a pair falls below the floor. The
timed intervals cover the complete eager dispatcher or interpreter execution;
state reset, `CodeView`/control setup, validation, and cache-counter checks are
outside timing. Every timed cached dispatch must add one hit and no other cache
activity. Reports retain per-case raw pairs, ratios and spread, retirement
strata, prewarm counters, resident high-water sizes, and host/source metadata.

Run a non-scored preflight first:

```sh
cargo run --release --offline -p od-bench -- warm-native-fallback \
  --corpus work/stage3-native-register-v1/manual/native-register-v1-observations.json \
  --preflight-only --output work/tmp/stage3/s3-36c/preflight.json
```

After the implementation commit and independent source review, collect three
release processes sequentially with distinct report paths. A Stage 2 test
launch by itself is not a stop condition; record actual process/load snapshots
and keep or repeat a run based on observed impact and paired spread. Do not
trim pairs after seeing results. Three runs completed with all 20 retained
pairs per input. The run-level median-of-case-medians for cached-dispatch /
interpreter elapsed ratios ranged from 5.223–5.259 for the 10 two-native-plus-NOP
cases and 4.313–4.376 for the nine three-native-plus-NOP cases. Stage 2
compiler/test activity
overlapped snapshots in all runs; run 3 also had a brief Graphify update
overlap; a point-in-time snapshot sampled that process at 89.5% CPU. The
reconstructed snapshots lack per-pair wall-clock times, so overlap
effects cannot be attributed. This profile measures only the frozen warm
native-plus-NOP `BudgetExhausted` inputs; it does not establish general
fallback, memory, physical x86, Mac mini, or full Stage 3 performance behavior.
See the [S3-36c report](../reports/STAGE_3_S3-36c_2026-10-31.md) and its
[reviewed suite evidence](../reports/data/stage3/s3-36c/measurement-suite-manifest.json).

```sh
for run in 1 2 3; do
  cargo run --release --offline -p od-bench -- warm-native-fallback \
    --corpus work/stage3-native-register-v1/manual/native-register-v1-observations.json \
    --process-run "$run" \
    --output "work/tmp/stage3/s3-36c/warm-native-fallback-$run.json"
done
```

### S3-36d: resident warm direct-entry checked-memory profile

`od-bench two-site-memory-warm` is an opt-in Apple Silicon macOS profile over
only the original two S3-34a sequences: `store_then_load` and
`load_then_store`, three fixed seeds, and 400 inputs per seed/sequence (1,200
per sequence, 2,400 total). It excludes the later `load_then_load` sequence.
Two untimed preflight trials per input/backend compare complete CPU state,
RAM, exit/retirement/budget and callback events; this gives 4,800 executions
per backend and 4,800 parity trials. Each backend also completes one validated
warmup sweep per sequence.

For each sequence, the runner compiles and publishes one block, retains that
same mapping throughout preflight, warmup, calibration and scoring, then drops
it before compiling the next sequence. Timed samples call the direct typed
native entry or interpreter only. Reset and validation are outside the timers.
The profile has no dispatcher lookup or cache activity, so it reports no
cache hit/miss counters. Calibration-only passed the 200 ms common floor at
2,048 repetitions per side; three scored runs kept all 20 alternating pairs
per sequence and all pairs passed the 200 ms floor.

The pooled raw-total native/interpreter ratio median/range was 1.3718847445
(1.3116083380–1.4203506060) for `store_then_load` and 1.3662312961
(1.2865399535–1.4421564464) for `load_then_store`. These per-sequence results
are not combined across strata. They describe only this bounded resident
direct-entry fixture; they do not establish general memory performance,
production behavior, or a global winner. Full S3-36 dispatcher/lookup and
workload coverage remains open.

Monitoring is point-in-time. Stage 2 test processes appeared idle at sampled
scored-run snapshots; the calibration envelope also records Stage 2 compiler
activity after or near that short run. With no per-pair timestamps, overlap
and pair-level impact are unknown. Runtime dirty status is `null` because the
git status probe timed out. Mac mini checks were not run and remain deferred to
the end of Stage 3. No owner/MMU, VMHost, SMC, other memory forms, or broader
guest workloads are covered.

The preflight and calibration-only invocations are:

```sh
cargo run --release -p od-bench --offline -- two-site-memory-warm \
  --preflight-only --process-run 1 \
  --output work/tmp/stage3/s3-36d/preflight.json
cargo run --release -p od-bench --offline -- two-site-memory-warm \
  --calibration-only --process-run 1 \
  --output work/tmp/stage3/s3-36d/calibration.json
```

The three scored processes use `--process-run 1`, `2`, and `3` with distinct
output paths. The [S3-36d report](../reports/STAGE_3_S3-36d_2026-11-01.md)
and [reviewed evidence archive](../reports/data/stage3/s3-36d/) preserve the
reports, journals, monitoring envelopes, and suite manifest.

```sh
for run in 1 2 3; do
  cargo run --release -p od-bench --offline -- two-site-memory-warm \
    --process-run "$run" \
    --output "work/tmp/stage3/s3-36d/run$run.json"
done
```

### S3-36e: resident capacity-one cached checked-memory full-call profile

`od-bench two-site-memory-cache` uses only the same two frozen S3-34a
sequences, with 1,200 inputs per sequence. It retains one capacity-one
`MemoryPairCache` and one published mapping for each sequence. The native
timer covers the complete `MemoryPairCache::run`: profile/context/source and
dependency/key checks, cache lookup and counters, and typed host execution.
State/RAM/callback reset and complete result validation stay outside the timer.
Interpreter calls are timed separately. Each run requires one setup
miss/compile/publication followed by hit-only warmup, calibration, and scoring;
cache state is cleared between sequence strata.

The release preflight passed on Apple M3 Max/aarch64/macOS 26.7.1 with the
frozen input digest and 15-file source fingerprint. It performed 4,800
interpreter and 4,800 cached executions and 4,800 parity trials. Each sequence
reported 2,399 hits, one miss/compile/publication, no replacements, and one
resident entry. `timing_started` was false. Runtime Git dirty status is `null`
because the two-second Git probe timed out; the build source tree was clean.
The calibration-only release run passed the 200 ms floor for both sequences
at 2,048 repetitions per side, with 12 retained attempts per sequence and no
scored pairs. The outer `cargo` command envelope was 55.671 s; the report's
`total_elapsed_ns` was 10.621381750 s. A point-in-time envelope observed
Graphify in 4 of 14 snapshots during the before/early portion and a Stage 2
`od-runner` test in 8 of 14 snapshots; its `rustc` child appeared in six later
samples. Sampled one-minute load averages ranged from
2.16 to 2.61; the visible `rustc` samples ranged from 0.0% to 120.3% CPU.
Stage 2 was not stopped. The envelope has no per-call timestamps, so overlap
with timed calls cannot be assigned. At the time of calibration, no scored
result was available.

Scored release run 1 completed with 20 retained alternating pairs per
sequence; every side exceeded the 200 ms floor. The raw
`native_total_ns/interpreter_total_ns` median and range were 2.7592
(2.6746–2.8856) for `store_then_load` and 2.8393 (2.7617–2.9279) for
`load_then_store`. The sequence strata remain separate; later processes are
reported independently below.
The point-in-time envelope covered an outer 156.740 s command on M3 Max and
sampled one-minute load averages from 1.73 to 3.95. Graphify appeared in 7 of
34 snapshots. A Stage 2 `od-runner` test was visible in 14 of 34 snapshots
during the earlier portion of the envelope; a `rustc` child reached 21.2% CPU
in one sample. The sparse monitor
has no per-pair timing, so it cannot attribute overlap to individual samples.
Stage 2 was not stopped.

Scored release run 2 also retained all 20 alternating pairs per sequence and
passed the 200 ms floor for every side. Its raw
`native_total_ns/interpreter_total_ns` median/range was 2.6903
(2.6348–2.7647) for `store_then_load` and 2.7630 (2.7334–2.7913) for
`load_then_store`; the strata remain separate. The process recorded exactly
49,152,000 hit-only calls per sequence and no scored misses, replacements,
compiles, or publications. The envelope covered 146.600 s, with one-minute
load averages 1.84–3.29 and a Stage 2 `od-runner` test visible in 22 of 32
snapshots. Its `rustc` child reached 25.9% and 26.0% CPU in two samples; the
benchmark's own release `rustc` compile reached 109.6% in one. Graphify was not
visible. No per-pair timestamps are available.

Scored release run 3 retained 20 alternating pairs per sequence, with every
side above the 200 ms floor. Median/range was 2.7391 (2.6830–2.7733) for
`store_then_load` and 2.7306 (2.6390–2.8354) for `load_then_store`; keep the
strata separate. Scored counters again showed 49,152,000 hits per sequence and
no misses, replacements, compiles, or publications. The 136.516 s outer
envelope sampled load averages from 2.13 to 7.85, with Graphify absent. Stage 2
`od-runner` cargo tests appeared in 9 of 30 snapshots and `od-x86-runner` cargo
tests in 20 of 30. Rustc samples included the benchmark's `od_bench` compile at
524.3% CPU and Stage 2 `od_testkit`/`od_x86_runner` compiles at 14.9–53.9%.
Stage 2 was not stopped. These are sparse outer-process samples without
per-pair timestamps, so they cannot assign load to individual measurements.

Across the three release processes, the median and full range of paired
`native_total_ns/interpreter_total_ns` ratios were 2.7222892353
(2.6348242133–2.8855539942) for `store_then_load` and 2.7650079504
(2.6390215880–2.9278959372) for `load_then_store`. There were 60 pairs per
sequence; the two strata remain separate. A ratio above one means interpreter
time was lower on these inputs. This bounded result does not generalize to
other memory forms or guest workloads.

The [suite manifest](../reports/data/stage3/s3-36e/suite-manifest.json),
SHA-256 `e643469ccb79ad69ebb9347f657c680f62b90c4a7e9c1d1c29111e4ad5a57c3f`,
binds 13 preflight, calibration, scored-report, journal, and monitoring files.

Run the release preflight first:

```sh
cargo run --release --offline -p od-bench -- two-site-memory-cache \
  --preflight-only --process-run 1 \
  --output work/tmp/stage3/s3-36e/preflight.json
```

The [S3-36e report](../reports/STAGE_3_S3-36e_2026-11-01.md) and
[preflight artifact](../reports/data/stage3/s3-36e/preflight-release-run1.json),
[calibration artifact](../reports/data/stage3/s3-36e/calibration-run1.json),
and [scored runs 1](../reports/data/stage3/s3-36e/run1.json) and
[2](../reports/data/stage3/s3-36e/run2.json) and
[3](../reports/data/stage3/s3-36e/run3.json) record completed gates. The
three-run set is complete for this bounded profile. Mini checks remain deferred
to the end of Stage 3.

### S3-36f: cached NativeRegisterV1 register recurrence full-call profile

`od-bench cached-native-loop` compares the complete capacity-one cached
dispatcher call with the interpreter for two fixed helper-free loops. Form A
is `LEA RAX,[RBX+RCX]; XCHG RAX,RBX; JNZ entry` (3 guest instructions per
iteration). Form B adds a second `LEA; XCHG` pair (5 instructions per
iteration). Each form is measured at 1, 64, and 4,096 iterations. The budgets
are respectively 3/192/12,288 and 5/320/20,480 instructions. These are
synthetic register recurrences, not guest software or production workloads.

The native timer encloses each complete
`run_cached_native_register_v1_controlled` call, including validation,
capacity-one cache lookup, published native execution, and exit. State reset,
code-view construction, full-state validation, and serialization are outside
the call timer. The interpreter times the full `run` call on the same bytes,
state, and budget. Preflight checks zero work, exact full budget, a budget
boundary one instruction before loop completion, and `StopAddress` after the
first LEA; it compares full CPU state, flags, RIP, exit, retirement, and
remaining budget. It also checks the independent wrapping recurrence, one
publication, cache counters, and emitted/logical resident bytes. Each scored
native invocation must be hit-only with no miss, compile, publication, or
eviction. The report records the first full cache-miss dispatch separately;
that duration includes compile, publication, and execution, and is not a
compile-only measurement or break-even input.

Run the release preflight, then three separate release processes:

```sh
cargo run --release --offline -p od-bench -- cached-native-loop \
  --preflight-only --output work/tmp/stage3/s3-36f/preflight.json
for run in 1 2 3; do
  cargo run --release --offline -p od-bench -- cached-native-loop \
    --process-run "$run" --output "work/tmp/stage3/s3-36f/run-$run.json"
done
```

Each process retains 20 alternating pairs per stratum, with a 200 ms minimum
for every side and calibrated common call counts. Across the three M3 Max
release runs all six strata passed the floor and accounting checks. The
60-pair median native/interpreter ratios were 4.7661 (`a_1`), 4.8890
(`a_64`), 4.8938 (`a_4096`), 3.7205 (`b_1`), 3.8092 (`b_64`), and 3.7805
(`b_4096`); every paired ratio was above parity. Interpreter was faster on
these inputs, so this profile supplies no useful native target scenario and
does not support a cache or runtime default change. It does not close S3-36 or
general Stage 3 performance acceptance. Runtime `working_tree_dirty` is
unknown because the two-second Git status probe timed out, although the build
source tree was clean at the recorded commit. Mini checks remain deferred to
the end of Stage 3. See the [S3-36f report](../reports/STAGE_3_S3-36f_2026-11-01.md)
and [suite manifest](../reports/data/stage3/s3-36f-20261101/suite-manifest.json).

### S3-31b: cached NativeRegisterV1 phase attribution on S3-36f loops

`od-bench cached-native-loop-phases` runs the same two fixed kernels and six
strata as S3-36f: `a`/`b` at 1, 64, and 4,096 loop iterations. It compares the
ordinary cached dispatcher with an explicit observed entry using the same
capacity-one cache and published block. It records separate ordinary and
observed full-call elapsed time, raw paired ratio and signed full-path delta,
phase totals/counts for observed calls, signed residual, and cache counters.
The delta is observed-minus-ordinary for the complete measured paths; it
includes observer instrumentation and timing/path noise and is not an isolated
observer cost or a correction.

Three non-overlapping phases are recorded: `BlockBuildAndAdmission` wraps
only the block builder; `KeySnapshotAndLookup` wraps minimum cache sizing and
capacity, key construction, first snapshot validation, first cache lookup and
counter update; `HostExecutionBoundary` wraps only
`backend.execute_cached_block`, including its host wrapper/result decoding.
The repeated snapshot validation and `matches_code_view`, run guards,
stop/event/budget checks, fallback, retirement aggregation, post-call
validation, and observer hook overhead remain outside the measured phases and
are represented in the residual. The key phase is not total lookup/validation
cost and the execution boundary is not pure generated-code time. Warm
`IrLowering`, `Allocation`, `EmissionAndFinalization`, and `Publication` phase
counts are zero; cache counters separately require one initial compile and
publication only.

Preflight requires full interpreter/ordinary/observed state and accounting
parity, one resident entry, hit-only warm calls, and phase counts equal to
visits (`calls × loop iterations`). It checks zero work, entry STOP, event,
and pre-admission code mismatch; errors inside measured phases are untested.
Run the release preflight followed by three independent processes:

```sh
cargo run --release --offline -p od-bench -- cached-native-loop-phases \
  --preflight-only --output work/tmp/stage3/s3-31b/preflight.json
for run in 1 2 3; do
  cargo run --release --offline -p od-bench -- cached-native-loop-phases \
    --process-run "$run" --output "work/tmp/stage3/s3-31b/run-$run.json"
done
```

Each process keeps 20 alternating pairs per stratum, calibrates equal calls
within the pair, and requires every side to exceed 200 ms. All 720 sides
passed. The six 60-pair median observed/ordinary ratios ranged from 1.0900 to
1.1182; the `b_64` range crossed parity. Median observed-path shares were
21–22% build, 43–44% key/snapshot/first lookup, and 4–5% execution boundary
for form `a`, and 32–33%, 39%, and 5–6% for form `b`. These are descriptive
shares for this synthetic workload, not exact production runtime shares.
They do not establish a linking benefit or justify a cache/runtime policy
change. Runtime `working_tree_dirty` is unknown because the two-second Git
status probe timed out, although build source tree was clean at the recorded
revision. Mini checks remain deferred. See the
[S3-31b report](../reports/STAGE_3_S3-31b_2026-11-01.md) and
[suite manifest](../reports/data/stage3/s3-31b-20261101/suite-manifest.json).

### S3-31c: run-local prepared-key reuse candidate

`od-bench cached-native-loop-reuse` compares the ordinary cached NativeRegisterV1
dispatcher, an opt-in prepared-key reuse candidate, and the synchronous
interpreter on the two fixed S3-36f recurrence kernels at 1, 64, and 4,096
iterations. The candidate prepares one key for each invocation and records
subsequent reuse within that invocation. Each preflight stratum checks full
guest-state, retired-instruction, and budget parity; the six partial/control
cases cover continuation after LEA/XCHG, before JNZ, STOP before XCHG, STOP at
JNZ, and wrapping operand reuse.

Run the release preflight, followed by three independent timing processes:

```sh
cargo run --release --offline -p od-bench -- cached-native-loop-reuse \
  --preflight-only --output work/tmp/stage3/s3-31c/preflight.json
for run in 1 2 3; do
  cargo run --release --offline -p od-bench -- cached-native-loop-reuse \
    --process-run "$run" --output "work/tmp/stage3/s3-31c/process-$run.json"
done
```

Each timing process retains 20 paired triples per stratum (baseline, candidate,
interpreter), with order rotated across the six permutations and a 200 ms floor
for every measured side. State reset and CodeView/control setup are outside the
timed interval; candidate memo setup/use/drop are inside its dispatcher call.
The completed profile retained 60 triples per stratum and all 1,080 sides
passed the floor (minimum 223,746,544 ns). Ratios are candidate elapsed time
divided by baseline or interpreter elapsed time; below 1 is lower elapsed time.
Results apply only to these synthetic recurrences. At one iteration the
candidate/baseline medians are above 1; at 64 and 4,096 iterations they are
below 1 in both forms. Candidate/interpreter medians are above 1 for all `a`
strata and `b_1`, below 1 only for `b_64` and `b_4096`. No broad workload
speedup or default/policy change follows; the candidate remains opt-in and
S3-31 remains open. The untimed correctness preflight and timed process
artifacts share clean source revision and fingerprints
`dcd1bfe5db813a2647c100c4c64a008dca9bd21c`; the preflight ran from a temporary
detached worktree, while timing ran from the main working directory. See the [S3-31c report](../reports/STAGE_3_S3-31c_2026-11-01.md) and
[suite manifest](../reports/data/stage3/s3-31c-20261101/suite-manifest.json).

### S3-31d. Exact dependency snapshot comparison

Three local A/B release rounds used `cached-native-loop` with its six fixed
S3-36f profiles. The standard cached dispatcher now accepts an exact match
against the key's validated dependency snapshot without allocating or sorting.
The profile medians improved by 9.3–16.3% after normalization against the
interpreter control. The [measurement report](../reports/STAGE_3_S3-31d_2026-11-19.md)
records raw ranges, source provenance, reproduction commands and the archive.

### S3-31e. Prepared-key reuse after S3-31d

The S3-31c procedure above was repeated on clean revision `b142e96` after
the exact dependency snapshot comparison landed. The validator accepted
60 triples per profile. All retained samples at 64 and 4,096 iterations
favored prepared-key reuse against ordinary JIT and the interpreter.
At one iteration the prepared variant's median exceeded ordinary JIT in
both profiles. Prepared-key reuse remains opt-in. See the
[refresh report and evidence archive](../reports/STAGE_3_S3-31e_2026-11-19.md).

### S3-31f. Prepared-key ownership on one-pass dispatch

Two matched release builds used the S3-31c timing path with scoring limited
to `a_1` and `b_1`. Both builds ran the full six-profile correctness preflight.
The revised opt-in path improved both one-pass medians across rounds after
normalizing against the ordinary cached dispatcher. The
[report and evidence archive](../reports/STAGE_3_S3-31f_2026-11-19.md)
contain raw ranges, the benchmark patch, reproduction steps and build hashes.

### S3-35e. Cold retained-session first execution

Both signed builds use a fresh `Session` for every scored JIT call on the
same six countdown profiles as S3-36g. The contiguous timer spans session
creation and first execution. The phase split records initialization and
the first RUN with the two cold-cache probes. The driver checks empty
counters, exact publications, state and retired work on each call. Process
launch has its own S3-35d measurement. The archive contains the fixed-call
schedule, signed build provenance, raw times and the offline audit.
[Report and reproduction](../reports/STAGE_3_S3-35e_2026-11-19.md)

### S3-35f. Cold first RUN after the cache-index change

The same cold driver and six profiles compare `06bb39a` with `2b0f598`.
Four process rounds balance execution order and retain 32 paired cold
samples per build and profile. Each pair checks the published work,
architectural state and retirement. The archive contains the build
scripts, fixed schedule, raw data and offline audit.
[Report and reproduction](../reports/STAGE_3_S3-35f_2026-11-19.md)

### S3-35g / S3-36i. Cold and warm mixed register dispatch

One signed release build compares the interpreter with the S3-55 mixed
cache route on two straight-line streams and two loops with CLD/STD
steps. Cold includes admission and fresh cache/arena construction.
Warm times a retained FIFO with hits and zero publication. Four rounds
share fixed counts across the two modes and check guest state and
native/interpreter retirement for every call.
[Report and reproduction](../reports/STAGE_3_S3-35g_S3-36i_2026-11-19.md)

### S3-36j. Single NativeRegisterV1 cache search on a hit

Signed matched release builds compare the old dispatcher with the
post-touch index path on the four mixed FIFO eager profiles. The cold
and warm modes each use four matched rounds, eight pairs per profile
per process and a 30 ms timing floor. The archive preserves fixed
work and cache footprints, both raw and interpreter-normalized
comparisons, and separate LRU correctness smoke results.
[Report and reproduction](../reports/STAGE_3_S3-36j_2026-11-19.md)

### S3-35h / S3-36k. Matched checked-memory cache calls

The experiment times the same complete capacity-one cache call
on an empty cache and on a resident entry. Every cold call compiles
and publishes once. Warm samples record hits only. The interpreter
runs the same frozen S3-34a inputs. Each signed revision contributes
18 matched triples per sequence and verifies full state, RAM,
ordered callbacks and exact cache counters.
[Report and reproduction](../reports/STAGE_3_S3-35h_S3-36k_2026-11-19.md)

### S3-40m. Interpreter timing controls for the S3-34a corpus

Matched release builds run the same complete interpreter call,
two `step` calls and two decoder calls over the same 2,400 inputs.
The current build adds an empty-profile probe. Four rounds share
fixed counts, alternate revision order and rotate timing sides.
The artifact preserves profile construction, architectural parity
checks and the raw intervals.
[Report and reproduction](../reports/STAGE_3_S3-40m_2026-11-19.md)

### S3-40n. MOV decoder controls for S3-34a

The signed release driver times the ordinary decoder, two clones
that retain the original MOV arm, and the corresponding execution
controls. Every decoder trial compares the complete decoded
instructions on the two fixed byte streams. Execution trials check
state, RAM, ordered callbacks and retirement. The archive preserves
three processes with six rotations per sequence.
[Report and reproduction](../reports/STAGE_3_S3-40n_2026-11-19.md)

### S3-40o. Single-REX.W primary MOV

The signed release comparison tests four decoder builds for exact decoded
results and ordered fetch requests, including injected failures. A second
driver times the selected and original decoder in the same process.
It keeps per-side call counts fixed and alternates measurement order.
Four processes give a 0.211 median candidate/reference ratio on target
MOV and 1.009–1.016 on register, neighboring MOV and `0F` controls.
[Report and reproduction](../reports/STAGE_3_S3-40o_2026-11-19.md)

### S3-40p. Full interpreter calls with the updated MOV decoder

One signed build compares ordinary `execute::run` and the equivalent
path using the previous decoder on the same 2,400 frozen inputs.
Full-call median paired ratios are 0.663 and 0.666 for the two S3-34a
sequences. The audit retains all 128 intervals and checks their
schedule, call counts and corpus identity.
[Report and reproduction](../reports/STAGE_3_S3-40p_2026-11-19.md)

### S3-40q. Cold and warm checked-memory JIT after the MOV decoder update

Two signed builds run the same frozen corpus and fixed sweep counts
in four alternating process pairs. Each process measures all six
cold/warm/interpreter orders per sequence. The current warm ratios
are 0.901 and 0.908 versus the current interpreter, and the cold
ratios are 21.738 and 21.772. Cross-revision interpreter ratios
use medians from separate processes within each round.
[Report and reproduction](../reports/STAGE_3_S3-40q_2026-11-19.md)

### S3-40r. Full interpreter calls with statically empty execution profiles

The signed release diagnostic couples ordinary `execute::run` and a clone
with statically empty execution profiles in one binary. Both paths
use the post-S3-40o decoder. Full-call median paired ratios on the two
S3-34a streams are 0.629 and 0.628 across four processes.
[Report and reproduction](../reports/STAGE_3_S3-40r_2026-11-19.md)

### S3-40s. Empty-profile configuration prototypes

Separate signed diagnostics pair each prototype with the ordinary
call route. The derived-default ratios are 1.063 and 1.060.
The associated-constant ratios are 0.700 and 0.699.
Each of the two archives preserves 128 intervals and the measured
step prologues.
[Report and reproduction](../reports/STAGE_3_S3-40s_2026-11-19.md)

### S3-40t. Empty-profile route and machine-code size

Two standalone signed builds run the checked-memory, register,
neighboring and configured XORPD controls. Four alternating process
pairs share sweeps for each group. The archive retains digests of the
complete outcomes and ordered effects, raw timings and section sizes
for the benchmark and signed VMHost. The configured XORPD time range
crosses parity.
[Report and reproduction](../reports/STAGE_3_S3-40t_2026-11-19.md)

### S3-40u. Cold and warm checked-memory JIT after empty-profile specialization

The S3-40q driver replays the same corpus with S3-40t applied.
All 288 intervals and four paired process rounds are preserved.
Current warm native/interpreter ratios are 1.125 and 1.128.
Cold ratios are 28.160 and 28.019. Forty-seven current triples
have no modeled crossover.
[Report and reproduction](../reports/STAGE_3_S3-40u_2026-11-19.md)

### S3-40v. Exact resident key in checked-memory warm dispatch

Two signed builds run the S3-40u driver with shared sweep counts and
six alternating process rounds. Every measuring process verifies
`nice -5`, its non-root UID, and QoS before timing. The audit checks
432 individual intervals, cache accounting and interpreter controls.
The evidence includes the load trace, all scored samples and an
offline audit.
[Report and reproduction](../reports/STAGE_3_S3-40v_2026-11-19.md)

### S3-40w. Interpreter RUN, STEP and decode controls on S3-34a

Two signed builds compare the same 2,400 inputs at three public call
boundaries. Six alternating rounds use shared sweep counts and cover
all six control orders. The audit checks all 432 scored intervals and
the startup UID, `nice -5` and QoS in every process. The archive
retains raw rows, host load and offline replay.
[Report and reproduction](../reports/STAGE_3_S3-40w_2026-11-19.md)

### S3-40x. Statically empty profiles in ordinary STEP

The S3-40w driver compares two signed builds from the same revision
with the ordinary STEP change applied to the candidate. Each build
passes the same release correctness gates. Six alternating rounds
use shared sweep counts and verify `nice -5`, UID and QoS. The
archive retains all 432 scored intervals and the host-load trace.
[Report and reproduction](../reports/STAGE_3_S3-40x_2026-11-19.md)

### S3-40y. Checked-memory JIT on M1 Pro

Build `d9ecaa2` and `5275d67` on one host with the archived S3-40v
driver and pinned inputs. The runner pilots a common sweep count for
each sequence, then alternates six matched process rounds. Each round
checks cold/warm cache counters and pairs JIT timings with the
interpreter on the same work. The M1 Pro audit covers 432 intervals.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40y_2026-11-19.md)

### S3-40z. Public RUN budgets on M1 Pro

The same S3-34a cases time RUN at budgets 0, 1 and 2 on `d24865d` and
`5275d67`. The driver validates each exact instruction prefix. Pilots
set equal work for both builds and six matched rounds rotate budget
order. The audit compares revisions within each budget and sequence.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40z_2026-11-19.md)

### S3-40aa. RUN fetch and decode boundary on M1 Pro

On the same two S3-34a sequences and budget 2, the diagnostic runner
compares public RUN with two variants that share an indirect callback
at the existing decode boundary. One callback calls the original
decoder and one returns a predecoded instruction. The untimed receipt
checks six exact FETCH callbacks or zero as appropriate, plus state,
data and retirement parity. Compare whole-call timings. The callback and
predecoded lookup are part of the measured paths.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40aa_2026-11-19.md)

### S3-40ab. RUN loop and common STEP boundary on M1 Pro

This three-arm diagnostic uses the S3-40aa predecoded control, a RUN
with a shared out-of-line tracked STEP and two direct calls to that same
STEP. The runner checks the common call destination in disassembly,
validates two retirements and equivalent state and accesses, and repeats
the comparison in six matched rounds. Timings cover complete arms.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40ab_2026-11-19.md)

### S3-40ac. STEP entry checks on M1 Pro

Compare the original S3-40ab pair with a shared STEP that runs its entry
checks in one arm and bypasses the selected checks in another. Require
parity after each instruction, including access contexts, and verify
the shared decoder call in both compiled current paths. The historical
selector arms provide an A/A control. The measurement covers full pairs.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40ac_2026-11-19.md)

### S3-40ad. Final MOV dispatch on M1 Pro

Compare the S3-40ac pair with two modes of one STEP path. A runtime
selector adds a narrow direct call to the existing MOV transfer helper
after admission. Require parity on both prefixes and verify the common
STEP and transfer destinations in the signed binaries. Timings cover
the full paths, including the selector and eligibility predicate.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40ad_2026-11-19.md)

### S3-40ae. Unit-variant predicates in interpreter RUN on M1 Pro

Use the unchanged S3-40z driver and fixed sweep counts to compare
stock `5275d67` and the same source with six unit-variant predicates
changed. Verify the six removed calls in the signed binaries and check
the full MOV prefixes at budgets 0, 1 and 2. Six matched rounds
at nice −5 record whole RUN calls for both sequences.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40ae_2026-11-19.md)

### S3-40af. Adjacent x87 comparisons in interpreter RUN on M1 Pro

Compare the same public RUN driver and S3-40z fixed counts with
stock `8c159c8` and the grouped x87 check. Confirm removal of the
three selected calls in the linked STEP. Timings cover whole RUN
calls at budgets 0, 1 and 2 on the same 2,400 inputs.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40af_2026-11-19.md)

### S3-40ag. Historical residual in public interpreter RUN

Use the unchanged S3-40z driver and fixed counts to compare
`d24865d` and `5bc5ec6` on the same input sequences at budgets 0,
1 and 2. Check the complete prefix state and ordered accesses
for each build before recording six paired rounds at nice −5.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40ag_2026-11-19.md)

### S3-40ah. System instruction variant checks in interpreter RUN

Use short stack samples of the exact signed S3-40ag images to locate
the RDTSC, CPUID, SYSCALL and SYSRET comparisons. Verify that the
four calls disappear in the signed candidate, then time the unchanged
S3-40z RUN workload at budgets 0, 1 and 2 on M1 Pro at nice −5.
Keep attribution samples and paired RUN timings in separate archives.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40ah_2026-11-19.md)

### S3-40ai. Historical interpreter RUN residual after S3-40ah

Compare `d24865d` and `de1f446` with the S3-40ag driver, counts,
correctness checks and six paired rounds. The archive includes full
RUN intervals at budgets 0, 1 and 2 and the verifier for signed-build
provenance, sample validity and exact replay.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40ai_2026-11-19.md)

### S3-40aj. HLT and interrupt guards in interpreter RUN

Attribute the signed S3-40ai call sites from isolated stack samples.
Verify the four outer calls in the stock STEP and their removal in the
candidate. Run the seven focused guard cases and the full S3-34a MOV
checks before the unchanged S3-40z timing schedule.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40aj_2026-11-19.md)

### S3-40ak. Historical interpreter RUN residual after S3-40aj

Repeat S3-40ai at `d48eef9` against `d24865d`. Use the same driver,
correctness cases, fixed call counts and six paired rounds. Keep the
accepted timing archive and the rejected preflight as separate evidence.
[Report, commands and raw evidence](../reports/STAGE_3_S3-40ak_2026-11-19.md)

### S3-32a. First native return on M1 Pro

Use the signed release probe for the exact aliased ADD. Time from the
uncompiled fixture through compilation, executable publication and first
native return. Include candidate-only admission. Run the compile and warm
controls from the same binary after confirming architectural parity.
The archived scripts pin the fixture and source and verify effective
nice −5, matching UID, pair ordering, interval floors and raw hashes.
[Report, commands and raw evidence](../reports/STAGE_3_S3-32a_2026-11-01.md#first-native-return-on-m1-pro-2026-11-19)

### S3-32b. Untimed census of admitted IR opportunities

Replay the frozen S3-29l corpus and the five S3-14 FIFO16 fixtures through
the native admission, publication and execution paths. Match emitted
bytes and PC maps before inspecting IR. Keep compilation counts,
current replay visits and archived FIFO16 repeat weights explicit.
[Census recipe and evidence](../reports/STAGE_3_S3-32b_2026-11-20.md)

### S3-36g. Warm retained Session on one- and two-RIP loops

The signed release comparison times complete `Session::run` and interpreter
calls on the same S0-09 countdown loops. It checks full state and retirement
outside timing and verifies hit-only cache counters across each warm sample.
The archive includes the fixed counts, matched builds, alternating order,
individual timings and offline audit. [Report and reproduction](../reports/STAGE_3_S3-36g_2026-11-19.md)

### S3-36h. Warm hit with the post-touch cache index

Two matched signed builds use the S3-36g driver with the same six warm
profiles. The candidate reuses the post-touch cache index and records a
continuation index only for same-RIP returns. All six profiles use fixed
counts and alternating call order. [Report and raw audit](../reports/STAGE_3_S3-36h_2026-11-19.md)

### S3-31g. Cached dispatch across RIP transitions

Two signed release comparisons against the same baseline use the six
S3-35f and S3-36h countdown inputs and a three-RIP control. The warm timer
covers RUN with resident entries. The cold timer includes a fresh
session, empty-cache probes and first RUN. Each comparison uses four
matched rounds per mode, eight JIT/interpreter pairs per profile per
process and calibrated fixed counts. The selected change trades a
small slowdown in long one-RIP controls for a repeatable reduction in
dispatch time on the two-RIP profiles.
[Report and raw audits](../reports/STAGE_3_S3-31g_2026-11-19.md)

### S3-31h. One-RIP cost on the current S0-09 dispatcher

Fresh signed cold and warm runs share the same fixture inputs,
retirement counts, and checked per-process `nice -5`. A separate
warm driver compares the three paths inside one resident session.
The evidence retains all samples and the CPU load trace. The
production choice follows the complete-call measurements on the
one-, two-, and three-RIP fixtures.
[Report and reproduction](../reports/STAGE_3_S3-31h_2026-11-19.md)

### S3-31i. Warm S0-09 register loops on M1 Pro

Compare the current dispatcher with the exact pre-memo body using
one source pin and the S3-31h driver. Use the same signed current
file for the A/A control. Six rounds cover all arm orders and
preserve eight JIT/interpreter pairs per process and profile.
The primary result uses full warm JIT times. The recorded controls
include CPU idle samples, effective nice −5 and the 30 ms interval floor.
[Report and reproduction](../reports/STAGE_3_S3-31i_2026-11-19.md)

### S3-31j. Same-RIP continuation memo on M1 Pro

Use one pinned revision and the same fixed work counts as S3-31i.
Check the linked same-RIP branch and compare stock, the candidate
without the memo payload store, and a repeated launch of the same
stock file. Require the 30 ms floor and exact child priority.
[Report and reproduction](../reports/STAGE_3_S3-31j_2026-11-19.md)

### S3-31k. Warm resolved-hit arguments on M1 Pro

Bind the linked hit caller and FIFO branch to each signed executable.
Compare the candidate with stock and a repeat of the same stock file
across all seven S3-31i profiles. Use the same fixed counts, exact
ordinary-user priority and 30 ms floor. Assess raw warm JIT times
against the same-file control before interpreting normalized ratios.
[Report and reproduction](../reports/STAGE_3_S3-31k_2026-11-19.md)

### S3-31l. Direct warm and first-dispatch comparison with pre-memo

Hold both builds at `a4dbc7d` and restore the pre-memo function in
the original arm. Keep the seven warm profiles, fixed counts and
same-file A/A. Link the exact S3-31h cold driver against the same
two release libraries and run the dedicated shared calibration and
first-dispatch series. Keep both raw archives and replay commands.
[Report and reproduction](../reports/STAGE_3_S3-31l_2026-11-19.md)

### S3-31m. Current-memo attribution on M1 Pro

Use the source patch pinned in the S3-31m archive with
`warm-dispatch-phases --profile current-memo-attribution --process-run N --output FILE`,
where `N` is 1, 2 or 3. The four register fixtures use warmed FIFO16.
Each process measures
20 ordinary/observed pairs per fixture with a shared sweep count.
Warm work and cache deltas must match on both sides. Report phase
shares from the same observed side and ordinary call time separately.
The archive README replays the automatic selection and the user's
explicit 79.0% idle exception without altering either receipt.
[Report and replay commands](../reports/STAGE_3_S3-31m_2026-11-20.md)

### S3-37a: bounded production FIFO16 corpus churn observation

`od-bench cache-churn` is an opt-in Apple Silicon macOS release command. It
requires the original S3-17 case-list and trace by default. Each run admits
all 1,010 cases and completes 128 corpus sweeps on one retained production
FIFO16 runtime, cache, and arena. Each sweep records timed dispatch-call
duration, input calls, native block executions, retirements, counter deltas,
resident high-water, arena reservation, and a derived unoccupied-slot value
(capacity minus resident-entry high-water). The report also records cumulative hit, miss,
compile, publication, and eviction totals from the production FIFO counter
deltas before and after each sweep. The existing 30-minute process
limit applies; runs fail unless the full work count and bounded FIFO
eviction/recompile invariants are observed.

The timing excludes fixture admission, per-case state cloning/reset and
correctness validation, runtime initialization/teardown, and process launch.
S3-37a's recorded runs did not measure process RSS or
teardown/independent-instance lifecycle. This
fixed corpus repetition is bounded capacity-churn evidence only; it is not a
long leak-free stress result and does not cover SMC invalidation or broader
workloads. Three release runs each completed all 128 sweeps with identical
totals: 168,960 misses/compiles/publications, 168,944 evictions, and 256 hits.
Resident high-water was 16 entries, 21,640 code bytes, and 50,124 logical
metadata bytes. This is bounded capacity-churn evidence, not a long leak-free
stress result. See the
[S3-37a report](../reports/STAGE_3_S3-37a_2026-10-30.md).

Use `--relocated-s3-17-paths` to run the same workload with recovered
fixtures. The historical trace hash, 1,322 visits, and 1,010 ordered fixture
identities and raw hashes remain binding. Schema 2 records the supplied list's
SHA-256 in `case_list_sha256` and includes `historical_case_list_sha256` and
`case_list_mode` when the option is used.
[S3-17 recovery bundle and hashes](../reports/STAGE_3_S3-17-lookup-measurements-2026-10-26.md#exact-input-recovery-2026-11-19)

From the repository root, use the signed release binary as `OD_BENCH` and
the launcher setup documented for the recovered S3-17 comparison. Verify
the benchmark process's ordinary UID and effective nice −5. Repeat for
process runs 2 and 3 with fresh output paths.
[Signing and priority setup](#s3-56-cold-comparison-on-the-recovered-s3-17-corpus)

```sh
input_dir=work/tmp/s3-17-exact-recovery/verified
benchmark_uid=$(/usr/bin/id -u)
/usr/bin/sudo -n /usr/bin/nice -n -5 /usr/bin/sudo -n -u "#$benchmark_uid" -- \
  "$OD_BENCH" cache-churn --relocated-s3-17-paths \
  --case-list "$input_dir/relocated-cases.txt" \
  --trace "$input_dir/dispatch-trace.json" \
  --process-run 1 --output work/tmp/s3-37-cache-churn-1.json
```

### S3-37b: process-wide RSS snapshots

The `cache-churn` report schema 2 records process RSS before FIFO runtime
creation (after corpus preparation), after the fixed sweeps and before runtime
drop, and after an explicit drop of the runtime/cache/arena. On macOS the
current process is sampled with `/bin/ps -o rss= -p <pid>`; the reported value
is the parsed KiB count converted to bytes. Sampling runs outside the timed
dispatch intervals. On other targets, or when sampling fails, RSS is `null`
and the report includes a reason. Each value is process-wide: fixtures, the
runner, and all other live allocations contribute, so these samples do not
attribute bytes to the cache or establish leak-free lifecycle behavior. Three
release processes completed the same 128 sweeps with all snapshots available:
pre-runtime RSS was 5,024–5,056 KiB, pre-drop was 5,808–6,000 KiB, and
post-drop was 5,744–5,936 KiB. Each post-drop sample was 64 KiB below its
pre-drop sample and remained 688–912 KiB above that process's pre-runtime
baseline. This is process-wide RSS observation only; it does not prove memory
was released or retained by the cache itself. See the
[S3-37b report](../reports/STAGE_3_S3-37b_2026-10-30.md).

For a new host's resource comparison, retain the three raw reports and verify
that each contains a value for all three RSS snapshots. Preserve the recorded
method and the per-sweep FIFO counters with the RSS observations.

### S3-37c: deterministic FIFO16 invalidation and runtime lifecycle

`od-bench cache-lifecycle` is an opt-in native Apple Silicon release command
over 17 one-entry fixtures from the frozen S3-17 corpus. It fills the existing
production FIFO16 cache, issues a controlled stop-RIP at the target's current
guest boundary and requires `StopAddress` (the stop-RIP exit, distinct from
async `StopRequested`), repeats the newest key, inserts one additional key to
observe FIFO replacement, invalidates the selected target backing between synchronous calls,
dispatches changed admitted code under the advanced backing version, repeats it
for a hit, advances the supported execution-context generation, explicitly
clears, drops the runtime, and creates a fresh runtime with a later context
generation.

Each dispatch validates full CPU state (with the fixture's undefined-RFLAGS
mask), exit, block count, retirement count, and remaining budget against the
interpreter oracle. The report records current resident entries/code/metadata
from the cache's current counters, allocator `available_slots()` snapshots,
and high-water counters as separate fields. It includes fixture and corpus
hashes, identities and versions, exact action order, cache counters, state and
diagnostic elapsed times for invalidation/recompile/clear/drop. Those timings
are not performance claims.

Invalidation is explicitly between calls and uses the supported cache API. It
does not demonstrate production self-modifying-code ownership, guest faults,
automatic clearing at STOP, concurrent arenas, or leak-free behavior. The STOP
step checks that no lookup, dispatch, or cache clear occurred; explicit clear
is a separate step. Three clean release runs and their raw evidence are
recorded in the [S3-37c report](../reports/STAGE_3_S3-37c_2026-10-31.md).

### S3-37d: sustained deterministic mixed FIFO16 lifecycle stress

`od-bench cache-lifecycle-stress-calibrate` chooses a fixed epoch count from
the same sequence used by the scored command. Profile v5 runs 512 warm-up
epochs followed by eight 65,536-epoch measurement batches on one retained
runtime/cache/arena. It measures each batch's epoch-body time separately and
uses the fastest observed batch rate when sizing for the minimum 11-minute
target. Warm-up time is not treated as scored loop time. It records the same
128 bounded RSS/report/atomic-write checkpoints across calibration; with 524,800
epochs these are spaced about every 4,100 epochs, instead of every four epochs
in v4. Checkpoint/report-write and fixed process costs are measured separately
from batch body time. Calibration caps scored runs at 50 million epochs,
rejects a cap that cannot reach the target, and reserves one minute below the
30-minute process deadline. The exact recommended epoch count and process run
1..=3 are required. Calibration binds the frozen corpus, source fingerprint,
build/host metadata, warm-up/batch/checkpoint schedule, timing arithmetic, and
payload integrity digest. Both calibration and scored runs require the frozen
S3-17 case list and trace.

Each epoch retains one FIFO16 runtime/cache/arena and performs a hit on the
active entry, a unique pressure-key miss with exactly one FIFO eviction, a
direct between-call invalidation of the active backing with exactly one entry
removed, a compile/publication of alternate admitted bytes under the advanced
backing version, then a repeat hit. Original and alternate bytes have distinct
interpreter results and alternate by epoch. Every dispatched case is checked
against its interpreter oracle for full GPR state, RIP, masked flags, exit,
retirement and remaining budget. Every 128 epochs, the command clears and
requires zero current resident entries/code/metadata plus all 16 arena slots,
then refills. Every 512 epochs, it clears, drops the sole runtime and arena,
reopens one runtime, executes after reopen with a bumped execution context, and
refills. It never holds more than one MAP_JIT arena at once.

Reports keep current occupancy separate from high-water accounting and include
cumulative cache/dispatch counters, separate elapsed totals for pressure miss,
version recompile dispatch, hit dispatch, invalidation, clear, teardown and
reopen. Progress is written atomically as a bounded array of at most 128
checkpoints; each checkpoint includes a process-wide RSS snapshot at the same
end-of-epoch lifecycle point. Completed reports include actual elapsed time
and whether the minimum duration was met. A run below 660 seconds is persisted
with `status: under-target` and exits with an error; it cannot count as
sustained-duration evidence. Aggregate counters reconcile against exact
schedule totals, and counter regression is an error. RSS is auxiliary and is
not evidence of a leak-free result. Retain calibration, scored artifacts and
raw JSON. Run three scored release processes sequentially during a Stage2-quiet
window; an overlap with Stage 2 makes that attempt inconclusive.

This profile exercises supported cache APIs only. It does not demonstrate
production owner notification, guest-write SMC, active-code modification,
fault cleanup, concurrent arenas, SMP, or leak-free behavior. Mini checks
remain deferred to the end of Stage 3. Three sequential v5 scored processes
completed with exact totals and each met the 660-second target: run1
45,436,794 epochs / 671.161073750 seconds; run2 46,049,027 epochs /
679.267265042 seconds; run3 46,049,027 epochs / 688.093795250 seconds. Source,
calibration and each scored artifact passed independent review. The v4 run1
completed 29,682,315 epochs with exact counters in 439.482 seconds, below
target; it remains a separate lifecycle/counter diagnostic and is not combined
with v5. Raw JSON and limitations are recorded in the
[S3-37d report](../reports/STAGE_3_S3-37d_2026-10-31.md) and its
[raw data](../reports/data/stage3/s3-37d/). Full S3-37 remains open.

Recorded trace дополняется ограниченными synthetic-сценариями:
1/8/64/512/4096 keys и observed unique count, hot loops на 1/8 keys, reverse
unique sequence, alternating hit/miss, stale mapping/backing/execute
permission, aliases с общим backing и 1/2/4 dependency spans. Synthetic-
сценарии помечаются в отчёте и не выдаются за workload trace. Размер
логической памяти является нижней оценкой; отчёт исключает метаданные
аллокатора и RSS процесса, которые prototype не измеряет.

Ограничения: не более 1 010 inputs; 4 KiB code и 64 KiB fixture JSON на input;
4,096 visits per input; 65,536 visits total; 4,096 keys; 128 MiB logical
payload; 24 scenarios; 10 minutes trace capture; 30 minutes measure run. Limit
нарушение завершает операцию ошибкой. Тесты покрывают malformed trace,
admission сценариев, parity вариантов и stale hit. Для lookup-structure
prototype default не выбран и ускорение не заявляется. Recorded corpus runs
для dispatch/cache, cold first execution, warm resident execution и FIFO16
churn описаны отдельно в отчётах S3-18d1, S3-35a, S3-36a и S3-37a.

### S3-37g. Backing invalidation and first redispatch

The signed FIFO16 driver measures separate intervals for ready dispatch,
a current-version notification, deletion of the oldest two entries
sharing a backing, and first redispatch at both addresses after a version
advance. It checks full CPU state against the interpreter and records
the exact code, metadata and slot counts at 2 and 16 resident entries.
The archive contains source, calibration, scored samples and an offline
audit. [Report and reproduction](../reports/STAGE_3_S3-37g_2026-11-19.md)

### S3-37h. Native write to the active V3 tail

The signed release driver uses the existing tracked owner in a
test-only source snapshot. It measures active compilation and
publication, the actual store with its invalidation callback, and
first and warm dispatch of the updated tail at both addresses.
Each epoch verifies the retired prefix and store, rejection of the
stale V3 handle, native tail parity with the interpreter and slot
reuse at bounded capacity.
[Report and reproduction](../reports/STAGE_3_S3-37h_2026-11-19.md)

### S3-37i. Sustained S0-09 Session pressure and process memory

The signed release driver runs two concurrent processes, each with
one live retained Session, 20 immutable guest blocks and FIFO16.
Each process executes 64 checkpoints over at least 660 seconds.
Sweeps verify interpreter-equivalent state and exact publication,
hit and eviction counts. Checkpoints verify STOP, entry refusal,
clear, a fresh lease, refill and destruction. The Mach self-task
RSS snapshots are per process. Logical code and metadata occupancy
come from the Session counters. The archive reproduces both the
build and the offline audit.
[Report and reproduction](../reports/STAGE_3_S3-37i_2026-11-19.md)

## S4-13a: uncached page walk versus experimental one-entry probe cache

`od-bench page-walk-compare` compares the existing pure `probe_long64_4k`
baseline against the opt-in `od-machine` feature
`experimental-translation-probe-cache`. It does not measure tracked A/D writes,
operand accesses, guest invalidation, CPU/JIT integration, or Linux-derived
traces. The one-entry candidate borrows one immutable `PhysicalMemory`; it
caches only successful 4 KiB translations and reports `Hit` separately from a
fresh `Walk`. A miss calls the pure probe. This experiment does not select a
production TLB or invalidation policy.

The synthetic fixture is fixed at 32 MiB RAM, physical width 36, CR0
`0x80010011`, CR3 `0x1000`, CR4 `0x20`, EFER `0xd00`, Long64 canonical48,
four-level paging, 4 KiB pages, and explicit Ring3 reads. A versioned SHA-256
covers the complete RAM image and ordered request profile. Profiles contain
1, 2, 16, 256, or 4,096 pages and offsets 0, 8, 64, and 4,088. The 2-page
profile alternates pages for each offset; the other profiles visit all four
offsets before moving to the next page. Before timing, every request must match
its literal expected physical address and the cache result must equal the
baseline. RAM hashes before and after preflight/timing must match. Expected
address/parity comparisons run only in preflight; timed paths share the same
request loop, per-request checksum barrier, and per-episode checksum barrier.

Each profile has two modes: clear the one-entry cache at the start of each
episode, and prewarm one complete episode before retaining the cache across
timed episodes. Calibration doubles a common episode count until both variants
exceed 200 ms. Each mode then records 20 paired samples with alternating
baseline/candidate order; if any sample falls below 200 ms, the whole series is
discarded and retained in the JSON, the batch count is increased, and the full
series restarts. Three release processes run sequentially on the same host.
Reports retain raw pairs, calibration attempts, discarded short series, hit and
walk counts, ns/request, requests/second, candidate/baseline ratios and their
median/min/max/IQR, fixture/request/cache storage sizes, hashes, and host/build
metadata. No process RSS or cold-host-cache claim is made.

Run from the repository root, writing a separate artifact for each process:

```sh
cargo run --release -p od-bench --offline -- page-walk-compare \
  --process-run 1 --output work/tmp/stage4/s4-13a/run-1.json
cargo run --release -p od-bench --offline -- page-walk-compare \
  --process-run 2 --output work/tmp/stage4/s4-13a/run-2.json
cargo run --release -p od-bench --offline -- page-walk-compare \
  --process-run 3 --output work/tmp/stage4/s4-13a/run-3.json
```

These synthetic probes establish only the cost of this diagnostic pure-walk
API on the measured host and Rust release build. They do not establish a
representative guest workload or determine whether a production TLB is useful.

## PERF-01: Linux boot golden run and speed measurement (CPU core performance line)

Tool: `tools/bench/linux_boot_perf.py` (plan: [CPU_CORE_PERF.md](../plans/CPU_CORE_PERF.md), report: [CPU_CORE_PERF_REPORT.md](../reports/CPU_CORE_PERF_REPORT.md)). Everything it writes goes to `work/cpu-core-perf/`, which `.gitignore` keeps out of Git (`/work/**`). It reuses `firmware_boot_bench.py` (SHA-256, host description) and `tests/system/firmware_linux_uefi_efivars_acpi.py` (`write_nvram_seed`, the NVRAM seed), and runs `build_s7_31n_initramfs.py`, `build_firmware.py` and `make_test_disk.py` as the plan lists them.

### Inputs

| Input | Source |
|---|---|
| runner | `cargo build --release -p od-runner --offline` (release profile as in `Cargo.toml`; the build parameters are part of every result) |
| kernel | `work/stage4/linux-7.0.0-38.38/vmlinuz-7.0.0-38-generic` (`build --stage4-dir` names another checkout's directory) |
| initramfs | `tools/build/build_s7_31n_initramfs.py` (S7-31n `/init`) |
| ROM | `tools/build/build_firmware.py` |
| ESP | `tools/build/make_test_disk.py --esp-fat32 --bootx64 <kernel> --boot-file INITRD.IMG=<initramfs>` |
| NVRAM seed | `Boot0001` (kernel command line), `BootOrder`, `ODBootCount` |

`build` makes all of them once and writes the SHA-256 of every input and the runner to `work/cpu-core-perf/inputs.json`; `build --runner-only` rebuilds only the runner. Records and measurements are comparable only when the input hashes (not the runner hash) are equal.

### Commands

```sh
python3 tools/bench/linux_boot_perf.py build
python3 tools/bench/linux_boot_perf.py record --budget 100000000 --label before
python3 tools/bench/linux_boot_perf.py record --budget 100000000 --label after
python3 tools/bench/linux_boot_perf.py compare work/cpu-core-perf/before-100000000.json work/cpu-core-perf/after-100000000.json
sudo nice -n -5 sudo -u "$USER" python3 tools/bench/linux_boot_perf.py measure --budget 3200000000 --runs 3 --label before
python3 tools/bench/linux_boot_perf.py record --budget 100000000 --label control --no-turbo   # control: the general interpreter step only
```

The runner runs in its default mode: the turbo engine of the unified loop ([ADR-0022](../decisions/ADR-0022-turbo-jit.md)) where the host has one. `record`, `measure` and `profile` take `--no-turbo`, which passes `--no-turbo` to the runner (the general interpreter step only: the reference and control mode, much slower; not for speed claims about the product) and writes `"turbo": true/false` into the metadata of the record. The flags of the removed block engine (`--fast-path`, `--data-cache-prototype` and the others) no longer exist; records made with them (before 2026-11-25) keep their fields as history. Golden records of the turbo mode and of `--no-turbo` are compared with `compare` like any other pair: the whole runner JSON, the hashes and the exit code must be equal.

`record` runs `od-runner boot-firmware --cpu-loop unified` with `--com1-out`, `--nvram-in`, `--nvram-out` and `--stop-snapshot` at the same paths for every label (the runner prints them in its JSON), then copies the files to `<label>-<budget>.com1`, `.nvram` and `.stop-snapshot`. The record keeps the whole runner stdout, the SHA-256 of COM1, of the NVRAM snapshot and of the stop snapshot, the input hashes, the commit and the wall time. A budget stop gives runner exit code 5; that is the normal end of a budget run, and the exit code is compared too.

`compare` checks every field of the runner JSON, the three hashes and the exit code. Equal: `GOLDEN: MATCH`, exit 0. Different: `GOLDEN: MISMATCH`, the differing fields, exit 1. Different input hashes: `INPUTS DIFFER`, exit 2. No field is excluded because it is noisy; an unstable field between two runs of the same code is a finding and stops the work.

### Budgets

- **G100**: 100 million instructions, about 1 minute on the original code; only the firmware self-tests. A quick check during work.
- **G3200**: 3.2 billion instructions, about 27 minutes; reaches ExitBootServices (about 1.24 billion); the kernel and the `/init` line are expected from the boot-timing report of 2026-11-22 and are not yet confirmed on these inputs (the PERF-01 G3200 run will confirm). The acceptance check. Run it in the background with the output in a file.

### Speed measurement (K4)

`measure --budget N --runs R --label L` runs the runner R times in sequence under `/usr/bin/time -l` and records, per run, wall time, guest instructions, host `instructions retired`, `cycles elapsed` and peak RSS; it prints median, minimum and maximum of million guest instructions per second and of host instructions per guest instruction. It checks `os.getpriority`: unless it is -5 the result is marked `"preliminary": true` with a warning. Priority -5 is set only by the command above (`sudo nice -n -5 sudo -u "$USER"`); the runs must also be sequential. `nice -n` is relative to the niceness of the calling shell: from a shell that already runs at +5 (as in the session of report 7.40) the command is `sudo nice -n -10 sudo -u "$USER" …`; the final value the tool checks must be -5.

Workloads: **F100** `--budget 100000000 --runs 5` (firmware, quick screening, recorded, never decides); **K3200** `--budget 3200000000 --runs 3` (firmware, kernel, `/init`; run in the background).

Rule for counting a gain: only on K3200, same machine, same inputs, release build, priority -5, sequential runs. A gain counts when the [min, max] intervals of "before" and "after" do not overlap and the median is better by at least 2 %. Overlapping intervals mean "gain not confirmed". A "before" measurement can be reused only when the commit of the base, the input hashes and the build parameters are the same. Write the commit, the build parameters, the input hashes, the number of runs and the spread together with every number.

### Rules

- Never run two runner processes at once, neither measurements nor records: they share the output paths in `work/cpu-core-perf/run/` and compete for the CPU.
- Close other heavy applications before K4; a loaded host moves wall time by several times (see the report).
- Images and the kernel stay out of Git.

### PGO (E14, optional delivery build step)

Profile-guided optimisation of the runner is an optional step of a delivery build, measured in report 7.39 of [CPU_CORE_PERF_REPORT.md](../reports/CPU_CORE_PERF_REPORT.md) on the block engine removed by [ADR-0022](../decisions/ADR-0022-turbo-jit.md) (decision 7.25 confirmed) and in report 7.40 on the turbo engine: K3200 +4.85 % (908.80 → 952.89 million guest instructions per second, intervals disjoint; 18.03 → 17.32 host instructions per guest instruction). The shares of the workload coverage below were estimated at the time of 7.39. The developer build (`cargo build --release`, `build --runner-only`) and `Cargo.toml` do not change; profiles and the instrumented build stay in `work/cpu-core-perf/pgo/` and never go to Git. Training workload: G100 in the default mode (the turbo engine, `boot-firmware --cpu-loop unified` without `--no-turbo`). Every run of this loop starts with the same firmware; a boot with other inputs would likely share with K3200 the firmware up to ExitBootServices (about 39 %; not checked), so G100 is the training with the least overlap with K3200. It covers all of F100 (an F100 gain is "with training and measurement overlapping") and about 3.1 % of K3200; the rest of K3200 (about 97 %: the remaining firmware and the kernel phase) is not trained.

```sh
rustup component add llvm-tools-preview    # once: llvm-profdata of the toolchain's LLVM
RUSTFLAGS="-Cprofile-generate=$PWD/work/cpu-core-perf/pgo/raw" CARGO_TARGET_DIR=work/cpu-core-perf/pgo/target-gen \
  cargo build --release -p od-runner --offline
mkdir -p work/cpu-core-perf/pgo/raw-build-scripts work/cpu-core-perf/pgo/train
mv work/cpu-core-perf/pgo/raw/*.profraw work/cpu-core-perf/pgo/raw-build-scripts/   # profiles of the instrumented build scripts
work/cpu-core-perf/pgo/target-gen/release/od-runner boot-firmware --image <rom> --nvme-image <esp> --budget 100000000 \
  --com1-out work/cpu-core-perf/pgo/train/com1.bin --nvram-in <seed> --nvram-out work/cpu-core-perf/pgo/train/nvram.out \
  --cpu-loop unified        # <rom>, <esp>, <seed>: "paths" of inputs.json; exit 5 is the budget stop
$(rustc --print sysroot)/lib/rustlib/aarch64-apple-darwin/bin/llvm-profdata merge \
  -o work/cpu-core-perf/pgo/merged.profdata work/cpu-core-perf/pgo/raw
RUSTFLAGS="-Cprofile-use=$PWD/work/cpu-core-perf/pgo/merged.profdata" python3 tools/bench/linux_boot_perf.py build --runner-only
# ... record / measure as usual ...
python3 tools/bench/linux_boot_perf.py build --runner-only   # back to the ordinary build before any other measurement
```

- The training run calls the instrumented runner directly: `record` and `measure` refuse a runner whose SHA-256 differs from `inputs.json`. Check `pgrep -fl 'od-runner|linux_boot_perf'` first (the direct call bypasses `.run.lock`) and write its outputs outside `work/cpu-core-perf/run/`.
- The profile paths in `RUSTFLAGS` must be absolute and unquoted inside the variable: a quoted path is taken as relative, and the runner and the build scripts write profiles into directories named `'` under the repository root and `tools/runner/`.
- `build_profile` in `inputs.json` and in every record does not show `RUSTFLAGS`: a PGO and an ordinary build differ only by `runner_sha256`. Write which hash is which.
- A pair "without PGO" / "with PGO" is the pair rule of section 3.3 of [CPU_CORE_PERF_BLOCKS.md](../plans/CPU_CORE_PERF_BLOCKS.md): one commit, only builds between the sides, order build without → F100 → build with → F100 → build without → K3200 → build with → K3200; then `compare` G100 (and G3200) of the PGO build against the ordinary one.
- Cargo keeps artifacts of other `RUSTFLAGS` apart: after going back, delete the PGO binary left in `target/release/deps/od_runner-*` (the one whose SHA-256 is the PGO hash). Retrain after every code change; the numbers of the line's tasks are taken on the ordinary build.

## S10-12: декодирование физических адресов display BAR

Это микрозамер lookup для hot path проверки гостевых GPA при динамической перекладке BAR. Сравниваются прежний binary search по отсортированным областям памяти и компактный inline `DecodeEntry` (start/length/slot/enabled), который после relocation сохраняет backing slot. Измеряются только lookup; PCI config, page walk, память кадров и полный VM/runtime в таймер не входят. Микрозамер не является заявлением об ускорении всей машины.

Harness — ignored unit test `physical_memory::tests::benchmark_decode_index_lookup_vs_legacy_binary_search` в `crates/od-machine/src/physical_memory.rs`. На каждый из двух запусков выполнялся прогрев обоих вариантов, затем семь чередующихся пар (legacy → inline), по 1 000 000 одинаковых адресных lookup на вариант в каждой выборке. Сборка и LTO в измеряемое время не включены. Команда:

```sh
sudo -n nice -n -5 su -m senya -c 'cargo test --release -p od-machine --lib physical_memory::tests::benchmark_decode_index_lookup_vs_legacy_binary_search --offline -- --ignored --nocapture'
```

В самом benchmark-процессе проверены UID 501 и nice `-5`. Среда: MacBook Pro `Mac15,11`, Apple M3 Max (arm64, 14 CPU cores, 36 GB), macOS 26.7.1, rustc 1.99.0 (`b940084d7`, 2026-09-28); release flags: `-C opt-level=3 -C lto=fat -C codegen-units=1`. Два последовательных измерительных запуска дали следующие семь значений на вариант (ms):

| Запуск | Legacy binary search | Inline decode entries |
|---|---|---|
| 1 | 3.486, 3.491, 3.503, 3.478, 3.534, 3.494, 3.524 | 3.048, 3.062, 3.062, 3.071, 3.043, 3.052, 3.062 |
| 2 | 3.460, 3.497, 3.498, 3.506, 3.494, 3.484, 3.472 | 3.061, 3.067, 3.035, 3.043, 3.039, 3.045, 3.048 |

Объединённые медианы: 3.494 ms (legacy) и 3.050 ms (inline). Диапазоны: 3.460–3.534 ms и 3.035–3.071 ms. В этой lookup-only нагрузке inline entries показали меньшее время; результат нельзя переносить на guest workload, целый VM/runtime, энергопотребление или другие машины. Корректность остаётся обязательной и независимо покрывается тестами динамического BAR.

## PERF-02: Profile by method (K6, CPU core performance line)

Tool: `tools/bench/linux_boot_perf.py profile` (plan: [CPU_CORE_PERF.md](../plans/CPU_CORE_PERF.md), section 5 K6 and PERF-02). It uses only the macOS `/usr/bin/sample`; no external profiler or crate. The run is started like `record` (same inputs, same `.run.lock`, so it cannot overlap a record, a measurement or another profile), without `--stop-snapshot`.

```sh
python3 tools/bench/linux_boot_perf.py profile --budget 300000000 --at 30 --label fw-base          # firmware window
python3 tools/bench/linux_boot_perf.py profile --budget 3200000000 --at <sec> --label kernel-base  # kernel window
```

`--at SEC` (default 30) is the time from the start of the runner to the start of sampling; `--seconds SEC` (default 20) is the window length; the sampling step is 1 ms (`sample <pid> <seconds> 1 -file work/cpu-core-perf/<label>-profile.sample.txt`). The command then waits for the run to end. The sampling command is `sample <pid> <seconds> 1 -mayDie -file ...` (`-mayDie` keeps the symbols when the runner ends early); if `sample` exits with a non-zero code its stderr is printed, the command returns 1 and no JSON is written. A stale `<label>-profile.json` and sample file of the same label are deleted at the start. SIGTERM, Ctrl-C and any error kill the runner (it never outlives the command). For the kernel window choose `--at` from the measured speed so that the window starts after 2.4 billion instructions: `--at` ≈ 2.4e9 / (median K3200 speed of the current code), now about 920 s at 2.61 million instructions per second. The window must end before the run does: `--at` + `--seconds` has to be less than budget / speed (3.2e9 / 2.61e6 ≈ 1226 s for the budget 3 200 000 000). A run under `sample` is slower: never use it for speed (K4). `--from-sample FILE` analyses a saved sample file again (tables only: nothing is run, no lock, no JSON).

**Turbo code and the frame pointer.** In the default build generated Turbo code keeps guest R9 in x29 (`jit::PIN`, [ISSUE-813](../KNOWN_ISSUES.md#issue-813)), so a frame-pointer stack walk such as `sample` stops or goes astray at the frame of generated code and helper time is not attributed to the loop that runs it. To profile through generated code, build the runner with the diagnostic feature first and then run `profile` (it profiles the runner already built and does not rebuild it):

```sh
cargo build --release -p od-runner --offline --features turbo-frame-pointer
python3 tools/bench/linux_boot_perf.py profile --budget 3200000000 --at 0.5 --seconds 1 --label kernel-fp
```

The window must end before the run does (`--at` + `--seconds` below the run time; `--seconds` is a whole number of at least 1). The `--at` guidance above (about 920 s) was sized for the interpreter speed of PERF-02; with Turbo a release K3200 run takes about 2.4 s (median 2.416 s in the [S7-32 `reg-pin` section](#s7-32-reg-pin-закреплённые-гостевые-регистры-turbo-2026-12-04)), so a K3200 profile can sample at most about 1–2 s: `--at 0.5 --seconds 1` gives about 1000 samples at the 1 ms step (which phase of the boot the window covers depends on the speed of the build; the feature build is slower). A longer window needs a longer run (a Windows run of `boot-firmware`, sampled with `/usr/bin/sample` by hand; the script profiles only the Linux route). The feature leaves R9 in `LongModeState` and x29 the frame pointer of the entry trampoline. It is slower than the default build: never use it for speed (K4), and rebuild without it (`python3 tools/bench/linux_boot_perf.py build --runner-only`) before `record` or any measurement.

### Analysis

1. Only the `Call graph:` section of the sample output is read. A line is `<prefix><count> <name> (in <image>) + <offset> [<address>] <file:line>`; the prefix is made of spaces and `+ ! : |`, and its length is the depth of the node. The parent of a node is the nearest earlier node with a shorter prefix. Each thread is a root.
2. Threads are ranked by CPU samples, not by the root count (every thread has about the same root count over the window, waiting or not). CPU samples of a thread = the root count minus the self samples of the waiting leaves of `libsystem_kernel` (`*_trap`, `__psynch_*`, `__semwait*`, `mach_msg*`, `kevent*`, `__workq_kernreturn`, `swtch_pri`). By default only the thread with the most CPU samples (the emulation loop) is analysed; `--all-threads` counts every thread. Every thread is printed (name, samples, waiting, cpu) and stored in the JSON (`threads`); a thread name is kept without the `Thread_<id>` part (`od-vcpu-0`). When more than one thread has CPU samples (at least 5% of the window) a warning is printed and stored in `warnings`. Note that `swtch_pri` (a yield in a spin loop) counts as waiting, so a spinning vCPU thread shows few CPU samples; use `--all-threads` for a spin-heavy multi-vCPU run.
3. **self** of a node is its count minus the sum of the counts of its direct children; self of a function is the sum over its nodes. **inclusive** of a function is the sum of the counts of its nodes that have no node of the same function above them (recursion is counted once). Nodes are identified by the shortened name, not by the address.
4. Rust names are shortened to `crate::module::function`: the legacy `::h<16 hex>` suffix, crate disambiguators `[hex]` and generic arguments are removed. A mangled v0 name (`_R...`) is parsed by a small recursive parser of the v0 grammar: `C` crate, `N<ns><path><ident>` nested path (an empty identifier of a closure becomes `{closure}`), `M`/`X`/`Y` impl paths (the path of the impl or trait is kept, the self type is skipped, so `Vec<T>::push` gives `alloc::vec::push`), `I` generic path (the path is kept, the arguments are skipped up to `E`), `B<base62>_` back reference (followed to the earlier offset), types skipped by grammar; whatever follows the top-level path (the instantiating crate) is dropped. A name that does not parse is kept as it is with the prefix `[raw] ` (never presented as shortened); the output and the JSON (`raw_names`) give the number and percent of such functions and of their self samples. On the two sample files of `work/stage6/s6-38-ram-sample` (`mp`, `iriw`) all 85 distinct v0 symbols parse. Names of other languages are kept.
5. Checks: a node whose count is less than the sum of its children (negative self) stops the command with an error, and so does a line of the `Call graph:` section (before `Total number in stack`) that is not a node (the error names the line number). The check that the sum of self over all functions equals the number of samples is an identity by construction (self is the count minus the children's counts), so it catches only a negative self (already reported above) and unexpected lines; it does not validate the tree otherwise.

### Output

Two tables are printed (top 40 by self and top 40 by inclusive; share of samples, samples, function) and `work/cpu-core-perf/<label>-profile.json` (schema `od-cpu-core-perf-profile-v1`) is written: the window parameters, sample exit code, whether the runner was still running after the window, runner exit code, `runner_json` (false and a warning when the runner printed no JSON, then `retired` is null), retired count, `warnings`, `raw_names`, `samples`, `self_sum`, `threads`, `top_self`, `top_inclusive`, all functions (`functions`: name, image, self, inclusive), input hashes, runner hash, host and commit. Compare the shares with the tables of section 2 of the plan: a difference of more than 3 percentage points is a finding.

## S7-32 `perf-exp`: K3200, W20 и загрузка образа Windows (2026-12-04)

Сценарии ветки `perf-exp`:

- **K3200** — раздел PERF-01: `record --budget 3200000000`, затем `compare` с базой. Замер времени — wall-время прогона runner.
- **W20** — Windows с носителей `work/` в `boot-firmware`, 1 vCPU, turbo, бюджет 20 млрд инструкций. Скрипт запуска и компаратор артефактов (`work/s7-32/jit/r/compare_windows.py`) локальные, вне Git. Компаратор сравнивает COM1, кадр, stop и нормализованный отчёт runner.
- **Загрузка образа Windows** — время, за которое загрузчик читает образ 595 MiB. Точные границы интервала задавал координатор ветки, в репозитории они не записаны.

Приоритет −5 (`sudo -n nice -n -5 sudo -n -u "$USER"`), стороны чередовались.
Числа взяты из сводки координатора ветки; полные сырые данные в Git не
вошли, SHA бинарников не записаны.

| Сценарий | До | После |
|---|---:|---:|
| K3200, пункты 1–6 (turbo, физическая память) | 3,335 с | 2,892 с (+15,3 %) |
| W20, пункты 1–6 | 24,4 с | 17,55 с |
| Инструкции host, пункты 1–6 | 375,2 млрд | 297,6 млрд |
| W20, пункты 7–10 (медианы трёх) | 18,49 с | 16,12 с со старой прошивкой; 15,95 с с новой |
| Загрузка образа 595 MiB | ≈3,8 с (один прогон без приоритета) | 2,14 с со старой прошивкой; 1,86 с с новой |
| Команды чтения NVMe за загрузку | 156 552 | 9 460 |
| Запись 16 MiB через Block I/O по 128 KiB (разовая проба вне репозитория) | 0,9 и 0,6 MiB/с | 9–27 MiB/с, медиана 15 |

Скорость записи ограничена `F_FULLFSYNC` host-диска, около 4 мс на
команду: каждая запись NVMe завершается durable flush (§14.2
[NVME_DEVICE](../specs/NVME_DEVICE.md#142-write-through-и-durable-completion)).
Функциональное условие для каждой правки — `GOLDEN: MATCH` на K3200 и побайтное
совпадение артефактов W20 при той же прошивке. Изменения, тесты и
ограничения описаны в [отчёте](../reports/S7-32-PERF-EXP.md).

**После слияния `main` в `perf-exp` (2026-12-04).** `compare` K3200 со старой
базой `work/cpu-core-perf/base-3200000000.json` даёт `GOLDEN: MISMATCH` только
из-за формата отчёта: поле `nvme_io` в stdout runner добавлено веткой, раздел
`lapic_timer` в снимке остановки — `main`. Проверка координатора 2026-12-04:
K3200 на release-runner слитого дерева (SHA-256
`08ad59ab1df8e1a813d0d3a075615e1cc14438c41d5e889832808e731dafe545`; сборка до
правок, закрывших открытые вопросы перед коммитом слияния, в том числе справки
runner) против release-runner чистого `main` `0ed27f3` на тех же входах: COM1 и
NVRAM совпадают побайтно, снимок остановки совпадает по всем 118 полям, stdout
runner отличается только четырьмя полями `nvme_io` и путями выходных файлов.
Новая база записывается после коммита слияния.

## S7-32 `perf-exp`: Windows 2p в параллельном режиме (2026-12-04)

Сценарии: Windows с носителей `work/`, `--vcpus 2 --parallel --turbo-stats`,
прошивка дерева (SHA-256 `964c0692…fdf73`), бюджеты 200 млн, 3 млрд и
48 млрд инструкций; команда — [WINDOWS.md](WINDOWS.md#perf-exp-windows-2p-в-параллельном-режиме-2026-12-04).
Время — `real` из `/usr/bin/time -l`. Приоритет −5:
`sudo -n nice -n -5 sudo -n -u "$USER" env … sh <скрипт>`, `nice` процесса
записывался рядом с результатом. Runner SHA-256 `5810c24b…def5`.

| Сценарий | Время |
|---|---:|
| 48 млрд, квант 4096 | 70,9 и 67,9 с |
| 48 млрд, квант 65536 | 61,3 с |
| 3 млрд, сегменты 4096 | 7,22–7,34 с (три прогона) |
| 3 млрд, `OD_TURBO_POLL_SEGMENT=1` | 373,2 с |
| 200 млн, сегменты 4096 | 3,56 с |
| 200 млн, `OD_TURBO_POLL_SEGMENT=1` | 26,2 с (до исправления короткого кванта — 126,4 с) |

Ограничения: на машине шли прогоны другой сессии; по одному прогону на
точку, кроме указанных; правило K4 не применялось. Windows 2p
недетерминирован, функциональные признаки каждого прогона проверялись
(исчерпание бюджета, 0 ошибок устройств, SIPI AP, кадр). Подробности —
[отчёт](../reports/S7-32-PERF-EXP.md#параллельный-windows-2p-сегментный-опрос-и-короткий-квант).

## S7-32 `reg-pin`: закреплённые гостевые регистры turbo (2026-12-04)

Apple Silicon, release-runner, приоритет −5, стороны чередовались, прогоны
последовательные; база — коммит `5939fd7`. Числа из сводки координатора ветки.
Сценарии K3200 и W20 — как в разделе
[S7-32 `perf-exp`](#s7-32-perf-exp-k3200-w20-и-загрузка-образа-windows-2026-12-04),
Windows 2p — [WINDOWS.md](WINDOWS.md#perf-exp-windows-2p-в-параллельном-режиме-2026-12-04).

| Сценарий | База | Этап 1 | Этап 1+2 |
|---|---:|---:|---:|
| K3200, медиана 7 | 2,836 с | 2,568 с | 2,416 с (+17,4 %) |
| W20, 1 vCPU, медиана 3 | 15,09 с | 12,59 с | 11,54 с (+30,8 %) |
| W20, инструкции host | 260,4 млрд | 262,0 млрд | 230,7 млрд (−11,4 %) |
| Windows 2p parallel (`Tso`), 3 млрд, один прогон | 7,07 с | — | 6,45 с |
| Windows 2p parallel (`Tso`), 48 млрд, один прогон | 66,57 с | — | 60,29 с |

Числа 2p — по одному прогону, разброс не измерялся. Шаги этапа 1, профиль
Windows и функциональные условия — в [отчёте](../reports/S7-32-REG-PIN.md#замеры).
Для профиля через сгенерированный код нужна сборка `turbo-frame-pointer`
(раздел [PERF-02](#perf-02-profile-by-method-k6-cpu-core-performance-line)); для замеров она не годится.

**Этап 3 (2026-12-05): тихие обращения к NVRAM и STI без выхода.** База — коммит `a94df40`, те же сценарии, приоритет −5, стороны чередовались, медианы. Машина была под посторонней нагрузкой (load average от 4 до 10): числа сравнимы только между собой, не с таблицей выше. Строки W20 и K3200 сняты на итоговом коде этапа (W20 — по три прогона на сторону, K3200 — по семь); строки 2 vCPU — на коде пробы до правок ревью, по одному прогону.

| Сценарий | `a94df40` | Этап 3 |
|---|---:|---:|
| W20, 1 vCPU | 11,52 с | 9,35 с (−18,8 %) |
| W20, инструкции host | 230,48 млрд | 185,28 млрд (−19,6 %) |
| K3200 | 2,415 с | 2,331 с (−3,5 %) |
| Windows 2 vCPU поочерёдно, 150 млн, один прогон | 4,49 с | 0,80 с |
| Windows 2p parallel (`Tso`), 3 млрд, один прогон | 6,54 с | 4,74 с |
| Windows 2p parallel (`Tso`), 48 млрд, один прогон | 61,3 с | 59,5 с |

Счётчики W20 и функциональные условия — в [отчёте](../reports/S7-32-REG-PIN.md#этап-3-тихие-обращения-к-устройству-и-sti-без-выхода-из-прогона-2026-12-05).

## S7-32 `reg-pin` этап 10: байтовые порты в сгенерированном коде (2026-12-07)

K3200, `tools/bench/linux_boot_perf.py record --budget 3200000000`, release-runner,
прогоны последовательные, стороны чередовались в одной сессии, входы
`work/cpu-core-perf/inputs`. Приоритет −5 недоступен (`sudo` требует пароль),
посторонняя нагрузка не контролировалась (load average 2,7–7,7): числа
**предварительные**. База — код `HEAD` (`a49a3b5`, тот же код, что `8623d27`),
собранный между сторонами.

| Сторона | Медиана, с |
|---|---:|
| `HEAD` (байтовые порты — общий шаг), 7 прогонов | 2,272 |
| этап 10, 10 прогонов | 2,167 |

Разница −4,6 %; крайние значения сторон не пересекаются (2,265–2,282 против
2,157–2,169), первый прогон после сборки выбивается у обеих сторон (2,871 и
2,774 с) и в медиану не входит. Работа прогонов побитно одинакова: `quanta`
21 477 374, `irqs_delivered` 24 523, `cpl3_retired` 190, COM1 и NVRAM совпадают
(`com1_sha256` `22a7e82a…`). Сырые записи — `work/cpu-core-perf/{ports-base,ports-byte}-*-3200000000.json`,
в Git не входят. Подробности, эквивалентность и ограничения — в
[отчёте](../reports/S7-32-PORTS-BYTE.md).

## S7-32 `reg-pin` этап 11: `IRETQ` CPL0 через помощник (2026-12-07)

K3200, `tools/bench/linux_boot_perf.py record --budget 3200000000`, release-runner,
по 7 прогонов в сессии. База — `190a96b` (без шаблона). Сессия S1 шла при
неуправляемом приоритете (числа предварительные), S2–S6 — при nice −5
(`sudo nice -n -5`, nice процесса проверен), порядок сторон база → прототип → база →
прототип → прототип. Сводка ниже; подробности — в
[отчёте](../reports/S7-32-IRETQ-CPL0.md).

| Сессия | Сторона | Прогоны, с | Медиана, с |
|---|---|---|---:|
| S1 | база | 2,784 (первый, холодный) / 2,313 / 2,261 / 2,252 / 2,347 / 2,259 / 2,251 | **2,261** |
| S1 | этап 11 | 2,768 (первый) / 2,209 / 2,240 / 2,241 / 2,189 / 2,154 / 2,167 | **2,209** |
| S2 | база | 2,188 / 2,215 / 2,236 / 2,291 / 2,268 / 2,267 / 2,274 | **2,267** |
| S3 | этап 11 | 2,767 (первый) / 2,178 / 2,185 / 2,205 / 2,216 / 2,165 / 2,174 | **2,185** |
| S4 | база | 2,807 (первый) / 2,246 / 2,246 / 2,235 / 2,253 / 2,243 / 2,248 | **2,246** |
| S5 | этап 11 | 2,650 (первый) / 2,246 / 2,235 / 2,256 / 2,220 / 2,251 / 2,269 | **2,251** |
| S6 | этап 11 | 2,253 / 2,229 / 2,237 / 2,283 / 2,236 / 2,219 / 2,231 | **2,236** |

Выигрыш не воспроизводится: медианы сторон перекрываются (база 2,246–2,267,
прототип 2,185–2,251), по всем прогонам при nice −5 разница −0,5 %, в
подтверждающей паре S4 → S5 +0,2 % (перестановочный тест медиан, p = 0,60).
Работа прогонов побитно одинакова (`quanta` 21 477 374, `irqs_delivered` 24 523,
`com1_sha256` `22a7e82a…`, `nvram_sha256` `74e0ae4a…`). Шаблон снят (2026-12-07):
код возвращён к `190a96b`, документы сохранены как запись отрицательного
результата.

## S7-32 `reg-pin` этап 12: dword-формы портов (2026-12-07)

W20 (Windows Setup), `od-runner boot-firmware --guest windows --cpu-loop unified
--ram-mib 4096 --disk …,ro --nvme-pci --nvram-in sb-defaults.nv`, бюджет 20 млрд
инструкций, `--turbo-profile`, nice −5; входы и путь гостя у обеих сторон одни
(`retired` 20 000 000 000, `quanta` 360 168, `cr3_changes` 44 777, `irqs_delivered`
2 858, COM1 и NVRAM совпадают). База — `190a96b`, прототип — dword-формы портов
(`ED`/`EF` через помощник байтовых портов).

| Показатель | база | dword-формы |
|---|---:|---:|
| медленные выходы | 427 827 | **376 470** (−51 357, −12,0 %) |
| общих шагов | 434 416 | **383 059** (−51 357) |
| выходы на границе порта | 12 421 | **63 778** (+51 357) |
| форма `InDx 4 [ed]` | 51 357 (29,7 % времени после выходов) | — (шаблон) |
| форма `OutDx 4 [ef]` | 24 480 (5,5 %) | 24 480 (`0xCF8`, общий шаг) |
| форма `InDx 2 [ed]` (word) | 16 324 (1,6 %) | 16 324 |

Скорость: K3200 (7 прогонов, nice −5) — 2,225 с база и 2,274 с dword-формы (+2,2 %,
сессии подряд, в профиле K3200 этих форм нет); W20 — чередующиеся пары A/B из двух
сохранённых runner'ов (5+5, nice −5): 8,508 с (7,991–9,510) база и 8,452 с
(8,108–9,082) dword, −0,65 % (перестановочный тест медиан, p = 1,0), знаки пар
смешаны, машина за сессию разогналась на 16 %. Выигрыш W20 меньше разрешения
стенда, поэтому прототип снят (код возвращён к `190a96b`); вместе с этапом
исправлена [ISSUE-833](../KNOWN_ISSUES.md#issue-833) — `--turbo-profile` падал на
портовых выходах. Подробности — в [отчёте](../reports/S7-32-PORTS-DWORD.md).

## S9-43: медиа проверок и бенчей из локальных ISO

Инструмент `tools/build/make_bench_media.py` собирает raw-диски для
`od-runner boot-firmware` из ISO, которые лежат вне Git в `iso/` корня
репозитория, и ведёт манифест для golden-сверки (словарь и коды выхода
[PERF-01](#perf-01-linux-boot-golden-run-and-speed-measurement-cpu-core-performance-line)).
Спецификация медиа — `tools/build/bench_media.json`; разрешённые сборщики —
`od-image-tool` (конвертер маршрута установки из ISO) и `esp-fat32`
(`make_test_disk.py --esp-fat32`; файлы ISO достаёт `7zz`, как в аудите
носителя S7-30). Всё пишется в `work/media/`, которое не входит в Git
(`/work/**`).

```sh
# в рабочей копии без iso/ источник называет --iso-dir основной копии
python3 tools/build/make_bench_media.py --spec tools/build/bench_media.json \
  build --iso-dir ~/projects/open_desktop

python3 tools/build/make_bench_media.py check --iso-dir ~/projects/open_desktop
python3 tools/build/make_bench_media.py check --iso-dir ~/projects/open_desktop --rebuild
python3 -I tools/build/test_make_bench_media.py
```

`build` пишет `work/media/media.json`: путь, размер и SHA-256 источника,
сборщика (и его двоичного файла) и выхода, число файлов и дату сборки.
`check` сравнивает источник и хранимый диск с манифестом; `--rebuild`
дополнительно собирает диск заново во временном каталоге и сравнивает байты.
Печать и коды выхода — `GOLDEN: MATCH` (0), `GOLDEN: MISMATCH` (1),
`INPUTS DIFFER` (2); ошибка спецификации или манифеста — 3.

**Два медиа (2026-12-06):**

| Имя | Источник (SHA-256) | Сборщик | Выход | SHA-256 выхода |
|---|---|---|---:|---|
| `windows-11-26300.9457-setup` | `Windows11_Client_x64_en-us_26300_9457.iso`, 9 047 330 816 Б, `bd4307df…a650` | `import-install-media` | 9 013 129 728 Б, 979 файлов | `2f1c36f8…091b` |
| `debian-13.7.0-amd64-netinst-esp` | `debian-13.7.0-amd64-netinst.iso`, 792 723 456 Б, `a7ef94ac…e355` | `make_test_disk.py --esp-fat32` | 41 943 040 Б, `\EFI\BOOT\BOOTX64.EFI` = `install.amd/vmlinuz`, `\EFI\BOOT\INITRD.IMG` = `install.amd/initrd.gz` | `1fb2fd89…54d6e` |

**Golden.** `check` без `--rebuild` и с `--rebuild` дал `GOLDEN: MATCH` для
обоих медиа: собранный заново диск побайтно равен хранимому (включая
9-ГиБ носитель Setup). Для этого идентичность переконвертированного диска
(GPT GUID, серийный номер FAT, GUID частей WIM) выводится из SHA-256
источника и фиксированной метки, а не из часов: один и тот же ISO всегда
пишет одни и те же байты. Медиа, собранные до 2026-12-06, имели случайную
идентичность на прогон; записанный тогда SHA-256 `5685466b…` остаётся
историей и повторной сборкой не воспроизводится.

**Запуск.** Оба медиа прошивка читает как NVMe-диск: ESP Debian
(`--guest linux`) загружает ядро `BOOTX64.EFI` и исполняет его до отказа
декодера на `CS: JMP rel32` (класс префиксов ISSUE-810); носителю Setup нужен
`--nvme-pci` — иначе прогон кончается на нечитаемой MMIO-области BAR0
контроллера (`0xFC004000`), к которой обращается подсистема хранения
`bootmgr`. Номера прогонов и остановки — в [отчёте](../reports/S9-43-BENCH-MEDIA.md#запуск-медиа-на-плате-прошивки).

**Границы.** Это не проверка корректного запуска гостя: драйверы Windows
Setup, Debian installer и определение носителя гостем здесь не проверяются.
Windows-медиа — тот же маршрут установки, что принимался в S7-32; Debian-медиа
кладёт ядро установщика на ESP как `BOOTX64.EFI` (EFI stub) и initrd как
`INITRD.IMG` — то же расположение, что у PERF-01. Дерево Debian ISO как
ISO-9660 с записями Rock Ridge конвертер не принимает (`iso_record_features`,
[ADR-0012](../decisions/ADR-0012-install-media-transport.md)): у медиа Linux
файлы достаёт `7zz`, и конвертер не проверяет их.
