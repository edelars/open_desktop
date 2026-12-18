# Object Remover: synthetic screen удаления первой очистки FPSR

Prototype расширял ранее принятый путь legacy Packed32 Add/Mul на Packed32 Sub и Scalar32 Add/Mul/Sub, register и memory: удалена только первая из двух очисток host FPSR; вторая по-прежнему очищает статус после анализа операндов до арифметики. VEX, double, Min/Max, Div и прочие формы не включены. Directed differential, scope и независимое scoped review Sol — PASS. Измерение ниже не устанавливает скорость VM, всей секции или Geekbench score.

Собственный synthetic fixture — сумма квадратов разностей двух массивов; 16 групп по две MOVUPS и SUBPS/MULPS/ADDPS и четыре группы MOVSS/SUBSS memory/MULSS/ADDSS, 99 инструкций цикла на итерацию. Разности `[1,-2,3,-1]`; независимый integer oracle проверяет вектор `[1600000,6400000,14400000,1600000]` и scalar `400000` при N=100000. До запуска задан порядок A/B/B/A, warm gate ≥5% по медиане, обе пары положительны, разность медиан больше размахов обеих групп, интервалы не пересекаются и полная parity работы. Cold и warm отдельно; исходное состояние сброшено, HLT — единственный general step. Значения не отбрасывались.

| Проход | Cold, мс | Warm, мс |
|---|---:|---:|
| A1 | 107,982125 | 83,585833 |
| B1 | 101,847042 | 75,638334 |
| B2 | 75,982458 | 75,834833 |
| A2 | 84,498625 | 83,798417 |

Warm медианы 83,692125 → 75,7365835 мс (−9,50572291%); пары −9,50818903% и −9,50326305%, разница медиан 7,9555415 мс > размахов A 0,212584 и B 0,196499 мс, диапазоны разделены. Gate выполнен. Cold медианы 96,240375 → 88,914750 мс, но значительный разброс и перекрывающиеся диапазоны не подтверждают cold benefit. Все четыре процесса подтвердили UID 501/nice −5, SHA, 9900003 instructions и 9900002 turbo retired, равенство состояния cold/warm и oracle. Независимый raw audit Sol — PASS.

Release test executables построены последовательно в одной отдельной копии из одинаковых исходников и fixture; два 942-entry source manifests проверены до/после каждой сборки и отличаются только JIT. Сборка обоих: `cargo test -p od-machine --lib --release --offline --no-run --message-format=json`; до начала серии проверены SHA и отсутствие конкурирующих VM/сборок/активного graph update. Host Apple M3 Max, 36 GiB, macOS 26.7.1 build 25G241, rustc 1.99.0/LLVM 23.1.1; fseventsd до/после 85,8%/82,8% одного ядра, температура не контролировалась. [Raw A1](data/geekbench-remover-fpsr-a1.txt), [B1](data/geekbench-remover-fpsr-b1.txt), [B2](data/geekbench-remover-fpsr-b2.txt), [A2](data/geekbench-remover-fpsr-a2.txt), [summary](data/geekbench-remover-fpsr-summary.txt), [source A](data/geekbench-remover-fpsr-A-sources.sha256), [source B](data/geekbench-remover-fpsr-B-sources.sha256), [build proof](data/geekbench-remover-fpsr-build-proof.json), [exec wrapper](data/geekbench-remover-fpsr-exec.py.txt). Проверенный [production patch A→B](data/geekbench-remover-fpsr-production.patch) SHA `01a1edd05f7205e99f4314e072dbe99a57394f16263caecede06c9cf7437abe5`; обратное и прямое применение проверены на отдельной копии JIT. Для воспроизведения получить ту же копию по manifests, собрать A и B последовательно в одном пути с указанной командой, проверяя manifest до/после каждой сборки; запускать сохранённый exec wrapper через `sudo -n nice -n -5 su senya -c 'python3 -u EXEC BINARY SHA'`, по A/B/B/A.

## Заранее заданный ограниченный VM gate

