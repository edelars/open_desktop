# Замер скорости на образе Debian с Geekbench и fio

Образ — один ext4-диск с минимальным Debian, Geekbench 6 и fio. Режим выбирается
ключом командной строки ядра (`od.nonce=bench-geekbench` или `od.nonce=bench-disk`),
поэтому один и тот же образ служит и для CPU-теста, и для теста диска. Результаты
печатаются в COM1 гостя и сохраняются раннером в `stop.com1_text` отчёта JSON.

## Версии и происхождение

| Что | Версия | Откуда |
|---|---|---|
| База | Debian 13.7 (trixie) | `iso/debian-13.7.0-amd64-netinst.iso`, пул ISO |
| Ядро | `linux-image-amd64` из зеркала Debian | версия — в `work/debian-bench/out/manifest.json` |
| fio | пакет Debian | версия — в `manifest.json` |
| initramfs-tools | пакет Debian | версия — в `manifest.json` |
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

`--manifest-only` пересобирает `manifest.json` из уже готовых артефактов, не запуская контейнер.

Что делает скрипт:

1. Один раз распаковывает ISO в `work/debian-bench/iso-tree/` (`bsdtar`).
2. В контейнере Debian 13 amd64 выполняет `debootstrap` базовой системы из ISO.
3. Доустанавливает ядро, `initramfs-tools`, fio и Geekbench в корневую систему.
4. Кладёт `/bench/s6-smp-init` (initramfs-init, монтирует диск и делает `chroot`) и
   `/bench/run.sh` (выбирает режим по `/proc/cmdline`).
5. Собирает initramfs только с модулями `nvme` и `ext4` и нашим init.
6. Создаёт 8 ГиБ ext4 `rootfs.raw` (`mkfs.ext4 -d`, без монтирования) и выгружает
   `vmlinuz`, `initrd.img`, `packages.txt`, `builder.txt`, `sha256.txt` и
   `manifest.json` в `work/debian-bench/out/`.

Нужны: Docker (OrbStack), `bsdtar`, ISO по пути `iso/debian-13.7.0-amd64-netinst.iso`
и payload Geekbench из раздела выше.

## Запуск

```sh
cargo build --release -p od-runner --offline
python3 tools/bench/debian_bench.py --vcpus 1 --mode disk
python3 tools/bench/debian_bench.py --vcpus 1 --mode geekbench
```

Скрипт клонирует образ (APFS clone) в каталог прогона, поэтому исходный
`rootfs.raw` не меняется, и запускает:

```sh
od-runner linux-direct --vmlinuz vmlinuz --initramfs initrd.img \
  --acpi-blob tests/fixtures/guest/stage6/smp-init/acpi-nvme-<N>-{vcpu|vcpus}.bin \
  --expected-vmlinuz-sha256 <…> --expected-initramfs-sha256 <…> \
  --expected-acpi-manifest-hash 94ddada3… --ram-mib 4096 --nonce bench-<mode> \
  --out <run>/boot.json --rootfs-raw <run>/working.raw [--rootfs-write-cache] --run --budget <N> \
  --set-cpl0 --cpuid-profile stage4a-apic --user-mode --vcpus <N> --parallel \
  --quantum 1024 --timeout-s <14400|172800>
```

Имена blob'ов: `acpi-nvme-1-vcpu.bin`, `acpi-nvme-2-vcpus.bin`, `acpi-nvme-4-vcpus.bin`
(`<N>-{vcpu|vcpus}` в шаблоне означает это). Каталог прогона
(`work/debian-bench/runs/<время>-<режим>-<N>vcpu/`) содержит
`boot.json` (полный отчёт раннера), `console.txt` (COM1 гостя), `stdout.txt`,
`stderr.txt`, клон диска `working.raw` (8 ГиБ видимых, ~1,3 ГиБ занятых; не
удаляется автоматически) и `summary.json` с временем прогона, хешем бинаря
раннера, сведениями о хосте и выдержками результатов. Прогон считается
образцом только при `completed: true`: гостевой конец с маркером
`ODBENCH-END mode=<запрошенный режим> ... status=0` и штатный вид остановки,
а не отказ инструкции, тайм-аут или сбой теста внутри гостя.

## Результаты

Заполняются после прогонов (время — часы хоста вокруг процесса раннера).

| vCPU | Режим | Время хоста | Результат |
|---|---:|---:|---|
| — | — | — | — |

## Ограничения

- Это эмулятор: CPU-профиль `stage4a-apic`, без AVX и без реальных частот
  Apple Silicon. Оценки Geekbench в эмуляции нельзя сравнивать с нативными.
- Дисковый тест по умолчанию идёт с кешем записи NVMe (`--rootfs-write-cache`):
  цифры fio (`libaio`, `direct=1`) показывают кешированный путь. Кеш не даёт
  durability: при падении хоста до гостевого flush подтверждённые записи могут
  потеряться (ISSUE-055). `--no-write-cache` подключает диск без кеша — каждая
  запись дожидается durable flush, числа ниже, зато честно включают её стоимость.
- Поддерживаются 1, 2 или 4 vCPU (3 раннер не принимает). 4 vCPU — диагностическая
  конфигурация (`docs/specs/SMP_CONTRACT.md`): продуктовая поддержка верхней
  границы определяется замерами S6-38.
- Geekbench распространяется по своей лицензии; образ с ним остаётся в `work/`
  и не коммитится.
