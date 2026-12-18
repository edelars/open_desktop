# Object Detection: векторный PADDD Turbo (2026-12-11)

## Замер

На [прежнем стенде](GEEKBENCH_ASSET_DIVSS_2026-12-11.md) сравнивался наблюдаемый интервал от COM1 `Running Object Detection` до общего бюджета 900 млрд гостевых инструкций, не полная секция и не результат Geekbench. Все запуски: Apple M3 Max, macOS 26.7.1 arm64, Debian guest, 1 vCPU, 4096 MiB, NVMe write cache, release `s8-20-nvme-fixture`, обычный пользователь и runner nice −5; без `--turbo-profile`, sample, PC map и detail. Монитор опрашивал COM1 каждые 100 мс и ограничивал секцию 180 с либо останавливал на Background Blur. Во всех случаях budget exit 5, `completed=false`, retired 899 999 998 944, последний маркер — Object Detection. Порядок запусков: после/до, до/после, после/до.

| Пара | До, с | После, с |
|---|---:|---:|
| 1 | 119.337 | 104.659 |
| 2 | 118.320 | 103.845 |
| 3 | 117.820 | 102.709 |
| Медиана | 118.320 | 103.845 |

Медиана наблюдаемого интервала COM1 → общий бюджет сократилась на 12.23%; диапазоны — 117.820–119.337 и 102.709–104.659 с. На маркере не был зафиксирован retired, поэтому равный общий бюджет не доказывает равный объём работы внутри Object: это описательное сравнение интервалов, а не подтверждённое ускорение Object. В тех же парах медиана `summary.host_wall_seconds` от запуска до общего бюджета 1185.366 → 1147.155 с (−3.22%); все шесть имеют одинаковый общий retired и наблюдаемое конечное состояние, но это сравнение всего префикса, не отдельной секции; конечный JSON не является полным хешем состояния CPU и RAM. Max RSS 4 703 895 552–4 746 149 888 байт, существенного направленного изменения по этим трём парам не установлено. Результат не распространяется на полную Object Detection, другие секции или SMP. [Точные значения и локальные run IDs](data/geekbench-object-paddd-20261211.txt).

Для повтора задать `OD_SECTION_RUNNER` абсолютным путём к нужному release-бинарнику и запустить от обычного пользователя с nice −5:

```sh
python3 tools/bench/debian_bench.py --runner docs/reports/data/geekbench-object-paddd-monitor.py \
  --vcpus 1 --mode geekbench --budget 900000000000 --com1-live
```

[Монитор](data/geekbench-object-paddd-monitor.py) проверяет nice runner и отмечает Object, завершает процесс на Background Blur либо после 180 с внутри Object; при таких остановках результат нельзя считать бюджетным. Фактические SHA-256 runner до `c4489ed5d0fe21e65ce26ae21bf5d15219a95c3adb7295a72f6747126ed25e86`, после `ea7c1978fa80c298ca28cd2494078a9820497b232f1104e20d7626f2282ef702`. В `summary.json` хеш `runner` относится к исходному временному monitor-wrapper `bd867978a54bc8e7f40ab602528b4b6a374a003b27f957907523562160737711` (см. фактический summary), а `profile=debug` — эвристика его пути, не профиль фактического runner. База Git HEAD `a3d4e6cd6d83217511d8d014c96fc42ed1a9e28b` имела незакоммиченные изменения; candidate source manifest 935 Rust/Cargo файлов `work/debian-bench/object-paddd-source-manifest.txt`, SHA-256 `4b767f2e2e53de4dd04f3eacf98fa8baab8a8df4a738ac1223fa2212b775eb2c`. Baseline manifest `work/debian-bench/turbo-pc-detail-source-manifest.txt`, SHA-256 `bb97b04a766f7ac44fd8df20c343543bcf6e6baebd38323cbe5053cd6432804a`.

## Обоснование и корректность

[Ограниченный профиль и карта](GEEKBENCH_OBJECT_PC_MAP_2026-12-11.md) локализовали JIT-блок с регистровым PADDD; ownership host emission region не означает точную стоимость отдельной гостевой инструкции. Narrow `PadddRegister` направлен в уже существующий `Vector(VecKind::Op(Add, 2), Register)`: ARM64 ADD .4S складывает четыре 32-битных элемента с wrap. Старый отдельный scalar GPR путь удалён; memory/AVX формы не расширены. Это общий JIT путь для разрешённой инструкции, без зависимости от гостевой программы.

Directed tests декодируют реальные байты `66 0f fe`, проверяют границы lane, перенос и wrap, alias, высокие XMM, dirty-home producer/consumer, сохранение nondefault MXCSR/sticky, CPL0/CPL3 × Relaxed/TSO, budget 1 и 2 с native retirement, а также CR0.TS/EM и CR4.OSFXSR gates сравнением полного состояния с общим шагом. Независимое Sol/high code review принято без замечаний. Проверки workspace и окончательное ревью фиксируются ниже.

Проверки прошли: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline`, directed `paddd_narrow_register` (2 tests), `cargo test -p od-machine --lib --offline -- turbo::` (436 passed, 9 ignored), `python3 tools/check_layout.py`, `git diff --check`; `graphify update .` завершён после изменений кода. Workspace check выводит существующие предупреждения компилятора.