Только при отдельном разрешении — Object Remover LF → requested budget `1409510102652`, первый A определяет actual final retired. Один vCPU, sequential A/B/B/A, максимум четыре, без PC-map/profile/sampling, UID 501/nice −5. После A1/B1 улучшение <5% — STOP. Для завершённой серии требуются ≥5% по медиане, обе прямые пары положительны, разница медиан больше размахов обеих групп, непересекающиеся диапазоны и полная parity: actual F, все LF offset/retired, marker/delta, COM1 live/console/bin, normalized stdout/stderr, natural exit 5, одинаковые SHA guest inputs между run и SHA соответствующего runner A/B до и после каждого запуска. Ошибка или расхождение — STOP. До каждого прохода проверять guest input SHA, runner/wrapper SHA, диск, фон и отсутствие конкурирующих сборок/VM. Это ранний prefix, не вся секция и не score; Протокол зафиксирован до VM-замеров; фактический результат приведён ниже.

## Первая ограниченная VM-пара: STOP

A1 run `20261213-042045-firmware-geekbench-1vcpu` дал 60,010426125 с, B1 `20261213-053003-firmware-geekbench-1vcpu` — 58,170388959 с (−3,0661958%). Заранее заданный порог 5% для первой пары не пройден: **STOP**, B2/A2 не запускались. Пара не доказывает ускорение; production predicate восстановлен к baseline. Это Object Remover LF → budget, не вся секция и не score.

В обоих run естественный exit 5 `BudgetExhausted`, marker LF offset 31444 retired 1401975847073, actual F 1409510101234, delta 7534254161. Все 467 LF offset/retired и normalized stdout совпали; COM1 live/bin/console в обоих run идентичны SHA `bb3b77198a10c934cd48b198cd468172d041e57c46fc11351c80ed8bfb63b8a5`, stderr пуст. A PID 77967 и B PID 15962 имели UID 501/nice −5; SHA соответствующих runner до/после совпали: A `4a0ed10d554d47864075927781e9bd9852f821d18a9d8a376659216b80a06ad7`, B `0d8021b4844c1d679101351b0b40e5229f9e8d596f1eb20468bf3720574db76a`. Guest inputs проверены перед обоими; wrapper SHA `d7a1eaa394a89fac87009018784f0ca63b60525bd1b6e7d03ba9049d3c173193`; fseventsd до A/B ~99%/~87% ядра, температура не контролировалась. `summary.runner.profile=debug` относится к wrapper; оба runner release. Seal и повторное чтение прошли; [A manifest](data/geekbench-remover-fpsr-vm-a1-com1-lf-manifest.json), [B manifest](data/geekbench-remover-fpsr-vm-b1-com1-lf-manifest.json), рядом компактные LF trace, runner proof и section observation. Полные COM1, stdout и диски остаются локально; независимый raw audit Sol — PASS, обязательный STOP подтверждён.

Для воспроизведения B из восстановленного A применить [production patch](data/geekbench-remover-fpsr-production.patch) и [test patch](data/geekbench-remover-fpsr-test.patch) к отдельной копии, затем сверить [B source manifest](data/geekbench-remover-fpsr-B-sources.sha256). Направленные семантические тесты и fixture сохранены; test patch изменяет только ожидания scope для prototype.

<a id="or18"></a>

## Повторная проверка SUBPS после BG16, 15 декабря

