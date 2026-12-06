# S9-43 — медиа проверок и бенчей из локальных ISO

**Дата:** 2026-12-06. **Ветка:** `perf/iretq-template`. **Компоненты:**
`tools/build/make_bench_media.py`, `tools/build/bench_media.json`,
`tools/image-tool` (`import-install-media`), `tools/build/make_test_disk.py`.

## Задача

Образы дисков лежат вне Git в `iso/` корня репозитория
(`Windows11_Client_x64_en-us_26300_9457.iso` 9 047 330 816 Б и
`debian-13.7.0-amd64-netinst.iso` 792 723 456 Б), а проверкам и бенчам нужны
raw-диски для `od-runner boot-firmware`: `--nvme-image`/`--disk`. Носитель
Windows из S7-32 (`work/s7-32/v/media-v.raw`) и подготовленные входы PERF-01
(`work/stage4/linux-7.0.0-38.38/`) в этой копии отсутствуют. Нужно собрать
медиа заново из `iso/`, записать их входы и научиться отвечать, изменился ли
собранный носитель (golden match).

## Что сделано

- `tools/build/make_bench_media.py` — сборка и golden-сверка медиа.
  `build` конвертирует ISO из спецификации в `work/media/` и пишет манифест
  `work/media/media.json` (схема `od-bench-media-v1`): путь, размер и SHA-256
  источника, сборщика и его двоичного файла, выхода, число файлов, дату.
  `check` сравнивает источник и хранимый диск с манифестом, `--rebuild`
  собирает диск заново во временном каталоге и сравнивает байты. Печать и коды
  выхода взяты у PERF-01: `GOLDEN: MATCH` (0), `GOLDEN: MISMATCH` (1),
  `INPUTS DIFFER` (2); ошибка спецификации или манифеста — 3. Каждый выход
  новый: существующий файл отвергается без `--force`; источники только
  читаются. Только стандартная библиотека Python; `--iso-dir` называет каталог
  с `iso/` для рабочей копии (worktree), где его нет.
- `tools/build/bench_media.json` — спецификация двух медиа. Сборщики:
  `od-image-tool` (собственный конвертер маршрута установки из ISO) и
  `esp-fat32` (`make_test_disk.py --esp-fat32`; файлы ISO достаёт `7zz`, как в
  аудите носителя S7-30).
- `tools/build/test_make_bench_media.py` — 13 тестов на синтетических
  ISO-9660: сборка обоих медиа и манифест, побайтная воспроизводимость,
  отказ на существующий выход без `--force`, `--only`, golden-сверка (совпадение,
  пересборка, изменённый диск, пропавший диск, изменённый источник, нет
  манифеста) и отказы спецификации.
