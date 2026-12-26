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
cargo build --offline -p od-host
swift build --package-path apps --product od-vmhost
python3 tests/system/graphics_lab_smoke.py --expect-unsupported
python3 tests/system/graphics_lab_smoke.py --build
```

Для отрицательного контроля снять `OD_GRAPHICS_LAB_LIBRARY` из окружения и
использовать обычный каталог сборки. Обычный VMHost должен отвергнуть
`--graphics-lab` до создания файла. Второй запуск строит отдельные
артефакты Cargo и SwiftPM, с включённой возможностью `graphics-lab`.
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
данные и проверить сохранённые байты. SUBMIT не вызывает эту функцию.
В очереди A операции 2, 3, 4 и 6 возвращают UNSUPPORTED.

Тесты сцены B исполняются в процессе Rust на macOS с реальным Metal.

```sh
cargo test --offline -p od-host --features graphics-lab --lib graphics_lab::shader::
cargo test --offline -p od-host --features graphics-lab --lib graphics_lab::triangle::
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
исполнять командный буфер. Это отдельный опыт с
транслятором и GPU, без объявления DRAW на шине.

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
