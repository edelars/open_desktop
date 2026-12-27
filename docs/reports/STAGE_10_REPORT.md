# Этап 10. Отчёт: графика и ускорение через Metal

Статус отчёта: **промежуточный. Этап 10 НЕ принят.** Отчёт начат по состоянию ветки `feat/s9-stage` (исходная точка — `ce87a74`) и ниже обновлён по подтверждённым merges и проверкам в `stage11` на 2026-11-28. Подготовленный файл, каталог или пустой модуль сами по себе не закрывают задачу.

Связанные документы: [план этапа 10](../plans/STAGE_10.md), [этап 10 дорожной карты](../ROADMAP.md#этап-10-графика-и-ускорение-через-metal), [виртуальная плата](../specs/VIRTUAL_BOARD.md), [реестр проблем](../KNOWN_ISSUES.md), [отчёт этапа 9](STAGE_9_REPORT.md).

## 1. Сводка

Всего задач S10-00…S10-41 по плану: 34 (S10-00…S10-26, S10-30…S10-34, S10-40, S10-41).

| Статус | Количество | Задачи |
|---|---|---|
| Принято после review | 12 | S10-00, S10-01, S10-07, S10-08, S10-09, S10-10, S10-11, S10-13, S10-14, S10-15, S10-24, S10-26 |
| Ревью пройдено (контракт, без кода) | 2 | S10-02, S10-05 (2 прохода) |
| Ревью пройдено (код od-machine) | 1 | S10-03 |
| Ревью пройдено (код od-host + ABI) | 1 | S10-04 |
| Ревью пройдено (код VMHost) | 1 | S10-06 |
| v1 wire сохранён; v2 host, Rust owner/C ABI, headless ConIn path и подписанный app/window smoke с causal READY/DOWN/UP поколения 2/3/4 проверены; guest OS delivery остаётся открытой | 1 | S10-16 |
| Кодовый срез реализован и прошёл независимое review; критерий приёмки открыт | 1 | S10-12 (локальный test-only PCI profile; без standard OS enumeration, guest OS/GOP или product/distribution claims) |
| Изолированный XPC/IOSurface bootstrap harness прошёл; продуктовая интеграция и критерий S10-17 открыты | 1 | S10-17; per-user broker/endpoint/right/lifetime доказаны отдельно от app/VMHost; B-путь и A/B не проводились |
| Повторно проверен GOP на фиксированном MMIO, без привязки к PCI | 1 | S10-18 |
| Подготовлены проекты документов, архитектурное ревью пройдено, G6 открыт | 5 | S10-30…34 |
| `not_started` | 8 | S10-19…23, S10-25, S10-40, S10-41 |

Чекбоксы в плане отражают закрытие исходных критериев конкретной задачи после review. S10-10 принята в пределах измерительного среза; S10-15 принята в исходном freestanding scope (два независимых экрана, auxiliary window, явный disabled и парные точные dumps), а не как поддержка гостевой ОС или production driver. По S10-17 прошёл изолированный cross-process bootstrap/lifetime harness; целевой app→VMHost integration и оценка IOSurface B/A-B остаются открытыми. S10-26 принимает G1–G3 в проверенных границах; G4–G5 и этап 10 целиком не приняты.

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
| S10-09 | принято 2026-11-27 после проверки evidence | feaa3eb | review fix `7083862`; 5/5 сквозных smoke; ручной probe screenshot визуально проверен | Собственный test-only guest probe, не гостевая ОС; evidence и SHA-256 в разделе S10-09 |
| S10-10 | принято 2026-11-28 после review | 599977d | audit_stage10: PASS; raw values и агрегаты независимо перепроверены | 2 режима × 3 повтора × 20 matched кадров; raw JSON и границы метода — в разделе S10-10 |
| S10-11 | принято 2026-11-27 после review | (см. коммит ниже) | ревью 1: major 1, minor 5 — исправлены; ревью 2: blocker и major нет; текущие проверки подтверждены | Размер окна, масштаб, Retina; live resize, смена монитора и гостевого режима остаются непроверенными; см. раздел S10-11 |
| S10-12 | кодовый срез прошёл независимое review (2026-11-28); критерий S10-12 открыт | `00d733e` | `gpt-6.1-sol/high`: review code/contract diff PASS в границах test-only реализации и ранее записанных проверок; в этом review проверки не перезапускались | Одноэкранный single-vCPU test-only профиль; временный VID `0x4F44` не выделен PCI-SIG и не подтверждён как свободный/уникальный. Standard OS enumeration, guest OS/GOP и product/distribution path не проверены |
| S10-13 | принято 2026-11-27 после архитектурного и независимого code review | (см. коммит ниже) | спецификация: ревью 1 major 1, minor 8 — исправлены; повторное: blocker и major нет. код: ревью 1 minor 3 — исправлены; финальный независимый review PASS после 65+10+7 targeted tests | Протокол display-only драйвера и версия 2 устройства (`od-machine`); UI/VMHost/C ABI request route и гостевые драйверы вне среза; см. раздел S10-13 |
| S10-14 | принято 2026-11-27 после проверки evidence и независимого review | — | review PASS; 65 device tests + 15 Swift tests; Metal offscreen smoke 16/16 | Offscreen overlay/oracle, generation, hotspot/show-hide, suppression и tolerance проверены послойно; путь registers → ABI → VMHost → Metal не проверен; no guest/window integration claim; см. раздел S10-14 |
| S10-15 | принято 2026-11-29 после независимого `gpt-6.1-sol/high` re-review в исходном freestanding scope | f4dc5aa + последующие bounded slices | TwoScreenTransport 16/16, DisplayProbe 6/6, paired profile4/profile16 exact dumps, native AppKit probe smoke PASS; product-window lifecycle 5/5; lifecycle oracle regression 5/5 | ISSUE-653 и viewer-path ISSUE-654 решены. Guest OS/driver CAPS+error, production reset/re-init/disable flows и full driver sequence вынесены в ISSUE-764, не являются исходным DoD S10-15 |
| S10-16 | wire v1 сохранён; v2 host, Rust owner/C ABI, headless firmware ConIn and signed app/window smoke checked; task remains partial/open for guest OS delivery | host v2 commit + current Rust/C ABI/firmware/app smoke evidence | v2 host, owner contract/C ABI, raw-report and ConIn probe reviews PASS; combined ODIT/ODFT independent review PASS (2026-11-28); native app/window smoke PASS (2026-12-01, independent review pending) | Same-owner ODIT v2 DOWN/UP → firmware xHCI → UEFI ConIn and persistent ODFT generations 2/3/4 checked headless and through the signed product app/window. Synthetic A HID DOWN/UP passed after NSApp activation and key-window gates; PAUSE/RESUME/STOP/reap/teardown passed. Physical keyboard and guest OS delivery remain unverified; `GUEST_DELIVERY = 0` |
| S10-17 | bounded signed offscreen six-mode evidence PASS (2026-12-02); product criterion open | `dd10192` + bounded app/helper evidence | `gpt-6.1-sol/high` harness and raw evidence reviews PASS; 18/18 harness tests, signed six-mode 6/6 | App→bundled VMHost test-only offscreen generations, death/cleanup identities подтверждены; window PRESENTED/redraw, active GPU-reader death и A/B не проверены. См. [ADR-0033](../decisions/ADR-0033-iosurface-frame-transport.md), [ISSUE-762](../KNOWN_ISSUES.md#issue-762) и раздел S10-17 |
| S10-18 | частично | `315c80a` | Sol high, PASS | [Проверка GOP и EBS](#s10-18-video) на фиксированном MMIO, PCI не проверен |
| S10-19 | not_started | — | — | Linux на GOP (blocked до этапов 5 и 7) |
| S10-20 | not_started | — | — | Windows Setup на GOP (blocked до этапов 7 и 8) |
| S10-21 | not_started | — | — | Linux display-only (blocked до этапа 5) |
| S10-22 | in_progress | — | — | [Кросс-сборка](#s10-22-driver), [носитель](#s10-22-delivery) и [плата PCI с двумя NVMe](#s10-22-pci-boot), [чтение из UEFI](#s10-22-efi-delivery), [PCI в пакете VM](#s10-22-pci-bundle). Проверка PnP ожидает Windows |
| S10-23 | in_progress | — | — | [Два выхода минипорта](#s10-23-driver), [окно macOS и BAR2](#s10-23-host), [два кадра из EFI через VMHost](#s10-23-dual-guest). Приёмка в Windows открыта |
| S10-24 | принято после review; открыто ограничение платформы | 4d3b9a9 | review fixes включены в merge | Сценарии отказов реализованы; повторный `ftruncate` проверен только на macOS 26.7.1, см. [ISSUE-672](../KNOWN_ISSUES.md#issue-672-s10-24-отказ-повторного-ftruncate-posix-shm-подтверждён-только-на-одной-версии-macos) |
| S10-25 | not_started | — | — | Длительный прогон ступени 2 |
| S10-26 | принято 2026-11-28: G1–G3 в проверенных границах | текущий docs-only срез | gpt-6.1-sol/high; независимое review фиксации PASS, конкретных замечаний нет | Gate-by-gate evidence и ограничения — в разделе S10-26; G4–G5 не приняты, ISSUE-672 открыта |
| S10-30 | проект | `91bc59a` | Sol high, PASS после исправления | [Две сцены Direct3D 11](#s10-30-34-video) |
| S10-31 | проект | `c708c21` | Sol high, PASS | [Очередь, объекты и результаты](#s10-30-34-video) |
| S10-32 | проект | `01edaee` | Sol high, PASS | [Вход SM 4.0, IR и генерация MSL](#s10-30-34-video) |
| S10-33 | проект | `0299d2e` | Sol high, PASS после исправления | [Память, синхронизация и сброс](#s10-30-34-video) |
| S10-34 | проект | `c477e36` | Sol high, PASS | [План ступеней 3–5](#s10-30-34-video) |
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

### S10-09. Сквозной probe до окна — принято 2026-11-27

- Merge `feaa3eb` соединяет гостевой probe, устройство, VMHost, разделяемую память и просмотрщик; commit содержит результат пяти последовательных успешных сквозных smoke-прогонов. Review fix — `7083862`.
- **Ручная проверка уровня 4:** пользовательский screenshot `display-viewer-probe-window.png` (`work/stage10/s10-09-2026-11-27/display-viewer-probe-window.png`), 1362×1074, SHA-256 `8237ae12929b6cbe6d5cc3a5f30bbfaf99daf5c0f614bcddeb0078ff301ac01a`. Визуально проверены заголовок `Open Desktop display viewer (probe)` и полный цветовой probe pattern без no-signal/error overlay. Это свидетельствует о показе кадра собственным test-only гостевым probe; не подтверждает запуск гостевой ОС или завершение этапа 10. ISSUE-663 закрыта.
- Текущие проверки (2026-11-27): `cargo build -p od-host --offline`, `cargo check --workspace --all-targets --offline` и `swift build --package-path apps` прошли; SwiftPM использовал локальный module cache и `--disable-sandbox` после отказа sandbox-доступа к системному cache. `python3 tests/system/display_end_to_end_smoke.py --repeat 5 apps/.build/debug/open-desktop-display-viewer apps/.build/debug/od-vmhost` — exit 0, все 5 запусков прошли и Metal-цепочка не была blocked. Для каждого запуска VMHost подтвердил HLT после манифестных 25 983 инструкций в 4 квантах, опубликовал generation 1; дамп — 64×48, 12 288 байт, SHA-256 `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2`, byte-for-byte равен reference; comparator tolerance 0, 3072 pixels, max diff 0, differing pixels 0. Манифестный image hash: `4ebe326b92f544575cc2d3ffbe0874c91ef6e8c37ae8070dcda86f03a2cb6a4a`. Полный stdout/stderr пяти прогонов сохранён в ignored `work/stage10/s10-09-2026-11-27/display_end_to_end_repeat5.log`. Пользовательский screenshot подтверждённого probe window сохранён в `work/stage10/s10-09-2026-11-27/display-viewer-probe-window.png`; окно завершилось с кодом 0, лог сообщил `logical=640x480 physical=1280x960 scale=2.0`. Задача S10-09 принята; оставшиеся границы указаны выше.

<a id="s10-10-baseline"></a>
### S10-10. Измерение пути кадра — принято 2026-11-28

- Добавлен opt-in test-only `--profile benchmark`. Гостевой ODFW probe один раз рисует полосу в реальной framebuffer-памяти, затем обновляет только generation; VMHost исполняет тот же `LoadedFirmwareBoard`, читает память кадра через C input-owner ABI, публикует по одному поколению через один постоянный ODFT `FrameTransportWriter` и ждёт ACK от Metal перед следующим bounded run. ODFT wire не менялся; синтетический host pattern не использовался.
- Для каждого измеренного поколения сопоставлены `FRAME` publication, фактическое копирование slot → `MTLTexture` и `MTLDrawable.presentedTime`; latency считается только при совпадающих generation. Mach absolute time и `presentedTime` приведены к host nanoseconds. CPU метрики ограничены участками инструментирования: VMHost — только guest-memory → slot read/copy; UI — slot → texture copy плюс render submission. Они не включают VMHost guest execution, protocol/dispatch/commit/ACK, общий процессный CPU или GPU execution. Окно и drawable соответствовали guest mode: 1920×1080 и 2560×1600. Дисплей хоста: 5120×2880, 60 Hz.
- На каждую guest mode выполнены 3 повтора: 1 warm-up, затем 20 уникальных matched generation в каждом повторе (60 измеренных кадров на режим, 120 всего). Для 1920×1080 зафиксировано 4 `presentedTime == 0` попытки (повторы: 1, 1 и 2); после повтора они не учитывались как представленные кадры. Для 2560×1600 таких попыток 0. Во всех повторах `superseded_frames=0`; данные coalescing и все сырые значения сохранены в [JSON S10-10](data/stage10/s10-10-display-frame-2026-11-28.json) (67 838 байт, предел 100 KiB).
- Fingerprint: Mac15,11; macOS build 25G241 (26.7.1); release; 60 Hz; frame-reader poll timeout 100 ms; измерительный Python, viewer и VMHost — uid 501, nice −5. Источники инструмента зафиксированы SHA-256 в JSON. Для probe-образов детерминированный generator записал image/frame fixture hashes для каждого режима.
- Агрегаты по 60 кадрам каждого режима (ns; average / p50 / p95 / max−min). CPU-колонки показывают только описанные выше instrumented sections, а не полный CPU на кадр:

  | Режим | Guest memory → slot | Slot → Metal texture | Publish → present | VMHost copy CPU / frame | UI measured CPU / frame |
  |---|---:|---:|---:|---:|---:|
  | 1920×1080 | 2,376,036 / 2,294,188 / 2,814,230 / 1,512,959 | 649,300 / 513,292 / 1,277,404 / 1,078,875 | 38,403,323 / 39,039,146 / 50,522,672 / 37,124,332 | 2,366,551 / 2,291,333 / 2,800,809 / 1,506,292 | 683,508 / 559,042 / 1,242,173 / 1,081,042 |
  | 2560×1600 | 4,660,034 / 4,532,354 / 5,394,377 / 1,373,459 | 1,134,092 / 1,016,020 / 1,848,302 / 1,878,958 | 36,165,637 / 36,573,500 / 48,688,479 / 31,955,583 | 4,657,100 / 4,531,438 / 5,392,977 / 1,373,167 | 1,179,957 / 1,062,042 / 1,900,216 / 1,880,958 |

- Воспроизведение: `cargo build --release -p od-host --offline && swift build --package-path apps -c release`, затем от обычного пользователя `senya` (uid 501) с nice −5: `sudo -n /usr/bin/nice -n -5 /usr/bin/sudo -u senya /bin/sh -c 'id -u; ps -o ni= -p $$; exec python3 tools/bench/display_frame_bench.py --samples 20 --repeats 3 --out-dir docs/reports/data/stage10'`. Runner проверяет uid/nice самого себя, viewer и VMHost; запуск от root не использовался.
- Проверки: benchmark generator/harness unittest — 15/15; `DisplayFrameBenchmarkXCTests` — 1/1; release `cargo build -p od-host --offline` и `swift build --package-path apps -c release` прошли. 20-frame presentation pilot подтвердил 20 уникальных ACK; final runner проверил exact drawable, hashes, process uid/nice, matched records и JSON limit. Независимое review `audit_stage10` — PASS; reviewer независимо пересчитал 120 сырых значений и агрегаты. Срез принят 2026-11-28 и закоммичен как `599977d`. Эти описательные числа не являются сравнением до/после и не подтверждают ускорение; S10-17/IOSurface и dirty-rect решения по ним не приняты.

### S10-11. Размер окна, масштаб, Retina — ревью пройдено (2 прохода)

- Файлы: `apps/macos/Sources/Viewport.swift` (новый, чистая геометрия), `MetalPresenter.swift`, `DisplayWindow.swift`, `display_viewer_main.swift`; `apps/macos/Tests/ViewportTests.swift` (новый unit-тест), `tests/system/display_viewer_scaled_smoke.py` (новый), `apps/macos/README.md`, `docs/testing/DISPLAY.md` (допуски). Протокол transport, VMHost и ввод не менялись.
- Что сделано: кадр рисуется в viewport внутри drawable (`fit`: наибольший прямоугольник с пропорциями кадра, по центру, целые пиксели, округление половины вверх; поля — чистый фон; `--pixel-exact`: 1 пиксель гостя = 1 физический пиксель, по центру; если drawable меньше кадра, viewport ограничивается drawable, координаты текстуры сужаются и видна средняя часть кадра, в Metal viewport за пределы render pass не уходит; дамп печатает полный `viewport` и `visible`). Drawable окна всегда равен bounds × `backingScaleFactor` (раньше при показе кадра он равнялся размеру кадра, а масштабировал композитор). Resize и смена scale factor (`layout()`, `viewDidChangeBackingProperties`) только пересчитывают drawable и viewport и перерисовывают; текстура не пересоздаётся, последний кадр сохраняется; «нет сигнала» и «смена режима» остались цветом и текстом. Offscreen: `--dump-size WxH` (логический размер, точки) и `--backing-scale S`; без них дамп 1:1 размера кадра, как раньше.
- Закладка для S10-16: `ViewportLayout.guestPixel` (пиксель drawable → пиксель гостя, nil вне кадра), чистая функция с unit-тестом (погрешность относительно непрерывного обратного отображения не больше одного гостевого пикселя; для целого масштаба центр блока возвращается в тот же пиксель). Ввод мыши и перевод координат AppKit (точки, начало снизу слева) → пиксели drawable делает S10-16.
- Проверки (2026-11-06, debug VMHost `target/od-vmhost-smoke`): сборка просмотрщика по README — OK; `display_viewer_dump_smoke.py` 3 раза — код 0, `differing_pixels=0`, tolerance 0; `display_viewer_scaled_smoke.py` — код 0 (16 сценариев в таблице `CASES` плюс блок проверки ошибок аргументов с кодом выхода 2); `target/viewport-tests` — `viewport tests ok`; `display_transport_smoke.py` — код 0; `git diff --check` и `python3 -m py_compile` — чисто.
- Сценарии scaled-теста (кадр 64×48; логический → физический размер; viewport x,y,w,h): 128×96 → 128×96, 0,0,128,96; 100×100 → 100×100, 0,12,100,75; 200×50 → 200×50, 66,0,67,50; 50×200 → 50×200, 0,81,50,38; 32×24 → 32×24, 0,0,32,24; Retina 64×48 @2 → 128×96, 0,0,128,96; Retina 100×100 @2 → 200×200, 0,25,200,150; pixel-exact в 100×100 → 18,26,64,48; pixel-exact Retina 64×48 @2 → 128×96, 32,24,64,48; 99×99 (нечётное поле) → 0,12,99,74; pixel-exact с обрезкой: 10×10 → -27,-19,64,48, 63×47 → -1,-1,64,48, 40×100 → -12,26,64,48, 200×30 → 68,-9,64,48, Retina 20×20 @2 (физический 40×40) → -12,-4,64,48, и нечётные поля 101×101 → 18,26,64,48 (содержимое видимой части побайтно равно эталону). Ревью 1 (major: viewport с отрицательным origin в Metal) исправлено. Проверено: поля ровно `00000000`, пропорции viewport, содержимое равно nearest-выборке эталона (pixel-exact — побайтно). Допуск и причина — `docs/testing/DISPLAY.md` §3: по значению 0, по положению ±1 тексель только на точной границе текселя; на этом Mac при 100×100 и 200×50 на границе GPU берёт нижний тексель, при 32×24 — верхний (измерено относительно строгого floor: 224, 50 и 0 отличий).
- Retina: окно 640×480 точек на этом Mac (MacBook Pro, `--close-after-ms`) сообщило `logical=640x480 physical=1280x960 scale=2.0` (число из `window geometry`, drawable = bounds × scale). Показ на реальном дисплее глазами **не проверен**, скриншота нет.
- Не проверено: окно глазами и скриншот; живой resize окна мышью и смена экрана с другим scale (код `layout()`/`viewDidChangeBackingProperties` не прогонялся в изменяющемся окне, проверены только начальная геометрия и offscreen); размеры кадра 1920×1080 и 2560×1600 (проверен только 64×48); `pixel-exact` с обрезкой в живом окне меньше кадра (в offscreen и unit-тесте проверено, в окне не прогонялось); смена режима гостя во время показа (тестовый профиль режим не меняет); измерения скорости (S10-10).
- Текущая проверка реализации (2026-11-27, debug binaries `apps/.build/debug/open-desktop-display-viewer` и `apps/.build/debug/od-vmhost`): `cargo build -p od-host --offline`, `cd apps && swift build`, `swift test --filter ViewportXCTests` — успешны (Swift-команды выполнены с локальным module cache и отключённым sandbox после отказа sandbox на доступе к module cache); `ViewportXCTests` — 6 тестов, 0 ошибок. `display_viewer_dump_smoke.py` — код 0, 3072 пикселя, 0 отличий при допуске 0; `display_viewer_scaled_smoke.py` — код 0, все 16 сценариев, включая aspect ratio/чёрные поля, физический drawable Retina, odd margins и pixel-exact crop; `display_transport_smoke.py` — код 0, 3 transport slots и проверки отказа для foreign/malformed HELLO. Review подтвердил выполнение критериев плана; S10-11 принято 2026-11-27. Ручной показ окна, live resize, transfer между мониторами и смена гостевого режима остаются непроверенными, но не являются дополнительными gates плана.
- Дополнительный opt-in XCTest `apps/macos/Tests/DisplayWindowResizeXCTests.swift` создан 2026-11-28: он использует реальные `DisplayWindow`/`CAMetalLayer`/`MetalPresenter` и цикл AppKit для программного изменения размера окна между нечётными и чётными значениями; проверяет размер drawable относительно bounds × scale, сохранение кадра generation/hash и offscreen pixels `.fit`/`.pixelExact`, включая обрезку. Только `OD_S10_11_NATIVE_RESIZE=1` открывает окно; обычный `swift test` пропускает его до обращения к AppKit. Первоначальный sandboxed запуск пропустил тест из-за недоступности Metal. Unsandboxed запуск `OD_S10_11_NATIVE_RESIZE=1 SWIFTPM_MODULECACHE_OVERRIDE=/private/tmp/od-s10-26-modulecache CLANG_MODULE_CACHE_PATH=/private/tmp/od-s10-26-modulecache swift test --package-path apps --disable-sandbox --filter DisplayWindowResizeXCTests` прошёл: 1 тест, 0 ошибок. Сценарий смены режима настоящего VMHost уже проверяется `python3 tests/system/display_failure_smoke.py --only 3b` через headless `--watch-ms`; переход этого reader через живое окно AppKit, `inLiveResize` мышью и перенос окна на экран с другим scale остаются непроверенными. Сейчас доступен один Studio Display с scale 2.0. Эти уточнения не меняют checkbox или сводные счётчики S10-11.

### S10-12. PCI display test profile — частичный срез, 2026-11-28

- Владелец проекта разрешил временный VID `0x4F44` строго в локальном `#[cfg(test)]` profile. Это не официально выделенный PCI-SIG VID и не заявляется свободным или уникальным; включать его в distribution/product build нельзя. До продуктовой поставки требуется назначенный VID и миграция. Решение описано в [VIRTUAL_BOARD.md](../specs/VIRTUAL_BOARD.md).
- Реализован вертикальный срез BAR0 (регистры) + BAR1 (framebuffer): BAR masks/type bits и partial writes; Command.MSE starts disabled; при включённом decode валидируются целые apertures; BAR relocation сохраняет backing identity, содержимое, режим и generation; conflict fail-closes оба BAR; старый GPA alias удаляется. Decode lookup хранит inline entries, а не обращается через отдельный индекс. Владелец платы применяет pending mapping между exclusive квантами до следующего guest access; profile подавляет turbo и отвергает shared-parallel `thread_parts()`. Фиксированная карта остаётся для non-PCI probe.
- Проверки: `pci_ecam::tests::display_bar_function_uses_fixed_masks_partial_writes_and_shared_frontends`, `physical_memory::tests::framebuffer_bar_relocation_preserves_backing_and_removes_the_old_gpa`, `bus::tests::display_bar_transaction_moves_decode_and_fails_closed_on_full_aperture_conflict`, `firmware_board::tests::display_pci_config_commit_precedes_the_next_guest_read_and_removes_old_alias`, `firmware_board::tests::display_pci_test_profile_disables_turbo_and_refuses_parallel_parts` и `firmware_board::tests::firmware_display_mmio_commits_the_bound_device_and_publishes_a_frame`. Они покрывают immediate next access через BAR0, отказ старого GPA, guest ECAM fixture PTE, MSE, sizing/partial writes, conflicts, host frame copy после BAR1 relocation, turbo/shared gate и non-PCI regression.
- Microbenchmark сравнивал старый binary-search lookup с новым inline decode lookup: 7 чередующихся пар, по 1M lookups на выборку, два прогрева и два измерительных запуска, UID 501 / nice −5; медианы 3.494 ms и 3.050 ms (диапазоны 3.460–3.534 ms и 3.035–3.071 ms). Это относится только к lookup microbenchmark; вывод об ускорении всего VM/runtime не делается. Полный протокол и ограничения — [BENCHMARKS.md](../testing/BENCHMARKS.md#s10-12-декодирование-физических-адресов-display-bar).
- S10-12: независимое review `gpt-6.1-sol/high` PASS (2026-11-28) для committed diff `00d733e` в границах test-only реализации и ранее записанных проверок; в этом ретроспективном review проверки не перезапускались. Задача остаётся открытой: исходный критерий «ОС обнаруживает устройство стандартным перечислением» не подтверждён. Проверен только локальный одноэкранный, single-vCPU profile. Не проверены гостевая ОС, GOP или product/distribution сборка; временный VID `0x4F44` не выделен PCI-SIG и не подтверждён как свободный или уникальный. Результаты не означают общей PCI/многопроцессорной поддержки.

### S10-13. Протокол display-only драйвера и версия 2 устройства — принято после review 2026-11-27

- Историческое состояние на 2026-11-06: спецификация прошла архитектурное ревью; код версии 2 был написан и не закоммичен: `VERSION = 2`, базовый профиль `CAPS = 0x3`, регистры 14.5, таблица режимов, очередь событий, `DRIVER_PROTOCOL`, `MODE_REQUEST` и ответ, host API (`driver_protocol`, `post_mode_request`, `mode_request_state`), reset. Драйверов нет: S10-21/S10-22 заблокированы этапами 5 и 8. На тот момент курсор и второй экран только резервировались битами `CAPS`; их реализации описаны ниже в S10-14/S10-15 и имеют отдельный статус приёмки.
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
  - **`CAPS`** в базовой конфигурации S10-13 = `0x3`:
    - бит 0 `MODE_LIST`, бит 1 `EVENTS`;
    - в cursor-enabled профиле S10-14 бит 2 равен `1` (`CAPS = 0x7`); двухэкранный профиль S10-15 использует бит 3 (`CAPS = 0xF`); обе задачи сохраняют отдельные открытые критерии приёмки.
    - когда соответствующий feature выключен, его смещения `0x200–0x2FC` или `0x300–0x3FC` остаются резервом.
  - **`VERSION` = 2. Совместимость:** строгое надмножество версии 1. Новые регистры только в бывшем резерве, остальное без изменений. Гость проверяет `VERSION ≥ N` и игнорирует неизвестные биты `CAPS`. Probe S10-08 по плану `VERSION` не сравнивает, поэтому работает без изменений.
- Проверки (2026-11-06):
  - `python3 -c` подтвердил: 17 именованных регистров `0x100…0x188` и 256 dword-полей `MODE_TABLE` (`0x400–0x7FC`) попарно различны и не совпадают ни с одним из 23 смещений версии 1 (включая `IRQ_*`); все смещения кратны 4 и `offset + 4 ≤ 0x1000`; именованные регистры лежат в `0x100–0x1FC`, в `0x200–0x3FC` ничего нет; конец таблицы — `0x800`; запись — 28 байт, очередь — 448 байт; 14 режимов уникальны, отсортированы, в пределах `MAX_*`, наибольший кадр 33 177 600 < `FB_SIZE` 37 748 736;
  - ссылки обоих документов проверены `ls`;
  - сверка с кодом S10-03 и `MACHINE_CONTRACT.md`, расхождения ниже.
- Расхождения документов с кодом, найденные при сверке:
  - заголовок DISPLAY_DEVICE.md говорил «устройство не реализовано» — исправлено;
  - §10.1 не упоминал `&MachineBus` и отказ `Memory` у `read_frame_into` — добавлена сверка;
  - исторически строка «Экран» в `VIRTUAL_BOARD.md` не обновлялась в S10-13; позднее она была обновлена в рамках S10-15.

  Поведение регистров версии 1 в коде совпадает с контрактом: значения reset, порядок проверок commit, doorbell, reset с насыщением, классы backend-ошибок.
- **Историческое отклонение от плана на 2026-11-06.** Биты `CAPS` 2 и 3 и диапазоны `0x200–0x2FC`/`0x300–0x3FC` тогда только резервировались, без регистров и тестов. Их реализации находятся в отдельных задачах S10-14/S10-15; это не расширяет их статус приёмки.
- **Критерий «Проверить» S10-13:** документ протокола описывает очередь, ёмкость и переполнение; совместимость и версионное поведение подтверждены тестами §14.14 и текущими gates ниже. Независимое ревью кода пройдено 2026-11-27; задача принята.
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
- Код версии 2 (independent review PASS; S10-13 принято 2026-11-27):
  - файлы: `crates/od-machine/src/display_device.rs` (регистры версии 2, очередь, защёлка, ответ, host API, unit-тесты), `crates/od-machine/src/lib.rs` (экспорт `DisplayRequestError`, `ModeRequestState`, `ModeRequestOutcome`, `DisplayRejectReason`, `DISPLAY_EVENT_CAPACITY`), `crates/od-machine/tests/display_device.rs` (2 новых интеграционных теста), раздел «Display device, revision 2 (S10-13)» в `docs/specs/MACHINE_CONTRACT.md`. `od-host`, `apps/` и C ABI не менялись;
  - тесты §14.14: пп. 1–7, 9 и 10 реализованы полностью; п. 8 — с отклонением: `QueueFull` и `SequenceExhausted` проверяются прямой подготовкой состояния внутри unit-теста (очередь из 16 записей типа 2, которые не объединяются, и запись в `next_event_seq` через `lock(&handle.state)`), а не через внутренний тестовый хук, как требует п. 8; публичного хука в API нет. Порядок проверок п. 8 проверен парами: `NoDriver` раньше `InvalidMode`; `InvalidMode` раньше `SequenceExhausted` (полная очередь и `next_event_seq = u64::MAX`, неверный режим); `SequenceExhausted` раньше `QueueFull` (полная очередь и `next_event_seq = u64::MAX`, верный режим). Тест упал бы при перестановке проверок: в каждой паре ожидается ошибка той проверки, которая по спецификации стоит раньше, а при обратном порядке вернулась бы вторая. Мутационный прогон не выполнялся;
  - гостевой display-driver код версии 2 не проверен. Исторически на 2026-11-06 считалось, что §13.1 блокирует dword MMIO; этот блокер был снят S10-08 для firmware-board CPU-пути. Сами события и ответы S10-13 проверены через `MachineBus`, не гостевым драйвером.
- Не сделано / открыто:
  - путь запроса UI → VMHost → C ABI `od-host` (§14.15.1);
  - замер периода опроса;
  - сверка списка режимов с требованиями ОС;
- Текущие проверки и review (2026-11-27): `cargo test -p od-machine --offline --lib display_device` — 65 passed; `cargo test -p od-machine --offline --test display_device` — 10 passed; `cargo test -p od-machine --offline --lib stage10_display_probe` — 7 passed; `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline`, `python3 tools/check_layout.py` и `git diff --check` — exit 0 (существующие warnings не блокируют). Покрыты совместимость rev1/probe, reset/RO/reserved, таблица режимов, `DRIVER_PROTOCOL`, очередь/latch/coalescing, ответы `ACCEPT`/`REJECT`/invalid/stale, host refusals включая `QueueFull`/`SequenceExhausted`, reset cancellation/monotonic sequence и backend failures before mutation. Для §14.14 п. 8 очередь и `next_event_seq` подготавливаются прямым внутренним состоянием в unit-тесте, а не отдельным test hook, как предлагает текст пункта; независимый reviewer подтвердил, что это проверяет границы и не является дефектом. Задача S10-13 принята. Проверки не покрывают UI→VMHost→C ABI request route, гостевые display-драйверы или приёмку S10-14/S10-15.

### S10-14. Курсор — устройство, транспорт и offscreen overlay

- Исторический статус на 2026-11-06: спецификация и код устройства прошли ревью; путь display host ABI → VMHost → reader → Metal overlay был написан, но новые проверки этого пути тогда отсутствовали. Текущее обновление 2026-11-27 ниже фиксирует только выбранные offscreen проверки и presenter suppression; автоматический курсор не прослежен сквозь guest registers → ABI → VMHost → Metal.
- Код устройства (этот срез): регистры блока `0x200–0x234` и `CAPS = 0x7` (`VERSION = 2`), буферы `staging`/`active` по 16 KiB внутри устройства, `cursor_seq`/`shape_seq`, коды `0x0C–0x0F`, reset по §15.9, host API `DisplayHandle::cursor_state()` и `read_cursor_image_into()`. Файлы: `crates/od-machine/src/display_device.rs`, `crates/od-machine/src/lib.rs` (экспорт типов курсора), `crates/od-machine/tests/display_device.rs`, раздел «Display device, cursor (S10-14)» в `docs/specs/MACHINE_CONTRACT.md`. На 2026-11-06 тесты §15.13 п. 1–9 были реализованы, а п. 10–11 ещё не начаты; текущее выполнение п. 10–11 приведено ниже. Замер §15.13 п. 9 — исторический: загрузка 64×64 (4 102 записи через `MachineBus`) — 56–160 мкс в release и около 0,9 мс в debug (один прогон с eprintln, `cargo test -p od-machine --release --offline -- --nocapture`). Строка «Экран» в `VIRTUAL_BOARD.md` добавлена позднее при S10-13.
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
- **Что не сделано и ограничения на 2026-11-06 (исторический снимок; актуальные проверки и статус приведены ниже):**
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
- Проверки реализации (2026-11-27): `cargo build -p od-host --offline` и `SWIFTPM_MODULECACHE_OVERRIDE=/private/tmp/od-s10-14-modulecache swift build` из `apps/` (вне sandbox после SwiftPM cache permission failure) — OK. `cargo test -p od-machine --offline display_device` — 65 тестов OK, включая cursor changes без изменения кадра/generation. `swift test --filter 'ViewportXCTests|CursorTransportXCTests|CursorPresentationTests'` — 15 тестов OK (6 геометрии/viewport, 8 cursor transport, 1 Metal suppression regression). `tests/system/cursor_overlay_smoke.py` с явными debug viewer/vmhost binaries — 16/16 сценариев OK: независимый pixel oracle, hotspot/позиции, show/hide, clipping, drawable scale; все варианты сохранили reader generation `1`; partial-alpha cases прошли с ±1 B/G/R и X exact. Новая suppression regression оставляет непрозрачный cursor cached, выполняет тот же `clear()` как при `NO_SIGNAL`/`MODE_CHANGING` и проверяет полностью очищенный offscreen target.
- Плановый критерий offscreen overlay и отсутствие generation changes у presenter покрыты; поведение устройства остаётся в уже имеющихся device tests, а host transport — в восьми cursor transport tests. Эти слои проверены отдельно, без утверждения сквозного guest-to-Metal evidence.
- Границы принятой S10-14 задачи: test-only ABI profile `3` намеренно отсутствует; последовательность driver в DISPLAY_DRIVER_V1.md и cursor требования ОС S10-21/S10-22 не проверены; host cursor/input channel относится к S10-16; окно/guest path автоматического курсора и сквозной путь registers → ABI → VMHost → Metal не проверялись.

### S10-15. Несколько экранов — принято в исходном freestanding scope

- Устройство (`od-machine`, 88dd4b6, f034ddc): два региона `Framebuffer` (`0xF800_0000` и `0xF400_0000`), блок `0x300–0x3FC` зеркалом экрана 0 (17 регистров), `MODE_COMMIT` 1 и 2 (`DISABLED`), doorbell экрана 1, `S1_STATUS`, reset (поколение и эпоха сохраняются). 7 тестов экрана 1; 279 тестов `od-machine` проходят.
- ABI (`od-host`, 2481f55): `od_display_session_screen_count`, `od_display_session_screen_mode` (структура 48 байт), `od_display_session_read_screen_frame`; статус 14 `NO_SUCH_SCREEN`; флаг `DISABLED`; тестовый профиль 4 (экран 0 — полосы 64×48, экран 1 — шахматка 80×60). 21 display-тест проходит; заголовок компилируется как C и C++.
- Транспорт v3 (VMHost и UI, `ac25262`–текущий коммит): один объект памяти на экран с `screen` в заголовке (смещение 60), `ANNOUNCE` 24 байта по порядку экранов, `MODE` с `DISABLED` и `screen`, `FRAME` и `CURSOR` с `screen`, одна очередь с правилами 11.5 (граница 256 байт). Читатель: `FrameReader` — соединение с маршрутизацией по `screen`, `ScreenReader` — состояние экрана; чтение `ANNOUNCE` ограничено его границами (11.4.1).
- В историческом состоянии до host-side slices: `OpenDesktop` не открывал второе окно (ISSUE-653, решена ниже), а `--dump-screen N` писал один выбранный экран. Последнее исправлено paired CLI и smoke выше (ISSUE-655).
- В историческом состоянии отчёта 2026-11-27 автоматический набор не включал end-to-end paired dump; прежний ручной двухзапускной прогон profile 4 был разнесён по двум сессиям. На ту дату двухэкранный гостевой probe отсутствовал; оконная проверка п. 7 оставалась открытой ([ISSUE-654](../KNOWN_ISSUES.md#issue-654-s10-15-оконная-проверка-п-7-frame_transport_v1md-1110-не-автоматизирована)).
- Независимое ревью кода S10-15: blocker и major не найдены; исправлены minor замечания. После отдельного re-review 2026-11-29 S10-15 принята по исходному критерию: два независимых screen mode/generation, auxiliary window, явный disabled и независимая проверяемость разными узорами с парными exact dumps. Ранее упоминавшийся dword-MMIO blocker снят в S10-08.
- Гостевая ОС, production driver sequence/CAPS+error и reset/re-init/disable через product UI/transport не проверены и не заявляются; это follow-up [ISSUE-764](../KNOWN_ISSUES.md#issue-764), а не условие исходного S10-15.

### S10-15 host-side paired dump — 2026-11-27

- Добавлен отдельный парный offscreen режим viewer: `--dump-frame SCREEN0 --dump-screen1 SCREEN1 --screens 2`. Один запуск создаёт одну VMHost session; режим ждёт `SHOWING` на обоих экранах, а для `DISABLED`, terminal state или timeout завершает работу с обоими состояниями до записи файлов. Существующая семантика `--dump-frame` и `--dump-screen N` не изменена. CLI paired mode ограничен 1:1 дампом без scaling/cursor параметров.
- Добавлен воспроизводимый [`display_viewer_two_screen_dump_smoke.py`](../../tests/system/display_viewer_two_screen_dump_smoke.py). 2026-11-27 elevated run прошёл: screen0 `SHOWING 64x48`, 12 288 байт, SHA-256 `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2`; screen1 `SHOWING 80x60`, 19 200 байт, SHA-256 `9d7970a72f5c37a0c4035d948b307dacd0b09763717aff81658bec7b0d0eccdb`; допуск 0. Ошибочные конфигурации и destination aliases (identical, lexical `.`/`..`, symlink-parent `link/..` per POSIX resolution order, hard link, case-only на нечувствительном к регистру томе) завершились кодом 2 до запуска VMHost и без записи файлов. Legacy `display_viewer_dump_smoke.py` прошёл отдельно с `differing_pixels=0`.
- `cargo build -p od-host --offline`, локально-кешированный `swift build --package-path apps`, elevated `swift test --package-path apps --filter TwoScreenTransport` (13 passed), `cargo check --workspace --all-targets --offline` — успешно. Первый sandboxed transport-test run не имел доступа к POSIX shm (`shm_open errno 1`); elevated повтор прошёл. Первый sandboxed viewer smoke не имел Metal device; elevated paired/legacy viewer smoke прошли.
- На дату этой записи (2026-11-27) independent review S10-15 host slice прошёл: reviewer проверил resolver и regression, повторно прогнал paired smoke, увидел совпадение обоих hashes и отсутствие alias findings. ISSUE-655 решена. На ту дату S10-15 ещё была открыта из-за отсутствующих guest probe, app второго окна и автоматической оконной проверки; последующие записи закрыли ISSUE-653/ISSUE-654 и приняли исходный freestanding DoD. Отдельного system fixture для forced `DISABLED`/`NO_SIGNAL` в paired runner нет; это не отменяет уже проверенное явное disabled состояние устройства.

### S10-15 OpenDesktop multiwindow host slice — 2026-11-28

- `MachineWindowController` владеет одной `MachineFrameSession`/`FrameReader`; `MachineFrameSession` маршрутизирует screen 0/1 по ID, per-screen `acceptedCount` и reader state. Каждый кадр и replay latest slot копируется синхронно внутри reader-thread callback; raw shared-memory pointers на main queue не передаются. Если `ANNOUNCE`, `MODE` и единственный `FRAME` screen 1 приняты до создания окна, reader thread перечитывает последний slot после attach presenter и повторно проверяет seqlock.
- Screen 1 `DisplayWindow`/`MetalPresenter` создаются только после принятого `ANNOUNCE(1)`. Закрытие окна отсоединяет только presenter экрана 1; общий reader продолжает принимать и валидировать сообщения скрытого экрана, новых окон от последующих кадров не создаёт. `DISABLED` очищает presenter только экрана 1; terminal connection state очищает оба. Cursor и input остаются на screen 0. Основное окно сохраняет существующий confirm/STOP путь; только после разрешённого закрытия teardown-ится общая frame/input session.
- `swift test --package-path apps --filter 'MachineScreenCoordinatorXCTests|MachineWindow|TwoScreenTransportXCTests'` — 43 XCTest (28 coordinator/window + 15 reader/transport), 0 failures; включает replay latest slot, проверку скрытого screen 1 и защиту от отложенного state callback, очищающего более новый кадр. `swift build --package-path apps` — exit 0. `python3 tests/system/display_viewer_two_screen_dump_smoke.py apps/.build/debug/open-desktop-display-viewer apps/.build/debug/od-vmhost` — exit 0, оба exact golden hashes совпали (screen0 `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2`, screen1 `9d7970a72f5c37a0c4035d948b307dacd0b09763717aff81658bec7b0d0eccdb`). Этот paired dump подтверждает transport, не окно приложения. `python3 tools/check_layout.py` и `git diff --check` — exit 0.
- Deterministic coordinator tests используют injected window/presenter/stop/teardown sinks и проверяют announce-gated open, auxiliary close без stop/session teardown и без повторного открытия, state publication без unversioned delayed clears, primary confirmation/STOP gate, run-end и stale run callbacks. Reader tests проверяют screen-local `DISABLED` cleanup, terminal cleanup, late-presenter replay и продолжение проверки скрытого screen 1. Они не являются визуальной проверкой реальных AppKit windows; этот исторический gap закрыт позднейшим native smoke ISSUE-654, без заявления о ручной visual acceptance.
- AppKit lifecycle основан на [Apple `NSWindow.close()`](https://developer.apple.com/documentation/appkit/nswindow/close): programmatic close posts `willCloseNotification` and does not call `windowShouldClose`; пользовательское закрытие primary сохраняет delegate confirmation path. ISSUE-653 решена и связана с этой реализацией ниже. На дату host slice guest двухэкранный probe ещё отсутствовал; он добавлен позднее. Driver/OS semantics остаются отдельно в ISSUE-764.

#### Дополнительные viewer lifecycle сценарии — 2026-11-28

- В smoke добавлены два режима наряду с описанным ниже auxiliary-first сценарием: `single` запускает обычный test-pattern профиль с одним экраном; `primary-first` запускает profile 4 и закрывает primary, пока auxiliary окно открыто. Оба используют те же production `DisplayWindow`, `MetalPresenter`, `FrameReader` и VMHost, без GUI-автоматизации пользователя.
- `window_lifecycle_single.log` (`work/stage10/s10-15-2026-11-28/window_lifecycle_single.log`): до создания окна viewer получил только `ANNOUNCE(0)`, создал ровно один видимый screen-0 `NSWindow` (window 173953), не создал screen-1 window и принял generation 1 с FNV-64 `a7e57409c99a3b25`. Native primary close вызвал last-window termination decision `true`; `applicationShouldTerminate` увидел `visible=false`, reader остановлен, VMHost завершился с кодом 0.
- `window_lifecycle_primary_first.log` (`work/stage10/s10-15-2026-11-28/window_lifecycle_primary_first.log`): обе видимые NSWindow получили начальные profile-4 кадры с прежними FNV-64 `a7e57409c99a3b25` и `9c1b4fa5897f2025` (window numbers 174154/174155). Primary `willClose` был зафиксирован при всё ещё видимом/listed auxiliary; обычный primary-close observer запросил `NSApp.terminate`, после чего AppKit вызвал `applicationShouldTerminate` и `applicationWillTerminate`. Primary стал невидимым; reader остановлен, VMHost reap-нут с exit 0, closed-window count 0, display wrappers released. Auxiliary намеренно не закрывался перед завершением процесса.
- Повторение для каждого сценария: `python3 tests/system/display_viewer_two_screen_window_smoke.py <viewer> <vmhost> single|primary-first|aux-first`; логи сохраняются в ignored `work/stage10/s10-15-2026-11-28/`. После изменения все три режима завершились exit 0. Paired dump повторно прошёл с exact screen-0 SHA-256 `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2` и screen-1 `9d7970a72f5c37a0c4035d948b307dacd0b09763717aff81658bec7b0d0eccdb`; focused Swift suite — 43/43, Python timeout/nonzero harness — 2/2.
- Это дополнительные проверки оконного поведения только shared viewer path. Они не доказывают production guest-driver sequence; product `MachineWindowController` lifecycle и guest→VMHost→shared-viewer path проверены последующими записями. Исходная S10-15 позднее принята, а driver/OS follow-up остаётся в ISSUE-764.

### S10-15 shared viewer AppKit window lifecycle — 2026-11-28

- Добавлен opt-in `--window-lifecycle-smoke` в shared display viewer и `tests/system/display_viewer_two_screen_window_smoke.py`. Harness использует production `DisplayWindow`/`MetalPresenter`, создаёт реальные NSWindow только после двух `ANNOUNCE`, проверяет стабильные identifiers/window numbers и видимость, затем закрывает вспомогательное и основное окна. После screen1 `willClose` viewer посылает test-only byte по отдельному socketpair sidecar FD 7; bounded DEBUG-only VMHost `window-lifecycle` fault ждёт именно этот сигнал и только затем публикует screen0 generation 2 через тот же profile-4 `FrameTransportWriter`. ODFT/control wire и обычный profile-4 не меняются.
- Лог `window_lifecycle.log` (`work/stage10/s10-15-2026-11-28/window_lifecycle.log`) фиксирует оба native окна (window numbers 172905/172906), initial generation 1 и FNV-64 (`screen0=a7e57409c99a3b25`, `screen1=9c1b4fa5897f2025`), auxiliary `willClose`, trigger send/receive, screen0 generation 2 с FNV-64 `bcb18a7dde24a325` и `close_event_ns < trigger_send_started_ns < received_ns < published_ns < accepted_ns` (`1662070244606083 < 1662070244606541 < 1662070258536250 < 1662070258621166 < 1662070258877916`). Generation-2 fingerprint совпадает с ожидаемыми BGRX bytes `[2,0,0,0]` × 64×48 и отличается от initial кадра. Primary close прошёл через реальный `applicationShouldTerminateAfterLastWindowClosed` (вернул `true`); `applicationShouldTerminate` reply был отложен на 100 ms, пока AppKit завершал закрытие, затем smoke проверил `visible=false`. `applicationWillTerminate` остановил reader и reap-нул VMHost (exit 0). Итог: `visible_closed_windows=0`, `display_wrappers_released=true`; AppKit оставил один закрытый `NSWindow` объект в `NSApp.windows` из-за принятого `isReleasedWhenClosed=false`, он скрыт и не является активным окном.
- Повторение: `SWIFT_MODULE_CACHE_PATH=/private/tmp/od-s10-15-swift-modules CLANG_MODULE_CACHE_PATH=/private/tmp/od-s10-15-clang-modules swift build --package-path apps --scratch-path /private/tmp/od-s10-15-spm`; затем `python3 tests/system/display_viewer_two_screen_window_smoke.py /private/tmp/od-s10-15-spm/debug/open-desktop-display-viewer /private/tmp/od-s10-15-spm/debug/od-vmhost`. `python3 -m unittest discover -s tests/system -p 'test_display_viewer_two_screen_window_smoke.py' -v` — 2 timeout/nonzero-exit tests PASS. `swift test --package-path apps --scratch-path /private/tmp/od-s10-15-spm --filter 'MachineScreenCoordinatorXCTests|MachineWindow|TwoScreenTransportXCTests'` — VMHost 15 tests + macOS 28 tests, 43 total, PASS. `python3 tests/system/display_viewer_two_screen_dump_smoke.py` с теми же бинарями прошёл: screen 0 64×48 SHA-256 `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2`, screen 1 80×60 SHA-256 `9d7970a72f5c37a0c4035d948b307dacd0b09763717aff81658bec7b0d0eccdb`.
- На дату этого profile-4 smoke (2026-11-28) он не проверял `MachineWindowController`/product app lifecycle и не связывал гостевой probe с viewer окнами. Product lifecycle evidence записано в следующем разделе; profile-16 native guest-to-viewer smoke 2026-11-29 снял отдельный shared-viewer path gap. Остаются guest OS/driver sequence gates S10-15.

### Product MachineWindowController lifecycle — 2026-11-28

- Opt-in `MachineWindowProductLifecycleXCTests.testProductWindowsFollowRealVMHostLifecycle` запускает diskless profile 1 и profile 4 через настоящий `MachineController` и default `ControlClientV2` launcher; `MachineWindowCenter` создаёт product `MachineWindowController`/`NSWindow`. Observer вычисляет FNV-64 только внутри успешного copy callback и публикует результат после увеличения accepted count настоящего `FrameReader`; primary close вызывается через `NSWindow.performClose`, а узкий responder только выбирает ответ существующего production alert.
- Команда `OD_RUN_PRODUCT_WINDOW_LIFECYCLE=1 swift test --package-path apps --filter MachineWindowProductLifecycleXCTests` прошла 5/5 последовательных повторов. Каждый прогон охватывал profile 1 и 4: exact initial FNV-64 hashes (`a7e57409c99a3b25`, `9c1b4fa5897f2025`), distinct visible product NSWindows, announce-gated screen 1; auxiliary-first native close сохранял тот же живой VMHost/reader, принимал causal generation 2 (`bcb18a7dde24a325`) на screen 0 и не открывал screen 1 повторно; busy refusal и cancel сохраняли running session; обычный STOP завершал reader, но оставлял stopped window; сохранённый фактический queued ANNOUNCE callback после STOP не возрождал auxiliary; restart создавал новый run/session/window и VMHost; primary-first native close с visible auxiliary проходил через существующий confirm → STOP → windows/session teardown → VMHost exit 0.
- Teardown наблюдался четырьмя независимыми owner-side сигналами без `fcntl` после close (поэтому FD reuse не может дать ложный результат): `FrameReader` descriptor-close callback сразу после `Darwin.close`, `InputChannelUI` descriptor-close callback сразу после `Darwin.close`, окончание reader thread через `Thread.isFinished`, и controller callback после `tearDownInput`. При STOP стабильный порядок: frame fd closed → input fd closed → reader thread finished → input shutdown callback с фазой `closed("EOF from VMHost")`; при подтверждённом primary close: frame fd closed → input fd closed → input shutdown с `closed("shut down by the UI")` → reader thread finished.
- Узкий DEBUG/profile-4-only VMHost trigger использует только inherited `OD_TEST_WINDOW_LIFECYCLE_SOCKET`; unset env и release build не меняют launch contract. Он ждёт один байт после фактического auxiliary `willClose`, затем использует существующий `DisplayFaultDriver.windowLifecycle` и тот же profile-4 `FrameTransportWriter`; product reader принимает опубликованный кадр обычным путём.
- `swift test --package-path apps --filter MachineWindow` — 22 tests, 0 failures, opt-in test skipped по умолчанию. Пять native повторов — 5/5 passed. Product-window lifecycle gate был проверен 2026-11-28; ISSUE-654 закрыта после 2026-11-29 profile16 smoke. Фактическая последовательность драйвера screen 1 в гостевой системе и запуск гостевой ОС остаются непроверенными в ISSUE-764; они не входят в исходную принятую S10-15.

### S10-15 freestanding two-screen guest probe — 2026-11-28

- Добавлен opt-in `--second-screen` к существующему генератору. По умолчанию прежний одноэкранный образ остаётся побайтно тем же. Dual image содержит гостевые инструкции: они настраивают screen 0 (bars 64×48, seed 0), затем блок регистров screen 1 (checker 80×60, seed `0x204080`), рисуют непосредственно в обе framebuffer области, подают оба generation doorbell и завершаются `HLT`. Host loader только включает `FirmwareBoardConfig.second_screen`, исполняет guest и копирует кадры через `DisplayHandle`; host-side заполнения кадров нет.
- Dual fixture `display_probe_bars_64x48_seed0_two_screen.img` — 438 байт, SHA-256 `03caa98ffda16df58a04f0a348667fc2d9dbd97ba1408316a0eb09dd0e2f6699`, manifest ожидает 73 294 retired instructions. Гость прочитал status `0x1` после commit и `0x3` после screen-0 doorbell. Отчёт подтверждает mode/generation 1 у обоих экранов; байты screen 0 совпадают с `bars_64x48_seed0.raw` (12 288 байт, SHA `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2`), screen 1 — с `checker_80x60_seed0x204080.raw` (19 200 байт, SHA `9d7970a72f5c37a0c4035d948b307dacd0b09763717aff81658bec7b0d0eccdb`). Проверка сравнивает скопированные кадры с raw fixtures байт в байт.
- Проверки: `python3 -m unittest tools/build/test_build_stage10_display_probe.py` — 11 tests, PASS; `cargo test -p od-machine --offline --lib stage10_display_probe` — 8 passed; `cargo test -p od-machine --offline --lib firmware_display_mmio` — 2 passed. Команда `--test firmware_display_mmio` не существует: эти tests являются unit tests в `firmware_board.rs`; использована корректная `--lib` форма. `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline`, `python3 tools/check_layout.py` (55/8/14) и `git diff --check` — PASS. Это guest-MMIO/headless frame evidence, не подтверждение AppKit окон, драйверного пути или гостевой ОС. Оконный gap ISSUE-654 закрыт позднейшим native smoke; production driver/OS sequence остаётся в ISSUE-764.

#### Публичный bus lifecycle для второго экрана — 2026-11-28

- В `crates/od-machine/tests/display_device.rs` добавлен один интеграционный сценарий через публичный `MachineBus`: он проверяет обнаружение устройства и CAPS gating до S1 aperture, handshake `DRIVER_PROTOCOL`, параметры framebuffer из регистров, commit и frame readback, изоляцию ошибки invalid commit, disable/rejected doorbell/idempotence/re-enable, затем reset из активного и disabled состояния с повторным handshake/re-init. Поколение и память screen 1 сохраняются при reset; оба режима сбрасываются, guest request/latch очищаются, outstanding primary request отменяется только при reset. Операции S1 не меняют primary frame/mode/cursor/request/event state; IRQ aperture остаётся зарезервированной и нулевой, screen 1 использует polling.
- Проверки: `cargo test -p od-machine --offline --test display_device` — 11 passed; `cargo test -p od-machine --offline --lib screen1` — 15 passed; целевой сценарий — 1 passed. Это проверка публичного device bus contract, не запуск guest OS/device driver и не подтверждение интеграции VMHost/AppKit окон. Оконная интеграция позднее проверена и ISSUE-654 закрыта; production driver/OS scope остаётся в ISSUE-764.

### S10-16. Ввод мыши и клавиатуры из окна — v1 host transport исторически проверен; v2 host slice на независимом ревью

**Native app/window acceptance (2026-12-01):** Xcode SDK `NSRunningApplication.h` defines `0=Regular`, `1=Accessory`, `2=Prohibited`; Regular is the default for bundled apps unless overridden by Info.plist. Therefore `setActivationPolicy(.regular)=false current=0` means the app already had Regular policy; the return value alone is not a failure. A temporary early probe incorrectly treated it as fatal and exited before VMHost READY/window creation. That code was removed. The no-guard diagnostic run, followed by a baseline run after reverting every temporary Swift change, reached the native window: `NSApp.activate(ignoringOtherApps: true)` brought the app to front, and existing `isActive` and key-window waits passed. The tracked `tests/system/native_conin_app_smoke.py` on signed baseline app + release VMHost exited 0 with READY/DOWN/UP generations 2/3/4 and exact synthetic A HID key pair, then PAUSE/RESUME/STOP/reap/input/window teardown. VMHost reports `acceptedInput=3`, `keyboardUsages=0007/0004:DOWN,0007/0004:UP`, overflow 0, `focus_lost=1`, `endpoint_unbound=true`; `GUEST_DELIVERY=0`. A debug VMHost helper attempt failed before profile16 running and produced no READY/activation marker; it is excluded from activation evidence. Full commands and hashes: [native app smoke evidence](data/stage10/s10-16-native-app-smoke-2026-12-01.txt). The signed app/window synthetic-input slice is checked; physical keyboard and guest OS delivery are not claimed. S10-16 remains open for guest OS delivery and remaining acceptance.

**Предыдущая нативная попытка (2026-11-30):** opt-in product-window smoke дошёл до READY, но в том запуске `isActive=false`, окно осталось `key=false`, foreground PID был 397 и DOWN/UP не отправлялись. Последующий signed baseline smoke от 2026-12-01 прошёл; исходный лог попытки сохранён в [evidence](data/stage10/s10-16-native-activation-2026-11-30.txt).

#### Host v2 slice (2026-11-27)

- Новая нормативная спецификация [INPUT_TRANSPORT_V2.md](../../protocols/control/INPUT_TRANSPORT_V2.md) выделяет v2 отдельной версией ODIT. Текущие UI launchers выбирают v2 явно через `--input-version 2`; VMHost отклоняет чужую версию до чтения kind/payload, отвечает `VERSION` собственной версией и закрывает только input channel. UI initiator отмечает несовпадение и закрывает соединение. Вызовы без версии сохраняют v1; [INPUT_TRANSPORT_V1.md](../../protocols/control/INPUT_TRANSPORT_V1.md) и его payload semantics не менялись.
- `HostPointerMapperV2` использует текущий drawable, текущий показанный кадр и epoch; full viewport нормализует координаты даже при crop, видимую область использует только для hit-test, Y инвертирует и переводит guest pixel в HID `0…32767` с round-half-up и checked integer arithmetic. V2 `MOTION` содержит только wheel/pan и HID absolute X/Y; v1 `dx/dy` не переосмысляются.
- UI sender пишет абсолютную позицию до pointer-button `DOWN`; v2 ограничен кнопками 1–3, v1 сохраняет прежние пять button usages. VMHost принимает `DOWN` только после позиции с текущим epoch и активным display mode, проверяет epoch при приёме и dequeue, пропускает `UP` без позиции и использует `FOCUS LOST` для освобождения удержанных usages. Оба пути используют ограниченную очередь; v2 сохраняет только host-side очередь и `GUEST_DELIVERY=0`.
- Проверено: `swift test --package-path apps --filter 'InputXCTests|InputTransportV2XCTests|ViewportXCTests'` (34 XCTest: 22 input/UI, 6 VMHost v2, 6 viewport; 0 failures; input checks report 2,925,493); `python3 tests/system/input_channel_smoke.py apps/.build/debug/od-vmhost` (v1 compatibility, exit 0); `python3 tests/system/input_transport_v2_smoke.py apps/.build/debug/od-vmhost` (selected v2 sender/parser, absolute HID trace and VERSION/close on a v1 peer, exit 0); `python3 tools/check_layout.py` and `git diff --check` (exit 0). Swift/system checks requiring the existing module cache were executed outside the sandbox.
- Независимое review v2 host slice пройдено (2026-11-27). Полная S10-16 остаётся открытой: нет input C ABI/доставки в xHCI и гостя; ручной ввод `NSEvent` через настоящее окно отдельно не проверялся. Не заявлять input end-to-end или работу ввода в гостевой ОС.

#### Предшествующий docs-only input ABI contract (2026-11-28; до Rust owner реализации)

- [INPUT_HOST_ABI_V1.md](../specs/INPUT_HOST_ABI_V1.md) defines a separate exact-match host ABI: version/capability, 64-byte event and 24-byte endpoint-info layouts, exact header/reserved validation, status values, endpoint lifecycle, queue-head retention on `QUEUE_FULL`, epoch validation before every attempt, unsupported pan, button-up/FOCUS LOST/unbind cleanup, owner-thread safe points, and panic/invalid-handle behavior.
- The machine-owner target is now selected at the architecture level: a distinct opaque owner token resolves to one registry entry that exclusively owns the exact `LoadedFirmwareBoard` returned by `load_firmware_image(image, &config)`. The same entry serializes bounded run operations and supplies display mode epoch plus the optional `xhci()` handle. No display ABI or CPU-session handle is cast/reused as a machine token; standalone display/session objects remain distinct machines.
- This was the normative, pre-implementation contract snapshot. Its statements that the owner registry and batch adapter were absent are historical and superseded by the implementation result below.
- At this earlier docs-only contract slice, event semantics followed current input wire v2 absolute HID coordinates and three-button limit. Wire v1 kept its historical payload and guest-pixel/relative-motion meaning; the new ABI was neither an extension nor fallback for display/session/host ABIs. No wire or public C header was changed at that time.
- Docs-only checks for that earlier slice: `python3 tools/check_layout.py` (55 required directories, 8 crate scaffolds, 14 instruction scopes), targeted local paths/new-anchor check, and `git diff --check` pass. Its architecture review passed; it was a contract slice, not S10-16 acceptance. `GUEST_DELIVERY = 0`.

#### Internal Rust owner adapter (2026-11-28)

- `od-host::firmware_input_owner` creates one registry entry from `load_firmware_image(image, config)`. That entry owns the exact `LoadedFirmwareBoard` used by bounded run, display snapshot/frame reads, and input; typed machine/endpoint tokens are separate and fenced at machine destruction. The creating thread is the owner thread; calls from other threads and concurrent owner access return `BUSY`. Optional xHCI absence returns `DEVICE_ABSENT` without queue mutation, and absent-device unbind is a no-op that does not accumulate unserviceable focus records.
- The owner implements a capacity-bounded logical FIFO with atomic admission, FIFO-head retention on primitive queue backpressure, service only at board run boundaries, mode epoch revalidation, i64 wheel residuals drained in bounded i8 chunks, pan rejection, accepted-held keyboard/button state, primitive-admitted button masks, focus loss and retryable unbind release. Submit does not run guest instructions. `XhciHandle::push_input_batch` atomically appends an entire primitive batch under one queue lock or appends nothing; existing `push_input` behavior is unchanged.
- Evidence: `cargo test -p od-host --lib firmware_input_owner --offline` (12/12); `cargo test -p od-machine --lib xhci::tests::hid::the_keyboard_enumerates_and_delivers_a_report_through_the_controller --offline` (1/1, existing test driver verifies unchanged report bytes after batch enqueue); `cargo test -p od-machine --lib xhci::tests::hid::input_batch_queue_refuses_a_prefix_when_the_complete_batch_does_not_fit --offline` (1/1). Workspace formatting/check, layout, and diff results are recorded after the final pass below.
- At this earlier Rust-only slice, no public C header/exported symbols or VMHost input-socket binding existed. The tested HID report path uses the existing test driver, not guest OS software. No manual window input or guest delivery is claimed; `GUEST_DELIVERY = 0`, S10-16 remains partial/open under ISSUE-761.

#### Public C input ABI wrapper (2026-11-28)

- Added `include/open_desktop/input_abi_v1.h` and `od-host::input_abi_v1`, backed by the process-global `FirmwareMachineRegistry`. Create loads exactly one board; bounded run, display snapshot, input endpoint and destroy resolve through the same registry entry. The config uses board defaults and optionally enables PCI ECAM plus default xHCI/HID via flag bit 0. No display/session ABI or input wire format was changed.
- C ABI publishes exact version `0x00010000`, capability bit 0, statuses 0–9, 16-byte machine config, 32-byte run result, 48-byte display snapshot, 64-byte event and 24-byte endpoint info. Rust compile-time and C header assertions cover sizes, alignments and offsets. Tokens use a separate high-bit numeric domain; the display ID allocator now stops below it, so display handles cannot alias, while session handles remain native user pointers. Calls validate exact headers before reading payloads, reserved fields, pointers/alignment, zero output token slots, image length and token kind/lifetime; caught unwinds return `INTERNAL_ERROR`. The owner-thread gate returns `BUSY`; submit queues only and does not run guest.
- Evidence: `cargo test -p od-host --offline --lib input_abi_v1` — 6 passed; tests call exported symbols for create/run/display/bind/info/submit/unbind/destroy, absent device, inactive epoch, queue full/retryable unbind, stale/cross-domain tokens and header/reserved errors. `clang -std=c11 -Wall -Wextra -Werror -Iinclude -fsyntax-only tests/system/input_abi_smoke.c` — exit 0. The linked C smoke creates a real display ABI session before the input owner and verifies that its handle is rejected as `INVALID_HANDLE`. Linked against `target/debug/libod_host.a` with required system frameworks, then executed `/private/tmp/od-input-abi-smoke` — exit 0; calls exported ABI symbols on a firmware-loaded HLT board.
- Checks after implementation: `cargo fmt --all -- --check`, `cargo build -p od-host --offline`, `cargo check --workspace --all-targets --offline`, `python3 tools/check_layout.py` (55/8/14), and `git diff --check` passed. At the close of this earlier C-wrapper slice, VMHost socket binding was not implemented; the later bounded headless integration is recorded below. Real window input and guest HID delivery remain unverified under ISSUE-761; `GUEST_DELIVERY = 0`, S10-16 stays partial/open.

<a id="headless-vmhost-v2-input-owner-smoke-2026-11-28"></a>
#### Headless VMHost v2 input-owner smoke (2026-11-28)

This subsection records the initial input-only headless smoke state. The
same-date frame-copy extension and current combined evidence are recorded in
the following subsection.

- Added explicit test-only `--input-owner-smoke --input-fd FD --input-image PATH --input-version 2`. This path loads the existing freestanding one-screen probe image through `od_input_machine_create_v1`, runs it through `od_input_machine_run_v1`, reads the active epoch through `od_input_machine_display_v1`, and binds/submits/unbinds through the C input endpoint for that same registry owner. It does not create/use a display session, read or publish frame pixels, or claim AppKit/window integration. The regular `--control-v2` display-session path remains unchanged and does not claim to share a board with that separate display session.
- `InputHostChannel` drains v2 queue heads through the C ABI: it removes a head only after success or a documented local drop; on `QUEUE_FULL` it services a bounded owner run safe point and retries that same head. Mode snapshots are taken from the same owner on each attempt. A stale absolute part is stripped before enqueue while wheel input survives. In this owner-only path, PAN records are rejected at ingress before shared `InputQueue` coalescing, so a PAN cannot absorb a wheel or cancel against an opposite PAN; regular v1/v2 queue paths keep their existing behavior. FOCUS_GAINED is local-only, EOF-generated FOCUS_LOST is submitted, and absent-device/unsupported results do not pin the input queue. Graceful endpoint unbind runs before whole-owner destroy.
- `--input-prime-queue-full 1` is accepted only by this explicit smoke mode. It fills the actual C endpoint with balanced keyboard edges before socket service so the first socket submit deterministically reaches `QUEUE_FULL`; it does not alter normal VMHost/control/display behavior.
- Evidence: `SWIFTPM_MODULECACHE_OVERRIDE=/private/tmp/od-s10-16-spm-cache CLANG_MODULE_CACHE_PATH=/private/tmp/od-s10-16-clang-cache swift build --package-path apps` — exit 0; `swift test --package-path apps --filter InputTransportV2XCTests` — 6/6 passed; `python3 tests/system/input_channel_smoke.py apps/.build/debug/od-vmhost` — exit 0 (v1); `python3 tests/system/input_transport_v2_smoke.py apps/.build/debug/od-vmhost` — exit 0 (existing v2 selected parser); `python3 tests/system/input_owner_v2_smoke.py apps/.build/debug/od-vmhost` — exit 0 for same-owner socket/C ABI queue-full retry, stale absolute with wheel value 120 accepted exactly once, whole-pan rejection, EOF-generated focus release/unbind, and no-xHCI handling. `cargo build -p od-host --offline` passed. Swift build/tests and process smokes were run outside the sandbox because workspace cache/socket operations were denied in sandbox mode. No guest report delivery was tested; `GUEST_DELIVERY=0` and S10-16/ISSUE-761 remain open for production display/owner lifecycle integration, real window input, and guest-visible delivery.

#### Same-owner headless frame-copy bridge (2026-11-28)

- Added `OD_INPUT_CAP_DISPLAY_FRAME_COPY_V1` (capability bit 1) and exported `od_input_machine_read_frame_v1`. It copies pixels and the 48-byte display metadata through the existing firmware-owner token and `FirmwareMachineRegistry::read_display_frame_into`; it does not create a display session or a second board. Capacity must exactly equal active `stride * height`; metadata and pixels are staged, and either output remains unchanged on every error. The reused `DisplayInfoV1` has Rust `repr(C)`, size 48, alignment 8; compile-time `size_of`/`align_of`/`offset_of` assertions require `abi_version@0`, `struct_size@4`, `flags@8`, `width@12`, `height@16`, `stride@20`, `format@24`, `reserved@28`, `mode_epoch@32`, `frame_generation@40`. C header assertions retain the same layout; no structure size or existing ABI identifier changed.
- The test-only `--input-owner-smoke` now reads the one-screen probe frame from the same C owner before binding the v2 input socket. It requires 64×48, 12,288 bytes, generation 1, the active mode epoch, and SHA-256 `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2`, then runs the queue-full retry, stale absolute/wheel, PAN, EOF focus-release and no-xHCI cases. This is a headless owner-path test only; it does not prove the regular production control/display session shares this board, AppKit/window publication, or guest HID delivery.
- Evidence: `cargo test -p od-host --offline --lib input_abi_v1` — 7/7; `cargo test -p od-host --offline --lib firmware_input_owner` — 12/12. The first includes active probe frame byte equality with `bars_64x48_seed0.raw`, exact metadata and short-buffer/no-frame no-mutation failures. `clang -std=c11 -Wall -Wextra -Werror -Iinclude -fsyntax-only tests/system/input_abi_smoke.c`, then a static-library C link against `target/debug/libod_host.a` with Security, SystemConfiguration, CoreFoundation, CoreServices, Foundation, AudioToolbox, pthread, dl and m, followed by `/private/tmp/od-input-abi-smoke-frame` — all exit 0; this linked call exercises exported-symbol no-frame `STALE_EVENT` and unchanged outputs. `SWIFTPM_MODULECACHE_OVERRIDE=/private/tmp/od-s10-16-spm-cache CLANG_MODULE_CACHE_PATH=/private/tmp/od-s10-16-clang-cache swift build --package-path apps` — exit 0; `swift test --package-path apps --filter InputTransportV2XCTests` — 6/6. `input_channel_smoke.py`, `input_transport_v2_smoke.py`, and the extended `input_owner_v2_smoke.py` all exit 0; the latter confirms same-owner 64×48 / 12,288-byte / generation-1 frame SHA-256 `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2`, then queue-full retry, stale absolute with wheel 120 exactly once, whole-PAN rejection, EOF focus-release/unbind and absent-xHCI behavior. `cargo fmt --all -- --check`, `cargo build -p od-host --offline`, `cargo check --workspace --all-targets --offline`, layout (55 required directories, 8 crate scaffolds, 14 instruction scopes), and `git diff --check` pass. SwiftPM and socket process tests were run outside the sandbox after its SwiftPM sandbox setup failed; no guest HID delivery or production app/control/display binding is claimed.

#### Same-owner headless frame publication (2026-11-28)

- Added opt-in `--input-owner-frame-smoke` with separate inherited ODFT frame and ODIT input descriptors. It uses one already loaded `FirmwareInputOwner.machine` token for the bounded probe, frame-copy ABI and v2 input consumer. `DisplaySmoke.publishOwnerFrame` creates the existing `FrameTransportWriter`, uses its `publishFrame(mode:read:)` path, and sends FRAME_TRANSPORT v3 `ANNOUNCE`, `MODE`, and `FRAME`; it creates no display session and makes no change to the production `--control-v2` path.
- The adapter converts `od_input_display_info_v1` fields explicitly into `od_display_mode` / `od_display_frame_info`. It maps input `OK` to display `OK`, input `STALE_EVENT` to display `MODE_CHANGED`, and input `INVALID_ARGUMENT` to display `BUFFER_LENGTH`; other input errors are captured and reported as input errors after the writer's explicit display-internal-error path. Input status integers are never passed through as display statuses.
- New independent consumer `tests/system/input_owner_frame_smoke.py` reuses the FRAME_TRANSPORT v3 `Reader` and seqlock slot reader. It receives exactly screen-0 `ANNOUNCE`/`MODE`/`FRAME`, checks `fstat` before mmap, slot descriptor and seqlock, then verifies 64×48, 12,288 bytes, generation/mode epoch 1 and SHA-256 `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2`. It next sends v2 input through the same VMHost owner and verifies queue-full retry, stale absolute/wheel behavior, whole-PAN rejection, EOF focus release/unbind and `GUEST_DELIVERY=0`. Reader closes the received FD and both mappings; the process harness closes both sockets and bounds child wait/cleanup.
- Evidence: `python3 -B tests/system/input_owner_frame_smoke.py apps/.build/debug/od-vmhost` — exit 0 with exact frame SHA and input assertions. Its default-buffer and `SO_SNDBUF=64`/delayed-reader cases both delivered complete ANNOUNCE/MODE/FRAME; the latter observed EAGAIN and drained the bounded writer queue before publication returned. The foreign-version peer-close regression ran with default SIGPIPE and exited through normal owner cleanup rather than signal 13. Existing `display_transport_smoke.py`, v1 `input_channel_smoke.py`, v2 `input_transport_v2_smoke.py`, and same-owner C-copy/input `input_owner_v2_smoke.py` were rerun unchanged and passed. `swift build --package-path apps` passed; filtered Swift tests: `TwoScreenTransportXCTests` 15/15 and `InputTransportV2XCTests` 6/6. `cargo fmt --all -- --check` and `cargo check --workspace --all-targets --offline` pass; `python3 tools/check_layout.py` reports 55/8/14; `git diff --check` passes. Eight newly added local Markdown links/anchors resolve. SwiftPM and process socket tests ran outside the sandbox with temporary module caches; independent review PASS, including a never-reading tiny-buffer peer that terminated via the bounded error path without a frame-success record. No public frame/input ABI, display/session handle, control wire, window or guest path changed; S10-16 and ISSUE-761 remain open, `GUEST_DELIVERY=0`.

<a id="s10-16-firmware-xhci-keyboard-report-probe-2026-11-28"></a>
#### Firmware xHCI keyboard report probe — initial raw-report baseline (2026-11-28)

The evidence in this subsection records the initial raw-report-only frame encoding. The app and same-owner oracle were extended afterward to record actual UEFI `ConIn.ReadKeyStroke` outcomes; those current results are in the following subsection.

- Added an opt-in `--xhci-input-probe` build mode to `tools/build/build_firmware.py`; it creates a separate ODFWIMG1 image with a feature-gated firmware diagnostic protocol and a test-only default FV app aliased as `hello`. The hook is compiled only with `xhci-input-probe` and records an 8-byte keyboard report only after the existing firmware driver's polling Interrupt IN path has accepted a complete SUCCESS/SHORT_PACKET transfer with zero residual. It copies the actual DMA bytes without changing decode, re-arm, or guest-visible HID reports; overflow is explicit and fails the probe. The app drives the driver's polling path with `ReadKeyStroke`, reads the bounded raw-report capture protocol, compares exact DOWN `[00 00 04 00 00 00 00 00]` and UP `[00 00 00 00 00 00 00 00]`, and draws READY/DOWN/UP report visualizations through GOP. This is firmware-driver raw report evidence, not an OS, generic UEFI raw-report API, or claim that `ConIn` delivers a raw HID report.
- `tests/system/firmware_xhci_input_owner_smoke.py` builds the opt-in ROM twice and requires byte-for-byte reproducibility, builds `od-host` release, links the strict C client against the exported input/frame-copy ABI, then creates one `LoadedFirmwareBoard` with `OD_INPUT_MACHINE_FLAG_XHCI_V1`. It verifies the modeled HID device is present, runs the probe to READY, submits usage page `0x07` / usage `0x04` DOWN, runs to the DOWN frame, then submits UP in a separate run and checks the UP frame. The C client constructs and compares every BGRX byte for each frame; observed metadata is 640×480, 1,228,800 bytes, mode epoch 1, generations 2/3/4. SHA-256 values: READY `77d26855d6021606792d2ed5fca61e614ba9087d902bb276868cad2e16619b50`, DOWN `822a22f41cd4f0b480faa9bf128894f8169137f51e7bc4876c1d10ac519f1f60`, UP `88891ff2e1102b3af57c24e80599f2fab80ff86aac5ece3f49ebd59e6ecad878`. A separate no-input owner run requires four actual `EFI_NOT_READY` polls after READY and waits for a fresh NO_INPUT frame for up to 16 full 1M-instruction `BUDGET_EXHAUSTED` chunks; it never accepts the unchanged READY frame as negative evidence or reaches DOWN/UP.
- Probe ROM builds were byte-identical, SHA-256 `e8f1c6b153cf37fad2bb0ab710f3cadf52fa5bfe017066607cb760a0cda73914`. A normal `--with-test-apps` ROM build completed separately, SHA-256 `6487614ff52e6cbfcf70a4c28ec5a66d36ca728961b6f90d6ac8e01cd387b610`; strings scan found no `ODKR`, `InputProbeCapture`, or `xhci-input-probe` marker in that default image. Disassembly of the special app confirmed the unsupported `REP STOSQ` emitted for the initial `write_bytes` clear was removed by probe-local volatile stores. The initial failure occurred after xHCI enumeration at `REP STOSQ`; no CPU instruction support was added.
- Checks: `cargo test --manifest-path firmware/uefi/Cargo.toml --features xhci-input-probe --offline usb::input_probe::tests::captures_exactly_two_complete_records_then_marks_overflow -- --nocapture` — 1/1; `cargo test -p od-host --offline --lib firmware_input_owner::tests` — 12/12; `cargo test -p od-host --offline --lib input_abi_v1::tests` — 7/7; `cargo test -p od-machine --offline --lib xhci_board` — 17/17; `python3 tests/system/firmware_xhci_input_owner_smoke.py` — exit 0, two generated images byte-identical and same-owner C smoke positive/negative paths pass. `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline`, `python3 tools/check_layout.py` (55/8/14), `python3 -B -m py_compile tests/system/firmware_xhci_input_owner_smoke.py`, focused new/updated links (3/3 targets and anchors), and `git diff --check` all pass. The touched firmware Rust files pass `rustfmt --edition 2024 --config skip_children=true --check`; the separate firmware-workspace formatter reports existing unrelated formatting diffs in `key_queue`, `hid_keyboard`, and `reboot` files, which were left untouched. Root `cargo fmt --all` is a different workspace check and passed. Independent review PASS (2026-11-28; no remaining findings); no guest OS delivery, `ConIn` raw-report API, production VMHost/app/window lifecycle, or `GUEST_DELIVERY` is claimed. S10-16 and ISSUE-761 remain open.

<a id="s10-16-uefi-conin-translation-probe-2026-11-28"></a>
#### UEFI ConIn translation probe (2026-11-28)

- Extended the same opt-in ODFWIMG1 test app to record actual `EFI_SIMPLE_TEXT_INPUT_PROTOCOL.ReadKeyStroke` results alongside the driver's raw DMA reports. The READY frame is published only after a real `EFI_NOT_READY` with zero successful keys and zero captured reports. After host submits Usage Page `0x07`, Usage `0x04` DOWN through the public C input ABI, the app accepts only one actual `EFI_SUCCESS` with `ScanCode=0`, `UnicodeChar=0x0061`; it publishes DOWN only after the captured raw DOWN matches. Host sends UP only after that frame. Following actual raw UP completion, the app makes a distinct `ReadKeyStroke`; it requires fresh `EFI_NOT_READY`, success count still one, and both exact raw reports before publishing UP. Success while waiting for UP fails the probe.
- The C client reads frame pixels from the same C-created `LoadedFirmwareBoard` owner, decodes the status/key/counters/raw reports encoded by the firmware app, reconstructs every BGRX byte, and checks full-frame equality and SHA-256. Positive evidence (640×480, 1,228,800 bytes, mode epoch 1): READY generation 2, `EFI_NOT_READY`, success 0, not-ready 1, raw reports 0, SHA-256 `5fb54a52d1ff462760e082c3affd1c70184d14b36c32b805cf531bba28347279`; DOWN generation 3, `EFI_SUCCESS`, scan 0, Unicode `0x0061`, success 1, raw count 1, SHA-256 `c496aeb060e1332889e16df0e7374e97ec40b98cb9231342dd96f01b3c3b2e27`; UP generation 4, fresh `EFI_NOT_READY`, success still 1, not-ready 4, raw count 2, SHA-256 `ce8d0b31eed3a2a78cc828b265788551a28734e80fc823f96a0ade93d42438a1`. Exact raw reports remain DOWN `[00 00 04 00 00 00 00 00]`, UP `[00 00 00 00 00 00 00 00]`.
- A separate owner receives no input: after READY, four actual `EFI_NOT_READY` polls produce a fresh NO_INPUT frame (generation 3, success 0, total not-ready 5, raw count 0, no-input polls 4), SHA-256 `6c2cf47b5da478f65bbef65232ece9d9862c798f2c6d5dd62c00fb0c70138662`. Each bounded run step must report `BUDGET_EXHAUSTED` and the full instruction chunk; stale READY is not accepted as negative evidence.
- `python3 tests/system/firmware_xhci_input_owner_smoke.py` — exit 0 after the post-UP overflow recheck: generator built two byte-identical ROMs with SHA-256 `f37c062ef23ccc929e2b8fb7cd4f451841c6997f355d72a50f941cf981eb9870`, release `od-host` static library linked into the C client, positive and no-input owner scenarios passed. The final distinct `ReadKeyStroke` refreshes capture count/overflow and both report slots; an overflow or any count other than two rejects UP publication. Independent review PASS (2026-11-28). The probe demonstrates firmware UEFI `ConIn` translation to the standard key stroke (`a`), not a guest OS, generic raw-HID `ConIn` API, production app/window route, or general guest HID delivery. `GUEST_DELIVERY = 0`; S10-16 and ISSUE-761 remain open.

<a id="s10-16-combined-odit-odft-conin-smoke-2026-11-28"></a>
#### Combined ODIT v2, firmware-owner and persistent ODFT smoke (2026-11-28)

- Added explicit test-only VMHost mode `--input-owner-conin-frame-smoke`. It creates one C-ABI firmware owner from the opt-in ODFWIMG1 image with xHCI enabled, binds that owner's input endpoint, executes the board to the real firmware ConIn READY frame, then creates one persistent `FrameTransportWriter`/shared-memory ODFT connection and publishes READY. It does not create a display session, CONTROL_PROTOCOL_V2 host/session, second board, app window, or production lifecycle binding.
- The independent process consumer then sends ODIT v2 HELLO/FOCUS_GAINED and A DOWN only after receiving and validating READY. It waits for the actual DOWN ODFT FRAME, checks its decoded firmware fields and full 1,228,800-byte BGRX slot, and only then sends A UP. The host input queue pauses after accepting each edge until its corresponding owner frame is published, retaining a following UP at the same queue head. It validates the final UP FRAME on that same ODFT stream, half-closes ODIT, and checks owner focus release/unbind. Captured positive frames: READY generation 2 (`EFI_NOT_READY`, success 0, not-ready 1, raw 0), SHA-256 `5fb54a52d1ff462760e082c3affd1c70184d14b36c32b805cf531bba28347279`; DOWN generation 3 (`EFI_SUCCESS`, scan 0, Unicode `0x0061`, success 1, raw DOWN `00 00 04 00 00 00 00 00`), SHA-256 `c496aeb060e1332889e16df0e7374e97ec40b98cb9231342dd96f01b3c3b2e27`; UP generation 4 (fresh `EFI_NOT_READY`, success remains 1, raw UP `00 00 00 00 00 00 00 00`), SHA-256 `ce8d0b31eed3a2a78cc828b265788551a28734e80fc823f96a0ade93d42438a1`. All frames have mode epoch 1 and are independently decoded from their pixel cells and checked by full-frame SHA.
- The firmware's bounded UP run can return HALTED with fewer than 1,000,000 retired instructions after it has emitted the requested final framebuffer. The VMHost accepts either `BUDGET_EXHAUSTED` with a full chunk or `HALTED` only when the same run's owner frame has advanced to the expected UP generation and matches the exact expected hash; before the expected frame it requires `BUDGET_EXHAUSTED` and a full 1,000,000-instruction chunk. Other terminal outcomes fail. The separate negative C-owner smoke waits up to 16 full budget-exhausted chunks for a fresh NO_INPUT frame after four actual `EFI_NOT_READY` polls, so an unchanged READY frame cannot count as the no-input result.
- `python3 tests/system/firmware_xhci_conin_v2_owner_smoke.py apps/.build/release/od-vmhost` — exit 0, builds the probe twice (4 MiB each, byte-identical, ROM SHA-256 `f37c062ef23ccc929e2b8fb7cd4f451841c6997f355d72a50f941cf981eb9870`), then checks ODFT ANNOUNCE/MODE/three FRAME notifications, shared-memory slot metadata, full frame hashes and actual ODIT v2 ACCEPT with `GUEST_DELIVERY=0`. Its early-EOF regression stops after verified DOWN and requires a nonzero incomplete-run exit, no UP log/frame, and `endpoint_unbound=true`. Independent review also exercised a batched DOWN+UP write: UP stayed queued until DOWN publication, then frames generations 3/4 passed and EOF cleanup completed. `swift build --package-path apps` and release build pass; `swift test --package-path apps --filter InputTransportV2XCTests` — 8/8 (early HALT rejection and queue-head retention at owner-frame boundary); existing `input_owner_frame_smoke.py` passes normal and tiny-buffer EAGAIN/backpressure plus foreign-version close; `input_owner_v2_smoke.py`, `input_channel_smoke.py`, `input_transport_v2_smoke.py`, and `firmware_xhci_input_owner_smoke.py` all pass, including queue-full retry, no-xHCI, EOF focus/unbind, v1 compatibility and the separate negative firmware run. Independent review PASS (2026-11-28). The signed native app/window smoke is recorded above; no physical keyboard or guest OS input delivery was tested. `GUEST_DELIVERY = 0`; S10-16/ISSUE-761 remain open for connected-runner queue retry and guest OS delivery.

#### AppKit local keyboard monitor consumption — 2026-11-29

- A native `NSApplication.sendEvent` regression reproduced a local-monitor bug: `self?.handleKey(event) ?? event` restored the original `NSEvent` when `handleKey` intentionally returned `nil`, so a captured keyDown reached the downstream AppKit responder. Before the fix, the opt-in test failed with downstream `keyDownCount = 1` (expected 0) while the input channel counted the captured key as not ready.
- `DisplayWindow.setUpInput` now distinguishes a released `DisplayWindow` from a consumed key: weak-self failure returns the event; otherwise the monitor returns `handleKey`'s optional result unchanged. Captured keyDown/keyUp, autorepeat and the configured `⌃⌥⌘G` release chord are dispatched only as local synthetic events through `NSApplication`; no global event injection or physical key presses are used.
- Verification: `OD_S10_16_NATIVE_MONITOR=1 swift test --package-path apps --filter DisplayWindowInputXCTests` — 6 passed, 0 failed. The tests verify exact single `USAGE` DOWN/UP records for HID Usage `0x07:0x04`, no downstream key events for captured DOWN/UP/repeat/release chord and during handshake, forwarding for uncaptured/closed input, normal dispatch without an input channel, and normal dispatch after monitor removal.
- Harness limit: a separate synthetic event sent to a second `NSWindow` caused `xctest` to exit with SIGSEGV during AppKit teardown after the assertions completed. That case was removed and replaced by same-window no-channel and monitor-removal tests; cross-window monitor routing is not claimed. These tests do not prove physical keyboard input, production owner binding or guest OS delivery; `GUEST_DELIVERY = 0`, S10-16 and ISSUE-761 remain open.

<a id="s10-16-reusable-firmware-owner-lifecycle-slice-2026-11-29"></a>
#### Reusable firmware owner lifecycle slice — 2026-11-29

- Extracted `FirmwareMachineOwner` in `apps/vmhost/Sources/FirmwareMachineOwner.swift` from the probe-specific VMHost owner. It owns exactly one input C ABI machine and its optional endpoint and provides create/bind/bounded-run/mode-snapshot/frame-copy/event-submit/unbind/destroy operations. `FirmwareInputOwner` delegates these low-level operations while keeping all xHCI/ConIn assertions, queue policy, and smoke output in its existing owner. Queue-busy unbind remains a caller-controlled bounded retry with the existing 1024-instruction safe-point; no blocking display handshake was introduced.
- `swift test --package-path apps --filter OpenDesktopVMHostTests.FirmwareMachineOwnerXCTests` — 2/2. The first test creates one board from the existing `display_probe_bars_64x48_seed0.img` fixture, rejects a second create, binds, runs to HLT, checks the 64×48/12,288-byte frame and generation/epoch 1, verifies the expected `DEVICE_NOT_PRESENT` submit disposition when xHCI is disabled, then unbinds and destroys. The second confirms C ABI destroy fences a still-bound endpoint and clears both owner handles after success, preserving the caller's force-destroy fallback after bounded unbind retries. `python3 tests/system/input_owner_v2_smoke.py apps/.build/debug/od-vmhost` — PASS for existing same-owner frame/input, queue-full retry, stale absolute, PAN rejection, EOF focus release and no-xHCI scenarios. `swift build --package-path apps -c release` completed successfully. `python3 tests/system/firmware_xhci_conin_v2_owner_smoke.py apps/.build/release/od-vmhost` — PASS: two generated 4 MiB ROMs matched at SHA-256 `9c995f17c017b24d2e30efc380311c36c239cb3c909ecaa14831d374120aaefb`; ODIT v2/ODFT READY, DOWN, UP and early-EOF cleanup checks all passed with expected full-frame hashes. The first sandboxed attempts failed for debug-runner time budget and denied POSIX `shm_open`; the exact release process smoke passed when run with shared-memory access.
- Scope remains deliberately narrower than S10-16: this slice does not include UI picker or guest OS input delivery. `GUEST_DELIVERY = 0`; S10-16 and ISSUE-761 remain open.

<a id="s10-16-control-v2-firmware-owner-profile-2026-11-29"></a>
#### ControlV2 firmware-owner test profile — 2026-11-29

- Added closed test-only ControlV2 machine profile 16, selected only with `--firmware-owner-test-image PATH` alongside display transport and ODIT v2 input. CONFIGURE/START creates one `FirmwareInputOwner` and one C ABI machine/endpoint; that owner provides the screen-0 frame and accepts queued input. The existing ODFT HELLO is still read with `MSG_DONTWAIT`; the ControlV2 poll loop services ODIT first, and drains a bounded queue to the owner only while state is `running`, where QUEUE_FULL retry may run a safe point. Paused state preserves the queue head without calling submit or running the machine. The profile contract is recorded in [CONTROL_PROTOCOL_V2 §6.1](../../protocols/control/CONTROL_PROTOCOL_V2.md); profile 16 is CLI fixture opt-in and is not offered by the application.
- `swift test --package-path apps --filter 'FirmwareMachineOwnerXCTests|LifecycleXCTests|InputTransportV2XCTests'` — 32/32. This includes full-queue paused drain retention/no safe-point, injected destroy ABI failure propagation, and lifecycle STOP mapping to fatal `host_failure`/status 6. ControlV2 profile cleanup now uses a throwing destroy path; legacy smoke cleanup remains best effort. `python3 tests/system/control_v2_firmware_owner_smoke.py apps/.build/debug/od-vmhost` — PASS: HELLO/CONFIGURE(profile 16)/START, ODFT HELLO and frame, ODIT v2 ACCEPT (`GUEST_DELIVERY=0`), one absolute motion accepted by the bound owner, PAUSE/RESUME/STOP, exit status 0, exactly one board-ready log. Existing `python3 tests/system/input_owner_v2_smoke.py apps/.build/debug/od-vmhost` passes queue retry, stale absolute, pan rejection, focus release and absent-xHCI checks. Earlier filtered ControlV2 22/22 and `DisplayProbeSmokeXCTests` 6/6 also passed, including the profile-8 reference frame. The fixture is the existing halted display probe; `acceptedInput=1` proves the C ABI submission path, not guest consumption or causal frame change.
- **Native app/window integration attempt (2026-11-29):** added opt-in `MachineWindowFirmwareOwnerIntegrationXCTests` with a `Profile16Session` adapter that delegates to the real `ControlClientV2`, replacing only CONFIGURE profile selection; a temporary executable wrapper appends the test image flag to the real VMHost. Through the actual `MachineController` → `MachineWindowCenter` → `MachineWindowController` path it reached profile16 running, accepted screen-0 ODFT frame metadata (64×48, generation >0), `.showing`, and input `.ready(guestDelivery: false)`. Exact command: `OD_S10_16_NATIVE_APP_INTEGRATION=1 swift test --package-path apps --filter MachineWindowFirmwareOwnerIntegrationXCTests` — 1 skipped, 0 failures. The guarded skip reports `active=false, policy=0, bundle=com.apple.dt.xctest.tool`; repeated `NSApplication.activate`, `makeKeyAndOrderFront`, and `makeKey` cannot activate this XCTest agent host, so the native window never becomes key. An unguarded diagnostic attempt therefore refused capture and the real VMHost reported `acceptedInput=0 keyboardUsages= keyboardUsageOverflow=0`; no keyboard DOWN/UP acceptance is claimed. The skip's `defer` assertions verify STOP/reap, window close, and input-channel close. The exact A DOWN/UP, PAUSE/RESUME/STOP interaction after capture still needs an activatable AppKit host. This attempt does not change the app launcher or add a profile picker.
- Remaining after the native app/window smoke: queue-full retry in this connected ConIn runner, a fresh-process/client/owner start after STOP if restart behavior is required, physical keyboard validation, and guest OS delivery. ControlV2 STOP ends the VMHost process, so same-process restart is not claimed. The current native smoke synthesizes NSEvents through the real product window/capture route; it is not physical keyboard input or guest OS delivery. No normal UI picker is added; `GUEST_DELIVERY=0` and ISSUE-761 remain open.

<a id="s10-16-control-v2-conin-causal-smoke-2026-11-29"></a>
#### ControlV2 profile16 causal ConIn/frame smoke — 2026-11-29

- Added an explicit test-only `--firmware-owner-conin-test` option alongside profile16's existing `--firmware-owner-test-image`. It uses the existing xHCI/UEFI ConIn ODFWIMG1 fixture, the profile16 process's one `FirmwareInputOwner`, its ODIT v2 socket, and the same persistent ODFT writer. The option changes no wire format; the ordinary profile16 halted display fixture keeps its existing behavior. The input queue stops after each accepted A edge until the executing guest's corresponding ConIn stage has been checked and published.
- Exact command: `python3 -u tests/system/control_v2_conin_owner_smoke.py apps/.build/release/od-vmhost` — PASS. The script builds the xHCI input-probe ODFWIMG1 twice; both files were 4,194,304 bytes and byte-identical, SHA-256 `9c995f17c017b24d2e30efc380311c36c239cb3c909ecaa14831d374120aaefb`. ODIT v2 ACCEPT carried flags/reserved `(0, 0)` (`GUEST_DELIVERY=0`). The independent ODFT reader checked full 640×480 BGRX frames (1,228,800 bytes), mode epoch 1, EFI status/scan/unicode/success/not-ready counters and raw DMA reports: READY `EFI_NOT_READY`, generation 2, SHA-256 `5fb54a52d1ff462760e082c3affd1c70184d14b36c32b805cf531bba28347279`; A DOWN one `EFI_SUCCESS`, `ScanCode=0`, `UnicodeChar=0x0061`, raw `[00 00 04 00 00 00 00 00]`, generation 3, SHA-256 `c496aeb060e1332889e16df0e7374e97ec40b98cb9231342dd96f01b3c3b2e27`; A UP fresh `EFI_NOT_READY`, raw `[00 00 00 00 00 00 00 00]`, generation 4, SHA-256 `ce8d0b31eed3a2a78cc828b265788551a28734e80fc823f96a0ade93d42438a1`.
- The same process then closed the ODIT input writer and sent ControlV2 STOP. The owner summary recorded exactly two accepted keyboard usages (`0007/0004:DOWN,0007/0004:UP`), three accepted records including EOF focus release, `focus_lost=1`, and `endpoint_unbound=true`; STOP ACK and VMHost exit status 0 passed. This proves a headless test-only connected profile16 ODIT→same-owner firmware ConIn→ODFT causal path. It does not prove AppKit key capture, guest OS input delivery, a restart in the same process, queue-full retry in this scenario, or full S10-16 acceptance; `GUEST_DELIVERY=0`.

#### Историческая v1 реализация и ревью (2026-11-06)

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

<a id="s10-17-iosurface-spike"></a>
### S10-17 C1 typed IOSurface capability

2026-11-30: штатно собранные и ad-hoc подписанные debug `OpenDesktop.app` и bundled VMHost передали по authenticated XPC один `IOSurface` как NSSecureCoding object в NSArray с явным allowlist. Проверены 64×64 BGRA, stride 256, allocation 16384, 0 planes и полный SHA двух образцов; после явного test RELEASE helper переписал тот же surface. App перечитал первый и второй образец после выхода helper из соответствующей области локальной ссылки. На нормальном пути счётчики scoped app imports/drops 2/2, helper create/drop 1/1 и returned/drop 1/1, texture 0; это не подсчёт скрытых framework/kernel references. Отдельные SIGKILL app/helper/broker при удерживаемом app surface завершили helper/job; app death не может подтверждать user-space cleanup умершего процесса. [Команды и вывод](data/stage10/s10-17-c1-iosurface-2026-11-30.txt); unit test — 1/1 вне sandbox (в sandbox IOSurface allocation вернул nil), B2/B3 regression matrix — PASS. Никаких кадров гостя, Metal, production PRESENT/RELEASE или замеров A/B нет; S10-17 открыта.

### S10-17 C3 GPU prototype — preliminary, not accepted

**Window fixture update 2026-12-01 (test-only).** `-gpu` и `-gpu-manual` проходят приватный app→VMHost C3 путь; запуск гостевого fixture требует active/key/frontmost окна, и тот же gate действует перед primary, retry и resize drawable. Redraw держит lease до двух независимых завершений: GPU readback и положительного presentation callback; token/slot/generation/lease и canonical hash или реальный `presentedTime` выводятся в trace. `IOSurfaceGPUWireTests` 12/12, debug сборки OpenDesktop/od-vmhost и release `build_app_bundle.py` прошли; свежие ad-hoc app/helper прошли `codesign --verify --strict --deep`. Независимый Sol high code review исправил два P2 (offscreen exemption и gate на retry/redraw) и повторно дал bounded PASS. Product display/ODFT не переключён.

**Signed checks.** [Offscreen six-mode trace](data/stage10/s10-17-c3-offscreen-2026-12-01-signed.log) содержит ожидаемые positive normal/fresh 3-frame raw/canonical hashes, отсутствие PRESENTED, DRAIN/CLOSE, четыре negative/failure profiles и 6/6 `JOB_ABSENT HELPER_GONE`; независимый Sol high audit подтвердил функциональный trace. В самом файле нет полного запуска/UID/CDHash/хешей, kill target/signal и финальной инвентаризации PID/launchd; автор проверил их отдельно, но artifact этого не доказывает. [Единственная попытка обновлённого signed window fixture 2026-12-01](data/stage10/s10-17-c3-window-2026-12-01-signed.txt) завершилась fail-closed до `nextDrawable`: после прохода prelaunch active/key gate окно перестало быть key/active, и draw gate отказал. Ни положительного `PRESENTED`, ни redraw/GPU hash из окна нет. Trace не доказывает причину потери фокуса; автор сообщил отсутствие app/helper/broker после cleanup, но файл не сохраняет итоговую PID/launchd проверку. Нужны повтор под стабильным foreground с сохранённой provenance, positive presentation, redraw/death while reader active и A/B; S10-17 не принята.

**Повтор offscreen evidence 2026-12-02:** harness теперь сохраняет [execution-time sidecar](data/stage10/s10-17-c3-offscreen-2026-12-02-run4-signed.json), [общий trace](data/stage10/s10-17-c3-offscreen-2026-12-02-run4-signed.log) и отдельные mode logs. Во всех шести режимах sidecar содержит команду, UID/EUID 501, NI 0, SHA-256 fixture/app/helper, CDHash/signing metadata, исходные и финальные PID/command snapshots, точный target/signal для app/helper/broker death, launchd job mapping, stdout hashes и cleanup. Реальный macOS `ps` integration test прошёл вне sandbox; всего 18/18 harness tests, Python compilation и diff check PASS. При первых трёх попытках новая обвязка честно отказала на fast-exit `ps` race, неподдерживаемом `euid` столбце и `/tmp`↔`/private/tmp` alias; их failed JSON/log сохранены отдельно, исправления прошли отдельные Sol high re-reviews. Четвёртый signed run дал 6/6 functional modes; независимый Sol high evidence audit сверил общие и отдельные логи, полные tokens/raw/canonical hashes, release-before-rewrite, точные signal identities и естественное отсутствие app/helper/broker после каждого режима, без rescue/errors. Текущие app/helper hashes и CDHash совпали с sidecar, `codesign --verify --strict --deep` вне sandbox PASS. Это bounded signed offscreen functional/cleanup proof: sidecar не содержит OS/GPU fingerprint, результат проверки подписи в момент запуска и глобальную launchd inventory. Death injections были после GPU completion при удерживаемых leases. Оконный `PRESENTED`/redraw, смерть во время активного GPU read и A/B остаются открытыми; S10-17 не принята.

**Authenticated offscreen diagnostic.** Подписанный ad-hoc debug app с bundled release VMHost использует отдельный test-only v2 и одного firmware owner. Вне sandbox проверены все байты guest generations 2/3/4 через CPU raw SHA и canonical GPU readback SHA, соответствие полных tokens и стабильность slot→surface 0→1→0. Пока оба lease удерживаются, serial owner подтверждает отсутствие третьего чтения до разрешённого RELEASE; последний lease закрывается через DRAIN. Producer отдельно проверяет `PRESENTED=0`. [Команды, конфигурация, identity и process matrix](data/stage10/s10-17-c3-offscreen-2026-11-30.txt): invalid image, normal, отдельные SIGKILL app/helper/broker при двух удерживаемых leases и fresh run. Удержание в этих death cases начинается **после GPU completion**, поэтому смерть при активном GPU reader не проверена; при смерти app helper собирает ОС. Scoped imports/drops не доказывают освобождение внутренних framework/kernel references.

На 2026-11-30 это был offscreen-only диагностический профиль: старые window modes через CLI не допускались; положительный token-bound PRESENTED, redraw, terminal при живом GPU reader и полный C3 не подтверждены. ODFT и обычный product display не переключены, встроенный ABI может использовать промежуточный буфер. Нет production, guest OS, zero-copy или A/B/performance утверждений; S10-17 остаётся открытой.

2026-11-30: отдельный локальный [API probe](../../tests/system/iosurface_gpu_prerequisite.swift) на Apple M3 Max, macOS 26.7.1 проверил `.bgra8Unorm` IOSurface-backed `.shared` texture, plane 0 и три CPU write/unlock → GPU readback цикла; все 1 228 800 байт каждого цикла совпали. Команда, конфигурация, хеши и полный вывод — в [evidence](data/stage10/s10-17-c3-api-2026-11-30.txt). Создание IOSurface внутри sandbox вернуло nil; успешный probe выполнялся вне sandbox. Это не проверка межпроцессного пути или окна.

Предварительный оконный WIP с ad-hoc signed app (debug) и bundled VMHost (release) наблюдал пять drawable callbacks с `presentedTime=0`; окно было visible и на active Space, но не key, app не был foreground. [Выдержка лога](data/stage10/s10-17-c3-window-blocker-2026-11-30.txt). Run завершился с ошибкой; cleanup WIP отдельно не подтверждён. PRESENTED и успешный полный C3 не заявляются. Manual fixture ждал реального клика до guest start и завершился по timeout без него. На 2026-11-30 этот оконный путь не был принят и не был доступен через CLI; нужны foreground/presented evidence, межпроцессные guest frames, redraw/drain/failure matrix и финальное независимое ревью.

### S10-17 C2 guest frame pool

2026-11-30: opt-in fixture в подписанном ad-hoc OpenDesktop.app (debug) и bundled VMHost (release) передаёт по authenticated direct XPC ровно два созданных VMHost IOSurface 640×480 для screen 0. Один firmware owner исполняет ConIn READY, A DOWN и A UP; consumer проверяет все байты generations 2/3/4, а полные SHA совпадают с producer. Пока оба слота удерживаются, следующего чтения owner нет; после точного RELEASE первый слот повторно использован для generation 4. [Контракт](../../protocols/control/IOSURFACE_FRAME_TRANSPORT_V1.md) задаёт token binding, состояния, сроки и terminal close.

На macOS 26.7.1 arm64 с Xcode 27.1 проверены normal и fresh run, отсутствующий image, смерть broker во время guest quantum, отдельные SIGKILL helper/broker/app при удерживаемых двух слотах, cleanup и отсутствие launchd job. Protocol XCTest 7/7, producer 3/3, receiver 4/4; подписанный bundle прошёл `codesign --verify --strict --deep`. Точные команды, вывод и ограничения — в [evidence](data/stage10/s10-17-c2-guest-pool-2026-11-30.txt). При SIGKILL app helper собирает ОС; app сам этого сделать не может.

Это ограниченный CPU-only тестовый путь, без product window presentation, Metal, resize, multiscreen, guest OS или A/B. Гостевой ABI внутри использует промежуточный буфер, поэтому zero-copy не заявляется. Баланс учитывает только явные ссылки fixture, а не внутреннее освобождение framework или kernel. Установленный `/Applications` и release identity не проверены. S10-17 и [ISSUE-762](../KNOWN_ISSUES.md#issue-762) остаются открытыми; решение по производительности не принято.

### S10-17 B3 same-peer revocation

Signed packaged debug app/helper: helper сохранил endpoint, старые credentials и authenticated direct connection. До `lease.close()` PING прошёл, после подтверждённого bootout тот же PID получил отказ старого PING и попытки challenge через сохранённый endpoint; helper завершён и собран, fresh run прошёл. Доказательство отзыва существующего соединения — его PING до и после close; reconnect дополнительно может блокироваться существующим one-connection gate. Запуск полной process matrix и вывод сохранены [здесь](data/stage10/s10-17-b3-revoke-2026-11-30.txt). Остальные ограничения B2 и IOSurface frame/A-B остаются открыты.

### S10-17 B2 process lifetime proof

2026-11-29: app и helper держат broker leases весь ControlV2 run; потеря broker закрывает direct/control, потеря app lease запускает bounded broker self-bootout. `python3 tools/build/build_app_bundle.py --configuration debug --skip-build --output /private/tmp/od-s1017-b2-packaged` и `codesign --verify --strict --deep` PASS. В Aqua user session вне sandbox `python3 tests/system/iosurface_b2_lifetime_smoke.py /private/tmp/od-s1017-b2-packaged/OpenDesktop.app --output /private/tmp/od-s1017-b2-matrix.log` прошёл раздельные SIGKILL после READY app/helper/broker, broker/direct timeout, endpoint работающего старого run после authenticated PING, затем закрытие listener, отказ новому helper и fresh restart, wrong-PID, interruption, concurrent cross-run GET; [вывод](data/stage10/s10-17-b2-lifetime-2026-11-29.txt). При смерти app helper был принят и собран ОС; собственный reap умершим app невозможен. Копия bundle в изолированный temp-каталог `Applications` прошла подпись и smoke.

Endpoint после close предъявлен новому helper с другим PID: отказ наблюдался, но вклад закрытого listener отдельно от старого PID gate этим прогоном не разделяется. Gate для прежнего авторизованного PID проверен позднее в B3 выше. Не проверены смерть до или во время REGISTER, одновременная смерть всех процессов, восстановление после неуспешного self-bootout и уборка оставшегося temp-каталога при SIGKILL app, реальный `/Applications`, release signature, гостевая ОС и IOSurface/PRESENT/RELEASE/A-B. S10-17 открыта.

### S10-17 B1 authentication proof

2026-11-29: локальный ad-hoc signed `OpenDesktop.app` и bundled VMHost используют fd8 v2, CDHash/peer metadata pin и взаимный HMAC challenge до PING. Команды сборки и подписи как в Stage A ниже; тесты `swift test --package-path apps --disable-sandbox --filter IOSurfaceAuthTests` — 3/3 и `--filter IOSurfaceRelayRecordTests` — 2/2 (те же temp cache env). [Raw evidence](data/stage10/s10-17-b1-auth-2026-11-29.txt): normal/fail/timeout/interruption/same-signed wrong-PID, два одновременных run и cross-run GET, отсутствие старого service после close. [Протокол](../../protocols/control/IOSURFACE_BOOTSTRAP_V2.md). Независимое review запрошено.

Не доказаны сохранённый stale endpoint object, полный crash/death matrix и все timeout/error paths, стирание framework-внутренних копий секрета, установленный signed app, IOSurface generations/PRESENT/RELEASE и A/B. S10-17 остаётся открытой.

### S10-17 Stage A relay

2026-11-29: opt-in relay OpenDesktop.app → transient per-user launchd broker → bundled VMHost получил endpoint через typed XPC и подтвердил direct PING до ControlV2 READY. Bounded fd8 record содержит service/run/epoch, без endpoint или capability; общий deadline чтения — 5 секунд. Подписанный ad-hoc debug bundle собран локально: `swift build --package-path apps --disable-sandbox --product OpenDesktop` и аналогично `--product od-vmhost` с `CLANG_MODULE_CACHE_PATH=/private/tmp/od-s1017-clang SWIFT_MODULECACHE_PATH=/private/tmp/od-s1017-swift`; затем binaries помещены в `/private/tmp/od-s10-17-manual/OpenDesktop.app`, helper подписан `codesign --force --sign - --options runtime --entitlements apps/vmhost/Configuration/vmhost.entitlements`, app — аналогично с `apps/macos/Configuration/OpenDesktop.entitlements`, и `codesign --verify --strict --deep` прошёл. Вне sandbox запущены три режима из [лога](data/stage10/s10-17-stage-a-relay-2026-11-29.txt): normal (exit 0), injected fail и timeout (exit 1); каждый показал конкретный label, bootout + service absence и reap. `swift test --package-path apps --disable-sandbox --filter IOSurfaceRelayRecordTests` — 2/2 (truncated EOF, медленный поток).

Это development relay; проверка CDHash, capability/challenge, связь run/epoch с аутентификацией, replay/cross-run и crash matrix, cleanup всех error paths, установленный signed app, IOSurface/PRESENT/RELEASE и A/B остаются открыты. Независимое ревью повторно запрошено.

### S10-17. IOSurface cross-process bootstrap harness — bounded proof (2026-11-29)

- **Область проверки:** отдельный system harness проверил per-run per-user launchd broker, anonymous XPC endpoint relay, прямое producer→receiver соединение и IOSurface capability/lifetime. Это не app→VMHost product integration. Продакшен-путь ODFT, UI, wire/control и ABI не менялись. S10-10 остаётся принятой исходной точкой; здесь нет A/B-замеров и нет вывода о выигрыше или проигрыше IOSurface.
- **Зафиксированная граница API:** Apple описывает `IOSurfaceCreateMachPort`/`IOSurfaceLookupFromMachPort` для удержания и импорта ссылки на поверхность, Metal предоставляет создание texture поверх IOSurface. Эти вызовы не определяют rendezvous между текущими процессами и протокол PRESENT/RELEASE. Apple описывает передачу Mach-send right внутри XPC-сообщения и named Mach-service connection через launchd; endpoint передаётся по уже существующему XPC соединению. Источники и границы приведены в [ADR-0033](../decisions/ADR-0033-iosurface-frame-transport.md).
- **Исторический API spike (2026-11-28):** создание локальной 64×64 BGRA IOSurface и Mach port прошло; отдельный клиент остановился с SIGTRAP до XPC send. Это не проверило transfer. Ошибка sandboxed launchctl bootstrap EIO не трактуется как ограничение API.
- **Harness result:** `python3 tests/system/iosurface_bootstrap_smoke.py --output /private/tmp/od-s10-17-bootstrap` — PASS; полный отчёт и stdout/stderr сохранены в `/private/tmp/od-s10-17-bootstrap/run-501-ab0ad3fa25e94a089a5f68916288ae8c/`. macOS 26.7.1 arm64, SDK/Xcode clang from active Xcode, UID 501; LaunchAgent broker PID 962, app-role producer PID 965, VMHost-role receiver PID 966; ad-hoc code signature; binary SHA-256 `983ad481efbf225a4dd83076b9ed875283cc3fb88fb0b1ef397fb165e5cdd153`. `launchctl bootstrap` and mandatory `launchctl bootout gui/501/org.opendesktop.s10_17.501-ab0ad3fa25e94a089a5f68916288ae8c` returned 0. Direct XPC PING/PONG verified separate PIDs and UID 501. A 64×64 BGRA, 256-byte-row IOSurface send right crossed XPC using `xpc_dictionary_set_mach_send` and `xpc_dictionary_copy_mach_send`; receiver imported it with `IOSurfaceLookupFromMachPort`. SHA-256 of full pixel storage matched for generation 1 (`6e026978b464fb31badd3a07cdc6fea49d0246d716e685a992544b63c640f12d`) and generation 2 (`2db017a53d696f5a68bca6d6e0e4c8178b15b9438b313e7da0d1371e5ab66bfe`). Receiver RELEASE for gen1 preceded producer rewrite to gen2. After producer released its IOSurface reference and send right, receiver retained its imported reference and re-read gen2 with the same SHA-256. QUIT_ACK and receiver exit were verified. API-level ownership counts balanced and enforced before PASS: producer surface 1 create/1 release and send right 1 create/1 successful deallocate; receiver 2 imports/2 IOSurface releases and 2 copied send rights/2 successful deallocations. The runner bounds timeout, terminates/verifies the producer process group on failure, preserves logs, and boots out the broker in `finally`.
- **Решение:** оставить ODFT действующим и не выбирать IOSurface B-путь до product app→VMHost bootstrap/identity integration и A/B по ADR. Harness доказал capability transfer и lifetime только в отдельной тестовой модели, без приложения, VMHost, renderer, guest frame path или product identity policy. Это не утверждение о невозможности IOSurface и не evidence о производительности.
- **Исправление harness (2026-11-29):** независимое ревью обнаружило гонку между XPC error callback и producer при доступе к флагу `failed`; все его чтения и запись переведены на C11 atomic. Повторный `python3 tests/system/iosurface_bootstrap_smoke.py --output /private/tmp/od-s10-17-atomic` вне sandbox прошёл на macOS 26.7.1 arm64, включая оба checksum и `launchctl bootout`; данные сохранены в `run-501-35631bb13636403694b5166181a3dad2/`. Sandboxed запуск скомпилировался, но остановился на `launchctl bootstrap` с EIO. Error callback и race detector отдельно не запускались; независимое ревью исправления `gpt-6.1-sol/high` — PASS 2026-11-29.
- **Отдельный fd 8 (2026-11-29):** `VMHostLaunch` может создать отдельный socketpair с `FD_CLOEXEC` на обоих концах и явно передать child endpoint на fd 8 только при `closeOtherDescriptors=true`. Дублирующиеся дескрипторы и отсутствие `FD_CLOEXEC` отклоняются до spawn. Поскольку `FD_CLOEXEC` устанавливается вызовами `fcntl` после `socketpair`, общая блокировка сериализует создание пары и все вызовы `VMHostLaunch.spawnHelper`, включая legacy-вызовы без `closeOtherDescriptors`. `IOSurfaceBootstrapFDTests` запускает два настоящих `od-vmhost` через `spawnHelper`: каждый в отдельном test-only режиме возвращает полученные 16 байт; после выхода первого проверяется EOF, пока второй ещё ожидает своего сообщения. Отдельный управляемый concurrent test приостанавливает создание до `fcntl` и проверяет, что legacy spawn ждёт, а затем child не получает оба bootstrap fd. Целевой `swift test --package-path apps --disable-sandbox --filter IOSurfaceBootstrapFDTests` прошёл 2/2; для кешей использованы `SWIFTPM_MODULECACHE_OVERRIDE=/private/tmp/od-iosurface-spm-cache` и `CLANG_MODULE_CACHE_PATH=/private/tmp/od-iosurface-clang-cache`. Это проверка наследования и изоляции дескрипторов в XCTest, без OpenDesktop UI, bootstrap record, capability/identity, XPC, IOSurface или secret. Синхронизация распространяется только на вызовы через `VMHostLaunch.spawnHelper`; другие способы создания процессов ею не защищены. Независимое ревью `gpt-6.1-sol/high` — PASS (2026-11-29), замечаний по корректности нет; проверка ожидания использует интервал 200 мс и зависит от планирования потоков.
- **Release-сборка fd 8:** sandboxed `swift build --package-path apps --disable-sandbox -c release` завершилась ошибкой `Operation not permitted` при `dsymutil`; повтор вне sandbox был прерван после отсутствия прогресса на `Building for production`. Release этой редакции не подтверждён; debug-сборка и целевые XCTest описаны выше.
- **Статус:** S10-17 остаётся открытой. Product bootstrap, identity policy, интеграция frame generations с PRESENT/RELEASE, IOSurface B-путь и A/B не проверялись. Этот harness — bounded evidence, не независимое review и не полная приёмка. См. [ADR-0033](../decisions/ADR-0033-iosurface-frame-transport.md) и [ISSUE-762](../KNOWN_ISSUES.md#issue-762).

### S10-24. Отказы транспорта и процесса — принято после review

- Merge `4d3b9a9` добавляет сценарии отказа в `tests/system/display_failure_smoke.py`, fault hook только для debug-сборки и `DisplayFailureTests.swift`. Реализация и review приняты; открытая проблема не отменяет проверенные сценарии.
- Остаётся платформенное ограничение [ISSUE-672](../KNOWN_ISSUES.md#issue-672-s10-24-отказ-повторного-ftruncate-posix-shm-подтверждён-только-на-одной-версии-macos): повторный `ftruncate` проверен на macOS 26.7.1, но не на минимальной macOS 14.6.1. Это не доказывает поведение на всех поддерживаемых версиях; следующий шаг указан в реестре проблем.

<a id="s10-26-gates-g1-g3"></a>
### S10-26. Промежуточное ревью G1–G3 — 2026-11-28

**Область и статус:** выполнено review-only ревью S10-00…11 и S10-24 по исходной таблице gates. Исходники не менялись. Заключение ревьюера и независимое review этой документационной фиксации (`gpt-6.1-sol/high`) — PASS, конкретных замечаний нет. G1–G3 приняты 2026-11-28 в указанных ниже границах; checkbox S10-26 закрыт. Принятый baseline S10-10 — `599977d`, фиксация приёмки — `31f269d`. Проверки начаты на чистом HEAD `dd10192`; build outputs и локальные логи не входят в Git.

| Gate | Вердикт ревью | Подтверждение и граница |
|---|---|---|
| G1 — устройство | Принято | Контракт `DISPLAY_DEVICE` и реализация регистров/режимов/doorbell, Framebuffer backing и display C ABI согласованы. Свежие device unit tests 50/50, public-bus integration 11/11 и display ABI tests 25/25 прошли, включая отказы, смену режима, неверные размеры/ширины, BUSY и panic containment. Проверен non-PCI test/probe путь; PCI/OS приёмка сюда не входит. |
| G2 — транспорт и показ | Принято на проверенной macOS | Просмотрены публикация generation=0 → release fence → bytes/metadata → release generation, acquire/g2 reader check, сброс reader claim и fd/mapping teardown. Swift failure/transport suites — 13/13 и 15/15; полный process failure smoke — 12/12 сценариев. Offscreen Metal кадр совпадает с эталоном. Платформенное ограничение ISSUE-672 остаётся открытым. |
| G3 — сквозной probe | Принято | Реальный собственный ODFWIMG1 probe проходит guest → устройство → ABI → ODFT → Metal: 5/5 повторов, 64×48, 12 288 байт, generation 1, comparator tolerance 0 и 0 отличий. Исходный screenshot probe window повторно осмотрен. Масштабирование — 16 smoke cases и 6 viewport tests; принятые S10-10 данные и границы измерения повторно проверены. Это test-only probe, не гостевая ОС. |

**Исходные evidence.** Fixture `bars_64x48_seed0.raw` имеет SHA-256 `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2`; probe image — `4ebe326b92f544575cc2d3ffbe0874c91ef6e8c37ae8070dcda86f03a2cb6a4a`. Проверенный ранее пользовательский screenshot S10-09 (`work/stage10/s10-09-2026-11-27/display-viewer-probe-window.png`) по-прежнему имеет SHA-256 `8237ae12929b6cbe6d5cc3a5f30bbfaf99daf5c0f614bcddeb0078ff301ac01a`: видны заголовок probe viewer и полный цветовой узор. Нового screenshot в S10-26 не снималось. [Raw JSON S10-10](data/stage10/s10-10-display-frame-2026-11-28.json) — 67 838 байт, 6 условий и 120 samples; все сохранённые average/p50/p95/spread пересчитаны, source fingerprint совпал. Новых benchmark-прогонов и A/B здесь нет; scoped CPU не объявляется полным CPU процессов.

**Свежие проверки.** `cargo build -p od-host --offline` и debug SwiftPM build прошли; SwiftPM выполнялся вне sandbox с локальным module cache. `cargo test -p od-machine --lib --offline display_device::tests` — 50/50; `cargo test -p od-machine --test display_device --offline` — 11/11; `cargo test -p od-host --lib --offline display::tests` — 25/25. Swift filter `DisplayFailureXCTests|ViewportXCTests|DisplayFrameBenchmarkXCTests|TwoScreenTransportXCTests` — 35/35, включая 1 benchmark metadata test. Pattern/reference unittest — 11/11. Полная [единая команда сборки и двух обязательных smoke](../testing/DISPLAY.md#s10-26-reproduction) прошла с exit 0 на Mac15,11/macOS 26.7.1 build 25G241, arm64, rustc 1.99.0, Swift 6.4 и Python 3.15.2; окружение smoke-запуска — uid 501/nice 0. Metal не был blocked. Failure smoke проверил 30 001 публикацию при заполненном сокете, EAGAIN и последний целый кадр; частичная отправка не наблюдалась (`partial_sends=0`).

Локальные stdout/stderr сохранены в ignored `work/stage10/s10-26-2026-11-28/`: единая команда (`work/stage10/s10-26-2026-11-28/clean-checkout-gates.log`), device tests (`work/stage10/s10-26-2026-11-28/device-tests.log`), public-bus tests (`work/stage10/s10-26-2026-11-28/device-integration-tests.log`), ABI tests (`work/stage10/s10-26-2026-11-28/display-abi-tests.log`), Swift suites (`work/stage10/s10-26-2026-11-28/swift-focused-tests.log`), scaled smoke (`work/stage10/s10-26-2026-11-28/scaled-smoke.log`). Эти локальные файлы не обещаются в чистом clone; воспроизводимы команды и tracked fixtures.

**Оставшиеся границы.** [ISSUE-672](../KNOWN_ISSUES.md#issue-672-s10-24-отказ-повторного-ftruncate-posix-shm-подтверждён-только-на-одной-версии-macos) не закрыта: повторный `ftruncate` снова отвергнут только на macOS 26.7.1, macOS 14.6.1 не проверялась. История failure UI подтверждается настоящим reader/строками viewer и unit tests, а не новыми визуальными screenshots отказов; live resize и смена монитора не проверены. G4–G5 остаются непринятыми: GOP/guest OS/display-driver задачи не закрываются этим probe, S10-12 test-only BAR slice, S10-16 firmware ConIn или S10-17 isolated bootstrap harness. Этап 10 и ступени 1–2 целиком не принимаются.

### S10-15 bounded profile-16 guest-to-viewer slice — 2026-11-29

- Свободные display-profile ID проверены: 1, 2, 4 и 8 уже используются; 16 не был занят. Добавлен opt-in `OD_DISPLAY_PROFILE_STAGE10_TWO_SCREEN_PROBE_TEST = 16`; ABI v1 structs/statuses и ODFT wire format не менялись. Профиль загружает уже существующий dual-screen freestanding image на board с включённым screen 1. До первого `step` оба screen mode/frame отсутствуют. Один VMHost `ProbeGuestRun` делит общий budget между экранами; host не генерирует и не внедряет кадры.
- Путь теперь доступен как `--profile probe --screens 2`: обычные `FrameTransportWriter` объявляют screen 0 и 1, а обычный viewer `FrameReader` читает оба. Оба guest-produced кадра имеют generation 1; screen 0 — 64×48 / stride 256 / SHA-256 `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2`, screen 1 — 80×60 / stride 320 / SHA-256 `9d7970a72f5c37a0c4035d948b307dacd0b09763717aff81658bec7b0d0eccdb`.
- Проверки 2026-11-29: `cargo fmt --all -- --check` PASS; targeted `cargo test -p od-host --offline stage10_two_screen_probe_profile_starts_empty_and_steps_both_guest_frames` — 1 passed (первый прогон; повтор с `--target-dir target` остановлен во время полной компиляции canonical cache, результат повторного прогона отсутствует). `cargo build -p od-host --offline --target-dir target` и `cargo build -p od-host --offline --release` PASS. `CLANG_MODULE_CACHE_PATH=/private/tmp/open-desktop-s10-15-clang-module-cache swift test --package-path apps --filter DisplayProbeSmokeXCTests` — 6 passed, 0 failures: прежний одноэкранный probe, parser rejection, оба screen goldens, общий budget 73 294 retired / 9 quanta и явная failure при budget 10 000. `python3 tests/system/display_viewer_two_screen_dump_smoke.py apps/.build/debug/open-desktop-display-viewer apps/.build/debug/od-vmhost` — profile 4 и profile 16 paired dump прошли, оба кадра совпали byte-for-byte с goldens. `python3 tests/system/display_end_to_end_smoke.py apps/.build/debug/open-desktop-display-viewer apps/.build/debug/od-vmhost` — process-level low-budget refusal для screen counts 1 и 2 и malformed-argument checks PASS; одноэкранный end-to-end golden smoke PASS. Настоящий AppKit `python3 tests/system/display_viewer_two_screen_window_smoke.py apps/.build/debug/open-desktop-display-viewer apps/.build/debug/od-vmhost probe` — PASS: `ANNOUNCE(0,1)`, два разных native `NSWindow`/`MetalPresenter`, generation-1 fingerprints совпали с golden, auxiliary close оставил primary/reader/VMHost живыми, последующий primary close выполнил cleanup; лог: `window_lifecycle_probe.log` (`work/stage10/s10-15-2026-11-28/window_lifecycle_probe.log`). Не применялись direct observer injection и host-created frames.
- После исправления native close oracle и независимого re-review повторены: этот AppKit probe — PASS с `WILL_CLOSE|screen=1`, `aux_visible=false`, `aux_wrapper_released=true`, живыми primary/reader/VMHost и final `WILL_CLOSE|screen=0`/`TEARDOWN`; `TwoScreenTransportXCTests` — 16/16; `DisplayProbeSmokeXCTests` — 6/6; Python oracle regressions — 5/5. Последние два Swift suite не являются доказательством ручной визуальной приёмки, а AppKit smoke не утверждает, что закрытый native `NSWindow` удаляется из `NSApplication.windows`: это не требуется при ARC.
- Это test-only freestanding guest→ABI→VMHost transport→shared viewer двухоконный срез и прямое evidence исходного S10-15; он не заявляет поддержку гостевой ОС. Гостевая ОС/production driver, CAPS+error, disable/re-enable, reset/re-init и реальная последовательность драйвера остаются follow-up в [ISSUE-764](../KNOWN_ISSUES.md#issue-764).

### S10-15 screen 1 lifecycle guest probe — 2026-11-29

Отдельный opt-in fixture, созданный `tools/build/build_stage10_display_probe.py --width 64 --height 48 --second-screen --screen1-lifecycle --output-dir tests/fixtures/guest/stage10`, исполняется на firmware board. Гость считывает CAPS и останавливается, если бит 3 отсутствует; при наличии бита сохраняет guest-read статус ошибочного commit нулевого размера, затем программирует и рисует screen 1. Host-тест останавливает исполнение на ограниченных instruction checkpoints и сверяет guest-read статусы `SIZE_NOT_SET`, `DISABLED`, `NO_ACTIVE_MODE`, re-enable и успешного doorbell. Он проверяет generation 1 и 2, mode epochs, SHA-256 обоих кадров с `checker_80x60_seed0x204080.raw` (`9d7970a72f5c37a0c4035d948b307dacd0b09763717aff81658bec7b0d0eccdb`) и неизменность основного кадра. Повторно включённый экран не отдаёт кадр до нового doorbell. Это отдельный fixture; profile 16 и его generation-1 viewer smoke не изменены.

Проверены только описанные переходы device через гостевые MMIO-инструкции и host чтение полученных кадров. Реальные гостевые ОС/драйверы, production reset/re-init и product UI/transport для этой расширенной последовательности остаются непроверенными; они перечислены в [ISSUE-764](../KNOWN_ISSUES.md#issue-764) и не меняют принятие исходного S10-15. Независимое ревью `gpt-6.1-sol/high` 2026-11-29 — PASS.

Проверки: `cargo test -p od-machine --offline --lib stage10_display_probe::tests` — 10/10; `python3 -m unittest tools.build.test_build_stage10_display_probe` — 15/15; `cargo check -p od-machine --offline`, `cargo fmt --all -- --check` и `git diff --check` — PASS. Сборка сообщает о двух существующих предупреждениях dead code в `page_walk.rs` и `physical_memory.rs`.

### S10-15 guest reset re-init probe — 2026-11-29

Отдельная fixture создаётся командой `python3 tools/build/build_stage10_display_probe.py --width 64 --height 48 --second-screen --reset-reinit --output-dir tests/fixtures/guest/stage10`. Гость включает и считывает `DRIVER_PROTOCOL = 1`, рисует оба экрана. На instruction checkpoint host вызывает настоящий `DisplayHandle::reset()` того же owner: оба reader возвращают `NoActiveMode`, поколения остаются 1, оба framebuffer содержат прежние bytes, mode counters становятся 2. Затем гость считывает `DRIVER_PROTOCOL = 0`, включает и считывает `1`, вновь задаёт оба режима и перерисовывает кадры; до нового doorbell screen 0 возвращает `NoFrame`. Оба кадра имеют generation 2, mode counter/epoch 3 и те же эталонные байты. Переход screen 1 после reset проверен по `frame_mode_epoch`; `FrameInfo` screen 0 подтверждает mode counter и валидность кадра. Профиль 16 и другие fixtures не изменены.

Проверки: `cargo test -p od-machine --offline --lib stage10_display_probe::tests` — 11/11; `python3 -m unittest tools.build.test_build_stage10_display_probe` — 16/16; `cargo check -p od-machine --offline`, `cargo fmt --all -- --check` и `git diff --check` — PASS. `cargo check` сообщает два предупреждения dead code в `page_walk.rs` и `physical_memory.rs`. Независимое ревью `gpt-6.1-sol/high` 2026-11-29 — PASS. Это headless fixture; reset из `DISABLED`, guest OS/driver и product UI/transport reset не проверялись (ISSUE-764), но это не условие исходного S10-15.

### S10-15 reset из DISABLED — 2026-11-29

Отдельная test-only fixture генерируется командой `python3 tools/build/build_stage10_display_probe.py --width 64 --height 48 --second-screen --reset-reinit --reset-disabled --output-dir tests/fixtures/guest/stage10`. После двух guest кадров гость отключает screen 1; host вызывает `DisplayHandle::reset()` того же owner. Проверены `NoActiveMode`, сохранение framebuffer и generation 1, снятие disabled, guest-read нулевых width/height/format/status и `DRIVER_PROTOCOL = 0`. Гость включает протокол, заново рисует screen 0 (generation 2), повторно отключает screen 1 и получает `FRAME_ERROR = NO_ACTIVE_MODE` на doorbell; generation 1 и backing второго экрана сохраняются. Используется тот же эталонный checker. Остальные fixtures не менялись.

Проверки: `cargo test -p od-machine --offline --lib stage10_display_probe::tests` — 12/12; `python3 -m unittest tools.build.test_build_stage10_display_probe` — 17/17; `cargo check -p od-machine --offline`, `cargo fmt --all -- --check` и `git diff --check` — PASS. `cargo check` сообщает два предупреждения dead code в `page_walk.rs` и `physical_memory.rs`. Независимое ревью `gpt-6.1-sol/high` 2026-11-29 — PASS. Это headless probe: guest OS/driver и product UI/transport reset не проверены (ISSUE-764); исходное S10-15 этим не расширяется.

<a id="s10-18-video"></a>
### S10-18 и зависимости S10-23 без гостевой ОС, 25 декабря 2026 года

Ветка `video` от `7e87c0a`, Apple Silicon, macOS 26.7.4. В `315c80a`
уточнено [соответствие GOP](../specs/DISPLAY_DEVICE.md#11-соответствие-uefi-gop).
Собственная прошивка [S7-15](STAGE_7_REPORT.md#s7-15--gop-на-основном-дисплее)
уже предоставляет GOP. Воспроизведена [проверка gop и ebs](../testing/DISPLAY.md#s10-18-gop-и-сохранение-framebuffer-после-exitbootservices)
с чистой сборкой release runner и тестовой прошивки. Каждый сценарий
прошёл пять раз, включая сверку COM1 и результатов runner.

| Приложение | Итог | Проверка изображения |
|---|---|---|
| `gop` | Останов 0x21, detail 0, 7 678 745 инструкций, 3046 квантов | 640×480, stride 2560, generation 15, mode_change_count 4. Во всех пяти сравнениях `bars` нет отличий из 307 200 пикселей при допуске 0 |
| `ebs` | Halted, 6 529 638 инструкций, 2889 квантов | Контрольный пиксель прочитан после ExitBootServices. Это проверка физической доступности framebuffer |

SHA-256 последнего кадра GOP из 1 228 800 байт —
`d55dc0933410a97cfb907717b9af05c64268771da6b1897f69bda751da1bc714`.
Независимое ревью описания и методики `gpt-6.1-sol/high` прошло.
Связь с PCI позднее проверена [на плате с двумя NVMe](#s10-22-pci-boot). Обнаружение устройства стандартным
перечислением ОС не проверялось.

Повторены локальные проверки S10-12…15. В командах ниже допускается
отдельный `CARGO_TARGET_DIR` для тестов Rust. Перед сборкой Swift вернуть
обычный каталог артефактов `od-host`.

```sh
cargo test -p od-machine --offline --lib display_device::tests
cargo test -p od-machine --offline --test display_device
cargo test -p od-machine --offline --lib stage10_display_probe::tests
cargo test -p od-machine --offline --lib display_pci_
cargo build -p od-host --offline
swift build --package-path apps
viewer=apps/.build/debug/open-desktop-display-viewer
vmhost=apps/.build/debug/od-vmhost
python3 tests/system/cursor_overlay_smoke.py "$viewer" "$vmhost"
python3 tests/system/display_viewer_scaled_smoke.py "$viewer" "$vmhost"
python3 tests/system/display_viewer_two_screen_dump_smoke.py "$viewer" "$vmhost"
```

Прошли соответственно 50, 11, 12 и 2 теста, обе сборки и все три проверки
без окна. В последней совпали оба эталона. Результаты относятся к модели,
гостевому probe и показу в offscreen Metal. Реальная ОС не запускалась.
Не проверялись установка Windows, WDK, системный курсор и изменение режима
из приложения через установленный драйвер. Для S10-20 нужны S8-24 и
S10-18, для S10-22 — также перечисление устройства и сама реализация
KMDOD, для S10-23 — полный путь драйвера и окон. Ограничение
[ISSUE-764](../KNOWN_ISSUES.md#issue-764) сохраняется.

Дополнительно `python3 tests/system/display_end_to_end_smoke.py --repeat 5`
прошёл пять раз. Кадр 64×48 гостевого probe совпал с эталоном во всех
3072 пикселях каждого запуска. `python3 tests/system/display_failure_smoke.py`
прошёл во всех 12 случаях, включая задержку чтения, смену режима и
переполнение уведомлений. Эти проверки относятся к существующему
транспорту кадров.

<a id="s10-30-34-video"></a>
### S10-30…34. Проекты контрактов и плана, 25 декабря 2026 года

- **S10-30.** [Два тестовых приложения](../specs/GRAPHICS_ACCELERATION_SCOPE.md)
  закреплены редакцией, по описаниям и спискам запросов проверены API и
  нижний уровень. Расчёт по ориентированным площадям на удвоенных
  целочисленных координатах даёт 60 000 центров внутри треугольника,
  420 000 снаружи, на границе 0. Это проверка эталона.
- **S10-31.** Для [графической очереди](../../protocols/guest/GRAPHICS_PROTOCOL_V1.md)
  проверены выравнивание и уникальность смещений, границы IMAGE,
  нумерация восьми операций и 17 кодов, преобразование каналов в примере
  CLEAR и верхняя граница суммарного объёма данных объектов.
- **S10-32.** В [контракте трансляции](../specs/SHADER_TRANSLATION.md)
  сверены редакция формата, ограничения операций, привязки ресурсов,
  собственный IR и интерфейс системного компилятора. Получение реальных
  токенов UMD остаётся открытым. [Проверка в S10B](#s10b-lab) использует
  собственные тестовые шейдеры.
- **S10-33.** В [контракте восстановления](../specs/GRAPHICS_SYNC_AND_RECOVERY.md)
  разобраны нормальный исход, отказ выделения, потеря устройства, позднее
  завершение, тайм-аут и повторное открытие. Это анализ переходов без
  инъекции ошибок в GPU.
- **S10-34.** В [плане 10B](../plans/STAGE_10B.md) проверены десять задач,
  совпадение заголовков с таблицей, топологический порядок, отсутствие
  циклов, пять полей в каждой задаче и существование путей. Ссылки из
  дорожной карты и карты проекта разрешаются. `python3 tools/check_layout.py`
  прошёл до и после изменений, 59 каталогов, 9 библиотек, 14 областей
  инструкций. Проверены новые локальные Markdown-ссылки и `git diff --check`.

Независимое архитектурное ревью `gpt-6.1-sol/high` по каждой задаче прошло.
Исправлены два замечания P1. Восстановление проверяет собственный клиент,
так как выбранные приложения не пересоздают устройство при сбое.
[Архитектура, §8](../ARCHITECTURE.md#8-гостевые-компоненты-и-графика)
разделяет действующий показ в UI и предложение об исполнении команд
в VMHost каждой машины. Оба исправления прошли повторное ревью.

<a id="s10b-lab"></a>
### S10B. Лабораторная проверка без Windows, 25 декабря 2026 года

По отдельному поручению разрешены изолированные эксперименты с кодом и
тестами на macOS до выполнения входных условий [этапа 10B](../plans/STAGE_10B.md).
Модель устройства и очередь принадлежат `od-machine`, системная часть
работает в пределах одной машины. Лабораторный клиент пишет в регистры
v1, задаёт размер и цвет для A, передаёт вершины и программы для B.
В проверках сопоставляются коды приёма и завершения, событие GPU,
поколение дисплея и точные пиксели BGRX. Отдельно проверяются отказы,
потеря уведомлений, тайм-ауты и освобождение ресурсов.
Продуктовая плата, Windows, WDDM, объявление feature level и приёмка
B1–B5 остаются за границами этой проверки.

**Входные условия S10B-00 на базе `fec6ea5`.** Статус `blocked` для
штатной машины. Сверка с [§1](../plans/STAGE_10B.md#1-входные-условия-и-границы)
даёт следующие результаты.

| Условие | Что можно воспроизвести | Чего не хватает |
|---|---|---|
| Дисплей | [Проверки перед S10-23](#s10-18-video), кадры probe и отказы транспорта | S10-23 и S10-40/41 с гостевой ОС, режимами, курсором, двумя экранами и обычным дисплеем при недоступном ускорении |
| ОС и драйверы | [План этапа 8](../plans/STAGE_8.md), [ISSUE-764](../KNOWN_ISSUES.md#issue-764) | Приёмка Windows, воспроизводимая установка и загрузка подписанных драйверов, фактическая трасса DDI и композиции A/B |
| G6 | [Ревью S10-30…34](#s10-30-34-video) и [граница backend](../ARCHITECTURE.md#8-гостевые-компоненты-и-графика) | Принятый профиль и сверка с реальными токенами UMD |
| Ресурс | [Карта без ОС](../specs/VIRTUAL_BOARD.md#изолированный-стенд-s10b), прямое назначение инициатору стенда | Согласованный ID, перечисление и выдача ресурса KMD в штатной машине |

**Проверка очереди S10B-01.** В `od-machine` инициатор теста работает
через `MachineBus`. В заданиях нет системных объектов. Ответ привязан к
экземпляру, эпохе и номеру запроса. Подмена ключа при одинаковых номерах
и эпохах двух экземпляров проверяется отдельно. Сроки 4999/5000 мс для
команды и 1999/2000 мс для сброса проверяются продвижением часов.
В `f2bca3b` проходят все 14 тестов очереди. Независимое ревью
`gpt-6.1-sol/high` после исправлений прошло. Проверены отказ выдавать уже
просроченную работу, запрет завершения до её получения, очистка IMAGE при
исчерпанной эпохе, пределы счётчиков, приоритет ошибок, первый FAULT,
потеря при EMPTY, PENDING и DONE и необратимость DISABLED.
Данные для имитации ответа в unit-тесте заданы самим тестом. Это позволяет
проверить доступ к IMAGE без зависимости от драйвера GPU.

Повторно без включения устройства в плату прошли 11 интеграционных и
50 локальных тестов дисплея и 12 тестов `stage10_display_probe` по
[методике проверок перед S10-23](#s10-18-video). Проверена сборка
`cargo check --workspace --all-targets --offline`. Отдельная
[проверка требований FL 10_0](../specs/GRAPHICS_ACCELERATION_SCOPE.md#fl10-audit)
прошла ревью Sol high. Воспроизводимый пробел профиля зарегистрирован в
[ISSUE-900](../KNOWN_ISSUES.md#issue-900).

**Metal и граница IMAGE, S10B-02.** Реальная проверка на Apple M3 Max
(arm64, macOS 26.7.4, SDK 27.3, rustc 1.99.0 и Swift 6.4.4, debug)
по [инструкции стенда](../testing/DISPLAY.md#s10b-lab). Первая матрица
пройдена с `--vmhost` и отдельной сборкой. Повтор с `--build` в чистых
временных каталогах дал тот же результат. Выполнялся подписанный ad-hoc
процесс `od-vmhost` с Hardened Runtime и разрешением JIT. Инициатор —
host-код. Входы в очередь переданы по MMIO в экземпляре `MachineBus`.

| Размер | RGB | Длина BGRX | Различий с эталоном |
|---|---|---|---|
| 1×1 | 191970 | 4 | 0 |
| 799×599 | d83a21 | 1 914 404 | 0 |
| 800×600 | 21a7e4 | 1 920 000 | 0 |
| 800×600 | 191970 | 1 920 000 | 0 |

Для всех четырёх случаев в эпохе 1 приняты команды 1…6. Проверены
обнуление после создания, точное повторное чтение и шесть ACK. После
каждого ACK всё окно IMAGE читается как нули. Последний сигнал GPU
равен 5, освобождение TARGET в команде 6 выполняется на CPU.
SHA-256 эталона A с X = 0 —
`f31dfd6da2c9a982313e3c0ae10850c72e79c1bc5e767091a3fa08dd26bdeb6e`.
Некорректные аргументы отвергнуты с кодом 64, проверены отсутствие отчёта
об успехе и выходного кадра. Штатный VMHost отвергает лабораторную команду.

В `a10eb58` после ревью `gpt-6.1-sol/high` устранён отказ TARGET
при пропусках значений события. Повторное ревью прошло. Три проверки
ошибок и повторного создания прошли, включая инъекцию NO_MEMORY
на этапе выделения текстуры, сигналы 2 и 3, DESTROY на CPU,
повторные сигналы 5 и 6 и чтение нулей из новой текстуры.
Потеря backend и позднее завершение здесь воспроизведены на модели.

**Проверка переноса к дисплею по S10B-03/04.** После успешного PRESENT
проверены перенос IMAGE через x86-обращения к шине в обычный framebuffer и
публикация через doorbell. Инициатор — тестовый клиент под управлением
host. Вход — ключ PRESENT, исходный режим и данные IMAGE. Выход — отдельно
статус команды, результат публикации и пиксели поколения `DisplayHandle`.
В `6247ea5` прошли пять тестов переноса и независимое ревью Sol high.
В тестовом процессе хоста интерпретатор выполняет две команды MOV на
пиксель с прямой адресацией через шину. Циклом, адресами и регистрами
управляет тест. На неоднородном кадре 3×2 и результате Metal A 800×600
совпали все байты первого опубликованного поколения. В `db45a2c` на
одном устройстве проверены три последовательных кадра 800×600. Команды
PRESENT 3, 4 и 6 дали поколения 1, 2 и 3 с цветами `191970`, `191970`
и `21a7e4`. После ACK 6 запрос 7 с ненулевым резервным аргументом A
получил BAD_ARGUMENT. Остались LAST = 6, пустой слот, поколение 3 и
все 1 920 000 байт предыдущего кадра. При смене эпохи,
повторном утверждении режима тех же размеров, чужом устройстве,
устаревшем номере или неуспешном PRESENT новое поколение не публикуется.
Этот тест заканчивается на `DisplayHandle`. Передача через ODFT
проверяется отдельно ниже. Таблицы страниц гостя, самостоятельный
клиент, установленный драйвер, композиция рабочего стола и окно macOS
остаются за пределами опыта. B1 открыт.

**Эксперимент B, S10B-05/06.** Использованы собственные тестовые
программы по [описанию SM 4.0](../specs/SHADER_TRANSLATION.md). В
`8a3e0d6` независимое ревью `gpt-6.1-sol/high` подтвердило исправления
для CUSTOMDATA и ненулевого резерва версии. Прошли 16 проверок токенов,
IR, генератора MSL и входных вершин. В контрольных векторах отдельно
заданы слова входа, чтобы не повторять ошибки сборщика программы.
В `0c5533c` добавлена отдельная функция `snapshot_input` в `od-machine`.
Три новых теста и повторный прогон ревьюером Sol high прошли. Проверены
ограничения адреса, длины, типа и границ одного региона RAM. Клиент теста
владеет шиной единолично. Конкурентных vCPU, DMA и иных указателей на
память нет. В этом первом тесте копирование вызывается отдельно от
приёма команды. В очереди A
операции 2…4 и 6 по-прежнему возвращают UNSUPPORTED.

В `90e30c0` прошли четыре теста сцены B. На Apple M3 Max один из них
получает из этих копий программы обеих стадий и 36 байт вершин. После
стирания исходных данных в RAM тест переводит программы в MSL и выполняет
отрисовку на GPU. С независимым целочисленным
эталоном совпали все 480 000 пикселей B, в том числе 60 000 жёлтых и
420 000 фоновых. Проверены повтор без перекомпиляции, другой цвет и фон,
порядок вершин, отсечение, смена лицевой стороны, разные входные токены
при одинаковом MSL и принудительные коллизии ключей кеша. Для B это
отдельная сессия Metal внутри теста Rust без MMIO DRAW, PRESENT и показа.
Нет свидетельств по реальным токенам UMD и DDI.

**Отказы S10B-07.** В опыте B после прогрева по очереди подавлялись
уведомления CPU о завершении и событии. Применённая маска фиксировалась
после отправки буфера на GPU. После тайм-аута старая сессия отклоняет
запрос с DEVICE_LOST, а новая снова выдаёт точный кадр с событием 1.
Во второй открытой сессии кадр с красным треугольником остался точным,
событие выросло с 1 до 2 без повторного создания функций и pipeline.
Это две сессии в одном процессе. Одновременная работа двух VM,
реальная потеря GPU и полная матрица восстановления не проверены.

При инкрементальной сборке после переименования объектного файла в
архиве оставался старый мост, что приводило к аварийному завершению при
инъекции отказа. Сборка теперь заново создаёт каждый собственный архив.
В том же каталоге проверены по одному объектному файлу в каждом архиве
и успешный запуск тестов с ними.

Повторное ревью S10B-06/07 `gpt-6.1-sol/high` прошло после исправлений.
Проверены обе ориентации треугольника, диагностика ошибок компиляции,
очистка кеша при потере сессии на всех терминальных выходах, регистрация
инъекции после отправки на GPU и независимость второй сессии.

**Итог лабораторного прогона на `db45a2c`.** По [методике стенда](../testing/DISPLAY.md#s10b-lab)
пройдены 17 тестов `od-machine` и 28 тестов `od-host` с `graphics-lab`,
а также 73 проверки обычного дисплея без флага. Прошли `cargo fmt --all -- --check`
и `cargo check --workspace --all-targets --offline` в штатной конфигурации,
проверка workspace повторена с `--features od-host/graphics-lab`. Проверены
структура проекта, ссылки и граф зависимостей задач. Повторное ревью
`gpt-6.1-sol/high` для трёх поколений и отчёта прошло без замечаний.
Подтверждения B1–B5 и оценка производительности в этот прогон не входят.

#### Проверка S10B-05/06 через общую очередь

На базе `484a512` входы B копировались отдельным вызовом. В `19d0c30`
владелец машины с программируемым профилем лаборатории
принимает операции создания ресурсов через MMIO, до возврата из
SUBMIT проверяет GPA и копирует вход. Исполнитель получает только
собственные данные с ключом запроса. В тесте ошибка адреса оставила
LAST прежним. Ошибка содержимого после приёма дала DONE с кодом
отказа без публикации ресурса. Исходные байты перезаписаны до
выдачи работы исполнителю. Компиляция и исполнение проходят вне MMIO.

На стороне `od-host` в `961960c` подключены общий компилятор, кеши и
исполнение DRAW с загрузкой содержимого TARGET. Собственный транслятор
использует проверенные токены каждого шейдера. ID служат для проверки
привязок, сравнение содержимого учитывает байты токенов и MSL.
Проверки на модели и в реальном Metal различаются. В первом наборе
ответ исполнителя задаёт тест. Во втором результат приходит от Metal.

При первом сравнении кадра тест ошибочно передал эталону BGRX вместо
RGBA. На фактических байтах первого поколения выполнена дополнительная
независимая проверка по строкам. Для пикселя с индексом `(x,y)` внутри
треугольника должны выполняться оба неравенства
`y < 450` и `3 × abs(2x + 1 − 800) < 2 × (2y + 1 − 300)`.
Все 60 000 жёлтых и 420 000 тёмно-синих пикселей совпали. SHA-256
1 920 000 байт BGRX с X = 0 равен
`a07b22ac81d4d3592dc4ab673b1a766fc19d184482eb937f2483a2f743c6dfd5`.
После исправления аргументов повторный тест по ориентированным
площадям также прошёл. Пиксели получены после копирования через x86
и публикации в обычном дисплее. Номера команд относятся к одной эпохе.

С `graphics-lab` прошли 21 тест модели, включая невозможность загрузки
входа через shared MMIO и повторное использование ID после смены эпохи.
Вторая проверка исключает старые привязки после RESET. Независимый
ревьюер `gpt-6.1-sol/high` повторил 21 тест модели и 23 теста шины.
Штатные 23 теста шины прошли также без флага. Условие эксклюзивной
записи не переносится на маршруты JIT, SMP или DMA. Дополнительно
повторно прошли 73 проверки обычного дисплея.

В отдельном тесте некорректные координаты вершин и неверная длина
внутри программы VS привели к BAD_ARGUMENT и MALFORMED. Исправленные
данные приняты после ACK со следующими ID. Внутренняя инъекция ошибочного
MSL вернула ошибку компилятора, после чего корректная программа для той
же стадии успешно создана. Входы через очередь не содержат MSL.

В `19d0c30` все 30 тестов `graphics_lab::` библиотеки `od-host` прошли.
После DRAW №6 проверены удаление буфера вершин, отклонение старого ID
и отсечение треугольника с обратным порядком вершин в DRAW №9.
PRESENT №10 и №14 дали два одинаковых изображения последовательно,
второе после удаления входов. Некорректная команда №15 кадра не создала.
По замечанию Sol high отсчёт срока перенесён на SUBMIT. Время подготовки
на CPU, компиляции и чтения результата входит в срок до публикации.
Просрочку до выдачи проверили управляемыми часами. Повторное ревью
`gpt-6.1-sol/high` пройдено без новых замечаний.

#### Проверка передачи кадра в Metal через ODFT

В `bbe7d9e` при каждом из двух запусков `graphics-lab` подписанный VMHost
с Hardened Runtime и разрешением JIT создавал свою машину. Инициатор
на стороне host задавал MMIO и управлял переносом IMAGE через x86.
Из опубликованного поколения обычного дисплея VMHost заполнил слот
[ODFT](../../protocols/control/FRAME_TRANSPORT_V1.md) через закрытый
интерфейс чтения. Транспорт и его формат остались прежними. На Apple
M3 Max viewer вывел кадр в текстуру 1:1 через `MetalPresenter`. Python
сверил каждый байт с [независимым эталоном](../testing/DISPLAY.md#s10b-lab).

| Профиль | Эпоха | DRAW | PRESENT | Событие | Ревизия режима | Поколение | Отличий из 1 920 000 байт |
|---|---|---|---|---|---|---|---|
| `graphics-a` | 1 | нет | 3 | 3 | 1 | 1 | 0 |
| `graphics-b` | 1 | 6 | 7 | 7 | 1 | 1 | 0 |

В обоих запусках VMHost и viewer согласились по ревизии и поколению,
чтение и публикация успешны, VMHost завершился с кодом 0. Проверены
отказ для двух экранов без дампа и тайм-аут 5 с при незавершённом HELLO
с открытым соединением. В последнем случае процесс сообщил об ошибке
канала и завершился без отчёта об успехе. В обычной сборке VMHost и
viewer отвергли оба профиля при разборе аргументов. Во всех четырёх
смешанных запусках, когда лабораторным был только один из двух бинарников,
дамп не создан. Дополнительно прошли 34 штатных теста ABI дисплея в
`od-host`. Внеэкранный дамп не подтверждает появления кадра в окне
или композиции рабочего стола гостя.

Владелец выполняет ACK для PRESENT после подтверждения публикации
дисплея и освобождает ресурсы ещё до чтения ODFT. Три теста закрытого
интерфейса прошли. Среди них неверные версия и размер заголовка,
короткий буфер, пересечение указателей внутри кадра и однократная
выдача после исправления параметров. По замечанию Sol high устранена
зависимость теста от расположения буферов в стеке. Повторные ревью
Rust, Swift и Python завершены без открытых замечаний. Чистая сборка
через `graphics_lab_smoke.py --build` подтвердила оба профиля и все
четыре исходных изображения CLI.

#### Проверки S10B-07

В `37dde31` завершение командного буфера регистрируется независимо от
доставки уведомлений его владельцу. Состояние принадлежит конкретному
контексту. Командный буфер удерживает ресурсы до вызова обработчика
даже при выходе владельца по тайм-ауту. В промежуточной рабочей
сборке с этим изменением и ещё не зафиксированным владельцем ODFT
прошёл 31 тест `od-host` по фильтру `graphics_lab::`. Независимое
ревью моста Metal `gpt-6.1-sol/high` пройдено. Подтверждение
относится к завершению команды GPU. Прекращение работы компилятора на
CPU или всех асинхронных обработчиков из него не следует.

**Изоляция двух процессов.** В `4deb114` два подписанных VMHost стенда
опубликовали A и B через свои соединения ODFT. Сначала проверен выход
A при открытой B, затем выход B при открытой A. В обоих случаях
второй процесс оставался жив и соединение сохранялось. При новом
чтении его разделяемой памяти с проверкой seqlock остались прежние
поколение, ревизия режима и все 1 920 000 байт кадра. Завершение
обоих процессов штатное. Для обычного профиля прошли
`display_transport_smoke.py`, `display_end_to_end_smoke.py --repeat 1`
и `display_failure_smoke.py`. Пройдено ревью Sol high и повторение с
`graphics_lab_isolation_smoke.py --build`. Тест ограничен одним
поколением на процесс, без гостевой ОС.

**Восстановление на GPU в `0be35f5`.** В одном процессе работают
две отдельные шины с графическими устройствами, обычными дисплеями
и контекстами Metal. В каждой сцене A и B эталон сверяется с целым
кадром дисплея после переноса через x86. Устройства открыты одновременно,
команды выполняются последовательно. В первом экземпляре потеря
уведомления об исполнении PRESENT №9 привела к TIMEOUT. GPU завершил
работу. Клиент подтвердил ошибку, выполнил RESET и открыл новую эпоху
на той же шине. Старый контекст освобождён до создания нового.
Новое событие начиналось с 0. Прежний кадр B поколения 2 пережил
сброс. A и B опубликованы заново, затем B повторён с поколением 5.
Запоздалое завершение старой эпохи не изменило ожидающий PRESENT
с тем же №9. После уничтожения первого экземпляра второй исполнил
DRAW №9 и PRESENT №10, с точным кадром B и без пересоздания контекста.

Для потери уведомления о событии на CPU выполнен CLEAR №4. Сигнал
GPU достиг 4. Тестовые пропуски уведомлений используют сокращённое
ожидание 50 мс, штатный срок команды в модели составляет 5000 мс.
Для проверки срока RESET отдельно задержана видимость подтверждения
уже завершённой работы. Использовались управляемые часы владельца.

| Состояние проверки | Наблюдение |
|---|---|
| Подтверждение скрыто до 1999 мс | RESETTING, прежние контекст и событие, число созданий не меняется |
| Подтверждение доступно на 1999 мс | OFF, за время опыта создано два контекста, значение нового события 0 |
| Во втором RESET видимость задержана до 2000 мс | DISABLED, повторный сброс не продлил срок, число созданий осталось равным двум |
| Подтверждение после срока | Ускорение остаётся отключённым, кадр A поколения 1 сохранился |

После замечания Sol high добавлены обязательная попытка восстановления
до получения подтверждения и подсчёт созданных контекстов. Повторное
ревью пройдено. Физическое зависание GPU и задержка компилятора
не воспроизводились. В этом опыте не проверялись все точки отказа
выделения памяти в совокупности, сценарии гостевого клиента и две
загруженные VM. Результаты более поздних проверок гостя и отказов
выделения приведены [ниже](#s10b-recovery).

#### Итог прогона на `0be35f5`

На macOS с Apple M3 Max по [методике стенда](../testing/DISPLAY.md#s10b-lab)
прошли следующие группы тестов. Строка для шины отражает два прогона
одних и тех же тестов с разными параметрами сборки.

| Компонент | Проверки | Прошло |
|---|---|---|
| `od-machine` | Модель `graphics_lab::` | 21 |
| `od-machine` | `bus::tests::` с флагом и без него | 23 + 23 |
| `od-machine` | Интеграционные и локальные тесты дисплея, гостевой probe | 11 + 50 + 12 |
| `od-host` | Штатные `display::tests::` без лабораторного профиля | 34 |
| `od-host` | `graphics_lab::` с реальным Metal, включая закрытый ABI и RESET | 35 |

Итого 209 успешных выполнений тестов Rust. Дополнительно прошли обе
чистые сборки системных тестов с `--build`, отрицательный контроль
обычной сборки и проверки транспорта. Для workspace прошли
`cargo fmt --all -- --check` и `cargo check --workspace --all-targets --offline`
с обычными параметрами и с `--features od-host/graphics-lab` для
`cargo check`. Оба файла Objective-C прошли `clang -Wall -Wextra -Werror`.
Итоговое ревью `gpt-6.1-sol/high` пройдено. Открытых замечаний к
лабораторному коду не осталось. B1–B5 не принимались, сравнение
производительности не проводилось.

#### Программа x86-64 для S10B-03 и S10B-06

В `8445e06` добавлены [программа и манифест](../../tests/fixtures/guest/stage10/README.md)
для [отдельной карты](../specs/VIRTUAL_BOARD.md#изолированный-стенд-s10b).
Один файл содержит код для обеих сцен. Цвет очистки передаётся через
регистр, а вершины и шейдеры находятся в отдельных областях памяти.
Код сам задаёт режим, согласует версию графического устройства и отправляет
команды через MMIO. До подтверждения PRESENT он копирует 480 000 слов
инструкцией `REP MOVSD` и проверяет режим и результат. После записи
doorbell клиент сверяет STATUS и обе половины счётчика поколения.
Успешному HLT предшествует подтверждённое удаление всех объектов.

Проверка обоих генераторов выявила устаревший тест S10-08. В `514981e`
он приведён в соответствие с сохранённым образом handoff minor 19.
Генерация minor 17 продолжает проверяться в памяти. Прежние образы
дисплея и загрузчик не менялись. Прошёл 21 тест Python, повторный
запуск генератора в отдельный каталог дал побайтовое совпадение кода
и манифеста. Sol high независимо принял обе правки. Эти проверки
устанавливают воспроизводимость входа. Результаты исполнения приводятся
отдельно.

#### Проверка окна macOS, `20478a5`

Для [оконного запуска](../testing/DISPLAY.md#s10b-lab) реализован отдельный
режим чтения drawable в том же окне AppKit. Сначала viewer дожидается первого
поколения ODFT и прекращает чтение новых кадров. После появления видимого
окна presenter ставит рендер, копирование в разделяемый буфер и показ
в один command buffer. Дамп записывается после проверки обоих уведомлений,
времени показа и кода завершения VMHost. По замечанию Sol high время
повторно сверяется при получении результата. Это исключает ложный успех
после истечения срока между срабатываниями таймера. Повторное ревью пройдено.

При заблокированном экране macOS в диагностическом запуске A получены
завершение GPU и `presentedTime = 0`. В варианте с ожиданием видимости
выполнены две отрицательные проверки с подписанным VMHost. Для A и B
наблюдались `generation = 1`, `mode_change_count = 1`, затем
`occlusion_visible = false`. Viewer завершился с ошибкой по сроку
ожидания, в обоих случаях без файла и без строки успешного показа.

В лабораторной сборке прошли три теста порядка уведомлений и нулевого
времени, а также проверки изменения размера окна и скрытия курсора.
В обычной сборке повторены обе штатные проверки. Положительный показ
подтверждён в [последующем опыте](#s10b-window).

#### Гостевой инициатор и ODFT

В изолированной машине клиент стартует без ОС в Long64, CPL0.
`od-isa` исполняет программу вплоть до HLT. Исполнитель не подставляет
координаты пикселей и не продвигает RIP за гостя. После выхода из
обработчика MMIO владелец шины получает задание с отметкой времени
SUBMIT и вызывает Metal. Перед doorbell контроллер проверяет ключ
успешного PRESENT, неизменность режима и поколения, соответствие чтений
IMAGE записям в framebuffer. После HLT проверяются освобождение слота,
LAST, недоступность IMAGE и опубликованный кадр.

В чистой сборке `graphics_lab_smoke.py --build` подписанный VMHost
передал кадры viewer через тот же ODFT. Для каждого профиля выполнено
независимое сравнение 1 920 000 байт внеэкранного дампа. A покрыта
цветом `191970`. В B совпали 60 000 жёлтых пикселей и 420 000 фоновых.

| Профиль | Инициатор | Шаги интерпретатора в программе | Продолжения REP | DRAW | PRESENT | Различия в байтах |
|---|---|---|---|---|---|---|
| `graphics-a` | Хост | — | — | — | 3 | 0 |
| `graphics-b` | Хост | — | — | 6 | 7 | 0 |
| `graphics-x86-a` | Гостевой код | 887 | 468 | — | 3 | 0 |
| `graphics-x86-b` | Гостевой код | 1391 | 468 | 6 | 7 | 0 |

В двух последних строках трасса `OD_GRAPHICS_X86` подтверждает код
HLT 0 и 480 000 перенесённых слов. В каждой сцене эпоха, ревизия режима
и поколение равны 1. Числа шагов отражают выполнение программы с
возобновлением REP, они не являются числом завершённых инструкций или
оценкой производительности.

Проверены все четыре порядка остановки пар VMHost, с запуском сначала
A и сначала B для обоих инициаторов. После закрытия первого соединения
слот второго процесса побайтово сохранился. Обычные сборки отклоняют
все четыре профиля, смешанные пары не записывают дамп. При неполном
HELLO для обоих x86-профилей программа гостя успевает завершиться.
VMHost заканчивает ожидание по тайм-ауту без подтверждения публикации
в ODFT. Успех гостя и доставка viewer проверяются по разным событиям.

В оконном варианте все четыре профиля дошли до ожидания видимости,
завершились отказом и не создали дамп в заблокированной сессии.
[Повторный прогон](#s10b-window) в активной сессии состоялся 26 декабря.
Гостевой драйвер, UMD, исходные приложения и уровень Direct3D этим
стендом не проверяются.

#### Проверка контроллера и интеграции на `b27eab5`

Для A дополнительно проверен цвет `21a7e4` через тот же регистр гостя.
Повреждённая структура PS привела к DONE с MALFORMED, клиент подтвердил
ошибку и остановился с кодом `0x20c`. Слот освободился, LAST остался
равным 5. Отдельно проверены ненулевой код HLT и исчерпание бюджета.

По замечанию Sol high контроллер проверяет начало и конец обеих областей,
последовательность обращений и равенство каждого прочитанного и записанного
слова. При сдвиге начального адреса framebuffer на четыре байта в копии
программы подтверждён отказ без нового кадра. Проверены смена разрешения,
повторный MODE_COMMIT с теми же размерами после 1024 записей, а также
сброс очереди во время PRESENT и после 1024 слов переноса. В последнем
случае контроллер обнаружил смену эпохи на границе кванта REP. Во всех
этих случаях поколение дисплея осталось равным 0.

По [методике стенда](../testing/DISPLAY.md#s10b-lab) прошли 220 выполнений
тестов Rust. В `od-machine` это 21 тест очереди, 23 + 23 проверки шины
с флагом и без него и 11 + 50 + 12 проверок дисплея и гостевого probe.
В `od-host` прошли 34 штатные проверки ABI и 46 тестов графического
стенда. Форматирование и обе конфигурации проверки workspace прошли.
Помимо тестов генератора и Swift, описанных выше, повторены проверки
обычного дисплея, транспорта и отказов. Независимое ревью
`gpt-6.1-sol/high` пройдено после исправления замечаний к сроку
оконного теста и полноте переноса. Штатная приёмка B1–B5 остаётся
открытой. Измерения производительности не проводились.

<a id="s10b-recovery"></a>
#### S10B-07. Гостевая программа после сброса и ошибки выделения

В `c7e8398` обновлена [гостевая программа](../../tests/fixtures/guest/stage10/README.md).
Теперь она фиксирует эпоху перед OPEN и проверяет следующий номер кадра
с учётом обеих половин 64-битного счётчика. Файлы из временного каталога
побайтно совпали с сохранёнными. Прошли 22 теста генераторов.
Для первого кадра при запуске через владельца стенда трасса
`OD_GRAPHICS_X86` показала 885 шагов в A и 1375 в B. Обе программы
перенесли по 480 000 слов, с 468 продолжениями REP и кодом HLT 0.
Исторические результаты на `b27eab5` выше относятся к прежнему образу.

В `6a31685` для VERTICES, VS и PS проверен однократный отказ при
выделении копии входа из RAM. Ошибки размера и адреса не расходовали
однократный отказ. На корректном входе SUBMIT вернул NO_MEMORY
до приёма команды. Слот остался пустым, LAST не изменился. Прошли
повтор с тем же номером, ACK и удаление ресурса. Повторный DESTROY
вернул BAD_OBJECT, LAST остался равен 2. Во втором экземпляре запрос
прошёл без ошибки. После ревью отчёта тест дополнен реальным повторным
созданием каждого типа входа через SUBMIT в той же эпохе. Для нового
ID 3 проверены тип ресурса, совпадение всех входных байтов, завершение
команды и освобождение слота через ACK.

В `404d441` модель приняла TARGET на отметке 1000 мс. Успех на отметке 5999 мс
дал DONE/OK. Команда CLEAR, принятая тогда же, оставалась в PENDING
через 4999 мс и перешла в DONE/TIMEOUT через 5000 мс. После ACK
второе подтверждение вернуло BAD_STATE. Поздний ответ отвергнут
до сброса и во время исполнения CLEAR с тем же номером 2 в новой
эпохе. Эта команда успешно завершилась. Отдельный внешний сброс при
непрочитанном результате PRESENT немедленно скрыл IMAGE. После сброса
и OPEN принята и выполнена новая команда. Значения времени здесь
заданы тестом.

В `b0b4ed7` отказ в выделении буфера для VERTICES или PRESENT
происходит после приёма команды и до отправки на GPU. Для этого
один вызов выделения в выбранном контексте возвращает `nil`.
Исполняется общая ветка обработки ошибки. В обоих случаях получены
READY и DONE/NO_MEMORY без продвижения события. Следующий SUBMIT
вернул BUSY до ACK. В случае VERTICES второй контекст успешно загрузил
данные. В первом сохранилась поверхность, прошли CLEAR и загрузка
с новым ID. Для PRESENT подтверждена сохранность показанного кадра.
После повтора с номером 5 в поколении 2 совпали все пиксели до и
после ACK. Истощение физической памяти системы не моделировалось.

В шести отдельных испытаниях на Apple M3 Max один экземпляр машины
и одни часы обслуживали оба запуска x86. Каждый опыт начинался
в OFF. После первого кадра контроллер на хосте готовил промежуточную
поверхность и вызывал `signal_loss`. В EMPTY не появилось завершения,
в PENDING команда завершилась с DEVICE_LOST. В DONE успешный PRESENT
сохранил все байты IMAGE до ACK. RESET при занятом слоте возвращал
BUSY. До пересоздания проверены первый FAULT, запрет SUBMIT и прежний
кадр. После освобождения старого контекста владелец создал новый
с нулевым событием. Устройство отклонило старый EXPECT.

Программа x86 сама повторила OPEN, создание ресурсов, отрисовку
и перенос кадра. В A и B эпоха, ревизия режима и поколение дисплея
изменились с 1 на 2. Номер PRESENT в обеих эпохах составил 3 для A
и 7 для B. Фон сменился с `191970` на `287ad0`. Проверены все пиксели,
включая 60 000 жёлтых в B. При первом прогоне сравнение выявило
перестановку красного и синего в эталоне. По замечаниям Sol high
исправлены порядок каналов и момент отсчёта срока в проверке DONE.
Повторное ревью и все 49 тестов графического стенда прошли.

В `03b9c9d` после первого кадра A на той же машине подготовлены
промежуточные TARGET и CLEAR. У PRESENT с номером 7 сигнал GPU
достиг 7, а в обработчике завершения сработала инъекция ошибки.
Командный буфер действительно завершился. Для гостя получены LOST,
DONE/DEVICE_LOST и FAULT = DEVICE_LOST. Окно IMAGE осталось пустым,
на дисплее сохранился первый кадр. Запоздалый ответ отклонён до ACK,
после ACK и после RESET. После подтверждения завершения старой работы
и пересоздания контекста клиент x86 повторил A в эпохе 2. Проверены
все пиксели второго поколения с изменённым цветом. Эта проверка
моделирует сообщение об ошибке при исправном GPU.

В `3a70da3` устранены два дефекта лабораторного моста.
При создании контекста выходной указатель мог публиковаться до
подтверждения готовности всех обязательных объектов. Теперь при
отказе выделения самого контекста, слушателя, блокировки, очереди
или события код равен ODMetalAllocation, указатель равен NULL.
Обычное создание после отказов успешно.

Второй дефект затрагивал TARGET и CLEAR. При отсутствии командного
буфера до отправки они сообщали об ошибке кодирования, которая
приводила к потере устройства. Теперь обе команды дают NO_MEMORY
в DONE и сохраняют READY. В TARGET проверен откат частично созданной
поверхности, успешный повтор и нулевые пиксели через PRESENT.
В CLEAR после отказа считано прежнее содержимое текстуры, после
повтора получен новый цвет. При отказе одной машины соседний
контекст смог выполнить TARGET.

Из чистых временных каталогов повторены проверки подписанных VMHost
и viewer. Внеэкранные дампы всех четырёх профилей совпали с эталоном
по всем 1 920 000 байтам. Во всех четырёх порядках остановки двух
процессов сохранился кадр второго. На момент прогона ограничение
[ISSUE-901](../KNOWN_ISSUES.md#issue-901) для вывода в окно сохранялось.

**Итог повторной проверки на `3a70da3`.** Пройдено 230 запусков тестов
Rust. В `od-machine` прошли 24 теста очереди, 23 + 23 теста шины
с флагом и без него и 11 + 50 + 12 тестов дисплея и гостевого probe.
В `od-host` прошли 53 теста графического стенда и 34 штатных теста ABI.
После объединения проверок четыре теста ошибочно читали EPOCH вместо
FAULT. Ошибка воспроизведена, по замечанию Sol high исправлен адрес
регистра, выполнен полный повтор. Независимое ревью
`gpt-6.1-sol/high` пройдено без открытых замечаний к этому срезу.
Прошли проверка форматирования Rust, обе конфигурации проверки
workspace и проверка Objective-C с `-Wall -Wextra -Werror`.

Остаются непроверенными полный перебор отказов выделения и подсчёт
всех освобождённых объектов, поведение при реальном отказе GPU,
одновременная работа двух VM с ОС и путь через UMD/KMD.
В этих опытах RESET запрашивал контроллер теста. Ни одна проверка
не заменяет приёмку B1–B5. Измерения производительности не проводились.

<a id="s10b-lifetime"></a>
#### S10B-07. Освобождение ресурсов Metal на рабочем потоке

Контрольный опыт на Apple M3 Max с macOS 26.7.4 (25G429) использовал
Rust 1.99.0, Apple clang 21.0.0, ARC и отладочную сборку с
`graphics-lab`. Команды в этом опыте формировал контроллер хоста
на отдельном потоке Rust. После TARGET, CLEAR, VERTICES, VS, PS, DRAW
и PRESENT он опубликовал кадр, по очереди удалил четыре ресурса,
закрыл контекст и проверил освобождение объектов до выхода из потока.

На исходном пути из `32b271a` с добавленным наблюдением, до установки
локальных пулов в операциях моста, два запуска завершились одинаково.
Было четыре отправки и четыре вызова обработчика завершения.
За пять секунд наблюдения после закрытия уничтожились три из четырёх
записей завершения. Контекст, обе записи шейдеров и запись pipeline
оставались живы. Из зарегистрированных объектов Metal сохранялся
буфер чтения. Проверка не устанавливает, остались бы эти объекты
живы после завершения потока.

Операции C-моста и блоки уведомлений Metal получили локальные
[`@autoreleasepool`](https://developer.apple.com/documentation/foundation/nsautoreleasepool).
Имя GPU сохраняется в контексте как копия байтов с завершающим нулём,
чтобы вызывающая сторона могла прочитать его после выхода из пула.
Время жизни [UTF8String](https://developer.apple.com/documentation/foundation/nsstring/utf8string)
может оказаться короче времени жизни исходной строки.
Наблюдатель каждого контекста сохраняет счётчики, а на объекты SDK
хранит слабые ссылки. Ожидание результатов вынесено за пределы RESET.

В [повторном опыте](../testing/DISPLAY.md#s10b-lab) после DRAW
заняты четыре привязки и три записи кеша. После четырёх DESTROY
остались только записи кеша. После закрытия контекста до окончания
потока получены следующие результаты.

| Объект стенда | Создано | Получен `dealloc` |
|---|---|---|
| Контекст | 1 | 1 |
| Запись VS | 1 | 1 |
| Запись PS | 1 | 1 |
| Запись pipeline | 1 | 1 |
| Запись завершения | 4 | 4 |

Зарегистрированы текстура, буфер вершин, буфер чтения и четыре
командных буфера. Живых объектов среди этих регистраций не осталось.
При отказе создания до выделения контекста оба счётчика контекста
равны 0. При четырёх отказах после его выделения каждый опыт дал
одно создание и одно уничтожение контекста, без отправок на GPU.

В шести опытах потери устройства на той же машине число отправок
и завершений в старом контексте совпало. Для EMPTY, PENDING и DONE
в A это 5, 5 и 6, в B — 6, 6 и 7. Во всех шести случаях освободились
все наблюдаемые объекты старого контекста. При потере уведомления
в опыте с двумя машинами у первой было шесть отправок и шесть
завершений до RESET. После остановки первой машины вторая по-прежнему
выполнила DRAW и выдала кадр B.

При доступности подтверждения на 1999 мс старый контекст с четырьмя
завершёнными отправками освободился. Машина вернулась в OFF в эпохе 2.
При задержке до 2000 мс одно подтверждение завершения оставалось
скрытым от владельца. Пока действовала задержка, освободить контекст
было нельзя. После её снятия владелец освободил контекст ровно
один раз. В эпохе 3 сохранились DISABLED, FAULT = DEVICE_LOST,
пустой слот и прежний кадр A. Повторный сброс не создал контекст.

**Проверка исправления [ISSUE-902](../KNOWN_ISSUES.md#issue-902) в `d12e0d1`.**
Прошли 232 запуска тестов Rust в тех же восьми группах, что для
`3a70da3`. В группе графического стенда теперь 55 тестов. Шесть
тестов освобождения и восстановления также прошли отдельно на одном
тестовом потоке. Прошли 22 теста Python и побайтовая сверка повторно
собранной гостевой программы и её описания. Проверены форматирование,
обе конфигурации workspace и оба файла Objective-C с предупреждениями
как ошибками. В чистых сборках подписанных процессов совпали четыре
внеэкранных кадра и сохранилась изоляция при всех четырёх вариантах
остановки. Независимое ревью кода `gpt-6.1-sol/high` пройдено.

Опыты относятся к наблюдаемым объектам и тестовому владельцу очереди
на macOS. Они не измеряют память внутри драйвера Metal и не доказывают
возврат физической памяти GPU. Задержка видимости завершения была
управляемой. Зависание оборудования не воспроизводилось.

<a id="s10b-preparation"></a>
#### S10B-07. Ошибка подготовки команды до отправки на GPU

При разборе пути из `52e7a9e` обнаружено, что после копирования токенов
и MSL не проверялись обе ссылки. Если отсутствовала копия токенов, для
компиляции всё ещё хватало текста MSL. Это создавало риск публикации
неполного ключа кеша. Другие ошибки выделения при подготовке шейдеров
и pipeline могли попасть в общую ветку COMPILE. Проблема обнаружена
при чтении кода. Физического исчерпания памяти на хосте не было.

Исправление разделяет выделение локальных объектов и ошибку системного
компилятора. Для публикации шейдера необходимы полные копии обоих
входов. Ошибки создания записей кеша, дескрипторов и объектов ожидания
до отправки дают NO_MEMORY. Неудачная компиляция и ошибка сборки
pipeline дают COMPILE. Коды очереди и публичный C ABI сохранились.

Контроллер теста выполняет SUBMIT через шину лабораторной машины.
Отказ в выбранной [точке подготовки](../testing/DISPLAY.md#s10b-lab)
подставляется только в контексте этого теста. Входы шейдеров проходят
валидацию и перевод на хосте. Напрямую в закрытый интерфейс моста
отдельно передаются невалидный UTF-8 и синтаксически неверная программа
MSL для отрицательного контроля. Гость не передаёт MSL.

Результаты на Apple M3 Max с macOS 26.7.4 (25G429), отладочная сборка
`graphics-lab` с теми же компиляторами, что в опыте времени жизни.

| Условие | Результат |
|---|---|
| Копирование токенов или MSL, выделение строки, параметров или записи шейдера | По пять отказов для VS и PS. Каждый дал NO_MEMORY. После ACK повтор с новым ID и вывод B успешны |
| Ошибка компиляции VS или PS, ошибка сборки pipeline | Во всех трёх опытах получен COMPILE. Повтор с исправным backend дал точный кадр B |
| Отказ создания описания вершин, описания pipeline, записи pipeline или прохода DRAW | Отказ до отправки вернул NO_MEMORY. Новый DRAW и PRESENT дали поколение 2 |
| Дескрипторы TARGET, семафоры и запись завершения | Все пять отказов оставили прежний кадр. После повтора TARGET и PRESENT все байты нового кадра нулевые |
| Дескриптор CLEAR | Сохранено прежнее содержимое поверхности. Успешный повтор изменил цвет |
| Командный буфер DRAW и затем PRESENT | Оба раза NO_MEMORY, после повторов весь кадр B совпал с эталоном |

В отдельном опыте после удаления PS сохранился ключ кеша. Ошибка
декодирования UTF-8 и создание PS с прежним ключом не израсходовали
запланированный отказ создания записи. Он произошёл при смене шейдера.
Новый запрос с теми же изменёнными токенами прошёл после ACK. На весь опыт
пришлись две созданные и две уничтоженные записи PS.

В каждом опыте повторного вывода B после отказа подготовки стенд
создал и уничтожил один контекст и по одной записи VS, PS и pipeline.
На каждый опыт пришлось пять отправок и пять завершений.
При отказе создания дескриптора прохода DRAW зарегистрировано шесть
командных буферов. Один из них уже был создан к моменту отказа и
не был отправлен. После закрытия среди наблюдаемых объектов SDK
живых не осталось. Эти опыты не моделируют произвольный
сбой выделения памяти внутри драйвера или неисправность GPU.

**Повторная проверка [ISSUE-903](../KNOWN_ISSUES.md#issue-903) от 26 декабря 2026 года.**
В `30b7512` прошли 238 запусков тестов Rust в восьми группах.
На долю `od-machine` приходится 143 проверки, на `od-host` — 61 тест
графического стенда и 34 теста обычного ABI дисплея. В отдельном
последовательном прогоне прошли 12 тестов отказов и повторов.
После добавления прямой сверки старого кадра сразу за отказом DRAW
группа из 61 теста и сам изменённый тест повторно прошли.

Прошли 22 теста Python, побайтовая сверка гостевой программы и её
описания, форматирование, обе конфигурации проверки workspace и
проверка Objective-C с `-Wall -Wextra -Werror`. В тестовой сборке
`od-host` осталось прежнее предупреждение компоновщика о размере
`__eh_frame`. Из чистых сборок подписанных процессов подтверждены
четыре внеэкранных кадра и четыре варианта остановки двух процессов.

По замечаниям `gpt-6.1-sol/high` разделены ошибки декодирования UTF-8
и выделения строки. Сохранены сообщения компилятора. Отказ расходуется
при достижении выбранной точки. В тестах исправлены аргумент DESTROY
и проверка пикселей при отказе командного буфера. При отладке также
исправлены загрузка данных в RAM перед SUBMIT и ожидаемое значение
события после DESTROY. Повторное независимое ревью кода пройдено.
Приёмка B1–B5 остаётся открытой.

<a id="s10b-window"></a>
#### S10B-04/06. Подтверждённый показ через Metal 26 декабря 2026 года

**Воспроизведение [ISSUE-901](../KNOWN_ISSUES.md#issue-901).** В активной
сессии macOS 26.7.4 (25G429) на Apple M3 Max проверен `2df459d`. В первом
полном прогоне `--build --window` для `graphics-a` перед получением
drawable окно было видно на текущем рабочем столе. Командный буфер
завершился успешно. В обработчике показа время оказалось нулевым.
Viewer вернул ошибку. В отдельной сборке те же четыре профиля запущены
сначала в прямом, затем в обратном порядке. В обоих случаях результат
совпал.

| Инициатор A и B | Время показа | Файлы drawable |
|---|---|---|
| Контроллер хоста | Нулевое | Не созданы |
| Программа x86-64 | Положительное | Оба кадра совпали с эталонами в каждом прогоне |

Заблокированный экран объяснял отсутствие видимости 25 декабря.
В активной сессии одной видимости окна оказалось недостаточно.
Нулевое [время показа](https://developer.apple.com/documentation/metal/mtldrawable/presentedtime)
возможно у ещё не показанного или пропущенного кадра. Причина пропуска
этим опытом не установлена.

**Изменение лабораторного viewer.** В режиме `--dump-drawable` при
нулевом времени и полном успешном чтении текстуры viewer отбрасывает
эту попытку. При следующей возможности он заново рисует то же
принятое поколение на новом drawable. Для каждой попытки отдельно
сопоставляются данные GPU и подтверждение показа. Срок один на все
попытки. Перед записью файла он проверяется и после завершения VMHost.
Путь обычного окна остаётся прежним.

В контрольном опыте с прежним подписанным VMHost и обновлённым viewer
для каждой сцены от хоста наблюдались две попытки с нулевым временем,
затем одна с положительным. Оба профиля x86 получили подтверждение с
первой попытки. Во всех четырёх случаях прочитан полный кадр, совпали
все байты. При `--timeout-ms 1` для `graphics-x86-b` истёк срок ожидания
кадра, код выхода 1, файл отсутствовал.

Десять XCTest проверили оба порядка уведомлений, неполный результат,
разделение попыток, возврат пикселей успешной попытки, поздние и
повторные вызовы, нулевое время, ошибки и остановку. При ревью Sol high
исправлен тест границы срока. Для завершённой попытки дубликат
игнорируется. Для ещё активной попытки подтверждение ровно на границе
срока даёт отказ.

**Три дополнительные проверки одной гостевой программы.** Для
[профилей 5–7](../testing/DISPLAY.md#s10b-lab) сохранены программа
x86-64 размером 7 596 байт, публичный C ABI и формат ODFT. Профиль 5
получает второй цвет через R9D. В профиле 6 меняется цвет в токенах
PS. В профиле 7 меняются местами две вершины. Номера сцен гостя
остаются равными 1 для A и 2 для B.

Проверка на шине считывает аргументы A, B и C при SUBMIT. В первом
варианте диагностики начальным смещением было 0x48, поэтому вместо
A читался OBJECT. Проверка отклонила все три запуска до публикации.
После перехода на 0x4c, 0x50 и 0x54 для обеих дополнительных B
наблюдались три загрузки входов, один DRAW с ID входов 3, 4 и 5
и событие Metal 6. Перед стартом программы отдельно сверены
байты вершин и PS в RAM. По замечанию Sol high отрицательный тест
возвращает для DRAW успешный статус без отправки команды на Metal.
Стенд отвергает такой ответ до PRESENT, поколение остаётся нулевым.

На первом прогоне отрицательного теста после исправления текста ошибки
ожидался LAST = 5. По [протоколу](../../protocols/guest/GRAPHICS_PROTOCOL_V1.md)
регистр обновляется уже при приёме DRAW. Подтверждены LAST = 6 и
PENDING. После исправления ожидания тест пройден отдельно и в группе.

**Проверка `5f61053`.** На том же Mac в debug-сборке с Rust 1.99.0
выполнена команда `python3 -B tests/system/graphics_lab_smoke.py --build --window`.
VMHost подписан ad hoc с Hardened Runtime и разрешением JIT.
Для семи профилей совпали все байты как внеэкранного кадра ODFT,
так и прочитанной текстуры показанного drawable. Во всех запусках
эпоха, поколение и ревизия режима равны 1. Для A номер PRESENT
и значение события равны 3, для B равны 7. Пять вариантов с x86
перенесли по 480 000 слов и дошли до HLT с кодом 0.

Во второй сборке окно проверено в обратном порядке профилей.
В пяти гостевых запусках время показа было положительным с первой
попытки. Обоим контрольным профилям потребовались три попытки.
Ниже приведены SHA-256 каждого проверенного результата размером
1 920 000 байт в BGRX. Профили с одинаковым результатом сгруппированы.

| Профили | Пиксели RGB | SHA-256 |
|---|---|---|
| A с хоста и x86, B с обратным порядком вершин | 480 000 × `191970` | `f31dfd6da2c9a982313e3c0ae10850c72e79c1bc5e767091a3fa08dd26bdeb6e` |
| B с хоста и x86 | 60 000 × `ffff00`, 420 000 × `191970` | `a07b22ac81d4d3592dc4ab673b1a766fc19d184482eb937f2483a2f743c6dfd5` |
| A с другим R9D | 480 000 × `287ad0` | `fee84d23dda25871e4c8b3db56e37ba4d3efa5d8db75dad1e50d0a7251ed745c` |
| B с другим PS | 60 000 × `ff0000`, 420 000 × `191970` | `f0a7e977bb35bb1bbf61ba16afea4e3eeaffcda852daab5b0c0964a10df0de25` |

Обычные сборки отклонили все семь профилей. В 14 смешанных парах
обычного и лабораторного VMHost и viewer получен отказ без дампа.
Для двух подписанных VMHost во всех четырёх вариантах остановки
сохранился кадр второго процесса.

Итого прошли 240 запусков тестов Rust в восьми группах. Это 143
проверки `od-machine`, 63 проверки графического стенда и 34 теста
обычного дисплея в `od-host`. Прошли 22 теста Python, сверка гостевой
программы и манифеста, 12 тестов Swift в лабораторной сборке и 2
повторных теста в обычной. Проверены форматирование Rust и workspace
со всеми целями с флагом `od-host/graphics-lab` и без него. Сохранилось
предупреждение компоновщика о размере `__eh_frame`. Повторное ревью
изменений кода `gpt-6.1-sol/high` пройдено без открытых замечаний.

Результат ограничен содержимым drawable и подтверждением его показа.
Захват рабочего стола и проверка композиции WindowServer не проводились.
Нет проверки UMD/KMD, двух полноценных VM и приложений Direct3D.
Остаются открытыми G6, B1–B5 и [ISSUE-900](../KNOWN_ISSUES.md#issue-900).
Производительность не измерялась.

<a id="s10b-disabled-display"></a>
#### S10B-07. Обновление обычного дисплея в DISABLED 26 декабря 2026 года

В [проверке времени жизни](#s10b-lifetime) подтверждено сохранение
поколения 1 до освобождения контекста и после него. Для проверки
[доступности обычного дисплея](../specs/GRAPHICS_SYNC_AND_RECOVERY.md)
нужны также новые кадры. В `31ac93e` сохранён исходный опыт без записи
новых кадров и добавлен второй запуск с теми же границами времени.

В обоих запусках контроллер теста получает кадр A через Metal.
На втором сбросе ускоритель переходит в DISABLED через 2000 мс по
управляемым часам. Работа GPU к этому моменту завершена. От владельца
временно скрыто подтверждение, разрешающее освобождение контекста.
Во втором опыте контроллер на той же шине пишет в обычный framebuffer
и вызывает doorbell дисплея. Для этих обновлений не нужны IMAGE,
PRESENT или создание нового контекста.

| Когда | Поколение | Все 480 000 пикселей RGB |
|---|---|---|
| Перед записью в обычный дисплей | 1 | `191970` |
| Контекст удерживается | 2 | `d47832` |
| После освобождения, внешнего сброса и позднего ответа | 2 | `d47832` |
| Обновление после освобождения | 3 | `2b51c4` |

Режим 800×600 и его ревизия 1 сохранились. Проверены полные кадры,
включая нулевой X. Первая запись при DISABLED не изменила счётчики
контекста. По-прежнему одна отправка на GPU и один вызов обработчика.
При освобождении все наблюдаемые объекты уничтожены, живых ссылок нет.
Новый контекст не создан. В эпохе 3 у ускорителя остались пустой слот,
LAST = 0 и FAULT = DEVICE_LOST.

В первой версии дополнительного теста ожидался DEVICE_LOST в STATUS.
Получен 0, поскольку слот пуст. По [описанию регистров](../../protocols/guest/GRAPHICS_PROTOCOL_V1.md)
причину отключения в этом случае следует читать из FAULT по смещению
0x2c. Для записи цветов использованы слова BGRX с нулевым X,
для эталона цвета заданы в порядке RGBA.

На Apple M3 Max прошли семь последовательных тестов восстановления
и времени жизни с выводом счётчиков по [методике](../testing/DISPLAY.md#s10b-lab).
Независимое ревью `gpt-6.1-sol/high` пройдено.

**Отказ пересоздания до истечения срока, `7b75c98`.** Для второго
условия [перехода в DISABLED](../specs/GRAPHICS_SYNC_AND_RECOVERY.md)
проверена ошибка при создании общего события Metal. Работа GPU
завершилась до запроса RESET. При обработке запроса владелец стенда
повторно проверил готовность к освобождению и отпустил контекст.
При создании нового контекста сработала точка отказа 5. Это отказ
после получения очереди команд, до выдачи готового контекста.

Мост вернул ODMetalAllocation (3) и нулевой указатель. Владелец
передал NO_MEMORY при завершении RESET. Через 1 мс по часам стенда
устройство приняло ошибку в эпохе 2, перешло в DISABLED с
FAULT = DEVICE_LOST и оставило гостевой слот пустым. Счётчики
подтвердили по одному созданию и освобождению для каждого контекста.
Старый контекст завершил три отправки. У частично созданного контекста
не было отправок и вызовов обработчика. Наблюдаемых живых ссылок
после освобождения не осталось.

Запоздалое подтверждение успеха отклонено. После внешнего сброса
OPEN с правильной эпохой вернул DEVICE_LOST. Новая работа в очереди
не появилась. Сохранился кадр A поколения 1. Контроллер обновил
обычный дисплей до поколения 2 с цветом RGB `d47832`. Проверено
совпадение всех 1 920 000 байт.

Это тесты обычного дисплейного устройства в памяти той же машины.
Здесь нет передачи нового кадра через ODFT в окно, переключения
гостевого драйвера или реального отказа оборудования. Удержание
и ошибка выделения управляются стендом. Полная матрица S10-33
и приёмка B3 остаются открытыми.

После замечания `gpt-6.1-sol/high` штатное и принудительно прерванное
пересоздание проходят через одну обработку результата. Ранее только
тест с инъекцией передавал ошибку RESET. При обычном отказе выделения
тестовый владелец мог аварийно завершить проверку. На итоговой версии
прошли восемь последовательных тестов восстановления и времени жизни,
65 тестов группы `graphics_lab::` в обычном параллельном запуске и
34 штатных теста дисплея `od-host`. Проверены форматирование и обе
конфигурации workspace со всеми целями. Повторное независимое ревью
пройдено без открытых замечаний.

<a id="s10b-live-isolation"></a>
#### S10B-07. Две работающие программы x86 в разных VMHost 26 декабря 2026 года

На `7cc4ff8` [проверка изоляции](../testing/DISPLAY.md#s10b-lab)
сверяла готовый слот одного процесса после выхода другого. Владелец
стенда завершал гостевую программу и освобождал контекст Metal ещё
до передачи первого кадра. Второй процесс запускался после получения
первого кадра. Для проверки продолжения работы нужен момент, когда
обе программы уже начали исполнение и владеют ресурсами.

В `f364b09` сохранена проверка готового слота. В отдельном опыте
у каждого VMHost есть собственный управляющий сокет. Скрипт стенда
отправляет по нему только разрешение продолжить исполнение. Кадр передаётся
через разделяемую память по прежним правилам ODFT. Частный интерфейс доступен
только профилям `graphics-x86-a` и `graphics-x86-b` лабораторной сборки.
Публичный ABI, формат ODFT и гостевая программа остались прежними.

**Порядок проверки.** На Apple M3 Max с macOS 26.7.4 (25G429) и Rust
1.99.0 запущены два экземпляра VMHost в debug-сборке, подписанной ad hoc
с Hardened Runtime и разрешением JIT. Оба дошли до `OD_GRAPHICS_GATE`
с разными PID. Перед ожиданием каждый клиент исполнил TARGET на GPU
с событием 1 и подтвердил результат через ACK. В этот момент устройство
находилось в READY в эпохе 1, LAST = 1, слот пуст, поколение дисплея 0.
У каждого процесса оставалась своя поверхность. Интерпретатор остановлен
между инструкциями за пределами MMIO.

Сначала разрешение получил один процесс. После проверки кадра стенд
закрыл соединение и дождался выхода этого процесса с кодом 0. Второй
клиент всё ещё ждал. Только после этого он получил разрешение продолжить.
В обоих порядках остановки результаты совпали с таблицей.

| Клиент | События Metal после разрешения | Первый кадр, RGB |
|---|---|---|
| A | CLEAR 2, PRESENT 3 | 480 000 × `191970` |
| B | CLEAR 2, DRAW 6, PRESENT 7 | 60 000 × `ffff00` и 420 000 × `191970` |

Оба клиента перенесли по 480 000 слов и завершились через HLT с кодом 0.
На стороне читателя ODFT проверены ревизия режима и поколение 1,
дескриптор слота и все 1 920 000 байт BGRX. Воспроизведение из чистого
каталога сборки выполняется командой
`python3 -B tests/system/graphics_lab_isolation_smoke.py --build`.
Ещё два полных прогона прошли с `--vmhost` на отдельно собранном файле.

**Отказы.** EOF управляющего сокета и байт `X` привели к выходу с кодом 1
без данных ODFT. В дополнительных опытах с двумя процессами после
такого отказа A удалось получить точный кадр B, после отказа B получен
точный кадр A. Если оставить сокет B открытым без отправки байта до
истечения общего срока гостя, процесс также завершается с кодом 1
без отправки кадра. Неверный ACK_ID дал BAD_ID, слот остался в DONE,
ожидание разрешения не начиналось. В тестах с подменой результата TARGET
или CLEAR на успех без подтверждения Metal гостевой кадр не появился.

По замечанию `gpt-6.1-sol/high` устранена гонка между получением FRAME
и чтением журнала VMHost. В контрольном прогоне читателю последовательно
давали журнал без последней строки, с её началом и без завершающего
перевода строки. Оба порядка прошли после получения полной строки,
дубликат отвергнут. Повторное независимое ревью кода прошло без замечаний.

В `od-host` прошли 72 теста `graphics_lab::` и 34 теста обычного дисплея.
Прошли форматирование Rust и проверка workspace со всеми целями в обеих
конфигурациях. Повторены 12 тестов Swift для стенда и 2 для штатной
сборки, проверки транспорта, сквозного показа и 12 сценариев отказа
дисплея. Все семь профилей дали точные кадры в окне. В 14 смешанных
парах штатных и лабораторных сборок дамп не создан. В 38 проверках
недопустимых сочетаний аргументов VMHost отказал до исполнения гостя.

Опыт подтверждает продолжение работы на уже созданной поверхности
после выхода соседа. Каждый процесс опубликовал только одно поколение.
Одновременное исполнение команд на GPU и работу двух VM с гостевой ОС
не проверяли. Для B3 остаются обязательны все условия §6 плана 10B.

<a id="s10b-recovery-client"></a>
#### S10B-07. Подтверждение результата и RESET из программы x86 26 декабря 2026 года

На `aed7553` повторены шесть сочетаний A/B с потерей в EMPTY, PENDING
и DONE. В каждом случае восстановление завершилось переходом в OFF
в эпохе 2. При этом ACK после потери и RESET выполнял контроллер на Rust.
В `5f0934b` эти записи выполняет [программа восстановления](../../tests/fixtures/guest/stage10/README.md#s10b-guest-recovery).
Использован прежний Mac с Apple M3 Max и macOS 26.7.4 (25G429),
debug-сборка с Rust 1.99.0. Образ основного клиента и его манифест
побайтно совпали с исходными.

Контроллер проверяет первый кадр, готовит промежуточную поверхность и
вызывает `signal_loss`. Интерпретатор исполняет вторую программу из RAM
на той же шине. В начальной проверке RESET с EXPECT = 0 возвращает
STALE_EPOCH. Ни номер, ни содержимое результата не меняются.

| Слот в момент потери | LAST для A и B | Что делает программа |
|---|---|---|
| EMPTY | 6 и 13 | Не пишет ACK |
| PENDING | 7 и 14 | Видит DONE/DEVICE_LOST, получает BUSY при RESET до ACK и подтверждает FENCE |
| DONE | 7 и 14 | Видит DONE/OK и тот же FENCE, получает BUSY при RESET до ACK и подтверждает FENCE |

В успешных опытах A число шагов интерпретатора в программе
восстановления составило 172, 237 и 248 соответственно, в B было
175, 239 и 250. Для EMPTY журнал записей ACTION содержит 4, 2, 4.
В двух других случаях последовательность 4, 4, 3, 2, 4 включает
преждевременный RESET и ACK перед попыткой SUBMIT.

При потере в DONE до ACK проверены все байты промежуточного IMAGE,
после ACK прочитаны нули. На дисплее оставался первый кадр.
В LOST с пустым слотом попытка SUBMIT получила DEVICE_LOST без
расхода номера. После принятия RESET работа с FENCE = 0 передана
владельцу Metal вне исполнения инструкции.

При возврате в OFF счётчик события нового контекста был равен 0.
Во всех шести случаях основной клиент заново выполнил OPEN и
опубликовал кадр поколения 2, эпоха и ревизия режима также равны 2.
Цвет фона изменился с RGB `191970` на `287ad0`. Сверены все 480 000
пикселей каждого кадра. В B сохранилась площадь жёлтого треугольника
в 60 000 пикселей. Проверку запроса со старой эпохой после остановки
программы восстановления выполнял контроллер.

В дополнительном запуске B с потерей в EMPTY стенд отказал в создании
события для нового контекста. Программа прочитала DISABLED и остановилась
с кодом `0x564`. Второй рабочий контекст не появился. На дисплее
подтверждено прежнее поколение 1 со всеми пикселями B.

Первый прогон выявил, что загрузчик тестовых данных принимает только
целые 32-битные слова. Для программы длиной 1881 байт использован
имеющийся загрузчик клиента с дополнением последнего слова нулями.
Повторное независимое ревью `gpt-6.1-sol/high` прошло без замечаний.
Основная программа и программа восстановления запускались
раздельно без гостевой ОС. Потерю, планирование
обработки RESET и отказ выделения задаёт контроллер теста. В обычном
VMHost запуск восстановления не добавлен.

<a id="s10b-retry-after-destroy"></a>
#### S10B-07. Повтор после DESTROY и освобождение буфера PRESENT

В `9254d90` проверены два цикла создания ресурса после NO_MEMORY
в принятой команде. В обоих случаях испытание начинается в первой
эпохе и проходит без RESET или смены контекста Metal.

| Ресурс | Отказ и повтор | Удаление и проверка старого ID | Следующая успешная команда |
|---|---|---|---|
| TARGET | Отказ №1 в точке 11, создание №2 | DESTROY №3, затем CLEAR №4 с ID 2 | Создание №4, CLEAR №5, PRESENT №6 |
| Пиксельный шейдер | Отказ №6 в точке 1, создание №7 | DESTROY №8, затем DRAW №9 с ID 7 | Создание №9, DRAW №10, PRESENT №11 |

После каждого DESTROY обращение к прежнему объекту дало BAD_OBJECT
до приёма. В обоих случаях слот пуст, FENCE = 0, LAST равен номеру
DESTROY. Следующий запрос с тем же номером, что у отклонённой команды,
был принят. После повторного создания сверены все пиксели
одноцветного кадра и треугольника B. Для одинаковой программы допустимо
повторное использование записи кеша после снятия прежней привязки.

В трёх других опытах сначала опубликовано поколение 1 и выполнен CLEAR
с новым цветом. Ошибка подготовки PRESENT №5 в точке 13, 14 или 15
дала NO_MEMORY. До ACK первый элемент IMAGE равен нулю. На дисплее
осталось прежнее поколение со всеми исходными пикселями, значение
события осталось равным 4. После ACK повторный PRESENT №6
опубликовал поколение 2 с новым цветом.

Счётчики наблюдения за буфером чтения и командным буфером увеличились
на единицу каждый. Новых отправок и вызовов обработчика при отказе
не возникло. До и после попытки проверено исчезновение слабых ссылок
на оба вида временных объектов. Это проверка объектов SDK, видимых
стенду. Она не определяет расход памяти внутри драйвера.

В ходе ревью `gpt-6.1-sol/high` исправлены ожидаемые номера объектов
и значения FENCE для пустого слота. Чтобы исключить зависимость от
момента завершения обработчика, тест ожидает отсутствия временных
объектов и совпадения числа отправок с числом завершений перед обоими
снимками. На ожидание каждого снимка отведено до пяти секунд. Повторное
ревью прошло без замечаний.

Пять целевых тестов пройдены отдельно. В полном прогоне
`graphics_lab::` прошли все 76 тестов. В обычной конфигурации прошло
34 теста дисплея. Проверены форматирование Rust, обе конфигурации
workspace со всеми целями, 24 теста Python и повторная генерация
обоих образов и их манифестов.

Итоговые сборки и проверки этих двух изменений выполнялись по очереди с проверенным nice
+10, одним заданием Cargo, одной единицей генерации кода и одним
тестовым потоком. В тестах стенда отключена отладочная информация
для самого `od-host`. Для повтора на macOS с доступным Metal выполнить
из корня репозитория следующие команды.

```sh
export CARGO_PROFILE_DEV_CODEGEN_UNITS=1 CARGO_PROFILE_TEST_CODEGEN_UNITS=1
nice -n 10 python3 -B -m unittest tools/build/test_build_stage10_display_probe.py tools/build/test_build_stage10_graphics_probe.py
nice -n 10 cargo --config 'profile.test.package.od-host.debug=0' test --offline -p od-host --features graphics-lab --lib --jobs 1 graphics_lab:: -- --test-threads=1 --nocapture
```

Управляемые отказы охватывают выбранные точки собственного кода.
Нет свидетельств поведения при физическом зависании GPU, произвольной
нехватке памяти внутри Metal или потере устройства в двух VM с ОС.
Для приёмки остаются открытыми G6, B1–B5 и
[ISSUE-900](../KNOWN_ISSUES.md#issue-900).

<a id="s10b-shader-diagnostics"></a>
#### S10B-05. Первая ошибка и отклонение программы до Metal (2026-12-26)

На `393fe87` воспроизведены три различия с
[правилами разбора](../specs/SHADER_TRANSLATION.md#2-разбор-и-ошибки).
В `a84345b` исправлены диагностика и порядок проверок. Номера слов
отсчитываются с нуля в массивах собственных программ VS и PS.

| Изменение входа | До исправления | После |
|---|---|---|
| PS, поочерёдно заменить один канал RGBA на 0,5 | UNSUPPORTED на слове 8 для всех каналов | UNSUPPORTED на изменённом слове 9, 10, 11 или 12 |
| PS, дописать после RET слово `0x8100003e` или `0x35` и исправить полную длину | UNSUPPORTED на слове 14 | MALFORMED на первом слове хвоста 14 |
| Удалить DCL_OUTPUT из PS или DCL_INPUT из VS, исправить длину и установить бит расширения у источника MOV | UNSUPPORTED на слове 5 или 9 | MALFORMED на самом MOV, слово 2 или 6 |

Для 60-байтной VS и 56-байтной PS проверены все 116 неполных байтовых
префиксов. Ещё 25 вариантов содержат хотя бы заголовок и имеют длину
в целых словах, исправленную в самом заголовке. Сверены статус, стадия и
смещение. При 4096 байтах парсер дошёл до нулевой длины инструкции
на слове 2, при 4100 байтах вернул LIMIT на слове 1. В потоке с 16
одинаковыми объявлениями ошибка возникает на втором, на слове 5.
Разрешённая грамматика содержит максимум четыре записи. Достичь
17-й записи без предшествующей ошибки в этом профиле нельзя.

В [тесте очереди](../testing/DISPLAY.md#s10b-lab) коды сверены со слотом
DONE. Стадия и смещение сверены с результатом транслятора и отдельно
с журналом хоста `OD_GRAPHICS_SHADER_REJECT`. Перед проверкой создан
первый кадр A. До создания VS и PS выполнено девять отклонённых SUBMIT.
После создания двух исправных программ и удаления их привязок каждый
отказ повторён дважды с разными ID.

| Изменение | Стадия | Слово | Статус | ID до прогрева | ID после прогрева |
|---|---|---:|---|---:|---|
| Длина MOV за пределом потока | VS | 9 | MALFORMED | 5 | 18, 19 |
| То же | PS | 5 | MALFORMED | 6 | 22, 23 |
| Неверный тип назначения | VS | 10 | MALFORMED | 7 | 26, 27 |
| То же | PS | 6 | MALFORMED | 8 | 30, 31 |
| Расширенный операнд | VS | 12 | UNSUPPORTED | 9 | 34, 35 |
| То же | PS | 8 | UNSUPPORTED | 10 | 38, 39 |
| Операция вне профиля | VS | 14 | UNSUPPORTED | 11 | 42, 43 |
| То же | PS | 13 | UNSUPPORTED | 12 | 46, 47 |
| Значение 2 в первом канале | PS | 9 | UNSUPPORTED | 13 | 50, 51 |

В журнале отдельно сверены 27 строк по таблице и ещё одна из прежнего
теста ошибочной длины VS с ID 3. Числовые коды UNSUPPORTED и MALFORMED
равны 11 и 12. Прогон с дескриптором stderr, открытым только для чтения,
дал те же результаты в гостевом слоте. Набор полей MMIO сохранён.

До ACK новый запрос возвращал BUSY. При отказе прежними оставались
привязки, поколение и байты кадра, значение события, счётчики создания
объектов, регистраций SDK, отправок и завершений. Вызов Metal при ошибке
перевода исключён возвратом из `process_shader_create` до обращения
к backend. После каждой пары отказов проверены успешное создание
с новым ID и DESTROY. В конце повторно созданы VS и PS, выполнены DRAW
и PRESENT с проверкой всего кадра B. После закрытия сессии совпали
счётчики создания и освобождения `[1, 1, 1, 1, 5]`, завершены все пять
отправок, живых объектов по слабым ссылкам не осталось.

<a id="s10b-raster-edges"></a>
#### S10B-06. Общее ребро и нулевая площадь (2026-12-26)

В `30ae97f` тест `real_metal_square_halves_match_integer_top_left_coverage`
проверяет [правило верхнего и левого ребра](../testing/DISPLAY.md#s10b-lab)
в отдельной сессии Metal. У исходного B центры пикселей лежат вне рёбер.
Для нового случая границы специально проведены через центры. Весь кадр
800×600 сравнивается побайтно с целочисленным эталоном после каждого
из пяти вызовов. Фон RGBA равен `[37, 83, 149, 255]`.

| Вход | Закрашено пикселей | Из них на внутренней диагонали |
|---|---:|---:|
| Красный верхний левый треугольник | 11 325 | 0 |
| Жёлтый нижний правый треугольник | 11 175 | 149 |
| Три совпадающие вершины | 0 | 0 |
| Три различные точки на прямой | 0 | 0 |
| Обратный обход первого треугольника | 0 | 0 |

Обе половины сравнивались отдельно, поэтому второй цвет не мог скрыть
двойное покрытие. Объединение занимает 22 500 пикселей. Для каждой
отрисовки подтверждено завершение команды и увеличение значения
события на единицу. Проверка обходит гостевую очередь. Выход за пределы
viewport и прочие режимы растеризации в неё не входят.

**Проверки обоих изменений.** На Apple M3 Max с macOS 26.7.4
(25G429) и Rust 1.99.0 в [последовательном режиме](../testing/DISPLAY.md#s10b-lab)
прошли 23 теста шины в обычном профиле и 47 тестов шины и очереди
с `graphics-lab`. В `od-host` отдельно пройдены 22 целевых теста
и весь набор из 81 теста `graphics_lab::`. Проверены форматирование
Rust и обе конфигурации workspace со всеми целями. Сборки и тесты
запускались по очереди с проверенным nice +10, одним заданием сборки,
одной единицей генерации кода Rust и одним тестовым потоком.

Собранные заново VMHost и viewer прошли внеэкранную проверку всех
семи профилей ODFT с подписанными исполняемыми файлами. Для каждого
сверены 1 920 000 байт кадра, поколение 1 и ревизия режима 1.
Для повтора из корня проекта с доступным Metal и отдельным каталогом
сборки выполнить следующие команды.

```sh
export CARGO_PROFILE_DEV_CODEGEN_UNITS=1 CARGO_PROFILE_TEST_CODEGEN_UNITS=1
export CARGO_TARGET_DIR="$PWD/work/s10b-shaders"
nice -n 10 cargo --config 'profile.dev.package.od-host.debug=0' build --offline -p od-host --features graphics-lab --jobs 1
export OD_GRAPHICS_LAB_LIBRARY="$CARGO_TARGET_DIR/debug/libod_host.a"
out="$CARGO_TARGET_DIR/swift"
nice -n 10 swift build --package-path apps --scratch-path "$out" --jobs 1 --product od-vmhost
nice -n 10 swift build --package-path apps --scratch-path "$out" --jobs 1 --product open-desktop-display-viewer
nice -n 10 python3 -B tests/system/graphics_lab_smoke.py --vmhost "$out/debug/od-vmhost" --viewer "$out/debug/open-desktop-display-viewer"
```

На ревью `gpt-6.1-sol/high` найдено нарушение порядка проверки
обязательных объявлений при повреждённом источнике MOV. Дефект
воспроизведён для обеих стадий. После переноса проверки перед разбором
операндов и добавления регрессионных тестов повторное ревью пройдено
без замечаний. Эти результаты относятся к лабораторному пути.
Выдача UMD, вызовы DDI, штатные драйверы и исходные приложения
на Windows остаются непроверенными. G6 и B1–B5 открыты,
[ISSUE-900](../KNOWN_ISSUES.md#issue-900) сохраняется.

<a id="s10-22-driver"></a>
#### S10-22. Собственный display-only минипорт для одного экрана (2026-12-26)

В `7ba7c73` и `ed1e561` реализованы [C-ядро и минипорт](../../guest/windows/drivers/display/src/miniport.c),
[файл установки](../../guest/windows/drivers/display/oddisplay.inf)
и связанные тесты. На Apple Silicon без запуска Windows собран
`oddisplay.sys` для AMD64 с [официальными WDK и SDK](../testing/DISPLAY.md#s10-22-driver).
Используется интерфейс KMDOD версии Windows 8. Для `ExAllocatePool2`
требуется как минимум Windows 10 build 19041.
Минипорт регистрирует один источник и один выход. Память доступна через
ресурсы PCI, которые ОС передаёт драйверу при старте. Поддерживается
только размещение BGRX8888 без масштабирования и поворота. Изображение поступает из системной памяти через `PresentDisplayOnly`.
При наличии соответствующей возможности курсор загружается в устройство
отдельно. Интервал опроса задан равным 100 мс, реальная задержка в ОС
не измерялась.

| Уровень проверки | Что подтверждено |
|---|---|
| Сборка и образ | Все три единицы трансляции скомпилированы с `-Wall -Wextra -Werror`. LLD создал PE32+ Native с входом `GsDriverEntry`. Проверены контрольная сумма, перемещения, таблица исключений, флаги NX и динамической базы, отсутствие секций одновременно с правом записи и выполнения, импорт только из `ntoskrnl.exe` |
| [Протокол на C](../../guest/windows/tests/odfb_test.c) | Сценарии прошли при `-O2` и с AddressSanitizer и UndefinedBehaviorSanitizer. Проверены отказ на неверном диапазоне памяти и переполнении, границы кадра, шаг строки и очистка, неподдерживаемый режим, устаревший ответ, пустая очередь, сброс и повторный старт с видимым курсором |
| [Модель на шине](../../tests/system/odfb_bus.rs) | Драйвер прочитал 14 режимов. В режиме 800×600 запрос 1024×768 получил REJECT/UNSUPPORTED, запрос 800×600 получил ACCEPT. Сверены положение и байты курсора, каждый пиксель двух кадров с входным шагом 3208 байт и выходным 3200 байт. После остановки протокол выключен |

Первый опыт на `MachineBus` показал лишнюю публикацию при сбросе.
После двух вызовов `OdPresent` поколение равнялось 3.
Убран doorbell из пути повторной установки режима. Теперь после
сброса и согласования `read_frame_into` возвращает `NoFrame`, поколения
реальных кадров равны 1 и 2. При ревью также исправлено сохранение
видимого курсора после аварийного завершения предыдущего экземпляра.
Скрытие проверяется явно при наличии CAPS, при ошибке старт прерывается.

**Влияние на память.** Для согласования прямоугольников перемещения
и изменённых областей хранятся два кадра с плотными строками. В режиме
3840×2160 их суммарный размер равен 66 355 200 байт. При смене режима
старые буферы сохраняются до успешной замены. Это расчёт объёма
выделений, производительность не измерялась.

Для проверки отказа в ходе `PresentDisplayOnly` на Mac отдельно
исполнено тело функции с тестовыми типами и имитацией выделения памяти,
блокировок, обработки исключений и публикации. Введён отказ копирования
второй строки, затем ошибка публикации. В обоих случаях сохранены все
восемь пикселей предыдущего кадра 4×2. Проверены обмен строк местами
двумя переносами, последующее изменение одного пикселя, выход за
границу и скрытие. Подмена окружения ограничивает вывод проверкой
алгоритма. Вызов из Windows и реальные исключения ядра не проверялись.

[Сборщик](../../tools/build/build_windows_display.py) выпустил идентичные
по байтам SYS и INF в двух разных каталогах. Размер SYS составляет
28 160 байт. Файл совпал с результатом отдельного вызова Clang и LLD.
SHA-256 образа равен `2a0a941ae94dce3c6e8d5ec8f8332bb40d9cc2becd374cc77ed297a72860e7c2`.
Проверены относительные пути к LLD, отказ при отсутствии компоновщика,
защита исходного INF, отказ от записи через символическую ссылку и
от замены каталога файлом. Сборки и проверки выполнены последовательно
с одним рабочим потоком и `nice +10`.

При независимом ревью Sol high исправлены обработка неполного кадра,
восстановление после сброса, сохранение предыдущего режима при ошибке,
выбор согласованных режимов VidPn и запись файлов пакета на отдельном
томе. После исправлений повторное ревью пройдено.

Это кросс-сборка без каталога безопасности и подписи. Тест шины использует
действующий обработчик регистров и переносит данные из буфера теста
в framebuffer через шину. Windows PnP, назначение BAR, исполнение
функций VidPn, переходы питания, конкурентная остановка и показ рабочего
стола в этом опыте отсутствуют. Остаются открыты [ISSUE-904](../KNOWN_ISSUES.md#issue-904),
S10-20, S10-22/23, штатные задачи 10B и приёмка G6. Минипорт не
объявляет ускорение Direct3D или поддержку FL 10_0.

<a id="s10-23-driver"></a>
#### S10-23. Смена разрешения и два независимых выхода (2026-12-26)

В `f210150`, `3834efe` и `5ba61ec` расширен
[драйвер S10-22](#s10-22-driver). Собраны AMD64-образы минипорта и
[приложения сеанса](../../guest/windows/agent/src/display_resize_main.cpp)
на Apple Silicon. Windows не запускалась. Сборка и тесты выполнялись
последовательно с одним рабочим потоком и `nice +10`.
[Методика и границы стенда](../testing/DISPLAY.md#s10-23-driver).

**От запроса до подтверждения.** Для источника 0 [ядро](../../guest/windows/drivers/display/src/odfb.c)
сохраняет номер и размер последнего запроса. Размеры ограничены
возможностями устройства и объёмом памяти. [VidPn](../../guest/windows/drivers/display/src/vidpn.c)
добавляет текущий и запрошенный размеры к рекомендованным режимам
данного выхода без повторов. Уже активный режим можно подтвердить
сразу после сверки регистров. В остальных случаях `ACCEPT` требует
успешной установки и совпадения активных ширины, высоты, формата и
шага строки. При ошибке записи ответа следующий опрос повторяет
подтверждение установленного режима.

[Внутренний запрос](../../guest/windows/drivers/display/src/resize.h)
через `DxgkDdiEscape` позволяет получить ожидающий размер и сообщить
об отказе по номеру запроса. Интерфейс не содержит указателей, команд
записи в память или операции подтверждения успеха из пользовательского
режима. `odresize.exe` опрашивает активный источник 0 тестовой PCI-функции
с интервалом 100 мс. Приложение сначала проверяет возможность смены
режима, повторно читает запрос, затем просит ОС применить его без
сохранения настроек. Неподдерживаемый размер даёт `UNSUPPORTED`,
сбой применения даёт `FAILED`. После успешного вызова приложение
ждёт до 20 успешных повторных опросов того же запроса, затем проверяет его
актуальность и сообщает об отсутствии подтверждения. Это локальная
политика приложения. В протоколе устройства таймера нет.

**Второй выход.** Минипорт использует пары 0→0 и 1→1, допускает
отдельную работу каждого пути и не предлагает клонирование, поворот или
масштабирование. Каждый экран получает собственную память кадра,
буферы для перемещений и изменённых областей, независимые режим и
видимость. При двух максимальных режимах 4096×2304 четыре буфера
драйвера занимают до 144 МиБ. На время смены режима у одного источника
могут одновременно храниться ещё два буфера до 72 МиБ вместе.
Это расчёт без учёта памяти устройства и служебных объектов.
В одноэкранном режиме минипорт объявляет аппаратный курсор,
если установлен `CAPS.CURSOR`. В двухэкранном драйвер оставляет отрисовку указателя ОС.

| Проверка | Результат |
|---|---|
| [C-ядро](../../guest/windows/tests/odfb_test.c) | Обычная сборка и ASan/UBSan. Проверены отклонение ошибочных диапазонов и форматов, произвольные размеры, ответы, восстановление и отключение второго экрана |
| [MachineBus](../../tests/system/odfb_bus.rs) | Пройден путь от `post_mode_request` до подтверждения режима 1024×700 вне таблицы. Проверены устаревший ответ, отказ, сброс и отсутствие ложного кадра. Сверены все байты изображений 640×480 и 800×600 с разным входным шагом и независимые поколения. После отключения, сброса и включения второй выход снова показывает свой кадр |
| [Логика сеанса](../../guest/windows/tests/display_resize_test.cpp) | Проверены замена запроса и адаптера, повторное ожидание, успех, отказ и ошибочные сообщения с имитацией вызовов ОС |
| Образы | PE32+ AMD64 с подсистемами Native и Console. У минипорта проверены `GsDriverEntry`, контрольная сумма, таблицы перемещений и исключений, NX, динамическая база, отсутствие одновременно записываемых и исполняемых секций. Импорт только из `ntoskrnl.exe` |

Две сборки из одного worktree с разными выходными каталогами дали
побайтно одинаковые SYS, INF и EXE. Контрольные суммы SHA-256
относятся к этому запуску. При передаче Clang другого пути к исходному
файлу EXE меняются имена локальных символов и контрольная сумма PE.

| Файл | SHA-256 |
|---|---|
| `oddisplay.sys` | `b5ec8eb17403a750aa906c651ce5c184ca4ea7924789d1a229e92967973f36c6` |
| `oddisplay.inf` | `a76407ebdb89eb7dac5b44f701e5f38e4879070fbba640b6047cd194ec292bd0` |
| `odresize.exe` | `3a12d961f7ee19bed09704465e221ca93ee356452957760679fbb3ab0e6c44b9` |

В отдельной временной проверке на macOS исполнялись тела функций
из C-исходников с тестовыми типами WDK, имитацией выделений, блокировок,
исключений и обратных вызовов. В 40 сочетаниях входных условий проверены
запуск и остановка, число дочерних устройств, обратный порядок ресурсов,
отсутствие и избыток ресурсов, ошибки отображения памяти и запуска опроса.
Проверены 3 888 сочетаний путей,
16 вариантов выбора источника для `CommitVidPn`, ограничения поворота
и масштабирования для обоих выходов. Проверены частичное копирование,
отказ выделения, видимость, D3/D0, курсор и устаревший ответ.
Стенд передал в обработчик `OdEscape` запросы приложения C++ и заменил
вызов смены режима обращением к `OdApplyMode`. Помимо успешной установки
воспроизведены `BADMODE`, отказ применения, замена запроса во время
проверки и отсутствие подтверждения. Проверено закрытие всех 58 тестовых
дескрипторов адаптеров.
Эти опыты проверяют алгоритмы. Они не воспроизводят
загрузку ядра, реальные структуры PnP и планирование Windows.

При независимом ревью Sol high исправлены выбор отсутствующего источника,
проверки преобразований до изменения наборов режимов, видимость второго
экрана, переходы питания, отключение курсора и передача устаревшего
ответа. В приложении исправлены ожидание завершения, привязка к адаптеру
и причины отклонения режима. Повторное ревью пройдено.

Остаются открыты [ISSUE-904](../KNOWN_ISSUES.md#issue-904) и приёмка
S10-22/23. В модели выдаются две независимые области памяти. Состояние тестового
профиля PCI после добавления BAR2 описано [ниже](#s10-23-host). Запросы изменения размера от хоста
предусмотрены только для экрана 0. Вызовы Windows, в том числе доступность
нового режима после обновления списка, двухэкранный рабочий стол и
масштабирование, требуют проверки в ОС. Каталог и подпись не создавались.

<a id="s10-23-host"></a>
#### S10-23. Размер окна macOS и второй framebuffer PCI (2026-12-26)

В `518a467` для интерактивного профиля `windows-x64` изменение области вывода основного
окна запрашивает размер экрана 0. Контроллер учитывает масштаб backing,
объединяет повторы и ждёт конца перетаскивания. Границы устройства
сохраняются при пропорциональном уменьшении слишком большого окна.
Обратные записи [ODFT v4](../../protocols/control/FRAME_TRANSPORT_V1.md#odft-v4)
VMHost переносит в [ODEI v2](../../protocols/control/EXECUTOR_CHANNELS_V1.md#odei-v2).
Исполнитель ставит `MODE_REQUEST` в безопасной точке независимо от
готовности USB. До решения гостя UI показывает текущий режим. Для
v3, автоматической установки и дополнительного окна отправки нет.

В `8414867` добавлен [BAR2](../specs/DISPLAY_DEVICE.md#31-pci-profile-дисплея-s10-12-test-only)
при `second_screen = true`. Исходная база `0xf4000000`, размер окна
64 МиБ, содержимое кадра до 36 МиБ. Проверены независимое переназначение
обоих framebuffer, обнаружение конфликтов, выключение декодирования,
поведение при сбросе и одноэкранный вариант без BAR2.

Выполнены 97 проверок модели платы и дисплея, C-тест драйвера на
`MachineBus` и 61 проверка Swift на macOS. Реальное окно дважды меняло
размер через `setContentSize`. Проверены последние размеры на сокете и
отсутствие лишней записи. Оба сценария установки с подставным исполнителем
прошли без Windows. [Воспроизведение](../testing/DISPLAY.md#s10-23-host).

После первого ревью Sol high исправлены потеря границы 64-байтной записи
при сбросе платы и перенос запроса от старой платы при очистке очереди
за несколько шагов. В тесте ограничения чтения запись из второго потока
блокировалась на полном канале. Вместо потока используется временный
файл с фиксированным числом блоков. Повторное ревью пройдено. Прошли
19 тестов исполнителя, включая пустое чтение после семи байт запроса,
продолжение старой записи, следующее HID-событие и новый запрос.
`cargo check --all-targets` пройден для od-runner, od-machine и od-host.

Эти проверки разделены по границам компонентов. Для общего сеанса
с двумя экранами остаётся [ISSUE-904](../KNOWN_ISSUES.md#issue-904).
Исходный тестовый PCI-профиль использовал один vCPU. Позднее добавлен [отдельный запуск на 2 или 4 vCPU](#s10-22-pci-boot). У интерактивного исполнителя
2–4 vCPU и один публикуемый экран. Реакция Windows на запрос окна
и одновременная работа двух мониторов в ОС не проверялись.

<a id="s10-22-delivery"></a>
#### S10-22. Диск с тестовой подписью (2026-12-26)

В `b20f3fe` из кросс-сборки AMD64 с `--with-resize` подготовлен дополнительный
диск с разделом Microsoft Basic Data и FAT32. На macOS подписаны
`oddisplay.sys` и `odresize.exe` одним временным сертификатом для подписи
кода. INF совпал с результатом сборки, включая CRLF. Ключ использовался
во временном каталоге и в образ не включён. Состав и повторение описаны
в [методике](../testing/DISPLAY.md#s10-22-delivery).

Девять проверок Python прошли, в том числе отказ при существующем
каталоге, ошибке хеша и проверка неизменности подготовленной копии
при замене исходника. После чтения через 7-Zip 26.05 все шесть файлов
в `OD8/Display` совпали с пакетом побайтно. Повторная проверка Authenticode
прошла для обоих PE относительно приложенного сертификата. Изменение
одного байта SYS в извлечённой копии привело к отказу проверки подписи
даже с соответствующим изменением SHA-256 в локальном манифесте.
Сборщик диска отклонил эту копию до запуска записи и не оставил образа.

В [тесте NVMe](../../crates/od-machine/src/nvme/tests.rs) копия образа
подключена контроллеру только для чтения. IDENTIFY показал 68 662
сектора по 512 байт и установленный признак защиты. Контроллер отклонил
запись в LBA 0 со статусом 0/0x20. Через очереди в гостевой памяти
выполнены 8 583 чтения, включая последнюю неполную страницу. Все байты
полученных данных совпали с файлом. Это проверка модели устройства.
Драйвер NVMe Windows в ней не участвовал.

Локальный образ размером 35 154 944 байта имеет SHA-256
`d550d3b77849d56aa0f15ce5ca4bdd6faa2aed3d1e25f3474f61f9642a3b0c7c`.
Сертификат действителен до 16 января 2027 года, 14:00:41 UTC.
Отпечаток SHA-256 сертификата
`af51015934b7eb042e3fb543aa78c4d933a2d0b68d4f7ebf901504b952f8d39d`.
При новой сборке создаётся новая пара ключей.

Повторное ревью Sol high пройдено после проверки подписей именно
подготовленной копии, ограничения ACL временного каталога WDK и
исправления вызовов SignTool. На macOS подготовлена диагностическая
версия без CAT. Код ветки WDK и установщика проверялся чтением.
Предъявление этого образа работающей ОС, доверие в госте, установка
через PnP и загрузка драйвера не подтверждены. См. [ISSUE-905](../KNOWN_ISSUES.md#issue-905).

<a id="s10-22-attached"></a>
#### S10-22. Подключение проверенного образа через раннер (2026-12-26)

В `66bef74` команда `windows-install run` передаёт явную пару
`--display-test-disk` и `--display-test-sha256` для установленной
системы в сборке `s8-20-nvme-fixture`. До очистки каталога установки
и ротации журналов раннер проверяет расположение исходного файла.
В `boot-firmware` хеш сверяется с прочитанными байтами, которые
переходят в память контроллера. Повторное открытие файла при сбросе
не требуется. Системный диск остаётся первым и сохраняет кэш записи,
второй NVMe получает отдельный идентификатор и защиту от записи.

Пройдены шесть тестов параметров, проверки образа и сброса, а также
[отдельный тест](../testing/DISPLAY.md#s10-22-delivery) с локальным
[образом](#s10-22-delivery). Аргументы `plan_installed` приняты
парсером загрузчика вместе с `--phase-log` и `--stop-snapshot`.
Проверены отказы для неполной пары, другого хеша, неверного размера,
ссылки на системный диск и расположения файла в каталогах очистки.
Изменение и переименование исходника после чтения не повлияли на копию.

В конфигурации с двумя vCPU после запроса ACPI Reset оба диска перенесены
на новую плату. Сохранились порядок, содержимое и доступ к записи только
для первого диска. В конфигурации с четырьмя vCPU после запроса сброса
прочитаны все 68 662 сектора тестового диска. Их SHA-256 совпал с
зафиксированным при подготовке. Отдельно повторены чтение через
гостевые очереди и отказ контроллера на запись.

При повторном ревью Sol high проверены совместимость с журналами запуска,
защита пути перед очисткой, размер диска в диагностике и передача после
ACPI Reset. Нерешённых замечаний по этому изменению нет. Все проверки
выполнены без запуска Windows. Параметры CLI действуют на один запуск,
проверка хеша не добавляет сертификат в доверенные. Для PnP необходима
отдельная проверка с каталогом по [ISSUE-905](../KNOWN_ISSUES.md#issue-905).

<a id="s10-22-presence"></a>
#### S10-22. Проверка адаптера до изменения Driver Store (2026-12-26)

При передаче только пути образа и хеша `windows-install run` добавляет NVMe. В используемой
[конфигурации платы](../../crates/od-machine/src/firmware_board.rs)
с 2 или 4 vCPU отсутствует функция дисплея 00:03.0. Тестовый профиль
[PCI](../specs/DISPLAY_DEVICE.md#31-pci-profile-дисплея-s10-12-test-only)
создаёт её на одном vCPU. В [прямом запуске](#s10-22-pci-boot) и [пакете VM](#s10-22-pci-bundle) с несколькими чередуемыми vCPU
переназначение BAR выполняется при исключительном доступе к карте
памяти на границе инструкции. Штатный запуск пока ограничен [ISSUE-904](../KNOWN_ISSUES.md#issue-904).

В `5534c2b` после проверки подписей и членства в каталоге [установщик](../../guest/windows/drivers/display/install-display.ps1)
теперь проверяет наличие полного Hardware ID из INF в списке присутствующих
устройств. Ошибка опроса и отсутствие устройства останавливают скрипт
до `pnputil /add-driver`. В PowerShell 7.4.13 на macOS
[тест](../../guest/windows/tests/install_display_presence_test.ps1)
выполнил эту функцию с подставными ответами PnP. Он сверил идентификатор
с INF, проверил регистр, частичное совпадение, отсутствие устройства,
ошибки перечисления и чтения свойства, порядок вызовов. Windows PowerShell
5.1 и реальные устройства в этой проверке не участвовали.

С обновлённым установщиком выпущен второй локальный диагностический образ
`work/vms/s10-display-pci-20261226/oddisplay.raw`, 35 154 944 байта.
SHA-256 образа
`4fef7e985964f9f44d4963b9efc4946b2a072c01df9ec1863b64c8a7bf11e3da`.
Отпечаток SHA-256 тестового сертификата
`ef8567528187e28c50173d095532408a43daa832306c6e844861e457efab1d4a`.
Срок действия до 16 января 2027 года, 15:27:00 UTC. Ключ подписи
создавался во временном каталоге. Пройдены девять тестов упаковки,
проверки подписи SYS и EXE до и после извлечения и побайтовое сравнение
всех шести файлов. [Обе проверки NVMe](../testing/DISPLAY.md#s10-22-delivery)
прошли с этим образом, включая передачу всех секторов по гостевым очередям,
отказ записи и сверку хеша после ACPI Reset в конфигурации с четырьмя vCPU.

Sol high проверил установщик, изолированный тест и совместимость упаковки.
Пакет macOS всё ещё не содержит CAT и останавливается до опроса PnP.
Для проверки загрузки и привязки драйвера нужны [пакет WDK](../KNOWN_ISSUES.md#issue-905)
и гостевая ОС с целевым устройством.

<a id="s10-22-pci-boot"></a>
#### S10-18/22/23. Запуск GOP и доставка носителя на одной плате PCI (2026-12-26)

Для [прямого лабораторного запуска](../testing/DISPLAY.md#s10-22-pci-boot)
добавлен `boot-firmware --display-test-pci` в сборке
`s8-20-nvme-fixture`. Требуются один записываемый `system.raw`,
пара параметров проверенного образа, PCI NVMe, объединённый интерпретатор,
2 или 4 чередуемых vCPU и `--no-turbo`. Параллельное исполнение исключено.
Временная функция `00:03.0` соответствует ID в INF. Оба framebuffer
доступны через [BAR1 и BAR2](../specs/DISPLAY_DEVICE.md#31-pci-profile-дисплея-s10-12-test-only).
Прошивка `55d3346` сверяет исходные ресурсы, включает MSE через ECAM
и обращается к регистрам GOP. Гостю передаётся один GOP для экрана 0.

Первый прогон остановился после записи MSE. Сигнал об изменении
PCI-карты преждевременно завершал обработку NVMe, а планировщик получал
следующий квант без выполненных инструкций и без затрат времени
устройства. Теперь только цикл исполнения инструкций проверяет этот
сигнал. Обработка NVMe сохраняет обычное условие остановки. Владелец
платы применяет изменения карты после освобождения ссылок кванта
до следующего гостевого доступа. Счётчики инструкций не корректируются.

В тесте с короткой ROM гость прочитал ID, три BAR и сброшенный
Command через CF8/CFC, включил MSE через ECAM, проверил Command
и подпись ODFB. После записи двух разных пикселей он прочитал оба,
вывел `P` в COM1 и вызвал ACPI Reset. Второй вызов `boot` с переданными
дисками повторил проверки. В каждом проходе выполнено ровно 66 инструкций.
Проверены режимы RW и RO. Полный цикл перезапусков CLI этот тест не вызывает.
Отдельный тест с реальным образом проверил защищённый носитель на
четырёхпроцессорной плате с PCI-дисплеем.

На Apple M3 Max, macOS 26.7.4 (25G429), rustc 1.99.0 и Apple clang 21.0
прошли шесть запусков UEFI. Сборки и проверки выполнялись последовательно
с одним рабочим потоком и `nice +10`. Использованы синтетический FAT32
с `ebs.efi` и [диск драйвера](#s10-22-presence) размером 35 154 944 байта.
В каждом снимке он остался вторым NVMe с защитой от записи. Повторная
проверка SHA-256 исходного образа прошла. В таблице приведены счётчики
выполненных инструкций для воспроизведения. В этих сценариях работал BSP,
дополнительные процессоры остались в ожидании SIPI.

| Конфигурация | `ebs` с первого диска | `gop` из ROM |
|---|---:|---:|
| Фиксированный дисплей, 2 vCPU | 4 840 229 | 8 137 659 |
| PCI, 2 vCPU | 5 476 760 | 8 774 960 |
| PCI, 4 vCPU, xHCI | 21 579 367 | 24 876 831 |

- `ebs` подтвердил доступ к памяти после `ExitBootServices` строкой
  проверки GOP и завершающим `!`. Пиксель в начале дампа равен
  `56 34 12 00`. Кадр 1024×768, stride 4096, generation 1,
  SHA-256 `b165d3f9b2fcb57fd197c30a3211ff225fd8e47fd472da25d852b6ca6f2cd0d2`.
- `gop` вернул `EFI_SUCCESS`, останов прошивки 0x21, detail 0.
  Кадр 640×480, stride 2560, generation 15, четыре установки режима,
  SHA-256 `d55dc0933410a97cfb907717b9af05c64268771da6b1897f69bda751da1bc714`.
  Для каждого из трёх дампов расхождений с `bars` при допуске 0 было
  0 из 307 200 пикселей. В обоих сценариях кадры с PCI побайтно
  совпали с контролем.

В `4a3746c` проверено переназначение BAR через ECAM и CF8/CFC.
Для 2 и 4 vCPU тестовая ROM выполнила 18 инструкций на BSP. Она
прочитала новое значение базы экрана 1 через перемещённый BAR0.
Проверки чтения по всем трём старым адресам подтвердили отсутствие
прежних отображений.

В трёх последовательных прогонах теста изменения размера в `623b405`
запись ODEI v2 поступила через канал
`InputChannel` на ту же модель платы с двумя vCPU и xHCI. Синтетический
гость включил протокол драйвера и прочитал из BAR0 запрос 1280×720.
Он применил режим и подтвердил запрос, скопировав из события его номер.
Исполнитель зафиксировал один корректный запрос, дисплей показал
`Accepted` и активные 1280×720. В этом тесте интервал опроса равен нулю.
Изменение [реального окна macOS](#s10-23-host) проверялось отдельно.

В прошивке прошли 455 тестов без лабораторной опции и 459 с ней.
В обеих конфигурациях прошли по 74 выбранных теста модели, в том числе
прежние проверки дисплея и NVMe. У исполнителя прошли 27 проверок
дисплея и канала ввода и отдельно одна проверка с диском драйвера.
Sol high повторно проверил исправление остановки NVMe, код прошивки,
модель платы и тесты исполнителя. Открытых замечаний к этому изменению нет.

Лабораторная плата использует локальный VID `0x4F44`. Обычный запуск
`windows-install run` сохраняет прежнюю конфигурацию. В диагностическом
пакете нет [каталога WDK](../KNOWN_ISSUES.md#issue-905).
Загрузка Windows, PnP, работа KMDOD в ОС и одновременная передача
двух экранов исполнителем остаются [открыты](../KNOWN_ISSUES.md#issue-904).
Это испытание не загружает компоненты Direct3D.

<a id="s10b-ddi"></a>
#### S10B-03/06. Драйверный путь Direct3D 11 на стенде (2026-12-26)

В `f55403d` [адаптер DDI](../../guest/windows/drivers/display/src/od3d11_ddi.c)
заполняет ограниченные таблицы `D3D11DDI_DEVICEFUNCS` и
`DXGI_DDI_BASE_FUNCTIONS`. В тестовом интерфейсе начальная эпоха и
диспетчеризация передаются при создании устройства. В
[UMD](../../guest/windows/drivers/display/src/od3d11.c) находятся
ресурсы и привязки. Команда передаётся как запись без указателей
и отдельные входные данные. Доступ к регистрам, контроль владельца,
подготовка входа в RAM и повторная проверка совпадения эпохи и номера
операции перед подтверждением принадлежат
[ядру KMD](../../guest/windows/drivers/display/src/odgx.c).
[Код стенда](../../tests/system/odgx_bus.c) делает выделенную копию
входных данных. Вызовы выполняются последовательно в одном процессе.
Системного разделения адресных пространств на этом стенде нет.

В профиле доступны одна поверхность RGBA8 до 800×600, один неизменяемый
буфер из трёх позиций, VS и PS из подмножества SM4, CLEAR, DRAW
треугольника и PRESENT. Неподдерживаемые привязки, форматы и операции
отклоняются. Рендеринг выполняет Metal. После проверки результата
KMD подтверждает снятие изображения из очереди. Только затем обработчик
стенда сверяет эпоху, режим и счётчик смены режима, переносит копию BGRX
в framebuffer и уведомляет обычный дисплей о новом кадре.

В [проверках на macOS](../testing/DISPLAY.md#s10b-ddi) переносимые
UMD и KMD прошли ASan и UBSan. Выполнена кросс-сборка объектного файла
ядра KMD для AMD64 и тестовой DLL для AMD64 по заголовкам WDK.
В таблице экспорта только `Od3D11TestCalcPrivateDeviceSize` и
`Od3D11TestCreateDevice`. Кросс-сборка DLL и тест C-кода на Mac
проверяют разные свойства драйвера.

Вызовы переносимого UMD прошли через KMD, регистры `MachineBus` и Metal
до дисплея. Сверены 1 920 000 байт каждого из двух кадров и такие же
копии из IMAGE. Сначала получен фон RGB (25, 25, 112), затем жёлтый
треугольник на этом фоне. Независимый расчёт даёт 60 000 покрытых
пикселей из 480 000. Поколения дисплея 1 и 2. Повторно прошли два
существующих теста Metal с заливкой и программируемой отрисовкой.

Второй прогон вызвал таблицы D3D11 и DXGI через
[прямой клиент DDI](../../guest/windows/tests/od3d11_ddi_test.c).
Отрицательные случаи охватывают начальные данные поверхности, выбор
mip или среза вне разрешённого диапазона, число срезов, отсутствие
топологии, выбор линий и четыре вершины. Обработчик ошибки вызывался
без передачи команды в KMD. После выбора списка треугольников штатный
DRAW и PRESENT дали те же два точных кадра. В этой проверке Clang
сформировал типы по WDK ARM64, затем подготовил из промежуточного
представления код для macOS. PE-файлы в процессе не исполнялись.

При ревью Sol high уточнены отказ при неподдерживаемой топологии,
параметрах поверхности и представления, передача начальной эпохи, а
также закрытие сессии при потере устройства. После истечения локального
срока ожидания KMD хранит номер принятой операции. При закрытии или
сбросе он может дождаться позднего DONE и подтвердить его без повторной
отправки и публикации. Повторное ожидание уже принятого RESET не
генерирует второго RESET. Проверены отказ OPEN до завершения ожидания
даже при состоянии OFF и очистка старого локального контекста без
повторного RESET в новой эпохе после внешнего сброса. Повторное ревью
Sol high пройдено, включая проверку ошибок при уничтожении устройства.

Ограниченный интерфейс не регистрируется в DXGI как системный адаптер,
не входит в INF display-only минипорта и не объявляет FL 10_0.
Для Windows остаются транспорт между процессом и ядром, привязка
очереди к шине и дисплею WDDM, вызовы штатного runtime и обязательные
возможности [ISSUE-900](../KNOWN_ISSUES.md#issue-900). Приёмка B1–B5
открыта. Сравнение производительности не проводилось.

<a id="s10b-x64-ddi"></a>
#### S10B-03/06. От гостевых вызовов D3D11 и DXGI до framebuffer (2026-12-26)

Для обновлённого образа и результатов см. [пакеты UMD и KMD](#s10b-packet).

В `64ea520` [программа AMD64](../../guest/windows/tests/od3d11_guest.c) вызывает
тот же клиент таблиц DDI, UMD и KMD, что и [проверка на хосте](#s10b-ddi).
В этом опыте все четыре части исполняет интерпретатор x86-64. На хосте
остаются модель шины, обработчик очереди, перевод шейдеров, Metal
и независимая проверка памяти. Загрузчик теста размещает в гостевой
RAM секции PE, вершины и токены VS и PS. Тест не подключает нативную
библиотеку с реализацией гостевых вызовов.

Две [сборки](../testing/DISPLAY.md#s10b-x64-ddi) с Clang и заголовками
SDK/WDK 10.0.26100.0 дали одинаковые PE и плоские образы памяти. Для
этого клиента выбраны `-Oz -mno-sse2`. В других проверенных вариантах
компилятор выдавал неподдерживаемые простым профилем NOP с несколькими
префиксами и MOVSD из памяти в XMM. Состояние x87 и SSE задано явно.
Набор инструкций эмулятора не изменялся. Импорты и перемещения отсутствуют.
Адрес входа `0x103751`, размер образа RAM 24 808 байт, SHA-256
`081e5d7125b4d11b9a715c563d064bf9cd03ea8b5d36129d8ae3a280690a9131`.
Проверены отказ от перезаписи результатов и отказ разбора 11 изменённых
вариантов PE, включая неверную базу, точку входа, импорты, перемещения
и пересечение секций.

Гость сам задал режим 800×600 и открыл очередь. Устройство приняло
12 команд с последовательными номерами 1…12. Созданы поверхность,
вершины и два шейдера, затем выполнены CLEAR, PRESENT, DRAW и второй
PRESENT. Гость освободил поверхность и три входных ресурса и завершил
сеанс через RESET. Исполнение дошло до HLT с нулём в EAX за
11 541 803 шага интерпретатора, включая продолжения REP. Начало
таймаута каждой команды определяется в момент её отправки, после
обновления часов устройства.

Для обоих кадров проверены все 1 920 000 байт промежуточной копии KMD
и столько же байт опубликованного framebuffer. Поколение 1 содержит фон
RGB (25, 25, 112), поколение 2 добавляет 60 000 жёлтых пикселей.
KMD читает IMAGE до ACK. Получив подтверждение, гостевой код копирует
кадр в framebuffer и перед публикацией повторно сверяет эпоху, режим,
состояние слота и поколение дисплея.

При втором запуске того же образа стенд сбросил очередь после первого
кванта REP при копировании в framebuffer. Гость обнаружил смену эпохи
и завершился с диагностикой `0xd3110007`. Записей в регистр публикации
не было, поколение экрана осталось нулевым. Сценарий проверяет запрет
публикации и не требует отката записанных в память байтов.

После замечаний Sol high исправлены продолжение REP, проверка типов
удалённых ресурсов и повторная проверка эпохи. Повторное ревью пройдено.
В `graphics_lab::` прошла 81 проверка. Два теста с внешними файлами
запущены отдельно. Проверены оба нативных моста C и образ AMD64.

В этом опыте проверка заканчивается на framebuffer. Для [первого оконного
теста](#s10b-window) использовалась другая гостевая программа. Расширение
опыта с DDI до VMHost описано [ниже](#s10b-ddi-window). В этой конфигурации один клиент
на CPL0, обе части драйвера в одном адресном пространстве. Нет проверки
системного загрузчика, DXGI runtime, защищённого транспорта WDDM и
полноты FL 10_0. Ограничения [ISSUE-900](../KNOWN_ISSUES.md#issue-900)
и условия B1–B5 сохраняются. Это проверка корректности, без оценки
выигрыша в производительности.

<a id="s10b-ddi-window"></a>
#### S10B-04/06. От DDI в гостевой памяти до окна macOS (2026-12-26)

В `49d7124` для [сценария](../testing/DISPLAY.md#s10b-ddi-window) `graphics-x86-ddi`
использован тот же [образ AMD64](#s10b-x64-ddi) с собственным клиентом
DDI, UMD и KMD. В подписанной локально копии VMHost с Hardened Runtime
выполняется [тот же интерпретатор](../../crates/od-host/src/graphics_lab/display/d3d11_guest.rs),
что и в тесте без окна. Гостевой код пишет команды в регистры, Metal
выполняет CLEAR и DRAW. Из двух опубликованных гостем кадров владелец
дисплея передаёт через ODFT итоговый кадр после завершения программы.

На Mac с Apple Silicon в обоих запусках до RESET зафиксированы эпоха 1,
DRAW 7, PRESENT 8 и значение события Metal 8. Программа выполнила
12 команд и две публикации. После RESET зафиксирована эпоха 2.
До HLT с нулевым статусом выполнено 11 541 803 шага. Режим менялся
один раз. Вне экрана [проверка](../../tests/system/graphics_lab_smoke.py)
сопоставила трассы гостя, VMHost и viewer и независимо рассчитала маску
по центрам пикселей. В поколении 2 совпали все 1 920 000 байт BGRX
для 800×600, включая 60 000 жёлтых пикселей и 420 000 фоновых.

В первом прогоне с `--window` кадр поступил в viewer. Сессия macOS была
заблокирована, окно оставалось невидимым для показа
(`occlusion_visible=false`). Проверка остановилась по таймауту
до получения drawable.

После разблокировки сессии на том же Mac 2026-12-26 повторена
[проверка](../testing/DISPLAY.md#s10b-ddi-window) с теми же локальными
бинарниками, одним рабочим потоком и `nice +10`. В первом запуске
`--dump-frame` подтвердил поколение 2, одну смену режима и fence 8.
Во втором запуске `--dump-drawable` подтвердил `presented=1` именно
для поколения 2 в окне 800×600. Трассы владельца совпали. Каждая
из двух проверок независимо сопоставила с эталоном все 1 920 000 байт
без отличий. [ISSUE-906](../KNOWN_ISSUES.md#issue-906) закрыта для
лабораторного профиля 8.

Сборка с явным выбором лабораторного образа отвергла укороченный файл
и замену одного байта при прежней длине. Обычные VMHost и viewer
отвергли профиль 8, в том числе при прямом запросе с открытым сокетом.
Для этого запуска не требуется передавать VMHost путь к гостевой программе.

Повторное ревью Sol high пройдено после исправления записи коротких
участков гостевой RAM и учёта времени RESET. Обновление часов до и
после пересоздания Metal исключает подтверждение просроченной работы.
В тесте сдвиг на 2 001 мс до обработки или во время пересоздания оставляет
устройство в DISABLED. Отдельно проверена запись от 1 до 7 байт.

На Apple M3 Max с macOS 26.7.4 (25G429) в группе `graphics_lab::` прошли 83 теста, два сценария с внешними
файлами запускались отдельно. Проверены оба C-моста и гостевой образ AMD64.
Первый прогон выявил старое ожидание отказа для номера 8 при включённом
образе. После исправления теста проверена граница допустимых номеров
для обеих сборок и отказ для профиля 8 с дескриптором синхронизации.
В отдельном тесте AMD64 при переносе ошибочно использовался режим 3×2
из другого сценария. Теперь оба запуска сверяют 800×600, шаг строки 3 200
и BGRX. После RESET повторно прочитан весь итоговый кадр. При внешнем
сбросе во время первого копирования событие Metal достигло значения 6
в эпохе 1, а поколение дисплея осталось нулевым.
Прошли 12 тестов Swift и внеэкранные проверки семи прежних профилей.

Проверялась корректность в лабораторной сборке. Команды гостя выполняются
на одном CPL в общем адресном пространстве. Этот эксперимент не загружает
дисплейный пакет с диагностического диска и не проверяет Windows runtime,
приёмку B1–B5 или производительность приложений на Direct3D.

<a id="s10-22-efi-delivery"></a>
#### S10-22. Подписанный пакет прочитан из гостя (2026-12-26)

В `16567b2` при [проверке без ОС](../testing/DISPLAY.md#s10-22-efi-delivery)
первый диск содержит только загрузочное приложение UEFI. На плате
с двумя чередуемыми vCPU, PCI-дисплеем и вторым NVMe
приложение выбрало раздел Basic Data на `00:08.0`, проверило признак
`read_only` в Block I/O и прочитало все файлы через Simple File System.
Ограничение по размеру и дополнительное чтение на границе EOF применяются
к каждому файлу. В первом опыте проба перепутала функцию и номер
устройства в PCI node. После исправления пройдена проверка пути до тома.

Образ из [проверки PCI](#s10-22-pci-boot) остался неизменным.
Его SHA-256 до и после исполнения равен
`4fef7e985964f9f44d4963b9efc4946b2a072c01df9ec1863b64c8a7bf11e3da`.
Гостевая UEFI вычислила SHA-256 каждого файла. Хост независимо прочитал
файлы из каталога сборки и сопоставил все шесть пар длины и хеша
с сообщениями COM1. Исполнение завершилось маркером COMPLETE и HLT.

| Файл в `\OD8\Display` | Байт | SHA-256 |
|---|---:|---|
| `oddisplay.sys` | 37 832 | `470f7df75a36011057d6f01679689ea5b590a28a92528759f9238eaf5745ecf4` |
| `odresize.exe` | 151 240 | `107cbef1f255d3ec2b277c5baedfdec590901241873f8e83a38111d05838fc6e` |
| `oddisplay.inf` | 1 009 | `a76407ebdb89eb7dac5b44f701e5f38e4879070fbba640b6047cd194ec292bd0` |
| `install-display.ps1` | 4 399 | `f1a434afe1209dfcafd5bc710b8d07d0982f677d31021bdff01d6b71251f0e56` |
| `oddisplay.cer` | 1 107 | `ef8567528187e28c50173d095532408a43daa832306c6e844861e457efab1d4a` |
| `oddisplay.package.json` | 828 | `9893ff5214335400dfbd9b590bb3d58ade6c9ba22ec95933769ba25922c44e45` |

При замене одного байта SYS в копии исходного каталога проверка
отклонила именно эту запись. Нулевой хеш диска отклонён до запуска.
Ревью Sol high пройдено. На хосте повторно проверены отпечаток
сертификата и Authenticode для SYS и EXE в исходном пакете и после
извлечения с диска. Этот опыт устанавливает совпадение доставленных байтов.
Загрузка SYS и признание пакета системой Windows требуют проверки
с [подписанным каталогом WDK](../KNOWN_ISSUES.md#issue-905).

<a id="s10-22-wdk-export"></a>
#### S10-22. Доставка набора с каталогом драйвера (2026-12-26)

У процедуры доставки были две несовместимости. В `09de63a` проверка
на хосте требовала ровно шесть файлов и отклоняла каталог из семи
файлов ещё до запуска гостя. Приложение UEFI читало только шесть имён.
Кроме того, проверка подписей требовала Windows и SignTool
в той же системе, где запускался `od-image-tool`. Этот инструмент
[импортирует](../../tools/image-tool/src/lib.rs) `storage_io` и
`storage_policy`, [доступные только на Unix](../../crates/od-host/src/lib.rs).
Прежняя инструкция не давала рабочего пути между этими средами.

В `d4978a2` [подготовка носителя](../testing/DISPLAY.md#s10-22-wdk-export)
разделена на два запуска. После проверки подписей и членства INF и SYS в
CAT экспортёр Windows передаёт каталог `package/` и манифест
`delivery-manifest.json`. Полученный независимо от файлов SHA-256
манифеста связывает все семь файлов при создании образа на macOS.
Обычный путь для диагностического пакета остаётся отдельным.

В [гостевой проверке](../../firmware/uefi/tests/apps/display-delivery/main.rs)
после обязательных файлов открывается `oddisplay.cat`. Только отсутствие
этого имени допускается при открытии. Хост [сверяет данные](../../tests/system/display_delivery_smoke.py)
с набором имён для формата манифеста. Для пакета WDK обязательны все семь файлов. Повтор на [диагностическом диске](#s10-22-efi-delivery)
с тестовой подписью дал все шесть совпадений.

На трёх дополнительных дисках через второй NVMe и гостевую UEFI
проверена передача собственных тестовых данных. В каждом случае хост
сверял диск с зафиксированным при создании SHA-256 до и после чтения.
Набор повторял имена и представление хешей WDK. Вместо настоящего CAT
использован явно неподписанный файл из 8 193 байт. Его содержимое
начиналось с `NOT A SIGNED CATALOG. TRANSPORT TEST ONLY.` и LF, затем
последовательность байтов 0…255 повторялась до нужной длины.

| Вариант | Результат чтения через COM1 |
|---|---|
| Полный набор | Все 7 размеров и SHA-256 совпали с исходными |
| Без CAT на диске | Хост отклонил результат с 6 именами вместо 7 |
| Изменён младший бит последнего байта CAT | Размер совпал, хост отклонил хеш CAT |

SHA-256 контрольного файла равен
`6c8225f19c0481e74e51b961e978772f2af4e9f60efbc7451fcf4b3f847e7321`.
Хеш после изменения равен
`d3592542a839a994d7313706407625a25fb99bd642c007dd8d6ac9391028ecfa`.

В дополнительном прогоне на macOS входной манифест для семи
контрольных файлов подготовлен отдельно в формате экспорта. Вызов
экспортёра на macOS завершился отказом до публикации. Импорт с
нулевым хешем отклонён до создания образа. С ожидаемым хешем
`3bb3f434c9e7295d2e667d75cb3d7df6d8b7b0a0721f386ef15c71153b08f458`
штатный `od-image-tool` собрал диск FAT32. У образа размер
35 154 944 байта и SHA-256
`258ddedcc1de2eeaab99c5ca5b7edc473d58fba77e13a982d36697cc76bad2f5`.
При повторе из итоговой версии получен диск с SHA-256
`578ef0ffded52c2a874c46f84c48dcf41f5cda7ab19682e263dcb1d15f8b15b5`.
В обоих запусках после загрузки с отдельного ESP гость прочитал
все семь файлов со второго NVMe. Хост получил и сверил по COM1
одинаковые размеры и хеши файлов. Сами образы различаются, поэтому
для подключения требуется `output_sha256` конкретного прогона.

Обычный режим использован для контрольной сборки ещё одного диска
из исходного диагностического пакета. После извлечения с помощью
`7zz` все файлы совпали побайтно. Подписи Authenticode для SYS и EXE
проверены при сборке и после извлечения. UEFI прочитала все шесть
файлов. На macOS также проверены разбор трёх сценариев PowerShell и
условие наличия устройства на тестовых ответах PnP.

Всего прошли 27 модульных тестов Python, включая 3 для подписываемого
пакета, 16 для передачи и сборки диска и 8 для проверки данных гостя.
В модульных тестах экспорта результат проверки Windows задавался явно.
При отказе подписи или изменении манифеста во время проверки итоговый
каталог не создавался. На macOS проверены отказы при изменении SYS
и несовпадении SHA-256 диска до запуска гостя.

На ревью Sol high выявлен риск подмены данных в общей папке вывода
при проверке на Windows. Проверка перенесена в закрытый системный
временный каталог. Хеш выдаётся по байтам, запомненным до проверки
и повторно сверенным перед публикацией. Для Windows экспорт требует
Python 3.13 или новее. Повторное ревью прошло без замечаний.
Сборки и тесты запускались последовательно с одним рабочим потоком
и `nice +10`.

Windows не запускалась. Действие ACL и SignTool в Windows, выпуск
настоящего CAT, его подпись, членство INF и SYS и установка через PnP
остаются открытыми по [ISSUE-905](../KNOWN_ISSUES.md#issue-905).

<a id="s10b-packet"></a>
#### S10B-03/06. Обмен UMD и KMD в госте AMD64 (2026-12-26)

В `267a620` в [новой версии программы](../testing/DISPLAY.md#s10b-packet)
пользовательская часть сериализует команду и входные данные
в [пакет](../../protocols/guest/GRAPHICS_PROTOCOL_V1.md#umd-kmd).
KMD проверяет владельца, сохраняет копию до разбора, проверяет номер
и структуру и только затем обращается к MMIO. Один пакет содержит
до 4 168 байт. Ответ размером 56 байт несёт статус и метаданные.
Повторный вход на том же контексте запрещён. Между сторонами нет
указателя на структуру запроса или отдельного указателя на шейдер.

С заголовками 10.0.26100.0 на Apple Silicon собраны объект AMD64 KMD
с `ntddk.h`, статическая библиотека и тестовая DLL с адаптером DDI.
Две последовательные сборки гостя дали побайтно одинаковые файлы.

| Файл | Байт | SHA-256 |
|---|---:|---|
| `od3d11_guest.exe` | 17 920 | `dbba368df08bddf38dcd9e4c05af7b99f2a689c6278cb4449d39f5699c37fe07` |
| `od3d11_guest.bin` | 28 976 | `a6ed0952354abacd513955a948e84997e63dbc29a3cd79c3639eb66653a17919` |

В гостевом клиенте восемь ошибочных вызовов DDI остались локальными.
До завершения клиента прошло 13 обменов, включая OPEN, две публикации
и освобождение четырёх ресурсов. Гость выполнил 12 команд очереди
и RESET при завершении сеанса. За 11 598 978 шагов интерпретатора получены
два точных кадра 800×600. Проверен отказ при внешнем RESET во время
первой публикации. В группе `graphics_lab::` без внешних данных прошли
83 теста. Два теста с внешними данными запускались отдельно.

На ревью Sol high обнаружено, что при повреждении ответа KMD создание
вершин могло получить тот же идентификатор, что и поверхность. UMD
теперь проверяет строгое увеличение fence до принятия нового объекта.
Тест воспроизводит этот ответ и подмену номера вызова. При отказе
ссылки на объекты сохраняются, следующих отправок нет. Тесты C для
обеих частей прошли с ASan и UBSan. Повторное ревью Sol high пройдено.
Сборки и проверки выполнялись
по одной, с одним рабочим потоком и `nice +10`.

Оба варианта моста на macOS прошли сквозную проверку Metal. Третья
сборка из итоговых исходников повторила оба файла побайтно. Сборка
`od-host` отклонила укороченный образ и отдельно подмену одного байта
при правильной длине. С проверенным образом собраны VMHost и viewer.
В [проверке VMHost](../testing/DISPLAY.md#s10b-ddi-window) с подписью
ad hoc кадр прошёл через ODFT. Установлены одна смена режима, поколение 2
и fence 8. Вне экрана совпали с эталоном все 1 920 000 байт BGRX.
Во время проверки сессия macOS была заблокирована. Результат
[`presented=1`](#s10b-ddi-window) относится к предыдущей сборке.
Для обновлённого образа остался повтор с видимым окном.

Работа UMD и KMD в одном адресном пространстве проверяет формат
и обработку команд. Системная изоляция, загрузка через WDDM и выдача
уровня возможностей Direct3D для приложений остаются открытыми.
Лабораторные компоненты 3D не включены в пакет display-only.

<a id="s10b-pci"></a>
#### S10B-00/01/03. PCI-функция для гостевого DDI (2026-12-26)

Для лаборатории без ОС владелец отдельно разрешил `4F44:0002`.
В [профиле DDI](../specs/VIRTUAL_BOARD.md#s10b-pci) функция `00:0b.0`
открывает MMIO существующей очереди через собственный BAR0.
[Код устройства](../../crates/od-machine/src/graphics_lab/pci.rs)
использует имеющиеся PciEcam, Type0Config и GraphicsDevice. При переносе
BAR сохраняются очередь и созданные на GPU объекты. Отключение доступа
закрывает обе области, а отключение только Bus Master Enable запрещает
захват нового входа из RAM. Переданная ранее копия остаётся неизменной.

В `c358722` прошли все 28 тестов группы `graphics_lab::` крейта
`od-machine`. После переноса BAR принята команда CLEAR для живого
TARGET. В тестах проверены также снятие доступа при незавершённой
операции, запрет повторного назначения занятого слота, неверная ширина,
выравнивание, отказ выделения и успешный повтор с тем же номером.
При попытке RESET во время исполнения получен BUSY. После подтверждения
результата сброс перевёл очередь в эпоху 2 и сохранил Command. Устаревшее
завершение отклонено. Повторное ревью Sol high пройдено после исправления
подтверждения TARGET и порядка сброса в тесте.

[Загрузочный код гостя](../../guest/windows/tests/od3d11_guest.c)
читает конфигурацию через ECAM, сверяет ID, класс, ревизию, заголовок
и размер, восстанавливает адрес после пробы. После включения доступа
проверяет MAGIC и VERSION и только затем выбирает режим дисплея.
В KMD передаётся база из BAR0. После остановки очереди гость снимает
оба бита разрешения. При сбое начальной проверки очереди команд нет.
Старые профили без DDI используют прежнюю карту.

В [сквозном тесте](../../crates/od-host/src/graphics_lab/display/tests/d3d11_guest.rs)
исполняется один и тот же образ AMD64. При BAR0 = `0xFC80_0000`
положительный запуск занял 11 599 049 шагов интерпретатора. Гость
выполнил 12 команд с fence 1…12 и RESET. Получены два кадра 800×600
с очисткой и отрисовкой треугольника через Metal. Оба кадра сверены
с независимым расчётом. Повтор с BAR0 = `0xFC40_0000` дал те же байты
и поколения. В обоих случаях трасса содержит 13 обращений к ECAM по
четыре байта, включая пробу BAR0 и проверку Command после включения
и выключения. Все 12 записей SUBMIT пришли по адресу BAR0 + `0x18`.

При отсутствии функции гость прочитал только ID. Для назначений 0
и `0xFCC0_0000` получено по пять чтений конфигурации. Все три запуска
завершились с EAX = `0xd311000b` до записи в ECAM, смены режима
и отправки команд. Внешний RESET при копировании первого изображения
после fence 6 привёл к EAX = `0xd3110007`. Поколение дисплея осталось
нулевым, гость отключил доступ к устройству.

В [двух сборках](../testing/DISPLAY.md#s10b-x64-ddi) байты каждого файла
совпали. Плоский образ привязан к [сборке хоста](../../crates/od-host/build.rs)
по длине и SHA-256. Сборка отклонила укороченный на один байт образ
и отдельно образ с изменённым последним байтом.

| Файл | Байт | SHA-256 |
|---|---:|---|
| `od3d11_guest.exe` | 18 432 | `7e4fa9435b89562f83425c55776a4426d4ef93a14f7e0b77b6f1635afaffbbd8` |
| `od3d11_guest.bin` | 28 992 | `84feb802b6adb89d3f5658405c0cf14dec88ba21ee75fa4fd7e3f78e614223d9` |

С PCI-образом из `cfce6ca` собраны VMHost и viewer. У VMHost проверена
подпись ad hoc с Hardened Runtime. Во [внеэкранном прогоне](../testing/DISPLAY.md#s10b-ddi-window)
через ODFT получен второй кадр с одной сменой режима и fence 8.
Все 1 920 000 байт BGRX совпали с эталоном. Сеанс macOS был
заблокирован. Видимый показ этого образа остаётся [непроверенным](../KNOWN_ISSUES.md#issue-906).

Обычный VMHost, собранный без `graphics-lab`, отклонил
`graphics-x86-ddi` при проверке аргументов. Обычный viewer с этим
VMHost не создал файлов ни с `--dump-frame`, ни с `--dump-drawable`.

Проверено форматирование изменённых файлов Rust. Команда `cargo check`
прошла для обычных библиотек и всех лабораторных целей `od-host` и `od-machine`.
В группе `graphics_lab::` хоста прошли 83 теста. Оба теста с внешними
данными прошли отдельно. Проверены гостевой образ AMD64 и два варианта
C-моста, включая вариант с таблицами DDI. Сборки и проверки выполнялись
по одной, с одним рабочим потоком и `nice +10`. После исправлений
независимое ревью кода и тестов Sol high прошло без замечаний.

Результат относится к лабораторной машине с гостевым клиентом DDI
в одном адресном пространстве с UMD и KMD. В обычной плате и в
[пакете дисплея](#s10-22-efi-delivery) функции `4F44:0002` нет.
Не проверены установка и запуск через WDDM, системный runtime Direct3D
и работа приложений Windows. Уровень возможностей не объявляется.
Измерения производительности не проводились.

<a id="s10-22-pci-bundle"></a>
#### S10-22/23. Пакет VM с PCI-дисплеем и диском драйвера (2026-12-26)

В [локальном режиме](../testing/DISPLAY.md#s10-22-pci-bundle) команда
`windows-install run` передаёт диск и SHA-256 в
[план запуска](../../crates/od-install/src/plan.rs) вместе с явным
`--display-test-pci`. План выбирает чередование 2 или 4 vCPU без Turbo
и сохраняет xHCI, реальное время простоя и кэш записи системного диска.
Гостевые записи на диск драйвера запрещены. Обычный запуск, в том числе
с одной парой пути и хеша, сохраняет `--parallel`.
[Исключение в ADR-0034](../decisions/ADR-0034-windows-install-from-iso-route.md)
ограничено топологией `InstalledTargetOnly` с одним записываемым диском.

Для [программы UEFI](../../firmware/uefi/tests/apps/display-delivery/main.rs)
добавлена проверка аппаратного профиля. Через ECAM видны `4F44:0001`
в `00:03.0`, класс `038000`, установленный Command.MSE и два адреса
framebuffer `0xF8000000` и `0xF4000000`. В слоте `00:0b.0` функция
отсутствует. При прямой загрузке с двумя vCPU и xHCI без TPM
гость прочитал все шесть файлов и запросил Shutdown после 42 768 400
инструкций. С тем же системным диском и носителем без флага PCI
получен `FAIL pci profile` после 27 726 693 инструкций. В обоих
опытах произошёл Shutdown, поэтому для успеха обязательны также
проверка маркеров и совпадение размеров и хешей по COM1.

[Системный сценарий](../../tests/system/display_delivery_smoke.py)
использует два собственных приложения EFI. При первом запуске
`installed-fixture.efi` с TPM завершает работу через Shutdown и оставляет
приватные файлы NVRAM и TPM. Временный разреженный диск длиной 64 ГиБ
содержит GPT и ESP с `display-delivery.efi`. Этот диск и состояния
используются при проверке маршрута установленной машины. Образ
[диагностического пакета](#s10-22-presence) подключён вторым NVMe,
ожидаемый SHA-256 равен
`4fef7e985964f9f44d4963b9efc4946b2a072c01df9ec1863b64c8a7bf11e3da`.

| Чередуемые vCPU | Исполнено инструкций | Ответ исполнителя | Перезапуски | Файлы |
|---:|---:|---|---:|---|
| 2 | 405 504 207 | `guest_shutdown` | 0 | 6 из 6 |
| 4 | 405 520 535 | `guest_shutdown` | 0 | 6 из 6 |

Проверены число vCPU в отчёте каждого запуска, публикация состояния
и приватность файлов, единственный маркер PCI, размеры и SHA-256
всех файлов из COM1, неизменность носителя. Системный диск и файлы
состояния сохранены между запусками. Бюджет на каждый запуск составлял
1 000 000 000 инструкций при 512 МиБ RAM. Успех теста не требует
исполнения кода на AP. На первом запуске все инструкции выполнил BSP,
отчёт указал успешный сброс кэша диска 0 на диск.

Проверка плана охватила 19 тестов. В CLI прошли 23 проверки и отдельно
тест с локальным диском. Открытые дескрипторы в модульном тесте
подтверждают передачу аргументов, протоколы ввода и вывода через них
здесь не проверялись. Независимое ревью Sol high пройдено. Проверки и
сборки выполнялись последовательно с одним рабочим потоком и `nice +10`.

Приёмка [KMDOD](../KNOWN_ISSUES.md#issue-904) и [каталога WDK](../KNOWN_ISSUES.md#issue-905)
остаётся открытой. Программы UEFI читали файлы без их запуска. Обычный
VMHost не включает этот режим. Windows не загружалась.

<a id="s10b-ddi-recovery"></a>
#### S10B-07. Восстановление гостевого DDI после RESET (2026-12-26)

На [том же стенде PCI](#s10b-pci) проверен [повторный вход](../testing/DISPLAY.md#s10b-ddi-recovery)
внутри одного запуска собственного клиента AMD64. По результатам
двух сборок с заголовками SDK и WDK 10.0.26100.0 совпали и PE, и образ
гостевой RAM. Для нового образа обновлены длина и SHA-256 в
[проверке сборки](../../crates/od-host/build.rs).

| Файл | Байт | SHA-256 |
|---|---:|---|
| `od3d11_guest.exe` | 19 456 | `2749c9e9d5b6e79d569a6a0c1aed1f78fb6721f3992e2feed66bba9b74abc9ab` |
| `od3d11_guest.bin` | 33 088 | `681208168b6121907d8b24d89c06bd1eb056bd7b0eeea589dcdbe5f060bb4a8b` |

В [клиенте DDI](../../guest/windows/tests/od3d11_ddi_test.c) первый
`pfnPresent` вернул `DXGI_ERROR_DEVICE_REMOVED` после внешнего RESET
во время копирования первого кадра. Получены шесть нормальных ответов
транспорта и один отказ. Проверены отдельные сообщения об ошибке через
`pfnSetErrorCb` при PRESENT и уничтожении устройства. Публикации не было.

[Гостевая программа](../../guest/windows/tests/od3d11_guest.c) остановила
старый KMD, затем заново создала контекст и ресурсы. PCI-функция
оставалась включённой. Попытка очистки через старое представление вернула
`E_INVALIDARG` через обработчик ошибки до передачи пакета. Во время
ожидания fence 6 эпохи 2 [стенд](../../crates/od-host/src/graphics_lab/display/d3d11_guest.rs)
повторно передал в очередь реальный ответ Metal для fence 6 эпохи 1.
Устаревший ключ отклонён, новая команда завершилась штатно.

Обычный проход занял 11 599 098 шагов интерпретатора, восстановление —
17 427 653. До сброса отправлены 6 команд, после него ещё 12.
Последовательность операций совпала с контрольными запусками.
Проверены ровно две публикации BGRX 800×600, каждый раз по 1 920 000
байт в буфере KMD и в framebuffer, с независимым расчётом каждого
пикселя. Последний PRESENT завершился с fence 8, финальный RESET
перевёл устройство в эпоху 3. HLT с EAX = 0. Обнаружение PCI и установка
режима выполнялись по одному разу.

На macOS в `graphics_lab::` прошли 83 теста. Два теста с внешними
данными прошли отдельно, один с гостевым кодом AMD64 и один с каждым
из двух вариантов C-моста. В обычной и лабораторной конфигурации
успешно выполнен `cargo check`. Сборщик отклонил укороченный образ
и отдельно образ с подменой последнего байта. В VMHost с проверенной
подписью ad hoc и Hardened Runtime запущен новый образ в штатном
для стенда режиме без инъекции. Получен внеэкранный кадр ODFT поколения 2
с одной установкой режима и fence 8, совпали 1 920 000 байт. Восстановление
проверено до framebuffer отдельным тестом. Из-за блокировки сеанса
macOS [показ в окне](../KNOWN_ISSUES.md#issue-906) для этой сборки не проверялся.

При ревью Sol high исправлены инициализация тестовых структур, ожидание
состояния OFF после RESET и проверка последовательности команд.
Повторное ревью пройдено. Сборки и тесты запускались по одному,
с одним рабочим потоком и `nice +10`. Это лабораторный путь без
загрузки Windows. Системные DDI и DXGI в Windows, приёмка B3 и
[полный уровень 10_0](../KNOWN_ISSUES.md#issue-900) остаются открытыми.

<a id="s10b-ddi-recovery-viewer"></a>
#### S10B-07. Кадр после пересоздания устройства в VMHost (2026-12-26)

[Два профиля](../testing/DISPLAY.md#s10b-ddi-recovery-viewer)
запущены на macOS с одной и той же программой AMD64
из [предыдущего опыта](#s10b-ddi-recovery). Для каждого профиля
проверены подпись ad hoc и Hardened Runtime копии VMHost.
Отдельная PCI-функция `4F44:0002` доступна только на стенде без Windows.

В сцене 9 гостевой клиент пережил RESET во время копирования первого
PRESENT. При повторном использовании номера 6 отклонён запоздалый
ответ Metal из первой эпохи. Из второй эпохи получены две публикации
дисплея. После HLT VMHost прочитал итоговый кадр и передал его через
ODFT. Проверка охватывает только итоговое изображение. Что отображалось
во время сброса, в этом сценарии не наблюдали.

| Сцена | Шагов AMD64 | Команд без RESET | Эпоха PRESENT | Эпоха после остановки |
|---|---:|---:|---:|---:|
| 8, без потери устройства | 11 599 098 | 12 | 1 | 2 |
| 9, с восстановлением | 17 427 653 | 18 | 2 | 3 |

В обеих трассах DRAW и PRESENT завершились с номерами 7 и 8.
Получены `event_value=8`, `generation=2`, `mode_change_count=1`,
`hlt_status=0`. В сцене 9 дополнительно подтверждён
`stale_present_rejected=1`. Все 1 920 000 байт каждого кадра
BGRX 800×600 совпали с независимым расчётом. Два дампа отличаются
в 60 000 пикселей треугольника. Фон совпадает во всех 420 000 пикселях.

| Сцена | SHA-256 дампа |
|---|---|
| 8 | `a07b22ac81d4d3592dc4ab673b1a766fc19d184482eb937f2483a2f743c6dfd5` |
| 9 | `56d3d40994cd9b4370f7e4a16561692a4f901c66a6dd68e98ee97fe1d7c016b7` |

Сборка без встроенного клиента и сборка с ним прошли `cargo check`.
В Rust прошли десять проверок владельца кадра и обработки гостевых
команд. Отдельно прошёл тест с внешним образом AMD64 на реальном
Metal, включая варианты переназначения BAR, отказа и восстановления. Прошли семь тестов Python.
У обоих профилей проверены отказы при передаче внешнего дескриптора
для синхронизации, запросе двух экранов, включении ввода, двойном
дампе и превышении срока ожидания. Штатные сборки отказали обоим
профилям. Сборки и проверки выполнялись по очереди, с одним рабочим
потоком и `nice +10`. Ревью кода Sol high пройдено.

В заблокированной сессии [показ в окне](../KNOWN_ISSUES.md#issue-906)
не проверялся. Системный Direct3D в Windows, уровень 10_0 и приёмка
B3 остаются открытыми.

<a id="s10b-ddi-inputs"></a>
#### S10B-06. Повторное создание буфера вершин и пиксельного шейдера (2026-12-26)

[Клиент AMD64](../../guest/windows/tests/od3d11_ddi_test.c)
использует таблицы D3D11 и DXGI в госте без ОС. В [режиме замены](../testing/DISPLAY.md#s10b-ddi-inputs)
клиент меняет содержимое переданных в Create массивов вершин и токенов PS
на стеке гостя. Он повторяет отрисовку с прежними объектами, затем
уничтожает два входа, создаёт их заново из тех же массивов и привязывает
к прежнему устройству. Перед уничтожением клиент сохраняет копии
закрытых данных обоих объектов, чтобы проверить отказ по старому
идентификатору в той же эпохе.

[В UMD](../../guest/windows/drivers/display/src/od3d11_ddi.c)
исправлена проверка при привязке шейдера. Прежде ошибочный дескриптор
оставался в состоянии DDI. Теперь проверяются стадия, ненулевой
идентификатор и эпоха действующего объекта. При отказе привязка
этой стадии сбрасывается. В контроле с тем же клиентом и только
`od3d11_ddi.c` из `e450c96` прошло три PRESENT. После создания
новых входов клиент перешёл к освобождению ресурсов без отрисовки
четвёртого кадра и завершился с `EAX=0xd3110104`. В исправленном варианте
старые буфер и PS отклоняются с `E_INVALIDARG`, а DRAW без PS
получает `E_FAIL`. Во всех трёх случаях проверено отсутствие
обращения к KMD.

Две независимые сборки с SDK и WDK 10.0.26100.0 дали попарно одинаковые
файлы. [Проверка при сборке](../../crates/od-host/build.rs) отклонила
усечённый образ и отдельно подмену последнего байта.

| Файл | Байт | SHA-256 |
|---|---:|---|
| `od3d11_guest.exe` | 20 992 | `94143afe52238d4927a6151c7e3723175108995fe6db7575d9c4ce956db65c54` |
| `od3d11_guest.bin` | 33 088 | `e808a75993a66c572ed1cda9bae8ebc4d0c48f3ec032a06206842830f256758d` |

[Тест с Metal](../../crates/od-host/src/graphics_lab/display/tests/d3d11_guest.rs)
прошёл за 23 143 224 шага интерпретатора. Получены 23 ответа KMD,
включая открытие сеанса, и 22 команды очереди с номерами 1…22. Все
11 проверок отказа выполнены без передачи пакета. За четыре публикации
режим установлен один раз. Для каждого поколения все 1 920 000 байт
BGRX совпали с независимым эталоном как в копии KMD, так и в framebuffer.

| Поколение | DRAW | PRESENT | Наблюдение |
|---|---:|---:|---|
| 1 | — | 6 | Фон после очистки |
| 2 | 7 | 8 | 60 000 жёлтых пикселей |
| 3 | 10 | 11 | После замены исходных данных и повторной очистки получен тот же жёлтый треугольник |
| 4 | 17 | 18 | 60 000 зелёных пикселей со сдвигом на 100 пикселей вправо |

Трасса подтверждает одинаковые идентификаторы поверхности и VS у трёх
DRAW. Два других идентификатора изменились только у последнего DRAW.
Освобождение поверхности на CPU сохранило последнее событие Metal 18.
В первом варианте теста здесь ошибочно ожидался ноль. После исправления
проверены все значения событий, единственный RESET при остановке,
эпоха 2 и HLT с EAX = 0. После остановки повторно прочитан четвёртый кадр.

Сборки и тесты выполнялись последовательно с одним рабочим потоком и
проверкой `nice +10`. Пройдены тесты `odgx` и `od3d11` с ASan и UBSan,
сборка DLL AMD64 и `cargo check` для обычной и лабораторной конфигураций.
В `graphics_lab::` прошли 84 теста. Три теста с внешними данными прошли
отдельно. Мост UMD и KMD проверен как напрямую, так и с таблицами DDI.
На новом образе [прежний тест гостя](../testing/DISPLAY.md#s10b-x64-ddi)
прошёл с двумя размещениями BAR0, отказами PCI и восстановлением.
Обычный запуск занял 11 600 367 шагов, запуск с RESET — 17 430 002.
Повторное ревью кода Sol high пройдено.

Четыре поколения проверены до гостевого framebuffer. Для контроля
на той же сборке образа повторены [сцены 8 и 9](#s10b-ddi-recovery-viewer)
в подписанном ad hoc VMHost с Hardened Runtime. В обоих случаях
внеэкранный дамп ODFT поколения 2 совпал с эталоном по всем 1 920 000
байтам. Проверены одна установка режима и fence 8. Обычный VMHost
отклонил оба профиля. В заблокированной сессии macOS окно не открывали.

Лабораторная функция `4F44:0002` доступна только на стенде без ОС.
Здесь использованы неизменяемые данные D3D11. Динамические ресурсы,
Map, системная загрузка UMD и [уровень 10_0](../KNOWN_ISSUES.md#issue-900)
остаются за границами опыта.

<a id="s10b-ddi-present"></a>
#### S10B-03/06/09. Чтение IMAGE гостевым KMD на AMD64 (2026-12-26)

**Наблюдение.** Для [четырёх кадров](#s10b-ddi-inputs) в `a3a09c0`
интерпретатор сделал 23 143 224 вызова шага. В собранном PE
скалярное чтение IMAGE (`0x1020af…0x1020ca`) требует восьми
инструкций цикла и четырёх инструкций `od_read32` (`0x104cf1…0x104cfa`)
на слово. При 4 × 800 × 600 словах это 23 040 000 шагов, или 99,55%
всех вызовов. Это доля шагов, время измерено отдельно.

**Изменение.** Внутренний [интерфейс KMD](../../guest/windows/drivers/display/src/odgx.h)
позволяет адаптеру прочесть серию слов. [Клиент AMD64](../../guest/windows/tests/od3d11_guest.c)
выполняет `REP MOVSD` от IMAGE назначенного BAR0 в буфер KMD.
Интерпретатор по-прежнему передаёт каждое 32-битное чтение модели PCI.
[Драйвер](../../guest/windows/drivers/display/src/odgx.c) оставляет
скалярный цикл для адаптеров без обработчика. После копирования
по-прежнему действуют барьер, сверка эпохи, слота и fence, ACK
и только затем передача кадра дисплею. Формат очереди, рендерер
Metal и обычная конфигурация платы сохранены.

Две сборки с Clang 21.0.0, SDK и WDK 10.0.26100.0 и штатными параметрами
[`-Oz` для гостя](../../tools/build/build_windows_d3d11_guest.py)
дали попарно одинаковые PE и образы RAM. В [проверке сборки](../../crates/od-host/build.rs)
обновлены длина и хеш. Отдельно отвергнуты усечение и подмена байта.

| Файл | Байт | SHA-256 |
|---|---:|---|
| `od3d11_guest.exe` | 20 992 | `563419380ac908edd9120583623ad609bb0111115225f5f55c9b1c8ea347ff3c` |
| `od3d11_guest.bin` | 33 096 | `738cc0eebad0ddcbe6f432398c05e426620363a4a34279c89c1b0f2ec5c46207` |

**Сравнение.** Apple M3 Max, macOS 26.7.4 (25G429), arm64, Rust
1.99.0, Rust и Swift в Release. Для обоих вариантов использован один
viewer, VMHost подписаны ad hoc с Hardened Runtime. Сборки и проверки
запускались по одной, с одним рабочим потоком и `nice +10`.
[Отдельный бенчмарк](../testing/DISPLAY.md#s10b-ddi-present)
проверил обычный UID 501 и `nice −5` у Python, viewer и дочернего VMHost.
Для каждой версии выполнен один прогрев, затем шесть пар с чередованием
AB и BA. Каждый раз запускались новые процессы. Использовался интерпретатор,
JIT не участвовал. Дисковые кеши системы не сбрасывались.

Время измерялось от запуска viewer до выхода с внеэкранным дампом
сцены 8, включая запуск VMHost, подготовку Metal, два PRESENT
и получение последнего кадра через ODFT. После измерения проверялись
обе трассы владельца, отчёт viewer и все 1 920 000 байт BGRX.
Для всех 12 образцов SHA-256 совпал с [эталонным кадром](#s10b-ddi-recovery-viewer).
В таблице минимум, медиана и максимум. [Сырые данные и отпечатки сборок](data/stage10/s10b-ddi-present-2026-12-26.json).

| Показатель | Скалярное чтение | REP MOVSD |
|---|---:|---:|
| Время до выхода, мс | 3510,44 / 3516,26 / 3531,89 | 209,93 / 212,86 / 215,58 |
| CPU user + system по wait4, мс | 3455,48 / 3461,14 / 3474,65 | 154,05 / 155,80 / 157,60 |
| Пиковый RSS по wait4, МиБ | 67,69 / 67,70 / 67,72 | 68,00 / 69,90 / 69,92 |
| Шаги интерпретатора за запуск | 11 600 367 | 81 371 |

Медиана времени в этом сценарии уменьшилась на 93,95% (отношение
16,52). Диапазоны повторов не пересеклись. Медиана пикового RSS
выше на 2,20 МиБ. CPU и RSS взяты из записи `wait4` при ожидании viewer.
Раздельное потребление VMHost и GPU в опыте не измерялось.
Один шаг REP может обработать много слов, поэтому отношение числа
шагов не использовалось как коэффициент ускорения.

**Проверка отмены.** В [тесте RESET](../../crates/od-host/src/graphics_lab/display/tests/d3d11_guest.rs)
гость уже перенёс первые 4096 байт IMAGE. В момент RESET указатели
источника и приёмника имели значения `0xfca01000` и `0x301000`.
REP завершила 480 000 чтений. Драйвер обнаружил смену эпохи до ACK
и обнулил все 1 920 000 байт копии. Не зарегистрировано ни ACK этого
PRESENT, ни публикации дисплея. Клиент остановился с ожидаемым
`EAX=0xd3110104`. [Тесты KMD](../../guest/windows/tests/odgx_test.c)
с ASan и UBSan прошли и для скалярного, и для группового пути, включая
недостаточную ёмкость, изменение эпохи при чтении и отказ подтверждения.

В варианте с REP [проверка четырёх кадров](#s10b-ddi-inputs)
зафиксировала 105 190 шагов, 1 920 000 последовательных 32-битных
чтений IMAGE и прежние номера 1…22 до RESET. Каждый кадр совпал
с эталоном в обеих копиях. В подписанном VMHost прошли обычная
[сцена 8 и восстановление в сцене 9](#s10b-ddi-recovery-viewer).
Для обеих сцен сверены по 1 920 000 байт итогового дампа, поколение 2
и fence 8. Контроль четырёх кадров и сброс при чтении IMAGE выполнялись
в отдельных тестах интерпретатора до framebuffer.

При ревью Sol high исправлено завершение дочерней группы бенчмарка
при SIGTERM. При проверке с временным процессом отмена во время
старта и при поиске дочернего процесса завершила всю группу.
Проверен отказ запуска замеров при nice +10. Повторное ревью кода,
сырых данных и выводов пройдено.

В итоговом прогоне `graphics_lab::` прошли 84 теста. Все четыре теста
с внешними данными выполнены отдельно. Проверены оба варианта C-моста,
замена входов DRAW, RESET при чтении IMAGE, два назначения BAR0,
отказы PCI и восстановление после RESET при записи во framebuffer.
Последний сценарий завершён за 151 527 шагов с повторным использованием
номера fence 6 в новой эпохе. Проверены форматирование Rust и сборка
`od-host` с лабораторной функцией.

**Решение.** Использовать группировку чтений в гостевом адаптере
AMD64 лаборатории. Время в этом опыте включает старт процессов и
дамп. Оно не определяет FPS, время одного PRESENT и производительность
приложений Windows. Показ окна в заблокированном сеансе не проверялся.
Полная приёмка S10B-09 и B5 ожидает B1–B4.

<a id="s10-23-dual-guest"></a>
#### S10-22/23. Два экрана и изменение режима гостевым кодом (2026-12-26)

На [синтетическом пакете VM](../testing/DISPLAY.md#s10-23-dual-guest)
совместно проверены передача носителя через второй NVMe, оба framebuffer
PCI-дисплея `4F44:0001` и изменение размера. Код исполнялся на двух
чередуемых vCPU с 512 МиБ RAM. Ускоритель `4F44:0002` на этой машине
отсутствовал. Обе гостевые программы — собственные EFI-приложения.
Первое подготовило состояние TPM и NVRAM. Второе прочитало с диска
шесть файлов, включая тестово подписанные SYS и EXE, затем вызвало
[ядро драйвера](../../guest/windows/drivers/display/src/odfb.c),
скомпонованное с [клиентом EFI](../../guest/windows/tests/odfb_efi.c).

Лабораторный экземпляр `WindowsMachineRunner` запустил реальный
`windows-install run` с диском и закреплённым SHA-256, флагом
`--display-test-pci` и [двумя каналами ODEF](../../protocols/control/EXECUTOR_CHANNELS_V1.md#odef-second).
В VMHost оба потока переданы в `FrameReader` по одному соединению
ODFT v4. Проверка дождалась полных разных кадров 640×480.
Запрос 800×600 прошёл обратно через ODFT и ODEI v2. Гость получил его
через `OdPoll`, применил через `OdSetMode`, проверил точный код
подтверждения и опубликовал новый кадр только для экрана 0.

| Наблюдение в получателе ODFT | Режим | Эпоха | Поколение | Совпавших байт |
|---|---|---:|---:|---:|
| Основной до запроса | 640×480 | 2 | 2 | 1 228 800 |
| Второй до запроса | 640×480 | 2 | 1 | 1 228 800 |
| Основной после запроса | 800×600 | 3 | 3 | 1 920 000 |
| Повторное чтение второго | 640×480 | 2 | 1 | 1 228 800 |

В журнале гостя получен `OD8-DISPLAY-DUAL COMPLETE screen0=800x600 screen1=640x480`,
затем `OD8-DISPLAY-DELIVERY COMPLETE`. Выполнено 427 698 383 инструкций,
произошёл Shutdown без перезапуска. Опубликованы TPM и NVRAM.
У исполнителя три публикации экрана 0 и одна экрана 1. В обоих каналах
`aborted`, `oversize` и `unsupported_format` равны нулю. Сверены
размеры и хеши шести файлов. SHA-256 носителя после прогона
`4fef7e985964f9f44d4963b9efc4946b2a072c01df9ec1863b64c8a7bf11e3da`
совпадает с исходным.

Проверены отказы при дублировании номера и объекта дескриптора,
неверной конфигурации, регрессии эпохи и публикации до первого
doorbell. У двух разных объектов `shm_open` на проверенной macOS
значения `st_dev` и `st_ino` были нулевыми. Повторное открытие того
же объекта отклонялось по состоянию писателя ODEF.
Прошли 35 проверок исполнителя, 20 проверок плана запуска,
18 проверок VMHost и 16 тестов Python. Сквозной XCTest выполнен отдельно.
Сборки и тесты запускались по очереди с одним рабочим потоком и
`nice +10`. При ревью Sol high исправлены проверка просроченного ответа
гостя, критерий доставки запроса и зависимость поколений экранов друг
от друга. Повторное ревью пройдено.

Граница опыта — внеэкранный приём двух изображений через лабораторную
конфигурацию VMHost. [Изменение окна AppKit](#s10-23-host) проверялось
отдельно. Запуск через штатную оболочку, явное отключение второго окна,
[KMDOD и PnP в Windows](../KNOWN_ISSUES.md#issue-904) и
[каталог WDK](../KNOWN_ISSUES.md#issue-905) остаются открытыми.
Исполнялось общее C-ядро в EFI. Загрузка файла SYS в ОС не проверялась.

<a id="s10-22-parallel-pci"></a>
#### S10-22. Одноэкранный PCI-дисплей установленной VM с параллельными vCPU (2026-12-27)

В локальной сборке `s8-20-nvme-fixture` команда `windows-install run` для
`InstalledTargetOnly` передаёт `--display-pci` при обычном запуске.
Исполнитель сохраняет профиль при сбросе гостя. Носитель с драйвером необязателен. На плате доступно
устройство `00:03.0` с идентификатором `4F44:0001` и одним выходом.
Установка с ISO и конфигурация со старым payload сохраняют прежний
порядок загрузки. Отдельный двухэкранный режим `--display-test-pci`
по-прежнему требует чередования vCPU и `--no-turbo`.

UEFI сверяет адреса BAR и включает Memory Space Enable. Модель PCI
синхронно публикует диапазоны регистров и framebuffer при записи через
ECAM или порты конфигурации. При конфликте с RAM, другим устройством
или резервом апертуры framebuffer отключаются оба диапазона. Перенос
сохраняет содержимое кадра. Доступ к перемещаемой памяти кадра удерживает
текущее отображение до завершения операции. Turbo не кеширует указатель
на эту память. Источник и границы профиля описаны в
[спецификации дисплея](../specs/DISPLAY_DEVICE.md#31-pci-profile-дисплея-s10-12-test-only).

**Стенд.** Apple M3 Max, 36 ГиБ RAM, macOS 26.7.4 (25G429), arm64,
Rust 1.99.0. [Методика и параметры сборки](../testing/DISPLAY.md#s10-22-parallel-pci).
Сборки и тесты выполнялись по очереди с `nice +10`, одним заданием Cargo
и одним потоком тестового исполнителя. В гостевом профиле включены
параллельные vCPU, Turbo с TSO, xHCI и PCI NVMe.

**Проверки.** `cargo check` для `od-machine` и `od-runner` с профилем
и без него завершился успешно. Прошли 144 теста памяти, шины, PCI,
Turbo и дисплея, 9 тестов запуска и 4 теста устройства GOP. В выборке
`od-machine` пропущены два ручных микробенчмарка. Синтетическая ROM с 2 и 4
vCPU прочитала PCI ID через порты, включила MSE через ECAM, перенесла
BAR1 и BAR0, сверила регистры по новому адресу и вернула оба BAR
с сохранением записанного пикселя. Отдельно проверены видимость переноса
для второго vCPU, конфликт с RAM и с последними 28 МиБ апертуры,
исчезновение прежнего адреса и отсутствие кешируемого указателя Turbo.

Загрузка `ebs.efi` с диска на 2 и 4 vCPU закончилась маркером `!`
после ExitBootServices и публикацией кадра 1024 × 768. В обоих запусках
`--fv-app gop` вернул `EFI_SUCCESS` с четырьмя сменами режима и штатным
для этого теста STOP `0x21` (код процесса 6). Кадры BGRX 640 × 480 побайтно
совпали с ожидаемыми полосами, SHA-256
`d55dc0933410a97cfb907717b9af05c64268771da6b1897f69bda751da1bc714`.

Для проверки выбора профиля через `windows-install run` использован
временный пакет из `create_installed_bundle` в
[системном сценарии](../../tests/system/display_delivery_smoke.py).
Оба входных EFI-файла заменены собственным `installed-fixture.efi`.
При 512 МиБ памяти, бюджете в миллиард инструкций и без флагов дисплея
запуски на 2 и 4 vCPU завершились `guest_shutdown` с публикацией состояния.
На четырёх vCPU выполнены три дополнительных запуска. В первом к системному
диску подключены одновременно три разреженных RAW по 1 ГиБ, во втором —
один контрольный носитель на 1 МиБ с известным SHA-256, в третьем оставлен
только системный диск. Во всех трёх случаях получен `guest_shutdown`,
контрольный носитель сохранил исходный хеш.

**Цена изменения адресов и выбор пути записи.** В первом варианте Turbo
решал, относится ли операция к MMIO, по доступности указателя на страницу
для кеширования. У перемещаемой памяти кадра такого указателя нет.
Профиль `--turbo-stats` на 2 vCPU для `--fv-app gop` показал 315 991
операцию по счётчику `mmio_accesses` против 8 767 с фиксированными адресами
при значениях `helper_writes` 312 304 и 312 303 соответственно.
Счётчик учитывал и записи в память кадра без вызова обработчика устройства.
Теперь `mem_helper` определяет тип области записи через `locate_region_kind`.
Выдача указателей для TLB остаётся отдельной проверкой.

Для повтора взять команду `boot-firmware` из методики, `--vcpus 2`,
`firmware-gop.bin`, `--fv-app gop`, без `--turbo-stats`. Собирать в
release с `opt-level=1`, `lto=false`, `codegen-units=1`. Контрольный
вариант запускается без `--display-pci`. Для исходного PCI-варианта вернуть
в ветке записи `mem_helper` условие `env.ram.ram_page_host_ptr(physical).is_none()`.
Для каждого запуска использовать свежую копию одного и того же ESP.
Процесс исполнителя запускается от обычного пользователя через `nice`
с проверкой итогового значения −5 по PID. Время по монотонным часам
измеряется от создания процесса до `wait4` включительно, без копирования диска
и сверки кадра. Каждый процесс начинает с пустым кешем JIT. После одного прогрева
каждого варианта выполняются шесть серий во всех перестановках порядка
трёх вариантов. В каждом случае обязательны `EFI_SUCCESS` и побайтовое
совпадение кадра с эталоном.

| Вариант | Измерения, мс | Медиана, мс |
| --- | --- | ---: |
| Фиксированные адреса | 267,599 · 270,348 · 269,888 · 269,325 · 267,988 · 267,779 | 268,657 |
| PCI с проверкой указателя | 344,652 · 349,039 · 346,445 · 349,779 · 347,675 · 346,003 | 347,060 |
| PCI с проверкой типа памяти | 295,575 · 297,633 · 298,678 · 295,381 · 291,844 · 293,289 | 295,478 |

Проверка типа памяти уменьшила медиану полного запуска с PCI на 14,9%.
В профиле Turbo осталось 8 775 обращений по счётчику `mmio_accesses`
при прежних 312 304 записях. Пиковый RSS во всех измеренных запусках
составил 603,28–603,53 МиБ. Сохраняем проверку типа памяти. Относительно
фиксированных адресов остаётся [разница 10,0%](../KNOWN_ISSUES.md#issue-907).
Это время всего сценария с тестовым приложением GOP. Данных о частоте
кадров и работе рабочего стола Windows из этого замера получить нельзя.

При первичном ревью Sol high обнаружен поиск по прежней базе BAR0
для обращений через `access_tracked` в режимах Long64, PAE и Pg32.
Исправление и регрессия прошли повторное независимое ревью
`gpt-6.1-sol/high`. Замечаний к итоговому коду не осталось.

Выполнялись собственные ROM и EFI-приложения без Windows. Назначение
ресурсов PnP, загрузка тестового пакета минипорта и смена разрешения
в Windows остаются в [ISSUE-904](../KNOWN_ISSUES.md#issue-904).
Приёмка S10-12, S10-22 и S10-23 остаётся открытой. Ускоритель
`4F44:0002` в этот профиль не входит.

<a id="s10-22-first-boot"></a>
#### S10-22. Подготовка первого запуска KMDOD в Windows (2026-12-27)

Для [обычного профиля установленной VM](#s10-22-parallel-pci) собран
локальный комплект `outputs/Windows-Display-Test/`. В нём находятся
`OpenDesktop.app`, `DisplayTest.raw`, [памятка](../testing/DISPLAY_FIRST_BOOT.md)
в файле `START.txt` и `SHA256SUMS`. Установленное приложение и
пользовательская VM не изменялись. Комплект содержит инструменты
разработки Microsoft и остаётся вне Git. [Сборка и условия применения](../testing/DISPLAY.md#s10-22-first-boot).

В [INF](../../guest/windows/drivers/display/oddisplay.inf) заданы версия
10.22.0.2 и [FeatureScore F6](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/setting-the-driver-feature-score).
[Минипорт](../../guest/windows/drivers/display/src/miniport.c) различает
запрос питания адаптера и запросы известных дочерних выходов. Последние
не отключают адаптер. Раздельного управления питанием выходов пока нет.
Добавлены [обработчики системного вывода WDDM 1.2](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/seamless-state-transitions-in-wddm-1-2-and-later)
для уже настроенного основного экрана на одноэкранной плате. При включении
этого вывода драйвер читает активные размеры, формат и шаг строки из MMIO.
Запись использует сохранённую геометрию и публикует кадр после барьера.
Это устраняет замечание ревью о возможном расхождении кеша и режима
устройства при аварийной остановке во время смены разрешения.

[Сценарий гостя](../../tools/build/prepare_display_test.ps1) до выпуска ключа
проверяет дату DriverVer по UTC и присутствие устройства. Он читает
состояние Secure Boot и тестовой подписи, не меняя их. Для локального
режима [сборки](../../tools/build/build_display_package_wdk.ps1)
предусмотрен одноразовый неэкспортируемый ключ и сертификат на 21 день.
В пакет экспортируется только открытый сертификат. Ключ с его записью
в личном хранилище удаляется в `finally`. Доверие задаёт владелец VM.
[Установщик](../../guest/windows/drivers/display/install-display.ps1)
после PnPUtil отдельно сообщает о принятии пакета, запросе перезапуска
и выборе драйвера. Проверяются экземпляр адаптера, служба `oddisplay`,
версия из INF, состояние устройства и код проблемы.

На macOS с Apple Silicon сборки и проверки шли последовательно, с одним
заданием и `nice +10`. Получены следующие результаты.

- В release-приложении с прошивкой и `s8-20-nvme-fixture` проверены
  подпись пакета и право JIT исполнителя. Исполнитель из готового пакета
  с его прошивкой завершил собственную `installed-fixture.efi` в отдельной
  временной VM через `windows-install run` с 512 MiB, 2 и 4 vCPU. Оба
  запуска завершились `guest_shutdown` с публикацией состояния.
- Получены PE x64 для `oddisplay.sys` и `odresize.exe`. Тесты C-ядра и
  помощника прошли с ASan и UBSan. В отдельном временном стенде с
  подставными регистрами и заглушками WDK исполнены извлечённые из
  минипорта функции питания и системного вывода. Проверены устаревший
  кеш, шаг строки, границы, BGRX, публикация кадра и дочерние UID.
- Пройдены 41 тест Python по сборке и доставке, синтаксический разбор
  четырёх сценариев и проверки с имитацией PnP и даты в PowerShell 7.4.
  При запуске подготовки с копии USB и имитацией PnP подтверждены отказы
  при отсутствии адаптера и при попытке заменить существующий каталог.
- Из образа GPT/FAT32 длиной 35 154 944 байта извлечены и побайтно
  сверены все 32 входных файла, включая выбранные компоненты WDK и SDK.
  Есть также два пустых служебных файла OD8. SHA-256 образа
  `f020fd22dbd7524c6eba091bf5fb475f4b02e3fa088bf9ecbd8891b6dc6ebda4`.
  Закрытых ключей и готового CAT в образе нет.

Повторное независимое ревью `gpt-6.1-sol/high` не выявило оставшихся
замечаний к изменениям кода. Windows не запускалась. Открыты проверка
[часов гостя](../KNOWN_ISSUES.md#issue-908), создание и проверка
[подписанного CAT](../KNOWN_ISSUES.md#issue-905), загрузка KMDOD, работа
VidPn, системного вывода и [смена разрешения](../KNOWN_ISSUES.md#issue-904)
в госте. Приёмка S10-22 и S10-23 остаётся открытой.

## 4. Открытые ограничения

- G4–G5 не приняты: S10-18…23 и соответствующие гостевые OS/display-driver критерии остаются открытыми. Наличие собственной UEFI или частичных результатов этапов 5/7/8 не является приёмкой этих gates.
- S10-12: независимое review `gpt-6.1-sol/high` PASS (2026-11-28) для test-only diff `00d733e`; критерий задачи остаётся открытым. Помимо исходного теста с одним vCPU, проверены [два framebuffer и GOP в лабораторном профиле](#s10-22-pci-boot) с чередованием 2 или 4 vCPU. Перечисление ОС и штатный путь поставки не проверены. Временный VID `0x4F44` не выделен PCI-SIG и не подтверждён как свободный/уникальный. Non-PCI probe продолжает использовать фиксированные адреса.
- G6 остаётся открытым до S10-23 и подтверждения входных условий S10-30…34. Для штатной реализации ступеней 3–5 требуются приёмка обычного дисплея, этап 8 Windows и G6. Поддержка Direct3D и ускорение не заявляются.