- `tools/image-tool`: идентичность переконвертированного диска выводится из
  SHA-256 всего источника и фиксированной метки (`media::iso_identity`) вместо
  `fresh_uid()`; так один ISO всегда пишет одни байты, и golden-сверка стала
  возможной. Тест `the_same_iso_writes_identical_media_and_another_iso_does_not`
  в `tools/image-tool/tests/media.rs`. Запись в [ISSUE-831](../KNOWN_ISSUES.md#issue-831--решена-медиа-из-iso-не-воспроизводились-побайтно).

## Медиа

| Имя | Источник | SHA-256 источника | Сборщик | Выход | SHA-256 выхода |
|---|---|---|---|---:|---|
| `windows-11-26300.9457-setup` | `iso/Windows11_Client_x64_en-us_26300_9457.iso`, 9 047 330 816 Б | `bd4307df32bc8af33b39ccecb1174aeb345386630f89a2b86c7a4e36b55ea650` | `od-image-tool import-install-media` | 9 013 129 728 Б, 979 файлов | `2f1c36f8ceafc0adf349fc3aa5c715f32e5d0122dc4e68a22e422ec9db47091b` |
| `debian-13.7.0-amd64-netinst-esp` | `iso/debian-13.7.0-amd64-netinst.iso`, 792 723 456 Б | `a7ef94ac2fb9a7fec454552abd629b7cc9d5155c886165a45649f5ce6167e355` | `make_test_disk.py --esp-fat32` | 41 943 040 Б, `\EFI\BOOT\BOOTX64.EFI` (`install.amd/vmlinuz`, 12 142 528 Б) и `\EFI\BOOT\INITRD.IMG` (`install.amd/initrd.gz`, 24 361 578 Б) | `1fb2fd89c87d07c30012c157ffb87108ff07da305aadd23d6f1ee3f0f3154d6e` |

Двоичный файл сборщика в манифесте — `target/release/od-image-tool`,
SHA-256 `096ea078631ebecb0f15c4b729caece7877de4494fb349214b29e44935808911`.
Сборка обоих медиа заняла 20,5 с.

Размер и набор файлов носителя Setup совпали с записью S7-32 (`verified=true`,
979 файлов, 9 013 129 728 Б); SHA-256 отличается, потому что S7-32 записал
носитель со случайной идентичностью (`5685466b…`, см. ISSUE-831).

## Golden-сверка

```sh
python3 tools/build/make_bench_media.py check --iso-dir ~/projects/open_desktop
python3 tools/build/make_bench_media.py check --iso-dir ~/projects/open_desktop --rebuild
```

Обе команды дали `GOLDEN: MATCH` (код 0) для обоих медиа: хранимый диск равен
записи манифеста, а собранный заново во временном каталоге — байт в байт
хранимому, включая 9-ГиБ носитель Setup. Время `check --rebuild` — 32,6 с
(чтение двух источников, пересборка двух дисков, SHA-256 9 ГиБ дважды).

## Запуск медиа на плате прошивки

ROM собран `tools/build/build_firmware.py --out work/media/firmware.bin`
(4 194 304 Б, SHA-256 `ad2b6b54…c122`), seed NVRAM — `write_nvram_seed`
из `tests/system/firmware_linux_uefi_efivars_acpi.py` (`work/media/seed.nv`).
Runner — `cargo build --release -p od-runner --offline`.

| Прогон | Бюджет | Итог |
|---|---:|---|
| Debian ESP, `--nvme-image`, `--guest linux` | 100 000 000 | бюджет исчерпан, RIP `0x1175b00`, 474 команды чтения NVMe, 24 127 секторов (12,4 МиБ) — загружено ядро `BOOTX64.EFI`, исполняются его байты |
| Debian ESP, `--nvme-image`, `--guest linux` | 3 200 000 000 | остановка `Run(Unsupported { opcode: 233 })` через 1 264 281 412 инструкций, RIP `0x2a7bd43`, байты `2E E9 B7 7A 09 00` (`CS: JMP rel32`), 18 449 смен CR3, 66 прерываний, 1 434 команды чтения (72 482 сектора, 35,4 МиБ); CPL3 — 0 |
| Windows Setup, `--nvme-image`, `--guest windows` | 3 200 000 000 | остановка `MemoryError(Backend(… UnreadableRegion(Mmio)))` через 9 014 439 инструкций на чтении MMIO `0xFC004000` (BAR0 контроллера NVMe), 46 команд чтения (6 083 сектора, 3,0 МиБ) |
| Windows Setup, `--nvme-pci`, `--guest windows` | 50 000 000 | бюджет исчерпан в `bootmgr`, RIP `0x7bb1795`, 208 команд чтения (12 571 сектор, 6,1 МиБ), отказа устройства нет |

Памяти прогона по умолчанию не хватает WinPE: `bootmgr` авторизован по
`db`, читает носитель и останавливается на 1,563 млрд инструкций с экраном
Windows Recovery «There isn't enough memory available to create a ramdisk
device» (`0xc0000017`). С `--ram-mib 4096` носитель Setup грузит `boot.wim`
(624 МиБ чтения) и доходит до бюджета (32 млрд инструкций, 12 с);
подробности — [ISSUE-832](../KNOWN_ISSUES.md#issue-832--решена-windows-setup-перезапускает-машину-на-07-млрд-инструкций).

То есть оба медиа читаются прошивкой как NVMe-диск: ядро Debian загружается
с ESP и исполняется до отказа декодера на `CS: JMP rel32` (класс префиксов
[ISSUE-810](../KNOWN_ISSUES.md#issue-810--сегментные-переопределения-и-префиксы-в-compat32-принятые-расхождения-и-неизменённые-отказы-long64)),
а носитель Setup доходит до `bootmgr`, собственная подсистема хранения
которого обращается к контроллеру по BAR0 `0xFC004000`: без `--nvme-pci`
прогон кончается на нечитаемой MMIO-области. Для бенчей с этим носителем
нужен `--nvme-pci`.

## Проверки

| Проверка | Результат |
|---|---|
| `python3 -I tools/build/test_make_bench_media.py` | 13 тестов, все прошли |
| `cargo test -p od-image-tool --test media --offline` | новый тест воспроизводимости прошёл; `macos_attaches_the_data_disk_read_only` падает в этом окружении на `hdiutil attach` («Device not configured») |
| `python3 tools/build/make_bench_media.py build` | 20,5 с, оба диска и манифест |
| `python3 tools/build/make_bench_media.py check [--rebuild]` | `GOLDEN: MATCH`, код 0 |
| `cargo fmt --all -- --check` | чисто |
| `cargo check -p od-image-tool --all-targets --offline` | чисто |
| `python3 tools/check_layout.py` | 14 ошибок — прежние ссылки на `work/`, новых нет |
| запуск медиа на плате прошивки | ядро Debian и `bootmgr` Setup читаются с диска (см. ниже) |

## Границы

- Это не проверка запуска гостя: Windows Setup, Debian installer и определение
  носителя гостем не проверялись. Носитель Windows — тот же маршрут установки,
  что принимался в S7-32; ESP Debian повторяет расположение PERF-01
  (`BOOTX64.EFI` — ядро с EFI stub, `INITRD.IMG` — initrd), но ядро и initrd
  не прошивка, а файлы установщика Debian.
- Дерево Debian ISO конвертер не принимает: ISO-9660 с записями Rock Ridge
  (ADR-0012 требует для них отдельной поддержки; ISSUE-830). У медиа Linux
  файлы достаёт `7zz`, и конвертер их не проверяет.
- `add-install-file` и `make-data-disk` по-прежнему пишут случайную
  идентичность: их выход побайтно не воспроизводится.
- Быстрый прогон с бюджетом не заменяет приёмку маршрута установки; числа
  производительности здесь не снимались.

## Что осталось

- Поддержка Rock Ridge в разборе ISO-9660 (ISSUE-830), чтобы медиа Linux
  собирались одним инструментом.
- Воспроизводимая идентичность у `add-install-file`/`make-data-disk`, если для
  их выхода понадобится golden-сверка.
- Прогон Setup до экрана выбора языка: при измеренной скорости (около
  1,26 млрд инструкций за прогон Debian, 0,4–30 млн инструкций/с на разных
  участках) 1,2·10¹¹ инструкций — это часы, отдельная задача.
- Сами бенчи с новыми входами: PERF-01 требует kernel из `work/stage4`
  (в этой копии его нет), `windows_boot_bench.py` строит свои фикстуры;
  подключение новых медиа к ним — отдельная задача замера.
