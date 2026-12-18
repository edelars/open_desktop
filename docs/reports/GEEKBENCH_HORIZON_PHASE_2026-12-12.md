# Ограниченный переход к Horizon Detection, 2026-12-12

Run `20261212-174700-firmware-geekbench-1vcpu` достиг Horizon Detection и остановлен по Horizon cap: runner SIGTERM −15, seal записан. Четыре sample пригодны: Background +1250/+1650 и Horizon +1/+60; Background +2450/+3250 не достигнуты до смены секции. Object Remover не достигнут. Полный Geekbench не запускался.

От наблюдения Object до Background прошло 239,480761333 с; от Background до Horizon — 2433,776410834 с; от наблюдения Horizon до остановки с завершением процесса — 180,213995791 с. Это диагностические host intervals при фоновой нагрузке; две sample внутри Background меняли его время. Нельзя считать эти значения чистым сравнением скорости или полной длительностью Horizon.

| Sample | Main total | Анонимные direct root | Максимум в 64 KiB | Диапазон кластера, включительно |
|---|---:|---:|---:|---|
| Background +1250 с | 3094 | 3092 (99,94%) | 1999 (64,61%) | `0x107166654..0x107176228` |
| Background +1650 с | 3110 | 3107 (99,90%) | 1241 (39,90%) | `0x107baca84..0x107baf874` |
| Horizon +1 с | 3071 | 2578 (83,95%) | 1854 (60,37%) | `0x1083f28b0..0x1083f91a0` |
| Horizon +60 с | 3085 | 3084 (99,97%) | 3083 (99,94%) | `0x1084dbdf4..0x1084e06cc` |

Знаменатель — все direct root branches главного потока, включая counts 1–4. Кластеры — только диапазоны наблюдаемых адресов, без карты публикаций JIT: они не доказывают гостевой PC, идентичность кода между окнами или долю времени. Root inclusive учитывает всю ветвь, а exclusive относит отсчёт к конечному узлу. После исправления [ISSUE-867](../KNOWN_ISSUES.md#issue-867) Horizon +1 содержит 2578 anonymous root inclusive, 2522 anonymous exclusive и 549 named exclusive; крупнейший named bucket `step_configured_with_profile_mode` содержит 154 отсчёта с несколькими offsets. Horizon +60: 3084 anonymous root inclusive, 3081 anonymous exclusive, 4 named exclusive и 3080 в крупнейшем exclusive-кластере. Для Background +1250 соответствующие значения 3092/3091/3, для +1650 — 3107/3102/8. Именованные inclusive родители не суммируются. Независимая проверка parser и девяти образцов Sol — PASS. [Полный вывод](data/geekbench-horizon-phase-analysis.txt) содержит direct ranges, 64/96 KiB clusters и верхние адреса для всех окон.

Runner `/private/tmp/od_runner_background_pc_wall450` SHA `9974fe71528e5b86e9fe6dc4c63bbae7eee5c958db7a3ecce062b5858bb29dcf`, watcher SHA `33b6c58ad2470054de53e949eea338a55e88b0b5c0f7fc576a38f024bb534f8c`, PID 97468, UID 501/nice −5. Исходный [942-source manifest](data/geekbench-horizon-phase-runner-sources.sha256) SHA `493f6062e50c6045036946989f4d5b8e1ca214fc7b3e80fa29c737a886864e5e`; при сверке с текущим деревом отличался только `turbo/tests.rs` под `#[cfg(test)]`, production JIT совпал с принятым SSE. Один vCPU, unified, budget 3 трлн, Object cap 600 с, Background 3600 с, Horizon 180 с, global 5400 с; профилирование и PC-map выключены. До старта `fseventsd` и CodexBar занимали около 100% ядра каждый; температура не контролировалась. [Guest input hashes](data/geekbench-horizon-phase-guest-sha.txt) проверены перед запуском.

```sh
sudo -n nice -n -5 su senya -c 'unset OD_FPSR_MICRO_DIAG OD_TURBO_PC_MAP_OUT OD_TURBO_PC_DETAIL_RIP OD_BACKGROUND_PC_TRIGGER OD_BACKGROUND_PC_DETAIL_TARGET OD_BACKGROUND_PC_WALL_OFFSET OD_BACKGROUND_PC_SNAPSHOT_OUT OD_BACKGROUND_PC_REQUEST_FD OD_COM1_LF_TRACE_OUT OD_BACKGROUND_SLOW_WINDOW_OUT; OD_SECTION_RUNNER=/private/tmp/od_runner_background_pc_wall450 python3 tools/bench/debian_bench.py --runner tools/bench/horizon_diagnostic_runner.py --vcpus 1 --mode geekbench --budget 3000000000000 --com1-live'
python3 docs/reports/data/geekbench-horizon-phase-verify.py.txt
```

[Events](data/geekbench-horizon-phase-events.jsonl) SHA `00b4784424af8ca7e78a3af3dca5e42d8c25baf7665836f296bf8c37a7b8e9ea`, [seal](data/geekbench-horizon-phase-seal.json) SHA `8bf178fb5503f8186982db69a457459461c627f48821f92c8dd958d6145ef5cb`, [observation](data/geekbench-horizon-phase-observation.txt), [verify script](data/geekbench-horizon-phase-verify.py.txt), [вывод](data/geekbench-horizon-phase-analysis.txt). Verify проверил SHA seal/events/sample, PID/nice, все временные и completed-LF границы и отсутствие overlap. Полные sample и COM1 остаются в каталоге run. Независимый аудит direct metrics Sol — PASS.
