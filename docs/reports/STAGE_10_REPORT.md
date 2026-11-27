# Этап 10. Отчёт: графика и ускорение через Metal

Статус отчёта: **промежуточный. Этап 10 НЕ принят.** Отчёт начат по состоянию ветки `feat/s9-stage` (исходная точка — `ce87a74`) и ниже обновлён по подтверждённым merges и проверкам в `stage11` на 2026-11-27. Подготовленный файл, каталог или пустой модуль сами по себе не закрывают задачу.

Связанные документы: [план этапа 10](../plans/STAGE_10.md), [этап 10 дорожной карты](../ROADMAP.md#этап-10-графика-и-ускорение-через-metal), [виртуальная плата](../specs/VIRTUAL_BOARD.md), [реестр проблем](../KNOWN_ISSUES.md), [отчёт этапа 9](STAGE_9_REPORT.md).

## 1. Сводка

Всего задач S10-00…S10-41 по плану: 34 (S10-00…S10-26, S10-30…S10-34, S10-40, S10-41).

| Статус | Количество | Задачи |
|---|---|---|
| Принято после review | 5 | S10-00, S10-01, S10-07, S10-08, S10-24 |
| Ревью пройдено (контракт, без кода) | 2 | S10-02, S10-05 (2 прохода) |
| Ревью пройдено (код od-machine) | 1 | S10-03 |
| Ревью пройдено (код od-host + ABI) | 1 | S10-04 |
| Ревью пройдено (код VMHost) | 1 | S10-06 |
| Ревью пройдено (2 прохода; окно глазами не проверено) | 1 | S10-11 |
| Спецификация: ревью пройдено; код v2 написан, ожидает ревью | 1 | S10-13 |
| Спецификация: самопроверка; код host-части написан, ожидает ревью (доставка в гостя blocked) | 1 | S10-16 |
| Спецификация и код устройства: ревью пройдено; host ABI, VMHost (писатель), UI (читатель, наложение) написаны, ожидают ревью; живой курсор не проверен | 1 | S10-14 |
| Код и review частично завершены, плановый критерий приёмки не закрыт | 2 | S10-09 (нет ручного скриншота), S10-15 (нет гостевого probe двух экранов и последовательности драйвера экрана 1) |
| `not_started` | 18 | остальные задачи, см. таблицу ниже |

Чекбоксы в плане отражают закрытие критериев конкретной задачи после ревью. S10-09 и S10-15 остаются открыты, хотя часть реализации и review для них уже завершены.

## 2. Таблица задач

| Задача | Статус | Коммит | Ревью | Комментарий |
|---|---|---|---|---|
| S10-00 | ревью пройдено | 6fcce92 | субагент Opus, замечания учтены | Отчёт, плата, карта проекта |
| S10-01 | ревью пройдено | (см. коммит ниже) | субагент Opus, замечания учтены | Методика и эталоны |
| S10-02 | ревью пройдено (контракт, без кода) | (см. коммит ниже) | ревью 1: major 1, minor 8; ревью 2: blocker и major нет, minor учтены | Контракт дисплейного устройства |
| S10-03 | ревью пройдено (код в od-machine, тесты OK) | (см. коммит ниже) | ревью 1: blocker/major нет, minor 4 — исправлены, повторного ревью не было | Модель устройства в `od-machine` |
| S10-04 | ревью пройдено (код od-host + ABI) | (см. коммит ниже) | ревью 1: minor 3 — исправлены; повторного ревью не было | `od-host` и C ABI; см. раздел S10-04 |
| S10-05 | ревью пройдено (2 прохода; контракт, без кода) | — | ревью 1: major 2, minor 5 — исправлены; ревью 2: blocker и major нет, minor 2 — исправлены без повторного ревью | Транспорт кадров; см. раздел S10-05 |
| S10-06 | ревью пройдено (2 прохода) | — | первое ревью: blocker нет, major 1 (отчёт), minor 6 — исправлены, повторного ревью не было | Публикация кадров из VMHost; см. раздел S10-06 |
| S10-07 | принято 2026-11-27 после проверки evidence | 65afcdb | ревью 1 учтено; ревью 2: major исправлен, повторное — замечаний нет; предоставленный пользователем скриншот визуально проверен | На `f18ab62` свежая сборка и smoke вне sandbox: 64×48, 0 отличий; реальное окно с test pattern подтверждено скриншотом в `work/stage10/s10-07-2026-11-27/`; без гостя |
| S10-08 | принято после review | 37622e4 | Opus review; исправление `628c0e3` | Гостевой probe по firmware-board пути; прежний blocker dword MMIO снят, см. `DISPLAY_DEVICE.md` §13.1 |
| S10-09 | реализовано, приёмка открыта | feaa3eb | review fix `7083862`; 5/5 автоматических smoke | Ручной скриншот не получен; открыта [ISSUE-663](../KNOWN_ISSUES.md#issue-663-s10-09-ручной-скриншот-окна-probe-не-получен) |
| S10-10 | not_started | — | — | Измерения пути кадра |
| S10-11 | ревью пройдено (2 прохода; окно глазами не проверено) | (см. коммит ниже) | ревью 1: major 1, minor 5 — исправлены; ревью 2: blocker и major нет | Размер окна, масштаб, Retina; см. раздел S10-11 |
| S10-12 | not_started | — | — | Привязка к PCI (blocked до S4-30 и решения о vendor ID) |
| S10-13 | ревью пройдено (спецификация и код v2 od-machine) | (см. коммит ниже) | спецификация: ревью 1 major 1, minor 8 — исправлены; повторное: blocker и major нет. код: ревью 1 minor 3 — исправлены, повторного ревью кода не было | Протокол display-only драйвера и версия 2 устройства (контракт + `od-machine`); см. раздел S10-13 |
| S10-14 | путь курсора (ABI, писатель VMHost, читатель, наложение): ревью пройдено (2 независимых прохода по коду, minor исправлены); сквозной прогон регистры→Metal не выполнен (профиль ABI 3 не реализован) | (см. коммит ниже) | код: независимое ревью ABI и писателя/наложения; minor 9+5 исправлены, повторного прохода нет | Курсор: DISPLAY_DEVICE.md §15, frame transport v2 (FRAME_TRANSPORT_V1.md §10), ABI, VMHost, UI; см. раздел S10-14 |
| S10-15 | реализация прошла review, критерии задачи закрыты частично | f4dc5aa | merge принят после Opus review | Открыты [ISSUE-653](../KNOWN_ISSUES.md#issue-653-s10-15-приложение-opendesktop-показывает-только-экран-0-второе-окно-есть-только-у-смоук-просмотрщика), [ISSUE-654](../KNOWN_ISSUES.md#issue-654-s10-15-нет-смоука-двух-дампов-в-testssystem-п-7-и-8-проверок-frame_transport_v1md-1110-не-автоматизированы) и [ISSUE-655](../KNOWN_ISSUES.md#issue-655-s10-15-dump-frame-просмотрщика-пишет-один-экран-за-запуск-frame_transport_v1md-118-описывает-два-файла-за-один) |
| S10-16 | спецификация: ревью пройдено (@8caf0b3, исправлено); код host-части: ревью пройдено (1 независимый проход, minor исправлены); доставка в гостя blocked | (см. коммит ниже) | спецификация: самопроверка + независимое ревью; код: независимое ревью кода, minor 6 исправлены, повторного прохода нет | Ввод из окна: `INPUT_TRANSPORT_V1.md`; события доходят до ограниченной очереди VMHost, `GUEST_DELIVERY = 0`; ручной ввод в окне не проверен; см. раздел S10-16 |
| S10-17 | not_started | — | — | Решение по IOSurface по замерам |
| S10-18 | not_started | — | — | GOP этапа 7 (blocked до этапа 7) |
| S10-19 | not_started | — | — | Linux на GOP (blocked до этапов 5 и 7) |
| S10-20 | not_started | — | — | Windows Setup на GOP (blocked до этапов 7 и 8) |
| S10-21 | not_started | — | — | Linux display-only (blocked до этапа 5) |
| S10-22 | not_started | — | — | Windows display-only WDDM (blocked до этапа 8) |
| S10-23 | not_started | — | — | Динамическое разрешение и т. д. в Windows |
| S10-24 | принято после review; открыто ограничение платформы | 4d3b9a9 | review fixes включены в merge | Сценарии отказов реализованы; повторный `ftruncate` проверен только на macOS 26.7.1, см. [ISSUE-672](../KNOWN_ISSUES.md#issue-672-s10-24-отказ-повторного-ftruncate-posix-shm-подтверждён-только-на-одной-версии-macos) |
| S10-25 | not_started | — | — | Длительный прогон ступени 2 |
| S10-26 | not_started | — | — | Промежуточное ревью G1–G3 |
| S10-30 | not_started | — | — | Scope ускоренного пути (после S10-23) |
| S10-31 | not_started | — | — | Контракт графического протокола |
| S10-32 | not_started | — | — | Контракт трансляции шейдеров |
| S10-33 | not_started | — | — | Контракт синхронизации и device loss |
| S10-34 | not_started | — | — | План ступеней 3–5 |
| S10-40 | not_started | — | — | Итоговое ревью ступеней 1–2 |
| S10-41 | not_started | — | — | Приёмка ступеней 1–2 |

## 3. Задачи

Разделы по задачам добавляются вместе с самой задачей. S10-00 уже принят после независимого ревью (коммит `6fcce92`); его исходные документы и проверки описаны ниже. Остальные статусы в таблице отражают факты по каждой задаче и не меняются этим отчётом.

### S10-00. Scope, отчёт и плата

- Файлы: этот отчёт; строка «Экран» в [VIRTUAL_BOARD.md](../specs/VIRTUAL_BOARD.md) (ссылка на будущий `DISPLAY_DEVICE.md`, GOP и GPU acceleration не тронуты); [PROJECT_LAYOUT.md](../PROJECT_LAYOUT.md) (документы этапа 10 и fixtures `tests/fixtures/guest/stage10/`).
- Проверки: `python3 tools/check_layout.py` — 45 ошибок до и после изменения (базовый уровень, связан со ссылками на ignored `work/`).

### S10-01. Методика проверки изображения и эталоны

- Файлы: [docs/testing/DISPLAY.md](../testing/DISPLAY.md) (четыре уровня доказательств, допуски, инструменты); [tools/build/display_pattern.py](../../tools/build/display_pattern.py) (детерминированный генератор raw-узоров `gradient`, `bars`, `checker`, печатает SHA-256); [tests/system/display_compare.py](../../tests/system/display_compare.py) (сравнение raw-кадров, допуск на канал, коды выхода 0/1/2); [tools/build/test_display_pattern.py](../../tools/build/test_display_pattern.py) (11 unittest); эталоны и формулы в [tests/fixtures/guest/stage10/README.md](../../tests/fixtures/guest/stage10/README.md): `bars_64x48_seed0.raw` (SHA-256 `a738f2f3…a3e2`) и `checker_64x48_seed0x204080.raw` (`12779eb3…d529`), по 12 288 байт каждый.
- Проверки: `python3 -m unittest tools/build/test_display_pattern.py` — 11 тестов OK; повторная генерация даёт тот же хеш; сдвиг одного байта детектируется (exit 1); неверный размер даёт exit 2; `--help` у обоих скриптов работает.
- Ревью: независимый субагент (Opus, medium), замечания: blocker и major нет; minor (формулировки docstring, имя файла fixture с hex-seed, текст ошибки размера, покрытие тестами gradient/--help/списка отличий, описание кода 2) исправлены. Повторного ревью после minor-правок не проводилось; их покрывают новые тесты.
- Ограничения: методика проверена только на эталонах 64×48; уровни 2–3 ещё не применялись к кадрам VMHost или Metal.

### S10-02. Контракт дисплейного устройства

- Статус контракта: ревью пройдено (два прохода; blocker и major нет). Кода в этой задаче нет. Историческая заметка: при первоначальном ревью S10-08 был заблокирован dword MMIO (§13.1); этот blocker снят firmware-board путём в [S10-08](../plans/STAGE_10.md#s10-08-сделать-гостевой-probe-дисплея) и не является текущим.
- Ревью 1 (архитектурное):
  - **major:** §7.2/§7.4 описывали код `feat/s9-stage`, который отстаёт от `main` на 20 коммитов (merge-base `336083a`). Условия безопасности «без callback» теперь сверены с `main`: page generations только для `Ram`; `write_bytes` проверяет и повышает поколения до копирования; `code_page_generation` и `tracked_code_snapshot` требуют `Ram`; JIT-путь `f300ef8`. Записано, что S10-03 сверяет эти условия с собственной базой, а правка «Committed writes» в `MACHINE_CONTRACT.md` делается по тексту `main`.
  - **minor, исправлены:**
    - A/D-эффекты walk при `DeviceError` (§9.2);
    - `COUNTER_EXHAUSTED` как шаг 5 в `MODE_COMMIT` (§5);
    - класс доступа «RO + doorbell» (§4);
    - `ACTIVE` в предикате «кадр есть» (§6, §10.1);
    - согласование `FB_BASE`/`FB_SIZE` с картой при сборке шины и типизированный handle (§7.3);
    - имя `BusAccessError::UnmappedPhysical`;
    - ширины 36/64 (§2.1);
    - исторический blocker S10-08 (§13.1; снят позже, см. [актуальный статус S10-08](../plans/STAGE_10.md#s10-08-сделать-гостевой-probe-дисплея)).
- Файлы: [DISPLAY_DEVICE.md](../specs/DISPLAY_DEVICE.md) (новый); строка «Экран» в [VIRTUAL_BOARD.md](../specs/VIRTUAL_BOARD.md) — ссылка на контракт и фиксированные адреса.
- Конфигурация v1: один экран, `BGRX8888` (байты B,G,R,X; LE), stride = width × 4, до 4096×2304, `FB_SIZE` = 37 748 736 байт (36 MiB). Лимиты проверяются до умножения: после проверки произведение < 2^26; без проверки переполняется даже `u64`.
- Адреса без PCI: framebuffer `0xF800_0000` + 36 MiB, регистры MMIO `0xFC00_0000` + 4 KiB; диапазон `0xF800_0000–0xFC00_0FFF` зарезервирован под дисплей. Существующие карты `od-machine` его не пересекают; общей карты платы ещё нет — открытый вопрос.
- Регистры: 32 бита, LE, только dword-доступ. `WIDTH`/`HEIGHT`/`FORMAT` — запрос; `MODE_COMMIT` применяет режим атомарно или пишет код в `STATUS.COMMIT_ERROR`; `FRAME_GENERATION` — doorbell «кадр готов»; host не сканирует по таймеру. Внутренний `frame_mode_epoch` не даёт показать старую память в новом режиме.
- Backing: выбран вариант (б) — новый `MemoryRegionKind::Framebuffer`. Backing в `PhysicalMemory`, вне `RamLimits`, без committed-write callback. Fetch и page-table структуры в регионе запрещены (backend-ошибка), поэтому кеши кода и трансляций от его байтов не зависят. Вариант (а) отвергнут: callback на каждый пиксель, учёт в `RamLimits`, риск показать регион ОС как RAM. Места кода для S10-03 перечислены в §7.4 контракта.
- Ошибки: исправимые гостем (коды в `STATUS`, RO/резерв игнорируются) и backend (`DeviceError::UnsupportedWidth`/`Misaligned`/`UnsupportedSpace`, выход за окно — ошибка шины). Сверено с разделами «Синхронная MMIO/PIO bus» и «Committed writes» `MACHINE_CONTRACT.md` и с `enum DeviceError` в `bus.rs`.
- Источник формата: UEFI 2.11, GOP `PixelBlueGreenRedReserved8BitPerColor`. Страница uefi.org вернула 403, номер подраздела не перепроверен.
- **Исторический статус на момент этой записи:** считалось, что tracked paged-путь CPU делает в MMIO только qword-записи, и S10-08 заблокирован. Это снято решением использовать firmware-board путь; актуальные реализация и статус — в [S10-08](../plans/STAGE_10.md#s10-08-сделать-гостевой-probe-дисплея) и выше в отчёте.
- Открытые вопросы (§13 контракта): подтвердить адреса после карты S4-00/S4-30; reset не сбрасывает `generation`; состав snapshot.

### S10-03. Модель устройства в `od-machine` — ревью пройдено

- Файлы: `crates/od-machine/src/display_device.rs` (новый: регистры, MODE_COMMIT, doorbell, счётчики, host handle `DisplayHandle`, `read_frame_into`); `crates/od-machine/tests/display_device.rs` (новый, 5 интеграционных тестов); `physical_memory.rs` (`MemoryRegionKind::Framebuffer`, backing вне `RamLimits`, без callback и page generations); `bus.rs` (согласование FB_BASE/FB_SIZE и окна регистров при сборке `MachineBus`, `DisplayBindingError`); `page_walk.rs`, `identity_memory_adapter.rs` (fetch и table read из Framebuffer — backend-ошибка); `lib.rs`; раздел «Display device (S10-03)» в `docs/specs/MACHINE_CONTRACT.md`.
- Проверки: `cargo test -p od-machine --offline` — все наборы OK (lib 99 тестов); `cargo check --workspace --all-targets --offline` — OK; `git diff --check` — чисто. `cargo fmt --all -- --check` падает только на `tools/power-loss/src/main.rs`, не тронутом в этой задаче.
- Ревью: независимый субагент (Opus, medium): blocker и major нет; minor исправлены (текст о типе ошибки fetch, проверка всех MMIO-привязок дисплея, checked-сравнение смещения, тесты приоритета ошибок размера над форматом). Повторного ревью после minor-правок не проводилось; их покрывают тесты.
- Отклонения и открытые вопросы: `current_mode()` возвращает структуру с нулевыми полями как «режима нет» (а не `Option`); `read_frame_into` принимает `&MachineBus`, `ModeChanged` в штатном вызове недостижим и проверяется через внутренний хук; handle не привязан к шине кодом (только документом). Историческая оговорка о blocker S10-08 относилась к tracked paged-пути; он снят firmware-board путём (см. [S10-08](../plans/STAGE_10.md#s10-08-сделать-гостевой-probe-дисплея)).
- Не сверено с `main`: пункты §7.4 (а)–(д) контракта (page generations, `tracked_code_snapshot`, JIT-путь od-host). На этой ветке эквивалентных механизмов нет; тестов «code-API отвергает Framebuffer» нет.

### S10-04. Кадр через `od-host` и C ABI — ревью пройдено

- Файлы: `crates/od-host/src/display.rs` (новый: opaque handle, `od_display_session_create/destroy/mode/read_frame/step`, 12 unit-тестов); `crates/od-host/src/lib.rs` (одна строка `mod display;`); `crates/od-host/Cargo.toml` и `Cargo.lock` (path-зависимость `od-machine`); `include/open_desktop/display_abi_v1.h` (новый); `docs/specs/DISPLAY_HOST_ABI_V1.md` (новый). `host_abi.h`, `session_abi_v1.h` и их реализации не тронуты.
- **Первое production-использование `od-machine` из `od-host`:** добавлена зависимость `od-machine = { path = "../od-machine" }`; цикла нет (`od-machine` зависит только от `od-isa`).
- Решения: handle — никогда не переиспользуемый идентификатор из процессного реестра (не указатель), поэтому повторный destroy и подделанный handle дают `INVALID_HANDLE` детерминированно; перекрывающиеся вызовы на одном handle — `BUSY`; panic под `catch_unwind` — `INTERNAL_ERROR`, сессия помечается неисправной; все структуры несут `abi_version`, `struct_size` (в том числе выходные: заполняются вызывающим до вызова); `step` для профиля 1 — `OK` + `outcome = NOTHING_TO_EXECUTE`. **Историческая запись до S10-08:** профиль 2 был зарезервирован, но возвращал `UNSUPPORTED_PROFILE`; профиль 2 реализован в [S10-08](../plans/STAGE_10.md#s10-08-сделать-гостевой-probe-дисплея). Профиль 1 остаётся единственным test-only профилем этого раннего среза: при `create` он программирует режим 64×48 BGRX (stride 256) и рисует узор `bars` seed 0 (тот же алгоритм, что `display_pattern.py`; кадр равен фикстуре `bars_64x48_seed0.raw`, SHA-256 `a738f2f3…a3e2`) через регистры и память устройства. Test-only функций в ABI нет; тест `od-host` сравнивает кадр с файлом фикстуры.
- Проверки (2026-11-06): `cargo test -p od-host --offline` — 12 новых тестов `display::tests` OK; `memory_corpus` (22) и `stage3_dword_store_corpus` (5) OK; в lib-наборе 299 OK и **21 FAILED** (`MappingAlreadyLive`, JIT-тесты `s3_20*` и `native_register_v1_corpus`) — те же 21 падений при `--skip display` и при `--test-threads=1`, код этих тестов не менялся; причина не исследована, не чинилась. `cargo check --workspace --all-targets --offline` — OK; `cc -fsyntax-only -x c include/open_desktop/display_abi_v1.h` (и как C++) — OK; `git diff --check` — чисто; `cargo fmt --all -- --check` падает только на `tools/power-loss/src/main.rs`.
- Не проверено в S10-04: вызов из Swift, многопоточность, производительность копии. Профиль 2 на момент отчёта был не реализован; см. последующее закрытие в [S10-08](../plans/STAGE_10.md#s10-08-сделать-гостевой-probe-дисплея).

### S10-05. Транспорт кадров VMHost → UI — ревью пройдено (2 прохода)

- Файлы: [protocols/control/FRAME_TRANSPORT_V1.md](../../protocols/control/FRAME_TRANSPORT_V1.md) (новый, нормативный); обзорная ссылка в [docs/specs/CONTROL_PROTOCOL_V1.md](../specs/CONTROL_PROTOCOL_V1.md). Control v0/v1 не изменены. Кода нет.
- Решения:
  - Память создаёт VMHost: `shm_open` со случайным именем, сразу `shm_unlink`, один `ftruncate`. Дескриптор передаётся один раз сообщением `ANNOUNCE` с `SCM_RIGHTS`; путь и имя не передаются.
  - Слотов 2…4, рекомендация 3 — гипотеза до S10-10. Слот кратен 16 KiB, наибольший — 36 MiB. Максимум памяти — 151 011 328 байт, меньше 2^28.
  - Seqlock на `generation` описателя (`0` — слот недействителен). Writer: relaxed-запись `0`, `fence(release)`, пиксели и поля, release-запись `N`. Reader: acquire-чтение, затем каждое поле описателя ровно один раз relaxed-чтением в локальную копию. Проверки и копирование идут только по копиям, без гонки и TOCTOU. Затем копия пикселей, `fence(acquire)`, relaxed-перечитывание. `reader_claim` — подсказка, корректность от неё не зависит. Swift выполняет атомарные операции через C-shim со встроенными функциями clang `__atomic_*`.
  - Уведомления идут отдельным протоколом `ODFT` v1 (`VERSION`, `HELLO`, `ANNOUNCE`, `MODE`, `FRAME`) по тому же унаследованному `socketpair`, fd 3, в дисплейном режиме VMHost. Control v1 не расширялся: его текст запрещает неизвестные виды и профили без смены версии. На `HELLO` с чужой версией VMHost отвечает 16-байтным заголовком `VERSION` со своей версией и закрывает соединение. UI переходит в `INCOMPATIBLE` и показывает версию; закрытие без заголовка — `DISCONNECTED`.
  - Состояния reader-а: `CONNECTING`, `NO_SIGNAL`, `MODE_CHANGING`, `SHOWING`, `DISCONNECTED`, `INCOMPATIBLE`. `ANNOUNCE` переводит в `NO_SIGNAL`. `MODE_CHANGING` используется только после показанного кадра.
  - Writer сравнивает `mode_change_count` кадра с последним `MODE`, поставленным в очередь, до публикации. Кадр старого режима не публикуется. `EAGAIN` у `sendmsg(ANNOUNCE)` повторяется тем же `sendmsg` с ancillary.
- Проверки: таблица размеров и смещений пересчитана скриптом (2, 3 и 4 слота максимального размера, test pattern 64×48 с 3 слотами). Все 32-битные поля помещаются в свою ширину. `git diff --check` — чисто. `python3 tools/check_layout.py` — 45 ошибок, базовый уровень, новых нет; ссылки нового документа битых не дают.
- Ревью 2 (повторное): blocker и major нет. Два minor исправлены без повторного ревью: условие `NO_SIGNAL`/`MODE_CHANGING` через флаг `shown_once` (§7.2) и статус в сводке отчёта.
- Ревью 1 (архитектурное): blocker нет, major 2, minor 5 — все исправлены.
  - major: атомарное однократное чтение полей описателя (§5.2, §8.3);
  - major: достижимость `INCOMPATIBLE` (§8.1, §7.1, §7.2);
  - minor: таблица состояний и переходы (§7.2);
  - minor: сравнение с последним `MODE` в очереди до публикации (§5.1, §6.3);
  - minor: `EAGAIN` у `sendmsg(ANNOUNCE)` (§4.3, §6.4);
  - minor: `SIGBUS` как явное исключение v1 (§8.3);
  - minor: допущение о порядке через системный вызов (§5.4).
- **Исключение v1 до S10-24:** UI может получить `SIGBUS`, если неисправный VMHost уменьшит объект повторным `ftruncate` (в macOS нет аналога `F_SEAL_SHRINK`). S10-24 закрывает исключение тестом, что macOS отвергает повторный `ftruncate`, или обработкой. VMHost от действий UI `SIGBUS` не получает: объект unlinked и живёт, пока отображён.
- Допущение v1: порядок «запись в память → сообщение в сокете» обеспечивает системный вызов. По C11 такая пара формально не синхронизируется (§5.4); проверяется в S10-06/S10-24.
- Открытые вопросы:
  - поведение `fstat` и повторного `ftruncate` для POSIX shm на macOS — источник не найден, проверяется тестами S10-06/S10-24;
  - физический объём памяти слотов 36 MiB при малом режиме не измерен;
  - каналы для одновременной работы control и дисплея — после этапа 10.

### S10-06. Публикация кадров из VMHost — ревью пройдено (2 прохода)

- Файлы: `apps/vmhost/Sources/FrameTransport.swift` (новый: writer транспорта v1, test-only `DisplaySmoke`); `apps/vmhost/Sources/FrameTransportAtomics.h` (новый: C-шим atomics §5.3); `apps/vmhost/Sources/VMHostABI.h` (include `display_abi_v1.h` и шима, обёртки `UINT32_C`-констант и `shm_open`, потому что Swift не импортирует вариадический `shm_open`); `apps/vmhost/Sources/main.swift` (ветка `--display-smoke`); `tests/system/display_transport_smoke.py` (новый); `apps/vmhost/README.md` (сборка и запуск); `protocols/control/FRAME_TRANSPORT_V1.md` §6.5 (один абзац о статусе завершения процесса).
- Реализовано: shm по §2.2 (случайное имя, `shm_unlink`, один `ftruncate`, `FD_CLOEXEC`), раскладка и заголовок по §3 (3 слота, 64×48 → `total_size` 65 536), публикация по seqlock §5.1, выбор слота §6.2 (не `front`, не слот из `reader_claim`), `ANNOUNCE` с `SCM_RIGHTS` одним `sendmsg` (EAGAIN/EINTR повторяют тот же `sendmsg`, результат 0 — ошибка), очередь `MODE`/`FRAME` §6.4, `VERSION` на `HELLO` с чужой версией, проверка `MODE`/кадра на `max_*` и формат до постановки в очередь (§6.3), порядок проверок §3.5 с UInt64. Кадр копируется один раз (`od_display_session_read_frame` прямо в слот). Режим `--display-smoke pattern` — **test-only**, включается только явным флагом; параметры `--display-poll-hz` (по умолчанию 60) и `--display-hold-until-claim 1` (держит публикацию, пока reader не запишет `reader_claim`).
- **Отклонение от плана, шаг 3:** узор берётся из профиля `od-host` `OD_DISPLAY_PROFILE_TEST_PATTERN` (он сам рисует `bars` seed 0 при `create`), а не из Swift-копии `display_pattern.py`. Swift-копии алгоритма нет.
- Статус завершения процесса (не часть wire format): EOF и ответ `VERSION` — 0; ошибка протокола UI (чужой magic, неверный `HELLO`, байты после `HELLO`) отказ хоста и любая ошибка сокета, кроме обычного EOF — ненулевой.
- Проверки (2026-11-06, `feat/s9-stage`): `cargo build -p od-host --offline` — OK; команда `xcrun swiftc` из README (с `target/debug/libod_host.a`) — OK без предупреждений; сборка `vmhost_generated_fault_helper` с новым `VMHostABI.h` — OK; `python3 tests/system/display_transport_smoke.py` — код 0, `differing_pixels=0` (tolerance 0), 3 прогона подряд после правок по ревью (до них ещё 6); `python3 -m py_compile` — OK; `git diff --check` — чисто; `python3 tools/check_layout.py` — 45 ERROR, как в базе.
- Регрессия обычного пути VMHost после правки `main.swift` (2026-11-06; `target/od-vmhost-smoke`, launcher и generated-fault helper собраны командами README с release-библиотекой `target/release/libod_host.a`): `vmhost_control_v1_frames_smoke.py`, `vmhost_control_v1_code_mismatch_smoke.py`, `vmhost_control_v1_isolation_smoke.py`, `vmhost_control_v1_run_id_exhaustion_smoke.py`, `vmhost_control_v1_run_stop_id_smoke.py`, `vmhost_control_v1_same_code_smoke.py`, `vmhost_control_v1_stop_eof_smoke.py`, `vmhost_isolation_smoke.py`, `vmhost_result_state_smoke.py`, `vmhost_launcher_signal_smoke.py`, `vmhost_generated_fault_smoke.py` — код 0 (первые восемь и result_state на debug-библиотеке тоже 0; generated-fault на debug 3 прогона из 4 прошли). `vmhost_control_race_smoke.py` — **код 1** («unsupported version: VMHost sent a response after rejecting the frame»); тот же код 1 и то же сообщение даёт VMHost, собранный из исходников `HEAD` без моих правок (2 прогона у каждого), поэтому это не регрессия S10-06, а существующий отказ, причина не исследована и не чинилась. На debug-библиотеке `vmhost_launcher_signal_smoke.py` падал («helper did not start»), на release проходит. Скрипт `tests/system/vmhost_app_bundle_smoke.sh` не запускался (требует отдельной сборки bundle, к S10-06 отношения не имеет).
- Smoke покрывает: `fstat` до `mmap`; поколение слотов 0 до открытия гейта и ненулевое после (переход 0 → N детерминирован, без таймера); после открытия гейта кадр лежит в слоте 1 (слот 0 занят `reader_claim`, проверка `slot == 1`); перепроверка поколения при чтении; ответ `VERSION` на `HELLO` v2; ненулевой код и текст «frame transport protocol» в stderr при чужом magic, неверном `HELLO` и байте после `HELLO`; код 0 по EOF.
- Дизассемблирование шима проверено: (а) `clang -O2 -arch arm64 -S` на обёртках шима даёт `ldapr`, `stlr`, `str`, `ldr`, `dmb ish`, `dmb ishld` по таблице §5; (б) в собранном `target/od-vmhost-smoke` (`otool -arch arm64 -tV`) функция `publishFrame` содержит `dmb ish` (шаг 3 §5.1), `stlr` (release-публикация `generation`) и relaxed `ldr` `reader_claim` по смещению 0x40.
- Не проверено / ограничения:
  - Профиль 1 не меняется после `create`: generation навсегда 1, смены `MODE` и второго кадра нет, поэтому эти переходы writer-а (в том числе `C > Q`, отбрасывание при `C < Q`, замена в очереди) smoke не выполняет.
  - Поведение `fstat` для POSIX shm и повторного `ftruncate` на macOS по источникам не подтверждено; smoke лишь проверил, что `st_size` равен `total_size` на этой машине. Допущение порядка через syscall (§5.4) тестом не подтверждено, только 9 успешных прогонов без стресса.
  - Очередь с частичной отправкой и EAGAIN у `ANNOUNCE` не нагружалась (сокет не переполнялся).
  - Библиотека собрана в debug; замеров производительности нет (S10-10).

### S10-07. Окно и Metal view — принято после ревью кода и проверки evidence 2026-11-27

- Файлы: `apps/macos/Sources/FrameReader.swift`, `MetalPresenter.swift`, `DisplayWindow.swift`, `VMHostLaunch.swift`, `display_viewer_main.swift` (новые); `apps/macos/README.md` (новый); `tests/system/display_viewer_dump_smoke.py` (новый); `launcher.swift` (общий код запуска вынесен в `VMHostLaunch.swift`, поведение и тексты ошибок те же); `apps/vmhost/README.md` и `tests/cpu/stage3_harness.py` (в команду сборки лаунчера и списки исходников добавлен `VMHostLaunch.swift`). Файлы VMHost не менялись; шим `FrameTransportAtomics.h` общий, без копии. Просмотрщик не линкует `libod_host.a`.
- Проверки (2026-11-06): сборка просмотрщика по README — OK; `display_viewer_dump_smoke.py` 3 раза — код 0, `differing_pixels=0` (tolerance 0, 1:1); `display_transport_smoke.py` — код 0; `vmhost_control_v1_frames_smoke`, `vmhost_launcher_signal_smoke`, `vmhost_result_state_smoke`, `vmhost_control_v1_same_code_smoke`, `vmhost_control_v1_stop_eof_smoke` — код 0 (лаунчер и VMHost на release-библиотеке); окно с `--close-after-ms 6000` — код 0; `git diff --check` чисто; `check_layout.py` — 45 ERROR (без роста).
- `vmhost_isolation_smoke.py`: код 0 в 7 из 9 запусков (в том числе 6 подряд на release-VMHost); 2 запуска дали код 1 с сообщением "surviving VMHost returned RAX=546, reason=2" (один на release, один на debug-VMHost). Скрипт лаунчер не использует, файлы VMHost не менялись, поэтому причина — временная нестабильность теста, не правка S10-07.
- `vmhost_control_race_smoke.py` падает ("unsupported version: VMHost sent a response after rejecting the frame") и с лаунчером из HEAD без правок S10-07 — отказ не вызван этой задачей, причина не исследована.
- `test_stage3_harness`: 7 падений из 152 (`152 != 151`, `326 != 325`, `152 != 149`: закреплённое число тестов), те же 7 имён на чистом снимке HEAD (`git archive HEAD` в `work/tmp/head`) и в рабочем дереве. Новых падений нет.
- Правки после ревью (2026-11-06): оконный режим возвращает ненулевой код при ошибке запуска, при `DISCONNECTED`/`INCOMPATIBLE` и при статусе VMHost ≠ 0 (`exit(code)` после `NSApp.terminate`); при терминальном состоянии reader делает munmap/close, затем останавливает VMHost (EOF до 2 с, SIGTERM, 500 мс, SIGKILL, reap), реальный статус кэшируется и показывается в окне; граница cmsg берётся по `msg_controllen`; пул до 3 запасных `MTLTexture` (повторное использование, если текстуру не читает in-flight command buffer; размер пула измерить в S10-10); смок запускает просмотрщик в своей группе процессов и проверяет, что VMHost ушёл. Проверено: VMHost убит во время работы окна — код 1, статус 137 в stderr, зомби нет; `dump` смок 3 раза код 0; `display_transport_smoke.py` код 0.
- **Историческое ограничение проверки 2026-11-06:** ручной показ окна и скриншот не проверены; `screencapture` в песочнице не создавал изображение. Проверялись только отсутствие падения и коды выхода. Актуальный результат — в записи 2026-11-27 ниже.
- Не проверено в прогоне 2026-11-06: показ окна глазами и скриншот; состояния `MODE_CHANGING`, `INCOMPATIBLE`, `DISCONNECTED` в окне и смена поколения/режима (тестовый профиль их не порождает); измерения (S10-10). Масштаб, пропорции и Retina — в разделе S10-11.
- Исправление после независимого ревью (2026-11-14): `FrameCopy` возвращает результат копирования; `MetalPresenter.upload` возвращает `false`, если Metal не создал текстуру; `ScreenReader` после стабильного `g2` не принимает поколение при `false`. Просмотрщик и окно машины передают реальный результат загрузки, поэтому не публикуют `SHOWING`/`ShownFrame` для не показанного кадра. Повторное независимое ревью: blocker/major/minor нет.
- Проверки в codex (2026-11-14): `cargo build -p od-host --offline` и `cargo build -p od-host --release --offline` — OK; `(cd apps && swift test)` — 340 tests, 0 failures. `display_viewer_dump_smoke.py` не запустился: `display-viewer: no Metal device`; `display_transport_smoke.py` дважды завершился `EOF before a full message`, stderr VMHost — `shared memory: shm_open errno 1` (EPERM). Это ограничения текущего окружения; GPU-поведение и транспортный smoke здесь не подтверждены. Ручной показ окна/скриншот остаётся критерием до приёмки.
- **Актуальная проверка 2026-11-27, HEAD `f18ab62`:** свежая debug-сборка `cargo build -p od-host --offline`, затем `swift build --package-path apps` — обе команды завершились кодом 0. Использована текущая штатная SwiftPM-сборка из README и DISPLAY.md; прежний прямой `swiftc` из исходного плана не запускался. Среда: macOS 26.7.1 (25G241), Darwin arm64, Apple M3 Max, rustc 1.99.0 (`b940084d7`, 2026-09-28), Apple Swift 6.4 (`swiftlang-6.4.0.34.1`, clang-2100.3.34.1), debug. Код этим срезом не менялся.
- `python3 tests/system/display_viewer_dump_smoke.py` на свежих binaries **вне sandbox** — код 0: `state=SHOWING`, `width=64`, `height=48`, 12 288 байт, `generation=1`, `logical=64x48`, `physical=64x48`, `scale=1.0`; `display_compare.py` дал `tolerance=0`, `max_channel_diff=0`, `differing_pixels=0`. Проверка включает отказы неизвестного профиля, сочетания probe с двумя экранами и отсутствующего VMHost. Запуск этой же проверки в sandbox перед сборкой давал `display-viewer: no Metal device`; успешный запуск вне sandbox подтверждает доступ к GPU и разделяемой памяти на этом Mac, а не внутри sandbox. Это test-only профиль `pattern`, без гостя; гостевой probe и S10-09 этим прогоном не проверялись.
- Оконный запуск свежего просмотрщика: `apps/.build/debug/open-desktop-display-viewer --vmhost apps/.build/debug/od-vmhost --close-after-ms 120000` — код 0; VMHost опубликовал `generation=1`, геометрия окна `logical=640x480`, `physical=1280x960`, `scale=2.0`. Read-only инвентаризация WindowServer сообщила собственное окно `Open Desktop display viewer (test pattern)`, `onscreen=true`, bounds 640×508 (включая оформление окна). **Первоначальная попытка захвата 2026-11-27:** CUA возвращал `Invalid app` и для полного пути SwiftPM executable, и для `open-desktop-display-viewer`; инвентаризация CUA процесс не содержала. Обход через иной механизм UI-автоматизации не использовался для захвата. Наличие процесса или окна тогда не засчитывалось как визуальное доказательство уровня 4; последующий результат со скриншотом — ниже.
- Локальные логи свежей сборки, среды, smoke и оконного запуска сохранены в ignored `work/stage10/s10-07-2026-11-27/` (`cargo-build.log`, `swift-build.log`, `environment.log`, `display-viewer-dump-smoke.log`, `window.log`).
- **Визуальное evidence и приёмка 2026-11-27:** пользователь предоставил скриншот реального окна; копия сохранена в ignored `work/stage10/s10-07-2026-11-27/display-viewer-window.png` по §5 плана. SHA-256: `72717f20cc9b702cebe6f55c20e0a587ccab1fbd13606af61034c7221efdc418`. При непосредственном осмотре изображения видны заголовок `Open Desktop display viewer (test pattern)` и все восемь непрерывных вертикальных полос: белая, жёлтая, голубая, зелёная, пурпурная, красная, синяя, чёрная. Это доказательство реального оконного показа уровня 4; оно не использовалось для побайтового сравнения цветов. Вместе со свежей сборкой, точным offscreen-сравнением выше и завершённым ревью кода это закрывает критерии S10-07. **S10-07 принята** в пределах одного test-only кадра `pattern` без гостя. Скриншот не подтверждает гостевой probe S10-09, вывод ОС, ввод, курсор, динамическую смену режима или приёмку этапа 10.

### S10-08. Гостевой probe дисплея — принят после Opus review

- Реализация в merge `37622e4` (код `995ac81`, исправление review `628c0e3`): собственный probe-образ ODFWIMG1 и manifest, загрузчик поверх firmware-board, профиль ABI `OD_DISPLAY_PROFILE_STAGE10_PROBE = 2` и runner-команда `display-probe`. Путь firmware-board использует подтверждённый dword MMIO; прежний blocker снят в `DISPLAY_DEVICE.md` §13.1.
- Проверки, зафиксированные задачей и merge: unittest генератора; unit-тесты загрузчика и firmware-display MMIO; runner сохраняет кадр, совпадающий с эталоном. Код принят после независимого Opus review; подробный список артефактов и проверок остаётся в истории `37622e4`.
- Результат ограничен test probe без ОС. Это не подтверждает графический вывод гостевой ОС и не закрывает задачи драйвера.

### S10-09. Сквозной probe до окна — реализация и smoke есть, ручная приёмка открыта

- Merge `feaa3eb` соединяет гостевой probe, устройство, VMHost, разделяемую память и просмотрщик; commit содержит результат пяти последовательных успешных сквозных smoke-прогонов. Review fix — `7083862`.
- **Не принято:** план требует ручной скриншот окна. Он не получен; offscreen dump совпадает с эталоном, но не заменяет ручной показ. Открыта [ISSUE-663](../KNOWN_ISSUES.md#issue-663-s10-09-ручной-скриншот-окна-probe-не-получен); после проверки в разблокированной macOS-сессии приложить скриншот и обновить статус.

### S10-11. Размер окна, масштаб, Retina — ревью пройдено (2 прохода)

- Файлы: `apps/macos/Sources/Viewport.swift` (новый, чистая геометрия), `MetalPresenter.swift`, `DisplayWindow.swift`, `display_viewer_main.swift`; `apps/macos/Tests/ViewportTests.swift` (новый unit-тест), `tests/system/display_viewer_scaled_smoke.py` (новый), `apps/macos/README.md`, `docs/testing/DISPLAY.md` (допуски). Протокол transport, VMHost и ввод не менялись.
- Что сделано: кадр рисуется в viewport внутри drawable (`fit`: наибольший прямоугольник с пропорциями кадра, по центру, целые пиксели, округление половины вверх; поля — чистый фон; `--pixel-exact`: 1 пиксель гостя = 1 физический пиксель, по центру; если drawable меньше кадра, viewport ограничивается drawable, координаты текстуры сужаются и видна средняя часть кадра, в Metal viewport за пределы render pass не уходит; дамп печатает полный `viewport` и `visible`). Drawable окна всегда равен bounds × `backingScaleFactor` (раньше при показе кадра он равнялся размеру кадра, а масштабировал композитор). Resize и смена scale factor (`layout()`, `viewDidChangeBackingProperties`) только пересчитывают drawable и viewport и перерисовывают; текстура не пересоздаётся, последний кадр сохраняется; «нет сигнала» и «смена режима» остались цветом и текстом. Offscreen: `--dump-size WxH` (логический размер, точки) и `--backing-scale S`; без них дамп 1:1 размера кадра, как раньше.
- Закладка для S10-16: `ViewportLayout.guestPixel` (пиксель drawable → пиксель гостя, nil вне кадра), чистая функция с unit-тестом (погрешность относительно непрерывного обратного отображения не больше одного гостевого пикселя; для целого масштаба центр блока возвращается в тот же пиксель). Ввод мыши и перевод координат AppKit (точки, начало снизу слева) → пиксели drawable делает S10-16.
- Проверки (2026-11-06, debug VMHost `target/od-vmhost-smoke`): сборка просмотрщика по README — OK; `display_viewer_dump_smoke.py` 3 раза — код 0, `differing_pixels=0`, tolerance 0; `display_viewer_scaled_smoke.py` — код 0 (16 сценариев в таблице `CASES` плюс блок проверки ошибок аргументов с кодом выхода 2); `target/viewport-tests` — `viewport tests ok`; `display_transport_smoke.py` — код 0; `git diff --check` и `python3 -m py_compile` — чисто.
- Сценарии scaled-теста (кадр 64×48; логический → физический размер; viewport x,y,w,h): 128×96 → 128×96, 0,0,128,96; 100×100 → 100×100, 0,12,100,75; 200×50 → 200×50, 66,0,67,50; 50×200 → 50×200, 0,81,50,38; 32×24 → 32×24, 0,0,32,24; Retina 64×48 @2 → 128×96, 0,0,128,96; Retina 100×100 @2 → 200×200, 0,25,200,150; pixel-exact в 100×100 → 18,26,64,48; pixel-exact Retina 64×48 @2 → 128×96, 32,24,64,48; 99×99 (нечётное поле) → 0,12,99,74; pixel-exact с обрезкой: 10×10 → -27,-19,64,48, 63×47 → -1,-1,64,48, 40×100 → -12,26,64,48, 200×30 → 68,-9,64,48, Retina 20×20 @2 (физический 40×40) → -12,-4,64,48, и нечётные поля 101×101 → 18,26,64,48 (содержимое видимой части побайтно равно эталону). Ревью 1 (major: viewport с отрицательным origin в Metal) исправлено. Проверено: поля ровно `00000000`, пропорции viewport, содержимое равно nearest-выборке эталона (pixel-exact — побайтно). Допуск и причина — `docs/testing/DISPLAY.md` §3: по значению 0, по положению ±1 тексель только на точной границе текселя; на этом Mac при 100×100 и 200×50 на границе GPU берёт нижний тексель, при 32×24 — верхний (измерено относительно строгого floor: 224, 50 и 0 отличий).
- Retina: окно 640×480 точек на этом Mac (MacBook Pro, `--close-after-ms`) сообщило `logical=640x480 physical=1280x960 scale=2.0` (число из `window geometry`, drawable = bounds × scale). Показ на реальном дисплее глазами **не проверен**, скриншота нет.
- Не проверено: окно глазами и скриншот; живой resize окна мышью и смена экрана с другим scale (код `layout()`/`viewDidChangeBackingProperties` не прогонялся в изменяющемся окне, проверены только начальная геометрия и offscreen); размеры кадра 1920×1080 и 2560×1600 (проверен только 64×48); `pixel-exact` с обрезкой в живом окне меньше кадра (в offscreen и unit-тесте проверено, в окне не прогонялось); смена режима гостя во время показа (тестовый профиль режим не меняет); измерения скорости (S10-10).

### S10-13. Протокол display-only драйвера и версия 2 устройства — спецификация ревью пройдено, код v2 написан и ожидает ревью

- Статус: спецификация приняла ревью (см. ниже). **Код версии 2 написан и ожидает ревью** (2026-11-06, не закоммичено): `VERSION = 2`, `CAPS = 0x3`, регистры 14.5, таблица режимов, очередь событий, `DRIVER_PROTOCOL`, `MODE_REQUEST` и ответ, host API (`driver_protocol`, `post_mode_request`, `mode_request_state`), reset. Драйверов нет: S10-21 и S10-22 заблокированы этапами 5 и 8. Курсор и второй экран только зарезервированы битами `CAPS`. Ниже абзацы о спецификации сохранены как были, кроме замечаний о «коде не начат».
- Файлы:
  - [protocols/guest/DISPLAY_DRIVER_V1.md](../../protocols/guest/DISPLAY_DRIVER_V1.md) — новый, нормативный: согласование, список режимов, события, ответ, опрос, совместимость;
  - [docs/specs/DISPLAY_DEVICE.md](../specs/DISPLAY_DEVICE.md) — раздел 14 «Версия 2»; статус в заголовке; строки `VERSION`/`CAPS` в разделе 4; ссылка в разделе 12; сверка сигнатуры `read_frame_into` в 10.1.
- Разделение: регистры и поведение устройства нормативны в DISPLAY_DEVICE.md §14, как регистры версии 1. Типы событий, кодирование ответа, последовательности драйвера и период опроса нормативны в протоколе.
- Решения:
  - **Список режимов** — RO-таблица в окне регистров: `MODE_COUNT` (`0x110`), `MODE_TABLE` (`0x400–0x7FC`, 64 × 16 байт), в ревизии 2 — 14 записей. Без скрытого индекса, без DMA и новых регионов. Список не ограничивает `MODE_COMMIT`: правила версии 1 сохраняются. Отвергнуты индексный регистр (состояние, гонки, snapshot) и таблица в памяти гостя (нет DMA, committed-write/JIT, конфликт с кадром).
  - **Очередь событий:**
    - ёмкость 16 записей по 28 байт (448 байт);
    - гость берёт голову в защёлку командой `EVENT_POP`, защёлку меняет только он сам, поэтому чтение не рвётся;
    - `seq` u64, монотонный, reset его не сбрасывает.
  - **Переполнение:** отказ новому (`QueueFull` host-у), старые не сбрасываются. Семантику «важно последнее» даёт объединение по типу: не больше одного `MODE_REQUEST` на экран.
  - **Запрос смены разрешения** — событие `MODE_REQUEST`. Ответ: `RESPONSE_SEQ_LO/HI` + `REQUEST_RESPONSE` (`ACCEPT` или `REJECT` с причиной). `ACCEPT` принимается, только если активный режим уже равен запрошенному. Режим меняет только `MODE_COMMIT`.
  - **Включение событий:** `DRIVER_PROTOCOL` ← 1 (новый класс «RW с проверкой»). До этого механизм инертен, host получает `NoDriver`.
  - **Опрос:** прерываний нет. Каждый шаг читает `DRIVER_PROTOCOL` (если `0`, значит был reset, и драйвер повторяет инициализацию), затем `EVENT_PENDING`. Период 100 мс номинально, не больше 200 мс; выборка до опустошения; не чаще 10 мс. Период — гипотеза до замеров S10-21/S10-22.
  - **`CAPS`** = `0x3`:
    - бит 0 `MODE_LIST`, бит 1 `EVENTS`;
    - бит 2 `CURSOR` (S10-14) и бит 3 `SECOND_SCREEN` (S10-15) зарезервированы, равны `0`;
    - смещения `0x200–0x2FC` и `0x300–0x3FC` предварительно отведены этим блокам без регистров.
  - **`VERSION` = 2. Совместимость:** строгое надмножество версии 1. Новые регистры только в бывшем резерве, остальное без изменений. Гость проверяет `VERSION ≥ N` и игнорирует неизвестные биты `CAPS`. Probe S10-08 по плану `VERSION` не сравнивает, поэтому работает без изменений.
- Проверки (2026-11-06):
  - `python3 -c` подтвердил: 17 именованных регистров `0x100…0x188` и 256 dword-полей `MODE_TABLE` (`0x400–0x7FC`) попарно различны и не совпадают ни с одним из 23 смещений версии 1 (включая `IRQ_*`); все смещения кратны 4 и `offset + 4 ≤ 0x1000`; именованные регистры лежат в `0x100–0x1FC`, в `0x200–0x3FC` ничего нет; конец таблицы — `0x800`; запись — 28 байт, очередь — 448 байт; 14 режимов уникальны, отсортированы, в пределах `MAX_*`, наибольший кадр 33 177 600 < `FB_SIZE` 37 748 736;
  - ссылки обоих документов проверены `ls`;
  - сверка с кодом S10-03 и `MACHINE_CONTRACT.md`, расхождения ниже.
- Расхождения документов с кодом, найденные при сверке:
  - заголовок DISPLAY_DEVICE.md говорил «устройство не реализовано» — исправлено;
  - §10.1 не упоминал `&MachineBus` и отказ `Memory` у `read_frame_into` — добавлена сверка;
  - строка «Экран» в `VIRTUAL_BOARD.md` по-прежнему говорит «ожидает ревью, устройство не реализовано» — не правилась, вне объёма задачи.

  Поведение регистров версии 1 в коде совпадает с контрактом: значения reset, порядок проверок commit, doorbell, reset с насыщением, классы backend-ошибок.
- **Отклонение от плана S10-13.** План требует «регистры курсора (S10-14) и второго экрана (S10-15) как расширение с feature bit в `CAPS`». Сделано меньше: биты `CAPS` 2 и 3 и диапазоны `0x200–0x2FC`/`0x300–0x3FC` только зарезервированы, регистров и unit-тестов совместимости для этих блоков нет. Причина: блоки определяют и реализуют сами S10-14 и S10-15 этапа 10. Определить регистры заранее значило бы зафиксировать раскладку без потребителя и без реализации. Правило добавления блока без смены `VERSION` записано в DISPLAY_DEVICE.md §14.2 п. 2 и §14.3.
- **Критерий «Проверить» S10-13** (unit-тесты совместимости версий) этой частью не закрывается. Он закрывается только вместе с кодом версии 2 в `od-machine` (тесты §14.14). Код и тесты написаны (2026-11-06), критерий закрывается после ревью кода. Вторая часть критерия — документ протокола описывает очередь, ёмкость и переполнение — выполнена.
- Ревью 1 (архитектурное): blocker нет, major 1, minor 8 — все исправлены, повторного ревью не было:
  - **major:** опрос читает `DRIVER_PROTOCOL` в каждом шаге и по `0` повторяет инициализацию с установкой режима; раньше reset оставлял драйвер ждать событий без режима;
  - **minor:**
    - число регистров и описание проверки;
    - сводка отчёта (`not_started` = 24, S10-11);
    - `STALE_REQUEST` для отменённого запроса;
    - блокировка для трёх записей ответа;
    - правило блоков `0x200–0x3FC` и бита `CAPS`;
    - вторая копия кодирования ответа убрана из §14.8;
    - отклонение от плана и критерий «Проверить»;
    - пометка версии 1 в колонке reset §4.
- Код версии 2 (ожидает ревью):
  - файлы: `crates/od-machine/src/display_device.rs` (регистры версии 2, очередь, защёлка, ответ, host API, unit-тесты), `crates/od-machine/src/lib.rs` (экспорт `DisplayRequestError`, `ModeRequestState`, `ModeRequestOutcome`, `DisplayRejectReason`, `DISPLAY_EVENT_CAPACITY`), `crates/od-machine/tests/display_device.rs` (2 новых интеграционных теста), раздел «Display device, revision 2 (S10-13)» в `docs/specs/MACHINE_CONTRACT.md`. `od-host`, `apps/` и C ABI не менялись;
  - тесты §14.14: пп. 1–7, 9 и 10 реализованы полностью; п. 8 — с отклонением: `QueueFull` и `SequenceExhausted` проверяются прямой подготовкой состояния внутри unit-теста (очередь из 16 записей типа 2, которые не объединяются, и запись в `next_event_seq` через `lock(&handle.state)`), а не через внутренний тестовый хук, как требует п. 8; публичного хука в API нет. Порядок проверок п. 8 проверен парами: `NoDriver` раньше `InvalidMode`; `InvalidMode` раньше `SequenceExhausted` (полная очередь и `next_event_seq = u64::MAX`, неверный режим); `SequenceExhausted` раньше `QueueFull` (полная очередь и `next_event_seq = u64::MAX`, верный режим). Тест упал бы при перестановке проверок: в каждой паре ожидается ошибка той проверки, которая по спецификации стоит раньше, а при обратном порядке вернулась бы вторая. Мутационный прогон не выполнялся;
  - гостевой CPU-код версии 2 не проверен: блокер 13.1 (нет dword MMIO в CPU-пути) не снят, события проверены через `MachineBus`.
- Не сделано / открыто:
  - ревью кода версии 2;
  - обновление строки «Экран» в `VIRTUAL_BOARD.md` (по спецификации после ревью §14);
  - путь запроса UI → VMHost → C ABI `od-host` (§14.15.1);
  - замер периода опроса;
  - сверка списка режимов с требованиями ОС;
  - повторное ревью после правок.

### S10-14. Курсор — спецификация и код устройства: ревью пройдено; путь до наложения написан и ожидает ревью

- Статус: спецификация написана 2026-11-06, ревью пройдено; код устройства (`od-machine`) прошёл ревью. **Путь курсора от устройства до наложения написан 2026-11-06 и ожидает ревью:** display host ABI (`od-host`), писатель VMHost, читатель и наложение в просмотрщике, frame transport v2. Чекбокс плана не отмечен: живой курсор на экране не проверен.
- Код устройства (этот срез): регистры блока `0x200–0x234` и `CAPS = 0x7` (`VERSION = 2`), буферы `staging`/`active` по 16 KiB внутри устройства, `cursor_seq`/`shape_seq`, коды `0x0C–0x0F`, reset по §15.9, host API `DisplayHandle::cursor_state()` и `read_cursor_image_into()`. Файлы: `crates/od-machine/src/display_device.rs`, `crates/od-machine/src/lib.rs` (экспорт типов курсора), `crates/od-machine/tests/display_device.rs`, раздел «Display device, cursor (S10-14)» в `docs/specs/MACHINE_CONTRACT.md`. Тесты §15.13 п. 1–9 реализованы; п. 10–11 (транспорт, UI, эталон) не начаты. Замер §15.13 п. 9: загрузка 64×64 (4 102 записи через `MachineBus`) — 56–160 мкс в release и около 0,9 мс в debug (один прогон с eprintln, `cargo test -p od-machine --release --offline -- --nocapture`).1). Строка «Экран» в `VIRTUAL_BOARD.md` не обновлена.
- **Путь до наложения (этот срез):**
  - *Display host ABI* (`crates/od-host/src/display.rs`, `include/open_desktop/display_abi_v1.h`, [DISPLAY_HOST_ABI_V1.md](../specs/DISPLAY_HOST_ABI_V1.md) §9): `od_display_session_cursor_state` и `od_display_session_read_cursor_image`, структура `od_display_cursor_state` (64 байта, `abi_version = 0x0002_0000`), статусы `NO_CURSOR_SHAPE = 12` и `CURSOR_BUFFER_LENGTH = 13`, `catch_unwind`, реестр handle и `BUSY` тем же кодом, что у кадра, const-проверки размера и 14 смещений. Символы и значения v1 не менялись.
  - *Писатель VMHost* (`apps/vmhost/Sources/FrameTransport.swift`): память v2 (`version = 2`, `slots_offset = 65536`, `cursor_offset = 384`, область курсора: 3 описателя, 3 слота образа по 16 KiB, `cursor_seq` как слово публикации, `cursor_claim` по смещению 68), сообщение `CURSOR` (`kind = 5`), очередь с одним ожидающим `CURSOR` (граница 168 байт), выбор слота без `cursor_front` и без `cursor_claim − 1` при любом недоверенном `cursor_claim`, копия образа через ABI прямо в слот только если в слоте другая форма. Опрос курсора идёт с той же частотой, что опрос режима; перемещение не пишет слот кадра, не шлёт `FRAME` и не меняет `generation`.
  - *Читатель и наложение* (`apps/macos/Sources/FrameReader.swift`, `Viewport.swift`, `MetalPresenter.swift`, `display_viewer_main.swift`): приём `CURSOR`, чтение по §10.6 (claim, `g1`, поля по одному разу, проверки, копия образа только при новом `shape_seq`, `g2`), проверка заголовка v2 и области курсора (`INCOMPATIBLE`), геометрия `CursorOverlay.placement` (обрезка по кадру, перевод той же аффинной функцией, пересечение с видимой частью drawable и сужение uv, как у кадра), второй draw в том же render pass с отдельным pipeline (`one`/`oneMinusSourceAlpha`, `writeMask` без alpha, scissor = видимая часть), texture курсора `bgra8Unorm` создаётся при смене `shape_seq`. `DisplayWindow.swift` не менялся: перерисовку запрашивает обычное изменение, о котором сообщает `pump`.
  - *Совместимость версий:* сообщения и память теперь `version = 2`. Старые `tests/system/display_transport_smoke.py` и `input_channel_smoke.py` обновлены под v2; HELLO с версией 1 и 3 получает `VERSION` с версией 2.
- Проверки этого среза (все прогнаны 2026-11-06 в `/private/tmp/open_desktop-s9`):
  - `cargo test -p od-host --offline display` — 18 тестов OK (из них 6 новых: пустое состояние и образ 16×16 побайтно, образ 64×64 (16 KiB), перемещение не меняет кадр, неверная длина буфера без записи в буфер и структуру, reset снимает форму, аргументы/заголовок/handle/`BUSY`); `cargo test -p od-machine --offline` — 272 теста OK; `cargo check --workspace --all-targets --offline` — OK (предупреждения прежние).
  - Swift: `target/viewport-tests` (геометрия курсора: перебор кадров, целей, режимов `fit` и `pixelExact`, размеров образа 1×1…64×64, hotspot, позиций вне кадра; обязательный случай `pixelExact` 64×48 в drawable 40×30 с курсором у обрезанных краёв и вне видимой части; проверено мутацией: без сужения uv и без пересечения с видимой частью тест падает) и `target/cursor-transport-tests` (реальный писатель против реального читателя в одном процессе: раскладка v2, круговой обмен, копия образа один раз на слот в писателе и один раз в читателе, выбор слота при `cursor_claim` 0…4, `0xFFFF_FFFF`, переписанный слот в окне между `g1` и `g2`, 24 нарушения протокола по одному, 14 неверных значений заголовка v2 и области курсора → `INCOMPATIBLE`, 3 ненулевых reserved и 2 чужие версии сообщения, порядок и замена в очереди).
  - `tests/system/cursor_overlay_smoke.py` — 14 случаев (1:1 внутри, у правого нижнего края, отрицательный угол, образ вне кадра, `ENABLED = 0`; `pixelExact` с полями и в обрезанном drawable 40×30 (курсор у левого верхнего, правого нижнего края и в обрезанной части); целое 2×, retina; letterbox 100×100 с допуском полосы границы текселя). Эталон строит скрипт: составной кадр по формуле §15.5 поверх `bars_64x48_seed0.raw`, допуск 0 по B, G, R, X, поля `00 00 00 00`, плюс сверка сообщённого прямоугольника наложения с вычисленным независимо.
  - Регрессия: `display_transport_smoke.py`, `display_viewer_dump_smoke.py`, `display_viewer_scaled_smoke.py`, `input_channel_smoke.py` — код 0; `git diff --check` и `py_compile` — OK.
- **Что не сделано и ограничения:**
  - **Живой курсор на экране не проверен.** Профиль 1 ABI курсор не рисует, а test-only вызова ABI для курсора нет (DISPLAY_HOST_ABI_V1.md, правило 0, решение координатора). Поэтому сквозной путь «регистры устройства → ABI → VMHost → разделяемая память → читатель → Metal» не прогнан целиком ни в одном тесте. Проверены по отдельности: регистры → ABI (od-host); писатель ↔ читатель на синтетических состояниях (`cursor-transport-tests`); texture курсора и наложение в offscreen с синтетическим состоянием, введённым флагом `--dump-cursor-test` через настоящий путь `uploadCursor`/`commitCursor` (смоук наложения). Окно с курсором глазами не проверено.
  - Test-only профиль ABI `3` (`OD_DISPLAY_PROFILE_TEST_CURSOR`, DISPLAY_DEVICE.md §15.11) и тест FRAME_TRANSPORT_V1.md §10.9 п. 5 в этой форме (N шагов `step`, ровно один `FRAME`) не реализованы по указанию не добавлять test-only ABI. «Перемещение не меняет поколение кадра» проверено на уровне устройства и ABI (od-machine, od-host) и на уровне писателя (`cursor-transport-tests`: `lastPublishedGeneration` и состояние читателя без изменений); на уровне процесса VMHost с движущимся курсором — нет.
  - **§10.9 п. 6, состояния `NO_SIGNAL`/`MODE_CHANGING` («курсора нет»):** в смоуке не проверены. В offscreen дампе курсор вводится только при `SHOWING`; что презентер не рисует курсор без кадра (`encode` рисует его только поверх показанной texture, `clear()` убирает кадр вне `SHOWING`), следует из кода и не покрыто тестом.
  - **Точность смешивания:** случаи с `A ∈ {0, 255}` проверяются с допуском 0. Два случая с `0 < A < 255` (1:1 и обрезанный `pixelExact`) проверяются с допуском ±1 по B, G, R и 0 по X (ожидание §15.13 п. 10); полосы кадра имеют `D ∈ {0, 255}`, поэтому наблюдаемое значение целое и допуск на практике не использован. Промежуточные значения фона не проверены. Допуск ±1 в `docs/testing/DISPLAY.md` §3 не записан.
  - **Отказ выделить texture курсора** (`makeTexture` вернул nil): обновление не принимается и не считается ошибкой, форма не запоминается, копия повторяется при следующем `CURSOR` (writer не шлёт повтор сам). Покрыто `cursor-transport-tests`.
  - Масштабированный дамп с курсором (§10.9 п. 7) покрыт случаями 2×, retina и letterbox 100×100 одного 4×4 образа, не набором S10-11.
  - Курсор хоста над окном (`NSCursor`) — отдельное ограничение S10-16, не S10-14. Замер загрузки формы по §15.13 п. 9 уже записан выше.
  - Задержка курсора ограничена частотой опроса писателя (60 Гц по умолчанию), не измерена (S10-10).
  - `VIRTUAL_BOARD.md` и последовательность драйвера в `DISPLAY_DRIVER_V1.md` не правились.
- Файлы:
  - [docs/specs/DISPLAY_DEVICE.md](../specs/DISPLAY_DEVICE.md) — новый раздел 15 «Курсор (S10-14)»; строка статуса в заголовке, строка бита 2 в таблице 14.3, ссылка в разделе 12;
  - [protocols/control/FRAME_TRANSPORT_V1.md](../../protocols/control/FRAME_TRANSPORT_V1.md) — новый раздел 10 «Версия 2: курсор»; абзац о версии 2 в начале, пометка в разделе 9.
- Решения:
  - **Устройство.** Блок `0x200–0x2FC` при `CAPS` бит 2, `VERSION` остаётся `2`, `CAPS = 0x7`. 13 регистров: пределы, форматы, `CURSOR_STATUS`, staged-форма (`WIDTH`/`HEIGHT`/`FORMAT`/`HOTSPOT`), загрузка образа (`IMAGE_INDEX` с автоинкрементом, `IMAGE_DATA`, `IMAGE_COMMIT`), `CURSOR_POSITION` (упакованная пара X/Y hotspot, проверка по активному кадру), `CURSOR_ENABLE`. Новые коды `0x0C–0x0F`, все ошибки исправимы гостем.
  - **Размер и формат образа:** до 64 × 64 (по умолчанию в Linux DRM; 16 384 байт — одна гранула транспорта), `BGRA8888_PREMUL` (код 2, предумноженная альфа, как у плоскости курсора DRM; одно смешивание Metal, точное при `A ∈ {0, 255}`). Монохромные и XOR-курсоры не поддержаны.
  - **Память образа:** только регистровое окно. Буферы `staging` и `active` по 16 KiB внутри устройства, не в карте гостя и не в Framebuffer, без committed-write callback. Commit атомарно копирует `staging → active`. Отвергнуты отдельный RAM-подобный регион (`VERSION = 3`, новый вид региона, разрыв формы), место за кадром в Framebuffer (нет места при 4096 × 2304) и DMA из RAM. Цена — `W × H` MMIO-записей на смену формы, перемещение — одна запись.
  - **Счётчики:** `cursor_seq` и `shape_seq` только для host, независимы от `generation` и `mode_change_count`. Курсор не меняет поколение кадра и не публикует кадр.
  - **Передача на host:** frame transport **v2**. Отдельная область курсора в разделяемой памяти: 3 описателя в странице заголовка, 3 слота образа по 16 KiB, свой seqlock со словом публикации `cursor_seq`. Сообщение `CURSOR` (`kind = 5`, 16 байт payload, без пикселей). Поле в описателе кадра отвергнуто: курсор потребовал бы нового `generation` или переписи под тем же `generation`, которую seqlock не замечает. Образ в сокете отвергнут: принцип «пиксели не по сокету» и рост границы очереди. Слоты кадров начинаются с `65536`.
  - **Наложение:** второй draw в том же render pass. Прямоугольник `pos − hot` обрезается по кадру и переводится в пиксели drawable той же функцией, что кадр (`ViewportLayout`). Scissor = видимый viewport. Смешивание `one`/`oneMinusSourceAlpha` без записи alpha (байт X кадра не меняется). Ошибка не больше одного гостевого пикселя; в 1:1 наложение точное.
  - **Совместимость:** драйверы без курсора бит 2 игнорируют, probe S10-08 не затронут. UI и VMHost разных версий транспорта получают `INCOMPATIBLE`.
- Проверки спецификации (2026-11-06): `python3 -c` подтвердил, что 13 регистров курсора попарно различны, кратны 4, лежат в `0x200–0x2FC` и не совпадают с 23 смещениями версии 1 и 273 смещениями версии 2. Ни одно смещение версий 1 и 2 не лежит в блоке, `0x300–0x3FC` не тронут. Раскладка транспорта v2: описатели курсора кончаются на 640, слоты образа на `0x4000/0x8000/0xC000`, `total_size` для 2–4 слотов, `MIN_TOTAL = 98 304`, `MAX_TOTAL = 151 060 480`, все кратны 16384, граница очереди 168 байт.
- Проверки для реализации записаны в DISPLAY_DEVICE.md §15.13 и FRAME_TRANSPORT_V1.md §10.9. Среди них оба критерия плана: offscreen дамп с курсором в известной позиции против эталона скрипта (генератор — отдельный шаг в `tools/build/`, допуск 0 при `A ∈ {0, 255}`) и тест «перемещение курсора не меняет поколение кадра» на уровнях устройства и транспорта.
- Не сделано / открыто:
  - ревью кода пути курсора (ABI, VMHost, UI);
  - test-only профиль ABI `3` (§15.11) не реализован намеренно; функции курсора display host ABI реализованы (см. выше);
  - последовательность драйвера в DISPLAY_DRIVER_V1.md;
  - сверка размера и формата с требованиями ОС S10-21/S10-22;
  - курсор хоста над окном (S10-16).

### S10-15. Несколько экранов — реализация и review, критерий задачи закрыт частично

- Устройство (`od-machine`, 88dd4b6, f034ddc): два региона `Framebuffer` (`0xF800_0000` и `0xF400_0000`), блок `0x300–0x3FC` зеркалом экрана 0 (17 регистров), `MODE_COMMIT` 1 и 2 (`DISABLED`), doorbell экрана 1, `S1_STATUS`, reset (поколение и эпоха сохраняются). 7 тестов экрана 1; 279 тестов `od-machine` проходят.
- ABI (`od-host`, 2481f55): `od_display_session_screen_count`, `od_display_session_screen_mode` (структура 48 байт), `od_display_session_read_screen_frame`; статус 14 `NO_SUCH_SCREEN`; флаг `DISABLED`; тестовый профиль 4 (экран 0 — полосы 64×48, экран 1 — шахматка 80×60). 21 display-тест проходит; заголовок компилируется как C и C++.
- Транспорт v3 (VMHost и UI, `ac25262`–текущий коммит): один объект памяти на экран с `screen` в заголовке (смещение 60), `ANNOUNCE` 24 байта по порядку экранов, `MODE` с `DISABLED` и `screen`, `FRAME` и `CURSOR` с `screen`, одна очередь с правилами 11.5 (граница 256 байт). Читатель: `FrameReader` — соединение с маршрутизацией по `screen`, `ScreenReader` — состояние экрана; чтение `ANNOUNCE` ограничено его границами (11.4.1).
- Отдельный smoke-просмотрщик поддерживает `--screens 2` и может открыть два окна; это не приложение `OpenDesktop`, в котором окно второго экрана отсутствует ([ISSUE-653](../KNOWN_ISSUES.md#issue-653-s10-15-приложение-opendesktop-показывает-только-экран-0-второе-окно-есть-только-у-смоук-просмотрщика)). Опция `--dump-screen N` записывает только один выбранный экран за запуск, вопреки FRAME_TRANSPORT_V1.md §11.8 ([ISSUE-655](../KNOWN_ISSUES.md#issue-655-s10-15-dump-frame-просмотрщика-пишет-один-экран-за-запуск-frame_transport_v1md-118-описывает-два-файла-за-один)).
- Локальные автоматические проверки (код 0): `display_transport_smoke.py` (v3), одноэкранный `display_viewer_dump_smoke.py`, `display_viewer_scaled_smoke.py`, `cursor_overlay_smoke.py`, `input_channel_smoke.py`; `CursorTransportTests` (v3), `ViewportTests`, `InputTests`. Unit-тесты profile 4 сверяют оба кадра с эталонами. Отдельно выполнен только ручной двухзапускной прогон profile 4: один запуск для экрана 0 и один для экрана 1; оба файла совпали побайтно. Это не автоматический end-to-end smoke двух дампов и не проверка двух экранов из гостевого probe ([ISSUE-654](../KNOWN_ISSUES.md#issue-654-s10-15-нет-смоука-двух-дампов-в-testssystem-п-7-и-8-проверок-frame_transport_v1md-1110-не-автоматизированы)).
- Независимое ревью кода S10-15 (субагент, только чтение): blocker и major не найдено; исправлены minor замечания. Merge `f4dc5aa` фиксирует принятие реализации после Opus review. Следующая запись соответствует полному diff и review notes; плановый критерий задачи при этом закрыт не полностью.
- Проверки: test-only ABI profile 4 проверяет два дисплея (экран 0 — полосы, экран 1 — шахматка 80×60); unit/display tests, transport/viewer/input/cursor smoke завершились кодом 0. Ручной двухзапускной прогон сравнил два дампа с эталонами; автоматического smoke двух дампов, двух окон в приложении и выдачи двух файлов за один запуск нет (ISSUE-653/654/655).
- Не сделано по критерию S10-15: гостевой probe не рисует разные узоры на двух экранах; последовательность драйвера экрана 1 в `DISPLAY_DRIVER_V1.md` не проверена; повторный независимый review после последних minor fixes и ручной показ двух окон со скриншотом отсутствуют. Поэтому checkbox задачи остаётся пустым, несмотря на review реализации. Ранее упоминавшийся dword-MMIO blocker снят в S10-08; он не объясняет оставшиеся пробелы.
### S10-16. Ввод мыши и клавиатуры из окна — ревью пройдено (спецификация и код host-части), доставка в гостя blocked

- Спецификация (история): нормативный [protocols/control/INPUT_TRANSPORT_V1.md](../../protocols/control/INPUT_TRANSPORT_V1.md): спецификация `8caf0b3`, самопроверка координатора. Независимое ревью `@8caf0b3` пройдено: major 1, minor 4 — исправлены в этом коммите. Исправления:
  - решение «позиция = нарисованный тексель» с ценой при `k ≥ 2`/`k ≥ 4` и отложенной альтернативой;
  - `MOTION` позиции перед каждым `USAGE` кнопки;
  - повторная сверка `mode_change_count` на выходе очереди VMHost;
  - уточнение углов. На момент ревью спецификации код не был начат; он написан позже (блок ниже). Control v1, frame transport v1 и `display_abi_v1.h` не менялись.
- **Код host-части написан, ожидает ревью (2026-11-06, не закоммичено).** Доставка в гостя blocked, ручной ввод в окне не проверен.
  - UI (`apps/macos/Sources/`): `InputProtocol.swift` (сообщения ODIT, декодер с проверкой заголовка до payload, `recvmsg`/`send`), `InputQueue.swift` (очередь 256 × 64 по §7.3–7.4, `popForConsumer` с повторной сверкой `mode_change_count`), `HIDUsage.swift` (таблица `kVK_*` → usage; HUT 1.7, macOS SDK 27.0; `Fn` и три медиаклавиши записаны как непередаваемые с причиной), `InputTranslation.swift` (точка AppKit → физический пиксель → пиксель гостя через `ViewportLayout`, накопление остатков), `InputChannel.swift` (рукопожатие, неблокирующая запись, STATUS, фокус), `DisplayWindow.swift` (сбор `NSEvent`, `MOTION` с позицией перед каждой кнопкой, `FOCUS` по key/resign/свёртыванию/закрытию), `VMHostLaunch.swift` (второй `socketpair` → fd 4, `--input-fd 4`; без `input:` запуск прежний), опция просмотрщика `--input-channel`.
  - VMHost (`apps/vmhost/Sources/`): `InputChannel.swift` (приём ODIT, `FD_CLOEXEC`, неблокирующий режим, ошибка закрывает только канал, STATUS не чаще 100 мс, повторная сверка режима при приёме и на выходе очереди), `FrameTransport.swift` (опции `--input-fd`, `--input-trace 1`, опрос двух дескрипторов; без `--input-fd` ничего не меняется). Потребителя (ABI `od-host`) нет; единственный потребитель — test-only `--input-trace 1`. Код и очередь `InputProtocol.swift`/`InputQueue.swift` общие для UI и VMHost; в команды сборки VMHost они добавлены (README обеих директорий, `tests/cpu/stage3_harness.py`).
  - Тесты: `apps/macos/Tests/InputTests.swift` (2 925 440 проверок: протокол, правила очереди, 10⁶ случайных шагов с фиксированным seed — инвариант `free ≥ 2h + m + 1` после каждого шага, отказов UP/MOTION/LOST в фокусе нет, счётчики совпадают с моделью; покрытие `kVK_*` по заголовку SDK — 120 констант, 116 передаются, 4 непередаваемые; координаты на 18 окнах × 3 кадра, углы и попиксельное сравнение с эталоном, точка AppKit при Retina и нецелом `drawableSize`; `FOCUS LOST` отпускает всё через настоящий `socketpair`) и `tests/system/input_channel_smoke.py` (VMHost с fd 3 и fd 4: `ACCEPT` с `GUEST_DELIVERY = 0`, STATUS, полная очередь без потребителя, 24 случая ошибки протокола, trace-потребитель, EOF).
  - Проверено: сборка VMHost и просмотрщика по README, unit-тесты ввода и `ViewportTests`, `input_channel_smoke.py` (код 0), регрессия `display_transport_smoke.py`, `display_viewer_dump_smoke.py`, `display_viewer_scaled_smoke.py`, `vmhost_control_v1_frames_smoke.py` (все 0); окно просмотрщика с `--input-channel` открывается, рукопожатие проходит, на выходе печатается «input is not delivered to the guest», VMHost получает EOF канала ввода.
  - **Не проверено:** доставка в гостя (blocked: устройства ввода платы нет); сбор настоящих `NSEvent` (ручной ввод в окне не делался: `keyUp` при Command, device-dependent биты модификаторов, Caps Lock, единицы `deltaX/deltaY`, знаки колеса и `AC Pan`); корректность таблицы `kVK_*` → usage построчно по PDF HUT 1.7 (проверены примеры §6.2 и порядок букв, цифр, F-клавиш и keypad по именам SDK); `WHEEL_UNITS_PER_POINT = 7.5` выбрано без замера; повторная сверка режима на выходе очереди проверена только unit-тестом (в smoke режим не меняется); независимое ревью кода.
  - Исправления по независимому ревью кода (blocker и major нет, minor 6): в WAIT_HELLO ответ решается по первым 16 байтам (FOCUS/USAGE без HELLO — ошибка сразу, без ожидания payload); точка вне bounds окна не даёт `ABS_VALID` (в pixelExact с обрезкой тоже; тест на drag наружу); остатки колеса и прокрутки сбрасываются и при `GAINED`; пустой после сброса `MOTION` в `GAINED_PENDING` учитывается в `dropped_unfocused`, в `FOCUSED` не считается в `merged_motions` (тест в smoke); `INPUT_TRANSPORT_V1.md` строка статуса и §8.2 п. 4 дополнены.
  - Ограничения сбора клавиш (не проверены вручную): если `keyUp` не доставлен при нажатой Command, клавиша считается нажатой до `FOCUS LOST` (обходной путь — смена фокуса окна). Пока окно key и канал активен (HANDSHAKE, UNFOCUSED и READY тоже), все клавиши и key equivalents проглатываются локальным монитором. Выход: кнопка закрытия окна, меню мышью, Ctrl-C в терминале, `--close-after-ms`.
  - Для ручной проверки на ISO-клавиатуре: `kVK_ISO_Section` (0x0A) и `kVK_ANSI_Grave` (0x32) у Apple на ISO переставлены (известная особенность); соответствие usage `0x64`/`0x35` не проверено на железе.
  - Таймаут ожидания `ACCEPT` (5 с) отсчитывается от показа окна, с момента отправки `HELLO`.
  - Отклонения и допущения, нужные ревьюеру: ввод поддерживается только в тестовом режиме `--display-smoke` (в пути control v0/v1 нет цикла и дисплейной сессии); `VERSION` отправляется на любую заголовочную ошибку версии, а не только на `HELLO` (§9.2); `MOTION`, у которого после сброса устаревшей позиции не осталось дельт, отбрасывается уже при приёме (§8.2 п. 4 прямо требует этого только на выходе); таймаут ожидания `ACCEPT` в UI — 5 с; сокет UI опрашивается таймером 10 мс на главной очереди; Cmd-Q и Cmd-W проглатываются, пока канал активен и окно key (открытое решение 3 протокола).
- **Доставка в гостя blocked.** Устройства ввода платы (строка «Ввод» в [VIRTUAL_BOARD.md](../specs/VIRTUAL_BOARD.md): xHCI + USB HID) нет. События доходят только до ограниченной очереди VMHost, в `ACCEPT` флаг `GUEST_DELIVERY = 0`. Ввод в гостя не работает, и в этом отчёте он так не описывается.
- Решения:
  - **канал** — отдельный унаследованный `socketpair` (дескриптор 4, `--input-fd 4`), magic `ODIT`. Сокет frame transport не используется: FRAME_TRANSPORT_V1 §2 п. 2 и §4.2 запрещают на нём другие данные и байты от UI после `HELLO`. Канал ввода закрывается при ошибке отдельно, кадры при этом продолжаются;
  - **сообщения** (заголовок 16 байт, фиксированные длины): `VERSION` 16, `HELLO` 16, `ACCEPT` 24, `FOCUS` 24, `USAGE` 24, `MOTION` 64, `STATUS` 48 байт. Неизвестный `kind` — ошибка протокола;
  - **клавиатура и кнопки** — USB HID usage (страницы `0x07` и `0x09`) по HID Usage Tables 1.7 (USB-IF, 26.01.2026; на usb.org/hid это текущая редакция), не PS/2. Таблица `kVK_*` → usage — код S10-16; примеры сверены с `Events.h` SDK 27.0 и PDF HUT 1.7;
  - **мышь** — относительные `dx`/`dy`, колесо и `AC Pan` в 1/120 щелчка, плюс абсолютный пиксель гостя с `mode_change_count` и размером кадра. Абсолютная часть служит тестом границы и заделом; absolute pointer device не делается;
  - **координаты** — `ViewportLayout` S10-11 без копии формул: точка AppKit → физический пиксель по `Dw/Bw` с переворотом Y → центр пикселя → `guestPixel`. Ошибка относительно нарисованного текселя ≤ 1 гостевого пикселя. Устаревшая после смены режима позиция сбрасывается VMHost, это не ошибка;
  - **фокус** — `FOCUS LOST` отпускает все клавиши и кнопки на обеих сторонах;
  - **очереди** — UI и VMHost по 256 записей × 64 байта = 16 384 байт (всего 16 496 байт у UI, 16 544 у VMHost). Перемещения объединяются с хвостом и не теряются. Нажатие получает отказ и счётчик (`STATUS.rejected_downs`), если не остаётся запаса `2h + 5`. Отпускание и перемещение в фокусе отказа не получают по инварианту `free ≥ 2h + m + 1`. Без потребителя память не растёт.
- Проверки (2026-11-06):
  - ссылки нового документа — `ls` по каждому относительному пути, все существуют;
  - `python3 -c` пересчитал длины сообщений (сумма полей payload `MOTION` 48, `STATUS` 32), память очередей (16 384 / 16 496 / 16 544), наибольшее число нажатых usage — 126, и примеры координат 5.3;
  - модель правил очереди на Python: 300 прогонов по 20 000 событий, в том числе без потребителя; инвариант не нарушен, длина ≤ 256. Это проверка правил, а не кода;
  - usage ID сверены с текстом PDF HUT 1.7, коды `kVK_*` — с `Events.h` SDK 27.0;
  - сверка с FRAME_TRANSPORT_V1 (§2, §4.2, §6.1, §6.5, §8.3) и ARCHITECTURE.md §4 — противоречий не найдено.
- Открыто (подробно — §11 протокола):
  - absolute pointer device в плате;
  - захват указателя и командных сочетаний;
  - единицы точной прокрутки;
  - индикаторы клавиатуры;
  - метки времени;
  - ёмкость 256 — гипотеза до замеров;
  - допущения AppKit: единицы `deltaX`, `keyUp` при Command, биты модификаторов, Caps Lock;
  - будущий input ABI `od-host` — описаны только требования (§10), ABI не добавлен.
- **Критерий плана «угол ±1 на любом размере окна».** Решение (§5.3 и §11 п. 8 протокола): абсолютная позиция соответствует нарисованному текселю.
  - Цена: при `k ≥ 2` тексель 0 не нарисован. При `k ≥ 4` позиция никогда не даёт `(0,0)` и `(W−1,H−1)`; пример: 4096×2304 в окне 640×360 @1, `k = 6.4`, клик в левый верхний угол → `(3,3)`.
  - Критерий выполняется при `k < 4`; при `k ≥ 4` тест сравнивает с нарисованным текселем.
  - Альтернатива (концы viewport → `0` и `W−1`) отложена до решения по absolute pointer device в плате.

### Перенос из main

Ветка `feat/s9-stage` слита с `main` merge-коммитом (`git merge main --no-ff`, без rebase). Дисплейное устройство S10-03 адаптировано к механизмам main (page generations, tracked code snapshots, tracked guest memory).

- **Что перенесено.** Всё содержимое `main` с S4-14b по S4-18a: page generations для RAM (`PhysicalMemory::code_page_generation`), `MachineBus::tracked_code_snapshot`/`patch_tracked_code_byte`, tracked guest MOV и физический loader (S4-16a…16e), отчёты и манифесты Stage 4, правки `od-isa`, `od-jit`, `od-host`, `od-testkit`.
- **Конфликты (6) и их разрешение.**
  - `Cargo.lock` — взята сторона ветки (зависимость `od-storage` у `od-host`); `od-machine` в `od-host` у main уже была. Файл проверен через `cargo metadata --offline` и `cargo check --workspace --offline`, вручную не правился и после проверок не изменился.
  - `crates/od-host/Cargo.toml` — сохранены `od-storage` (ветка) и `od-machine` (общая).
  - `crates/od-machine/src/lib.rs` — объединён `pub use bus::{...}`: `DisplayBindingError`, `FramebufferBinding` (ветка) плюс `TrackedCodePatchError`, `TrackedCodeSnapshot`, `TrackedCodeSnapshotError` (main); экспорты `display_device` сохранены.
  - `crates/od-machine/src/physical_memory.rs` — два конфликта: выделение backing (теперь `(backing, page_generations)`; для `Framebuffer` backing есть, вектор поколений пуст) и `write_bytes` (см. ниже).
  - `docs/KNOWN_ISSUES.md` — сохранены все записи обеих сторон (ISSUE-055, 056 из main; ISSUE-058…061 ветки).
  - `docs/specs/MACHINE_CONTRACT.md` — раздел «Committed writes» взят в редакции main (page generations), дополнен абзацем про `Framebuffer`; разделы «Display device (S10-03)» и «Display device, revision 2 (S10-13)» сохранены (git слил их без конфликта).
- **Адаптация Framebuffer (контракт `DISPLAY_DEVICE.md` §7.4, пункты (а)–(д)).**
  - (а) Для `MemoryRegionKind::Framebuffer` page generations не создаются.
  - (б) `PhysicalMemory::write_bytes` для `Framebuffer` сразу копирует байты и возвращает `Ok`: ни callback, ни поиск/повышение поколений. Без этого запись в Framebuffer на коде main давала бы `AddressOverflow` (`get_mut` по пустому вектору).
  - (в) `code_page_generation` отвергает `Framebuffer` с `UnreadableRegion(Framebuffer)`; `tracked_code_snapshot` отвергает его так же, как любой не-RAM (в самом page walk — `OperandPhysical{UnreadableRegion(Framebuffer)}`, а при прямом обращении к региону — `NotRam`). Новый код для этого не потребовался, добавлены тесты.
  - (г)/(д) Путь JIT в `od-host` (`PagedCodeSession`): код попадает в кеш только через `tracked_code_snapshot`, а поколение читается через `code_page_generation` от физической страницы, полученной из того же снимка. Оба вызова отвергают `Framebuffer`, committed-write callback для него не вызывается, поэтому `reconcile_code_writes` не видит записей в Framebuffer. Framebuffer в код-кеш попасть не может; изменений в `od-host` не потребовалось.
- **Добавленные тесты.**
  - `physical_memory::tests::framebuffer_has_no_page_generations_and_ram_writes_still_bump_them` — запись в Framebuffer (в том числе через границу страницы и в последнюю страницу) работает без callback; generation API отвергает любую страницу региона; запись в RAM по-прежнему повышает поколения только затронутых страниц и вызывает callback один раз.
  - `display_device::tests::framebuffer_is_rejected_by_code_generation_and_tracked_snapshot_apis` — на `MachineBus` с дисплеем: `code_page_generation(FB)` отвергается, для RAM работает; `tracked_code_snapshot` по линейной странице, отображённой на Framebuffer, возвращает ошибку, а не снимок.
  - Уже существовавший `frame_read_returns_pixels_written_through_the_bus_without_callbacks` (в т. ч. `write_flat_bytes` в Framebuffer) теперь выполняется на коде main и проходит.
- **Проверки после слияния.** `cargo fmt --all -- --check` (кроме `tools/power-loss`) чисто; `cargo check --workspace --all-targets --offline` OK; `cargo test -p od-machine --offline` — lib 147 OK, интеграционные тесты OK (включая `tests/display_device.rs`, 7 OK); `cargo test -p od-host --offline display` — 12 OK; `git diff --check` чисто.
- **Не верифицировано.** Полный `cargo test -p od-host --offline --lib -- --test-threads=1`: 300 OK, 28 FAILED. 21 из них — `s3_20*` (20 штук) и `native_register_v1_corpus::reduce_saved_native_register_v1_case`; падают и поодиночке с `MappingAlreadyLive`, это ISSUE-061 (на HEAD до слияния падали те же классы тестов), к дисплею и к Framebuffer отношения не имеют. Остальные 7 (`s4_15a…`, `s4_16a…16e` — JIT-тесты из main) падают в общем прогоне с `PoisonError` (общий lock отравлен предыдущей паникой), но в отдельном прогоне `-- s4_15a s4_16` проходят (7 OK). Следовательно, JIT-тесты на пути tracked guest memory зелёные при изоляции от ISSUE-061; общий зелёный прогон `od-host --lib` невозможен, пока ISSUE-061 не исправлен.

### S10-24. Отказы транспорта и процесса — принято после review

- Merge `4d3b9a9` добавляет сценарии отказа в `tests/system/display_failure_smoke.py`, fault hook только для debug-сборки и `DisplayFailureTests.swift`. Реализация и review приняты; открытая проблема не отменяет проверенные сценарии.
- Остаётся платформенное ограничение [ISSUE-672](../KNOWN_ISSUES.md#issue-672-s10-24-отказ-повторного-ftruncate-posix-shm-подтверждён-только-на-одной-версии-macos): повторный `ftruncate` проверен на macOS 26.7.1, но не на минимальной macOS 14.6.1. Это не доказывает поведение на всех поддерживаемых версиях; следующий шаг указан в реестре проблем.

## 4. Открытые ограничения

- Этапы 5, 7 и 8 не начаты: GOP, Linux и Windows display-only задачи заблокированы.
- По плану PCI-привязка (S10-12) зависит от этапа 4 (S4-30); первый срез планируется с фиксированными адресами без PCI.
- Ускоренный путь (ступени 3–5) не начат и зависит от принятой ступени 2 и Windows-драйвера.
