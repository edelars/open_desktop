# Поздние секции Single-Core: ограниченная диагностика, 2026-12-13

Единственный run `20261213-064639-firmware-geekbench-1vcpu` достиг Structure from Motion и завершился по его cap 180 с: runner SIGTERM −15, финальная граница и seal записаны. Все десять запланированных четырёхсекундных host sample пригодны; локальный replay завершился с кодом 0. Строка Multi-Core не наблюдалась, полный Geekbench не выполнялся. Независимый raw audit Sol — PASS.

| Окно | Main total | Анонимные direct root | Максимум direct в 64 KiB | Анонимные exclusive | Именованные exclusive |
|---|---:|---:|---:|---:|---:|
| Horizon +250 с | 3046 | 3046 | 3041 | 3044 | 2 |
| Object Remover +300 с | 3072 | 986 | 625 | 981 | 2091 |
| HDR +1 с | 3043 | 1585 | 740 | 1170 | 1873 |
| HDR +60 с | 3019 | 67 | 25 | 73 | 2946 |
| Photo Filter +1 с | 3073 | 3018 | 1792 | 2965 | 108 |
| Photo Filter +60 с | 3084 | 3082 | 2118 | 3077 | 7 |
| Ray Tracer +1 с | 3075 | 2872 | 1595 | 1911 | 1164 |
| Ray Tracer +60 с | 3069 | 88 | 20 | 91 | 2978 |
| Structure from Motion +1 с | 3100 | 3072 | 2649 | 3066 | 34 |
| Structure from Motion +60 с | 3068 | 3066 | 3065 | 3064 | 4 |

Знаменатель — все direct root ветви главного потока, включая counts 1–4. Direct учитывает всю соответствующую ветвь; exclusive относит отсчёт к конечному узлу стека. В HDR +60 видны нормализованные символьные buckets `step_configured_with_profile_mode`: группа offsets с exclusive 886 и другая с inclusive 534; bucket `step_sse_fp_arith` имеет inclusive 381 и exclusive 4. В Ray Tracer +60 соответствующие значения — 909, 636 и 484/7. Parser может объединять несколько узлов в один bucket после нормализации offsets; это не взаимоисключающие категории: **inclusive родителей и потомков не суммировать**. Независимый пересчёт Sol дал 1233/3019 и 1266/3069 exclusive leaf-отсчётов с подстрокой `od_isa7execute` в HDR и Ray +60 соответственно, включая SSE execute leafs. Все именованные отсчёты нельзя считать интерпретатором: они также включают JIT и MMU. Другая символизация и сгруппированные offsets ограничивают трактовку. Эти короткие выборки не устанавливают guest RIP, конкретную инструкцию, время всей секции или эффект оптимизации; прямые 64 KiB кластеры не сопоставлены с гостевым кодом. [Компактный анализ](data/geekbench-single-core-late-analysis.json) содержит диапазоны и именованные buckets.

Наблюдаемые интервалы между завершёнными LF-маркерами: Object Detection → Background 234,235888416 с; Background → Horizon 2388,329042750 с; Horizon → Object Remover 438,751839250 с; Object Remover → HDR 1313,427160459 с; HDR → Photo Filter 4845,132161583 с; Photo Filter → Ray Tracer 819,556546042 с; Ray Tracer → Structure from Motion 536,108002333 с. Это одиночные диагностические host intervals при фоновой нагрузке и с накладными расходами sample, не чистое сравнение скорости и не score.

Watcher mode `hdr`: строгая последовательность маркеров; пределы Object 600 / Background 3600 / Horizon 4500 / Remover 5400 / общий 36000 с. Поздние окна Horizon +250 и Remover +300 взяты до ключевых +1/+60 каждого из четырёх этапов. После обеих пригодных выборок watcher предлагает только следующий этап; три отдельных явных подтверждения оператора разрешили HDR → Photo Filter → Ray Tracer → Structure from Motion, продлевая только текущую секцию до 7200 с. Для каждой следующей секции исходный cap снова 180 с; после Structure from Motion продление не предусмотрено. Новые режимы включаются только явным `OD_HORIZON_DIAGNOSTIC_MODE=hdr`; прежние default `horizon` и opt-in `object_remover` сохраняют свои прежние caps и порядок. При наблюдении Multi-Core предусмотрена остановка.

