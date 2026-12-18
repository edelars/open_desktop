# Background Blur: фазовая диагностика, 2026-12-12

Один диагностический run `20261212-123816-firmware-geekbench-1vcpu` остановлен по Background cap 600 с, до Horizon. Все пять четырёхсекундных sample прошли проверку и seal; offline analyzer завершился с кодом 0. Результаты — распределения отсчётов главного потока, не доли CPU time и не замеры ускорения.

| BG offset, с | Main samples | Anonymous exclusive | Named exclusive | Максимум в 64 KiB | Максимум в 96 KiB |
|---:|---:|---:|---:|---:|---:|
| 60 | 3096 | 3095 (99,97%) | 1 | 2508 (81,01%) | 2763 (89,24%) |
| 180 | 3086 | 3085 (99,97%) | 1 | 2533 (82,08%) | 2789 (90,38%) |
| 300 | 3113 | 3110 (99,90%) | 3 | 2043 (65,63%) | 2043 (65,63%) |
| 450 | 3100 | 3099 (99,97%) | 1 | 2528 (81,55%) | 2785 (89,84%) |
| 550 | 3107 | 3102 (99,84%) | 5 | 2530 (81,43%) | 2782 (89,54%) |

Знаменатель каждого окна — все непосредственные ветви главного потока, включая counts 1–4. Exclusive означает отсчёты, заканчивающиеся на данном кадре; inclusive стеки не складываются. Named exclusive представлены единичными отсчётами: `rep_run` на +60, `fast_translate` на +180, `stabilize_walk`, `ram_only_page_host_ptr`, `decode` на +300, `watch_tables` на +450; на +550 по одному `watch_tables`, `memmove`, `pthread_mutex_lock`, `mem_helper`, `fast_translate`. Named inclusive в подробном выводе включают родительские кадры и не показывают доминирующего именованного helper.

Кластеры — диапазоны адресов внутри отдельных выборок, а не доказанная идентичность JIT-блоков между окнами: публикации и время жизни кода не измерялись. Наиболее концентрированное окно по 96 KiB — +180; оно обосновывает гипотезу для отдельной причинной карты публикаций, но не атрибуцию гостевой инструкции. Независимый аудит данных и документации — PASS. Архитектурное решение — отдельная причинная карта около +180 с; она будет относиться только к новой выборке, поскольку включённый профиль может изменить фазу исполнения.

Runner `/private/tmp/od_runner_fpsr_baseline`, SHA-256 `5481d675314a841e04ae14cef869fd57b01cb9d6b9d5d636edda217911aa924e`, PID 4229, UID 501, nice −5; профиль, PC-map и SlowProfile выключены. Сохранённый manifest production source совпадает с текущим, кроме `#[cfg(test)]` файла `turbo/tests.rs`. Object cap 600 с, Background cap 600 с, global cap 2400 с, safety budget 3000000000000. Sample запускается по наблюдению завершённого LF; wrapper завершился с кодом 1 после ожидаемого SIGTERM runner (−15), а не естественного завершения бенчмарка. Фоновый `fseventsd` занимал около 87% CPU до и 85% после; температуры не контролировались. Профилирование меняет время прохода; полная длительность Background и Geekbench score не измерялись.

Firmware SHA `3e5c0db8bd22ff41da28ee4cc5aa5b639da4e34f43c92431b520b7826c9e7887`, rootfs `a012fe776c4889069061d895f49ec1203655778513c60930bf0b87e01fa4c86d`, kernel `14159c607ad9762133db41e479dafecde1d6a5fe715a8d65d292a3262e4b6bed`, initrd `18050198f6ac9df563c293df475a70fe1e704f6e6a8f42717e456789189bc2a6`. Watcher SHA `f373569324b422bfbdd3df9a338ac4aff0c80b474d7d568b10e4e7ccd9928079`, analyzer SHA `5ef17f8b284b28d5d38b1ffe64df0d768abecf142138ae400b2e899cdab77f5d`.

Команда запуска:

```sh
sudo -n nice -n -5 su senya -c 'unset OD_FPSR_MICRO_DIAG OD_TURBO_PC_MAP_OUT OD_TURBO_PC_DETAIL_RIP OD_BACKGROUND_PC_TRIGGER OD_BACKGROUND_PC_DETAIL_TARGET OD_BACKGROUND_PC_SNAPSHOT_OUT OD_BACKGROUND_PC_REQUEST_FD; OD_SECTION_RUNNER=/private/tmp/od_runner_fpsr_baseline python3 tools/bench/debian_bench.py --runner tools/bench/background_phase_runner.py --vcpus 1 --mode geekbench --budget 3000000000000 --com1-live'
python3 tools/bench/background_phase_analyze.py work/debian-bench/runs/20261212-123816-firmware-geekbench-1vcpu
```

[Events](data/geekbench-background-phase-123816-events.jsonl) SHA `3c4329307ded3153243c7e6af219f1ae7105db9de150a24b0234dde558a4858b`; [seal](data/geekbench-background-phase-123816-seal.json) SHA `da15e6423cbf76c19dc1f635d909bb81ad65acf42b72ce33ec5d51fae34cfda3`; [полный анализ](data/geekbench-background-phase-123816-analysis.txt) SHA `3216bc55e2cf5e782974b5db5a285eee32318e393e0adcd3548e9d1a7481bebb`. Исходные sample и COM1 сохранены в каталоге run; seal связывает их хеши и PID с событиями.
