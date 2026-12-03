# Control Protocol v3: bundle-only product session

**Статус: нормативный проект S11-27, 2026-12-02; не принят.** Ограниченный VMHost route реализует bit 0 без tools, bit 1 и полная матрица проверок остаются открытыми; MUST/MUST NOT задают полный контракт, а не утверждение о его приёмке. [Control v2](CONTROL_PROTOCOL_V2.md), его клиенты, роли, reserved bytes и test-only профили не меняются. Ни наличие этого документа, ни успешный host ABI не принимают S11-27, production trust или Windows guest acceptance.

Связанные контракты: [архитектура](../../docs/ARCHITECTURE.md), [ADR-0032](../../docs/decisions/ADR-0032-tools-media-session.md), [product ABI](../../docs/specs/PRODUCT_SESSION_HOST_ABI_V1.md), [media ABI](../../docs/specs/TOOLS_MEDIA_HOST_ABI_V1.md), [VM bundle](../../docs/specs/VM_BUNDLE.md), [Windows deployment](../../docs/decisions/ADR-0026-windows-agent-process.md), [offline delivery](../../docs/decisions/ADR-0030-guest-agent-delivery.md), [Windows signing](../../docs/decisions/ADR-0031-windows-guest-signing.md). Числа wire format и порядок ниже — решения этого проекта, не результаты измерений.

## 1. Режим и граница совместимости

