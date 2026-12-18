# Horizon: CVTSI2SS r32, synthetic и ограниченный VM-срез

Узкий prototype для legacy `CVTSI2SS` из r32 использует прямой `SCVTF` только для signed25 `[-2²⁴, 2²⁴)`: результат точен и не требует изменения FPCR/FPSR. Остальные значения и формы исполняют прежний путь. Изменение принято после ограниченного VM-среза ниже; ускорение полной VM или всей секции Horizon не доказано. Directed проверки, включая guest/host rounding, сохранение host FPSR/FPCR, PE/replay, gates, NZCV, dirty XMM/YMM и user/TSO, прошли; Sol code/fixture review — PASS.

Для проверки допущения использованы описание Arm [SCVTF (scalar, integer)](https://www.scs.stanford.edu/~zyedidia/arm64/scvtf_float_int.html) и разделы `FixedToFP`/`FPRound` [общего pseudocode](https://www.scs.stanford.edu/~zyedidia/arm64/shared_pseudocode.html), зеркало редакции 2026-03_rel. В выбранном диапазоне целое имеет точное представление binary32, включая +0; поэтому результат не зависит от округления, а inexact не возникает. Точные и неточные границы также проверены дифференциально с сохранением host FP state.

Synthetic test обрабатывает четыре целых через три scalar lerp; каждую итерацию выполняет четыре `CVTSI2SS`, девять scalar FP операций и `CVTTSS2SI`. Normal inputs `[4,12,20,28]`, fallback `[16777216,16777224,16777232,16777240]`; integer oracle — сумма / 4. Это compute-only fixture, не копия программы Geekbench. До измерения заданы normal N=2 млн и fallback N=500 тыс, по A/B/B/A, без исключения выбросов. Для normal warm заранее требовались ≥5% по медиане, две положительные пары, разница медиан больше размахов обеих групп и непересекающиеся диапазоны; fallback регресс >5% или нарушение parity — STOP.

| Серия, порядок | Cold, мс | Warm, мс |
|---|---:|---:|
| Normal A1 | 438,421250 | 433,243167 |
| Normal B1 | 337,686083 | 334,139250 |
| Normal B2 | 333,243666 | 334,552250 |
| Normal A2 | 433,360458 | 432,906917 |
| Fallback A1 | 108,853750 | 109,298334 |
| Fallback B1 | 108,274000 | 109,226000 |
| Fallback B2 | 99,059500 | 99,164042 |
| Fallback A2 | 99,130666 | 98,967458 |

Normal warm медианы 433,075042 → 334,345750 мс (−22,7973% времени); пары −22,8749% и −22,7196%, диапазоны разделены, разница медиан больше размахов. Cold медианы 435,890854 → 335,464875 мс (−23,0392%). Normal gate выполнен. Fallback warm медианы 104,132896 → 104,195021 мс (+0,0597% времени), STOP >5% не сработал; внутри вариантов разброс около 10 мс при ~104 мс, поэтому этот короткий screen не устанавливает точный fallback-эффект. Все восемь процессов подтвердили UID 501/nice −5, oracle и cold/warm parity, HLT — единственный general step; normal `instructions=38000007`, `turbo_retired=38000006`, fallback `9500007`/`9500006`. Хост Apple M3 Max, macOS 26.7.1 ARM64, rustc 1.99.0/LLVM 23.1.1; `fseventsd` перед серией ~86,9% ядра и после ~97,8%, CodexBar ~100,9% перед и 0% после; температура не контролировалась.

A SHA `0457b20b0bd91a48af5bc6182c44de0f82e4455317e73613b4543024d710ce01`, B SHA `e5eb0bd39d11819fca6b4b16df6643b2a12b1827e6b331a552a57eb6b8e8a775`; release test binaries построены последовательно командой `cargo test -p od-machine --lib --release --offline --no-run --message-format=json`. [Source A](data/geekbench-cvtsi-A-sources.sha256) и [source B](data/geekbench-cvtsi-B-sources.sha256) по 942 записи различаются только `jit.rs`, test fixture одинакова; [build proof](data/geekbench-cvtsi-build-proof.json), [build script](data/geekbench-cvtsi-build.py.txt), [exec wrapper](data/geekbench-cvtsi-exec.py.txt). Wrapper перед `exec` проверяет SHA, UID/nice и очищает диагностическую среду. Каждая серия выполнялась последовательно следующим шаблоном, подставляя A/B/B/A и соответствующий SHA из raw:

```sh
sudo -n nice -n -5 su senya -c 'OD_CVTSI_MICRO_ITERS=2000000 python3 -u /private/tmp/od-cvtsi-exec.py /private/tmp/od_cvtsi_A cvtsi_lerp_normal_microbench 0457b20b0bd91a48af5bc6182c44de0f82e4455317e73613b4543024d710ce01'
```

Fallback использовал `OD_CVTSI_MICRO_ITERS=500000` и `cvtsi_lerp_fallback_range_microbench`. [Normal A1](data/geekbench-cvtsi-normal-1-A.log.txt), [B1](data/geekbench-cvtsi-normal-2-B.log.txt), [B2](data/geekbench-cvtsi-normal-3-B.log.txt), [A2](data/geekbench-cvtsi-normal-4-A.log.txt); [fallback A1](data/geekbench-cvtsi-fallback-1-A.log.txt), [B1](data/geekbench-cvtsi-fallback-2-B.log.txt), [B2](data/geekbench-cvtsi-fallback-3-B.log.txt), [A2](data/geekbench-cvtsi-fallback-4-A.log.txt). Независимый аудит измерений Sol — PASS.

До VM-среза был установлен критерий: Horizon LF → budget `1345220857754`, `OD_BACKGROUND_LF_SECTION=horizon`, A1 задаёт actual F. A1/B1 менее 5% улучшения — STOP; иначе только B2/A2, всего не более четырёх. Принятие требует ≥5% по медиане, обе прямые пары положительны, разница медиан больше размахов каждой группы, диапазоны не пересекаются; все фактический F, LF offset/retired и delta, COM1 live/console/bin, normalized stdout/stderr, natural exit 5 и UID/nice должны совпасть по протоколу. Профили, карта и sample выключены. Это ограниченный prefix, не вся секция или score.

## Ограниченный VM A/B/B/A и решение

Принять путь `CVTSI2SS r32` signed25 в JIT. Четыре последовательных прохода использовали один vCPU и единый requested budget `1345220857754`; естественный выход runner 5 означал `BudgetExhausted`, а не завершение Geekbench. Результат относится к **Horizon LF → исчерпание бюджета**, а не всей секции, полной VM или Geekbench score.

| Проход | Run | PID | Интервал, с |
|---|---|---:|---:|
| A1 | `20261212-205832-firmware-geekbench-1vcpu` | 22237 | 60,305262458 |
| B1 | `20261212-220138-firmware-geekbench-1vcpu` | 57422 | 53,182138292 |
| B2 | `20261212-230359-firmware-geekbench-1vcpu` | 97269 | 53,251926708 |
| A2 | `20261213-000522-firmware-geekbench-1vcpu` | 28301 | 60,804710583 |

Медианы A 60,5549865205 и B 53,217032500 с: −12,1178361% времени. Прямые пары A1→B1 и A2→B2: −11,8118% и −12,4214%; разница медиан 7,3379540205 с превышает размахи A 0,499448125 и B 0,069788416 с, диапазоны не пересекаются. Все заранее заданные условия ≥5%, положительные обе пары, разница больше обоих размахов и непересечение диапазонов выполнены; A1/B1 прошли промежуточный gate ≥5%. Условия parity ниже также выполнены. Четыре значения не характеризуют распределение при иных нагрузках и температуре.

На каждом запуске UID 501, nice −5. На B1 между наблюдениями произошёл restart daemon; процесс PID 57422 продолжал выполняться непрерывно, его PID/UID/nice подтверждены после restart. Background host включал `fseventsd` около 86–100% одного ядра; thermal control отсутствовал. Перед B2 и A2 конкурирующих VM/сборок не обнаружено. Программы выполнялись последовательно, без PC-map, profile и sampling. Перед B2 и A2 сверены все четыре [guest input SHA](data/geekbench-horizon-phase-guest-sha.txt), watcher и оба runner SHA.

Во всех четырёх run 466 записей LF имеют одинаковые пары offset/retired; marker offset `31418`, retired `1334771155416`, actual final `1345220856463`, разница `10449701047`. Полные COM1 live, console и bin совпадают побайтно между запусками (SHA-256 `93af491a61dda23c8423f2f412b02791ca4caec6ed3dad1b7bb908c7659ef15e`, 31419 байт); stderr пуст, stdout совпадает после нормализации путей выходного COM1 и двух дисков. Runner SHA до и после каждого запуска совпадают; manifest seal и повторная проверка прошли. Записи `end` сохраняют одинаковый final retired, но разные host timestamps. Реальные консоли, stdout с локальными путями и дисковые образы в Git не включены.

Долговечные компактные данные: для каждого [A1](data/geekbench-cvtsi-vm-a1-com1-lf-manifest.json), [B1](data/geekbench-cvtsi-vm-b1-com1-lf-manifest.json), [B2](data/geekbench-cvtsi-vm-b2-com1-lf-manifest.json), [A2](data/geekbench-cvtsi-vm-a2-com1-lf-manifest.json) сохранены manifest, полная [LF-трасса A1](data/geekbench-cvtsi-vm-a1-com1-lf-trace.txt), [B1](data/geekbench-cvtsi-vm-b1-com1-lf-trace.txt), [B2](data/geekbench-cvtsi-vm-b2-com1-lf-trace.txt), [A2](data/geekbench-cvtsi-vm-a2-com1-lf-trace.txt), а также runner proof и section observation с тем же префиксом. Manifest содержит SHA остальных исходных артефактов; полная повторная seal-проверка требует локального каталога run и не может быть выполнена по одним компактным данным.

### Воспроизведение

Baseline A runner SHA `ec8b5eabe8027246fbb68d027cb68d8257066e6ffdbed4940d099a61f0e30f57`, candidate B `0c23d5e6b67837ea88bc8d88a18f80f24d492066fef685b3d8e46b4af19f96c4`; [манифесты исходников A](data/geekbench-cvtsi-vm-A-sources.sha256) и [B](data/geekbench-cvtsi-vm-B-sources.sha256) задают точные входы. Для каждого варианта отдельно подготовить соответствующее дерево и собрать `cargo build --release -p od-runner --features s8-20-nvme-fixture --offline`, сохранить исполняемый файл и проверить SHA; совпадение бинарного SHA зависит от идентичной среды сборки. A использовал `/private/tmp/od_runner_horizon_pc60`, B — `/private/tmp/od_runner_horizon_cvtsi_B`. Wrapper `tools/bench/background_lf_runner.py` SHA `8e668aebe2ee26fc3a3a2121da325b645a0c6fe7c2eeb50b42747e1815b48735`. Значение `summary.runner.profile=debug` определяется путём wrapper и **не** означает debug-сборку измеряемого release runner.

После проверки входов, фона и отсутствия иных VM/сборок запускать A/B/B/A последовательно, подставляя runner A либо B; шаблон B:

```sh
sudo -n nice -n -5 su senya -c 'unset OD_BACKGROUND_LF_CAP OD_FPSR_MICRO_DIAG OD_TURBO_PC_MAP_OUT OD_TURBO_PC_DETAIL_RIP OD_BACKGROUND_PC_WALL_OFFSET OD_BACKGROUND_PC_SECTION OD_BACKGROUND_PC_TRIGGER OD_BACKGROUND_PC_DETAIL_TARGET OD_BACKGROUND_SLOW_WINDOW_OUT; OD_BACKGROUND_LF_SECTION=horizon OD_SECTION_RUNNER=/private/tmp/od_runner_horizon_cvtsi_B python3 tools/bench/debian_bench.py --runner tools/bench/background_lf_runner.py --vcpus 1 --mode geekbench --budget 1345220857754 --com1-live'
python3 tools/bench/com1_lf_interval.py RUN_DIR --runner-sha256 RUNNER_SHA --budget 1345220857754 --final-retired 1345220856463 --marker '  Running Horizon Detection' --seal
python3 tools/bench/com1_lf_interval.py RUN_DIR --runner-sha256 RUNNER_SHA --budget 1345220857754 --final-retired 1345220856463 --marker '  Running Horizon Detection'
```

Watcher применял caps Object 600, Background 3600, Horizon 180 и global 5400 с. Проверить UID/nice процесса и естественный exit, все LF/retired, hashes COM1 и stderr, нормализованный stdout и одинаковую фактическую конечную точку; несоответствие делает сравнение непригодным. До B1 прошли `cargo fmt`, workspace check, layout и Graphify; Turbo tests: 466 passed, 14 ignored. Эти проверки не подтверждают полное выполнение Geekbench.

Независимый итоговый аудит raw A1/B1/B2/A2 агентом Sol — PASS.

Production A→B [patch](data/geekbench-cvtsi-vm-production.patch) SHA-256 `abebcf934aa9d6b7ae6cb2b06386066f1193d9f8f7557f19dfeaf4335d0940ff` позволяет восстановить baseline JIT в **отдельной копии** candidate-исходников. Проверка обратного применения на отдельной локальной копии дала SHA A `6e415abf2ae71761513b607b6c66b8e8a2a3af9cd2896f9fc76ff95957129801`; повторное прямое применение вернуло SHA B `ef3ae8de9f3965d4e9a917c95fea94a6692d3aeb9c6e2a4d277336c867406a4d`. Рабочие исходники при проверке не менялись. Манифесты VM A/B различаются также `turbo/tests.rs`, но этот код под `cfg(test)` и на release runner не влияет; для побайтовой сверки всего дерева нужны соответствующие test-файлы, а не только production patch.

В отдельной копии B, с абсолютным `PATCH_FILE` на сохранённый patch, обратное преобразование и проверка:

```sh
set -e
printf '%s  %s\n' ef3ae8de9f3965d4e9a917c95fea94a6692d3aeb9c6e2a4d277336c867406a4d crates/od-machine/src/turbo/jit.rs | shasum -a 256 -c
printf '%s  %s\n' abebcf934aa9d6b7ae6cb2b06386066f1193d9f8f7557f19dfeaf4335d0940ff "$PATCH_FILE" | shasum -a 256 -c
patch -p1 -R -i "$PATCH_FILE"
printf '%s  %s\n' 6e415abf2ae71761513b607b6c66b8e8a2a3af9cd2896f9fc76ff95957129801 crates/od-machine/src/turbo/jit.rs | shasum -a 256 -c
```
