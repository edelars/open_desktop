# Object Remover: причинная PC-map выборка +60 с

Run `20261213-023307-firmware-geekbench-1vcpu` достиг Object Remover и остановлен после `snapshot_ready`: runner SIGTERM −15, wrapper exit 143, `completed=false`. Strict replay сопоставил **3035 из 3038** отсчётов главного потока, ambiguous 0, unknown или named 3. Это распределение stack sample, а не доля времени CPU и не измерение ускорения. Полный Object Remover и Geekbench не выполнялись.

| Гостевой диапазон, полуинтервал | Publication seq/gen | Отсчёты из 3038 |
|---|---:|---:|
| `0x56249d6e978e..0x56249d6e988b` | 6778336/47 | 431 |
| `0x56249d6e988b..0x56249d6e9988` | 6778527/47 | 704 |
| `0x56249d6e9988..0x56249d6e9a86` | 6778393/47 | 552 |
| `0x56249d6e9a86..0x56249d6e9b83` | 6778528/47 | 659 |
| `0x56249d6e9b83..0x56249d6e9c76` | 6778529/47 | 623 |

Пять смежных блоков содержат 2969/3038 отсчётов (97,73%). Карта сохранила 200000 событий и отбросила 6580734 более ранних; пять выбранных seq предшествуют pre seq 6780716 и относятся к gen 47. В 18 событиях pre→post нет reset или перекрытия выбранных host-диапазонов; вывод ограничен сохранённой частью карты и данной выборкой. Сумма получена группировкой сопоставленных отсчётов по publication владельцам в [полном replay](data/geekbench-object-remover-pc60-correlation.txt). Привязка к блокам не устанавливает время или распределение исполнения отдельных гостевых инструкций.

Pre/post ограничивают выборку на шкале PcMap: Object Remover LF offset `31444`, retired `1401975847073`; pre +55,026746209 с, retired `1408535667626`, seq/gen `6780716/47`; post +64,576136875 с, retired `1409510102652`, seq/gen `6780734/47`. Оба sidecar указывают `section=object_remover`. Background→Horizon наблюдалось 2449,641686500 с, Horizon→Object Remover 453,812994834 с; это диагностические host intervals с профилированием, не сравнение скорости.

При **не подтверждённом для этого run** load bias `0x56249d200000` пять диапазонов соответствуют локальному ELF VMA `0x4e978e..0x4e9c76`, внутри `scaled_patch_distance_sse<7>`. Команда ниже обнаружила в этом статическом диапазоне 35 `SUBPS`, 35 `MULPS`, 35 `ADDPS`, 34 `ADDSS`, 8 `MULSS`, 7 `SUBSS` и 70 `MOVUPS`. Это гипотеза для дальнейшей диагностики: guest mappings, runtime bytes и bias не проверены, распределение по инструкциям не установлено. SHA локального ELF `b5e4ca20ed954cd8fc88a9225c74e3fc30ff5fca16aba2447d73af406123e6fa`.

```sh
objdump -d --start-address=0x4e978e --stop-address=0x4e9c76 work/debian-bench/geekbench/geekbench_x86_64
```

Release runner SHA `4a0ed10d554d47864075927781e9bd9852f821d18a9d8a376659216b80a06ad7`, PID 14012, UID 501/nice −5; [942-source manifest](data/geekbench-object-remover-pc60-sources.sha256) SHA `bbebbcace3cc6dab1d3b5aa534b571bd3e46e10eaed83f20087d034a13c9dd04` проверен до и после `cargo build --release -p od-runner --features s8-20-nvme-fixture --offline`. От candidate CVTSI baseline manifest отличались `crates/od-machine/src/firmware_board.rs`, `tools/runner/src/firmware_boot.rs` и связанный `tools/runner/tests/firmware_boot_cli.rs`. Watcher SHA `e242f7ff67fc8de232d2a28914404eee19f2188681c622775a253cdee7c7b748`, strict parser SHA `20ce37ddd3054e043355fa1b90f90a6ef3b93087dd55ff27f4d5cf79f4f524b6`. Apple M3 Max, macOS 26.7.1 ARM64; [guest SHA](data/geekbench-horizon-phase-guest-sha.txt) проверены перед стартом, свободно 155 GiB, иных VM/сборок не обнаружено. До запуска `fseventsd` занимал около 82% ядра, CodexBar около 100%; температура не контролировалась. Один vCPU, budget 3 трлн, caps Object/Background/Horizon/Remover/global 600/3600/4500/180/9900 с; profile и PC-map включены, detail выключен. `summary.runner.profile=debug` относится к wrapper, исполняемый runner собран в release.

```sh
sudo -n nice -n -5 su senya -c 'unset OD_BACKGROUND_PC_TRIGGER OD_BACKGROUND_PC_DETAIL_TARGET OD_TURBO_PC_DETAIL_RIP OD_COM1_LF_TRACE_OUT OD_BACKGROUND_SLOW_WINDOW_OUT; OD_BACKGROUND_PC_SECTION=object_remover OD_BACKGROUND_PC_WALL_OFFSET=60 OD_SECTION_RUNNER=/private/tmp/od_runner_object_remover_pc60 OD_PC_SNAPSHOT_SOURCE_MANIFEST=/private/tmp/od-object-remover-pc60-sources.sha256 python3 tools/bench/debian_bench.py --runner tools/bench/background_pc_snapshot_runner.py --vcpus 1 --mode geekbench --budget 3000000000000 --com1-live --turbo-profile'
python3 tools/bench/turbo_pc_map.py RUN_DIR/background-pc.map RUN_DIR/background-pc-sample.txt RUN_DIR/background-pc-bounds.json --strict-provenance
```

Sample SHA `19ecb7d3d44d1fb3a243b02c1bd8f289a0ae387634ed7332aa85f1c5cddbf808`, map SHA `6de1162d600a1d904a06cf1f9df8be1dc401bd2f4afa0a81529505d79e4681c7`, COM1-live SHA `bb3b77198a10c934cd48b198cd468172d041e57c46fc11351c80ed8bfb63b8a5`. При SIGTERM `console.txt` и stdout пусты; strict replay использует сохранённый COM1-live и bounds. [Bounds](data/geekbench-object-remover-pc60-bounds.json), [pre](data/geekbench-object-remover-pc60-pre), [ready](data/geekbench-object-remover-pc60-ready), [replay](data/geekbench-object-remover-pc60-correlation.txt); полный map/sample/COM1 остаются в каталоге run. Независимое Rust и Python ревью реализации Sol — PASS; независимый raw review результата Sol — PASS.