VMHost запускается явно с **`--control-v3 --socket-fd 3 --bundle PATH`**. Один подключённый `AF_UNIX/SOCK_STREAM` socketpair обслуживает одну машину и одно соединение. Listener, reconnect, продолжение прежней session, автоматический retry/downgrade и определение версии по первым байтам запрещены. Корректность launch FD и lock `.odvm` проверяются по действующим правилам [VM_BUNDLE §2.1](../../docs/specs/VM_BUNDLE.md#21-lock); lock берётся до HELLO. Путь `.odvm` — существующий launch argument, не путь к tools. Невалидный launch завершается без кадров со статусом 2.

В v3 имеется только **wire product profile `64`**. Это не display profile и не `OD_PRODUCT_SESSION_PROFILE_WINDOWS_UNIFIED_V1 = 1`; VMHost явно переводит его в отдельный product ABI. v3 не экспортирует display/input/agent handles и не обещает desktop, COM2 service integration или Windows boot. Launch с test-only профилями/инъекциями, `--input-fd`, `--display-fd` и режимами v0/v1/v2 вместе с v3 недопустим. Существующие input/display протоколы сохраняются для прежних режимов.

**Ни один v3 кадр ни в одном направлении не переносит FD.** Любой `SCM_RIGHTS`, включая HELLO, PREPARE, повтор, семантически отвергаемый или неполный кадр, — фатальное нарушение протокола. Получатель MUST читать ancillary data через `recvmsg`, закрыть все фактически полученные FD до teardown и закрыть соединение без ответа. `MSG_CTRUNC`, неожиданный ancillary record и ancillary bytes без допустимого кадра также фатальны; уже извлечённые FD закрываются. FD нельзя оставлять в очереди, назначать ему роль или использовать для fallback. Отправка/приём дескрипторов протокола кадров прежних режимов не становится частью v3.

## 2. Кадр и закрытый набор сообщений

Все целые беззнаковые, **little-endian**, без padding и host struct casts. Заголовок ровно 16 байт:

| Offset | Bytes | Поле | Значение |
|---:|---:|---|---|
| 0 | 4 | magic | ASCII `ODCP`, `4f 44 43 50` |
| 4 | 2 | version | Ровно `3` |
| 6 | 2 | kind | Таблица ниже |
| 8 | 4 | request_id | §4 |
| 12 | 4 | payload_length | Точная длина kind, не более 65520 |

Кадр содержит ровно `16 + payload_length` байт. Максимум 65536 байт; вход буферизуется не более одного максимального кадра, выход — не более 131072 байт. Полный заголовок проверяется до выделения payload; partial read/write не меняет границу кадра. Переполнение выходной очереди — fatal host failure с teardown; запрещено терять терминальный ответ или продолжать CPU после потери control. EAGAIN означает ожидание writable, а не успешную доставку. Никакого wire timeout здесь нет.

| Direction | Kind | Имя | Payload bytes |
|---|---:|---|---:|
| Client → VMHost | 1 | `HELLO` | 32 |
| VMHost → Client | 2 | `READY` | 32 |
| Client → VMHost | 3 | `CONFIGURE` | 1596 |
| Client → VMHost | 4 | `PREPARE_TOOLS` | 16 + release_len, 17–144 |
| Client → VMHost | 6 | `START` | 24 |
| Client → VMHost | 9 | `STOP` | 16 |
| Client → VMHost | 13 | `CANCEL_TOOLS` | 24 |
| VMHost → Client | 64 | `ACK` | 24 |
| VMHost → Client | 71 | `TOOLS_STATUS` | 32 |
| VMHost → Client | 255 | `ERROR` | 32 + detail_len, 32–1056 |

Все остальные kind, включая v2 `ATTACH_RESOURCE`, `PREPARE_DISK`, `QUERY`, `PAUSE`, `RESUME`, `SHUTDOWN`, clipboard/file transfer и snapshot команды, **не определены**. Совпадение чисел kind 4/13/71 с v2 не означает общую семантику. Неизвестный kind, неверное направление/версия/magic/длина, ненулевые reserved/неизвестные flags, неправильный handshake или ID — protocol violation: закрытие без ответа, статус процесса 4. EOF посреди кадра следует тем же правилам очистки; EOF на границе — потеря control, §10. Exit codes: 0 — завершённый STOP/нормальный terminal engine outcome; 2 — неверный launch; 3 — корректный HELLO с отказом lock/negotiation; 4 — protocol violation; 5 — GUEST_FAILED; 6 — host failure или неожиданный разрыв/ошибка transport. Для принятого STOP ожидаемое закрытие после ACK не считается неожиданным разрывом.

## 3. Явный handshake

HELLO и READY имеют ID 0. HELLO — единственный первый кадр. Клиент ждёт READY до любых запросов; VMHost отвечает ровно одним READY либо fatal ERROR и завершением. После handshake HELLO/READY запрещены.

HELLO, 32 байта:

| Offset | Type | Поле | Значение |
|---:|---|---|---|
| 0 | u32 | profile | 64 |
| 4 | u32 | required_caps | MUST включать бит 0 |
| 8 | u32 | optional_caps | Не пересекается с required_caps |
| 12 | u32 | flags | 0 |
| 16 | u32 | product_abi_version | Точно `0x00010000` |
| 20 | u32 | media_abi_version | Точно `0x00010000`, если запрошен бит 1; иначе 0 |
| 24 | u64 | reserved | 0 |

Closed capability mask: bit 0 (`1`) **PRODUCT_SESSION_ROUTE**; bit 1 (`2`) **BUNDLED_TOOLS_PREPARATION_ROUTE**, требует bit 0. Другие requested bits недопустимы как required (`unsupported_capability`); неизвестные optional bits игнорируются. Непересечение масок и известные flags проверяются до negotiation. Нет negotiation по гостевым ODAG bits.

READY, 32 байта:

| Offset | Type | Поле | Значение |
|---:|---|---|---|
| 0 | u32 | profile | 64 |
| 4 | u32 | selected_caps | required_caps плюс поддержанные optional bits; только известные bits 0 и 1 |
| 8 | u32 | product_abi_version | `0x00010000` |
| 12 | u32 | product_abi_caps | Реальные bits product ABI; WINDOWS_UNIFIED обязателен |
| 16 | u32 | media_abi_version | `0x00010000`, если выбран bit 1; иначе 0 |
| 20 | u32 | tools_admission | 0 = trustUnavailable; 1 = production policy доступна для отдельной проверки выпуска |
| 24 | u64 | reserved | 0 |

Bit 1 выбирается только при наличии media ABI exact version и product ABI PREPARED_TOOLS capability. Отсутствующие symbols, версия или обязательный ABI capability дают fatal `abi_unavailable`, ID 0, failed_kind 1; неизвестный профиль — `unsupported_profile`, обязательный route — `unsupported_capability`. Неуспешный lock после корректного HELLO даёт fatal `busy`, `lock_changed`, `lock_invalid` или `io_error` до negotiation, затем exit 3. Ошибочный первый кадр закрывается без ERROR.

Capability означает реализацию маршрута, а не успешное доверие. `tools_admission=0` совместим с выбранным bit 1: PREPARE может быть принят и затем завершиться `trust_unavailable`. При невыбранном bit 1 tools_admission MUST быть 0. Значение 1 не аутентифицирует release и не заменяет его admission. Сегодня `ToolsCatalogTrust.production()` всегда отказывает; будущая реализация MUST сохранять 0 и отказ, пока production gate не реализован и не принят. Клиент проверяет exact versions, выбранные required bits и зависимость caps; несовпадение закрывает соединение. Не отправлять запрос по другой версии после отказа.

## 4. ID, повтор и поколения

Новые запросы после READY имеют ID 1, 2, … строго без пропусков. ID 0 запрещён. VMHost ведёт high-water `H`; структурно корректный новый запрос `H+1` расходует ID до семантического отказа. ID больше `H+1` фатален. После `0xffffffff` нужен новый процесс; wrap запрещён.

Хранятся последние **64 терминальных request replies** (kind, ID, ACK/ERROR). Повтор ID ≤ H не исполняет действие: тот же kind в кеше воспроизводит ACK с status `replayed_ok` либо ERROR с replayed flag; другой kind — `request_id_conflict`; вытесненный ID — `request_id_stale`. Payload повтора проверяется структурно, но его значения не заменяют исходные. Повтор запроса в полёте с тем же kind получает ACK `in_progress`, другой kind — conflict. Повтор не расходует H и не запускает capture/create/quantum/STOP заново. TOOLS_STATUS не переигрывается: это событие ресурса, а не request reply. Терминальный ACK PREPARE подтверждает принятие подготовки; отдельный единственный terminal TOOLS_STATUS завершает её результат (§6).

Разрешён один request в полёте; PREPARE освобождает request-in-flight после ACK принятия, хотя worker остаётся занят. STOP разрешён при незавершённой подготовке и при ожидании START output fence. Другой новый запрос во время request-in-flight получает `operation_in_progress`. Ответ refusal тоже кешируется. Протокольная ошибка/разрыв может оборвать ответ без известного клиенту результата; автоматический retry запрещён.

`config_generation:u64` равно 0 до успешного CONFIGURE и **1** после него. Одна новая CONFIGURE попытка на соединение; повтор по тому же ID — только replay. Даже семантически отвергнутую CONFIGURE нельзя исправлять вторым новым CONFIGURE: `already_configured`; исправленная конфигурация требует нового процесса/соединения. Это явное сужение v3, не изменение v2. Нет reconfigure и неявного повышения поколения.

`prepare_generation:u64` назначает VMHost при принятии PREPARE, начиная с 1, монотонно и **никогда не переиспользуя в процессе**, отдельно от request_id и внутренних ABI tokens. На исчерпании — `generation_exhausted`, без нового worker. Слот связан с одним соединением, config_generation, prepare_generation и исходным prepare_request_id. Никакой ABI token не передаётся по wire. 0 означает отсутствие preparation, а не последнюю подготовку. Новое соединение не получает старый ресурс даже при совпадении чисел.

## 5. CONFIGURE

1596 байт: `u32 machine_profile = 64` в offset 0; **байты 4–1587 имеют ровно layout CONFIGURE v2 §6.1** (memory_mib, vcpu_count, display_screens, network/audio/clipboard/boot_media, disk/shared-folder counts, reserved, четыре 256-byte disk slots и восемь 68-byte shared-folder slots); дополнительное поле **u64 rtc_base_unix_seconds в offset 1588**. Это новый v3 payload, не использование reserved v2. Wire u64 не обязан быть выровнен. Структурные правила нулевых unused slots/padding и disk-name encoding берутся из указанного layout; никакого указателя или FD там нет.

Значения v3: memory_mib **256–65344 включительно**, кратно 2; верхняя граница соответствует product ABI ram_bytes ≤ `0xF_F400_0000`. Выход за этот диапазон или нечётное значение — семантический `invalid_config` с aux0 = 4 при CONFIGURE, до любого вызова product ABI. Независимый предел v2 65536 MiB этим не меняется. Остальные значения v3:  vcpu_count ровно 1; display_screens ровно 1 как фиксированное поле конфигурации, без обещания display route. network/audio/clipboard_sync/boot_media и shared_folder_count ровно 0. rtc — явные UTC Unix seconds `[0,253402300799]`, 0 означает epoch. Продуктовый ABI получает ram_bytes = memory_mib × 1048576 и явный rtc; host time не подставляется. Disk_count 0–4 и валидные disk slots допускаются как описание конфигурации, но обычные диски не открываются и START/STOP с ними получают `unsupported_durability`. Tools не занимают disk slot и не записываются в config.plist.

CONFIGURE допустим только в stopped до первой попытки; успех ACK сохраняет конфигурацию и generation 1, не открывает диски, не создаёт session и не запускает CPU. Невалидное значение/UTF-8/имя — `invalid_config` (aux0 — первый offset), структурное нарушение reserved/padding/count/длины — fatal. Успешная конфигурация неизменяема до выхода VMHost.

## 6. PREPARE_TOOLS и CANCEL_TOOLS

PREPARE_TOOLS, **ровно 16 + release_len** байт:

| Offset | Type | Поле |
|---:|---|---|
| 0 | u64 | config_generation, ровно принятая ненулевая generation |
| 8 | u16 | release_len, 1–128 |
| 10 | u16 | flags = 0 |
| 12 | u32 | reserved = 0 |
| 16 | bytes | release, ровно release_len ASCII bytes |

Release — только `[A-Za-z0-9._-]`, кроме отдельных `.` и `..`; NUL, slash, path, bookmark, digest, manifest, размер образа, role, flags writable, descriptor number и FD запрещены. Release — **недоверенный selector**, а не authority. Неверная длина — fatal; неверные release bytes — `invalid_release`. Payload не содержит prepare_generation: его назначает VMHost.

Порядок отказа PREPARE: negotiation bit 1; configured; совпадение config_generation; stopped; корректность release; пустой слот; доступность следующего generation. Ошибки соответственно `unsupported_capability`, `not_configured`, `stale_generation`, `invalid_state`, `invalid_release`, `tools_busy`, `generation_exhausted`. Отказ не заменяет existing ready snapshot. При принятии резервируется единственный слот и bounded worker; ACK ok содержит новое prepare_generation, затем TOOLS_STATUS preparing. Даже немедленный результат worker публикуется только после этих кадров. На accepted preparation приходится ровно один terminal TOOLS_STATUS ready/failed/cancelled; после disconnect доставка не обещана.

Worker MUST последовательно: аутентифицировать фактически running helper по закреплённым Developer ID/Team ID/helper identifier; получить pin из его **загруженного main Mach-O**; открыть `Contents/Resources/GuestTools/<release>/catalog.json` относительно удержанной и проверенной app/release directory chain без следования symlink (`O_NOFOLLOW`); скопировать catalog в owned bytes, сравнить их SHA-256 с pin и разобрать **эти же bytes**; проверить точное совпадение release selector с catalog; отвергнуть catalog с размером raw вне [1 MiB, 128 MiB] как invalid_tools_image (нижняя граница product board), а image.path кроме фиксированного `tools.raw` как trust_rejected; открыть `tools.raw` относительно того же удержанного release directory FD с `O_RDONLY|O_NOFOLLOW|O_CLOEXEC|O_NONBLOCK`; проверить actual regular-file/O_RDONLY и передать borrowed FD и только authenticated catalog metadata в настоящий media ABI. Worker удерживает FD на весь borrow; ABI делает owning duplicate и существующим verifier захватывает с нулевого offset private owned snapshot ≤128 MiB, проверяет полный hash/размер/GPT/FAT/inventory. Проверяется/используется один snapshot. Повторное открытие source после capture запрещено. Source FD закрывается владельцем после завершения capture, не другим потоком во время read. Pathname/static outer-app check не удостоверяет catalog/raw; целый outer-app seal не обещан при ABA. Нет client-supplied trust, fixture/ad-hoc fallback или production test constructor.

Неподдержанный production trust даёт terminal failed с `trust_unavailable`, неизвестный разрешённой policy release — `release_unavailable`, отказ trust/catalog — `trust_rejected`, чтения — `io_error`, verifier — `invalid_tools_image`, несовпадение ABI — `abi_unavailable`. Media ABI status IO_ERROR (2) отображается в io_error; NOT_READ_ONLY/NOT_REGULAR_FILE/TOO_LARGE/INVALID_IMAGE/IMAGE_HASH_MISMATCH/SIZE_MISMATCH (3–8) — в invalid_tools_image; HANDLE_EXHAUSTED (11) — в handle_exhausted. INVALID_ARGUMENT/BUSY/INVALID_HANDLE (1/9/10) при сериализованном корректном VMHost вызове, неизвестный status или OK с нулевым token — host_failure с teardown, а не отказ гостя или новый capture. Release допустим только с sole live token; неожиданный отказ release — host ownership failure. Media ABI handle остаётся внутри VMHost. Ready содержит один owned token/snapshot, не session/backend и не running. VM остаётся stopped. Worker завершается и отдаёт/освобождает свои ресурсы до terminal publication. До ready START не ждёт worker и получает `tools_not_ready`.

CANCEL_TOOLS, 24 байта: u64 config_generation@0; u64 prepare_generation@8; u32 prepare_request_id@16; u32 reserved=0@20. Все три идентификатора должны точно совпасть с текущим слотом. Проверки: configured, config generation, stopped, slot identity; затем действие. Отказ — not_configured/stale_generation/invalid_state/unknown_preparation без изменения slot.

Для preparing CANCEL помечает generation отменённым, отвечает ACK ok и публикует TOOLS_STATUS cancel_requested. Worker/FD/slot остаются занятыми до его фактического завершения; новый PREPARE получает tools_busy, START — tools_not_ready. Поздний success освобождает token, а не публикует ready; после cleanup публикуется terminal cancelled. Повторный новый CANCEL того же ещё cancelling slot отвечает ACK ok без повторного события. Для ready CANCEL освобождает token до ACK и очищает слот; ранее отправленный terminal ready не заменяется вторым terminal событием. После очистки новый CANCEL этого generation — unknown_preparation. Слот после failed/cancelled пуст; исторический результат не является live slot. Нет обещанного wall-clock срока отмены или прерывания pread.

TOOLS_STATUS (ID **0**), 32 байта: u64 config_generation@0; u64 prepare_generation@8; u32 prepare_request_id@16; u32 phase@20; u32 failure@24; u32 reserved=0@28. Phase: **1 preparing, 2 cancel_requested, 3 ready, 4 failed, 5 cancelled**. Failure — ERROR code только при failed, иначе 0. Все три identity ненулевые и соответствуют принятому PREPARE. Порядок preparing → ready/failed либо preparing → cancel_requested → cancelled; cancel_requested может отсутствовать при STOP/disconnect. Нет byte progress, guest status или serialized token. Клиент MUST не путать terminal ready прошлой preparation с текущим live ресурсом после CANCEL/START.

## 7. START и fence первого quantum

START, 24 байта: **u64 operation_id@0; u64 config_generation@8; u64 prepare_generation@16**. Operation ID — durable identity операции, не request/preparation generation; пока durable operation record отсутствует, любое ненулевое значение даёт `unsupported_durability`.

Порядок проверок и владения обязателен:

1. stopped; configured; совпадающий config_generation; selector media. preparing/cancelling slot даёт tools_not_ready и сохраняется. Ready требует точный prepare_generation; при empty допустим только 0. Несовпадение — unknown_preparation, ready остаётся. Синтаксический/ID/state/generation отказ не является попыткой attach и не потребляет ready.
2. После этих проверок начинается одна допустимая попытка запуска. Ненулевой operation_id либо disk_count > 0 — **unsupported_durability**, затем повторная проверка принятых feature constraints (`invalid_config`, aux0 = offset), затем memory_mib > половины host physical memory — host_memory_exceeded. Для ready любой отказ этой и следующих launch проверок освобождает его token/snapshot, очищает slot и требует нового явного PREPARE перед следующим START с tools. Никакого автоматического запуска без tools. Подготовка и токен не обходят обычный durability guard.
3. Проверить symbols, exact product/media ABI versions/caps, требуемые board resources и firmware. Использовать ровно firmware resource `Contents/Resources/Firmware/firmware.bin`, подготовленный упаковщиком из [ADR-0032](../../docs/decisions/ADR-0032-tools-media-session.md#offline-packaging-slice); безопасно открыть/ограниченно скопировать actual regular file, без symlink, caller path/FD и test image fallback. Размер ровно 4194304; ODFWIMG1 проверяет существующий product ABI. Наличие ресурса, CRC и ad-hoc bundle signing не обещают production publisher trust или доверие остальным app resources.
4. Сформировать native product ABI config (size40, flags/reserved0, profile WINDOWS_UNIFIED=1, vCPU1, RAM/RTC). Передать sole local media token через inout или 0. `od_product_session_create_v1` создаёт idle board, не выполняя CPU. Safe refusal сохраняет исходный token; VMHost затем release его и очищает slot до ERROR. На успех ABI обнуляет media token и возвращает sole session token; тот же snapshot принадлежит worker/board до destroy. Не recapture/copy/reopen и не повторять create. Ни один handle не передаётся клиенту.
5. Установить владельца session и поставить **ACK START ok/state running** в output queue. Это готовность к исполнению, без утверждения о выполненной инструкции, Windows boot, tools discovery, установке service или guest readiness.
6. **До передачи последнего байта именно этого ACK START в control socket первым quantum командовать запрещено.** Fence достигается только когда последовательные успешные `send`/`write` приняли все header+payload байты ACK, включая ранее поставленные кадры в порядке stream. Enqueue/encode, готовность socket, partial write и создание session fence не достигают. Подтверждение клиентского чтения не требуется и не обещано. После fence цикл может явно вызывать bounded quantum (budget 1–65536) той же session; timer, callback и worker не могут запустить CPU раньше.

При write failure, EOF, protocol violation или принятом STOP до fence VMHost закрывает admission, не отправляет первый quantum, request_stop/destroy/join созданной session и освобождает её snapshot. Успешный create без доставленного ACK не повторяется. Если разрыв произошёл после fence, CPU уже мог исполниться; неизвестный результат не replayится в новом процессе. Отправленный ACK не даёт гарантию, что клиент его прочёл.

Статусы product create явно отображаются: UNSUPPORTED_HOST → abi_unavailable; INVALID_FIRMWARE → invalid_firmware; BUSY → busy; HANDLE_EXHAUSTED → handle_exhausted; безопасный MACHINE_ERROR → machine_error с полной очисткой. INVALID_ARGUMENT/INVALID_HANDLE/INVALID_STATE при корректно сформированном VMHost вызове, OK с нулевым handle или нарушением transfer — host_failure, не гостевая ошибка и не повод для fallback. Panic/ABI violation/memory corruption не маскируются catch-all.

## 8. STOP и окончание session

STOP, 16 байт: u64 operation_id@0; u64 config_generation@8. Generation должна совпасть с текущей (0 допустим только до успешного CONFIGURE). Сначала проверяется generation, затем ненулевой operation_id или принятая конфигурация с disk_count > 0 дают unsupported_durability. **Отвергнутый STOP не выдаётся за cleanup**: session/preparation не меняются. STOP не является guest SHUTDOWN и не обещает durable flush.

Принятый STOP закрывает новый admission/quantum, инвалидирует preparation delivery, освобождает ready, отменяет preparing (worker удерживает занятый слот до завершения), для session вызывает sticky request_stop вне owner queue, ждёт завершения единственного quantum, затем destroy/join на том же owner. BUSY destroy требует закончить outstanding quantum, без второго quantum и без потери handle. ACK STOP ok/state stopped ставится только после фактического cleanup worker/session; при живом transport terminal cancelled подготовки идёт до ACK STOP. После полного drain ACK соединение закрывается и VMHost выходит 0. STOP из stopped без ресурсов тоже ACK и exit. Нет upper latency bound. Safe teardown failure сохраняет ownership и следует fatal host-failure policy; нельзя сообщать успешный STOP с живым worker.

Состояния wire: **0 stopped, 1 running, 2 failed**. Нет STATE_CHANGED и внетекстового вывода как авторитетного состояния. Quantum BUDGET_EXHAUSTED продолжает ту же session; terminal STOPPED/HALTED/SHUTDOWN/RESET_REQUESTED заканчивает execution без автоматического reboot. Для guest terminal VMHost уничтожает session, отправляет fatal ERROR `session_ended` (aux0 = точный product quantum outcome), затем закрывает control и exit 0; GUEST_FAILED — fatal `guest_failed`, aux0=6, exit 5. Это результат engine, не подтверждение Windows shutdown. MACHINE_ERROR/host invariant — fatal host_failure, failed, exit 6, teardown без повторного quantum. Fatal ERROR после успешного START имеет ID0/failed_kind0. Client MUST трактовать EOF/child exit как terminal и не угадывать guest outcome при отсутствии ERROR.

## 9. ACK и ERROR

ACK, 24 байта: **u16 acked_kind@0; u16 status@2; u32 state@4; u64 config_generation@8; u64 prepare_generation@16**. Status: 0 ok (terminal request success); 1 in_progress (нетерминальный ответ на повтор in-flight); 2 replayed_ok (кешированный terminal success). Для ACK PREPARE generation — назначенный ресурс; CANCEL — адресованный ресурс; START — перенесённый ресурс или 0; STOP/CONFIGURE — 0. ACK in_progress содержит текущую известную generation, а не новый token. Это другой layout, чем ACK v2.

ERROR: u32 code@0; u16 failed_kind@4; u16 flags@6 (bit0 replayed, bit1 fatal; другие 0); u32 state@8; u16 detail_len@12; u16 reserved=0@14; u64 aux0@16; u64 aux1@24; detail UTF-8 bytes@32. detail_len 0–1024, payload точно 32+detail_len. Отправитель даёт валидный UTF-8 без NUL, обрезая по границе символа; detail диагностический, клиент не принимает по нему решения и при неверном тексте отображает replacement. Не включать секреты, исходные пути, clipboard/file contents. Для request отказа ID и failed_kind равны запросу; до READY ID0/failed_kind1; fatal вне запроса ID0/failed_kind0. Fatal — после best-effort drain ERROR закрытие и teardown. Без явно назначенного значения aux0/aux1 равны 0; raw ABI numbers/errno не подставляются вместо code.

Закрытое пространство code (0 не является ошибкой):

| Code | Имя | Значение |
|---:|---|---|
| 1 | invalid_state | Запрос недопустим в текущем состоянии |
| 2 | not_configured | Нет успешного CONFIGURE |
| 3 | already_configured | CONFIGURE попытка уже была |
| 4 | invalid_config | Недопустимое поле; aux0 = offset |
| 5 | stale_generation | Config generation не совпала |
| 6 | unsupported_profile | Только profile64 |
| 7 | unsupported_capability | Required/использованный route недоступен |
| 8 | abi_unavailable | Symbols/version/caps не подходят |
| 9 | unsupported_durability | Нет разрешённой durable операции/обычного диска |
| 10 | host_memory_exceeded | aux0=request MiB, aux1=половина host MiB |
| 11 | invalid_release | Неверные selector bytes |
| 12 | tools_busy | Слот занят, включая cancelling worker |
| 13 | tools_not_ready | Подготовка ещё не закончилась |
| 14 | unknown_preparation | Нет exact live preparation identity |
| 15 | generation_exhausted | Non-reused preparation counter исчерпан |
| 16 | trust_unavailable | Production trust policy отсутствует |
| 17 | trust_rejected | Running identity/pin/catalog authentication отказали |
| 18 | release_unavailable | Selector отсутствует в разрешённом выпуске |
| 19 | invalid_tools_image | Snapshot size/hash/GPT/FAT/inventory отказали |
| 20 | io_error | Безопасный отказ file/socket preparation |
| 21 | invalid_firmware | Firmware resource/format отказал |
| 22 | busy | Bundle/session reservation занята |
| 23 | lock_changed | Проверка стабильности lock отказала |
| 24 | lock_invalid | Lock не допустимый файл |
| 25 | handle_exhausted | Product handle namespace исчерпан |
| 26 | machine_error | Безопасный отказ create/setup, не guest fault |
| 27 | operation_in_progress | Другой request ещё в полёте |
| 28 | request_id_conflict | Тот же ID, другой kind |
| 29 | request_id_stale | Ответ вытеснен из кеша |
| 30 | host_failure | Ошибка host integration/ownership |
| 31 | session_ended | Engine terminal outcome, aux0=2–5 |
| 32 | guest_failed | Engine GUEST_FAILED, aux0=6 |

Порядок общей обработки: framing/ancillary/handshake → request ID/replay → request-in-flight → command-specific проверки. Проверки state/generation предшествуют side effects. ERROR semantic refusal сохраняет transport; fatal используется только для handshake отказа и terminal process outcomes выше. Ни один ERROR не разрешает автоматический retry.

## 10. Потеря control, проверки и оставшиеся границы

На EOF/ошибке/протокольном нарушении закрыть новый admission и quantum, инвалидировать connection/config/preparation ownership, освободить ready, пометить worker отменённым; поздний результат только release. Не закрывать его используемый FD из другого потока. Для session request_stop → завершение текущего единственного quantum → destroy/join; до START fence quantum отсутствует. Только затем отпускаются process resources/lock. Process-fatal failure освобождает OS resources, но не изображается clean guest shutdown. Ни reconnect, ни snapshot/token импорт, ни reopen/recovery attach не допускаются. Этот teardown обязателен и если START ACK не доставлен.

До приёмки реализации отдельно проверить wire golden bytes/длины/endian, все reserved/ancillary/FD-close случаи (включая malformed/replay/truncation), handshake/version/caps с trustUnavailable, one-CONFIGURE и counters/exhaustion, exact generation binding, cancel/late worker, обычные disks unsupportedDurability, safe create refusal/release, output backpressure/partial writes и детерминированный **последний байт START ACK → первый quantum** fence, STOP/disconnect до/после fence и in-flight quantum, отсутствие CPU при create и полное destroy/join. Проверки обязаны использовать реальные ABI; test seams не становятся production trust overrides.

Windows installation остаётся полностью offline и требует отдельного admin installer внутри гостя. Service — Session 0, clipboard bridge — интерактивный пользователь по ADR-0026; host control не запускает installer/EXE и не заменяет COM2/ODAG negotiation. Tools snapshot/hash, macOS signing и ACK START не доказывают Authenticode/offline revocation, service/bridge ACLs, Windows driver discovery, firmware storage-handle exclusion, boot, ODAG HELLO или guest shutdown. Эти guest/production gates, ISSUE-055 и [ISSUE-776](../../docs/KNOWN_ISSUES.md#issue-776) остаются открыты. Документ не расширяет guest protocol, firmware boot order, writable storage или обещания доверия outer app.
