# Передача: ввод Windows в гостя на модели xHCI (ISSUE-808)

> Обновлено 2026-12-07 (позже этого снимка): прогоны 22–24 подтвердили ввод на настоящей Windows без потерь; разбор `hid_queued_reports` и остановки труб в простое, правки модели (`Stopped` сохраняет отчёты, `interrupt_report`, `TRACE_CAPACITY = 8192`) и итог — свежие записи [ISSUE-808](../KNOWN_ISSUES.md#issue-808). Ниже — состояние на момент передачи.

**Статус: прогон 22 выполнен 2026-12-07.** Приложение собрано и установлено `tools/build/install_app.py`. На экране Setup пользователь подтвердил, что мышь и клавиатура работают; в журнале `dropped_not_ready = 0`, `accepted = 697`. Труба Interrupt IN всё ещё снимается драйвером через ~6 с (`interrupt_stop` в 39 с), `hid_queued_reports = 0`. Запись [ISSUE-808](../KNOWN_ISSUES.md#issue-808) остаётся открытой, её последняя запись — «Двадцать второй прогон». Правка закоммичена отдельным коммитом; README.md (правка пользователя) в него не входит.

Связанные документы: [ISSUE-808](../KNOWN_ISSUES.md) (все прогоны 1–21), [XHCI_DEVICE §9.3](../specs/XHCI_DEVICE.md), [CLI §9.3](../specs/CLI.md), [ADR-0034](../decisions/ADR-0034-windows-install-from-iso-route.md).

## Задача

При ручной установке Windows 11 с носителя в окне машины (`windows-x64`) клавиши и мышь не работают, а указатель macOS исчезает в окне (2026-12-06). Цель — чтобы ввод доходил до Windows Setup. Правило работы, принятое в этом разборе: причину искать **замером** журнала модели xHCI, каждую правку семантики модели делать только после измерения, а не по чтению кода.

## Как снимать состояние

- Логи машины: `/Users/senya/Documents/Open Desktop/Windows 11.odvm/logs/` — `runner-report.json` (+ `.prev`), `framebuffer.bin`, `phase.jsonl`, `com1.txt`.
- `runner-report.json` → блок `xhci`: `final` (регистры на остановке), `events`, `events_dropped`, `events_capacity` (`TRACE_CAPACITY = 1024`). Каждая запись: `ns`, `what`, `slot`, `port`, `code`, `ready`, `at`, `words`.
- `runner-report.json` → блок `input`: `accepted`, `dropped`, `dropped_not_ready`, `hid_queued_reports`, `pending`, `queue_full_retries`, `released_on_unready`.
- Журнал не влияет на гостя: HCRST его не очищает, ничего в модели по нему не решается.

## Что установлено замером

1. **Приложение и канал ввода исправны.** Захват ввода включается щелчком по профилю (`MachineWindowModel.capturesByClick`), указатель скрывает `DisplayWindow.hidesHostCursor`; записи идут `InputChannelUI` → `InputHostChannel` → `WindowsMachineRunner.submitOwnerInput` → pipe `ODEI` → `input_channel.rs` → `InputAdapter` → `push_input_batch`. Первое измерение (`dropped_not_ready = 2144` из 2286) показало единственное молчаливое место — гейт `guest_driver_ready` → `XhciHandle::hid_endpoints_configured()`.
2. **Event Data TRB (тип 7) отвергался моделью.** Пятый прогон: `trb_invalid` на первом же TD Windows, DW3 = `0x00001c21` (IOC = 1, type = 7). Правка: `transfer_event` ставит ED (DW3 бит 2), `TRB Pointer` = параметр маркера, длина = EDTLA.
3. **PAE = 0.** Windows ставит конец TD маркером, и за коротким Data Stage нужен код Short Packet: `HCCPARAMS1` стал `0x0800_0101` (PAE = 1, AC64, xECP `0x800`). `HCIVERSION` оставлена `0x0100` решением модели.
4. **Цепочка с immediate data в Data Stage отвергалась.** `usbxhci` шлёт однобайтный `SET_REPORT` (IDT = 1, CH = 1): `scan_control_inner` теперь принимает chained Data Stage с длиной 1..=8 байт.
5. **Ввод дошёл, но тесно.** Двадцатый прогон: `hid_queued_reports = 16`, `pending = 6`, очередь машины (`REPORT_QUEUE_LIMIT = 16`) переполнялась (`queue_full_retries = 89`), модель исполняла один отчёт на TD.
6. **Причина остановки трубы найдена 21-м прогоном.** `interrupt_stop` DCI 3 в 38,993/38,994 с: TD драйвера лежал в кольце — `0x00000413` (Normal, C = 1, ENT = 1, **CH = 1**, IOC = 0, ISP = 0), за ним Event Data TRB. То есть TD Interrupt IN — цепочка Normal TRB **без IOC**, а конец TD — маркер; модель собирала маркеры только у control TD (`scan_control_inner`), поэтому прерываний не завершалось и драйвер через 5,6 с останавливал трубу.

## Что изменено в рабочем дереве (не закоммичено)

| Файл | Что |
|---|---|
| `crates/od-machine/src/xhci/trace.rs` (новый, не отслеживается) | кольцевой журнал контроллера: `TRACE_CAPACITY = 1024`, `XhciTraceEvent`, одно событие на изменение; при передаче поправлены устаревшие комментарии `INPUT_CONTEXT`/`CONFIGURE_CONTEXT` (12 записей по 16 байт, было «восемь по восемь») |
| `crates/od-machine/src/xhci/transfers.rs` | ED/параметр/длина маркеров, короткий пакет (PAE), chained Data Stage с IDT 1..=8, маркеры Interrupt IN и их события |
| `crates/od-machine/src/xhci/controller.rs` | запись журнала: HCRST, сброс порта, готовность HID, двербеллы, `ring_empty`/`td_incomplete`/`trb_invalid` + окно вокруг TRB, Input Context (12 × 16 байт), кольцо и остановка Interrupt IN, control TD |
| `crates/od-machine/src/xhci/commands.rs`, `trb.rs`, `regs.rs`, `mod.rs`, `lib.rs` | `transfer_event` с флагом ED, `TRB_TYPE_EVENT_DATA`, `EVENT_DATA`, `HCCPARAMS1 = 0x0800_0101`, экспорт журнала |
| `tools/runner/src/firmware_boot.rs` | блок `xhci` в `runner-report.json` (`final`, `events`, `events_dropped`, `events_capacity`) |
| `crates/od-machine/src/xhci/tests.rs`, `tests/hid.rs`, `tests/transfers.rs` | тесты маркеров, PAE, IDT, журнала: `an_event_data_trb_closes_the_data_stage_with_its_own_event`, `an_event_data_trb_before_the_setup_stage_is_a_marker_of_the_td`, `an_event_data_trb_behind_a_short_data_stage_reports_the_bytes_it_received`, `a_chained_data_stage_with_immediate_data_writes_the_bytes_of_the_trb`, `a_data_stage_with_immediate_data_*_is_a_trb_error`, `an_interrupt_in_td_ends_at_an_event_data_trb_with_its_report`, `the_trace_records_*` |
| `docs/specs/XHCI_DEVICE.md`, `docs/specs/CLI.md`, `docs/KNOWN_ISSUES.md` | контракт маркеров и PAE (§9.3), блок `xhci` журнала, записи прогонов 13–21 |

`README.md` в рабочем дереве изменён пользователем (22 строки удалены) — не трогать.

## Что проверено

- `cargo fmt --all -- --check` — чисто.
- `cargo check -p od-machine -p od-runner --all-targets --offline --features s8-20-nvme-fixture` — без ошибок (предупреждения `od-machine`/`od-firmware` прежние, не из этой правки).
- `cargo test -p od-machine --offline --lib xhci` — 479 passed, 0 failed, 2 ignored.
- `graphify update .` — выполнен после правки (89153 узла, 260236 рёбер, 1999 сообществ).
- **Независимого ревью нет:** в этом чате нет окружения с несколькими агентами (роль `ревью`, Codex `gpt-6.1-sol` high и Claude Opus high недоступны), поэтому диф проверен только сборкой и тестами, а не вторым чтением.

## Что не проверено

- Прогон 22 (приложение пересобрано и установлено, [ISSUE-808](../KNOWN_ISSUES.md#issue-808), запись «Двадцать второй прогон») подтвердил ввод на экране Setup: мышь и клавиатура работают, `dropped_not_ready = 0`. Не закрыто: `hid_queued_reports = 0` при работающем вводе и `interrupt_stop` DCI 3 через ~6 с после `configure_endpoint`. Причина расхождения счётчика не выяснена.
- Правки после прогона 22 (EDTLA маркеров Interrupt IN; несколько маркеров подряд в одном TD) проверены только тестами `od-machine`, на Windows не прогонялись.
- Какие данные Windows кладёт в событие маркера (параметр, ED, длину) устраивает ли `usbxhci`, и не остановит ли драйвер трубу по другой причине — неизвестно.
- Сколько отчётов в секунду модель успевает отдать одному TD и хватает ли очереди 16 для автоповтора и движения мыши — не измерено.

## Следующие шаги

1. Приложение с правками до прогона 22 собрано и установлено (`python3 tools/build/install_app.py`). Для проверки правок после прогона 22 его надо собрать заново (нужны `unconfined` и `reason`, 10–40 мин; профиль разработки с `s8-20-nvme-fixture`).
2. Запустить машину `windows-x64` с носителем Windows, дойти до экрана Setup, нажать несколько клавиш и подвигать мышь, остановить прогон.
3. Прочитать `logs/runner-report.json` → `xhci.events`: отсутствие `interrupt_stop` DCI 3 в первые ~6 с после `configure_endpoint`, `input.hid_queued_reports > 0` (сейчас 0 при работающем вводе — это и надо объяснить); смотреть `input.dropped_not_ready`, `pending`, `queue_full_retries`.
4. Если труба снова встаёт — по `interrupt_stop` видно TD в кольце (`at`/`words`); если маркер есть, а завершения нет, сверить с `usbxhci`, что он ждёт от события маркера (параметр, ED, длина), и править по замеру.
5. Пропускную способность (`REPORT_QUEUE_LIMIT = 16`, один отчёт на TD, блокировка `input_ready`) разбирать отдельным срезом — только после того, как отчёты пойдут без остановки трубы.
6. Результат прогона записать очередной записью ISSUE-808 и обновить [XHCI_DEVICE §9.3](../specs/XHCI_DEVICE.md); запись закрывать только после ввода на настоящей Windows.
