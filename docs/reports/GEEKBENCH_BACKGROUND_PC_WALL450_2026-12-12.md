# Background: причинная карта на +450 с, 2026-12-12

Один ограниченный диагностический run `20261212-164243-firmware-geekbench-1vcpu` с принятым SSE изменением собрал sample и причинный snapshot карты, затем остановил runner по `snapshot_ready` (SIGTERM −15). Strict offline replay завершился с кодом 0: main 3080, mapped 3078, ambiguous 0, named или unknown 2. Именованные exclusive отсчёты — по одному `pthread_jit_write_protect_np` и `_platform_memmove`. Данные — распределение отсчётов, не доля CPU time и не замер ускорения.

| Guest interval (exclusive end) | Seq/gen | Main samples |
|---|---|---:|
| `0x56249d8268a0..0x56249d826a0e` | 6760643/47 | 863 (28,019%) |
| `0x56249d826a0e..0x56249d826b4f` | 6760644/47 | 840 (27,273%) |
| `0x56249d826b4f..0x56249d826c69` | 6760645/47 | 836 (27,143%) |
| `0x56249d826c69..0x56249d826cbc` | 6760646/47 | 194 (6,299%) |

Сумма четырёх блоков 2733/3080 (88,734%). Все User/Relaxed, guest page 1075808; привязка действует в причинном интервале pre/post mono `1615202173417..1624693128292`, seq `6768248..6768606`, gen 47. Карта не определяет гостевую инструкцию для отдельного host PC и не подтверждает идентичность host-кода между run. При условном и здесь независимо не проверенном bias `0x56249d200000`, guest диапазон соответствует локальному ELF VMA `0x6268a0..0x626cbc`; [предыдущее исследование](GEEKBENCH_BACKGROUND_PC_WALL180_2026-12-12.md) содержит локальное disassembly и отдельно захваченные bytes другого run. В текущем run guest bytes не захватывались; это не доказательство identity файла или guest mappings.

Runner release `s8-20-nvme-fixture` SHA `9974fe71528e5b86e9fe6dc4c63bbae7eee5c958db7a3ecce062b5858bb29dcf`, source manifest 942 записи SHA `493f6062e50c6045036946989f4d5b8e1ca214fc7b3e80fa29c737a886864e5e` проверен до и после сборки; PID 53228, UID 501/nice −5. Один vCPU, unified, `--turbo-profile` и PC-map, detail выключен; global cap 2400 с, Object/Background caps по 600 с, safety budget 3 трлн. До запуска `fseventsd` занимал около 100% ядра, температура не контролировалась. Включённый профиль может менять фазу гостевого исполнения относительно unprofiled run; полная длительность раздела и score не измерялись.

Background LF offset 31389, retired 1162022968322. Native pre +445,046441833 с, post +454,537400125 с от LF; sample start +450,025352083 с от watcher observation, длительность 4,327044917 с. Sample SHA `d8f77111cb4c3dc185ac1564733220716b225063dacd6aad7a388d8f95f58021`, map `92c0522386e5e149e7dedb876861a2a4cf2fa0030124a95ea579d29de5ff5391`, pre `0e2f0a440c614a6a1f9e655315bdc18c5a37bf74fa06debb5325e7186d140f34`, ready `206a86ddeefe18bb32aef0a4208e3cc6a33ba06622f86a4b49dd6a27190c528e`. Watcher SHA `ff0e2628344cb9d07f4b4cfd01be2503c50c44ae2a59589d3d80a79f7a25db2c`, validator `7c730b8752d1775eb73fd64c2daf769994fa433bd93ebf92352c4550cf831b1d`.

```sh
sudo -n nice -n -5 su senya -c 'unset OD_BACKGROUND_PC_TRIGGER OD_BACKGROUND_PC_DETAIL_TARGET OD_TURBO_PC_DETAIL_RIP OD_COM1_LF_TRACE_OUT OD_BACKGROUND_SLOW_WINDOW_OUT; OD_BACKGROUND_PC_WALL_OFFSET=450 OD_SECTION_RUNNER=/private/tmp/od_runner_background_pc_wall450 OD_PC_SNAPSHOT_SOURCE_MANIFEST=/private/tmp/od-background-pc-wall450-sources.sha256 python3 tools/bench/debian_bench.py --runner tools/bench/background_pc_snapshot_runner.py --vcpus 1 --mode geekbench --budget 3000000000000 --com1-live --turbo-profile'
python3 tools/bench/turbo_pc_map.py work/debian-bench/runs/20261212-164243-firmware-geekbench-1vcpu/background-pc.map work/debian-bench/runs/20261212-164243-firmware-geekbench-1vcpu/background-pc-sample.txt work/debian-bench/runs/20261212-164243-firmware-geekbench-1vcpu/background-pc-bounds.json --strict-provenance
```

[Bounds](data/geekbench-background-pc-wall450-bounds.json), [pre](data/geekbench-background-pc-wall450.pre), [ready](data/geekbench-background-pc-wall450.ready), [strict replay](data/geekbench-background-pc-wall450-correlation.txt), [observation](data/geekbench-background-pc-wall450-observation.txt), [source manifest](data/geekbench-background-pc-wall450-sources.sha256). Полные sample/map и COM1 сохранены в каталоге run. Независимый strict audit Sol — PASS.
