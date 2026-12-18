# Ограниченный переход к Object Remover, 2026-12-13

Run `20261213-010939-firmware-geekbench-1vcpu` достиг Object Remover и остановлен по его cap: runner SIGTERM −15, seal записан. Полный Geekbench не выполнялся. Окна Horizon +450/+1250/+2450/+3650 не достигнуты до смены секции; ранний Horizon ранее исследован в [phase run](GEEKBENCH_HORIZON_PHASE_2026-12-12.md) и [causal PC-map run](GEEKBENCH_HORIZON_PC60_2026-12-12.md).

От наблюдения Object Detection до Background Blur прошло 235,933879584 с; от Background до Horizon — 2437,158863916 с; от Horizon до Object Remover — 442,313635417 с; от Object Remover до завершения runner — 180,231021167 с. Это диагностические host intervals при фоновой нагрузке; в Object Remover выполнялись две host sample. Они не являются чистым сравнением скорости или полной длительностью секции.

| Sample | Main total | Анонимные direct root | Максимум в 64 KiB | Диапазон кластера, включительно |
|---|---:|---:|---:|---|
| Object Remover +1 с | 3056 | 2366 (77,42%) | 1547 (50,62%) | `0x10ceb3698..0x10cec2904` |
| Object Remover +60 с | 3087 | 3087 (100%) | 1988 (64,40%) | `0x10ceb4128..0x10cec29b4` |

Знаменатель — все direct root branches главного потока, включая counts 1–4. Anonymous exclusive / named exclusive: 2351 / 705 для +1 с и 3068 / 19 для +60 с. Крупнейший именованный exclusive bucket +1 — `step_configured_with_profile_mode`, 185 отсчётов с несколькими offsets. Inclusive родители не складываются. Кластеры описывают наблюдаемые host-адреса без карты публикаций JIT; они не доказывают гостевой RIP, идентичность кода между окнами, долю времени или ускорение. [Полный анализ](data/geekbench-object-remover-phase-analysis.txt) содержит дополнительные диапазоны и отсчёты. Независимый raw review Sol — PASS.

Runner `/private/tmp/od_runner_horizon_cvtsi_B` SHA `0c23d5e6b67837ea88bc8d88a18f80f24d492066fef685b3d8e46b4af19f96c4` до и после запуска, PID 64084, UID 501/nice −5; watcher SHA `d415b75b8d3ec5bf0120d079dcc37499594fe3f972e84624d2b549bc30ffbb1d`. [942-source manifest](data/geekbench-cvtsi-vm-B-sources.sha256) SHA `93dccbad8354b58e8769d18acbdba18645c0363248cfece3f87e8b257b220e04` и [guest inputs](data/geekbench-horizon-phase-guest-sha.txt) проверены перед запуском. Конкурирующие VM и сборки не обнаружены, свободно 157 GiB, `fseventsd` занимал около 86% ядра; температура не контролировалась. Один vCPU, unified, budget 3 трлн; caps Object 600 / Background 3600 / Horizon 4500 / Remover 180 / global 9900 с. Встроенные профиль и PC-map выключены.

```sh
sudo -n nice -n -5 su senya -c 'unset OD_FPSR_MICRO_DIAG OD_TURBO_PC_MAP_OUT OD_TURBO_PC_DETAIL_RIP OD_BACKGROUND_PC_TRIGGER OD_BACKGROUND_PC_DETAIL_TARGET OD_BACKGROUND_PC_WALL_OFFSET OD_BACKGROUND_PC_SNAPSHOT_OUT OD_BACKGROUND_PC_REQUEST_FD OD_COM1_LF_TRACE_OUT OD_BACKGROUND_SLOW_WINDOW_OUT; OD_HORIZON_DIAGNOSTIC_MODE=object_remover OD_SECTION_RUNNER=/private/tmp/od_runner_horizon_cvtsi_B python3 tools/bench/debian_bench.py --runner tools/bench/horizon_diagnostic_runner.py --vcpus 1 --mode geekbench --budget 3000000000000 --com1-live'
PYTHONPATH=tools/bench python3 docs/reports/data/geekbench-object-remover-phase-verify.py.txt work/debian-bench/runs/20261213-010939-firmware-geekbench-1vcpu --runner-sha256 0c23d5e6b67837ea88bc8d88a18f80f24d492066fef685b3d8e46b4af19f96c4
```

[Events](data/geekbench-object-remover-phase-events.jsonl) SHA `eef4f95da16de26ecf29c08a2c42026b64f851d265982ab0d811527ecdb49456`, [seal](data/geekbench-object-remover-phase-seal.json) SHA `9cecb2e99cdc69a725f70499aadac1b05d50c5070f407d6c3d44a669f11c8e01`, [observation](data/geekbench-object-remover-phase-observation.txt), [replay](data/geekbench-object-remover-phase-verify.py.txt), [вывод](data/geekbench-object-remover-phase-analysis.txt). Replay завершился с кодом 0 и проверил seal, SHA, PID/nice, границы completed LF, интервалы и отсутствие overlap. Полные sample и COM1 остаются в каталоге run в `work/`.
