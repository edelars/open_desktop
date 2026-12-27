# Замер скорости на образе Debian с Geekbench и fio

Образ firmware — один GPT-диск с FAT32 ESP и ext4-разделом минимального Debian,
Geekbench 6 и fio. Для `linux-direct` отдельно сохраняется исходный ext4 `rootfs.raw`.
Режим выбирается
ключом командной строки ядра (`od.nonce=bench-geekbench` или `od.nonce=bench-disk`),
поэтому один и тот же образ служит и для CPU-теста, и для теста диска. Результаты
печатаются в COM1 гостя и сохраняются раннером в `stop.com1_text` отчёта JSON.

Для firmware с parallel unified executor новый native default — quantum 65536 только при 4 vCPU; для 2/3 vCPU — 4096. `OD_WINDOWS_2P_QUANTUM=4096` или `65536` явно задаёт значение в окружении native runner; старые сборки сохраняют прежний default. Это отдельная настройка от `linux-direct --quantum`. [Измерения и ограничения](../reports/GEEKBENCH_SMP_SINGLE_2026-12-13.md#fixed-work-контроль-quantum-и-границы-нового-default).

## Проверка границ секции по COM1

[Анализатор](../../tools/bench/com1_lf_interval.py) читает уже записанную
трассу com1-lf-v1. Для заданного маркера он возвращает число гостевых
инструкций и время от завершающего LF до выхода по бюджету. Маркер
должен встретиться один раз как целая строка с LF или CRLF. Одиночный
CR внутри строки не открывает новый маркер. Следующий Running или
заголовок Single-Core либо Multi-Core после маркера делает интервал
непригодным для оценки одной секции.

Передать каталог запуска, `--runner-sha256`, `--budget`, `--final-retired`
и `--marker` с точными ведущими пробелами. При первой проверке `--seal`
создаёт com1-lf-manifest.json без перезаписи. Последующие проверки без
этого флага сверяют хеши шести файлов. Для сравнения нескольких запусков
дополнительно сверять входы VM и все пары смещения LF и счётчика retired.

[Тесты](../../tools/bench/test_com1_lf_interval.py) запускаются из корня
проекта через `python3 -m unittest discover -s tools/bench -p 'test_com1_lf_interval.py'`.

## Версии и происхождение

| Что | Версия | Откуда |
|---|---|---|
| База | Debian 13.7 (trixie) | `iso/debian-13.7.0-amd64-netinst.iso` (sha256 `a7ef94ac…`), пул ISO |
| Ядро | 6.12.117-1 (`linux-image-amd64`) | зеркало Debian; хеш и версия — в `manifest.json` |
| fio | 3.39-1 | пакет Debian |
| initramfs-tools | 0.148.4 | пакет Debian |
| Geekbench | 6.3.0 | `/opt/geekbench` из образа `davidsarkany/geekbench@sha256:7b7688…`, sha256 бинарей — в `manifest.json` |
| Сборщик | `debian:13` (linux/amd64; мультиарх-манифест на 2026-12-07 — `sha256:3cda3c…`) | Docker |

Geekbench не входит в Git: его файлы лежат только в `work/debian-bench/geekbench/`.
Базовый Debian ставится `debootstrap` из пула netinst ISO; ядро, fio и
initramfs-tools берутся с `deb.debian.org` (в пуле netinst их нет).

### Payload Geekbench 6

`make_debian_bench.py` не скачивает Geekbench сам. Один раз его извлекают из
закреплённого неофициального образа:

```sh
docker pull --platform linux/amd64 davidsarkany/geekbench@sha256:7b7688c7bc6676212d0a6102ff88d188b7c3669afaf78a9b2d67f41f0a433ff7
id=$(docker create --platform linux/amd64 davidsarkany/geekbench@sha256:7b7688c7bc6676212d0a6102ff88d188b7c3669afaf78a9b2d67f41f0a433ff7)
docker export "$id" -o /tmp/geekbench.tar
bsdtar -xf /tmp/geekbench.tar -C /tmp opt/geekbench
mv /tmp/opt/geekbench work/debian-bench/geekbench
docker rm "$id"
```

В каталоге: `geekbench6`, `geekbench_x86_64`, `geekbench_avx2`,
`geekbench.plar` и `geekbench-workload.plar` (Geekbench 6.3.0). SHA-256
бинарей и workload записываются в `manifest.json` при сборке.

## Сборка образа

```sh
python3 tools/build/make_debian_bench.py
```

`--manifest-only` пересобирает `manifest.json` из уже готовых артефактов, не запуская контейнер;
после смены схемы образа сначала выполните обычную сборку, чтобы получить
`firmware-disk.raw` и `firmware-disk-layout.json`.

Режим `geekbench-map` — короткая диагностика загрузки ELF, не замер. Чтобы
сохранить обычный образ, собирайте его в отдельный каталог и указывайте тот же
каталог раннеру:

```sh
python3 tools/build/make_debian_bench.py --out work/debian-bench/out-geekbench-map
python3 tools/bench/debian_bench.py --artifacts-dir work/debian-bench/out-geekbench-map \
  --vcpus 4 --mode geekbench-map
```

Он использует тот же firmware/unified запуск с четырьмя vCPU и запускает
`setarch --addr-no-randomize ./geekbench6 --cpu`. Пакет `util-linux` с
[`/usr/bin/setarch`](https://packages.debian.org/trixie/amd64/util-linux/filelist)
входит в текущий диагностический образ, а сборка проверяет наличие этого файла.
Гостевой скрипт до 10 секунд ищет точный
процесс `/opt/geekbench/geekbench_x86_64`, печатает в COM1 строку `ELF_MAP` с
PID, диапазоном `start`–`end`, правами, offset `00000000` и точным путём из
`/proc/<pid>/maps`; строка также содержит `/proc/<pid>/personality` и метку
`launch=setarch-addr-no-randomize`. Host parser принимает запись только когда
в personality установлен `ADDR_NO_RANDOMIZE`; map run считается успешным только
при прошедшей проверку записи. Из-за принудительно отключённого
ASLR этот режим только диагностический: его запуск и команда не являются
валидным score run. Затем скрипт
посылает Geekbench `TERM` и завершает оболочку. Если процесс или такое
отображение не найдены, строка содержит причину и статус диагностики ненулевой.
Это не ждёт секции Geekbench, не отправляет результат на сайт и не создаёт
оценку производительности. Режим требует ровно четыре vCPU и ограничен гостевым
бюджетом в 20 миллиардов инструкций. Host timeout здесь не используется, потому
что флаг runner `--stop-on-sigterm` несовместим с firmware diagnostic hook;
сам гостевой probe ждёт целевой процесс не более 10 секунд и завершает его.

`geekbench_x86_64` в текущем payload — PIE (`ET_DYN`); его первый исполняемый
`PT_LOAD` имеет `p_offset=0`, `p_vaddr=0`. Поэтому для строки с offset `00000000`
текущий load bias равен адресу начала отображения. Probe ставит
`ADDR_NO_RANDOMIZE` только для запущенного процесса и его потомков; один захват
ещё не доказывает стабильность адреса между загрузками. Перед применением
`load_bias` из `geekbench-map` в отдельном `--rip-hit-spec` запуске требуется
повторить map probe и подтвердить тот же bias, а hit run должен запускать
Geekbench той же `setarch` command. Если bias различается, для второго запуска
нужен новый spec из его собственного mapping. В `--rip-hit-spec` поле
`elf_vaddr` — виртуальный адрес инструкции
в ELF (координата `PT_LOAD.p_vaddr`), а runtime guest RIP вычисляется как
`load_bias + elf_vaddr`.

Режим `geekbench-rip-hit` предназначен для диагностики. Нужны свежий
`--rip-hit-spec`, 4 vCPU и загрузка через firmware. Образ должен содержать
обновлённый [сценарий запуска](../../tools/build/make_debian_bench.py).
Старая версия запрашивала доступный только в Pro режим `--multi-core`.
В госте выполняется `setarch --addr-no-randomize ./geekbench6 --cpu`
внутри `unshare --net`. Сначала идёт однопоточный набор.

По SHA-256 из spec [раннер стенда](../../tools/bench/debian_bench.py)
выбирает в `manifest.json` ровно одну из двух записей
`geekbench.x86_64_sha256` или `geekbench.avx2_sha256`.
Гость проверяет хеш файла и ищет точный
путь `/opt/geekbench/geekbench_x86_64` либо `/opt/geekbench/geekbench_avx2`.
При неверном хеше запуск отменяется. Проверка `ELF_MAP` требует совпадения
пути, начального адреса отображения с нулевым смещением и флага отключения
ASLR в personality. При несовпадении адреса с load bias процесс останавливается.

С 27 декабря [профиль Windows](../decisions/ADR-0013-windows-cpu-profile.md#a74-windows)
объявляет AVX2 и AVX-VNNI также при запуске Debian с `--guest windows`.
Выбор ELF зависит от гостевой программы. Сверяйте имя и SHA-256 с её
фактическим выбором. Для `geekbench_avx2`, как в экспериментальной
сборке J, копируйте в новый каталог запуска
[список адресов AVX2](../reports/data/avx-a73-rip-hit-avx2.json)
вместо списка для x86_64 ниже. Для короткой проверки запуска есть
[отдельный список со входом ELF](../reports/data/avx-a73-entry-avx2.json).
Успешный вход в ELF сам по себе не подтверждает выбор ветки AVX-VNNI.

Для [проверки сбоя Ray Tracer](../KNOWN_ISSUES.md#issue-914) используйте
[отдельный список адресов](../reports/data/avx-a73-ray-rip-hit.json)
с тем же хешем ELF и адресом загрузки. Сопоставьте число проверок
`device-check-isa` с исходами `device-isa-ok` и `device-isa-error`.
Проверьте попадания в `buffer-null-geometry`, `buffer-return-zero`
и `mesh-store-x`. Счётчик записи растёт после успешного исполнения.
При ошибке страницы на первой записи он может остаться нулевым.
В случае аварии сверяйте журнал ядра с PID из `ELF_MAP`, последним
разделом полного журнала и статусом гостевого скрипта. Очередь COM1
может задержать очередное уведомление о ходе теста.

Для завершённой диагностики требуется последовательность
`Multi-Core` → `Running Object Detection` → `Running Background Blur`.
Одноимённые строки из Single-Core пропускаются.

Во время ожидания гость раз в секунду гостевого времени проверяет
последнюю секцию в журнале и при изменении печатает `RIP_HIT_PROGRESS`
в `com1-live.txt`. Число проверок ограничено 36 000. Быстрые смены
секций могут попасть в один интервал опроса. Для решения об остановке
гость проверяет полную последовательность в журнале, затем выводит
весь журнал и итоговый `RIP_HIT_STOP`. Ошибка чтения журнала завершает
проверку с ошибкой.

Хост проверяет полную последовательность и завершающую отметку
с указанием секции. После обнаружения границы гость останавливает
процесс до завершения Multi-Core набора. Сетевая namespace изоляция
действует только на Geekbench и не даёт отправить оценку даже при пропуске
маркера. Если `unshare --net` не сработает или целевой процесс не появится,
режим завершается ошибкой без запуска Geekbench вне namespace.
Если маркер не появился, отсутствие marker-qualified stop остаётся явным в
summary и не доказывает достижение Object Detection. Default budget — `1e12`,
но приведённая ниже команда явно задаёт `6e12`, чтобы дать Multi-Core Object
Detection больше времени; этот budget не гарантирует остановку до конца
Multi-Core suite. Сетевая изоляция не позволяет загрузить оценку, даже если
маркер пропущен или suite завершилась до budget. Обычная VM не отправляет host
SIGTERM: `--stop-on-sigterm` несовместим с используемым `--msr-unknown gp`.
Бюджетный stop также сохраняет sidecar с теми попаданиями, которые успели
retire; результат не объявляется benchmark completion. `rip-hits.json` с
`capture_status=not_observed` означает, что static candidate не был динамически
доказан.

В контрольном профиле ELF `work/debian-bench/geekbench/geekbench_x86_64` имеет SHA-256
`b5e4ca20ed954cd8fc88a9225c74e3fc30ff5fca16aba2447d73af406123e6fa`.
Два map probes подтвердили no-ASLR bias `0x555555400000` для этого payload;
для другого ELF или изменившегося payload сначала повторить mapping probe.
Fallback candidate list ограничен 15 точными PCs (лимит runner — 16):

| ELF VMA | Bytes | Form / symbol |
| --- | --- | --- |
| `0x4f6f1c` | `e83f1e0f00` | call AVXVNNI predicate / `convolution_2d_prepare` |
| `0x4f6f23` | `7444` | AVXVNNI false branch / `convolution_2d_prepare` |
| `0x4f6f69` | `e8721d0f00` | call AVX2 predicate / `convolution_2d_prepare` |
| `0x4f6f70` | `0f8438020000` | AVX2 false branch / `convolution_2d_prepare` |
| `0x4f71ae` | `bf40000000` | row-major handler selection / `convolution_2d_prepare` |
| `0x4f71e4` | `e85797f7ff` | handler constructor call / `convolution_2d_prepare` |
| `0x4f9ec3` | `ffd0` | virtual handler call / `execute_i8` lambda |
| `0x470fec` | `e8af6a0000` | `gemmNT_lowp` wrapper call / row-major handler |
| `0x4780b1` | `e8faeeffff` | naive fallback call / `gemmNT_lowp` |
| `0x4777d0` | `66420f6e543efc` | `movd` / `gemmNT_lowp_naive` loop |
| `0x477804` | `660fd5e2` | `pmullw` / `gemmNT_lowp_naive` loop |
| `0x477811` | `660ffeca` | `paddd` / `gemmNT_lowp_naive` loop |
| `0x47781f` | `660fd5eb` | `pmullw` / `gemmNT_lowp_naive` loop |
| `0x47782c` | `660ffec2` | `paddd` / `gemmNT_lowp_naive` loop |
| `0x477837` | `7597` | loop branch / `gemmNT_lowp_naive` |

Create a unique run directory, then create its exact spec. `elf_vaddr` values in
the JSON are decimal because the runner's JSON field is an unsigned integer;
`load_bias` is decimal for the same reason. The sidecar path is relative to the
spec and uses create-new semantics.

```sh
run="work/debian-bench/runs/geekbench-rip-hit-$(date -u +%Y%m%d-%H%M%S)"
mkdir -p "$run"
elf="$(pwd)/work/debian-bench/geekbench/geekbench_x86_64"
cat > "$run/rip-hit-spec.json" <<EOF
{
  "elf_path": "$elf",
  "elf_sha256": "b5e4ca20ed954cd8fc88a9225c74e3fc30ff5fca16aba2447d73af406123e6fa",
  "load_bias": 93824990838784,
  "output_path": "rip-hits.json",
  "candidates": [
    {"elf_vaddr":5205788,"expected_bytes":"e83f1e0f00","form_tag":"call-avxvnni-predicate","symbol":"convolution_2d_prepare"},
    {"elf_vaddr":5205795,"expected_bytes":"7444","form_tag":"branch-avxvnni-false","symbol":"convolution_2d_prepare"},
    {"elf_vaddr":5205865,"expected_bytes":"e8721d0f00","form_tag":"call-avx2-predicate","symbol":"convolution_2d_prepare"},
    {"elf_vaddr":5205872,"expected_bytes":"0f8438020000","form_tag":"branch-avx2-false","symbol":"convolution_2d_prepare"},
    {"elf_vaddr":5206446,"expected_bytes":"bf40000000","form_tag":"row-major-handler-selection","symbol":"convolution_2d_prepare"},
    {"elf_vaddr":5206500,"expected_bytes":"e85797f7ff","form_tag":"call-row-major-handler-constructor","symbol":"convolution_2d_prepare"},
    {"elf_vaddr":5217987,"expected_bytes":"ffd0","form_tag":"virtual-handler-call","symbol":"execute_i8"},
    {"elf_vaddr":4657132,"expected_bytes":"e8af6a0000","form_tag":"call-gemmNT-lowp","symbol":"WeightsRowMajorHandler_I8::execute_gemmlp_on_weights"},
    {"elf_vaddr":4686001,"expected_bytes":"e8faeeffff","form_tag":"call-gemmNT-lowp-naive","symbol":"gemmNT_lowp"},
    {"elf_vaddr":4683728,"expected_bytes":"66420f6e543efc","form_tag":"movd","symbol":"gemmNT_lowp_naive"},
    {"elf_vaddr":4683780,"expected_bytes":"660fd5e2","form_tag":"pmullw","symbol":"gemmNT_lowp_naive"},
    {"elf_vaddr":4683793,"expected_bytes":"660ffeca","form_tag":"paddd","symbol":"gemmNT_lowp_naive"},
    {"elf_vaddr":4683807,"expected_bytes":"660fd5eb","form_tag":"pmullw","symbol":"gemmNT_lowp_naive"},
    {"elf_vaddr":4683820,"expected_bytes":"660ffec2","form_tag":"paddd","symbol":"gemmNT_lowp_naive"},
    {"elf_vaddr":4683831,"expected_bytes":"7597","form_tag":"jne-loop","symbol":"gemmNT_lowp_naive"}
  ]
}
EOF
python3 tools/build/make_debian_bench.py --out work/debian-bench/out-geekbench-rip-hit-multicore
sudo -n nice -n -5 su senya -c "cd '$(pwd)' && python3 tools/bench/debian_bench.py \
  --artifacts-dir work/debian-bench/out-geekbench-rip-hit-multicore --vcpus 4 \
  --mode geekbench-rip-hit --budget 6000000000000 \
  --rip-hit-spec '$run/rip-hit-spec.json' --out-dir '$run'"
```

Путь spec и output должен быть новым. Скрипт сохраняет `rip-hits.json`,
`console.txt`, stdout/stderr и summary; `rip_hit_stop_marker_reached` отделяет
завершение по маркеру от остановки по бюджету, а
`rip_hit_load_bias_status=verified` подтверждает start mapping в этом запуске.
Итоговый nice процесса после запуска надо подтвердить отдельно. Не трактовать
количество hits как время или ускорение.

### Single-vCPU same-process Background Blur PC snapshot

`geekbench-pc-snapshot` — отдельный диагностический режим для одного
снимка Single-Core и карты публикаций Turbo в том же запуске.
По умолчанию целевая секция — Background Blur. Для Object Remover задайте
`OD_BACKGROUND_PC_SECTION=object_remover` вместе с
`OD_BACKGROUND_PC_WALL_OFFSET=60` в окружении помощника.
Он требует firmware/unified, ровно один vCPU, quantum `65536`, budget
`3e12`, `--turbo-profile`, `--runner tools/bench/background_pc_snapshot_runner.py`,
`OD_SECTION_RUNNER` с фактическим native runner и
`OD_PC_SNAPSHOT_SOURCE_MANIFEST` с его исходными hash inputs. Host wrapper
до boot также требует macOS `/usr/bin/sample`, доступный `sudo` и
`OD_SAMPLE_VIA_SUDO_NICE=1`. Это включает проверенный путь запуска `sample`
через `sudo -n nice -n 0`; отсутствующие prerequisites завершают preflight без VM.

В госте Geekbench 6.3.0 запускается как `unshare --net -- stdbuf -oL -eL
setarch --addr-no-randomize ./geekbench6 --cpu`. Режим сканирует `/proc` на
точный executable `/opt/geekbench/geekbench_x86_64`, пока найденный PID жив,
проверяет его `personality`, executable offset-zero mapping и SHA-256
`/proc/PID/exe`, затем передаёт один `ELF_MAP` в COM1. После этого гостевой
процесс продолжает работу. В стандартном режиме помощник ожидает Background
Blur и создаёт sample и карту публикаций примерно на 315-й секунде этой секции.
Запуск не прекращается на маркере и не пытается загрузить score через сеть.

Host считает PC snapshot пригодным только при совпадении ELF SHA с
`manifest.json`, валидном no-ASLR mapping и проверенном
`background-pc-bounds.json`: observation должен завершиться
`stop_reason=snapshot_ready`, а sample/map/ready/pre файлы должны совпасть с
записанными SHA-256 и runner/source provenance. Это не benchmark completion и
не результат производительности. Сэмпл является host stack profile
`/usr/bin/sample`, а Turbo publication map связывает опубликованные host PCs с
JIT блоками в этом же процессе. Он не доказывает выполнение конкретной
инструкции гостем и не даёт оснований переносить старую гипотезу о `sgemm_avx_common`.

```sh
L="$(pwd)"
python3 tools/build/make_debian_bench.py --out work/debian-bench/out-geekbench-pc-snapshot
run="work/debian-bench/runs/geekbench-pc-snapshot-$(date -u +%Y%m%d-%H%M%S)"
source_manifest="$L/work/debian-bench/pc-snapshot-sources.sha256"
shasum -a 256 "$L/target/release/od-runner" \
  "$L/tools/bench/background_pc_snapshot_runner.py" "$L/tools/bench/turbo_pc_map.py" \
  > "$source_manifest"
sudo -n nice -n -5 su "$USER" -c "cd '$L' && \
  OD_SECTION_RUNNER='$L/target/release/od-runner' \
  OD_PC_SNAPSHOT_SOURCE_MANIFEST='$source_manifest' \
  OD_SAMPLE_VIA_SUDO_NICE=1 \
  python3 tools/bench/debian_bench.py \
    --artifacts-dir work/debian-bench/out-geekbench-pc-snapshot \
    --runner tools/bench/background_pc_snapshot_runner.py \
    --vcpus 1 --mode geekbench-pc-snapshot --budget 3000000000000 \
    --turbo-profile --out-dir '$run'"
```

При `pc_snapshot_usable=true` можно повторно разобрать исходный снимок.
В сборках с `turbo-frame-pointer` адрес JIT может находиться внутри стека.
В таком случае поле `mapped` прямых ветвей в исходном JSON может быть нулём.
Следующая команда считает собственный вес каждого кадра главного потока
за вычетом его непосредственных потомков. Исходный снимок не изменяется.

```sh
python3 -B tools/bench/turbo_pc_map.py "$run/background-pc.map" \
  "$run/background-pc-sample.txt" "$run/background-pc-bounds.json" \
  --strict-provenance --exclusive-main-pcs
```

Без `--exclusive-main-pcs` учитываются только прямые ветви главного потока.
Для Object Remover обязательна проверка `--strict-provenance`.
[Методика и результаты OR19](../reports/GEEKBENCH_OBJECT_REMOVER_OR19_2026-12-25.md).

### Медленные выходы в Single-Core Object Remover

Для измерения времени между выходами из Turbo и следующими входами
используйте отдельный запуск `tools/bench/background_slow_window_runner.py`
с `OD_BACKGROUND_SLOW_SECTION=object_remover` и `OD_SECTION_RUNNER`,
указывающим на release-сборку. Возьмите свежую копию `firmware-disk.raw`
и исходный `seed.nv` от того же образа `geekbench-pc-snapshot`. Этот seed
выбирает в госте изолированный запуск с записью `ELF_MAP`. Передавайте
помощнику аргументы `boot-firmware` с `--com1-live` в новом каталоге.
Нужны один vCPU, unified, обычный пользователь и проверенный nice −5.
Исключите `--turbo-profile`, запись PC map, LF trace и другие профили.

После последовательности Object Detection → Background Blur → Horizon
Detection → Object Remover плата включает профиль на +55 с и отключает
на +65 с. Допускается опоздание каждой границы до 3 с. Помощник сверяет
время, PID, имя каталога, позицию LF, счётчики инструкций и порядок
полных строк COM1. При успешном захвате в `section-observation.txt` есть
`stop_reason=report_ready`, совпадающие SHA-256 раннера и хеш отчёта
`background-slow-window.txt` с заголовком `object-remover-slow-window-v1`.
Штатная остановка по SIGTERM даёт код 143. Сам по себе код завершения
не подтверждает пригодность данных. Перед пересчётом RIP в смещения
проверьте гостевой `ELF_MAP` по манифесту образа.

Время `after slow exits` включает общий шаг и возврат к следующему входу.
Проценты форм и адресов рассчитаны от этого интервала и описывают одну
и ту же работу. Гистограмма MXCSR для SSE `Refused:Check` исключает
флаги 0–5 и показывает состояние при выходе. Установить точную причину
отказа по одной этой гистограмме нельзя.
В [отчёте OR20](../reports/GEEKBENCH_OBJECT_REMOVER_OR20_2026-12-25.md#запуск-и-проверка)
есть команда для запуска и контрольные хеши образа.

При сравнении версий Turbo сверяйте границы окна по числу завершённых
инструкций. После [OR22](../reports/GEEKBENCH_OBJECT_REMOVER_OR22_2026-12-25.md)
та же отметка в секундах может соответствовать другому участку гостевого
кода. Для измерения времени на одинаковой работе используйте отдельные
запуски с LF-трассой от маркера секции до фиксированного бюджета.

#### Профиль на фиксированном числе инструкций

Чтобы сравнить сами выходы с OR20, добавьте в окружение
`background_slow_window_runner.py` к `OD_BACKGROUND_SLOW_SECTION=object_remover`
следующую переменную. При вызове через `env -i` передайте её после
`env -i` вместе с остальными параметрами запуска.

```sh
OD_OBJECT_REMOVER_SLOW_RETIRED=1264842239298:1277876989780:1282381769763
```

Три абсолютных значения `marker:start:end` задают счётчик платы на LF
Object Remover, начало и конец наблюдения. Используйте от 1 до 20
десятичных цифр ASCII в каждом поле и `0 < marker < start < end` в
пределах u64. Значения берите из отчёта совместимого запуска на тех же
входах. Сохраните достаточный запас бюджета после конца профиля, чтобы
контроллер успел проверить отчёт и остановить VM.

Маркер должен совпасть точно. Плата включает и выключает профиль на
первых штатных границах квантов, достигших соответствующих порогов.
Она сообщает фактические значения в `object-remover-slow-retired-v1`.
При несовпадении маркера или пропуске всего интервала отчёт не публикуется.
Контроллер отклоняет несовпадающие границы, в том числе при превышении
порога на одну инструкцию. Проверяйте `stop_reason=report_ready`,
контрольные суммы и совпадение гостевого вывода. Само наличие файла
недостаточно. Предел ожидания после маркера остаётся 180 секунд.
Без переменной сохраняется обычное окно +55…65 секунд.

### Чистое окно Object Detection → Background Blur

Для A7.4 в `section-window.json` добавлено отдельное окно Multi-Core
от `Running Asset Compression` до `Running Object Detection`.
Поле `markers.multi_asset_compression` содержит начало, а
`markers.multi_asset_elapsed_ns` — разность времени приёма в наносекундах.
Поле `markers.elapsed_ns` по-прежнему относится к следующему интервалу
Object Detection → Background Blur. Для анализа A7.4 требуется полная
запись всех 32 секций и корректный порядок отметок. Отсутствующий
интервал нельзя подменять нулём.

`--section-window-elf` задаёт ожидаемый файл, который выберет
`geekbench6 --cpu`. Для профиля I используется значение по умолчанию
`geekbench_x86_64`, для экспериментального J укажите `geekbench_avx2`.
Проверку выполняют на одинаковых образах с новым сценарием запуска.
Хост получает ожидаемый SHA-256 из манифеста. Гость сверяет хеш
`/proc/<pid>/exe`, путь, personality и отображение процесса.
Сопоставьте `section_window_elf` в `summary.json` с `elf` в
`section-window.json`. Для сравнения A7.4 нужны совпадающие ожидаемые
и фактические хеши в каждом запуске, статус `captured` и подтверждённый
адрес загрузки. Результат старого образа со статусом
`legacy-unverified` не подходит. Оба исполняемых файла могут начинаться
с одного адреса. См. [проверку загрузчика](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#bounded-guest-observations).

`geekbench-section-window` измеряет интервал между первыми полученными
host reader полными COM1-строками `Running Object Detection` и
`Running Background Blur` после заголовка `Multi-Core`. Reader читает только
новые байты `com1-live.txt` непрерывным tail-loop; каждая полная LF/CRLF-строка
получает `time.monotonic_ns()` при первом чтении содержащего её чанка. JSON
сохраняет границы byte offsets, receipt timestamps и период polling 5 ms вместе
с сырым `com1-live.txt` и его SHA-256. Это время доставки COM1 на host, а не
точное время генерации гостем; сравнивать только одинаковые A/A/A прогоны и
проверять разброс до выводов о нагрузке.

Режим запускает полный лицензированный `./geekbench6 --cpu` внутри
`unshare --net`, с no-ASLR проверкой bias `0x555555400000`, 4 vCPU и quantum
65536. Network namespace не допускает upload. Geekbench работает до собственного
завершения; **остановка на Background Blur запрещена**. Host не посылает TERM.
Finite budget `7e12` ограничивает весь запуск. Две прежние полные трассы
зафиксировали `5,819,844,485,725` инструкций за `8,629.871` с и
`6,112,110,486,714` за `12,738.060` с соответственно; обе закончились после
всех CPU секций ошибкой финальной upload попытки и не дали принятого score.
Budget оставляет около 14.5% запаса к большему счётчику. Режим не передаёт
`--rip-hit-spec` и не собирает RIP counters,
Turbo stats/profile или #PF signatures. По умолчанию terminal stop snapshot
также выключен.

Capture считается полным только если live reader и финальная COM1 console
содержат в обоих режимах ровно такую последовательность:
File Compression → Navigation → HTML5 Browser → PDF Renderer → Photo Library →
Clang → Text Processing → Asset Compression → Object Detection → Background Blur
→ Horizon Detection → Object Remover → HDR → Photo Filter → Ray Tracer →
Structure from Motion ([full 4-vCPU section trace](../reports/GEEKBENCH_SMP_FINAL_2026-12-16.md)).
Должны присутствовать обе упорядоченные группы после
`Single-Core` и `Multi-Core`, граничные строки Object Detection → Background Blur,
`SECTION_BENCH_EXIT`, `ODBENCH-END mode=geekbench-section-window`, проверенную
ELF mapping и чистый runner `Shutdown`. Runner budget stop или пропущенная секция
даёт `capture_status=incomplete`. `benchmark_completed` всегда false: это
diagnostic timing capture, не score. Отдельные поля сохраняют Geekbench exit
status и ODBENCH end status; если все секции завершились, а затем upload/DNS
завершился ошибкой, receipt timing может остаться captured, но ошибка не
переименовывается в успешный benchmark.

Пример команды (требует отдельного артефактного каталога с текущим firmware
образом и собранного release runner):

```sh
run="work/debian-bench/runs/geekbench-section-window-$(date -u +%Y%m%d-%H%M%S)"
sudo -n nice -n -5 su "$USER" -c "cd '$(pwd)' && python3 tools/bench/debian_bench.py \
  --artifacts-dir work/debian-bench/out-geekbench-rip-hit-multicore \
  --vcpus 4 --mode geekbench-section-window --budget 7000000000000 --out-dir '$run'"
```

Это диагностическое timing capture, не Geekbench score run. Не запускать с
`--host-timeout-s`, `--rip-hit-spec`, `--turbo-stats`, `--turbo-profile`,
`--page-fault-signature` или `--no-write-cache`.
Успешный результат лежит в `$run/section-window.json`; `summary.json` оставляет
`benchmark_completed=false` и `completed=false`.
После старта отдельно подтвердить `nice=-5` для процесса runner. Не сравнивать
одиночные интервалы как ускорение: сначала получить одинаковые A/A/A capture и
проверить разброс host-receipt длительности.

Проверка окружения 2026-12-22 подтвердила, что passwordless `sudo nice` доступен
для запуска от обычного пользователя:

```sh
sudo -n nice -n -5 su "$USER" -c \
  'python3 -c "import os; print(os.geteuid(), os.getpriority(os.PRIO_PROCESS, 0))"'
# euid= 501 nice= -5
```

Это проверяет способ запуска, но не заменяет проверку nice у фактического runner
после старта.

Для расследования неожиданного terminal stop можно отдельно добавить к команде
`--stop-snapshot`. Это opt-in диагностический артефакт: runner получает путь
`$run/stop-snapshot.json` и пишет его только при terminal stop, кроме чистого
`Shutdown`. В `summary.json` записывается
`stop_snapshot.requested=true`, а в `section-window.json` —
`stop_snapshot_requested=true`. Флаг не меняет критерий полноты capture: snapshot
не заменяет все 32 упорядоченные секции, `SECTION_BENCH_EXIT`, `ODBENCH-END`,
проверенный ELF mapping и clean `Shutdown`. Для обычных A/A/A timing capture
оставлять опцию выключенной.

### Host stack samples выбранных Multi-Core секций

Для ранжирования гипотез о host-side затратах можно выбрать любое непустое
подмножество из 16 Multi-Core секций, повторяя опцию
`--sample-multicore-section NAME`, и задать `--sample-seconds` от 1 до 30
(по умолчанию 3). Sampling по умолчанию выключен. Рекомендуется захватывать
все 16 секций одним диагностическим запуском, а группировать выбранные 2–3
секции уже при анализе профилей. Например, полный проход задаётся флагами:

```text
--sample-multicore-section "File Compression" --sample-multicore-section "Navigation"
--sample-multicore-section "HTML5 Browser" --sample-multicore-section "PDF Renderer"
--sample-multicore-section "Photo Library" --sample-multicore-section "Clang"
--sample-multicore-section "Text Processing" --sample-multicore-section "Asset Compression"
--sample-multicore-section "Object Detection" --sample-multicore-section "Background Blur"
--sample-multicore-section "Horizon Detection" --sample-multicore-section "Object Remover"
--sample-multicore-section "HDR" --sample-multicore-section "Photo Filter"
--sample-multicore-section "Ray Tracer" --sample-multicore-section "Structure from Motion"
--sample-seconds 3
```

При receipt полной COM1-строки выбранной секции запускается macOS
`/usr/bin/sample` для PID host `od-runner`; в госте и runner не включаются
Turbo counters, RIP hooks или иная instrumentation. Sample использует интервал
1 ms и ограничен коротким окном у начала секции. Если предыдущий
`/usr/bin/sample` ещё работает при следующем выбранном маркере, второй sample пропускается и получает статус
`skipped-overlap`; не достигнутые и неудачные выборки также записываются явно.

Каждая запись хранит полную marker line, COM1 byte offsets и host receipt time,
время запуска sample, длительность, PID runner, команду, статус и путь к profile.
Артефакты именуются `host-sample-multicore-<section>.txt`; manifest
`host-samples.json` и поле `host_sampling` в summary перечисляют выборки. Это
host stack sampling, который может менять выполнение и timing. Использовать
его только для ранжирования гипотез; профилированный запуск не включать в A/A/A
timing серию и не трактовать как Geekbench score. Sample success или failure
не меняет capture completion: те же 32 секции и clean shutdown остаются
обязательными.

Что делает скрипт:

1. Один раз распаковывает ISO в `work/debian-bench/iso-tree/` (`bsdtar`).
2. В контейнере Debian 13 amd64 выполняет `debootstrap` базовой системы из ISO.
3. Доустанавливает ядро, `initramfs-tools`, fio и Geekbench в корневую систему.
4. Кладёт `/bench/s6-smp-init` (initramfs-init, монтирует диск и делает `chroot`) и
   `/bench/run.sh` (выбирает режим по `/proc/cmdline`).
5. Собирает initramfs только с модулями `nvme` и `ext4` и нашим init.
6. Создаёт 8 ГиБ ext4 `rootfs.raw` (`mkfs.ext4 -d`, без монтирования).
7. В отдельном GPT-образе `firmware-disk.raw` размещает FAT32 ESP и побайтную
   копию `rootfs.raw` в ext4-разделе. Оба раздела выровнены по 1 МиБ; sparse-ноли
   rootfs пропускаются при копировании. `firmware-disk-layout.json` фиксирует LBA.
8. Выгружает `vmlinuz`, `initrd.img`, `rootfs.raw`, `firmware-disk.raw`,
   `firmware-disk-layout.json`, `packages.txt`, `builder.txt`, `sha256.txt` и
   `manifest.json` в каталоге `--out` (по умолчанию `work/debian-bench/out/`).

Нужны: Docker (OrbStack), `bsdtar`, ISO по пути `iso/debian-13.7.0-amd64-netinst.iso`
и payload Geekbench из раздела выше.

## Запуск

```sh
cargo build --release -p od-runner --features s8-20-nvme-fixture --offline
python3 tools/bench/debian_bench.py --vcpus 1 --mode disk
python3 tools/bench/debian_bench.py --vcpus 2 --mode geekbench
python3 tools/bench/debian_bench.py --vcpus 4 --mode geekbench
```

Как и при запуске из OpenDesktop, стандартная сборка раннера включает
`turbo-frame-pointer`. Для сравнения с замерами BG160 и BG161, где гостевой
R9 закреплён за x29, добавьте к команде Cargo `--no-default-features`,
сохранив `--features s8-20-nvme-fixture`. В обеих версиях для сравнения
используйте одно и то же распределение регистров.

По умолчанию (`--path firmware`) образ грузится через UEFI-прошивку в unified-цикле с
Turbo: Debian-ядро и initrd лежат на ESP раздела 1, rootfs находится в ext4-разделе 2
того же GPT-диска, CPUID-профиль —
полный профиль машины (как у Windows-гостя). Этот путь — прокси-замер производительности
Windows (быстрее загрузки Windows, результат машиночитаем), поэтому условия те же, что у
Windows-примера из `STAGE_7_REPORT.md`: `--guest windows` (тот же CPUID-профиль, CPL0-set
и MSR-политика), один NVMe-диск, RAM 4096, кеш записи NVMe включён (Windows-запуск
передаёт `--disk-write-cache` туда же), без `--turbo-stats`/`--turbo-profile` по умолчанию. Единственное необходимое
различие — `--msr-unknown gp`: ядро Debian зондирует немоделируемые MSR и обрабатывает
архитектурный `#GP(0)` через `rdmsr_safe`, где дефолтный стоп Windows-пути остановил бы
прогон; Windows-бенч с неизвестными MSR не встречается, поэтому флаг его путь не меняет. Нужны прошивка и раннер с тем
же feature:

```sh
python3 tools/build/build_firmware.py --s8-20-nvme-fixture --out work/debian-bench/firmware.bin
cargo build --release -p od-runner --features s8-20-nvme-fixture --offline
```

Для 1 vCPU исполнение чередующееся, для 2/4 — параллельное. Замеры делаются с
приоритетом nice −5: `sudo -n nice -n -5 su senya -c "<команда>"` (сам скрипт
приоритет не меняет).

`--path linux-direct` грузит ядро напрямую раннером (`--rootfs-raw`) в CPL0-наборе;
это диагностический путь, его CPUID-профиль (`--cpuid-profile`, по умолчанию
`stage4a-apic-sse2`) — подмножество полного. `--no-turbo` отключает шаблонный JIT,
`--no-write-cache` подключает диск без кеша записи.

Скрипт клонирует `rootfs.raw` (APFS clone) в каталог прогона, поэтому исходный
ext4-образ не меняется. Он передаёт рабочую копию через `--rootfs-raw`:

```sh
od-runner linux-direct --vmlinuz vmlinuz --initramfs initrd.img \
  --acpi-blob tests/fixtures/guest/stage6/smp-init/acpi-nvme-<N>-{vcpu|vcpus}.bin \
  --expected-vmlinuz-sha256 <…> --expected-initramfs-sha256 <…> \
  --expected-acpi-manifest-hash 94ddada3… --ram-mib 4096 --nonce bench-<mode> \
  --out <run>/boot.json --rootfs-raw <run>/working.raw [--rootfs-write-cache] --run --budget <N> \
  --turbo --set-cpl0 --cpuid-profile stage4a-apic-sse2 --user-mode --vcpus <N> --parallel \
  --quantum 1024 --timeout-s <14400|172800>
```

Имена blob'ов: `acpi-nvme-1-vcpu.bin`, `acpi-nvme-2-vcpus.bin`, `acpi-nvme-4-vcpus.bin`
(`<N>-{vcpu|vcpus}` в шаблоне означает это). Каталог прогона
(`work/debian-bench/runs/<время>-<путь>-<режим>-<N>vcpu/`) содержит
`boot.json` (полный отчёт раннера; только путь `linux-direct`), `console.txt` (COM1 гостя), `stdout.txt`,
`stderr.txt`, клон диска `working.raw` (8 ГиБ видимых, ~1,3 ГиБ занятых; не
удаляется автоматически) и `summary.json` с временем прогона, хешем бинаря
раннера, сведениями о хосте и выдержками результатов. Прогон считается
образцом только при `completed: true`: гостевой конец с маркером
`ODBENCH-END mode=<запрошенный режим> ... status=0` и штатный вид остановки,
а не отказ инструкции, тайм-аут или сбой теста внутри гостя.

`--com1-live` (только путь `firmware`) дополнительно пишет COM1 гостя в
`com1-live.txt` каталога прогона во время исполнения (`--com1-live FILE`
раннера) — для наблюдения за прогрессом живого прогона (какой workload
Geekbench исполняется), не дожидаясь его конца.

`--host-timeout-s <секунды>` задаёт отдельный необязательный wall-clock cap только
для firmware/unified запуска с 2 или 4 vCPU. Отсчёт начинается непосредственно
перед запуском native `od-runner`, после подготовки UEFI variables и копии диска; существующий
`--timeout-s` не переиспользуется и остаётся настройкой `linux-direct`. При
истечении cap обёртка посылает только дочернему runner SIGTERM с native
`--stop-on-sigterm`, ждёт до 30 секунд и затем посылает SIGKILL, если процесс
не завершился. `stdout.txt`, `stderr.txt` и COM1 остаются в каталоге запуска;
native runner получает шанс выполнить терминальный flush и опубликовать report.

В `summary.json` записываются `host_timeout`, настроенный `host_timeout_s`,
`host_timeout_grace_s`, `host_timeout_forced_kill` и
`stop_exit_kind=host-timeout` при срабатывании cap. Такой запуск всегда имеет
`completed=false`, даже если native runner успел отчитаться как о Shutdown.
Отсутствие forced kill означает только, что дочерний процесс завершился в grace
period; это не доказывает завершение Geekbench или отсутствие гостевой ошибки.
Опция отклоняется на `linux-direct` и firmware с одним vCPU.

## Результаты

2026-12-09 (ISSUE-837/ISSUE-839 исправлены): гостёвая загрузка доходит до
`/bench/run.sh` — COM1 содержит `pci 0000:00:04.0`/`00:08.0`, монтирование
`EXT4-fs (nvme1n1)` и полный вывод fio (`ODBENCH-FIO-BEGIN seqwrite` …
`ODBENCH-FIO-END seqwrite status=0`); Geekbench 6 доходит до секций
Single-Core и исполняет секции (`File Compression` ≈ 3 мин хоста,
`Navigation` ≈ 5–6 мин, `Photo Library` ≈ 19 мин, `Asset Compression` ≈ 30 мин
на 1 vCPU — интерпретаторные SSE-секции доминируют). Завершённого образца
Geekbench нет: прогон 1 vCPU прерван решением пользователя после ~3 ч
(`Photo Library`/`Asset Compression` — интерпретаторные SSE-секции; узкое
место зафиксировано двумя `sample`-снимками, см.
[S2_37_SSE_FP_FAST_LANE](../reports/S2_37_SSE_FP_FAST_LANE.md)). Замер 1/2/4
vCPU остаётся следующим шагом (приоритет nice −5 недоступен: `sudo` требует
пароль, прогон выполняется от обычного пользователя).

Позже в тот же день (после SSE-шаблонов S1/S2 плана TURBO_SSE) — два профильных прогона
1 vCPU с `--turbo-profile`: бюджет 50·10⁹ (32.7 с измеренного хост-времени по профилю)
и полный 150·10⁹ за 92 с
(~1.6·10⁹ инстр./с), оба исчерпали бюджет внутри секции File Compression
(`completed: false`). В полном прогоне 93.8 % измеренного хост-времени — в скомпилированных
прогонах Turbo, общих шагов 11.9 млн на 150·10⁹ инструкций; slow exits насыщаются на
загрузке ядра. Топ общих форм: PSHUFB в ядре, REP STOSB, FS-сегментные операции с памятью,
CRC32. Сырой профиль — [reports/data/geekbench-turbo-profile-20261209](../reports/data/geekbench-turbo-profile-20261209/budget150e9-stderr.txt),
план внесения в Turbo по этому профилю — [TURBO_GEEKBENCH](../plans/TURBO_GEEKBENCH.md).
После выполнения срезов T2–T5/T7/T8 того плана тот же прогон дал 6 196 117 общих шагов
против 11 924 356 (−48 %), время после slow exits 2.4 % против 5.2 %
(`after-t2t5t7t8-*` в том же каталоге доказательств).

Полный прогон 1 vCPU 2026-12-10 (бюджет 60·10¹² не достигнут) остановлен пользователем
через 8.2 ч на секции Photo Filter: пройдены 13 секций Single-Core (самая долгая —
Background Blur, ~105 мин), оценок нет (Geekbench печатает их только в конце сьюта),
Multi-Core не начат. Подробности и времена секций — [отчёт прогона](../reports/GEEKBENCH_FULL_1VCPU_2026-12-10.md),
сырой вывод — [geekbench-full-1vcpu-20261210/](../reports/data/geekbench-full-1vcpu-20261210/).

2026-12-10 (вечер): параллельный firmware-путь на 2/4 vCPU доходил только до
загрузки ядра — две новые причины закрыты в тот же день ([ISSUE-859](../KNOWN_ISSUES.md#issue-859)
— потерянный эффект MOV CR3 при kick в конце Turbo-прогона; [ISSUE-860](../KNOWN_ISSUES.md#issue-860)
— отсутствовавшие VEX-формы MOVD/MOVQ/CVT/VUCOMI/MXCSR/VZEROUPPER и регистровых packed-move,
найденные статическим сканом бинаря и динамической энумерацией исполнимых сайтов).
После исправлений Geekbench на 4 vCPU был запущен заново:
`sudo -n nice -n -5 su senya -c 'python3 tools/bench/debian_bench.py --vcpus 4 --mode geekbench --budget 1000000000000000000 --com1-live'`
(runner release sha256 `0d1b4eca…`, прогон `work/debian-bench/runs/20261210-234008-firmware-geekbench-4vcpu/`;
бюджет фактически безлимитный, так как 60·10¹² на 4 vCPU исчерпался бы в Multi-Core
раньше печати оценок). Этот запуск остановлен сигналом SIGTERM (`exit=-15`,
`completed=false`) после 189 с хост-времени, пока выполнялась секция File Compression.
Geekbench не напечатал оценки; этот результат не является завершённым замером.
На тот момент завершённого повторного запуска ещё не было.

Следующий запуск 4 vCPU (runner release sha256 `d0cfef05…`, прогон
`work/debian-bench/runs/20261211-002209-firmware-geekbench-4vcpu/`, бюджет 10¹⁸)
прошёл дальше: завершены все 16 секций Single-Core и первые 7 секций Multi-Core.
На 8-й секции Multi-Core (Asset Compression) потоки 266/267/268 одновременно
получили segfault по адресу `0x1f6eb5010` (`error 4`) на одной инструкции
`movzbl 0x10(%r14),%eax` в `geekbench_x86_64` (offset `0x222cd9a`); гостевой
процесс завершился, `run.sh` напечатал
`ODBENCH-END mode=geekbench seconds=3800 status=255`, раннер остановился штатным
выключением гостя (`completed=false`, `exit=0`, `Shutdown`). Geekbench оценок не
напечатал. Хост-время 21 740,066 с (~6,04 ч), исполнено 3 664 632 590 726
инструкций (~168,6 млн/с суммарно по 4 vCPU), гостевое виртуальное время —
3806 с. Этот результат не является завершённым замером; падение заведено как
[ISSUE-861](../KNOWN_ISSUES.md#issue-861), причина не установлена.

В [022419 от 16 декабря](../reports/GEEKBENCH_SMP_FINAL_2026-12-16.md)
после всех вычислительных секций тот же статус 255 сопровождался
ошибкой DNS при отправке результата. Проверять причину по строкам
COM1 перед END. Штатное выключение VM совместимо с ошибкой приложения.
Для приёмки по-прежнему требуются статус 0 и успешная проверка журнала.

Для следующей диагностики `debian_bench.py` принимает и передаёт в `boot-firmware` флаг
`--page-fault-signature 410fb64610a8010f85f9feffff`. Он собирает ограниченный снимок на CPL3
`#PF` с точной 13-байтовой сигнатурой из crash dump
(начинается с `movzbl 0x10(%r14),%eax`) и `error_code=4`. Он сохраняет RIP, все GPR, CR3/CR2,
исходный page-table walk и read-only RAM окна для указателей `RBX+0xa8`, `RAX+0x40` и `R14`.
Дополнительные окна читаются после fault и могут видеть записи peer vCPU; изменения page tables
не производятся. Захватывается только первое совпадение на vCPU. Короткая 5-байтовая форма
сигнатуры может совпасть с другим местом кода; длинная форма сужает этот риск, но фильтр по
`error_code=4` всё ещё может поймать корректный demand fault. Снимок не доказывает, что `R14`
повреждён. Пример полного диагностического запуска с теми же дисками, копированием образа и
параметрами бенчмарка:
`nice -n -5 python3 tools/bench/debian_bench.py --vcpus 4 --mode geekbench --budget 1000000000000000000 --com1-live --page-fault-signature 410fb64610a8010f85f9feffff`.
Скрипт записывает сигнатуру в `summary.json`; для этой диагностики он требует firmware и не менее
2 vCPU. Такой прогон ещё не выполнен; перед стартом нужно подтвердить итоговый diff и проверить,
что процесс получил nice `-5`.
Для снимка состояния машины при терминальной остановке runner можно дополнительно
включить `--stop-snapshot`.
При использовании `tools/bench/multicore_asset_runner.py` флаг передаётся в
`debian_bench.py`; обёртка передаёт фиксированный путь native runner, который записывает
`stop-snapshot.json` рядом с COM1 и остальными файлами запуска. Снимок содержит
состояние всех vCPU на остановке и пишется для терминальных остановок, включая
`run_error` и исчерпание бюджета; чистый ACPI `Shutdown` пропускается.
Путь фиксирован внутри свежего каталога запуска.
Поэтому snapshot не гарантирован при внешнем SIGTERM через
`--stop-on-sigterm`, который обычно завершает runner как Shutdown, и не
показывает CPL3 #PF, за которым приложение штатно завершает гостевой Linux.
Для известного CPL3 fault используйте `--page-fault-signature`; stop snapshot
полезен при терминальном native runner error или другом не-clean stop.
Укороченный `--section`/`--workload-list` прогон недоступен без Geekbench 6 Pro, поэтому его не
используют и лицензионный контроль не обходят.

| Прогон | Итог |
|---|---|
| Turbo в потоковом Linux-пути (`linux-direct --turbo`), 1 vCPU | **1·10⁹ инструкций за 2,5 с (≈400 млн/с)** — ускорение заработало после проводки движка в `run_shared_set_quantum` |
| `linux-direct`, профиль `stage4a-apic-sse2`, 1 vCPU | ядро доходит до init (`Run /s6-smp-init`); glibc в корневой системе отказывает: `CPU ISA level is lower than required`. CPUID гостя при этом содержит весь baseline: leaf1 EDX `0x07808371` (FPU, TSC, MSR, PAE, CX8, APIC, CMOV, MMX, FXSR, SSE, SSE2), leaf 0x80000001 EDX `0x20100800` |
| firmware/unified, полный профиль CPU, 1 vCPU | остановка на `RDMSR 0x3A` (IA32_FEATURE_CONTROL): 991 300 341 инструкция, 0,188 с гостевого времени |
| firmware/unified, `--msr-unknown gp`, 1 vCPU | ядро проходит `0x3A`, `0x140`, `0xCE` и доходит до `/init` initramfs; 20·10⁹ инструкций за 60 с хоста. Дальше initramfs не видит NVMe корня и уходит в аварийную оболочку (ISSUE-837) |
| `linux-direct --turbo --quantum 1024`, 20·10⁹ инструкций, 1 vCPU | 522,8 с — **38,26 млн инструкций/с** |
| `linux-direct --turbo --quantum 1024`, 20·10⁹ инструкций, 2 vCPU | 10 344,4 с → **497,3 с** (1,93 → 40,2 млн/с) |
| `linux-direct --turbo --quantum 1024`, 20·10⁹ инструкций, 4 vCPU | 9 283,5 с → **552,6 с** (2,15 → 36,2 млн/с) |

Последние три строки: один образ, один бюджет, путь `linux-direct`; после `→` — после исправления ниже.

### Почему Debian-пользователь не идёт под `linux-direct` (2026-12-08)

`ld.so --list-diagnostics` в госте под `stage4a-apic-sse2` показывает
`x86.cpu_features.basic.kind=0x5` (`arch_kind_other`), `x86.cpu_features.isa_1=0x0`
и нулевые `features[...]` при верном CPUID. glibc 2.41 для неизвестного vendor
(`OpenDesktop `) вызывает `get_common_indices(cpu_features, NULL, …)`, а та при
`family == NULL` не читает leaf 1; `get_isa_level` видит нули, и проверка baseline
у `libc.so.6` падает. Это не недостающие биты CPUID. Подробности и варианты
решения — ISSUE-836; та же причина у ISSUE-577.

В firmware-пути CPU-идентичность — Windows-профиль, поэтому glibc там работает.
Блокер был в MSR: `IA32_FEATURE_CONTROL` (`0x3A`) по ADR-0013 намеренно
останавливает прогон. Скрипт теперь передаёт `--msr-unknown gp`: незнакомый MSR
получает архитектурный `#GP(0)`, который ядро обрабатывает через `rdmsr_safe`;
умолчание (остановка) не изменено. Следующий блокер — PCI/NVMe (ISSUE-837).

Квант планировщика (2·10⁹ инструкций, один образ): 1024 → 65536 сокращает время 1 vCPU с 4,08 до 2,95 с, 2 vCPU с 4,77 до 3,20 с, 4 vCPU с ~6,0 до 3,64 с (4096/16384/262144 на 4 vCPU: 4,21/3,80/3,65 с). Поэтому `debian_bench.py` по умолчанию использует квант 65536. Причина 20-кратного замедления подтверждена `--turbo-stats`: при нескольких vCPU в кванте был включён наблюдатель syscall (`on_syscall`), а условие точного опроса источника прерываний его исключало. Поэтому Turbo получал бюджет в одну инструкцию на вход: `irq_observation_unknown_budget_one` 1 512 162 251 и `singles` 1 288 505 479 (`work/debian-bench/runs/20261208-094737-linux-direct-disk-4vcpu/stderr.txt`). После снятия этого исключения (`crates/od-machine/src/paged_memory_adapter.rs`) счётчики стали 0 и 32 (`.../20261208-095733-linux-direct-disk-4vcpu/stderr.txt`), а 2/4 vCPU догнали 1 vCPU по скорости. Положительного масштабирования сверх 1 vCPU на этой нагрузке нет: ранняя загрузка ядра почти последовательна, а простаивающие AP уходят в HLT.

Причина отказа glibc установлена (2026-12-08): CPUID содержит все семь битов,
которые проверяет `get_isa_level` glibc 2.41 (CMOV, CX8, FPU, FXSR, MMX, SSE, SSE2),
но неизвестный vendor `OpenDesktop ` оставляет `cpu_features` нулевыми и
`isa_1 = 0` (раздел выше). Путь firmware больше не упирается в MSR-файл
Windows-профиля: `--msr-unknown gp` даёт архитектурный `#GP(0)`.

## Ограничения

- Это эмулятор: на пути `linux-direct` CPU-профиль — подмножество
  (`stage4a-apic-sse2` по умолчанию), на пути `firmware` — полный профиль машины;
  реальных частот Apple Silicon и AVX нет. Оценки Geekbench в эмуляции нельзя
  сравнивать с нативными.
- Дисковый тест по умолчанию идёт с кешем записи NVMe (`--disk-write-cache` на firmware-пути,
  `--rootfs-write-cache` на linux-direct; Windows-прогон для сопоставимости передаёт
  `--disk-write-cache` на свой writable-диск): цифры fio (`libaio`, `direct=1`) показывают
  кешированный путь. Кеш не даёт durability: при падении хоста до гостевого flush
  подтверждённые записи могут потеряться (ISSUE-055). `--no-write-cache` подключает диск
  без кеша — каждая запись дожидается durable flush, числа ниже, зато честно включают
  её стоимость; без кеша прокси-замер с Windows не равен.
- Поддерживаются 1, 2 или 4 vCPU (3 раннер не принимает). 4 vCPU — диагностическая
  конфигурация (`docs/specs/SMP_CONTRACT.md`): продуктовая поддержка верхней
  границы определяется замерами S6-38.
- Geekbench распространяется по своей лицензии; образ с ним остаётся в `work/`
  и не коммитится.


Ограниченный 4-vCPU контроль `171659` после XMM исправлений и Q65536 достиг маркера Multi Object Detection и остановлен по границе; полный Geekbench и score не получены. [Условия, 24 samples и сравнение отдельных интервалов](../reports/GEEKBENCH_SMP_SINGLE_2026-12-13.md#ограниченный-контроль-fix-171659); отсутствие сбоя в одном проходе не гарантирует отсутствие повторов.