[Профиль Object Remover](GEEKBENCH_OBJECT_REMOVER_PC60_2026-12-13.md)
выделил пять смежных блоков. Статическая привязка указывает на частые
SUBPS рядом с ADDPS и MULPS, с оговорками о соответствии гостевых адресов.
В [OR18](data/geekbench-or18.patch) для legacy SUBPS с регистром и
памятью применяется та же подготовка окружения перед вычислением,
что для [ADDPS и MULPS в BG16](GEEKBENCH_BACKGROUND_PACKED_2026-12-14.md#bg16).
Скалярные операции, VEX и packed double без изменений.

Для пропуска записей нужны FPCR хоста и режим округления гостя,
равные нулю, и отсутствие NaN. В FPSR допустим QC. Если в FPSR
установлен IXC, гостевой PE уже должен быть выставлен. Все остальные
биты FPSR должны быть нулевыми. Проверка результата, возврат к общему
шагу и безусловное восстановление исходных FPCR и FPSR сохраняются.
Имена процессов, гостевые адреса и шаблоны программ не используются.

Sol на первой проверке выявил устаревшее ожидаемое число очисток FPSR
для SUBPS и пример без фактического округления. Оба замечания устранены.
Округление вниз для 1 − 2⁻²⁵ проверяет 0x3f7fffff и PE. Расширены тесты
сохранения состояния хоста, восстановления изменённого XMM и флагов
при повторе, смешанных NaN и поднормальных в Relaxed и TSO.
Повторное ревью патча a1d37d8411c41da22158f2dd7283ecff82e248c3d8346e764da792c2c4dbf24b
прошло. Форматирование проверено. В лабораторной release-сборке OR18
502 теста Turbo прошли, 16 пропущены.

### Короткие измерения OR18

[Протокол](../plans/TURBO_GEEKBENCH.md#object-remover-после-bg16-15-декабря)
и [восемь запусков](data/geekbench-or18-micro.json) на M3 Max с 36 ГиБ,
macOS 26.7.1 arm64, rustc 1.99.0, release с fat LTO. Собрать базу BG16
и отдельную копию с патчем командой
`cargo test -p od-machine --lib --release --offline -j4 --no-run`.
Копии исполняемых файлов test-bg16 и test-or18 поместить в
/private/tmp/od-iret-1214 с [измерителем](data/geekbench-or18-micro.py.txt)
под именем or18-series.py. До запуска fseventsd занимал 80,8% одного ядра,
других VM и сборок не обнаружено. Для каждой сборки подставить её SHA-256.

```sh
sudo -n nice -n -5 su senya -c 'env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya python3 /private/tmp/od-iret-1214/or18-series.py --base-sha 9fdac15a6d74afb3310a02135c5cd3f8306785aa032d623f4d9e620b7692f824 --candidate-sha 88357d1e11f6e181ac0f7a9a9e468c3d0a2083f80a9ee1d7c452fb57bdd0768f'
```

Медианы в мс, порядок ABBA. Изменение по прогретому времени.

| Серия | Холодный BG16 → OR18 | Прогретый BG16 → OR18 | Изменение |
|---|---:|---:|---:|
| 1 | 76,988 → 67,621 | 75,996 → 66,896 | −11,97% |
| 2 | 76,563 → 67,652 | 76,218 → 66,816 | −12,34% |
| Обе | 76,633 → 67,652 | 76,133 → 66,817 | −12,24% |

Все пары на прогретом кеше быстрее, диапазоны раздельны, разность
медиан превышает оба размаха в каждой серии и в объединении.
Sol независимо проверил журналы, SHA и восемь разных PID с UID/eUID
501 и nice −5. В каждом запуске неизменённый тест суммы квадратов
разностей выполнял 100 000 итераций, 9 900 003 инструкции, из них
9 900 002 в Turbo. В обоих режимах общий шаг только для HLT.
Эти данные достаточны для проверки в Debian.

<a id="or18-vm"></a>

### OR18 в Debian

Проверена [серия ABBA](data/geekbench-or18-vm.json) с одним vCPU,
4 ГиБ памяти, unified, без профилирования и параллельных VM или сборок.
На том же хосте обе версии собраны из отдельных копий исходников через
`cargo build --release --offline -j3 -p od-runner --features s8-20-nvme-fixture`.
A соответствует BG16, B включает только патч OR18 поверх этой базы.
Перед запусками fseventsd занимал 86,1–99,6% одного ядра. Температура
не контролировалась.

| Трасса | ID UTC | PID | От Object Remover до бюджета, с | Пик RSS, байт |
|---|---|---:|---:|---:|
| [A1](data/geekbench-or18-a1-trace.txt) | 20261215-071436 | 84113 | 46,179174917 | 4 753 489 920 |
| [B1](data/geekbench-or18-b1-trace.txt) | 20261215-075920 | 6984 | 39,941343375 | 4 747 952 128 |
| [B2](data/geekbench-or18-b2-trace.txt) | 20261215-084327 | 29873 | 40,042179625 | 4 746 477 568 |
| [A2](data/geekbench-or18-a2-trace.txt) | 20261215-092732 | 52109 | 46,204121333 | 4 745 428 992 |

Медиана 46,191648125 → 39,991761500 с, **−13,42%**. Пары −13,51%
и −13,34%. Разница 6,200 с превышает размахи 0,025 и 0,101 с,
диапазоны разделены. Сравнение относится к первым 7 696 484 004
инструкциям в секции. Время полного Object Remover и баллы не измерялись.
В четырёх VM совпали все 467 пар смещений LF и retired, включая
1 401 813 617 232 на входе и итоговый счётчик 1 409 510 101 236
на выходе по бюджету. Во всех случаях native exit 5 BudgetExhausted,
UID 501, nice −5, идентичные COM1, нормализованный stdout, пустой stderr.
Сверены SHA гостевых входов и каждой сборки до и после запуска.

Дополнительно на том же пути Asset Compression занял 453,651 → 422,773 с
по медиане (−6,81%). От начала File Compression до бюджета получено
2 646,464 → 2 610,585 с (−1,36%). Это сопутствующие наблюдения,
критерий переноса задан только для начала Object Remover.

Для воспроизведения сохранить [аудитор](data/geekbench-or18-audit.py.txt)
как or18-audit.py в лабораторном каталоге. Повторить команду для
runner-BG16, runner-OR18, runner-OR18, runner-BG16 по порядку. До
каждого прогона сверить SHA и отсутствие конкурирующих VM и сборок.
После каждого прогона передать аудитору все накопленные ID и SHA-256
своей сборки B. На первом расхождении или STOP остановить серию.
Ниже приведены запуск A и заключительная проверка исходной серии.

```sh
sudo -n nice -n -5 su senya -c 'env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya OD_BACKGROUND_LF_SECTION=object_remover OD_SECTION_RUNNER=/private/tmp/od-iret-1214/runner-BG16 python3 tools/bench/debian_bench.py --runner tools/bench/background_lf_runner.py --vcpus 1 --mode geekbench --budget 1409510102652 --com1-live'
python3 /private/tmp/od-iret-1214/or18-audit.py --seal --candidate-sha 5387ecef3c233739b5df5081ea1a4a7db5a7610626ef2a9774056e7c00e0d00e 20261215-071436 20261215-075920 20261215-084327 20261215-092732
```

### Перенос OR18 и проверки

Sol независимо пересчитал интервалы, проверил журнал и паритет четырёх
VM, затем сверил рабочие исходники с патчем и лабораторными копиями.
Повторное ревью без замечаний. При ревью SHA rootfs взят из проверки
перед запусками. Для сравнения использованы только указанные артефакты.
Равенство всего состояния памяти VM отдельно не проверялось.

В рабочем дереве обновлены только jit.rs и tests.rs в turbo.
Оба файла побайтно совпали с лабораторными после переноса.
Проверены форматирование, все цели workspace, сборка release runner,
структура проекта и ссылки. В каждой из двух отладочных конфигураций
Turbo прошли 502 теста, 16 пропущены. Компилятор выдал предупреждения
в других участках. Выполнен graphify update.

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --offline -j4
cargo test -j4 --offline -p od-machine --lib turbo:: -- --test-threads=1
cargo test -j4 --offline -p od-machine --lib --features s8-20-nvme-fixture turbo:: -- --test-threads=1
cargo build --release -p od-runner --features s8-20-nvme-fixture -j3 --offline
```

SHA-256 рабочего runner после переноса
`469b44769163461aa5a13864910dd17de72a933159af0ca5ecec6a3578eae35d`.
Он отличается от лабораторного runner-OR18
`5387ecef3c233739b5df5081ea1a4a7db5a7610626ef2a9774056e7c00e0d00e`.
Сравнение скорости выше выполнено в отдельных лабораторных сборках.

В 299e56a закреплён отдельный [анализатор границ COM1](../testing/DEBIAN_BENCH.md#проверка-границ-секции-по-com1).
При ревью устранены ложная граница по одиночному CR и принятие смены
режима после маркера. Прошли 8 тестов. Повторный анализ восьми ранее
записанных трасс BG16 и OR18 сохранил результаты. В 0e949b0 отдельно
зафиксированы только подготовка FP для legacy ADDPS, MULPS, SUBPS,
три направленных теста и контракт. Проверка этого среза поверх 299e56a
без остальных локальных изменений прошла в отдельной копии. Форматирование
чистое, 421 тест Turbo прошёл, 9 пропущены. Тесты структуры машинного
кода требуют отдельного API, который в этот коммит не входит.
