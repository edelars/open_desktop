# Display host ABI v1

**Статус:** базовый контракт и реализация написаны в задаче S10-04 [плана этапа 10](../plans/STAGE_10.md#s10-04-провести-кадр-через-od-host-и-c-abi). Реализация — `crates/od-host/src/display.rs`, C-объявления — [`include/open_desktop/display_abi_v1.h`](../../include/open_desktop/display_abi_v1.h) (C-объявления и числовые константы; Swift импортирует заголовок, а не переобъявляет его; что сверяется автоматически, а что вручную — раздел 1). Профиль 2 (гостевой probe) добавлен в S10-08, профиль 4 (test-only, два экрана) — в S10-15; профиль 8 и getter COM2 — bounded host-интеграция S11-22; профиль 16 — bounded test-only dual guest probe S10-15, описанный ниже.

Это отдельный opt-in ABI. [`host_abi.h`](../../include/open_desktop/host_abi.h) и [`session_abi_v1.h`](../../include/open_desktop/session_abi_v1.h) не расширяются и не меняются. Модель устройства и host Rust API, которые он оборачивает, — [DISPLAY_DEVICE.md](DISPLAY_DEVICE.md) и раздел «Display device (S10-03)» в [MACHINE_CONTRACT.md](MACHINE_CONTRACT.md). Пиксели через [control protocol](../../protocols/control/CONTROL_PROTOCOL_V1.md) не передаются; транспорт кадров в UI — S10-05.

Input ABI — отдельный opt-in contract, не расширение display ABI v1; его partial docs-only status описан в [INPUT_HOST_ABI_V1.md](INPUT_HOST_ABI_V1.md). Этот документ не публикует функции ввода и не выбирает display session как общий machine handle.

Это первое production-использование `od-machine` из `od-host` (схема `od-host → od-machine` разрешена картой проекта).

**Курсор (S10-14).** Расширение для курсора описано в разделе 9: две функции, одна структура с идентификатором `OD_DISPLAY_ABI_VERSION_V2`, два новых статуса. Символы, размеры, смещения и значения v1 не менялись. Написано, ожидает ревью.

## 1. Совместимость и версия

- `OD_DISPLAY_ABI_VERSION_V1 = 0x00010000` — точный идентификатор, а не арифметическая версия. Каждая структура начинается с `abi_version`, затем `struct_size`; оба должны совпасть с константами заголовка. Несовпадение — `ABI_MISMATCH`.
- Увеличенная структура не является способом расширения внутри v1. Расширение — новая версия ABI (`..._V2`, новые функции или структуры), существующие символы, размеры, смещения и значения v1 не меняются.
- Правила совместимости как в [HOST_SESSION_ABI_V1.md](HOST_SESSION_ABI_V1.md): раскладка — нативная C на поддержанном 64-битном ABI macOS, все поля фиксированной ширины, неявного padding нет, reserved-поля на входе нули, на выходе пишутся нулями. Раскладка — не сериализованный формат.
- Отличие от session ABI: выходная структура тоже несёт `abi_version` и `struct_size`, вызывающий заполняет их **до** вызова; при несовпадении выход не изменяется. Так клиент другой версии получает `ABI_MISMATCH`, а не повреждение памяти.
- Заголовок компилируется отдельно: `cc -fsyntax-only -x c include/open_desktop/display_abi_v1.h` (проверено также как C++).

| Структура | Размер | Выравнивание | Смещения полей |
|---|---:|---:|---|
| `od_display_session_config` | 16 | 4 | `abi_version` 0, `struct_size` 4, `profile` 8, `reserved` 12 |
| `od_display_mode` | 48 | 8 | `abi_version` 0, `struct_size` 4, `width` 8, `height` 12, `stride` 16, `format` 20, `flags` 24, `reserved` 28, `generation` 32, `mode_change_count` 40 |
| `od_display_frame_info` | 48 | 8 | `abi_version` 0, `struct_size` 4, `width` 8, `height` 12, `stride` 16, `format` 20, `reserved0` 24, `reserved1` 28, `generation` 32, `mode_change_count` 40 |
| `od_display_step_report` | 24 | 8 | `abi_version` 0, `struct_size` 4, `outcome` 8, `reserved` 12, `instructions_executed` 16 |

Структура курсора `od_display_cursor_state` (ABI V2, раздел 9) в таблице не повторена: размер 64, выравнивание 8, смещения `abi_version` 0, `struct_size` 4, `cursor_seq` 8, `shape_seq` 16, `flags` 24, `width` 28, `height` 32, `format` 36, `hot_x` 40, `hot_y` 44, `pos_x` 48, `pos_y` 52, `reserved0` 56, `reserved1` 60.

Автоматически проверяется только раскладка: `const`-утверждения в `display.rs` сравнивают размер, выравнивание и смещение каждого поля пяти структур (четыре выше и `od_display_cursor_state`) (`core::mem::offset_of!`) с числами из таблицы выше и заголовка. Коды статусов, значения профилей, флаги, форматы и исходы `step` Rust-код дублирует вручную; их сверка с заголовком ручная (автоматической проверки нет), как и сама таблица относительно заголовка.

## 2. Профили и правило расширения

`od_display_session_config.profile` — значение `enum od_display_profile` с явными числами.

| Значение | Имя | Смысл |
|---|---|---|
| `1` | `OD_DISPLAY_PROFILE_TEST_PATTERN` | **Test-only.** Машина с дисплейным устройством без гостевого кода. При `create` сама программирует режим 64×48, `BGRX8888`, stride 256 и рисует в память framebuffer узор `bars`, seed 0, затем звонит doorbell: сразу после `create` `generation = 1`, `mode_change_count = 1`, `read_frame` отдаёт ровно 12 288 байт эталона [`bars_64x48_seed0.raw`](../../tests/fixtures/guest/stage10/bars_64x48_seed0.raw) (SHA-256 `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2`; алгоритм — `tools/build/display_pattern.py`). Всё делается теми же записями в регистры и память, что и у гостя, без обхода устройства. `step` ничего не исполняет |
| `2` | `OD_DISPLAY_PROFILE_STAGE10_PROBE` | **S10-08.** Гостевой probe: собственный x86-64 код ([`display_probe_bars_64x48_seed0.img`](../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0.img), генератор `tools/build/build_stage10_display_probe.py`, манифест рядом) исполняется на плате firmware (`od-machine`: `load_firmware_image`, `run_boot`; регистры и память framebuffer пишутся гостевыми dword-записями, DISPLAY_DEVICE.md 13.1). `create` только загружает образ: режима и кадра нет (`mode` даёт `ACTIVE = 0`, `read_frame` — `NO_ACTIVE_MODE`), пока `step` не исполнит гостя. Гость программирует 64×48 `BGRX8888`, рисует `bars` seed 0, звонит doorbell и выполняет `HLT` (25 983 инструкции); затем `generation = 1`, `mode_change_count = 1`, кадр равен `bars_64x48_seed0.raw`. `step` возобновляет исполнение с места предыдущего вызова; исходы: `BUDGET_EXHAUSTED = 2` (`instructions_executed` = `budget`; при `budget = 0` — 0), `HALTED = 3` (после `HLT` итог окончательный, следующие `step` ничего не исполняют и возвращают `HALTED` с 0), `FAILED = 4` (гость завершился аварийно: исключение, неподдержанный опкод или доступ; итог окончательный; это исход, а не статус ошибки вызова) |
| `4` | `OD_DISPLAY_PROFILE_TWO_SCREENS_TEST` | **Test-only, без гостя** (раздел 10). Два экрана: экран 0 — кадр профиля 1 (`bars` 64×48, seed 0), экран 1 — `checker` 80×60, seed `0x204080`, `BGRX8888`, stride 320, эталон [`checker_80x60_seed0x204080.raw`](../../tests/fixtures/guest/stage10/checker_80x60_seed0x204080.raw). `step` ничего не исполняет |
| `8` | `OD_DISPLAY_PROFILE_STAGE11_AGENT_SESSION_TEST` | **Test-only S11-22.** Та же гостевая firmware display probe, что в профиле 2, собранная с `handoff_minor_max=19` ([отдельная фикстура](../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_handoff_minor_19.img)), но COM2 включён на том же `LoadedFirmwareBoard`. Используется только для проверки session-owned channel getter; probe не обменивается байтами COM2, это остаётся S11-23 |
| `16` | `OD_DISPLAY_PROFILE_STAGE10_TWO_SCREEN_PROBE_TEST` | **Test-only S10-15.** Существующий freestanding двухэкранный probe ([image](../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_two_screen.img), [manifest](../../tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0_two_screen.json)) на firmware board с screen 1. После `create` у обоих экранов нет mode/frame; только общий ограниченный `step` гостя программирует их. Кадры и generation 1 совпадают с screen 0 / checker screen 1 goldens. ABI v1 layout и wire format неизменны; профиль не доказывает guest OS/driver path |
| `32` | `OD_DISPLAY_PROFILE_STAGE11_AGENT_PROBE_TEST` | **Test-only S11-23.** Freestanding `agent_pio_probe.img` ([source](../../tests/fixtures/guest/stage11/agent_pio_probe/entry.S), [manifest](../../tests/fixtures/guest/stage11/agent_pio_probe/manifest.json)) — ODFWIMG1 handoff v1.19, guest CPU sends HELLO through COM2, session-owned channel is serviced by production Swift `AgentService`, then guest receives CAPABILITIES and halts. Used only by the bounded shared-session XCTest; it does not parse CAPS or exercise TIME_SYNC/SHUTDOWN/control-v2 lifecycle |

Правила:

0. Test-only профили ABI: 1 и 4 — фиксированные host-пути без гостя; 8 — S11-22 session-интеграция с opt-in COM2; 16 — S10-15 двухэкранный guest probe; 32 — S11-23 freestanding protocol probe с opt-in COM2, связанная в XCTest с production `AgentService` через session-owned channel. Профиль 32 проверяет CAPS header/CRC/type/seq/length и payload fields, получает TIME_SYNC, сохраняет его данные и отправляет TIME_SYNC_ACK status 2 с test-only synthetic offset; Rust board test проверяет negative CAPS frames и RAM records. Probe не устанавливает OS clock. SHUTDOWN dialogue и control-v2 process/lifecycle smoke остаются открытыми. Назначение профиля после принятия не меняется. Значение 3 не выделено: профиль курсора `OD_DISPLAY_PROFILE_TEST_CURSOR` из DISPLAY_DEVICE.md 15.11 отклонён и не используется. Getter COM2 отсутствует в остальных профилях и возвращает явный статус. Профиль 8 не изменён; профиль 16 не подтверждает гостевую ОС, драйвер или полный lifecycle устройства.
1. Существующие значения профилей, статусов, исходов `step` и форматов не меняются и не переиспользуются. Новое значение добавляется новым числом; профиль, который реализация не знает, — `UNSUPPORTED_PROFILE`.
2. Профиль выбирает машину, её начальное состояние и то, что делает `step`. Расширение возможностей дисплея (курсор, несколько экранов, S10-14/S10-15) идёт через новые профили или новые версии ABI, а не через test-only функции; функций для записи в память устройства из Swift нет. Swift-путь `--display-smoke pattern` использует профиль 1 или профиль 4 (`--screens 2`), а `--display-smoke probe --display-screens 2` выбирает test-only профиль 16.
3. Потребитель отвергает значения `status`, `profile`, `format` и `outcome`, которых нет в его копии заголовка; он не интерпретирует неизвестное как успех.
4. Новые коды `od_display_status` добавляются в конец; существующие не меняются.

## 3. Владение и жизненный цикл

- `od_display_session_create(config, out_session)`: `*out_session` обязан быть `NULL` на входе (иначе `INVALID_ARGUMENT`, слот не тронут); записывается только при `OK`. Успех передаёт вызывающему один handle; он обязан вызвать `od_display_session_destroy` ровно один раз.
- Handle — непрозрачный идентификатор, не указатель на память: он выдаётся из счётчика, никогда не переиспользуется (даже после destroy) и не разыменовывается. Реализация ищет его в процессном реестре, поэтому чужое, подделанное, уже уничтоженное и `NULL` значения распознаются **детерминированно**: `NULL` — `INVALID_ARGUMENT`, остальное неизвестное — `INVALID_HANDLE`. Это защита от ошибки интеграции, а не разрешение пользоваться handle после destroy.
- `od_display_session_destroy` освобождает машину и всю её память (включая 36 MiB framebuffer). После `OK` handle недействителен; повторный destroy — `INVALID_HANDLE`. Если в этот момент выполняется другой вызов на том же handle, destroy возвращает `BUSY` и ничего не освобождает.
- `od_display_session_agent_channel_v1` выдаёт отдельную host-ссылку на COM2, принадлежащий сессии. Повторные успешные вызовы возвращают разные handles одного канала; `od_agent_channel_release_v1` освобождает только переданную ссылку. Уничтожение сессии инвалидирует все channel handles, которые она выдала, до освобождения board. Channel calls, уже начатые до инвалидации, завершаются; новые вызовы получают `OD_AGENT_STATUS_INVALID_HANDLE`.
- Буфер кадра принадлежит вызывающему и используется только в течение вызова `read_frame`: реализация не сохраняет указатель после возврата. Буфер не должен пересекаться с `out_info`. Входные и выходные структуры принадлежат вызывающему на время вызова; реализация их не удерживает. Callback-ов, Rust-ссылок, `Vec` и строк в ABI нет.
- Недоступный или освобождённый ненулевой указатель буфера или структуры — нарушение контракта вызывающего, безопасно не обнаруживается.

## 4. Потоки и порядок вызовов

- **Handle не потокобезопасен как протокол.** Вызовы на одном handle должны быть последовательными: один вызывающий в каждый момент. Рекомендуемая модель v1 — один поток-владелец сессии (тот, что вызывает `step`).
- Реализация не полагается на это для безопасности памяти: на одном handle одновременно выполняется один вызов, а второй, пришедший во время первого, получает `BUSY` (результат не записан). Это диагностика ошибки интеграции, а не примитив синхронизации: клиент не должен строить на `BUSY` ожидание, повтор или очередь.
- **`step` и `read_frame` не выполняются одновременно** на одном handle. Чтение кадра разрешено только когда квант не исполняется: владелец вызывает `read_frame` между вызовами `step` в том же потоке. Это соответствует правилу `DisplayHandle` в MACHINE_CONTRACT.md: внутренний `Mutex` защищает состояние от поломки, но не упорядочивает чтение кадра относительно записей гостя.
- Готовность кадра host определяет по `generation` из `od_display_session_mode` (или `od_display_frame_info` после чтения); по таймеру память не сканируется. Разные handle независимы; одна сессия не разделяет состояние с другой.
- Проверено только последовательное использование из одного потока. Использование из разных потоков с внешней синхронизацией допускается реализацией (состояние сессии не привязано к потоку), но тестами не покрыто.

## 5. Функции

Все функции возвращают `uint32_t` — значение `enum od_display_status` (значения фиксированы заголовком). Ни одна функция не пропускает Rust panic через границу: тело выполняется под `catch_unwind`; перехваченная паника — `INTERNAL_ERROR`, а сессия после неё помечается неисправной (дальнейшие вызовы, кроме destroy, возвращают `INTERNAL_ERROR`). Это отказ хоста, а не гостевая ошибка и не «успех с пустым кадром».

| Функция | Действие |
|---|---|
| `od_display_session_create(const od_display_session_config*, od_display_session**)` | Создаёт сессию выбранного профиля. Порядок проверок: `NULL`/невыровненные указатели → `*out_session` пуст → `config` не пересекается с `out_session` (все три — `INVALID_ARGUMENT`) → `abi_version`/`struct_size` (`ABI_MISMATCH`) → `reserved == 0` (`INVALID_ARGUMENT`) → профиль (`UNSUPPORTED_PROFILE`) |
| `od_display_session_destroy(od_display_session*)` | Освобождает сессию (раздел 3) |
| `od_display_session_agent_channel_v1(session, out_channel)` | Возвращает отдельный host handle на COM2 этой сессии. Пустой `out_channel` обязателен. Getter статусы возвращает из `od_display_status`; без opt-in COM2 — `NO_AGENT_CHANNEL`, без `OK + NULL` |
| `od_display_session_mode(handle, od_display_mode*)` | Копирует текущий режим, `flags`, `generation`, `mode_change_count`. Пока режима нет, `width/height/stride/format` и `flags` равны 0, это не ошибка |
| `od_display_session_read_frame(handle, uint8_t* buffer, size_t buffer_len, od_display_frame_info*)` | Копирует кадр текущего режима, ровно `stride × height` байт, и описывает его |
| `od_display_session_step(handle, uint64_t budget, od_display_step_report*)` | Исполняет не более `budget` гостевых инструкций профиля |

`od_display_mode.flags`: бит 0 `ACTIVE` — режим установлен; бит 1 `HAS_FRAME` — для текущего режима был doorbell, `read_frame` не вернёт `NO_FRAME`. Остальные биты зарезервированы и читаются нулями. `generation` и `mode_change_count` — `u64`, значения из S10-03 без преобразований.

`read_frame`: сначала проверяется ABI-заголовок `out_info`, затем handle, затем состояние: нет режима — `NO_ACTIVE_MODE`; режим есть, но кадра после последнего commit нет — `NO_FRAME`; `buffer_len != stride × height` — `BUFFER_LENGTH`. Буфер не превращается в срез и не трогается, пока длина не совпала точно; клиент берёт нужную длину из `od_display_session_mode`. Если режим сменился во время копирования, возвращается `MODE_CHANGED`, кадр отбрасывается. `MEMORY_ERROR` — чтение памяти framebuffer не удалось. После любого ненулевого статуса, кроме `BUFFER_LENGTH`, содержимое буфера не определено; `out_info` пишется только при `OK`.

`step`: `OD_DISPLAY_STEP_NOTHING_TO_EXECUTE = 1` в `outcome` при статусе `OK` — явное «исполнять нечего»; для профиля 1 это ответ на любой бюджет, включая 0 и `UINT64_MAX`, `instructions_executed = 0`. Это не ошибка и не «гость завершился». Исходы исполняющего профиля 2 (`OD_DISPLAY_PROFILE_STAGE10_PROBE`, S10-08), все при статусе `OK`: `OD_DISPLAY_STEP_BUDGET_EXHAUSTED = 2` — гость ещё работает, `instructions_executed` равно `budget`; при `budget = 0` — 0 и тот же исход, машина не запускается; `OD_DISPLAY_STEP_HALTED = 3` — гость выполнил `HLT`, итог окончательный, следующие `step` ничего не исполняют и возвращают `HALTED` с 0; `OD_DISPLAY_STEP_FAILED = 4` — гость завершился аварийно (исключение, неподдержанный опкод или доступ), итог окончательный; это исход, а не статус ошибки вызова.

## 6. Статусы

| Значение | Имя | Когда |
|---:|---|---|
| 0 | `OK` | Успех |
| 1 | `INVALID_ARGUMENT` | `NULL` или невыровненный указатель, ненулевой reserved, непустой слот handle в `create`, `NULL` handle, пересечение буфера и `out_info` |
| 2 | `ABI_MISMATCH` | `abi_version` или `struct_size` не равны константам заголовка |
| 3 | `UNSUPPORTED_PROFILE` | Профиль неизвестен реализации (включая `0` и `3`) |
| 4 | `INVALID_HANDLE` | Неизвестный, подделанный или уничтоженный handle |
| 5 | `BUSY` | На этом handle выполняется другой вызов |
| 6 | `NO_ACTIVE_MODE` | Гость не установил режим |
| 7 | `NO_FRAME` | Режим установлен, готового кадра нет |
| 8 | `BUFFER_LENGTH` | Длина буфера не равна `stride × height` |
| 9 | `MODE_CHANGED` | Режим сменился во время копирования |
| 10 | `MEMORY_ERROR` | Не удалось прочитать память framebuffer |
| 11 | `INTERNAL_ERROR` | Отказ хоста: перехваченная паника, нарушение инварианта, исчерпание идентификаторов |
| 12 | `NO_CURSOR_SHAPE` | (курсор) гость не публиковал форму с момента создания или reset |
| 13 | `CURSOR_BUFFER_LENGTH` | (курсор) длина буфера не равна `width × height × 4` |
| 14 | `NO_SUCH_SCREEN` | Экран отсутствует в профиле |
| 15 | `NO_AGENT_CHANNEL` | Сессия создана без opt-in COM2 |

Каждый ненулевой статус оставляет выходные структуры нетронутыми (для буфера кадра — оговорка выше). Гостевые ошибки устройства (неподдержанный режим и т. п.) через эти коды не передаются: они видны гостю в `STATUS` устройства; здесь только состояние, видимое хосту.

## 7. Проверено и не проверено

Проверено unit-тестами `crates/od-host/src/display.rs`: кадр профиля 1 сразу после `create` совпадает побайтно с файлом эталона `bars_64x48_seed0.raw` (с проверкой режима, `flags`, счётчиков); другой узор, записанный host-тестом через `write_physical` в регистры и память устройства (`FB_BASE = 0xF800_0000`), читается побайтно после commit и doorbell; `NO_ACTIVE_MODE`/`NO_FRAME`; неверная длина буфера (в обе стороны и 0) без записи в буфер и `out_info`; смена режима после кадра; `step` с бюджетами 0, 1, `UINT64_MAX`; повторный destroy, использование уничтоженного, `NULL` и подделанного handle; несовпадение ABI-заголовка; непустой слот, неизвестные профили; `BUSY` при перекрытии вызовов; перехваченная паника.

Не проверено: вызовы из Swift; многопоточное использование; поведение при нехватке памяти (аллокатор Rust завершает процесс); производительность копирования кадра (замеры — S10-10, копия сейчас одна, из памяти устройства в буфер вызывающего).

S11-22 bounded bridge: профиль 8 создаёт настоящую `AgentChannel` из платы сессии; тесты проверяют повторные handles общей очереди, release и destroy, изоляцию сессий, границы аргументов, forged/destroyed handles, BUSY и failed state. Через публичные `step`/`read_frame` ABI гость доходит до HLT, кадр совпадает с golden, COM2 ref валиден до destroy. Профили без COM2 возвращают `NO_AGENT_CHANNEL` и не записывают выходной слот. Это не проверяет Swift/VMHost lifecycle wiring, CPU PIO COM2 или агентский диалог.

## 8. Решённые вопросы

- Как Swift получает проверяемый кадр без гостя и без test-only функций (S10-06 `--display-smoke pattern`): профиль 1 сам рисует встроенный узор `bars` 64×48 при `create` (решение координатора). Записано как решение, а не открытый вопрос.

- Источник двух экранов без гостя — test-only профиль 4 (решение координатора, DISPLAY_DEVICE.md 16.15 п. 2): на момент решения S10-15 это был второй test-only профиль ABI рядом с профилем 1; тогда правило 0 разрешало ровно два. Позднее S11-22 добавила профиль 8, не меняя профили 1 и 4. Экран 1 переведён на эталон спецификации: `checker` 80×60, seed `0x204080`. Значение `4` не меняется. Профиль курсора `3` отклонён и не выделен. Профиль 4 не заменяет сквозную проверку с гостевым probe (DISPLAY_DEVICE.md 16.13 п. 10, S10-09).

- S11-22 bounded bridge: выделен новый test-only профиль 8 вместо изменения профиля 2 или его конфигурации по умолчанию. Он загружает ту же display probe с явным `handoff_minor_max=19`, включает COM2 на той же firmware board и выдаёт отдельные handles через additive getter. Статус getter относится к `od_display_status`; `NO_AGENT_CHANNEL` — явный ответ для остальных профилей. Выданные handles привязаны к session owner, каждый release снимает одну ссылку, session destroy инвалидирует все её ссылки до drop board. Это решение разрешает только проверку сессионного владения канала; S11-22 остаётся открыта до дальнейшей интеграции/приёмки.

- S10-15 bounded guest-to-viewer slice (2026-11-29): добавлено новое test-only значение 16, поскольку существующие display profile IDs 1, 2, 4 и 8 заняты, а 16 свободно. Оно использует уже существующий dual-screen probe fixture; общего ABI v1 layout, статусы, profile 2 и transport wire format не меняет. Профиль 16 позволяет проверить guest-produced кадры на двух экранах через обычный ABI/FrameTransportWriter/reader/viewer окна. Полную S10-15, guest OS/driver и lifecycle требований устройства не принимает.

## 9. Курсор (S10-14)

Устройство и его host API — [DISPLAY_DEVICE.md](DISPLAY_DEVICE.md), раздел 15 (15.10, 15.11). Здесь только граница ABI. Идентификатор `OD_DISPLAY_ABI_VERSION_V2 = 0x00020000` носит только структура `od_display_cursor_state`; функции v1 остаются с `V1`. Заголовок остаётся тем же файлом `display_abi_v1.h`: расширение добавляет символы и не меняет ни одного значения v1 (раздел 1).

| Функция | Действие |
|---|---|
| `od_display_session_cursor_state(handle, od_display_cursor_state*)` | Копирует состояние курсора: `cursor_seq`, флаги (`ENABLED` бит 0, `HAS_SHAPE` бит 1), `shape_seq`, размер, формат (`2` = `BGRA8888_PREMUL`), hotspot, позицию hotspot в пикселях кадра. Без формы `shape_seq`, размер, формат и hotspot равны 0. Только чтение: регистры, счётчики и `CURSOR_STATUS` не меняются. Профиль 1 после `create`: `cursor_seq = 0`, нет формы, курсор скрыт, позиция `(0, 0)` |
| `od_display_session_read_cursor_image(handle, uint8_t* buffer, size_t buffer_len, od_display_cursor_state*)` | Копирует образ `active`, ровно `width × height × 4` байт (строки упакованы, не больше 16 384), и заполняет структуру состоянием того же момента: `shape_seq` относится к скопированным байтам. Размер берётся из `od_display_session_cursor_state` |

Правила совпадают с `step`/`read_frame`: вызывать между квантами в потоке-владельце сессии; на одном handle одновременно один вызов, второй получает `BUSY`; тело под `catch_unwind` (паника — `INTERNAL_ERROR`, сессия неисправна). Вызывающий заполняет `abi_version` и `struct_size` выходной структуры до вызова; при несовпадении — `ABI_MISMATCH`, структура не меняется.

Порядок проверок `read_cursor_image`: `NULL` или невыровненный `buffer`/структура, пересечение буфера и структуры (`INVALID_ARGUMENT`); заголовок структуры (`ABI_MISMATCH`); handle (`INVALID_HANDLE`, `BUSY`, `INTERNAL_ERROR`); формы нет (`NO_CURSOR_SHAPE`); `buffer_len ≠ width × height × 4` (`CURSOR_BUFFER_LENGTH`). Буфер не превращается в срез и не трогается до совпадения длины. После ненулевого статуса структура не изменена, а буфер не изменён, кроме `INTERNAL_ERROR` при панике внутри копирования образа: запись в буфер могла начаться (как у `read_frame`, раздел 5). Для `cursor_state` порядок: указатель, заголовок, handle.

Статусы `12 = NO_CURSOR_SHAPE` и `13 = CURSOR_BUFFER_LENGTH` добавлены в конец (правило 4 раздела 2); `BUFFER_LENGTH = 8` остаётся за кадром.

**Проверено** unit-тестами `display.rs`: пустое состояние после `create`; форма 16×16, позиция и `ENABLED`, записанные в регистры устройства через `write_physical` (как драйвер), читаются побайтно и с теми же `cursor_seq`, `shape_seq`, hotspot и позицией; образ 64×64 (16 384 байт); перемещение меняет только `cursor_seq`, но не `generation` и `mode_change_count`; неверная длина (в обе стороны) не трогает буфер и структуру; reset снимает форму и повышает `cursor_seq` на 1; `NULL`, подделанный и уничтоженный handle, несовпадение заголовка (v1 вместо v2, неверный размер), пересечение буфера и структуры, `BUSY`. Const-утверждения проверяют размер, выравнивание и 14 смещений структуры (все 14 полей).

**Не проверено:** вызов обеих функций из Swift на живом курсоре гостя (VMHost вызывает их в цикле публикации, но профиль 1 курсор не рисует, а test-only вызова нет; в регрессионных смоуках курсор не публикуется); многопоточное использование; профиль для сквозной проверки (см. правило 0).

## 10. Два экрана (S10-15)

Реализовано в `od-host` (S10-15, срез ABI). Функции с номером экрана описывают экран 0 (`screen = 0`) и экран 1 (`screen = 1`, только при двух экранах), функции без номера описывают экран 0 без изменений.

| Функция | Что делает | Статусы |
|---|---|---|
| `od_display_session_screen_count` | число экранов: 1 или 2 | `INVALID_ARGUMENT`, `INVALID_HANDLE`, `BUSY` |
| `od_display_session_screen_mode` | режим, флаги и счётчики экрана (структура `od_display_screen_mode`, 48 байт) | `NO_SUCH_SCREEN` для экрана вне набора |
| `od_display_session_read_screen_frame` | текущий кадр экрана с правилами `od_display_session_read_frame` | как у `read_frame`, плюс `NO_SUCH_SCREEN` |

Новые значения: статус `14 = NO_SUCH_SCREEN`; флаг `4 = DISABLED` (только экран 1); профиль `4 = TWO_SCREENS_TEST`.

**Профиль 4 — test-only, без гостя** (правило 0, раздел 2). Экран 0 — кадр профиля 1 (`bars` 64×48, seed 0, эталон `bars_64x48_seed0.raw`). Экран 1 — `checker` 80×60, seed `0x204080`, `BGRX8888`, stride 320, 19 200 байт; клетки 8×8, чёрная в клетке (0,0), остальные клетки `(R, G, B) = (0x7F, 0xBF, 0xDF)`. Эталон — [`checker_80x60_seed0x204080.raw`](../../tests/fixtures/guest/stage10/checker_80x60_seed0x204080.raw), SHA-256 `9d7970a72f5c37a0c4035d948b307dacd0b09763717aff81658bec7b0d0eccdb` (генератор `python3 tools/build/display_pattern.py --width 80 --height 60 --pattern checker --seed 0x204080 --output <путь>`; хеш записан в [README эталонов](../../tests/fixtures/guest/stage10/README.md) и в `FIXTURE_HASHES` `tools/build/test_display_pattern.py`). При `create` профиль записывает кадр экрана 1 через зеркальные регистры экрана 1 (DISPLAY_DEVICE.md 16.4) и его память теми же dword-записями, что и гость; порт узора `checker` на Rust (`checker_pixel` в `crates/od-host/src/display.rs`) совпадает с эталоном побайтно (unit-тест с `include_bytes!` эталона). Размер и узор после принятия не меняются; значение `4` не меняется. Проверки на профиле 4 помечаются «test-only, без гостя».

**Не реализовано:** профиль ABI 3 (отклонён, правило 0) и сквозная проверка от регистров до экрана с гостевым probe (16.13 п. 10): probe S10-08 (профиль 2) рисует один экран, сквозная проверка с двумя экранами за S10-09. Хост-путь с двумя дампами идёт через профиль 4 (test-only, без гостя).
