# Методика проверки изображения этапа 10

Статус: методика и эталоны S10-01, допуски показа S10-07 и S10-11. Этот документ не подтверждает работу устройства и окна сам по себе.

Связанные документы: [план этапа 10](../plans/STAGE_10.md), [отчёт](../reports/STAGE_10_REPORT.md), [эталоны и формулы узоров](../../tests/fixtures/guest/stage10/README.md).

## 1. Уровни доказательств

| Уровень | Что проверяется | Инструмент | Pass |
|---|---|---|---|
| 1. Unit-тесты устройства | Регистры, режимы, ошибки, поколение (без пикселей на экране) | `cargo test -p od-machine --offline` (появится в S10-03) | Все тесты проходят; каждая ошибка даёт заявленный класс |
| 2. Headless сравнение кадра | Байты кадра, прочитанного из разделяемой памяти VMHost (S10-06), против эталона | `tests/system/display_compare.py` | 0 отличающихся пикселей при допуске 0 |
| 3. Проверка показа | Offscreen Metal texture (S10-07) читается обратно и сравнивается с эталоном | `display_compare.py` с допуском из таблицы §3 | Отличия в пределах допуска, указанного для этого сценария |
| 4. Ручная проверка окна | Скриншот окна на реальном экране | скриншот в отчёт | Факт для отчёта; не заменяет уровни 2–3 |

Уровень 2 — основной критерий правильности кадра. Уровень 4 никогда не используется как единственное доказательство.

## 2. Формат кадра и эталонов

- Raw-файл `width × height × 4` байта; порядок байтов пикселя в памяти `B, G, R, X`, `X` — зарезервированный байт (в эталонах `0x00`).
- Stride = width × 4, без паддинга в версии 1 (см. S10-02).
- Эталоны генерирует `tools/build/display_pattern.py` (`gradient`, `bars`, `checker`); формулы описаны в [README эталонов](../../tests/fixtures/guest/stage10/README.md). Чужие изображения, скриншоты ОС и большие файлы в Git не хранятся; размер одного эталона не больше 1 MiB.

## 3. Допуски

| Сценарий | Допуск | Причина |
|---|---|---|
| Синтетический узор, передача кадра VMHost → reader (уровень 2) | 0 | Байтовая копия без масштабирования; любое отличие — дефект |
| Показ в offscreen texture 1:1 (уровень 3) | 0 | Масштаб 1:1, без фильтрации; сравнение должно быть точным |
| Cursor overlay с `0 < A < 255` (S10-14, offscreen Metal) | ±1 по B, G, R; 0 по X | Premultiplied BGRA смешивается Metal fixed-point; независимый эталон использует round-half-up, допускается не более одного кода из-за GPU blend rounding. Прозрачность не разрешает менять зарезервированный X байт кадра. Полностью непрозрачные/прозрачные texels сравниваются точно |
| Показ с масштабированием, `fit` (уровень 3, S10-11) | По значению 0 (канал B, G, R, X); по положению семпла допуск ±1 тексель только на точной границе текселя (полоса 0,01 текселя); поля — ровно `00 00 00 00` | Фильтрация nearest: каждый пиксель окна равен значению одного пикселя кадра без смешивания, поэтому отличие по значению недопустимо. Позиция семпла при нецелом масштабе может попасть точно на границу текселя (например 100/64: x = 12), где выбор соседа зависит от округления float у GPU; на этом Mac при тесте 100×100 и 200×50 такие пиксели выбирают нижнего соседа, при 32×24 — верхнего. Вне полосы выбор однозначен |
| Показ `pixel-exact` (уровень 3, S10-11) | 0 | Кадр копируется 1:1 в центр drawable без масштабирования; поля — фон. Если drawable меньше кадра, виден центральный фрагмент кадра (viewport ограничивается drawable, координаты текстуры сужаются), тоже побайтно; при нечётной положительной разности лишний пиксель идёт в правое/нижнее поле, при нечётной отрицательной (кадр больше drawable) срезается слева/сверху (floor-деление) |

Любой допуск, отличный от 0, записывается сюда вместе с причиной и сценарием до того, как им пользуются в проверке.

## 4. Инструменты