Локальный `watch_hdr_offer.py` первоначально неверно оценил оставшееся время HDR из-за разных начал monotonic clocks в разных процессах. Три подтверждения приняты watcher по его шкале на HDR +85,346422333 с, Photo Filter +76,484505083 с и Ray Tracer +79,143475708 с. Structure from Motion остановлен: запрос на +180,030440583 с, завершение на +180,127284250 с. Наблюдатель исправлен: оставшееся время — лишь оценка по wall clock и измеренному в watcher интервалу; окончательное решение об остановке и подтверждении принимает watcher. Ошибка наблюдателя не меняла выполнение гостя или часы watcher.

Runner A `/private/tmp/od_runner_object_remover_pc60` SHA `4a0ed10d554d47864075927781e9bd9852f821d18a9d8a376659216b80a06ad7` до и после, PID 56976, UID 501/nice −5; watcher SHA `8c4b7477606d8fe958e7d4bd1b45f9fcf4d037cd9916510e36ae591402b40ab4`. Перед стартом [942-source manifest](data/geekbench-object-remover-pc60-sources.sha256) совпал кроме `turbo/tests.rs` под `#[cfg(test)]`; production `jit.rs` SHA `ef3ae8de9f3965d4e9a917c95fea94a6692d3aeb9c6e2a4d277336c867406a4d`. [Guest inputs](data/geekbench-horizon-phase-guest-sha.txt) проверены, конкурирующие VM и сборки не обнаружены, свободно 157 GiB; `fseventsd` занимал около одного ядра. Температура не контролировалась. Один vCPU, unified, budget 3 трлн; встроенные профиль и PC-map выключены.

Команда приведена с подстановкой `$BENCH_USER` вместо имени локальной учётной записи:

```sh
sudo -n nice -n -5 su "$BENCH_USER" -c 'unset OD_FPSR_MICRO_DIAG OD_TURBO_PC_MAP_OUT OD_TURBO_PC_DETAIL_RIP OD_BACKGROUND_PC_TRIGGER OD_BACKGROUND_PC_DETAIL_TARGET OD_BACKGROUND_PC_WALL_OFFSET OD_BACKGROUND_PC_SNAPSHOT_OUT OD_BACKGROUND_PC_REQUEST_FD OD_COM1_LF_TRACE_OUT OD_BACKGROUND_SLOW_WINDOW_OUT; OD_HORIZON_DIAGNOSTIC_MODE=hdr OD_SECTION_RUNNER=/private/tmp/od_runner_object_remover_pc60 python3 tools/bench/debian_bench.py --runner tools/bench/horizon_diagnostic_runner.py --vcpus 1 --mode geekbench --budget 3000000000000 --com1-live'
PYTHONPATH=tools/bench python3 docs/reports/data/geekbench-single-core-late-verify.py.txt work/debian-bench/runs/20261213-064639-firmware-geekbench-1vcpu --runner-sha256 4a0ed10d554d47864075927781e9bd9852f821d18a9d8a376659216b80a06ad7
```

[Replay](data/geekbench-single-core-late-verify.py.txt) проверяет оригинальные seal/events/sample/COM1 в `work/`, идентичность PID и runner, границы и порядок, времена окон и остановки, три offer/approval и запрет выхода за последнюю секцию. Оригинальные events SHA `04fa392c633f94a1d949878de1cb86e53b71bfebfaa504ae1b078ba72e40aa3b`, seal SHA `690913e7dabb3e61135ca4eb6b452ca6717ffa949d808ac4397b5f1a53dede1a`. [Компактная копия events](data/geekbench-single-core-late-events-redacted.jsonl) заменяет локальные пути именами файлов, а одноразовые идентификаторы — SHA-256; её нельзя подставлять вместо оригинала при replay. Полные samples и guest COM1 остаются в `work/`.
