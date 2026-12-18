# Horizon Detection: причинная PC-map выборка +60 с

Run `20261212-191310-firmware-geekbench-1vcpu` остановлен после `snapshot_ready`, runner завершён SIGTERM −15. Strict replay проверил sample, карту, оба sidecar и финальный COM1: **3050 из 3054** отсчётов главного потока атрибутированы владельцам, ambiguous 0, unknown или named 4. Это распределение stack sample, а не доля времени CPU или измерение скорости; полный Horizon и Geekbench не выполнялись.

| Гостевой диапазон, полуинтервал | Publication seq/gen | Отсчёты из 3054 |
|---|---:|---:|
| `0x56249d8312c0..0x56249d83132e` | 6775618/47 | 2029 (66,44%) |
| `0x56249d8312ad..0x56249d83132e` | 6775616/47 | 680 (22,27%) |
| `0x56249d830dfa..0x56249d830e25` | 6775609/47 | 170 (5,57%) |
| `0x56249d830e58..0x56249d830ed5` | 6775614/47 | 164 (5,37%) |

Pre и post ограничивают всю выборку одной шкалой PcMap: marker Horizon LF offset 31418, retired 1334771155416; pre +55,017683541 с, retired 1344270383628; post +64,553116958 с, retired 1345220857754. Pre seq/gen 6775816/47 совпадают с post; проверяется стабильность владельцев в причинном интервале. Object→Background наблюдалось 251,644853666 с, Background→Horizon 2487,668342084 с. Профиль и фон меняют исполнение, поэтому это диагностические интервалы.

При **не подтверждённом для этого run** load bias `0x56249d200000` два главных интервала соответствуют локальному ELF `geekbench_x86_64` VMA `0x6312ad..0x63132e`, функции `rotate_partial_reference`: byte loads, `CVTSI2SS`, scalar `SUBSS/MULSS/ADDSS/MINSS/MAXSS` и `CVTTSS2SI`. [Локальный disassembly](data/geekbench-horizon-pc60-elf-screen.txt) — только гипотеза: guest maps и runtime bytes здесь не проверялись, распределение внутри JIT-блоков не установлено. SHA локального ELF `b5e4ca20ed954cd8fc88a9225c74e3fc30ff5fca16aba2447d73af406123e6fa`.

Runner SHA `ec8b5eabe8027246fbb68d027cb68d8257066e6ffdbed4940d099a61f0e30f57`, PID 54085, UID 501/nice −5; [942-source manifest](data/geekbench-horizon-pc60-sources.sha256) SHA `d419078920abd5890e2c3f8b957f737e8fcac17bc68a07adc81780cc8c94d171`, все записи проверены после release-сборки с `s8-20-nvme-fixture`. Watcher SHA `1d24a0a7e8a8e6f2c30fb99c0fe076af79f0007bc892127940e188e32fe37cbb`, strict parser SHA `24339a9acfe4dfebac34026e22b4867d5429f3753976ac795f6eb748e19786bd`. Стенд Apple M3 Max, macOS 26.7.1 ARM64; перед запуском четыре [guest SHA проверены](data/geekbench-horizon-pc60-guest-verify.txt), `fseventsd` занимал около 86,5% ядра, после — 89,8%; температура не контролировалась. Один vCPU, budget 3 трлн, Object/Background/Horizon/global caps 600/3600/180/5400 с, profile и PC-map включены, detail выключен. Wrapper вернул 143 после намеренного SIGTERM, `completed=false`.

```sh
sudo -n nice -n -5 su senya -c 'unset OD_BACKGROUND_PC_TRIGGER OD_BACKGROUND_PC_DETAIL_TARGET OD_TURBO_PC_DETAIL_RIP OD_COM1_LF_TRACE_OUT OD_BACKGROUND_SLOW_WINDOW_OUT; OD_BACKGROUND_PC_SECTION=horizon OD_BACKGROUND_PC_WALL_OFFSET=60 OD_SECTION_RUNNER=/private/tmp/od_runner_horizon_pc60 OD_PC_SNAPSHOT_SOURCE_MANIFEST=/private/tmp/od-horizon-pc-sources.sha256 python3 tools/bench/debian_bench.py --runner tools/bench/background_pc_snapshot_runner.py --vcpus 1 --mode geekbench --budget 3000000000000 --com1-live --turbo-profile'
python3 tools/bench/turbo_pc_map.py work/debian-bench/runs/20261212-191310-firmware-geekbench-1vcpu/background-pc.map work/debian-bench/runs/20261212-191310-firmware-geekbench-1vcpu/background-pc-sample.txt work/debian-bench/runs/20261212-191310-firmware-geekbench-1vcpu/background-pc-bounds.json --strict-provenance
```

Sample SHA `f937b20ff7f65b688fc6daa4d02664fa6e3f4976c26b92b17d7ae310be173604`, map SHA `038191fb54d999241992c4462c3e3992ea2f5063bc4b908686e0e03ebde77a3b`, COM1 SHA `93af491a61dda23c8423f2f412b02791ca4caec6ed3dad1b7bb908c7659ef15e`. [Bounds](data/geekbench-horizon-pc60-bounds.json), [pre](data/geekbench-horizon-pc60.pre), [ready](data/geekbench-horizon-pc60.ready), [полный replay](data/geekbench-horizon-pc60-correlation.txt), [observation](data/geekbench-horizon-pc60-observation.txt); полный map/sample/COM1 сохранены в каталоге run. Независимый аудит данных Sol — PASS.