- `python3 tools/build/display_pattern.py --width W --height H --pattern {gradient,bars,checker} --seed S --output FILE` — пишет raw-файл и печатает SHA-256. Выход детерминирован.
- **S10-10 измерения пути кадра (принято 2026-11-28):** release-сборка: `cargo build --release -p od-host --offline && swift build --package-path apps -c release`. Замер запускается от обычного пользователя `senya` (uid 501) с nice `-5`: `sudo -n /usr/bin/nice -n -5 /usr/bin/sudo -u senya /bin/sh -c 'id -u; ps -o ni= -p $$; exec python3 tools/bench/display_frame_bench.py --samples 20 --repeats 3 --out-dir docs/reports/data/stage10'`. Runner проверяет uid/nice Python, viewer и VMHost. Он строит test-only guest ODFW probe с реальным framebuffer 1920×1080 или 2560×1600; один C-owner/LoadedFirmwareBoard публикует guest memory через ODFT, viewer сопоставляет поколение с Metal `presentedTime`. Данные CPU ограничены instrumented sections: VMHost memory→slot copy, UI slot→texture copy + render submission; это не полный CPU процесса и не GPU time. Команда собирает 3 повтора × 20 кадров после одного warm-up для двух режимов. Сырые поколения/тайминги, drop counts, drawable/display mode, refresh и fingerprint: [S10-10 JSON, 2026-11-28](../reports/data/stage10/s10-10-display-frame-2026-11-28.json). Сводка результатов, допуски измерения и acceptance status: [отчёт этапа 10, S10-10](../reports/STAGE_10_REPORT.md#s10-10-измерение-пути-кадра--принято-2026-11-28). Это test-only описательный baseline, без A/B сравнения и без заявления об ускорении.
- `python3 tests/system/display_compare.py EXPECTED ACTUAL --width W --height H [--tolerance N]` — код выхода 0 при совпадении в пределах допуска, 1 при отличиях (печатает число отличающихся пикселей и первые 10 координат), 2 при ошибке аргументов, допуска, размера или чтения файла.
- Сборка бинарников для уровней 2–3 (S11-05c; нормативна одна система, SwiftPM): `cargo build -p od-host --offline`, затем `cd apps && swift build`. Бинарники `apps/.build/debug/od-vmhost` и `apps/.build/debug/open-desktop-display-viewer` — значения по умолчанию в `tests/system/display_transport_smoke.py`, `display_viewer_dump_smoke.py`, `display_viewer_scaled_smoke.py`, `cursor_overlay_smoke.py`, `input_channel_smoke.py` (пути можно передать аргументами). Прежние команды `xcrun swiftc` и `target/od-vmhost-smoke` удалены.
- `python3 tests/system/display_end_to_end_smoke.py [--repeat N] [VIEWER [VMHOST]]` (S10-09) — одна команда для цепочки «гостевой probe → устройство → VMHost → разделяемая память → Metal → кадр»: просмотрщик в offscreen режиме запускает VMHost `--display-smoke probe`, скрипт сравнивает дамп `--dump-frame` с эталоном из манифеста S10-08 (`display_probe_bars_64x48_seed0.json`) побайтно, по SHA-256 и через `display_compare.py` с допуском 0, проверяет, что VMHost сообщил `HLT` после `expected_retired` инструкций, и без GPU проверяет отказ при исчерпании бюджета. Код выхода 0 — всё прошло; 1 — проверка не прошла; 3 — `BLOCKED`: просмотрщик сообщил `no Metal device`, цепочка до Metal **не проверена** и это не успех. Это тестовый probe, не ОС: уровень 3 для этого сценария подтверждён только для узора `bars` 64×48 в масштабе 1:1.
- `python3 tests/system/display_failure_smoke.py [--repeat N] [--only 1a,3a,...] [VIEWER [VMHOST]]` (S10-24) — сценарии отказов транспорта и процесса, раздел 6. Код выхода 0 — все прошли; 1 — проверка не прошла; 2 — нет бинарников; 3 — `BLOCKED`: просмотрщик сообщил `no Metal device`, сценарии с состоянием UI через просмотрщик **не проверены** (это не успех). Нужна **debug**-сборка VMHost (хук отказов, раздел 6.1). Узкие XCTest: `(cd apps && swift test --filter DisplayFailureXCTests)` (`apps/vmhost/Tests/DisplayFailureTests.swift`; сначала `cargo build -p od-host --offline`).
- `python3 -m unittest tools/build/test_display_pattern.py` — тесты генератора и сравнения (повторная генерация, зафиксированные хеши эталонов, детекция сдвига одного байта, допуск, ошибка размера).

### S10-18: GOP и сохранение framebuffer после ExitBootServices

Из корня checkout команда ниже собирает release runner и ROM с тестовыми EFI-приложениями, затем пять раз запускает только `ebs` и `gop` по бюджетам из [манифеста эталонов прошивки](../../tests/fixtures/firmware/manifest.json). Она использует проверку одного прогона из [`firmware_boot_smoke.py`](../../tests/system/firmware_boot_smoke.py): сверяет COM1 с эталоном (маскируются только адресозависимые `BS=` и `RT=` CRC), JSON-результат runner, метаданные framebuffer и дамп GOP с `bars` при допуске 0. Windows и benchmark не запускаются.

```sh
set -eu
work="$(mktemp -d)"
export CARGO_TARGET_DIR="$work/target"
cargo build --release -p od-runner --offline
python3 tools/build/build_firmware.py --with-test-apps \
  --out "$work/firmware.bin" --target-dir "$work/firmware-target"
python3 - "$work" <<'PY'
import hashlib
import json
import os
from pathlib import Path
import runpy
import sys
import tempfile

root = Path.cwd()
work = Path(sys.argv[1])
runner = Path(os.environ["CARGO_TARGET_DIR"]) / "release/od-runner"
rom = work / "firmware.bin"
manifest = json.loads((root / "tests/fixtures/firmware/manifest.json").read_text())
run_case = runpy.run_path("tests/system/firmware_boot_smoke.py")["run_case"]
digest = hashlib.sha256(rom.read_bytes()).hexdigest()
with tempfile.TemporaryDirectory(dir=work) as scratch:
    scratch = Path(scratch)
    for name in ("ebs", "gop"):
        case = next(item for item in manifest["cases"] if item["fv_app"] == name)
        for repetition in range(1, 6):
            run_case(runner, rom, digest, scratch, case, repetition)
PY
```

`ebs` должен завершиться `Halted` после проверки физического адреса framebuffer. Для `gop` приложение возвращает `EFI_SUCCESS`; runner фиксирует это firmware stop `code=0x21, detail=0` (поле отчёта `status` — `firmware_stop`, это не код завершения процесса). Метаданные последнего режима должны быть 640×480, `FORMAT = 1`, `STRIDE = 2560`, `generation = 15` и `mode_change_count = 4`; размер кадра — 1 228 800 байт. `QueryMode` при этом проверяет информацию о запрошенных номерах режимов. Эталон `bars` и дамп должны иметь одинаковый SHA-256, а `display_compare.py` — сообщить 0 отличий из 307 200 пикселей.

<a id="s10-22-driver"></a>
### S10-22. Сборка и проверка display-only драйвера без запуска ОС

В драйвере три части.
[odfb.c](../../guest/windows/drivers/display/src/odfb.c) реализует [протокол](../../protocols/guest/DISPLAY_DRIVER_V1.md)
на C, без зависимостей от WDK. [miniport.c](../../guest/windows/drivers/display/src/miniport.c) соединяет его с диспетчером
устройств Windows, управляет отображением ресурсов PCI и опросом.
[vidpn.c](../../guest/windows/drivers/display/src/vidpn.c) отвечает за поддерживаемые пути и режимы дисплея.
Вход через
[DriverEntry и KMDDOD_INITIALIZATION_DATA](https://github.com/microsoftdocs/windows-driver-docs/blob/staging/windows-driver-docs-pr/display/driverentry-of-display-miniport-driver.md).
По [правилам WDDM для дисплея без VSync](https://github.com/microsoftdocs/windows-driver-docs/blob/staging/windows-driver-docs-pr/display/saving-energy-with-vsync-control.md)
не объявлять управление прерываниями развёртки или номер текущей строки.

Для повторения на Apple Silicon нужны Apple Clang, компоновщик LLD с
поддержкой COFF и два официальных пакета Microsoft для разработки.
Использованы [WDK x64 10.0.26100.6584](https://www.nuget.org/packages/Microsoft.Windows.WDK.x64/10.0.26100.6584)
и [SDK C++ 10.0.26100.9457](https://www.nuget.org/packages/Microsoft.Windows.SDK.CPP/10.0.26100.9457).
Взять каталоги `c/Include/10.0.26100.0` обоих пакетов и
`c/Lib/10.0.26100.0/km/x64` из WDK. Они остаются вне Git.
Для просмотра PE нужен `x86_64-w64-mingw32-objdump`.
[Сборщик](../../tools/build/build_windows_display.py) по умолчанию берёт `rust-lld` из установленного Rust для Apple Silicon. Для отдельного `lld-link` указать путь через `--lld`. В командах ниже `WDK_ROOT` и `SDK_ROOT` указывают на каталоги распакованных
пакетов, содержащие `c/`. Сборка гостя отдельная от Cargo workspace.

```sh
src=guest/windows/drivers/display/src
out=work/s10-22
nice -n 10 python3 -B tools/build/build_windows_display.py \
    --wdk-root "$WDK_ROOT" --sdk-root "$SDK_ROOT" --output-dir "$out/oddisplay-x64"
nice -n 10 x86_64-w64-mingw32-objdump -x "$out/oddisplay-x64/oddisplay.sys"
```

Проверить у полученного PE архитектуру AMD64, подсистему Native, точку
входа, таблицы импорта, обработки исключений и перемещений, контрольную
сумму. В импорте не должно быть пользовательских библиотек. Сверить
имя файла в INF, службе и каталоге результата. Пакет предназначен для
временного PCI ID профиля S10-12. Уникальность идентификатора
не подтверждена. Проверка пакета ограничена тестовой конфигурацией.

Проверить отдельно [C-ядро](../../guest/windows/tests/odfb_test.c)
на macOS. Подать корректные и ошибочные параметры ресурсов и таблицы
режимов, менять шаг строки, проверять X-байты, выход за границы, событие,
курсор, сброс и остановку. Воспроизвести в режиме с проверкой адресов
и неопределённого поведения.

```sh
nice -n 10 clang -std=c11 -I"$src" -Wall -Wextra -Werror -O1 -g \
    -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer \
    "$src/odfb.c" guest/windows/tests/odfb_test.c -o "$out/odfb_test"
nice -n 10 "$out/odfb_test"
```

В [межкомпонентном тесте](../../tests/system/odfb_bus.rs) исходный
C-код управляет регистрами `DisplayDevice` через `MachineBus`.
[Адаптер теста](../../tests/system/odfb_bus.c) передаёт ему локальную
память кадра. При записи doorbell содержимое переводится в записи
на шине, затем передаётся сама запись doorbell. Такое подключение
проверяет порядок команд и формат пикселей без запуска Windows.
Оно не проверяет отображение BAR диспетчером PnP.

```sh
export CARGO_TARGET_DIR="$PWD/work/s10-22/cargo"
export CARGO_PROFILE_DEV_CODEGEN_UNITS=1
nice -n 10 cargo build --jobs 1 --offline -p od-machine --lib
nice -n 10 clang -std=c11 -Wall -Wextra -Werror -O1 -I"$src" -c "$src/odfb.c" -o "$out/driver_core.o"
nice -n 10 clang -std=c11 -Wall -Wextra -Werror -O1 -I"$src" -c tests/system/odfb_bus.c -o "$out/test_bus.o"
nice -n 10 rustc --test -D warnings --edition 2024 -C codegen-units=1 \
    -C link-arg="$out/driver_core.o" -C link-arg="$out/test_bus.o" \
    -L dependency="$CARGO_TARGET_DIR/debug/deps" \
    --extern od_machine="$CARGO_TARGET_DIR/debug/libod_machine.rlib" \
    tests/system/odfb_bus.rs -o "$out/test_bus"
nice -n 10 "$out/test_bus" --test-threads=1
```

Для приёмки на целевой ОС остаётся подтвердить назначение перемещаемых
ресурсов на штатной плате, проверить пакет средствами WDK, подготовить
каталог и тестовую подпись. Нужны загрузка и повторная остановка
драйвера, проверка VidPn, смена режима из ОС, снимки экрана и курсора,
контроль интервала опроса и испытания при потере устройства. Установку
или показ кадра нельзя выводить из успешной кросс-сборки.

<a id="s10-22-first-boot"></a>
### S10-22. Первый запуск с локальным комплектом WDK

[Памятка для тестировщика](DISPLAY_FIRST_BOOT.md) охватывает снимок,
[подключение USB только для чтения](../specs/USB_PRINT_SCOPE.md#8-как-подключить-накопитель-к-windows),
подготовку каталога и подписи в Windows, установку и восстановление VM.
Обычная установленная машина использует один PCI-дисплей, параллельные
vCPU и Turbo. Для этого пути не нужны `--display-test-pci` и
`--display-test-disk`.

[Сборщик локального образа](../../tools/build/make_display_test_kit.py)
принимает ровно три неподписанных файла из сборки с `--with-resize`,
исходные архивы Microsoft из раздела [кросс-сборки](#s10-22-driver)
и штатный `od-image-tool`. Архивы NuGet и извлечённые заголовки одной
версии хранятся вне Git. Полученный диск предназначен только для
собственной изолированной тестовой VM, см.
[происхождение инструментов](../policies/DEPENDENCIES.md#подпись-тестового-драйвера-дисплея-s10-22).

```sh
export CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1 RAYON_NUM_THREADS=1
out=work/tmp/display-first-boot
nice -n 10 cargo build --offline --locked --jobs 1 -p od-image-tool
nice -n 10 python3 -B tools/build/build_windows_display.py --with-resize \
    --wdk-root "$WDK_ROOT" --sdk-root "$SDK_ROOT" --output-dir "$out/driver"
nice -n 10 python3 -B tools/build/make_display_test_kit.py \
    --source-root "$out/driver" --wdk-archive "$WDK_ARCHIVE" --sdk-archive "$SDK_ARCHIVE" \
    --image-tool target/debug/od-image-tool --disk "$out/DisplayTest.raw" \
    --readme docs/testing/DISPLAY_FIRST_BOOT.md
nice -n 10 python3 -B -m unittest discover -s tools/build -p test_make_display_test_kit.py
nice -n 10 pwsh -NoProfile -File guest/windows/tests/install_display_presence_test.ps1
```

Здесь `WDK_ARCHIVE` и `SDK_ARCHIVE` задают пути к исходным файлам
`.nupkg` или их побайтовым копиям. Путь к образу должен быть новым.
На диске `OD8PAYLOAD` каталог `OD8\driver` содержит входы для сборки.
Проверить хеши носителя, отсутствие личных ключей и готового CAT, затем
выполнить в госте
[подготовку](../../tools/build/prepare_display_test.ps1) из `OD8\tools\build`.
В отличие от [экспорта готового пакета](#s10-22-wdk-export), подпись
и создание CAT происходят в Windows после подключения носителя.

Ветка `-UseLocalTestCertificate` [сценария WDK](../../tools/build/build_display_package_wdk.ps1)
использует временный неэкспортируемый ключ в личном хранилище пользователя
и экспортирует только открытый сертификат. Доверие и допуск тестовой
подписи — отдельные решения владельца гостевой системы. После проверки
запустить [установщик](../../guest/windows/drivers/display/install-display.ps1)
из собранного каталога. Зафиксировать выбранную службу устройства, код
проблемы и состояние после перезапуска. Не принимать появление пакета
в Driver Store за успешную привязку драйвера.

<a id="s10-22-delivery"></a>
### S10-22. Локальный носитель тестового драйвера

Для macOS нужны [OpenSSL и osslsigncode](../policies/DEPENDENCIES.md#подпись-тестового-драйвера-дисплея-s10-22).
Входом служит каталог из сборки с `--with-resize`. Для каждой подписи
и диска нужны новые пути. Держать пакет и образ только локально,
вне Git, отдельно от системных дисков.

```sh
export CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_CODEGEN_UNITS=1 RAYON_NUM_THREADS=1
out=work/vms/s10-display-test
nice -n 10 cargo build --offline --jobs 1 -p od-image-tool
nice -n 10 python3 -B -m unittest discover -s tools/build -p test_build_display_package.py
nice -n 10 python3 -B -m unittest discover -s tools/build -p test_make_display_delivery_disk.py
nice -n 10 python3 -B -m unittest discover -s tests/system -p test_display_delivery_smoke.py
nice -n 10 python3 -B tools/build/build_display_package.py \
    --source-root work/s10-23/oddisplay-x64 --output-dir "$out/package"
nice -n 10 python3 -B tools/build/build_display_package.py --verify-package "$out/package"
nice -n 10 python3 -B tools/build/make_display_delivery_disk.py \
    --package-dir "$out/package" --image-tool target/debug/od-image-tool \
    --disk "$out/oddisplay.raw"
export OD_NVME_PAYLOAD_IMAGE="$PWD/$out/oddisplay.raw"
export RUST_TEST_THREADS=1 CARGO_PROFILE_TEST_CODEGEN_UNITS=1
nice -n 10 cargo test --offline --jobs 1 -p od-machine --lib \
    read_only_payload_image_round_trips_through_guest_queues -- --ignored --test-threads=1
```

Проверить, что выбран один тест NVMe. Тест работает с копией образа в
памяти, которую контроллер предоставляет только для чтения. Требуются
отказ на запись и совпадение всех секторов после передачи через очереди
в гостевую RAM. Отдельно проверить метку `OD8PAYLOAD`, каталог
`OD8/Display`, совпадение всех шести файлов с пакетом и отсутствие ключей. Для независимого чтения
можно извлечь диск в пустой каталог `nice -n 10 7zz x -mmt=1 -o"$out/readback" "$out/oddisplay.raw"`
и повторить `--verify-package "$out/readback/OD8/Display"`. На копии
изменить байт секции SYS, обновить его SHA-256 в манифесте, повторить
проверку и убедиться, что проверка подписи отклоняет файл.
Указанный на самом диске сертификат позволяет сверить подпись, но для
подтверждения происхождения требуется отдельно известный отпечаток.
Сопоставить с [результатом конкретной сборки](../reports/STAGE_10_REPORT.md#s10-22-delivery).

Пару `--display-test-disk PATH --display-test-sha256 HEX` задают
вручную для уже установленной системы. Путь должен быть абсолютным, без запятых, вне каталогов
`install/` и `logs/` пакета VM. В этом запуске не подключать диски
данных и USB-накопители. Использовать SHA-256 всего файла из записи о подготовке проверенного
носителя. Повторное вычисление хеша из произвольного файла на месте
не подтверждает его происхождение. Для другой сборки нужны её собственные
хеш и отпечаток подписанта.

При запуске установленной `windows-x64` с `system.raw` без старого payload `windows-install run` включает одноэкранный PCI-дисплей независимо от пути и хеша носителя. Пара пути и хеша добавляет только диск.
Для [лабораторного запуска с двумя экранами без ОС](#s10-22-pci-bundle) добавить `--display-test-pci`.
Этот флаг предоставляет устройство из INF и два framebuffer в отдельном
лабораторном режиме. Приёмка PnP остаётся [открытой](../KNOWN_ISSUES.md#issue-904).

Пример параметров для `od-runner windows-install run --bundle DIR`
в лабораторной сборке с `s8-20-nvme-fixture` на macOS, только в
разрешённом окружении Windows.

```text
--display-test-disk /absolute/path/to/oddisplay.raw --display-test-sha256 <64 hex digits>
```

Системный диск занимает первый слот. Второй диск содержит проверенную
копию в оперативной памяти и доступен только для чтения. Параметры
действуют для одного запуска. Не добавлять образ к установочным томам
и не задавать `--data-disk` для него. Лабораторная проверка ниже
не загружает Windows.

```zsh
nice -n 10 cargo test --offline --jobs 1 -p od-runner \
    --features s8-20-nvme-fixture --bin od-runner -- display_test_disk --test-threads=1
```

Для локального образа задать `OD_NVME_PAYLOAD_IMAGE` и
`OD_NVME_PAYLOAD_SHA256`. Значение SHA-256 взять из записи о сборке.
Повторить отдельный тест для конфигурации с четырьмя vCPU.

```zsh
nice -n 10 cargo test --offline --jobs 1 -p od-runner \
    --features s8-20-nvme-fixture --bin od-runner \
    display_test_disk_real_fixture -- --ignored --test-threads=1
```

Проверить, что выбран один тест. На стенде без исполнения гостя
контроллер системного диска сохраняет доступ к записи, дополнительный
остаётся защищённым после запроса ACPI Reset. Все сектора дополнительного
диска должны дать исходный SHA-256. Состояние Windows и установка драйвера
по этому тесту не определяются.

**Проверка условия установки без Windows.** В PowerShell на macOS выполнить
[изолированную проверку](../../guest/windows/tests/install_display_presence_test.ps1).
Она извлекает функцию из установщика и передаёт ей тестовые ответы PnP.
Остальные части установщика не выполняются. Отдельно сверяются модель
из INF и позиция вызова перед PnPUtil. [Результат и хеш нового диска](../reports/STAGE_10_REPORT.md#s10-22-presence).

```sh
DOTNET_PROCESSOR_COUNT=1 nice -n 10 pwsh -NoProfile -NonInteractive \
    -File guest/windows/tests/install_display_presence_test.ps1
```

**Отдельная проверка WDK в разрешённом тестовом окружении Windows.**
В Windows PowerShell 5.1 с доступными WDK, OpenSSL и SignTool вызвать
`tools/build/build_display_package_wdk.ps1 -SourceRoot <исходная-сборка> -OutputDir <новый-каталог>`.
Сначала подписываются SYS, EXE и сценарий установки. Inf2Cat формирует
каталог по INF и подписанному SYS, затем SignTool подписывает CAT.
Передать проверенный пакет для [сборки диска на macOS](#s10-22-wdk-export).

При наличии подготовленного гостевого тестового окружения с разрешённой
загрузкой тестового драйвера проверить отдельно известный отпечаток,
доверие к сертификату и подпись сценария перед запуском. Запускать
`OD8\Display\install-display.ps1` с правами установки драйвера и доступным
SignTool только с проверенного носителя. Скрипт сверяет подписанта
сценария, SYS, EXE и CAT, проверяет членство INF и SYS в каталоге.
Перед вызовом PnPUtil в списке присутствующих устройств требуется точный
Hardware ID `PCI\VEN_4F44&DEV_0001&CC_038000` независимо от регистра.
Ошибка опроса и отсутствие адаптера должны остановить установку. Установщик не меняет BCD и хранилище доверия.
Для пакета macOS без CAT требуется отказ до установки. Успешный код
PnPUtil требует отдельной проверки привязки устройства и режима экрана.

<a id="s10-22-wdk-export"></a>
#### Передача проверенного пакета между Windows и macOS

Подписи, доверие тестовому сертификату и членство INF и SYS в CAT
проверяются в разрешённой среде Windows с SignTool и PowerShell.
Для [создания носителя](../../tools/build/make_display_delivery_disk.py)
используется `od-image-tool` на macOS. В нём используются модули
[доступа к файлам хоста](../../crates/od-host/src/lib.rs), доступные
только на Unix. Выполнять операции по отдельности.

1. В Windows использовать Python 3.13 или новее и временный каталог
   на локальном томе с поддержкой ACL. Для закрытой рабочей копии нужен
   режим [`0o700` на Windows](https://docs.python.org/3.13/library/os.html#os.mkdir).
   После сборки пакета сверить отпечаток сертификата с доверенной
   записью. Из корня репозитория вызвать
   `python tools/build/make_display_delivery_disk.py --package-dir <WDK> --export-verified-wdk <OUT>`
   с новым каталогом вывода. При отказе проверки экспорт использовать
   нельзя. Передать каталог целиком. Отдельно передать полученный
   при успешной проверке SHA-256 файла `delivery-manifest.json`
   доверенным каналом.
2. На macOS задать `DISPLAY_EXPORT` на переданный каталог и
   `DISPLAY_EXPORT_SHA256` на значение из независимой записи Windows.
   Хеш, вычисленный из полученного каталога, не подтверждает происхождение
   файлов. Задать `CARGO_TARGET_DIR` на каталог, где собран `od-image-tool`.
   Указать новый абсолютный путь `OD_NVME_PAYLOAD_IMAGE`.

```zsh
nice -n 10 python3 -B tools/build/make_display_delivery_disk.py \
    --from-verified-export "$DISPLAY_EXPORT" \
    --export-sha256 "$DISPLAY_EXPORT_SHA256" \
    --image-tool "$CARGO_TARGET_DIR/debug/od-image-tool" \
    --disk "$OD_NVME_PAYLOAD_IMAGE"
export DISPLAY_PACKAGE="$DISPLAY_EXPORT/package"
```

Манифест экспорта связывает все семь файлов, включая
`oddisplay.package.json` и `oddisplay.cat`. На macOS проверяется
сохранность этих байтов. Для [подключения диска](#s10-22-pci-boot)
нужен напечатанный при создании SHA-256 всего образа (`output_sha256`).
Сохранить его как `OD_NVME_PAYLOAD_SHA256`. После создания диска проверить
[чтение из гостя](#s10-22-efi-delivery). В гостевой ОС проверка
подписей перед установкой остаётся обязательной.

<a id="s10-22-efi-delivery"></a>
### S10-22. Чтение пакета драйвера из гостевой UEFI

Подготовить [сборку PCI](#s10-22-pci-boot) до получения `od-runner` и
`firmware.bin` без встроенных приложений. Сохранить переменные окружения
и путь `work`. Для `DISPLAY_PACKAGE` использовать шесть файлов
[диагностического пакета](#s10-22-delivery) либо каталог `package/`
из [экспорта WDK](#s10-22-wdk-export) с семью файлами. SHA-256 образа
брать из записи о проверенной сборке. Не указывать системный диск пользователя.

```zsh
(cd firmware/uefi/tests/apps && nice -n 10 cargo build --release --jobs 1 \
    --target x86_64-unknown-uefi --locked --offline --target-dir "$work/uefi-apps" \
    --features s8-20-nvme-fixture --bin display-delivery)
nice -n 10 python3 -B tests/system/display_delivery_smoke.py \
    --runner "$CARGO_TARGET_DIR/release/od-runner" --firmware "$work/firmware.bin" \
    --efi-bin "$work/uefi-apps/x86_64-unknown-uefi/release/display-delivery.efi" \
    --package "$DISPLAY_PACKAGE" --payload-raw "$OD_NVME_PAYLOAD_IMAGE" \
    --payload-sha256 "$OD_NVME_PAYLOAD_SHA256"
```

[Стенд](../../tests/system/display_delivery_smoke.py) создаёт временный
загрузочный диск с собственным [приложением UEFI](../../firmware/uefi/tests/apps/display-delivery/main.rs).
Гостевой код ищет единственный подходящий раздел Basic Data с FAT
на доступном только для чтения NVMe. Файлы из `\OD8\Display` читаются
через Simple File System до EOF. Для каждого требуется размер от 1 байта
до 2 МиБ. Приложение выводит через COM1 имена, размеры и SHA-256 файлов.
Ожидаются совпадения для всех файлов, один маркер завершения,
остановка через HLT и исходный хеш образа до и после запуска.
При открытии `oddisplay.cat` допускается `NOT_FOUND` с пустым
дескриптором. Хост определяет обязательность CAT по формату
`oddisplay.package.json`. Для WDK требуется седьмая запись. В
диагностическом варианте седьмая запись должна вызвать отказ.

Для отрицательного прогона в отдельной копии исходного каталога изменить
один байт SYS, не меняя диск. Требовать отказа при сверке с манифестом.
Для семи файлов отдельно проверить отсутствие или изменение CAT именно
на диске. Зафиксировать новый хеш каждого тестового образа и оставить
неизменным ожидаемый каталог. Требовать отказа по данным COM1.
С неверным хешем носителя отказ должен произойти до старта гостя.
Файлы драйвера в этом опыте не исполняются. См. результаты для
[диагностического диска](../reports/STAGE_10_REPORT.md#s10-22-efi-delivery) и
[передачи семи файлов](../reports/STAGE_10_REPORT.md#s10-22-wdk-export).

<a id="s10-22-pci-bundle"></a>
### S10-22/23. PCI-дисплей и доставка в локальном пакете VM

Использовать ту же [прошивку, пакет и хеш диска](#s10-22-efi-delivery).
Этот опыт выполняется без Windows. Для подготовки состояния нужен
`installed-fixture.efi`, для проверки устройства и диска —
`display-delivery.efi` с отдельной возможностью `display-delivery-installed`.
У сборки исполнителя должна быть включена `s8-20-nvme-fixture`.

```zsh
(cd firmware/uefi/tests/apps && nice -n 10 cargo build --release --jobs 1 \
    --target x86_64-unknown-uefi --locked --offline --target-dir "$work/bundle-uefi-apps" \
    --features display-delivery-installed --bin installed-fixture --bin display-delivery)
bins="$work/bundle-uefi-apps/x86_64-unknown-uefi/release"
nice -n 10 python3 -B tests/system/display_delivery_smoke.py \
    --runner "$CARGO_TARGET_DIR/release/od-runner" --firmware "$work/firmware.bin" \
    --installed-bundle --seed-efi-bin "$bins/installed-fixture.efi" \
    --efi-bin "$bins/display-delivery.efi" --package "$DISPLAY_PACKAGE" \
    --payload-raw "$OD_NVME_PAYLOAD_IMAGE" --payload-sha256 "$OD_NVME_PAYLOAD_SHA256"
```

Сценарий создаёт собственный временный пакет VM. Сначала загружает
`installed-fixture.efi` для получения состояния TPM и NVRAM после
гостевого Shutdown. Затем запускает `windows-install run` с
`--display-test-pci` и парой пути и хеша. На системном диске находится
только собственная ESP. Для второго запуска используются файлы состояния
первого. Диск драйвера подключается только для чтения. Ожидаются
два успешных завершения с 2 и 4 чередуемыми vCPU.

В COM1 перед списком файлов должна быть ровно одна строка
`OD8-DISPLAY-PCI 4f44:0001 dual-bar no-accelerator`. Приложение
читает ECAM по карте прошивки. Для `00:03.0` проверяются VID и DID,
класс, разрешение памяти и начальные адреса BAR1 и BAR2. В слоте
`00:0b.0` чтение идентификатора должно дать все единицы. Для файлов
действуют [те же проверки](#s10-22-efi-delivery). После `COMPLETE`
ожидаются Shutdown, публикация состояний и неизменный SHA-256 носителя.
Сам Shutdown недостаточен для успеха, так как приложение вызывает
его и после `FAIL`. Регистрация драйвера и вывод изображения в ОС
остаются отдельными проверками.

<a id="s10-23-dual-guest"></a>
### S10-23. Два кадра EFI и запрос размера через VMHost

Нужны macOS, Xcode с XCTest, прошивка, носитель и переменные из
[проверки пакета VM](#s10-22-pci-bundle). Собрать обычную
`libod_host.a` для Swift и лабораторный `od-runner` с
`s8-20-nvme-fixture`. В этом опыте участвует только собственный
код EFI. В системе гостя нет Windows.

Из корня репозитория подготовить отдельную сборку. Новая папка для
каждой сборки нужна, так как изменение содержимого внешнего объектного
файла по тому же пути само по себе не требует повторной компоновки
приложения Cargo.

```zsh
export CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1 CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
export CARGO_PROFILE_DEV_CODEGEN_UNITS=1 SWIFTPM_MAX_CONCURRENT_OPERATIONS=1
export RAYON_NUM_THREADS=1
out="$(mktemp -d "$work/dual-XXXXXX")"
src=guest/windows/drivers/display/src
flags=(--target=x86_64-pc-windows-msvc -std=c11 -ffreestanding -fno-builtin
       -fno-stack-protector -fno-vectorize -fno-slp-vectorize -mno-red-zone
       -O2 -Wall -Wextra -Werror -I"$src")
nice -n 10 clang "${flags[@]}" -c "$src/odfb.c" -o "$out/odfb.obj"
nice -n 10 clang "${flags[@]}" -c guest/windows/tests/odfb_efi.c -o "$out/odfb_efi.obj"
args=(--release --jobs 1 --target x86_64-unknown-uefi
      --manifest-path firmware/uefi/tests/apps/Cargo.toml --locked --offline
      --target-dir "$out/apps")
nice -n 10 cargo build "${args[@]}" --features display-delivery-installed --bin installed-fixture
nice -n 10 cargo rustc "${args[@]}" --features display-delivery-dual --bin display-delivery -- \
    -C "link-arg=$out/odfb.obj" -C "link-arg=$out/odfb_efi.obj"
bins="$out/apps/x86_64-unknown-uefi/release"
unset OD_GRAPHICS_LAB_LIBRARY OD_GRAPHICS_LAB_DDI_IMAGE OD_DUAL_EFI_LAB
nice -n 10 swift build --package-path apps --build-system native --build-tests --jobs 1 \
    --scratch-path "$out/swift" \
    -Xswiftc -j1 -Xswiftc -disable-batch-mode -Xswiftc -num-threads -Xswiftc 1
nice -n 10 python3 -B tests/system/display_delivery_smoke.py \
    --runner "$CARGO_TARGET_DIR/release/od-runner" --firmware "$work/firmware.bin" \
    --installed-bundle --seed-efi-bin "$bins/installed-fixture.efi" \
    --efi-bin "$bins/display-delivery.efi" --package "$DISPLAY_PACKAGE" \
    --payload-raw "$OD_NVME_PAYLOAD_IMAGE" --payload-sha256 "$OD_NVME_PAYLOAD_SHA256" \
    --dual-display-xctest "$out/swift/debug/OpenDesktopPackageTests.xctest"
```

Сценарий создаёт временную машину и запускает только
`WindowsRunnerXCTests.testDualPCIDisplayGuest`. Через
`WindowsMachineRunner` и два [канала ODEF](../../protocols/control/EXECUTOR_CHANNELS_V1.md#odef-second)
приходят кадры в один сокет уведомлений ODFT v4 с двумя объектами
памяти. Клиент EFI вызывает `OdStart`, `OdStartSecondary`,
`OdSetMode` и `OdPresent` из того же [C-ядра](../../guest/windows/drivers/display/src/odfb.c),
которое использует минипорт. Гостевая программа работает с реальными
адресами BAR через MMIO.

Сначала дождаться двух одноцветных кадров 640×480. Для экрана 0
каждый пиксель BGRX равен `20 40 e0 00`, для экрана 1 — `e0 40 20 00`.
После этого `FrameReader` отправляет запрос 800×600. Гостевой
`OdPoll` должен получить его для экрана 0, а `OdCompleteModeRequest`
вернуть `OD_MODE_REQUEST_COMPLETED`. Ожидается кадр 800×600
с пикселями `20 d0 20 00`. Повторно прочитать кадр второго выхода
и сравнить с исходным. Его режим и пиксели должны сохраниться.
Проверить маркер `OD8-DISPLAY-DUAL COMPLETE screen0=800x600 screen1=640x480`,
завершение Shutdown, содержимое диска и счётчики двух каналов.

Проверка вне экрана использует получатель окна без AppKit. Источник
запроса со стороны [реального окна](#s10-23-host) проверяется отдельно.
[Результаты](../reports/STAGE_10_REPORT.md#s10-23-dual-guest).

<a id="s10-22-parallel-pci"></a>
### S10-22. Один PCI-дисплей с параллельными vCPU и Turbo

В локальной сборке `windows-install run` при запуске установленной машины с системным диском без старого payload добавляет `--display-pci` в аргументы `boot-firmware`. Для воспроизведения без Windows использовать только собственную прошивку и ESP с `ebs.efi`. В [сценарии ниже](#s10-22-pci-boot) выполнить команды от `work="$(mktemp -d)"` до создания `system.raw` включительно. Для этого сценария диск драйвера и переменные `OD_NVME_PAYLOAD_*` не нужны.

```zsh
export CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1 CARGO_PROFILE_TEST_CODEGEN_UNITS=1
nice -n 10 cargo test --offline --jobs 1 -p od-machine --features s8-20-nvme-fixture --lib -- display_pci tracked_mmio_dispatch_follows_relocated_shared_display_bar0 --test-threads=1
nice -n 10 cargo test --offline --jobs 1 -p od-runner --features s8-20-nvme-fixture --bin od-runner -- display_pci display_test_pci --test-threads=1
for cpus in 2 4; do
    dir="$work/pci-$cpus"
    mkdir "$dir"
    cp "$work/system.raw" "$dir/system.raw"
    nice -n 10 "$CARGO_TARGET_DIR/release/od-runner" boot-firmware \
        --image "$work/firmware.bin" --budget 100000000 --cpu-loop unified --guest windows \
        --parallel --turbo-order tso --turbo-stats --xhci --vcpus "$cpus" --ram-mib 512 \
        --nvme-pci --disk "$dir/system.raw" --disk-write-cache "$dir/system.raw" --display-pci \
        --com1-out "$dir/com1.bin" --framebuffer-out "$dir/frame.bgrx" \
        >"$dir/run.json" 2>"$dir/run.err"
done
```

В обоих запусках ожидать в COM1 `OD-UEFI ebs checking GOP framebuffer` и завершающий `!`. Для проверки вывода цветных полос использовать `firmware-gop.bin` с `--fv-app gop` и [сравнение кадров](#s10-22-pci-boot). Не использовать образ системы пользователя.

<a id="s10-22-pci-boot"></a>
### S10-18/22/23. Два выхода PCI и носитель с драйвером без ОС

В прямом запуске `boot-firmware` можно совместить
[проверенный образ](#s10-22-delivery) с лабораторной функцией
[дисплея](../specs/DISPLAY_DEVICE.md#31-pci-profile-дисплея-s10-12-test-only).
Задать абсолютный путь `OD_NVME_PAYLOAD_IMAGE` и его
`OD_NVME_PAYLOAD_SHA256` из записи о сборке. Использовать новую рабочую
папку. Содержимое системного диска создаётся только из `ebs.efi`.
Параметр `--guest windows` нужен для выбора модели исполнения.
Установочный образ и пользовательские диски здесь не нужны.

Команды из корня репозитория выполняются последовательно. Для повтора
на четырёх vCPU заменить `--vcpus 2` на `--vcpus 4 --xhci` и использовать
новый рабочий каталог. Первый запуск загружает приложение с тестового
диска. Во втором запуске `--fv-app gop` выбирает тест из ROM.

```zsh
set -eu
: "${OD_NVME_PAYLOAD_IMAGE:?}" "${OD_NVME_PAYLOAD_SHA256:?}"
work="$(mktemp -d)"
export CARGO_TARGET_DIR="$work/target" CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 RAYON_NUM_THREADS=1
nice -n 10 cargo build --release --jobs 1 --locked --offline \
    --config profile.release.lto=false --config profile.release.opt-level=1 \
    -p od-runner --features s8-20-nvme-fixture --bin od-runner
nice -n 10 python3 tools/build/build_firmware.py --s8-20-nvme-fixture \
    --target-dir "$work/fwtarget" --out "$work/firmware.bin"
nice -n 10 python3 tools/build/build_firmware.py --s8-20-nvme-fixture --with-test-apps \
    --target-dir "$work/fwtarget" --out "$work/firmware-gop.bin"
(cd firmware/uefi/tests/apps && nice -n 10 cargo build --release --jobs 1 \
    --target x86_64-unknown-uefi --locked --offline --bin ebs --target-dir "$work/uefi-apps")
nice -n 10 python3 tools/build/make_test_disk.py --esp-fat32 \
    --bootx64 "$work/uefi-apps/x86_64-unknown-uefi/release/ebs.efi" --out "$work/system.raw"
for app in ebs gop; do
    dir="$work/$app"
    mkdir "$dir"
    cp "$work/system.raw" "$dir/system.raw"
    rom="$work/firmware.bin"
    opts=()
    if [[ "$app" == gop ]]; then
        rom="$work/firmware-gop.bin"
        opts=(--fv-app gop)
    fi
    rc=0
    nice -n 10 "$CARGO_TARGET_DIR/release/od-runner" boot-firmware \
        --image "$rom" --budget 60000000 --cpu-loop unified --guest windows \
        --vcpus 2 --no-turbo --nvme-pci --disk "$dir/system.raw" \
        --disk-write-cache "$dir/system.raw" \
        --display-test-disk "$OD_NVME_PAYLOAD_IMAGE" \
        --display-test-sha256 "$OD_NVME_PAYLOAD_SHA256" --display-test-pci \
        --stop-snapshot "$dir/stop.json" --com1-out "$dir/com1.bin" \
        --com1-live "$dir/com1.live" --framebuffer-out "$dir/frame.bgrx" \
        "${opts[@]}" > "$dir/run.json" || rc=$?
    [[ "$app" == ebs && "$rc" == 0 || "$app" == gop && "$rc" == 6 ]] || exit 1
done
nice -n 10 python3 tools/build/display_pattern.py --width 640 --height 480 \
    --pattern bars --seed 0 --output "$work/bars.raw"
nice -n 10 python3 tests/system/display_compare.py "$work/bars.raw" \
    "$work/gop/frame.bgrx" --width 640 --height 480 --tolerance 0
```

В `ebs/com1.bin` обязательны строка `OD-UEFI ebs checking GOP framebuffer`
и последний байт `!`. Проверить `completed`, `halted`, размер
3 145 728 байт и пиксель `56 34 12 00` в начале BGRX. Для `gop`
обязательны `EFI_SUCCESS`, `firmware_stop`, код прошивки `0x21` и
нулевой `detail`. Статус процесса 6 допустим только для этого результата.
Сверить метаданные и SHA-256 дампов с [отчётом](../reports/STAGE_10_REPORT.md#s10-22-pci-boot).
Для контроля повторить без `--display-test-pci`. В обоих случаях
GOP выводит только экран 0.

Отдельные проверки регистров PCI, границ инструкций, памяти экранов
и переноса дисков через сброс выполняются так.

```zsh
nice -n 10 cargo test --offline --jobs 1 -p od-machine --features s8-20-nvme-fixture \
    --lib -- display_pci display_bar windows_interleaved --test-threads=1
nice -n 10 cargo test --offline --jobs 1 -p od-runner --features s8-20-nvme-fixture \
    --bin od-runner -- display_test_ input_channel:: --test-threads=1
```

В `display_test_pci_delivers_odei_mode_request_and_guest_commits_it`
тестовая ROM на плате с двумя vCPU и xHCI должна увидеть в BAR0
запрос 1280×720, применить режим, ответить с тем же номером события
и завершиться с `P` в COM1. Проверяются `Accepted`, активные 1280×720
и одна корректная запись канала. Тест записывает ODEI v2 в настоящий
канал до запуска. Интервал опроса в тесте равен нулю, штатный интервал
остаётся прежним. Окно и KMDOD в этой проверке не участвуют.

Повторить и [отдельный тест с реальным образом](#s10-22-delivery),
который по умолчанию пропускается.

<a id="s10-23-driver"></a>
### S10-23. Изменение разрешения и второй выход KMDOD

Проверять по отдельности согласование режима, доступность второго
выхода и наличие кадра. Запрос начинается в `post_mode_request` модели.
До подключения окна через VMHost это первая доступная точка теста.
Методика [сборки драйвера и тестов шины](#s10-22-driver) остаётся общей.

**Согласование режима.** Для экрана 0 передать через модель размер,
отсутствующий в `MODE_TABLE`. Проверить, что после опроса сохранены номер
запроса и оба размера, старый режим ещё активен и нет преждевременного
`ACCEPT`. Проверить замещение запроса, опоздавший ответ, отказ приложения,
ошибку установки и сброс. После успешной установки сверить активный
режим и шаг строки. До нового кадра прежний буфер не должен выдаваться
за изображение в новом режиме.

**Два экрана.** На модели с `CAPS.SECOND_SCREEN` передать драйверу
отдельное отображение памяти второго экрана. Выбрать разные разрешения
и рисунки. Проверять текущий режим, счётчик и все байты каждого
изображения через соответствующий метод чтения шины. Отключить экран 1,
проверить отсутствие доступного нового кадра и неизменность экрана 0.
Повторить восстановление после сброса с активным и выключенным
экраном 1. Для проверки ошибок подать пересекающиеся или неверные
ресурсы. Обычный профиль с одним экраном должен по-прежнему работать.

**Граница модели.** На шине используются две области framebuffer
и общее окно регистров из [§16](../specs/DISPLAY_DEVICE.md#16-второй-экран-s10-15).
В минипорте источнику 1 требуется второй самостоятельный ресурс памяти
с апертурой 64 МиБ. Отображаются первые 36 МиБ. Драйвер должен сверить
адреса с регистрами устройства и отказаться от запуска при расхождении.
В [одноэкранном PCI-профиле](../specs/DISPLAY_DEVICE.md#31-pci-profile-дисплея-s10-12-test-only) второй апертуры нет. Два выхода доступны в отдельной лабораторной конфигурации с BAR2.

**Приложение сеанса.** Опция `--with-resize` добавляет к результатам
сборки [odresize.exe](../../guest/windows/agent/src/display_resize_main.cpp).
Использовать Apple Clang++ и `x86_64-w64-mingw32-g++` для линковки
с GDI32 и USER32. Без опции эти инструменты не требуются. В обоих
случаях INF устанавливает только минипорт. Для повторения на Mac:

```sh
out=work/s10-23
nice -n 10 python3 -B tools/build/build_windows_display.py --with-resize \
    --wdk-root "$WDK_ROOT" --sdk-root "$SDK_ROOT" --output-dir "$out/oddisplay-x64"
nice -n 10 clang++ -std=c++20 -Wall -Wextra -Werror -O1 -g \
    -fsanitize=address,undefined -fno-sanitize-recover=all \
    guest/windows/tests/display_resize_test.cpp -o "$out/resize_test"
nice -n 10 "$out/resize_test"
```

В [тесте приложения](../../guest/windows/tests/display_resize_test.cpp)
вызовы диспетчера дисплеев заменены обратными вызовами. Проверяются
повторный опрос, исчезновение устройства, замена запроса между проверкой
и применением, отказ, ошибка установки и недопустимые ответы.

При проверке в Windows после установки подписанного тестового драйвера
вручную запустить один экземпляр `odresize.exe` в интерактивном сеансе.
Проверить, что утилита выбирает активный источник 0 тестового адаптера,
даже если основным монитором Windows выбран другой. Снять результаты
`CDS_TEST`, временного переключения через `ChangeDisplaySettingsExW`,
обратного вызова `CommitVidPn` и ответа устройства. Отдельно проверить
размер вне обычной таблицы, смену на том же источнике, отказ ОС и смену
порядка двух мониторов. Понадобится проверить обновление кэша режимов
Windows, раскладку рабочего стола, масштаб, программный курсор и питание.
Запуск приложения не входит в процедуру установки INF.

<a id="s10-23-host"></a>
### S10-23. Проверка окна и PCI без Windows

Из корня worktree на macOS с доступом к оконному сеансу запустить
последовательно. Для SwiftPM предварительно собрать библиотеку в
`target/debug`. Использовать один и тот же каталог SwiftPM при повторе.

```sh
export CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1 RAYON_NUM_THREADS=1
export CARGO_PROFILE_DEV_CODEGEN_UNITS=1 CARGO_PROFILE_TEST_CODEGEN_UNITS=1
nice -n 10 cargo test --offline --jobs 1 -p od-machine --lib -- display_bar display_pci two_screen_pci display_device::tests pci_ecam::tests stage10_display_probe::tests second_screen second_framebuffer --test-threads=1
nice -n 10 cargo test --offline --jobs 1 -p od-runner --bin od-runner -- input_channel:: input_fd --test-threads=1
nice -n 10 cargo build --offline --jobs 1 -p od-host --lib
export OD_S10_11_NATIVE_RESIZE=1 OD_S10_23_NATIVE_RESIZE=1
nice -n 10 swift test --package-path apps --scratch-path "target/swift-resize" --build-system native --jobs 1 -Xswiftc -j1 -Xswiftc -disable-batch-mode -Xswiftc -num-threads -Xswiftc 1 \
    --no-parallel --filter 'MachineWindowOverlayXCTests|MachineWindowTextXCTests|MachineWindowCloseXCTests|WindowsRunnerXCTests/test(?!Seqlock)|WindowsExecutorXCTests|WindowScalingXCTests|MachineWindowDisplayModeGateXCTests|WindowModeRequest|WindowResize|MachineWindowResize|ViewportXCTests|DisplayModeRequest|ResizeXCTests'
nice -n 10 python3 -B tests/system/vmhost_windows_install_smoke.py --vmhost "target/swift-resize/debug/od-vmhost" --runner "$PWD/tests/system/windows_install_stub_runner.py" --only manual unattended
```

В `MachineWindowResizeXCTests` требуется исполнение проверки настоящего
окна без пропуска. При двух изменениях размера получить последний
размер в физических пикселях, исключить повтор после перерисовки.
Проверить запрет отправки из второго окна и в старом сеансе, фрагменты
записей, переполнение канала и отбрасывание запросов прежней платы.
В тестах платы сверить раздельные кадры при перемещении BAR1 и BAR2.
Самостоятельно проверить в гостевой ОС установку режима по запросу и
двухэкранную конфигурацию при доступности штатной PCI-платы.

<a id="s10-26-reproduction"></a>
### S10-26: единая команда проверки G1–G3

Из корня чистого checkout, в обычной macOS-сессии с доступным Metal. Требуются Rust/Cargo с зависимостями в offline cache, штатный Xcode/Swift toolchain с macOS SDK и Python 3 (см. [стенд](STAND.md)); debug-сборка обязательна для fault hooks S10-24. Проверенная конфигурация: Mac15,11, arm64, macOS 26.7.1 build 25G241, rustc 1.99.0, Apple Swift 6.4, Python 3.15.2, uid 501/nice 0. Это smoke-проверка, не новый benchmark:

```sh
cargo build -p od-host --offline &&
SWIFTPM_MODULECACHE_OVERRIDE=/private/tmp/od-s10-26-modulecache CLANG_MODULE_CACHE_PATH=/private/tmp/od-s10-26-modulecache swift build --package-path apps --disable-sandbox &&
python3 tests/system/display_end_to_end_smoke.py --repeat 5 apps/.build/debug/open-desktop-display-viewer apps/.build/debug/od-vmhost &&
python3 tests/system/display_failure_smoke.py apps/.build/debug/open-desktop-display-viewer apps/.build/debug/od-vmhost
```

Составная команда проверена на чистом `dd10192` 2026-11-28: exit 0, последние сообщения — `display end-to-end smoke ok (5 consecutive run(s))` и `display_failure_smoke: ok (1 run(s))`; все 12 failure-сценариев прошли. SwiftPM cache overrides и `--disable-sandbox` соответствуют проверенному запуску вне workspace sandbox. Exit 3 (`BLOCKED`, Metal недоступен) не является PASS. Это воспроизведение двух обязательных smoke S10-26; исходные screenshots, измерения и отдельные unit/integration проверки перечислены в [отчёте G1–G3](../reports/STAGE_10_REPORT.md#s10-26-gates-g1-g3). Ограничение macOS для повторного `ftruncate` остаётся в ISSUE-672. G4–G5 остаются открыты: команда не проверяет гостевые ОС или display-only драйверы и не принимает этап 10 целиком.

<a id="s10b-lab"></a>
### Стенд S10B без Windows

Запускать из корня репозитория на macOS с Metal. Нужны Rust, Xcode,
SwiftPM и Python 3. Тесты шины исполняются и без запуска VMHost.

```sh
cargo test --offline -p od-machine --features graphics-lab --lib graphics_lab
cargo test --offline -p od-host --lib display::tests::
cargo build --offline -p od-host
swift build --package-path apps --product od-vmhost
swift build --package-path apps --product open-desktop-display-viewer
python3 tests/system/graphics_lab_smoke.py --expect-unsupported \
  --vmhost apps/.build/debug/od-vmhost \
  --viewer apps/.build/debug/open-desktop-display-viewer
python3 tests/system/graphics_lab_smoke.py --build
```

Для отрицательного контроля снять `OD_GRAPHICS_LAB_LIBRARY` из окружения и
использовать обычный каталог сборки. Обычный VMHost должен отвергнуть
`--graphics-lab` до создания файла. Оба приложения должны отвергнуть
все четыре профиля `graphics-*` при разборе аргументов. Положительный
запуск собирает отдельные артефакты Cargo и SwiftPM с включённой
возможностью `graphics-lab`.
Оба запуска подписывают временную копию VMHost ad-hoc с Hardened Runtime
и [entitlements VMHost](../../apps/vmhost/Configuration/vmhost.entitlements).
Проверить подпись, флаг runtime и разрешение JIT до запуска. Подпись
предназначена для локального теста, она не подтверждает выпускную сборку.

Положительная проверка требует реального GPU. Инициатор в VMHost открывает
[очередь](../../protocols/guest/GRAPHICS_PROTOCOL_V1.md), создаёт поверхность,
читает результат её обнуления, очищает заданным цветом, дважды получает
изображение и уничтожает поверхность. Проверить номера принятых команд,
завершение командного буфера и сигнал события, ACK каждого результата и
скрытие IMAGE после ACK. Повтор не должен изменить ни одного байта.

Эталон строится независимо из RRGGBB. Для каждого из случаев 1×1
`191970`, 799×599 `d83a21`, 800×600 `21a7e4` и 800×600 `191970`
требовать ровно `width × height × 4` байт B,G,R,0 без пропусков, с
допуском 0, включая X. Последний случай соответствует [A](../specs/GRAPHICS_ACCELERATION_SCOPE.md).
В этой проверке наблюдается результат PRESENT на границе устройства.
До проверки кадра дисплея, транспорта и окна результат не является
доказательством показа. [Фактические прогоны](../reports/STAGE_10_REPORT.md#s10b-lab).

Для проверки ошибок очереди и моста Metal в тестовом процессе выполнить

```sh
cargo test --offline -p od-host --features graphics-lab --lib graphics_lab::tests::
cargo test --offline -p od-host --features graphics-lab --lib graphics_lab::display::
```

В первом наборе инъекция ошибки выделения ограничена одним экземпляром.
Проверить, что отказ на первом TARGET не меняет значение события,
успешный повтор может подать сигнал 2, а освобождение поверхности на CPU
после PRESENT с номером 3 оставляет событие равным 3. Повторное создание
и чтение должны дать 5 и 6 и полностью нулевой пиксель. Отдельно
проверяются потеря backend и отклонение позднего ответа моделью.

В тестах создания контекста поочерёдно отказать в выделении очереди,
события, самого контекста, слушателя и блокировки. Выходной указатель
должен быть обнулён при каждом отказе. Повторить штатное создание.
На живой очереди отдельно отказать в выделении командного буфера для
TARGET и CLEAR. Проверить, что первый отказ допускает создание чистой
поверхности, а второй сохраняет ранее записанные пиксели. После ACK
повторить с новым номером и сверить результат через PRESENT.

Для принятой команды различать отказ до отправки на GPU и ошибку
исполнения после неё. В тестах VERTICES и PRESENT отдельно отказать
в выделении буфера вершин и буфера чтения текстуры. Проверить, что
событие прежнее, слот содержит DONE с NO_MEMORY, устройство остаётся
в READY и до ACK нельзя продолжить очередь. Сохранить опубликованный
кадр и его поколение. После ACK повторить команду с новым номером и
проверить результат на реальном Metal.

Второй набор использует одну шину с графическим устройством и дисплеем.
После PRESENT проверить принадлежность ключа, статус, активный режим и
ревизию настройки. Исполнять через существующий интерпретатор фрагменты
`MOV EAX,[RBX]` и `MOV [RBX],EAX` для переноса пикселей. Адреса и цикл
задаёт тест. После doorbell проверить ошибку кадра и прирост поколения.
Сравнить все байты неравномерной поверхности 3×2 и A 800×600 при нулевом
допуске. На том же устройстве повторить PRESENT без изменения поверхности,
затем сменить цвет на `21a7e4` и проверить все байты третьего поколения.
После ACK послать PRESENT с ненулевым аргументом A. Требовать BAD_ARGUMENT,
неизменные LAST, номер поколения и содержимое кадра.
Для смены эпохи, неуспешного запроса, неподходящего экземпляра,
номера или ревизии режима требовать отказ без нового поколения.

Для входов B набор `od-machine` выше проверяет отдельную функцию
`snapshot_input`. Её вызывает единственный владелец шины без параллельных
записей vCPU, DMA и сторонних указателей на RAM. Проверить размеры OP2…4,
выравнивание, переполнение, физическую разрядность и размещение целиком в
одном регионе RAM. Требовать отказ для ROM, Reserved, MMIO, framebuffer и
перехода между соседними регионами RAM. После копирования затереть исходные
данные и проверить сохранённые байты. Профиль A для `--graphics-lab`
для операций 2, 3, 4 и 6 возвращает UNSUPPORTED. Проверка SUBMIT
в программируемом профиле описана ниже.

Тесты сцены B исполняются в процессе Rust на macOS с реальным Metal.

```sh
export CARGO_PROFILE_DEV_CODEGEN_UNITS=1 CARGO_PROFILE_TEST_CODEGEN_UNITS=1
nice -n 10 cargo --config 'profile.test.package.od-host.debug=0' test --offline -p od-host --features graphics-lab --lib --jobs 1 -- --test-threads=1 --nocapture graphics_lab::shader:: graphics_lab::triangle::
```

Для декодера сравнивать с собственными вручную заданными словами и
проверять класс ошибки до обращения к GPU. В тесте рисунка получить
MSL из проверенных токенов, скомпилировать системным компилятором и
передать три позиции по 12 байт. В независимом эталоне проверять знаки
ориентированных площадей в центрах пикселей на удвоенных целочисленных
координатах. В B должны совпасть 60 000 жёлтых пикселей и 420 000
фоновых. Допуск 0 во всём кадре. Проверить также повтор, другой цвет,
изменённый порядок вершин и коллизию ключей кеша. Счётчики создания
функций и pipeline проверяют переиспользование, измерений времени здесь нет.
Повторить B по копиям обеих программ и вершин после стирания данных в RAM.
В отдельном тесте прогреть кеш и поочерёдно подавить уведомления CPU
о завершении командного буфера и о событии. Сверить маску инъекции после
отправки буфера. При тайм-ауте следующая попытка в той же сессии должна
получить DEVICE_LOST. Проверить кадр, прежние счётчики кеша и следующее
значение события в другой открытой сессии. При пересоздании потерянной
сессии сверить весь кадр и первое значение события. GPU продолжает
исполнять командный буфер. Эта проверка отдельной сессии обходит очередь.
Проверка DRAW на шине проводится дополнительно.

Для [правила верхнего и левого ребра](../specs/SHADER_TRANSLATION.md#3-ir-и-ресурсы)
в отдельной сессии Metal из процесса Rust использовать квадрат
с углами `(12.5, 37.5)` и `(162.5, 187.5)` в координатах окна.
Разрезать его из правого верхнего угла в левый нижний. Нарисовать
половины по отдельности на одном и том же фоне. Для целочисленных
индексов пикселя вычислить `u = x − 12`, `v = y − 37`. Проверить
независимо обе половины в каждом пикселе кадра 800×600. Покрытие
квадрата требует `0 ≤ u < 150` и `0 ≤ v < 150`. Первая половина
занимает `u + v < 150`, вторая остальное. Все центры на общей диагонали
внутри квадрата должна покрывать только вторая половина. Для обратного
обхода и нулевой площади при той же лицевой стороне требовать неизменный
фон. Любое отличие байтов или отсутствие завершения Metal считать ошибкой.

<a id="s10b-ddi"></a>
#### Direct3D 11. Проверка UMD и KMD через Metal

Этот стенд работает на Apple Silicon. Установить `WDK_ROOT` и `SDK_ROOT`
по [методике S10-22](#s10-22-driver). Используются заголовки Windows
и штатный компилятор macOS. Все команды ниже выполняются по порядку
из корня worktree в zsh.

```zsh
set -e
export CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1 RAYON_NUM_THREADS=1
export CARGO_PROFILE_TEST_CODEGEN_UNITS=1 CARGO_PROFILE_DEV_CODEGEN_UNITS=1
out="$PWD/work/s10b-d3d11"
mkdir -p "$out"
s=guest/windows/drivers/display/src
t=guest/windows/tests
for unit in odgx od3d11; do
    nice -n 10 clang -std=c11 -Wall -Wextra -Werror -pedantic -O1 -g \
        -fsanitize=address,undefined -fno-sanitize-recover=all \
        "$s/$unit.c" "$t/${unit}_test.c" -o "$out/${unit}_test"
    nice -n 10 "$out/${unit}_test"
done
wi="$WDK_ROOT/c/Include/10.0.26100.0"
si="$SDK_ROOT/c/Include/10.0.26100.0"
flags=(-std=c11 -ffreestanding -fms-extensions -fms-compatibility-version=19.40
       -D_WIN32_WINNT=0x0a00 -DNTDDI_VERSION=0x0A000008 -DWIN32_LEAN_AND_MEAN
       -isystem "$si/shared" -isystem "$si/um" -isystem "$wi/um" -isystem "$wi/shared"
       -isystem "$wi/km/crt" -isystem "$si/ucrt" -I"$s" -I"$t" -Werror -Wall -Wextra
       -Wno-pragma-pack -Wno-ignored-attributes -Wno-nonportable-include-path -O2 -fno-builtin)
for src in "$s/od3d11.c" "$s/od3d11_ddi.c" "$t/od3d11_ddi_test.c"; do
    nice -n 10 clang --target=x86_64-pc-windows-msvc -D_AMD64_ "${flags[@]}" \
        -c "$src" -o "$out/${src:t:r}.obj"
done
lld="$(rustc --print sysroot)/lib/rustlib/aarch64-apple-darwin/bin/rust-lld"
nice -n 10 "$lld" -flavor link /threads:1 /dll /noentry /nodefaultlib /machine:x64 \
    /release /timestamp:0 /opt:ref /opt:icf "/out:$out/od3d11_lab.dll" \
    "$out/od3d11.obj" "$out/od3d11_ddi.obj"
```

В DLL два тестовых экспорта. Файл теста не линкуется с ней. Для
проверки переносимого слоя на Mac использовать локальную библиотеку
из своих исходников. В переменной окружения указывать абсолютный путь
к только что собранной библиотеке. Тест загружает и исполняет её.

```zsh
bridge=(-dynamiclib -std=c11 -Wall -Wextra -Werror -pedantic -O1 -g
        -I"$s" -I"$t" "$s/odgx.c" "$s/od3d11.c" tests/system/odgx_bus.c)
nice -n 10 clang "${bridge[@]}" -o "$out/libodgx_bus.dylib"
export OD_D3D11_LAB_LIBRARY="$out/libodgx_bus.dylib"
nice -n 10 cargo test --offline --jobs 1 -p od-host --features graphics-lab --lib \
    portable_umd_kmd_mmio_metal_and_display_round_trip -- --ignored --test-threads=1
```

На каждом проходе должен выполниться ровно один тест. Проверить
поколения 1 и 2 и все байты BGRX на обоих участках, от IMAGE до копии
в KMD и после передачи этой копии дисплею. Эталон первого кадра
однородный. Эталон второго рассчитывает независимая целочисленная
проверка покрытия треугольника. После отклонённой команды не должно
быть третьей публикации.

Для прямых вызовов через таблицы DDI повторить тест с другой
библиотекой. Здесь используется только компилятор Clang. Для двух
C-файлов с WDK фронтенд строит промежуточное представление для Windows
ARM64, включая описания типов и полей. Ключ `-include` объединяет два файла
в одну единицу трансляции, чтобы дважды не определять константы WDK. Из промежуточного
представления Clang выпускает
объекты для Apple Silicon, что даёт ожидаемое предупреждение о смене
целевой платформы. Между этими файлами и остальным стендом передаются
только указатели и данные фиксированной ширины. Это опыт на хосте,
проверяющий обработчики и их взаимодействие при одинаковой разрядности.
Он не воспроизводит загрузку PE, ABI AMD64 или системные вызовы Windows.

```zsh
nice -n 10 clang --target=arm64-pc-windows-msvc -D_ARM64_ "${flags[@]}" \
    -S -emit-llvm -include "$s/od3d11_ddi.c" "$t/od3d11_ddi_test.c" \
    -o "$out/od3d11_hosted.ll"
nice -n 10 clang -O2 -c "$out/od3d11_hosted.ll" -o "$out/od3d11_hosted.o"
nice -n 10 clang "${bridge[@]}" -DOD_D3D11_TEST_DDI \
    "$out/od3d11_hosted.o" -o "$out/libodgx_ddi_bus.dylib"
export OD_D3D11_LAB_LIBRARY="$out/libodgx_ddi_bus.dylib"
nice -n 10 cargo test --offline --jobs 1 -p od-host --features graphics-lab --lib \
    portable_umd_kmd_mmio_metal_and_display_round_trip -- --ignored --test-threads=1
```

[Прямой клиент](../../guest/windows/tests/od3d11_ddi_test.c) должен
использовать таблицы D3D11 и DXGI. Проверить отказы при попытке задать
начальные данные поверхности, выбрать другой mip или срез, выполнить
DRAW без выбора топологии, после выбора линий и с четырьмя вершинами.
Проверяются вызовы обработчика ошибки и отсутствие новых обращений к
KMD для каждого такого случая. [Результаты и ограничения](../reports/STAGE_10_REPORT.md#s10b-ddi).

<a id="s10b-packet"></a>
#### Пакеты между UMD и KMD

Проверить [формат](../../protocols/guest/GRAPHICS_PROTOCOL_V1.md#umd-kmd)
в обоих тестах C и с обеими библиотеками [стенда Metal](#s10b-ddi).
С теми же переменными в zsh собрать код KMD отдельно с заголовками WDK.

```zsh
nice -n 10 clang --target=x86_64-pc-windows-msvc -std=c11 -ffreestanding -fms-extensions \
    -fms-compatibility-version=19.40 -fstack-protector-strong -funwind-tables \
    -mgeneral-regs-only -mno-red-zone -O1 -D_AMD64_ -DAMD64 -D_KERNEL_MODE \
    -D_WIN32_WINNT=0x0a00 -DNTDDI_VERSION=0x0A000008 \
    -isystem "$wi/km" -isystem "$wi/shared" -isystem "$si/shared" \
    -isystem "$wi/km/crt" -isystem "$si/ucrt" -isystem "$si/um" -isystem "$wi/um" \
    -I"$s" -Werror -Wall -Wextra -include ntddk.h -c "$s/odgx.c" -o "$out/odgx.obj"
nice -n 10 "$lld" -flavor link /lib /machine:x64 "/out:$out/odgx_lab.lib" "$out/odgx.obj"
```

[Тест KMD](../../guest/windows/tests/odgx_test.c) проверяет отказ до MMIO
при неверной длине, чужом владельце и повторе вызова. Изменение исходных
данных во время исполнения не должно менять уже принятую команду.
[Тест UMD](../../guest/windows/tests/od3d11_test.c) подменяет ответы
и проверяет, что при неопределённом результате отправка прекращается.

Повторить [запуск AMD64](#s10b-x64-ddi) и [проверку окна](#s10b-ddi-window).
Для положительного прогона [клиент DDI](../../guest/windows/tests/od3d11_ddi_test.c)
требует восемь локально отклонённых вызовов и 13 завершённых обменов
с KMD, включая OPEN и четыре DESTROY. Счётчик пакетов отличается от
номера fence очереди. [Результаты](../reports/STAGE_10_REPORT.md#s10b-packet)
относятся к синхронному обмену внутри одного адресного пространства.

<a id="s10b-pci"></a>
#### PCI-функция для гостя DDI

Для модели устройства запустить из корня worktree по одному заданию.

```zsh
export CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1 RAYON_NUM_THREADS=1
export CARGO_PROFILE_DEV_CODEGEN_UNITS=1 CARGO_PROFILE_TEST_CODEGEN_UNITS=1
nice -n 10 cargo test --config 'profile.test.package.od-machine.debug=0' \
    --offline --jobs 1 -p od-machine --features graphics-lab --lib \
    graphics_lab:: -- --test-threads=1
```

В выборке должны присутствовать [тесты PCI](../../crates/od-machine/src/graphics_lab/pci.rs).
Проверить конфигурацию через ECAM, маску BAR0, закрытие окна, перенос
с сохранением ресурсов, отказ по прежнему адресу и выключение доступа
к входным данным при сброшенном Bus Master Enable. Сверить ожидаемые
адреса и поведение RESET с [картой стенда](../specs/VIRTUAL_BOARD.md#s10b-pci).

Затем собрать [образ AMD64](#s10b-x64-ddi) в новом каталоге и выполнить
тот же тест `x64_guest_d3d11_ddi_draws_on_metal`. Он поочерёдно
запускает образ с BAR0 по адресам `0xFC80_0000` и `0xFC40_0000`.
Ожидаются 13 обращений к ECAM шириной 4 байта. Гость читает
конфигурацию, проверяет размер BAR0, восстанавливает адрес, записывает
и читает Command = 6, при выходе записывает и читает Command = 0.
Все 12 записей SUBMIT должны идти по назначенному адресу + `0x18`.
Два кадра должны побайтно совпасть при обоих назначениях.

Повторить со сбросом при копировании первого кадра. Ожидаются
`0xd3110007`, отсутствие публикации и та же последовательность ECAM.
При нулевом BAR0 и адресе `0xFCC0_0000` тест требует ровно пять
чтений конфигурации. Если функция отсутствует, достаточно одного
чтения ID. Во всех трёх случаях гость должен завершиться со статусом
`0xd311000b` до записи конфигурации, смены режима и отправки команд.

Для проверки VMHost использовать [сборку с проверкой SHA-256](#s10b-ddi-window).
В этом профиле адрес по умолчанию соответствует второму назначению
BAR0. Правила показа кадра и отказа обычной сборки сохраняются.
[Результаты испытаний](../reports/STAGE_10_REPORT.md#s10b-pci) относятся
только к отдельной машине без загрузки ОС.

<a id="s10b-ddi-recovery"></a>
#### Восстановление DDI на одной PCI-функции

Этот вариант входит в [тест гостя AMD64](#s10b-x64-ddi). Запустить его
с новым образом и `--nocapture`. Тест задаёт в RAM по адресу `0x23000`
число `1` (little-endian, 32 бита). Нулевое значение оставляет исходное
поведение. Поле принадлежит только лабораторной программе.
В VMHost и в протоколе устройства параметра повтора нет.

После завершения первого PRESENT, во время гостевого копирования в
framebuffer, стенд однократно сбрасывает ускоритель. От клиента
требуется обработать `DXGI_ERROR_DEVICE_REMOVED`, уничтожить старое
устройство и проверить пустой слот и состояние OFF. До повторного OPEN
поколение дисплея должно остаться нулевым. Для нового устройства
проверить отказ старому представлению цели при CLEAR без отправки
команды. На втором PRESENT с номером 6 повторно передать в очередь
сохранённый ответ Metal из эпохи 1. Требуется отказ старому ключу
и приём настоящего ответа эпохи 2.

Сверить первые семь операций с контрольным сбросом без восстановления,
остальные тринадцать со штатным проходом. Проверить один цикл
включения и отключения PCI, одну установку режима, две публикации
и все байты обеих копий в KMD и обоих кадров в framebuffer. После
последнего RESET ожидаются эпоха 3 и HLT с нулевым EAX.
[Результат лабораторного запуска](../reports/STAGE_10_REPORT.md#s10b-ddi-recovery).

<a id="s10b-x64-ddi"></a>
#### Гостевой код AMD64 с таблицами D3D11 и DXGI

Для этой проверки нужны macOS с Metal, Clang, `rust-lld` и те же
заголовки SDK и WDK 10.0.26100.0. Задать `WDK_ROOT` и `SDK_ROOT`
на корни распакованных пакетов с каталогами `c/Include`.
[Сборщик](../../tools/build/build_windows_d3d11_guest.py) готовит
собственный PE AMD64, карту адресов и плоский образ секций для RAM.
Использовать новый каталог вывода.

```zsh
export CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1 RAYON_NUM_THREADS=1
export CARGO_PROFILE_TEST_CODEGEN_UNITS=1 CARGO_PROFILE_DEV_CODEGEN_UNITS=1
out="$PWD/work/s10b-x64"
nice -n 10 python3 -B tools/build/build_windows_d3d11_guest.py \
    --wdk-root "$WDK_ROOT" --sdk-root "$SDK_ROOT" --output-dir "$out"
export OD_D3D11_X64_IMAGE="$out/od3d11_guest.bin"
nice -n 10 cargo test --offline --jobs 1 -p od-host --features graphics-lab --lib \
    x64_guest_d3d11_ddi_draws_on_metal -- --ignored --test-threads=1 --nocapture
```

Убедиться, что выбран один тест. В [стенде](../../crates/od-host/src/graphics_lab/display/tests/d3d11_guest.rs)
образ загружается по адресу `0x100000`, первые четыре байта в порядке
little-endian задают абсолютный RIP. Вершины, VS и PS расположены по адресам
`0x20000`, `0x21000` и `0x22000`. [Гостевая программа](../../guest/windows/tests/od3d11_guest.c)
получает эти данные через память. Диапазоны промежуточной копии команды
с `0x280000` и изображения с `0x300000` принадлежат KMD.

Проверить штатные команды очереди, два кадра BGRX 800×600 и завершение
через HLT с нулевым EAX. Сравнение с независимым расчётом должно
охватывать все байты обоих кадров после публикации дисплею. Подмена
гостевого DRAW или копирования изображения вызовом со стороны хоста
недопустима. Отдельно проверять [показ в окне](../reports/STAGE_10_REPORT.md#s10b-window).
Загрузка ОС, системный runtime Direct3D и разделение адресных пространств
в этом опыте отсутствуют. [Первая сборка](../reports/STAGE_10_REPORT.md#s10b-x64-ddi)
использовала фиксированный адрес. Для текущего образа дополнительно
проверить [обнаружение PCI-функции](#s10b-pci).

В этом же тесте отдельный запуск вводит внешний RESET при первой
приостановке REP в диапазоне framebuffer. Проверить смену эпохи,
отказ с EAX `0xd3110007`, отсутствие записей в регистр публикации
и нулевое поколение дисплея. В успешном запуске ожидаются команды
1…12 и RESET после уничтожения четырёх ресурсов.

<a id="s10b-ddi-inputs"></a>
#### Замена входов DRAW без сброса устройства

В той же оболочке после [сборки гостя AMD64](#s10b-x64-ddi) с установленной
переменной `OD_D3D11_X64_IMAGE` запустить отдельный тест.

```zsh
nice -n 10 cargo test --offline --jobs 1 -p od-host --features graphics-lab --lib \
    x64_guest_d3d11_ddi_replaces_inputs_on_metal -- --ignored --test-threads=1 --nocapture
```

[Стенд](../../crates/od-host/src/graphics_lab/display/d3d11_guest.rs)
задаёт режим 2 в слове по адресу `0x23000` и помещает второй набор
вершин и токенов PS по адресам `0x24000` и `0x25000`. Выбранный режим
доступен из теста. У VMHost прежние профили запуска.
[Клиент DDI](../../guest/windows/tests/od3d11_ddi_test.c) использует
одно устройство, одну поверхность и один вершинный шейдер.

Проверить четыре публикации 800×600. Для каждой сравнить все байты
промежуточной копии KMD и framebuffer с независимым расчётом.

| Поколение | Действие гостя | Ожидаемое изображение |
|---|---|---|
| 1 | CLEAR и PRESENT | Однородный фон |
| 2 | DRAW и PRESENT с исходными объектами | Жёлтый треугольник с вершинами (400, 150), (600, 450), (200, 450) |
| 3 | Подмена исходных данных в памяти клиента, затем CLEAR, DRAW и PRESENT | Полное совпадение с поколением 2 |
| 4 | Уничтожение, создание и привязка нового буфера вершин и PS, затем CLEAR, DRAW и PRESENT | Зелёный треугольник с вершинами (500, 150), (700, 450), (300, 450) |

Проверить отклонение старых дескрипторов до передачи пакета в KMD.
В трассе должны быть видны новые идентификаторы обоих входов последнего
DRAW и непрерывная последовательность fence до остановки. RESET возможен
только при завершении. Это проверка времени жизни неизменяемого буфера
и шейдера. Запись через Map и системный runtime Windows здесь не участвуют.
[Результат опыта](../reports/STAGE_10_REPORT.md#s10b-ddi-inputs).

<a id="s10b-ddi-present"></a>
#### Стоимость чтения IMAGE в лабораторном госте AMD64

В варианте B перед сравнением запустить два функциональных теста.
В [опыте с четырьмя кадрами](#s10b-ddi-inputs) проверить ровно
1 920 000 последовательных чтений DWORD. Во втором тесте прервать
первую передачу IMAGE в буфер KMD после непустого префикса.

```zsh
nice -n 10 cargo test --offline --jobs 1 -p od-host --features graphics-lab --lib \
    x64_guest_d3d11_ddi_reset_mid_image_copy_stops_before_ack_on_metal \
    -- --ignored --test-threads=1 --nocapture
```

Требуется равное смещение указателей источника и приёмника внутри
кадра. После сброса REP дочитывает оставшиеся слова. Проверить
480 000 чтений, обнуление всей копии, отсутствие ACK для PRESENT
и отсутствие публикаций дисплея. Ожидаемый диагностический код HLT
равен `0xd3110104`. Сохранить [отдельную проверку](#s10b-ddi-recovery)
сброса при копировании из KMD на дисплей после ACK.

Сравниваются два подписанных VMHost со сценой 8. В каждом запуске viewer
создаёт новый VMHost. Гость дважды выполняет PRESENT, а viewer получает
итоговый кадр через ODFT. Сравнивать время от запуска viewer до выхода,
включая старт процессов и получение дампа. Интервал не даёт раздельного
времени GPU, KMD или показа на экране. Гостевой код работает в интерпретаторе.

Подготовить две сборки из отдельных чистых каталогов исходников.
Для A взять `a3a09c0` со скалярным чтением, для B взять вариант с
`REP MOVSD`. В каждом каталоге сначала [собрать образ](#s10b-x64-ddi)
соответствующей версии с теми же заголовками и компилятором.
Сохранить `OD_D3D11_X64_IMAGE` и выполнить из корня каждого каталога
в zsh со свежим выходным каталогом.

```zsh
set -e
export OD_GRAPHICS_LAB_DDI_IMAGE="$OD_D3D11_X64_IMAGE"
export CARGO_TARGET_DIR="$PWD/work/s10b-present-release"
export CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
export RAYON_NUM_THREADS=1 SWIFTPM_MAX_CONCURRENT_OPERATIONS=1
nice -n 10 cargo build --release --locked --offline --jobs 1 -p od-host --features graphics-lab
export OD_GRAPHICS_LAB_LIBRARY="$CARGO_TARGET_DIR/release/libod_host.a"
swift_root="$CARGO_TARGET_DIR/swift"
for product in od-vmhost open-desktop-display-viewer; do
    nice -n 10 swift build --package-path apps -c release --build-system native \
        --scratch-path "$swift_root" --jobs 1 -Xswiftc -j1 -Xswiftc -disable-batch-mode \
        -Xswiftc -num-threads -Xswiftc 1 --product "$product"
done
unset OD_GRAPHICS_LAB_LIBRARY OD_GRAPHICS_LAB_DDI_IMAGE
nice -n 10 python3 -B - "$swift_root/release/od-vmhost" "$CARGO_TARGET_DIR/od-vmhost" <<'SIGN'
from pathlib import Path
import sys
sys.path.insert(0, "tests/system")
from graphics_lab_smoke import copy_and_sign
print(copy_and_sign(Path(sys.argv[1]), Path(sys.argv[2])))
SIGN
```

В каталоге B задать `BASE` и `CANDIDATE` как абсолютные пути к двум
`work/s10b-present-release`. Использовать один viewer из сборки A.
Выбрать новое имя файла результатов. Запускать
[бенчмарк](../../tools/bench/graphics_ddi_present.py) со значением nice −5.
Если для установки приоритета нужны права администратора, вернуться к
обычному пользователю до запуска Python. Сборки и проверки корректности
выполнять отдельно с nice +10.

```zsh
sudo -n /usr/bin/nice -n -5 /usr/bin/sudo -n -u "$(id -un)" "$(command -v python3)" -B \
    tools/bench/graphics_ddi_present.py --repeats 6 \
    --baseline "$BASE/od-vmhost" --candidate "$CANDIDATE/od-vmhost" \
    --viewer "$BASE/swift/release/open-desktop-display-viewer" \
    --output "$CANDIDATE/present.json"
```

После одного прогрева каждого варианта порядок в парах чередуется.
Проверяются пользователь и nice трёх процессов. После остановки таймера
сверяются трассы DDI, владельца кадра и viewer, все 1 920 000 байт
дампа. Сохранить сырые значения и сравнить медиану и разброс.
[Отчёт об опыте](../reports/STAGE_10_REPORT.md#s10b-ddi-present).

#### Проверка очереди с входами из RAM

У отдельного программируемого профиля инициатор по-прежнему работает
в тестовом процессе. Применять только эксклюзивный путь
`MachineBus::write_physical`, без других исполнителей, внешних указателей
на RAM и конкурентного изменения карты. Повторно прогнать обычные тесты
шины в обеих конфигурациях и интеграционные тесты стенда.

```sh
export CARGO_PROFILE_DEV_CODEGEN_UNITS=1 CARGO_PROFILE_TEST_CODEGEN_UNITS=1
nice -n 10 cargo test --offline -p od-machine --lib --jobs 1 bus::tests:: -- --test-threads=1
nice -n 10 cargo test --offline -p od-machine --features graphics-lab --lib --jobs 1 -- --test-threads=1 bus::tests:: graphics_lab::
nice -n 10 cargo --config 'profile.test.package.od-host.debug=0' test --offline -p od-host --features graphics-lab --lib --jobs 1 graphics_lab:: -- --test-threads=1 --nocapture
```

Проверять два класса отказов по [v1](../../protocols/guest/GRAPHICS_PROTOCOL_V1.md).
Для недопустимого диапазона проверить синхронный отказ и возможность
повторить команду с тем же номером. Для испорченного содержимого принятого
ресурса проверить ошибку в DONE, отсутствие живого объекта, обязательность
ACK и переход к следующему номеру.

Для проверки нехватки памяти при копировании VERTICES, VS и PS
поочерёдно отказать в выделении одной копии на шине заданной машины.
До корректного запроса подать неверные размер и адрес. Требовать их
обычные ошибки и сохранение инъекции. Для допустимого входа ожидать
RESULT = NO_MEMORY, отсутствие работы и сохранение LAST. Проверить
приём повтора с тем же ID, ACK, удаление и повторное создание ресурса.
Проверить, что отказ не перешёл на соседний экземпляр.

Для VS и PS повторить проверку обрывов с исправленной длиной
в заголовке. Тогда декодер проверяет оставшиеся инструкции и операнды.
Для каждой ошибки проверять код, стадию и номер слова с нуля. При отказе
транслятора проверить в stderr хоста одну строку на каждую программу
вида `OD_GRAPHICS_SHADER_REJECT object=3 stage=Vertex word=1 status=12`.
Сопоставить её с ID объекта и ожидаемой ошибкой. При недоступной записи
в stderr результат в гостевом слоте должен остаться прежним. Диагностика
не включает байты шейдера и не меняет формат протокола.

На шине передавать ошибочные и неподдерживаемые программы обеих стадий
в пределах разрешённого размера и выравнивания. Пройти один набор
сначала при пустом кеше шейдеров, затем после создания и удаления
привязок исправных VS и PS. Для принятой команды проверить DONE
с ожидаемым статусом, отсутствие новой привязки, отправки на GPU
и изменения кадра. Следующий SUBMIT до ACK должен получить BUSY.
На прогретом кеше повторить каждый случай с новым ID после ACK,
затем создать и удалить исправный объект с очередным ID.
Проверить, что отказы не увеличивают счётчики создания
объектов, регистраций SDK, отправок и завершений Metal. Проверить по
коду возврат до вызова backend при ошибке перевода. Для повторного
запуска корректной программы разрешён кеш.

В положительном случае сразу после SUBMIT затереть исходные байты вершин,
VS и PS до получения работы исполнителем. После первого DRAW удалить буфер вершин,
проверить отказ при старом ID и загрузить вершины в обратном порядке.
Выполнить второй DRAW без очистки. Отсечение второго треугольника должно
сохранить первый рисунок. Сверить все пиксели после PRESENT. Удалить
буфер и обе стадии, снова вызвать PRESENT и получить то же изображение
со следующим поколением. Отдельно проверить, что просроченная работа
не публикует успешный результат.

#### Доставка через ODFT

Для проверки штатного транспорта использовать два профиля тестового
viewer, `graphics-a` и `graphics-b`. Тест запускает отдельный VMHost
для каждого профиля. Проверять, что процесс подписан, идентификаторы
режима и поколения совпадают у отправителя и получателя, а VMHost
завершился с кодом 0. Сохранить внеэкранный результат рендеринга 1:1 и
проверить все пиксели 800×600. Эталон считать по координатам пикселя,
без обращения к транслятору и данным кадра VMHost. Для A весь кадр
имеет цвет `191970`. Для B жёлтый цвет `ffff00` получают только точки
`y < 450` и `3 × abs(2x + 1 − 800) < 2 × (2y + 1 − 300)`, остальные
сохраняют цвет A. Начало координат находится в верхнем левом углу.
Для повторения на готовых лабораторных бинарниках указать `--vmhost`
и `--viewer` вместо `--build`. Без `--viewer` на готовой сборке
проверяются CLI и незавершённый HELLO, без положительного кадра ODFT.

При неполном HELLO оставить противоположный конец соединения открытым.
Требовать отказ со стороны VMHost по сроку HELLO, без признака публикации.
Дополнительная отрицательная проверка совместимости сборок использует
лабораторный viewer с обычным VMHost, затем обратную пару. В каждой
паре для всех семи значений `--profile` передать `--vmhost` и новый путь
`--dump-frame`. Ожидать отказ и отсутствие файла.

#### Клиент x86 без ОС

Все профили `graphics-x86-*` исполняют одну
[программу](../../tests/fixtures/guest/stage10/README.md) с разными входами.
В закрытом интерфейсе VMHost идентификатор профиля передаётся в поле
`scene`. В госте используются только номера сцен 1 и 2. Формат ODFT
общий с контрольными профилями `graphics-a` и `graphics-b`, для которых
команды задаёт хост.

| Профиль | scene | R8D | Отличие от базовых входов | Ожидаемый RGB |
|---|---|---|---|---|
| `graphics-x86-a` | 3 | 1 | Базовая A | Фон `191970` |
| `graphics-x86-b` | 4 | 2 | Базовая B | Треугольник `ffff00` на фоне `191970` |
| `graphics-x86-a-alt` | 5 | 1 | R9D равен `0xffd07a28` | Фон `287ad0` |
| `graphics-x86-b-red` | 6 | 2 | Другой цвет в токенах PS | Треугольник `ff0000` на фоне `191970` |
| `graphics-x86-b-reversed` | 7 | 2 | Вершины 2 и 3 поменяны местами | Только фон `191970` |

Для каждой цветной B проверить по формуле выше все 60 000 точек
треугольника и 420 000 точек фона. В варианте с обратным порядком
вершин проверить тот же номер DRAW и успешное завершение PRESENT.
Один кадр с фоном не подтверждает отсечение. Сверить также входы
в RAM и положительные цветные варианты. Для всех профилей сравнивать
четыре байта каждого пикселя, включая нулевой X.

Для профилей 5–7 проверить дополнительные поля `OD_GRAPHICS_X86`.
При 5 маска загрузки, число отправок DRAW, ID его входов и
`guest_draw_event` равны нулю. При 6 и 7 требовать
`guest_input_submit_mask = 7`, `guest_draw_submits = 1`,
значения 3, 4 и 5 для `guest_draw_input0`…`guest_draw_input2`
и `guest_draw_event = 6`. До продолжения гостя при успешном DRAW
проверить нулевые `operation_status` и `completion_status` и совпадение
события Metal с номером DRAW. В отрицательном тесте с обратным
порядком вершин вернуть успех без отправки DRAW на GPU. Ожидать
отказ до PRESENT, поколение 0, слот PENDING и LAST = 6 по
[правилам приёма команды](../../protocols/guest/GRAPHICS_PROTOCOL_V1.md).

| Путь | DRAW | PRESENT и событие | LAST после удаления ресурсов | Поколение |
|---|---|---|---|---|
| A | нет | 3 | 4 | 1 |
| B | 6 | 7 | 11 | 1 |

```sh
python3 -B -m unittest tools/build/test_build_stage10_display_probe.py \
    tools/build/test_build_stage10_graphics_probe.py
cargo test --offline -p od-host --features graphics-lab --lib graphics_lab::display::client::
```

В изолированной карте входами программы x86-64 служат номер сцены
в R8D, цвет очистки в R9D и для B
три области RAM с вершинами и токенами. Программа должна сама открывать
очередь, подавать и подтверждать команды, проверять успех PRESENT,
переносить IMAGE в framebuffer, проверять эпоху и режим перед doorbell.
Исполнение принадлежит интерпретатору `od-isa`. Хост загружает входы,
ограничивает число шагов, обслуживает задания очереди и наблюдает
результат. При ошибке шины, истечении бюджета, отказе команды или
отсутствии успешного HLT тест должен завершиться ошибкой. Выходом
служат статус программы и поколение дисплея, читаемое через ODFT.
Адреса в этом стенде физические, без таблиц страниц и гостевых драйверов.

Для каждого гостевого запуска сверить единственную строку
`OD_GRAPHICS_X86` с трассами `OD_GRAPHICS_LAB` и viewer. Проверить
успешный HLT, ненулевое число шагов, продолжения REP и все 480 000
перенесённых слов. В контрольных запусках с хоста строки гостевой
программы быть не должно. Поочерёдно проверить отказ при сдвиге начала
framebuffer на четыре байта в тестовой копии программы, неверной
структуре шейдера и смене эпохи. Требовать отсутствие нового поколения.

Смена режима с прежними размерами требует отдельной проверки. У гостя
есть доступ к параметрам режима и STATUS, а счётчик `mode_change_count`
доступен только владельцу дисплея. Перед записью doorbell контроллер
сравнивает ревизию с сохранённой при отправке PRESENT. При повторном
применении режима после 1024 слов `REP MOVSD` поколение должно остаться
равным 0. На той же границе проверить внешний сброс в отдельном запуске.
Должна измениться эпоха очереди, дальнейшие записи в framebuffer запрещены.

<a id="s10b-ddi-window"></a>
#### От гостевого DDI до окна VMHost

Начать с [подготовки образа AMD64](#s10b-x64-ddi). Использовать
`od3d11_guest.bin` именно проверенной сборки. Во время сборки `od-host`
переменная `OD_GRAPHICS_LAB_DDI_IMAGE` должна содержать абсолютный путь.
При заданной переменной в лабораторной конфигурации
[скрипт сборки](../../crates/od-host/build.rs) сверяет длину и SHA-256
с прочитанными байтами и передаёт их компилятору. Обычная сборка
работает без этого образа. Путь к файлу и ожидаемый хеш через командную
строку VMHost не передаются.

Нужны Mac с Metal и активная графическая сессия. Выбрать новые каталоги
сборки. При замене статической библиотеки VMHost требуется перелинковать.

```zsh
export CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1 RAYON_NUM_THREADS=1
export CARGO_PROFILE_DEV_CODEGEN_UNITS=1 CARGO_PROFILE_TEST_CODEGEN_UNITS=1
export OD_GRAPHICS_LAB_DDI_IMAGE="$PWD/work/s10b-x64/od3d11_guest.bin"
export CARGO_TARGET_DIR="$PWD/work/s10b-ddi-lab"
nice -n 10 cargo build --config 'profile.dev.package.od-host.debug=0' \
    --offline --jobs 1 -p od-host --features graphics-lab
export OD_GRAPHICS_LAB_LIBRARY="$CARGO_TARGET_DIR/debug/libod_host.a"
swift_root="$CARGO_TARGET_DIR/swift"
for product in od-vmhost open-desktop-display-viewer; do
    nice -n 10 swift build --package-path apps --scratch-path "$swift_root" \
        --jobs 1 -Xswiftc -j1 -Xswiftc -disable-batch-mode \
        -Xswiftc -num-threads -Xswiftc 1 --product "$product" || exit 1
done
unset OD_GRAPHICS_LAB_DDI_IMAGE OD_GRAPHICS_LAB_LIBRARY
nice -n 10 python3 -B tests/system/graphics_lab_smoke.py --ddi-only --window \
    --vmhost "$swift_root/debug/od-vmhost" \
    --viewer "$swift_root/debug/open-desktop-display-viewer"
```

При заблокированном экране убрать `--window` для внеэкранного прогона.
Для полного прогона оставить `--window` и обеспечить видимость окна.
Сверить отдельные запуски `--dump-frame` и `--dump-drawable` для
`graphics-x86-ddi`. Проверить фактическое событие показа и все байты
BGRX по независимому расчёту для треугольника. В обоих случаях ожидаются
режим 800×600, одна смена режима, второе поколение кадра, DRAW 7 и
PRESENT 8 в эпохе 1. После очистки ресурсов ожидается эпоха 2.
Два кадра проверяются на дисплее гостя, через ODFT передаётся итоговый.

На обычных сборках VMHost и viewer повторить последнюю команду
с их путями и `--expect-unsupported` вместо `--window`. Не должно
остаться дампа. Проверить отдельно отказ сборки `graphics-lab`
с обрезанным файлом и при изменении одного байта полного образа.
[Результаты и границы проверки](../reports/STAGE_10_REPORT.md#s10b-ddi-window).

<a id="s10b-ddi-recovery-viewer"></a>
#### Восстановленный кадр через VMHost и ODFT

Выполнить [лабораторную сборку с закреплённым образом](#s10b-ddi-window).
Использовать тот же `od3d11_guest.bin`, что и при проверке
[восстановления на шине](#s10b-ddi-recovery). Из корня репозитория
запустить отдельную проверку.

```zsh
nice -n 10 python3 -B tests/system/graphics_lab_smoke.py --ddi-recovery \
    --vmhost "$swift_root/debug/od-vmhost" \
    --viewer "$swift_root/debug/open-desktop-display-viewer"
```

Видимый показ проверять с `--window` только в активной сессии.
Повторить с `--ddi-only` вместо `--ddi-recovery` для контроля обычного
клиента. На штатных сборках проверить отказ с `--expect-unsupported`
для каждого варианта отдельно. Для обеих сцен запрещены внешний
`--graphics-lab-gate-fd`, ввод, второй экран и одновременный запрос
двух дампов. Предельное ожидание первого кадра в viewer составляет
180 секунд, после получения кадра для чтения drawable остаётся
не более 10 секунд.

| Профиль | Сцена | Цвет треугольника | Эпоха PRESENT | Команд без RESET | Конечная эпоха |
|---|---:|---|---:|---:|---:|
| `graphics-x86-ddi` | 8 | Жёлтый | 1 | 12 | 2 |
| `graphics-x86-ddi-recovery` | 9 | Пурпурный | 2 | 18 | 3 |

В сцене 9 дополнительно требуется `stale_present_rejected=1` в
`OD_GRAPHICS_DDI`. Для проверки цвета в шейдер передаются другие
компоненты RGB. Ожидается совпадение всех 1 920 000 байт с независимым
расчётом для своей сцены. При сравнении двух эталонов должны отличаться
ровно 60 000 пикселей. В обоих случаях VMHost передаёт в ODFT только
итоговый кадр поколения 2 после HLT. По этому опыту нельзя установить,
что пользователь видел на экране во время сброса.

[Отчёт об испытаниях](../reports/STAGE_10_REPORT.md#s10b-ddi-recovery-viewer).

#### Проверка собственного окна macOS

Для проверки окна нужна разблокированная интерактивная сессия macOS.
Оконный режим включать явно, сначала для обычного инициатора стенда,
затем для гостевого клиента. Вызов без `--window` сохраняет внеэкранный режим.

```sh
python3 -B tests/system/graphics_lab_smoke.py --build --window
```

Порядок прихода двух уведомлений проверяется отдельно. На готовой
сборке установить `OD_GRAPHICS_LAB_LIBRARY` в абсолютный путь к
`libod_host.a`, собранной с `graphics-lab`. Для штатных тестов окна и
курсора требуются также обычные debug и release версии библиотеки.

```sh
OD_S10_11_NATIVE_RESIZE=1 swift test --package-path apps \
  --filter 'GraphicsDrawableGateTests|DisplayWindowResizeXCTests|CursorPresentationTests'
```

При ручном запуске viewer передать `--dump-drawable PATH` в качестве
единственного выхода для одного профиля. Получить одно поколение ODFT и
сохранить его до конца проверки. Дождаться видимости окна на активном
рабочем столе. Только в этом режиме разрешить чтение текстуры drawable.
До present поставить копирование этой же текстуры в буфер в тот же
command buffer. Проверить фактические размеры 800×600, viewport 1:1,
успешное завершение работы GPU и положительное время показа того же
drawable в обработчике presentation. Если время равно нулю, а GPU
завершил работу с полным набором пикселей, отбросить результат попытки.
На следующем тике при видимом окне нужного размера разрешено получить
новый drawable и заново нарисовать тот же кадр. Не переоткрывать сеанс
и не продлевать срок. Для каждой попытки ждать обеих частей результата
именно от её drawable. При ошибке GPU, некорректных данных, закрытии
окна или истечении общего срока не создавать файл успешного результата.
Сравнить все пиксели. В этот опыт не входит захват рабочего стола
или проверка итоговой композиции WindowServer. Если окно перекрыто или
экран заблокирован до конца срока ожидания, ожидается отказ без дампа.
Такой запуск проверяет обработку отказа. Для положительного результата
нужен отдельный запуск при видимом окне.

#### Сброс и два экземпляра графической машины

Для отдельного запуска тестов [восстановления](../specs/GRAPHICS_SYNC_AND_RECOVERY.md)
с реальным Metal на macOS выполнить

```sh
cargo test --offline -p od-host --features graphics-lab --lib graphics_lab::display::tests::recovery::
```

**Отказ до отправки на GPU.** На macOS с доступным Metal выполнить

```sh
cargo test --offline -p od-host --features graphics-lab --lib -- --nocapture --test-threads=1 graphics_lab::display::tests::allocations:: graphics_lab::display::tests::programmable_bad_inputs_consume_ids_and_allow_retry
```

Проверять каждый отказ на месте получения ресурса. Выбрать одну точку
в одном контексте. Внутренний номер точки доступен только стенду.
Команды гостя и формат очереди при этом остаются прежними.

| Точка | Операция, которую прервать | Ожидаемый STATUS после SUBMIT |
|---|---|---|
| 1–2 | Копирование токенов и MSL | NO_MEMORY |
| 3–5 | Подготовка исходной строки, параметров компилятора и записи шейдера | NO_MEMORY |
| 6–8 | Описание вершин, описание pipeline и его запись в кеше | NO_MEMORY |
| 9–10 | Возврат ошибки из компилятора Metal или при сборке pipeline | COMPILE |
| 11–12 | Описание текстуры или прохода рендера | NO_MEMORY |
| 13–15 | Создание двух семафоров и записи завершения команды | NO_MEMORY |

Для принятой команды требовать DONE с её номером и кодом ошибки.
Устройство должно оставаться в READY с прежним FAULT. До ACK следующая
команда получает BUSY. Проверять отсутствие новой отправки на GPU,
неизменность события, привязок и ранее показанного кадра. После ACK
повторить запрос. Для принятой команды создания использовать новый ID.
Успешно подготовленный pipeline может остаться в кеше при последующем
отказе создания командного буфера. Ошибку подготовки кешировать нельзя.
При попадании в кеш проверить, что отказ для пропущенного шага
по-прежнему срабатывает на следующей попытке выполнить этот шаг.

В двух опытах после NO_MEMORY повторить создание ресурса. После успеха
удалить ресурс через DESTROY и обратиться к нему по прежнему ID.
Проверить BAD_OBJECT, EMPTY, FENCE = 0 и прежний LAST. С тем же номером
запроса создать новый TARGET или пиксельный шейдер в той же эпохе.
Проверить новый ID через CLEAR или DRAW, затем сверить весь кадр.

Для точек 13–15 отдельно прервать подготовку PRESENT между выделением
буфера для чтения пикселей и отправкой на GPU. Начать с изменённой
поверхности и прежнего кадра на дисплее. Убедиться, что счётчики
наблюдения за временным буфером и командным буфером выросли на единицу
каждый. До попытки и после отказа убедиться, что оба бита живых
объектов сняты. Проверить прежний кадр, отсутствие успешного IMAGE,
отправки на GPU и вызова обработчика. После ACK повторить PRESENT
и сверить содержимое нового поколения с ожидаемым цветом.

**Учёт ресурсов.** Для наблюдения за временем жизни объектов использовать
отдельный запуск с выводом показаний. Последовательный запуск упрощает
сопоставление строк с опытом. Независимость экземпляров дополнительно
проверять обычным параллельным прогоном всего набора `graphics_lab::`.

```sh
cargo test --offline -p od-host --features graphics-lab --lib -- --nocapture --test-threads=1 graphics_lab::display::tests::lifetime:: graphics_lab::display::tests::recovery::
```

У каждого наблюдаемого контекста свой набор счётчиков. После RESET
оставить доступ к счётчикам прежнего контекста. В новом контексте
отсчёт начинается заново. Раздельно проверять три события.

1. DESTROY удаляет привязку ресурса. Шейдеры и pipeline могут оставаться
   в кеше до закрытия эпохи.
2. Завершение командного буфера разрешает освобождение ресурсов.
   При потере уведомления сверять число реальных отправок и вызовов
   обработчика завершения независимо от статуса в гостевой очереди.
3. После снятия последней ссылки дождаться уничтожения объектов
   с ограниченным сроком ожидания. Сверять число созданий и вызовов
   `dealloc` отдельно для контекста, записей VS, PS, pipeline и записей
   завершения команд.

Для объектов Metal регистрировать слабые ссылки на каждую созданную
текстуру, буфер вершин, буфер чтения и каждый созданный командный
буфер. Создание буфера и его отправку считать отдельно. В опыте B на потоке Rust числа регистраций в этом
порядке должны быть 1, 1, 1 и 4. Сначала сверить все семь привязок
после DRAW. После удаления входов и поверхности должны оставаться
только три записи кеша. Закрыть контекст и проверить освобождение
до выхода из потока. Дать на наблюдение не более пяти секунд.
Поля считываются по отдельности. Окончательными считать показания
после завершения всех команд и обработчиков, при отсутствии новых
отправок и равных числах созданий и уничтожений по каждому типу.
Это отдельная проверка времени жизни, срок гостевой команды от неё
не зависит.
Исчезновение слабой ссылки показывает конец жизни объекта Objective-C.
По нему нельзя определить объём освобождённой памяти драйвера.

Отдельно в тестах модели `od-machine` запускать таймер относительно
момента приёма команды при ненулевых часах машины. Проверить успешное
завершение через 4999 мс и TIMEOUT через 5000 мс. Поздний ответ
не должен менять ни результат до сброса, ни новую команду с тем же
номером после сброса. При внешней отмене с непрочитанным IMAGE проверить
немедленное скрытие данных и восстановление в новой эпохе.

**Повтор на той же машине.** Для каждой сцены A и B провести три опыта.
Каждый начинается в OFF с готовым backend и без активного режима.
Первый запуск программы x86 должен установить режим, выполнить OPEN и
показать поколение 1. Для второй выдачи нельзя создавать новую шину или
обнулять часы машины. Цвет фона задать через R9D, для первого кадра
`0xff701919`, для повторного `0xffd07a28`. В обоих запусках сверить
все 480 000 пикселей.

Между запусками контроллер теста готовит состояние очереди и сообщает
о потере устройства. Убедиться, что FAULT сохраняет первую причину,
новый SUBMIT запрещён, видимый кадр и поколение прежние.

| Слот в момент потери | Проверка до RESET |
|---|---|
| EMPTY | Нет нового номера и завершения |
| PENDING | Один DONE с DEVICE_LOST. Поздний ответ не принимается |
| DONE после PRESENT | Сохранены STATUS, FENCE и содержимое IMAGE до ACK |

После потери запустить на той же шине программу
[`graphics_recovery.bin`](../../tests/fixtures/guest/stage10/README.md#s10b-guest-recovery).
Через R8D передать состояние слота в момент инъекции. Сравнивать
наблюдаемые обращения программы к MMIO с ожидаемыми результатами.

1. При LOST прочитать FAULT, эпоху и состояние очереди. RESET с
   EXPECT = 0 должен дать STALE_EPOCH и сохранить результат.
2. Для обоих результатов DONE проверить отказ RESET до ACK. До ACK
   изображение доступно только для сохранённого DONE/OK успешного
   PRESENT. При потере в PENDING результатом будет DONE/DEVICE_LOST
   со скрытым IMAGE. В обоих случаях подтвердить результат его номером
   FENCE. При EMPTY пропустить ACK. Убедиться, что слот пуст, IMAGE
   скрыт, LAST сохранён.
3. В LOST проверить отказ новому SUBMIT. Запросить RESET с прочитанной
   эпохой. Владелец стенда принимает работу без гостевого номера
   только после возврата из шага интерпретатора. Проверить, что гость
   наблюдал RESETTING. Дождаться освобождения прежнего контекста до
   создания нового.
4. При успехе проверить OFF, новую эпоху, отказ старому EXPECT и
   значение нового события 0. Запустить `graphics_probe.bin` ещё раз.
   Клиент сам выполняет OPEN, заново создаёт ресурсы и выдаёт
   поколение 2. Сброс графики не сбрасывает дисплей. Для исходных
   профилей VMHost остаётся обязательным первое поколение в первой эпохе.
5. При отказе выделения события для нового контекста проверить
   DISABLED вместо OFF, код HLT `0x564` и сохранность кадра поколения 1.

**Ошибка после отправки на GPU.** На той же машине после гостевого
кадра A подготовить промежуточную поверхность. Для следующего PRESENT
однократно подменить результат проверки статуса в настоящем обработчике
завершения. Сохранить работу уведомлений и сигнала GPU. Дождаться
фактического завершения команды и достижения номера события.
Проверить DONE/DEVICE_LOST, отсутствие IMAGE и нового кадра,
отказ позднему ответу до и после ACK и в новой эпохе. Только после
освобождения старого контекста проверить новый OPEN и повтор A.

Для проверки изоляции создать две отдельные шины, два дисплея и два контекста Metal.
Владелец очереди первой машины по очереди теряет уведомления о завершении
и о событии после реального commit. Даже после TIMEOUT удерживать
контекст до независимого подтверждения завершения работы. Не выдавать
новую работу в RESETTING. Для успешного RESET освободить старый контекст,
подготовить новый с нулевым событием и заново выполнить OPEN на том же
устройстве. Проверить, что поздний ответ старой эпохи не завершает
запрос с тем же ID. Сопоставить кадры обеих машин через обычный дисплей.

В испытании границы срока задержать видимость подтверждения только
для одного контекста. При 1999 мс потребовать RESETTING и проверить,
что указатель, событие и число созданных контекстов остались прежними.
В первом случае снять задержку на 1999 мс и проверить успешное создание
ровно одного нового контекста. Во втором повторить внешний сброс и
оставить задержку до 2000 мс. Требовать DISABLED и сохранение кадра
дисплея. После 2000 мс повторить внешний сброс. Пока нет подтверждения
завершения, владелец продолжает удерживать старый комплект. Снять задержку,
обслужить позднее завершение и проверить освобождение прежнего контекста.
Устройство должно остаться в DISABLED с прежним кадром. Не допускать
создания нового контекста или отправки новых команд на GPU.
Отдельное ожидание уничтожения объектов не включать в алгоритм RESET.
Эти значения относятся к управляемым часам, обработчик завершения GPU
работает штатно. Две машины в этом опыте работают в одном тестовом
процессе, без запуска гостевой ОС.

**Новые кадры при DISABLED.** Сохранить предыдущий опыт без записи
новых кадров. Во втором запуске после отключения ускорителя проверить
кадр A и при удерживаемом контексте записать другой цвет в обычный
framebuffer через ту же шину. Подать doorbell дисплея. Сверить поколение
2, режим и все пиксели. Разрешить освобождение, проверить сохранность
второго кадра после позднего ответа и повторного сброса. Без контекста
записать третий цвет и проверить поколение 3. В обоих случаях ускоритель
должен оставаться в DISABLED без новых отправок на GPU.

**Ошибка пересоздания.** Приготовить кадр A, дождаться завершения
работы GPU и запросить RESET. До истечения 2000 мс имитировать отказ
в выделении `MTLSharedEvent` при создании следующего контекста.
Проверить нулевой выходной указатель и завершить принятый RESET
с ошибкой NO_MEMORY. Требовать DISABLED и FAULT = DEVICE_LOST в эпохе 2
без появления гостевого результата в слоте. Проверить освобождение обоих
контекстов. Поздний успешный ответ и повторный внешний сброс
не должны возобновлять ускорение. Ожидать DEVICE_LOST при OPEN для
текущей эпохи. Проверить сохранность первого кадра и обновление
обычного дисплея без нового контекста.

Отдельно проверить два подписанных процесса VMHost с профилями A и B.

```sh
python3 tests/system/graphics_lab_isolation_smoke.py --build
```

На готовой сборке вместо `--build` указать `--vmhost` и путь к
лабораторному бинарнику. Тест подписывает временную копию.
После получения FRAME для обоих процессов сверить режим, поколение и
все байты слотов. Закрыть одно соединение и дождаться выхода владельца.
Повторно прочитать слот второго процесса из разделяемой памяти, проверить
целостность, поколение и соединение. Повторить в обратном порядке.
Оба порядка проверить для пары `graphics-a` и `graphics-b`, затем для
`graphics-x86-a` и `graphics-x86-b`. Каждый процесс публикует одно поколение.

#### Два исполняемых клиента x86 в отдельных процессах

В том же тесте изоляции запустить два подписанных VMHost с профилями
`graphics-x86-a` и `graphics-x86-b` до ожидания первого кадра. У каждого
процесса свои шина, устройство, дисплей, контекст Metal и соединение
ODFT. Для каждого передать отдельный дескриптор сокета через
`--graphics-lab-gate-fd`. Опция доступна только этим двум профилям в
лабораторной сборке. Родитель посылает по одному байту `G` для
продолжения конкретной машины. Этот байт не передаётся по ODFT.

1. Дождаться в обоих процессах `OD_GRAPHICS_GATE` с их PID и номерами
   профилей. Проверить настоящее завершение TARGET на Metal, событие 1,
   успешный гостевой ACK команды 1, READY, пустой слот, LAST = 1, эпоху 1
   и отсутствие опубликованного кадра. Ждать разрешения после возврата
   из шага x86 вне MMIO. Время ожидания входит в общий срок гостевого
   запуска. При закрытии управляющего сокета, неверном байте или
   истечении срока завершиться с ошибкой без кадра.
2. Разрешить работу первому процессу. Проверить завершение CLEAR с
   событием 2 и для B завершение DRAW с событием 6. Требовать
   `OD_GRAPHICS_CONTINUED`, HLT с кодом 0 и событие PRESENT 3 для A
   или 7 для B. Послать HELLO сразу после разрешения продолжить.
   Проверить обычный сеанс ODFT и все пиксели поколения 1. Получение
   FRAME не гарантирует появления всей записи в журнале. Дождаться
   полных строк с маркерами `OD_GRAPHICS_GATE`, `OD_GRAPHICS_CONTINUED`,
   `OD_GRAPHICS_X86` и `OD_GRAPHICS_LAB`. Каждый должен встретиться
   один раз в указанном порядке.
3. Закрыть первое соединение и получить успешный статус выхода первого
   VMHost. Убедиться, что второй процесс жив, не сообщил о продолжении
   и не выдал кадр. Только тогда дать ему разрешение и потребовать те
   же проверки до полного кадра и штатного выхода.
4. Повторить с другим порядком остановки. Контрольные случаи с неверным
   байтом и EOF должны отвергаться даже при исправном гостевом TARGET.

## 5. Ограничения методики

### S10-11: дополнительная opt-in проверка изменения размера в AppKit

`OD_S10_11_NATIVE_RESIZE=1 swift test --package-path apps --filter DisplayWindowResizeXCTests` явно включает тест, который использует реальные `DisplayWindow`, `CAMetalLayer` и `MetalPresenter` в основном цикле AppKit. Без этой переменной он пропускается, не открывая окно. Тест программно меняет размер содержимого окна между нечётными и чётными размерами в точках, сверяет фактические логические границы и физический drawable с `bounds × backingScaleFactor`, проверяет поля `.fit`, байты обрезки `.pixelExact`, сохранение generation/hash кадра и перерисовку после смены режима. Пиксели читаются через `MetalPresenter.renderOffscreen`: это offscreen-доказательство, не скриншот и не захват onscreen drawable. Если Metal недоступен, включённый тест также пропускается.

Тест не выполняет изменение размера мышью (`inLiveResize`), перенос окна между экранами с разными backing scale и смену гостевого режима в живом окне. Имеющийся `python3 tests/system/display_failure_smoke.py --only 3b` проверяет настоящий writer debug VMHost и последовательность состояний `FrameReader` через headless-путь `--watch-ms`, но не подключает этот reader к окну AppKit. В текущем host окружении доступен один физический дисплей с одним scale. Эти случаи остаются открытыми; дополнительная проверка не меняет checkbox приёмки S10-11.

- Генератор/reference formulas unit-tested на существующих эталонах 64×48. S10-10 запускает реальный guest code на 1920×1080 и 2560×1600 и измеряет transport/presentation, но не byte-compares каждый полноразмерный guest frame с reference image. Полный размер здесь означает guest mode и Metal drawable, а не физический размер основного экрана (в текущем fingerprint экран 5120×2880).
- Проверка уровня 2 доказывает, что VMHost передал байты корректно, но не доказывает, что гостевой код записал правильный узор; это задача S10-08 (probe) с манифестом ожидаемого хеша.
- Масштабированный показ проверяется `tests/system/display_viewer_scaled_smoke.py` на кадре 64×48 (размеры окна 128×96, 100×100, 99×99, 200×50, 50×200, 32×24, pixel-exact с обрезкой 10×10, 63×47, 40×100, 200×30 и Retina: логический размер и `--backing-scale 2`, физический размер drawable в отчёте). Отчёт показывает **оба** размера: логический (точки) и физический (пиксели) = округление(логический × scale). Реальный экран Retina смотрелся только как число (`window geometry`), не глазами.
- Уровень 3 опирается на macOS Metal; результаты зависят от версии macOS и GPU. Версия и модель записываются в отчёт.

## 6. Отказы транспорта и процесса (S10-24)

Статус: реализовано и проверено локально (macOS 26.7.1, Apple Silicon, debug-сборка); ревью 2026-11-22: замечания исправлены, повторное ревью не проходило. Контракт — [FRAME_TRANSPORT_V1.md](../../protocols/control/FRAME_TRANSPORT_V1.md) (раздел 5.2 seqlock, 6.3 режимы, 6.4 очередь, 7.2 состояния, 8 совместимость и отказы); контракт не менялся.

### 6.1. Как вызываются отказы

- **Реальный VMHost + хук.** `od-vmhost --display-smoke pattern --display-test-fault NAME` (`apps/vmhost/Sources/DisplayFaultHook.swift`). Хук **есть только в debug-сборке** (`#if DEBUG`): релизный `od-vmhost` отвечает на флаг ошибкой использования (код 1, проверено сборкой `swift build -c release`). Хук не меняет формат и алгоритм публикации: каждый кадр идёт через настоящий `FrameTransportWriter.publishFrame`, подменяются только источник пикселей и тайминг. Имена: `mid-write:1`, `mid-write:2` (запись первой/второй публикации останавливается на половине пикселей слота навсегда; слот имеет `generation = 0`, `FRAME` не отправлен), `flood:N` (после первого кадра N синтетических кадров пачками по 500 за такт, каждые 100 кадров — новый режим; пиксель кадра поколения `g` равен `[g, g>>8, g>>16, 0]`, поэтому смесь двух кадров обнаруживается), `mode-change` (через 400 мс после первого кадра `MODE` с половинным размером без кадра, попытка опубликовать кадр заменённого режима, через 800 мс — первый кадр нового режима). Допустимо только для профиля `pattern`, одного экрана, без `--display-hold-until-claim`.
- **Fake VMHost** (`display_failure_smoke.py --fake-vmhost KIND`) для чужих версий: VMHost, который говорит `VERSION 9`, `ANNOUNCE` версии 2, память с заголовком версии 2 или `pixel_format = 9`. Это тестовый двойник, а не хук в продукте.
- **Состояние UI** берётся из настоящего читателя: `open-desktop-display-viewer --vmhost PATH --watch-ms N` (offscreen, без окна и дампа) печатает строку `viewer-state: …` на каждое изменение состояния экрана 0 и `viewer-end: …` в конце. Имена состояний — раздел 7.2 протокола. Слова окна для каждого состояния — `MachineWindowModel.overlay` (проверены в `apps/macos/Tests/MachineWindowTests.swift`): `NO_SIGNAL` — «Нет сигнала», `MODE_CHANGING` — «Смена режима экрана» (в просмотрщике «Changing mode»), `DISCONNECTED` — «Нет сигнала: VMHost отключился» и причина, `INCOMPATIBLE` — «Несовместимая версия» и причина. Кадр рисуется только в `SHOWING`.
- **Счётчики очереди уведомлений.** `NotificationQueue` считает замененные до отправки уведомления (`superseded_frames`, `superseded_modes`, `superseded_cursors`) , наибольший объём очереди (`high_water_bytes`), число ответов EAGAIN на `send` (`send_would_block`, доказательство, что сокет был полон) и число сообщений, принятых сокетом по частям (`partial_sends`); `--display-smoke` печатает их в stderr при завершении: `od-vmhost-smoke: notification queue: …`. Счётчики не входят в протокол.

### 6.2. Сценарии, критерии и состояние UI

| № | Отказ | Pass | Fail | Состояние UI |
|---|---|---|---|---|
| 1a | VMHost убит SIGKILL внутри записи **первого** слота (`mid-write:1`) | Просмотрщик ни разу не вошёл в `SHOWING`; последнее состояние `DISCONNECTED`; `accepted = 0`; статус VMHost 137; обнаружение не позже 5 с после убийства | Кадр показан; состояние не терминальное | «Нет сигнала: VMHost отключился» |
| 1b | То же внутри записи **второго** кадра (`mid-write:2`), читатель Python | После первого кадра (равен эталону) в памяти ровно один слот с `generation = 1` и один с `generation = 0`, первая половина которого — недописанные байты `0xA5`, вторая нетронута; чтение этого слота по seqlock отвергнуто (`g1 = 0`); `FRAME` для него не объявлен; после убийства EOF; процесс завершён сигналом 9; первый кадр цел | `FRAME` для недописанного слота; нет EOF | `NO_SIGNAL → SHOWING → DISCONNECTED` |
| 1c | То же, просмотрщик | `SHOWING 64×48`, затем `DISCONNECTED`; `generation = 1`, `accepted = 1`; статус 137 | Кадр после `DISCONNECTED`; порванный кадр | `SHOWING` → «Нет сигнала: VMHost отключился» (последний кадр не показывается) |
| 2a | Читатель шлёт `HELLO` на 1,5 с позже запуска | VMHost жив до `HELLO` (он ждёт его, раздел 6.1); затем `ANNOUNCE`, `MODE`, кадр, равный эталону | VMHost завершился без читателя | `NO_SIGNAL → SHOWING` |
| 2b | Читатель принял память, но читает уведомления поздно (VMHost успел опубликовать 3000 кадров, `flood:3000`) | VMHost жив; `MODE`/`FRAME` строго растут; последние `MODE`/`FRAME` равны последним, опубликованным VMHost; старые уведомления дают отброшенный кадр (слот переписан, `g1 ≠ N`), не ошибку; последний кадр принят целиком (все пиксели поколения 3001) | Потеряно последнее состояние; принят кадр, смешанный из двух поколений | `SHOWING` на последнем поколении |
| 3a | Смена режима между двумя кадрами (`mode-change`), читатель Python | Порядок `MODE(c)`, `FRAME(c)`, `MODE(c+1, 32×24)`, `FRAME(c+1)`; между последними двумя не меньше 0,4 с; кадр заменённого режима VMHost не опубликовал (`published=false`); кадр нового режима принят целиком | `FRAME` старого режима после нового `MODE`; кадр без `MODE` | `SHOWING → MODE_CHANGING → SHOWING` |
| 3b | То же, просмотрщик | Состояния `SHOWING 64×48 (count 1)`, `MODE_CHANGING`, `SHOWING 32×24 (count 2)`; `generation = 2` | Нет `MODE_CHANGING`; кадр старого режима поверх нового | «Смена режима экрана», затем кадр |
| 4a | VMHost получает `HELLO` версии 1, 2, 9 | Ровно 16 байт `VERSION` (версия 3), память не передана, EOF, статус 0 | Дескриптор или ответ длиннее | — (сторона VMHost) |
| 4b | UI получает: `VERSION 9`; `ANNOUNCE` версии 2; память версии 2; `pixel_format 9` | Просмотрщик в `INCOMPATIBLE` с причиной, называющей версию или поле; `SHOWING` не было; `accepted = 0`, `generation = 0`; слот не читался (после `ANNOUNCE` fake присылает правдоподобные `MODE` и `FRAME`, они не обрабатываются) | Любой кадр; `DISCONNECTED` вместо `INCOMPATIBLE` | «Несовместимая версия» и причина |
| 5a | Переполнение очереди: читатель не читает, VMHost публикует 30 000 кадров и 300 режимов (`flood:30000`) | VMHost жив и не растёт по RSS (прирост менее 4 МиБ); сокет был полон (`send_would_block > 0`: `send` отвечал EAGAIN; VMHost сбрасывает очередь после каждого кадра, как цикл после публикации); очередь не больше 256 байт; прочитанные позже последние `MODE`/`FRAME` равны последним опубликованным; последний кадр цел; `принято FRAME + superseded_frames = опубликовано` (каждое потерянное уведомление в счётчике); после закрытия сокета статус 0 | Падение VMHost; рост очереди; потеряно последнее состояние; расхождение счётчика | `SHOWING` на последнем поколении |
| 5b | То же, читает просмотрщик | Состояние `SHOWING`, без `DISCONNECTED`/`INCOMPATIBLE`; `generation = 30001`; статус VMHost 0; счётчики в stderr, очередь не больше 256 байт (читатель, который успевает, может не потерять ничего) | Терминальное состояние | `SHOWING` |
| 6 | Повторный `ftruncate` принятого дескриптора (раздел 8.3, исключение `SIGBUS`) | Для размеров `total`, `total/2`, 16384, 0, `2·total` — `EINVAL`; `st_size` не изменился; последняя страница отображения читается | Любой вызов успешен | — |

Пример строки, которую видит человек в просмотрщике (1c): `viewer-state: SHOWING width=64 height=48 mode_change_count=1`, затем `viewer-state: DISCONNECTED: VMHost closed the connection`, `viewer-end: state=DISCONNECTED generation=1 accepted=1 vmhost_status=137`.

Модульные проверки той же логики в одном процессе (настоящие writer и reader, `apps/vmhost/Tests/DisplayFailureTests.swift`): слот переписан между `g1` и `g2` (кадр отброшен, состояние и показанный кадр прежние, следующий кадр принят); уведомление о слоте с `generation = 0` и о переписанном слоте — без копирования и без ошибки; смерть пира между сообщениями и посреди заголовка или payload — `DISCONNECTED`; запись без читателя не блокируется, а запись в закрытый сокет — ошибка, не сигнал; поздний читатель принимает только последний кадр целиком; смена режима между двумя чтениями (`SHOWING → MODE_CHANGING → SHOWING`, кадр заменённого режима writer не публикует, чужой `FRAME` старого режима — ошибка протокола); чужая версия сообщения (1, 2, 4, 9) — `INCOMPATIBLE` до отображения памяти; чужая версия заголовка памяти — `INCOMPATIBLE`, ни один слот не прочитан и `reader_claim` не записан; переполнение очереди 3000 кадров с 30 сменами режима (очередь не больше 256 байт, счётчики, последнее состояние); счётчики на каждую замену.

### 6.3. Что здесь не доказано

- История состояний UI в сценариях 1b, 2b, 3a и 5a строится **моделью** таблицы 7.2 в Python (`UiModel`), а не настоящим читателем; настоящий читатель проверяется в сценариях через просмотрщик (1a, 1c, 3b, 4b, 5b) и Swift-тестами `DisplayFailureXCTests`.
- Путь «сокет принял сообщение частично» не выполняется: на этом ядре Unix stream socket принимает или отказывает целым сообщением (`partial_sends = 0` даже при буфере в 1 КиБ). Путь EAGAIN выполняется (`send_would_block > 0`); порядок и целостность сообщений при заполненном сокете проверяет `testMessagesStayWholeAndInOrderWhenTheSocketFillsUp`, но не частичную отправку.
- Слова состояний проверены моделью окна (`MachineWindowModel`, тесты без окна) и строками просмотрщика, **не глазами** на реальном окне.
- Убийство VMHost делается сигналом SIGKILL в заданной хуком точке (внутри копии пикселей, `generation = 0`). Случайный момент убийства (произвольная инструкция записи) не перебирается; безопасность такого момента следует из seqlock (раздел 5.2) и проверяется модульным тестом переписанного слота.
- «Читатель подключился позже writer-а» понимается как «читатель принял память и читает уведомления позже»: VMHost публикует кадры только после `HELLO` и `ANNOUNCE` (раздел 6.1), поэтому кадра до подключения не бывает (2a). Окно, которое вообще не открывалось, проверяет только состояние `CONNECTING`/`NO_SIGNAL`.
- Перезапуск VMHost после отказа не проверяется (ISSUE-673). Исключение `SIGBUS` (8.3) снято наблюдением на macOS 26.7.1, не гарантией и не на минимальной поддерживаемой версии (ISSUE-672).
- Сценарии проверены на debug-сборке; хук в релизной сборке отсутствует, поэтому сценарии 1–3 и 5 релизным бинарником не воспроизводятся.

### Гостевой probe жизненного цикла экрана 1

`cargo test -p od-machine --offline --lib stage10_display_probe::tests` запускает отдельный fixture `display_probe_bars_64x48_seed0_two_screen_lifecycle.img`. Он проверяет guest-read CAPS и отсутствие обращения к экрану 1 при выключенной capability, ошибочный commit, два поколения кадра с эталонным hash, отключение, отказ doorbell и повторное включение. Результаты и ограничения записаны в [отчёте S10-15](../reports/STAGE_10_REPORT.md#s10-15-screen-1-lifecycle-guest-probe--2026-11-29). Воспроизводимость fixture: `python3 -m unittest tools.build.test_build_stage10_display_probe`.

Тот же targeted набор запускает fixture `display_probe_bars_64x48_seed0_two_screen_reset_reinit.img`: после двух guest кадров host сбрасывает тот же display owner, затем гость считывает сброшенный протокол и повторно инициализирует оба экрана. Тест проверяет сохранённый framebuffer, отсутствие текущего кадра, generation, mode counters/epochs и эталоны. Rust tests прошли 11/11, generator tests — 16/16, независимое ревью `gpt-6.1-sol/high` 2026-11-29 — PASS. Reset из `DISABLED`, guest OS/driver и UI/transport reset не проверялись. Границы — в [отчёте](../reports/STAGE_10_REPORT.md#s10-15-guest-reset-re-init-probe--2026-11-29).

Отдельная fixture `display_probe_bars_64x48_seed0_two_screen_reset_reinit_disabled.img` проверяет reset из `DISABLED`: гость повторно отключает screen 1 и получает `NO_ACTIVE_MODE` на doorbell; generation и backing сохраняются. Rust tests 12/12 и generator tests 17/17 прошли; независимое ревью `gpt-6.1-sol/high` 2026-11-29 — PASS. Guest OS/driver и UI/transport reset не проверены. Подробности — в [отчёте](../reports/STAGE_10_REPORT.md#s10-15-reset-из-disabled--2026-11-29).
