# Этап 11. Отчёт: интеграция с macOS и качество настольного продукта

Статус отчёта: **промежуточный. Этап 11 НЕ принят.** Документ фиксирует результаты коммитов и проверок на ветке `feat/s9-stage` (исходная точка — коммит `5e9e4e9`, добавление плана этапа 11). S11-00…S11-04, S11-05a и S11-07 приняты после соответствующих ревью 2026-11-27; S11-20 принято после независимого ADR/protocol review 2026-11-28; S11-21 принято 2026-11-29 после независимого code и final regression review; S11-22 принято 2026-11-29 по host v1 без файлов/clipboard на test-only канале без гостя. Остальные 37 из 47 задач не приняты. Это не закрывает gates G1–G3. Создание документов, каталогов или пустых модулей само по себе не закрывает задачи. Любой результат на профилях без гостевой ОС помечается «test-only, без гостя».

Связанные документы: [план этапа 11](../plans/STAGE_11.md), [этап 11 дорожной карты](../ROADMAP.md#этап-11-интеграция-с-macos-и-качество-настольного-продукта), [ADR-0006](../decisions/ADR-0006-desktop-app-shell.md), [архитектура](../ARCHITECTURE.md), [карта проекта](../PROJECT_LAYOUT.md), [состояние VM](../specs/VM_STATE.md), [реестр проблем](../KNOWN_ISSUES.md), [отчёт этапа 10](STAGE_10_REPORT.md).

## Итог: этап 11 закрыт как частичный (2026-11-07)

Решение пользователя (2026-11-07): закрыть этап 11 как **частичный** по плану §8 («честный частичный результат»). Выполнить целиком в исполнительской среде нельзя, и этап не объявляется принятым.

- **Принято частично:** G3 — S11-13 (`odctl`) и обработчики S11-12 в коде, с замечаниями ревью.
- **Не принято:** G1 (расхождения плана ↔ спецификации и архитектурное ревью; owner decision (б) подтверждено 2026-11-07, но runtime-гипотезы `SCM_RIGHTS`/TCC и прочие блокеры остаются открыты); G2 (ручной UI-чеклист не выполнен; S11-05c и S11-14 без ревью подпрограммой; мастер без таймаута); S11-61 (исторические RSS-прогоны не закрывают критерий; новый app-owned `phys_footprint` harness подготовлен частично, но active/key gate заблокирован текущей locked console session; [ISSUE-729](../KNOWN_ISSUES.md#issue-729)); S11-51 (scope написан и проверен двумя ревью, ждёт решений владельца).
- **Не выполнено:** S11-60 (чеклист §2 `DESKTOP_APP.md` должен пройти человек на основном host дважды в разные дни со скриншотами); S11-70 и S11-71 (blocked: S11-24, S11-25, S11-26, S11-31e, S11-40 (контракт написан, owner decision получено; Linux static driver check не закрыт), S11-41 не начат).
- **Подтверждено владельцем 2026-11-07:** решение (б) ADR-0006 (без App Sandbox) и путь печати A как целевой. Гипотезы про `SCM_RIGHTS` и TCC на macOS остаются непроверенными.
- **Подтверждено владельцем 2026-11-28:** S11-20 — канал агента UART/COM2 (`0x2F8`, IRQ3), профиль 16450 без FIFO. Это решение о целевом канале, не подтверждение реализации или guest OS compatibility.
- **Открытые решения владельца:** расхождения план ↔ спецификация (`SHUTDOWN` без агента, `busy`); доступ гостя к CUPS на host; подтверждение scope USB (только HID) и пути C; метрика RSS для длительного прогона (`phys_footprint`) и порог.
- **Не проверено на железе:** сон Mac и пробуждение, смена дисплеев, давление памяти и нехватка места, окна и диалоги глазами, гость.
- **Приёмка задач:** 10 приняты (S11-00, S11-01, S11-02, S11-03, S11-04, S11-05a, S11-07, S11-20, S11-21, S11-22); остальные 37 из 47 задач не приняты. S11-02 принята только по нормативному bundle v1 контракту; S11-03 — по нормативному control v2 контракту; S11-04 — по test-only lifecycle process slice без гостя; S11-05a — по SwiftPM package/build/test boundary и release smoke parity; S11-07 — только по RAW create/inspect C ABI и его проверкам; S11-20 — только по owner-approved выбору транспорта и нормативному wire protocol; S11-21 — по реализации COM2 device/binding, firmware publication и evidence в §S11-21, без заявления о guest OS compatibility; S11-22 — по host-сервису protocol v1 без файлов/clipboard на test-only канале без гостя. Эти приёмки не закрывают S11-05b, S11-08, функциональную приёмку CLI, runtime follow-ups или gates G1–G3.

## 1. Сводка

Всего задач S11-00…S11-71 по плану: 47 (S11-00…S11-04, S11-05a/b/c, S11-06…S11-14, S11-20…S11-30, S11-31a…e, S11-32…S11-34, S11-40…S11-43, S11-50, S11-51, S11-60…S11-62, S11-70, S11-71).

| Статус | Количество | Задачи |
|---|---|---|
| Принято | 10 | S11-00, S11-01, S11-02, S11-03, S11-04, S11-05a, S11-07, S11-20, S11-21, S11-22 |
| Не приняты | 37 | Остальные задачи; частичные статусы и детали — в таблице ниже |

S11-00…S11-04, S11-05a и S11-07 приняты после соответствующих ревью 2026-11-27; S11-20 — после независимого ADR/protocol review 2026-11-28; S11-21 — после независимых implementation и final regression reviews 2026-11-29; S11-22 — после host-scope acceptance review 2026-11-29. Таблица задач ниже отражает эти статусы и не закрывает guest/runtime follow-ups.

В плане отмечены принятыми S11-00…S11-04, S11-05a и S11-07 после ревью 2026-11-27, S11-20 после независимого ADR/protocol review 2026-11-28, S11-21 и S11-22 после review 2026-11-29; остальные задачи и gates G1–G7 не приняты.

## 2. Таблица задач

S11-00 принят после архитектурного ревью 2026-11-27; фактический результат и границы приёмки — в разделе S11-00 ниже.

| Задача | Статус | Коммит | Ревью | Название | Зависимости / blocked (по плану §6) |
|---|---|---|---|---|---|
| S11-00 | accepted | — | Архитектурное ревью 2026-11-27: без замечаний ([ADR-0006](../decisions/ADR-0006-desktop-app-shell.md#архитектурное-ревью-s11-00-2026-11-27)) | Зафиксировать scope, завести отчёт, принять решения ADR-0006 и обновить карту | — |
| S11-01 | accepted | — | Review 2026-11-27: passed | Написать методику проверки приложения и lifecycle | S11-00 |
| S11-02 | accepted | — | Архитектурное ревью 2026-11-27: принято только нормативное описание bundle v1; runtime-проверки остаются follow-up | Контракт bundle VM и каталога машин | S11-00 |
| S11-03 | accepted | — | Независимое архитектурное ревью пройдено 2026-11-27 | Нормативный control protocol v2: жизненный цикл VM | S11-00, S11-02 |
| S11-04 | accepted | — | Независимое code/spec review пройдено 2026-11-27; приёмка только process lifecycle test-only, runtime gates открыты | Lifecycle v2 в VMHost на test-only профилях без гостя | S11-03 |
| S11-05a | accepted | — | Независимое ревью пройдено 2026-11-27 | Swift Package: цели, перевод тестов, паритет бинарников | S11-00 |
| S11-05b | not_started | — | — | Сборка `OpenDesktop.app`, entitlements и `Info.plist` | S11-05a |
| S11-05c | not_started | — | — | Перевод smoke и README на новую сборку | S11-05b |
| S11-06 | in_progress (Catalog/deletion code review passed; manual checklist partial, UI evidence gates open) | — | — | Библиотека машин: список, запуск, пауза, остановка, удаление, события | S11-02, S11-04, S11-05a |
| S11-07 | accepted | — | Независимое code/spec review пройдено 2026-11-27; приёмка только RAW create/inspect ABI | C ABI создания и проверки RAW-образа | S11-02 |
| S11-08 | not_started | — | — | Мастер создания VM и команда `PREPARE_DISK` | S11-06, S11-07 |
| S11-09 | not_started | — | — | Каталог ошибок и их показ | S11-03, S11-06 |
| S11-10 | not_started | — | — | Окно дисплея и ввод внутри приложения | S11-06 |
| S11-11 | not_started | — | — | Выход из приложения, сбой VMHost и повторный запуск | S11-06, S11-09 |
| S11-12 | not_started | — | — | Сон/пробуждение Mac, смена дисплеев, нехватка места и памяти | S11-06, S11-10 |
| S11-13 | not_started | — | — | CLI `odctl` на том же контракте | S11-06, S11-08, S11-09 |
| S11-14 | not_started | — | — | Сквозной срез оболочки и измерения | S11-05c, S11-08, S11-10, S11-11, S11-13 |
| S11-20 | accepted | — | Независимое ADR/protocol review прошло 2026-11-28; owner choice COM2 подтверждён 2026-11-28 | ADR-0007 и протокол гостевого агента | S11-00 |
| S11-21 | accepted | stage11 | Независимые code и final regression reviews PASS; system gate 21/21 | Устройство канала агента в `od-machine` и ABI | S11-20; граница с открытой S4-24 зафиксирована |
| S11-22 | accepted (host v1, test-only/no guest) | stage11 | Agent service and lifecycle reviews PASS; bridge `7ef33f7` and binding `eb9e64d` reviewed; guest PIO/OS/timing/DONE semantics remain open | Сервис агента в VMHost: handshake, время, shutdown | S11-04, S11-21 |
| S11-23 | accepted (freestanding, no OS) | stage11 | Независимый Sol/high re-review PASS; `stage11_agent_probe_profile_completes_caps_time_sync_and_shutdown_over_com2`, `testStage11AgentProbeCompletesHelloTimeSyncAndShutdownOverSessionCOM2`, `vmhost_stage11_agent_lifecycle_smoke.py` | Freestanding probe агента — сквозной срез без ОС | S11-21, S11-22 accepted; OS agent/shutdown/time-setting/compatibility are S11-27/S11-28 and ISSUE-701 follow-ups |
| S11-24 | bounded host/UI code slice reviewed PASS (not accepted) | stage11 | gpt-6.1-sol/high review PASS 2026-12-01; targeted suites: 108 passed; host smoke 9/9; signed foreground CPU/key-window gate remains open as ISSUE-728 | Буфер обмена (текст): host-часть | S11-22, S11-10 |
| S11-25 | not_started | — | — | Drag-and-drop файлов: контракт и host-часть | S11-22, S11-10 |
| S11-26 | implemented, review passed (not accepted) | stage11 | ISSUE-656(2),(4),(6): bounded code reviews passed; full shared-folder contract remains open | Общие папки: контракт и host-сервис с защитой корня | S11-00, S11-03, S11-20 |
| S11-27 | not_started | — | — | Гостевой агент Windows | S11-22; blocked до этапа 8 |
| S11-28 | not_started | — | — | Гостевой агент Linux | S11-22; blocked до этапа 5 |
| S11-29 | not_started | — | — | Гостевые драйверы общих папок и сквозной срез | S11-26, S11-27/S11-28; blocked до этапов 5/8 |
| S11-30 | accepted (architecture/contract only) | `06d5f23`, `964b9d3` | исходное ревью Opus high 2026-11-22; делегированный выбор варианта А и повторное независимое ревью `gpt-6.1-sol/high` 2026-12-01 — PASS после двух minor | ADR-0008 и контракт сети | S11-00 |
| S11-31a | accepted (bounded host foundation only) | stage11 | `gpt-6.1-sol/high` review PASS 2026-12-01; focused `nat::tests`: 53/53; elevated `od-host` lib suite: 805 passed, 0 failed, 6 ignored; workspace check PASS; full package gate remains failed at ISSUE-720 | Trait backend, queues, L2/L3 parse and malformed-input handling; no product I/O loop (ISSUE-665) | S11-30 |
| S11-31b | partial, not accepted | stage11 | Sol high: два DNS fix и тесты reviewed; ISSUE-671 открыта | DHCP и DNS-пересылка | S11-31a |
| S11-31c | partial, not accepted | stage11 | Sol high read-only audit: synthetic/loopback code exists; ISSUE-665/669/670 open | UDP и ICMP echo | S11-31a |
| S11-31d | partial, not accepted | stage11 | Sol high: sequence-order fix reviewed; ISSUE-666 открыта | TCP | S11-31a |
| S11-31e | measured (preliminary, not accepted) | stage11 | Opus high: оформление исправлено, повторное ревью чистое; ISSUE-706 |  Измерение NAT на loopback | S11-31b, S11-31c, S11-31d |
| S11-32 | partial (bounded BAR2 slice reviewed PASS) | — | gpt-6.1-sol/high: code/spec review PASS 2026-12-01; full task remains open | Модель NIC, совместимая с Intel 82540EM | S11-30, S11-31a; guest-driver evidence belongs to S11-33 |
| S11-33 | not_started | — | — | Сквозной сетевой срез с Linux | S11-31e, S11-32; blocked до этапа 5 |
| S11-34 | not_started | — | — | Измерения сети с гостем | S11-33 |
| S11-40 | open, partial static evidence; not accepted | `1fde12f`, `cdf637b` | Owner decision 2026-11-26; publisher reference and pinned upstream controller audit recorded earlier; local content-hash evidence reverified, but authenticated source-to-binary provenance, ISO bytes and module inclusion remain open | Класс аудиоустройства, правка платы и контракт | S11-00; решение владельца |
| S11-41 | not_started | — | — | Host backend звука с offline-проверкой | S11-40, S11-04 |
| S11-42 | implemented, review passed (not accepted) | stage11 | Opus high: 2 major, 5 minor исправлены; ISSUE-702 |  Модель аудиоустройства | S11-40; blocked до S4-30 при PCI-устройстве |
| S11-43 | not_started | — | — | Сквозной аудиосрез | S11-41, S11-42; blocked до этапов 5/8 |
| S11-50 | not_started | — | — | Scope интеграции гостевых окон | blocked до S10-23 |
| S11-51 | not_started | — | — | Scope USB-классов и печати | S11-62 |
| S11-60 | not_started | — | — | Полный пользовательский сценарий | S11-14, S11-12 |
| S11-61 | partial harness prepared; not accepted (GUI session locked, ISSUE-729) | — (uncommitted) | Signed release build and startup/cleanup probes; no 6.5m or full run | App-owned `phys_footprint` soak | S11-14, S11-12 |
| S11-62 | not_started | — | — | Промежуточное ревью и приёмка gates G1–G3 | S11-14, S11-12, S11-13, S11-61 |
| S11-70 | not_started | — | — | Независимое итоговое ревью host-частей | S11-62, S11-22, S11-24, S11-25, S11-26, S11-31e, S11-40, S11-41 |
| S11-71 | not_started | — | — | Документация и приёмка этапа в достигнутых границах | S11-70 |

## 3. Задачи

Разделы по задачам добавляются вместе с самой задачей. Пустой раздел не означает выполнения.

### S11-00. Зафиксировать scope, завести отчёт, принять решения ADR-0006 и обновить карту

**Текущий статус (2026-11-28):** S11-00 принят после архитектурного ревью без замечаний ([ADR-0006](../decisions/ADR-0006-desktop-app-shell.md#архитектурное-ревью-s11-00-2026-11-27)); остальные 39 задач не приняты. Приёмка S11-00 не закрывает gates G1–G3. `Package.swift`, `apps/cli/` и `apps/macos/Sources/Shared/` не создавались в рамках первоначального среза S11-00. Актуальные непроверенные свойства `SCM_RIGHTS`/TCC перечислены в текущих формулировках документов, а не в исторических открытых вопросах ниже.

#### Историческая запись первоначального среза (2026-11-06)

На тот момент основанием были `db70d1a`; статус S11-00 был не принят, в таблице — `not_started`. Следующие файлы, проверки, находки ревью и открытые вопросы сохранены как факты на дату записи, а не как текущий status/open-decision list.

Файлы:

- новые: `docs/reports/STAGE_11_REPORT.md` (этот отчёт), [ADR-0006](../decisions/ADR-0006-desktop-app-shell.md) (статус «предложен, ждёт архитектурного ревью»; решение (б) — подтверждено владельцем 2026-11-07; runtime-гипотезы остаются открыты);
- изменены: `docs/PROJECT_LAYOUT.md` (текстовые строки: `ODShared`, `apps/cli/`, документы этапа 11; машиночитаемый перечень каталогов не тронут), `apps/AGENTS.md` (строки про `cli/Sources/` и способ сборки), `docs/plans/STAGE_11.md` (только строка статуса в S11-00 и строка глоссария про bookmark).
- не создавались: `Package.swift`, каталоги `apps/cli/` и `apps/macos/Sources/Shared/`, Swift-файлы.

Проверки: `python3 tools/check_layout.py` — 45 ошибок до и после (новых нет); `git diff --check` чист; локальные ссылки новых и изменённых документов существуют. Не проверено: `graphify update .` не запускался (кода нет); повторное ревью проведено (блокеров нет); замечания второго ревью — граф зависимостей `ODShared`/`ODAtomics`/`od-vmhost` и косметика — исправлены.

Результат независимого ревью: 12 замечаний, часть исправлена в документах, часть оформлена как открытые вопросы и предлагаемые правки плана, которые не вносились в рамках S11-00:

- исправлено в документах: согласован статус S11-00 (отчёт, строка статуса плана); в ADR — объяснение ограниченной передачи дескриптора против правила §4; `ODAtomics` содержит только `FrameTransportAtomics.h`, `VMHostABI.h` отнесён к `od-vmhost`; утверждения про независимость дескриптора от TCC/песочницы и про достаточность обычного bookmark переформулированы как гипотезы S11-04; lock `<bundle>/lock` описан как проектное утверждение (появится в S11-02/S11-04); состав `ODShared` приведён к S11-05a; пометки «создаётся в S11-05a» и «создаётся в S11-20» в карте проекта и `apps/AGENTS.md`; строка глоссария `STAGE_11.md` про bookmark; терминология в ADR.
- открытые вопросы для архитектурного ревью (нормативные документы не менялись): уточнить ARCHITECTURE §4 (дескриптор с ролью в типе сообщения); обновить ARCHITECTURE §2 и §9 (Xcode), кто и когда — после принятия ADR; как `odctl run` без UI получает ISO и диски вне bundle (см. список для S11-13 ниже).
- предлагаемые правки плана, ждут решения владельца по (б): S11-02 (формат `config.plist`, `boot_media` и `disks` как bookmark — без непроверенных утверждений про доступ), S11-04 и S11-06 (smoke перезапуска: доступ по bookmark и TCC, каталог `~/Documents/Open Desktop/`), S11-00 (обоснование в пункте (б) «доступ по bookmark привязан к процессу приложения»); S11-05a — убрать `VMHostABI.h` из `ODAtomics` и отнести к `od-vmhost`; S11-00 — добавить в список `ODShared` (`HIDUsage`, `InputTranslation`, `Viewport`) для согласованности с S11-05a.

### S11-01. Написать методику проверки приложения и lifecycle

**Текущий статус (2026-11-27):** S11-01 принята после финального повторного review актуализации; два предыдущих review записаны ниже. Ручной UI, TCC, guest OS и performance проверки не объявляются выполненными.

- Файл: [DESKTOP_APP.md](../testing/DESKTOP_APP.md). Содержит пять уровней доказательств, восемь ручных UI пунктов, правила измерений и честности, test-only границы и текущие команды/ссылки.
- Предыдущие ревью: первый проход — 9 замечаний, исправлены; второе — блокеров нет, затем отдельно исправлены minor замечания (два подслучая удаления, fingerprint по плану, формулировка уровня 3, английские слова). Вторая ревизия после этих правок отдельно не проверялась; финальное повторное review актуализации пройдено 2026-11-27.
- Проверки документа: локальные ссылки/якоря и `python3 tools/check_layout.py`; статус текущих запусков UI, TCC, guest и performance — не выполнены/не подтверждены этим doc-only срезом.
- Ограничения методики записаны в тексте; в `KNOWN_ISSUES.md` не вносились, так как это ограничения доказательств, не подтверждённые дефекты.

### S11-02. Контракт bundle VM и каталога машин

**Текущий статус (2026-11-27):** S11-02 принята после независимого архитектурного ревью. Приёмка охватывает только нормативный bundle v1 контракт; она не подтверждает runtime-свойства и не закрывает последующие задачи или проверки.

- Спецификация задаёт bundle/config v1, библиотечный `Library.plist`, `config.plist` последним при создании, правила `open`/`flock`, запусковые проверки и границы durability. Приложение и CLI читают/записывают конфигурацию и индекс; VMHost использует Swift `BundleLock`. Это факты реализации, но не доказательство всех нормативных гарантий.
- Устранены устаревшие вопросы: S9-06 закрыта 2026-11-18 только для узкого сброса содержимого образа; ISSUE-055 и namespace durability остаются открыты. `START`/`STOP`/`SHUTDOWN` для непустого `disks` остаются `unsupported_durability` по CONTROL_PROTOCOL_V2. CLI читает/пишет общий индекс; дубликаты identity остаются отдельными строками по bookmark в порядке массива, без автоматического merge/delete. Коды ошибок определены CONTROL_PROTOCOL_V2, пользовательские тексты относятся к S11-09.
- **Открытые follow-up проверки:** конкурентное read-modify-write двух писателей `Library.plist`; проверка фактического `config.plist` last и temp/rename; no-follow/`dir_fd` для VMHost (S11-04/S11-07), app (S11-06) и CLI (S11-13); nonregular/FIFO lock без зависания; сохранение остальных runtime-ограничений.
- **Не подтверждено:** TCC для `~/Documents/Open Desktop/` и bookmark после перезапуска; `SCM_RIGHTS` и доступ внешних образов; external-image-writer; namespace durability/power-loss, non-APFS/network filesystem; temp-file/rename, FIFO, симлинк, path replacement и конкурентные writer race сценарии. Нет заявления о работающей VM с гостем или о закрытии этих проверок.
- **Проверки этого среза:** `git diff --check` чист; локальные Markdown targets/anchors проверены; `python3 tools/check_layout.py` — `Layout OK`. CPU/runtime тесты не запускались.

### S11-03. Нормативный control protocol v2: жизненный цикл VM

**Текущий статус (2026-11-27):** спецификация v2 принята после независимого архитектурного ревью. Приёмка относится только к нормативному контракту и не принимает S11-04, не закрывает G1–G3 или runtime gates. Изменения не меняют кадры или байты wire format.

- Согласованы handshake и lock refusal (`ERROR` вместо `READY` после корректного `HELLO`, exit 3); структурная ошибка/неверная версия закрывает соединение без ответа, exit 4. `ACK` только `ok` или nonterminal `in_progress`; все terminal refusals идут через `ERROR`, закрытый кодовый диапазон — 1–26. `STOP` из `stopped` даёт `ACK ok` без `STATE_CHANGED`.
- Request ID строго последовательные без пропусков; кольцо последних 64 завершённых запросов и replay semantics; один non-`QUERY` запрос in-flight, `QUERY` может идти параллельно; повтор in-flight — nonterminal `in_progress`. Operation ID есть только в `START`/`STOP`/`SHUTDOWN`; ненулевой ID отвергается `unsupported_durability` при отсутствии durable operation record. PAUSE/RESUME reason sets соответствуют `ControlV2Reason`.
- `SHUTDOWN` после узкого закрытия S9-06 применяет порядок operation ID → state → disk gate → agent, как в текущем `Lifecycle.shutdown`; в `paused`/`stopped` возвращается `invalid_state`, даже при непустом `disks`, а в `running` диск даёт `unsupported_durability`. Отказ/timeout возвращает состояние в `running`. Каналы control и frame transport независимы; fd 5 согласован с FRAME_TRANSPORT_V1 §2.3.
- **Открытые runtime-границы:** TCC/bookmark; `SCM_RIGHTS` на macOS и доступ внешних writer FDs; backpressure/тайминги; межканальный порядок; `drop_file` cleanup; guest/agent integration и связанные ISSUE. В текущем ControlClientV2 нет response/HELLO deadline; см. §13.15. Эти ограничения остаются открытыми после ограниченной приёмки S11-04 и не закрывают G1–G3.
- **Проверки документации:** `git diff --check`, локальные Markdown targets/anchors и `python3 tools/check_layout.py` пройдены; CPU/runtime tests не запускались. Независимое архитектурное review этой редакции пройдено 2026-11-27.

### S11-04. Lifecycle v2 в VMHost на test-only профилях без гостя

**Исторический снимок (2026-11-06):** реализовано в рабочем дереве, ревью пройдено (Opus: два прохода, замечания исправлены), **не принято** (архитектурного принятия нет).

- Файлы: `apps/vmhost/Sources/Lifecycle.swift` (машина состояний по CONTROL_PROTOCOL_V2 §7.2), `apps/vmhost/Sources/ControlV2Host.swift` (цикл poll, приём `SCM_RIGHTS`, очередь вывода 131 072 байта с backpressure, `STATS`, раннер display-сессии), `apps/vmhost/Sources/BundleLock.swift` (lock по VM_BUNDLE §2.1), `apps/vmhost/Sources/VMHostMain.swift` (режим `--control-v2`; v0, v1 и `--display-smoke` не менялись), `apps/macos/Sources/Shared/ControlV2.swift` (кодек в `ODShared`), тесты `apps/vmhost/Tests/LifecycleTests.swift` (10) и `apps/macos/Tests/ControlV2Tests.swift` (11), smoke `tests/system/vmhost_control_v2_lifecycle_smoke.py`. В `tests/cpu/stage3_harness.py` добавлены четыре новых файла в списки сборки VMHost.
- Реализовано: `HELLO/READY`; `CONFIGURE` с проверкой полей; `START`/`PAUSE`/`RESUME`/`STOP`/`QUERY`/`STATS`; `ATTACH_RESOURCE` (один дескриптор через `SCM_RIGHTS`, закрытие лишних, хранение по роли без использования); кольцо request ID на 64; `unsupported_durability` для непустого `disks` и ненулевого operation ID; `unsupported` для сетевых, аудио, буфера обмена, `boot_media`, `shared_folders`.
- Не реализовано (по плану и спецификации): `PREPARE_DISK` (`unsupported` до S11-08), `SET_CLIPBOARD` (до S11-24), `PROGRESS`, `logs/vmhost.log` с ротацией, использование дескрипторов `ATTACH_RESOURCE`. Признак работы на профилях 1 и 4 без гостя — счётчик опросов в `STATS`; он растёт в `running` и замирает в `paused`.
- План синхронизирован 2026-11-27 с CONTROL_PROTOCOL_V2: disk gate / `SHUTDOWN` order; фатальный busy `ERROR` вместо `READY` (status 3); invalid version EOF/status 4; `STOP` from stopped without `STATE_CHANGED`; PAUSE/RESUME reasons. Это согласование документов не является архитектурной приёмкой S11-04.
- Пробелы спецификации, найденные при реализации: EOF до `HELLO` при неудачном lock — в реализации статус 4 по аналогии с мусором до HELLO (§4 п. 2 это не называет явно); EOF до `HELLO` при взятом lock — статус 0. Толкование «в полёте»: терминальный ответ считается поставленным, когда попал в очередь вывода; поэтому `operation_in_progress` и `in_progress` не отправляются. Записано в `apps/vmhost/README.md`.
- Проверки: `cd apps && swift build` и `swift build -c release` — exit 0; `swift test` — 36 тестов, 0 падений; `python3 tests/system/vmhost_control_v2_lifecycle_smoke.py` — exit 0, `ok` (5 запусков подряд в ходе работы, все exit 0; подпись не нужна); `python3 tools/check_layout.py` — ошибок по задаче нет; `grep` на пробелы в конце строк пуст.
- Не проверено: backpressure очереди вывода и таймаут дренирования 5000 мс живым прогоном; SIGTERM; `lock_changed` (гонка) и `io_error` по lock; `--input-fd` в v2-smoke не прогоняется (только в `--display-smoke`); порядок `running` на fd 3 относительно `ANNOUNCE` на fd 5 (§13 п. 11 спецификации); утечка лишних дескрипторов проверена косвенно (smoke «два дескриптора → статус 4» и код).

**Текущий статус и повторная проверка (2026-11-27):** S11-04 принята после независимого code/spec review. Приёмка ограничена test-only lifecycle process slice без гостя и не охватывает TCC/bookmark, реальное поведение `SCM_RIGHTS` между процессами на поддерживаемых системах, backpressure/тайминги, межканальный порядок, очистку `drop_file`, гостевую интеграцию, SIGTERM, ручные UI-сценарии или performance gates.

- `cargo build -p od-host --offline` — exit 0 (одно предупреждение `dead_code` в `od-machine/src/page_walk.rs`).
- Из `apps/`: `swift build --cache-path "$PWD/.build/swiftpm-cache" --disable-dependency-cache --manifest-cache local --disable-sandbox` с `SWIFTPM_MODULECACHE_OVERRIDE="$PWD/.build/clang-module-cache"` — exit 0.
- `swift test --filter ControlV2XCTests` — 11 тестов, 0 failures; `swift test --filter LifecycleXCTests` — 17 тестов, 0 failures (с теми же локальными cache flags).
- Evidence mapping: smoke `scenario_lock` checks HELLO/READY and lock refusal (`ERROR`/fatal/status 3); `scenario_fatal_protocol_errors` checks wrong-version EOF/status 4, invalid frames and descriptor-kind violations; `scenario_lifecycle` checks CONFIGURE, transitions, request replay/conflict, operation IDs, ACK/ERROR fields and frame order; `scenario_disk_and_unsupported` checks disk gate and STOP from stopped; `scenario_request_ids` checks stale/conflicting IDs; `scenario_attach` checks passed descriptors. XCTest `LifecycleXCTests.testHandshakeAndLockFailureInsteadOfReady`, `.testStartPauseResumeStopOrderOfFramesAndStates`, `.testStopOfStoppedMachineHasNoStateChanged`, `.testRequestIDsReplayConflictStaleAndSkip`, `.testMachineWithDiskAndUnsupportedDevices`, `.testRefusalsDoNotChangeTheState` (all reserved kinds 40–43 return `unsupported`), and `.testShutdownGoesInFlightAndDoneStopsTheMachine` (in-flight `ACK in_progress` and `QUERY`) cover model semantics. `ControlV2XCTests.testResponsesRoundTripAndErrorDetail` and `.testParseChecksLengthAndAckCode` cover ACK/ERROR codec framing; process smokes parse actual frames.
- С явным debug binary `apps/.build/debug/od-vmhost`: `python3 tests/system/vmhost_control_v2_lifecycle_smoke.py` — 5/5 последовательных прогонов прошли; `python3 tests/system/display_transport_smoke.py` и `python3 tests/system/input_channel_smoke.py` — оба прошли. Последний проверяет input channel в `--display-smoke`, он не добавляет проверку `--input-fd` в v2 lifecycle process.
- Первый запуск lifecycle smoke внутри workspace sandbox завершился `shm_open errno 1`; повторные проверки выполнялись вне sandbox, поскольку smoke создаёт test-only display shared memory. Это ограничение запуска, не результат smoke.

**Startup FD validation hardening (2026-11-29):** `ControlV2Options.parse` now read-only validates all present `--socket-fd`, `--display-fd`, and `--input-fd` endpoints as open connected `AF_UNIX` `SOCK_STREAM` sockets before `ControlV2Host.run` or any endpoint `fcntl`/`setsockopt` mutation. This follows the control-v2 local socketpair contract and the frame/input transport socketpair contracts; no wire bytes or v0/v1 paths change. XCTest covers regular file, pipe, datagram, closed FD, unconnected Unix stream, and connected IPv4 stream for every role, verifies `F_GETFL`/`F_GETFD` unchanged for open invalid endpoints, and positively parses all three valid connected socketpairs plus the separate agent-inject stream check. The lifecycle system smoke covers status 2 and no control frames for invalid role/type combinations and performs ODIT HELLO/ACCEPT on `--input-fd` in the control-v2 process; existing lifecycle scenarios preserve control HELLO/READY, START and frame transport paths. With the local SwiftPM cache flags below, `swift build` — exit 0 and `swift test --filter ControlV2ConnectionFailureXCTests` — 10 tests, 0 failures. `python3 tests/system/vmhost_control_v2_lifecycle_smoke.py apps/.build/debug/od-vmhost`, `python3 tests/system/display_transport_smoke.py apps/.build/debug/od-vmhost`, and `python3 tests/system/input_channel_smoke.py apps/.build/debug/od-vmhost` — all exit 0 (system smokes ran outside the workspace sandbox because test-only shared memory requires `shm_open`). Loopback TCP fixture creation needed the authorized local Swift test run because sandbox `bind` returned `EPERM`; the first sandbox lifecycle attempt also failed at `shm_open errno 1`. `python3 -m py_compile tests/system/vmhost_control_v2_lifecycle_smoke.py` and `git diff --check` pass.

```sh
cd apps
SWIFTPM_MODULECACHE_OVERRIDE="$PWD/.build/clang-module-cache" swift build --cache-path "$PWD/.build/swiftpm-cache" --disable-dependency-cache --manifest-cache local --disable-sandbox
SWIFTPM_MODULECACHE_OVERRIDE="$PWD/.build/clang-module-cache" swift test --filter ControlV2ConnectionFailureXCTests --cache-path "$PWD/.build/swiftpm-cache" --disable-dependency-cache --manifest-cache local --disable-sandbox
```

This is a startup validation hardening follow-up, not expanded S11-04 acceptance; broader runtime limits listed above remain open.

### S11-05a. Swift Package: цели, перевод тестов, паритет бинарников

**Текущий статус (2026-11-27):** S11-05a принята после независимого ревью. Приёмка ограничена SwiftPM package/build/test boundary и release smoke parity; S11-05b, функциональная приёмка CLI, S11-04 и runtime gates остаются открытыми. `cargo build -p od-host --offline`, release-вариант и `swift build` debug/release прошли; `swift test` debug/release завершились exit 0. По уникальным именам кейсов в каждом XCTest логе: 439 passed, один skipped, 0 failures; пропуск — `LinuxDirectXCTests.testTheRealRunnerRefusesAForeignKernelAndVMHostReportsItsCode`, так как `target/debug/od-runner` не был собран. С явными release binary paths прошли `display_viewer_dump_smoke.py`, `display_transport_smoke.py`, `input_channel_smoke.py` и `vmhost_control_v1_same_code_smoke.py`. Package manifest не имеет внешних зависимостей; единственный target с линковкой `libod_host.a` — `od-vmhost`. Граф также регистрирует `OpenDesktop` и `odctl`; это сведения о target registration, не приёмка функциональности/упаковки приложения или CLI.

Для воспроизведения debug/release SwiftPM build и test использовались из `apps/` локальный `SWIFTPM_MODULECACHE_OVERRIDE="$PWD/.build/clang-module-cache"`, `--cache-path "$PWD/.build/swiftpm-cache"`, `--disable-dependency-cache`, `--manifest-cache local`, `--disable-sandbox`; для XCTest и release build потребовался запуск вне workspace sandbox, поскольку sandbox отказывал `shm_open`, проверке свободного места и `dsymutil`. Логи/exit sidecars в текущем ignored worktree: `apps/.build/s11-05a-debug-test-elevated.log` / `.exit` (0), `apps/.build/s11-05a-release-build.log` / `.exit` (0), `apps/.build/s11-05a-release-test.log` / `.exit` (0). Debug Swift build и четыре smoke outputs не сохранялись в файлы; команды smoke с явными release paths приведены в [`apps/macos/README.md`](../../apps/macos/README.md#swift-package-s11-05a). Эти локальные `.build` логи не являются tracked evidence.

```sh
# From repository root:
cargo build -p od-host --offline
cargo build --release -p od-host --offline
cd apps
mkdir -p .build/clang-module-cache .build/swiftpm-cache
export SWIFTPM_MODULECACHE_OVERRIDE="$PWD/.build/clang-module-cache"
swift build --cache-path "$PWD/.build/swiftpm-cache" --disable-dependency-cache --manifest-cache local --disable-sandbox
swift test --cache-path "$PWD/.build/swiftpm-cache" --disable-dependency-cache --manifest-cache local --disable-sandbox
swift build -c release --cache-path "$PWD/.build/swiftpm-cache" --disable-dependency-cache --manifest-cache local --disable-sandbox
swift test -c release --cache-path "$PWD/.build/swiftpm-cache" --disable-dependency-cache --manifest-cache local --disable-sandbox
```

**Исторический снимок (2026-11-06):** реализован в рабочем дереве, прежнее ревью пройдено, **не принят** (архитектурного принятия нет).

- Файлы: `apps/Package.swift` (новый, без внешних зависимостей); C-цели `ODAtomics` (`apps/macos/Sources/ODAtomics/`), `ODHostABI` (`apps/vmhost/Sources/ODHostABI/`), `ODHostConstants` (`apps/macos/Sources/ODHostConstants/`, отступление от плана — см. ниже); `ODShared` (`apps/macos/Sources/Shared/`, переносы через `git mv`, публичный API помечен `public`); `od-vmhost` (единственная цель, линкующая `libod_host.a`); `open-desktop-display-viewer`; `open-desktop-launcher-smoke`; тесты `OpenDesktopMacTests` и `OpenDesktopVMHostTests` на XCTest. `main.swift` переименован в `VMHostMain.swift`.
- Не объявлены: `OpenDesktop` и `odctl` (исходников нет; пустые цели запрещены).
- Тесты: `@main`-исполняемые файлы переведены в XCTest, проверки сохранены, 33 теста (25 Mac + 8 VMHost). Выбор XCTest: toolchain Swift 6.4 с XCTest.
- Отступления от плана (с причиной): (1) старые команды `xcrun swiftc` для трёх тестовых файлов заменены на `swift test --filter …` — файлы теперь `import XCTest` и через `swiftc` не собираются; (2) launcher-smoke зависит от отдельной C-цели `ODHostConstants` (только `host_abi.h`), а не от `ODHostABI`, чтобы не тянуть объявления движка; `libod_host.a` по-прежнему линкует только `od-vmhost`.
- Проверки (выполнены при закрытии ревью): `swift build` и `swift build -c release` — exit 0; `swift test` — exit 0, 33 теста без падений, `InputXCTests` печатает 2925454 проверок (как прежний бинарник); `swift test -c release` — exit 0; `tests/system/display_viewer_dump_smoke.py` — ok; в ходе работы исполнителя дополнительно зелёные: `display_viewer_scaled`, `display_transport`, `input_channel`, `cursor_overlay`, `vmhost_control_v1_same_code` (с бинарниками SwiftPM); `python3 tools/check_layout.py` — 45 ошибок (как до задачи, все про ссылки на `work/`).
- Известные падения, не связанные с пакетом: `vmhost_control_race_smoke.py` падает одинаково на старой и новой сборке (замер исполнителя; причина не исследована, в `KNOWN_ISSUES.md` не записано). `tests/cpu/test_stage3_harness.py` — 7 падений (`152 != 151` и подобные на `SELF_TEST_NAMES`); по проверке ревьюера они существовали до S11-05a (правки в `tests/cpu` затрагивают только пути). Записать в `KNOWN_ISSUES.md` отдельно — следующая задача.
- Не проверено: окна глазами; deployment target (SwiftPM берёт 12.0, прежние сборки шли с 26.0 — решение в S11-05b); подпись `od-vmhost` вручную (`codesign`/entitlements — S11-05b); другие машины.
- Затронутые файлы вне пакета: пути в `tests/cpu/*.py` и `protocols/control/INPUT_TRANSPORT_V1.md` (только пути), ссылки на `main.swift` в `docs/plans/STAGE_10.md`, `docs/plans/STAGE_11.md`, `docs/specs/VM_STATE.md`, `docs/KNOWN_ISSUES.md`; `docs/PROJECT_LAYOUT.md`, `docs/policies/DEPENDENCIES.md`, `apps/AGENTS.md`, `docs/decisions/ADR-0006-desktop-app-shell.md` (синхронизация с пакетом).

### S11-05b. Сборка `OpenDesktop.app`, entitlements и `Info.plist`

**Текущий статус (2026-11-06):** реализован в рабочем дереве, ревью пройдено (Opus, замечания исправлены), **не принят** (архитектурного принятия нет).

- Файлы: `tools/build/build_app_bundle.py` (сборка `OpenDesktop` и `od-vmhost`, раскладка bundle, `plutil -lint`, ad-hoc подпись с `--options runtime`: сначала helper, затем приложение; проверка `codesign --verify --strict`); `apps/macos/Resources/Info.plist`; `apps/macos/Configuration/OpenDesktop.entitlements` (пустой: без sandbox и без JIT); `apps/vmhost/Configuration/vmhost.entitlements` (только `allow-jit`); `apps/macos/Sources/App/OpenDesktopApp.swift` и `AppOptions.swift` (окно с промежуточным текстом «Библиотека машин — S11-06», разбор `--vmhost`); `apps/macos/Tests/AppOptionsTests.swift` (6 тестов); цель `OpenDesktop` в `apps/Package.swift`.
- Путь helper `Contents/Helpers/od-vmhost` — соглашение; источник по структуре bundle не найден через Context7 (возможная ссылка — Apple TN2206, по памяти, не проверено).
- Решение, требующее подтверждения владельца: `platforms: [.macOS(.v14)]` и `LSMinimumSystemVersion` 14.0. Прежний минимум SwiftPM — 12.0 (проверено `vtool` на пустом пакете) — поднят для всей оболочки SwiftPM (viewer, launcher, VMHost). Прежние команды `swiftc` (под 26.0) совместимость не сужают.
- Расхождения с планом: `platforms` и unit-тесты добавлены сверх плана; `CFBundleIdentifier` `dev.opendesk.OpenDesktop` — рабочее значение до этапа 12; приложение находит helper через `Bundle.main.bundleURL`, а не `url(forAuxiliaryExecutable:)`.
- Проверки: `python3 tools/build/build_app_bundle.py` — exit 0 (`target/app-bundle/OpenDesktop.app`); `codesign --verify --strict --verbose=2` для приложения (`--deep`) и helper — exit 0 (ad-hoc, `adhoc,runtime`); у приложения пустые entitlements, у helper `allow-jit`; `swift build` — exit 0; `swift test` — 42 теста, 0 падений; launcher-smoke с helper из bundle — exit 0; приложение из bundle живёт ≥ 3 с, окно присутствует в `CGWindowList`; `python3 -m py_compile tools/build/build_app_bundle.py` — ok.
- Не проверено: окно глазами; запуск через Finder и `open`; macOS 14 (собирали и запускали на 26.7); Developer ID и нотарификация — этап 12; доступ к пользовательским файлам без sandbox (ADR-0006 (б), включая TCC).
- Пустое окно — промежуточный факт, не результат.

### S11-05c. Перевод smoke и README на новую сборку

**Текущий статус (2026-11-06):** реализован в рабочем дереве, **не принят**. Ревью подпрограммой не выполнено: запуск ревьюера был заблокирован ограничением среды; проверка сделана вручную (diff и запуск smoke).

- Smoke `tests/system/*.py` (17 файлов) используют бинарники SwiftPM по умолчанию (`apps/.build/debug/`); в diff меняются только пути, интерфейс (`nargs="?"`) и docstring. `vmhost_result_state_smoke.py`: `--diagnostics-dir` стал необязательным (временный каталог). `vmhost_app_bundle_smoke.sh` без аргументов собирает `build_app_bundle.py` и проверяет helper `Contents/Helpers/od-vmhost`; старый режим `LAUNCHER VMHOST ENTITLEMENTS [...]` сохранён для `tests/cpu/stage3_harness.py` (помечен «legacy»).
- README `apps/macos` и `apps/vmhost`, `docs/testing/DISPLAY.md`, `docs/testing/DESKTOP_APP.md` переведены на `swift build`/`swift test` и `build_app_bundle.py`; устаревшие пометки «появится в S11-04/S11-05a/S11-05b» обновлены. `vmhost_control_race_smoke.py` описан как падающий (ISSUE-058).
- Расхождения: (а) остался один блок `xcrun swiftc` для `tests/system/vmhost_generated_fault_helper.swift` — не цель SwiftPM, помечен «не нормативно»; убрать можно только добавлением цели в `apps/Package.swift`; (б) подписанный bundle проверяет только `vmhost_app_bundle_smoke.sh`, остальные smoke идут на неподписанном debug `od-vmhost` (JIT работает без hardened runtime); (в) `tests/cpu/stage3_harness.py` всё ещё вызывает `xcrun swiftc` (вне объёма).
- Проверки: `vmhost_app_bundle_smoke.sh` и 17 python-smoke с путями по умолчанию — exit 0 (по отчёту исполнителя); вручную повторно: `display_transport_smoke.py`, `vmhost_control_v1_same_code_smoke.py`, `vmhost_control_v2_lifecycle_smoke.py`, `vmhost_result_state_smoke.py` — exit 0; `swift build`/`swift test` — 42 теста; `python3 tools/check_layout.py` — 45 ошибок (как до задачи).
- Не запускались: `vmhost_control_race_smoke.py` (ISSUE-058), `tests/cpu/*` (ISSUE-060, ISSUE-061), smoke с окном и release-бинарники; macOS 14 не проверялась.

### S11-06. Библиотека машин: список, запуск, пауза, остановка, удаление, события

**Текущий статус (2026-11-06):** S11-06 реализован в рабочем дереве по частям: S11-06a (модель и клиент, пункты 1–3) закоммичен (`4789d7f`); S11-06b (библиотека и контроллер, пункты 4–6) реализован и ревьюирован, закоммичен (`fa0ec52`), **не принят**. Ручной чеклист не выполнен (нет прав на запись экрана и assistive access).

**Статус зависимости (2026-11-27):** S11-02, S11-04 и S11-05a приняты; S11-06 разблокирована для продолжения, но сама задача не принята. Ручной чеклист остаётся невыполненным.

- S11-06a: `BundleConfig.swift`, `Catalog.swift`, `ControlClientV2.swift` (ODShared), `VMHostLaunch.swift` (`display:`, `closeOtherDescriptors:`), тесты `BundleConfigTests`, `CatalogTests`, `ControlClientV2Tests`. Допущение: в `Library.plist` хранится путь `path` вместо bookmark (решение (б) ADR-0006 на дату фиксации S11-06a ещё не было подтверждено).
- S11-06b: `apps/macos/Sources/App/MachineController.swift` (состояние только по событиям клиента и exit status; кнопки по таблице §7.2; «Прервать запуск» в `starting`), `LibraryModel.swift` (каталог, открытые в этом запуске, удаление файлов с проверкой `.odvm` и регулярного `config.plist`), `LibraryView.swift`, `MachineRowView.swift`, `OpenDesktopApp.swift` (`--open <bundle>`, `--open=PATH`), `AppOptions.swift`; тесты `MachineControllerTests`, `AppOptionsTests`, включая реальный `od-vmhost` (запуск, пауза, продолжение, остановка, `busy`).
- Расхождения с планом (записать при архитектурном ревью): (а) кнопка «Создать машину…» в пустой библиотеке неактивна — создание bundle по умолчанию относится к S11-08; (б) при неожиданном выходе причина выхода главным текстом, но если прежнее уведомление само является причиной (failed, нарушение протокола, неудачный запуск), оно остаётся главным; (в) `LibraryModel.swift` — файл сверх плана; (г) тексты ошибок минимальные, полный каталог — S11-09.
- Находка: `HOME` не меняет `Catalog.standard()`; для изолированных запусков нужен `CFFIXED_USER_HOME`. Первый ручной запуск одного агента записал индекс в реальный `~/Library/Application Support/OpenDesktop` и был откатан; для smoke S11-14 нужна изоляция. Без индекса первый запуск сканирует `~/Documents/Open Desktop` и может вызвать запрос TCC. Вынести решение владельцу или в KNOWN_ISSUES.
- Проверки: `swift build` — exit 0; `swift test` — 165 тестов, 0 падений; `python3 tools/build/build_app_bundle.py` — exit 0, `codesign --verify --strict` — ok; `python3 tools/check_layout.py` — 45 ошибок (без изменений); реальные каталоги пользователя не созданы тестами.
- **Исторический статус на 2026-11-06:** окно глазами и ручной чеклист `DESKTOP_APP.md` пункты 1–8 не проверялись; UI запуск test-only машины и выход из приложения с запущенными машинами (S11-11) не проверялись; macOS 14 не проверена. Более поздние ограниченные UI-наблюдения приведены ниже.

**Историческая проверка Catalog (2026-11-27; на ту дату code review ожидалось).** Реализован bookmark-контракт `VM_BUNDLE.md` §8. Новые записи создаются и сериализуются как `machines[].bookmark` без path; path-only entries старого индекса мигрируются, если удаётся создать bookmark; элемент с существующим невалидным или неразрешимым bookmark не обходит его через path, пропускается в списке и сохраняется как opaque. Неизвестные ключи, порядок массива и атомарная замена индекса сохранены. `Catalog.standard()` не вызывался: тесты используют инъецированные временные index/default directories, а процессу задан `CFFIXED_USER_HOME=apps/.build/s11-06a-home`.

- Проверки: `cargo build -p od-host --offline` — exit 0 (одно ранее существовавшее предупреждение dead code); `swift build` — exit 0; `CatalogXCTests` — 17/17; `BundleConfigXCTests|CatalogXCTests|ControlClientV2XCTests|MachineControllerXCTests|AppOptionsXCTests` — 121/121, 0 failures. XCTest запускался вне workspace sandbox с локальными SwiftPM cache paths, потому что sandbox блокировал системные file/bookmark/process операции. Bookmark create→persist→resolve, legacy path migration, malformed bookmark preservation, unknown entry/order и limits проверены.
- На 2026-11-27 это покрывало только кодовый Catalog-подсрез; review и UI gates на тот момент оставались открытыми. Последующее review и ограниченные UI-наблюдения описаны ниже. Security-scoped access, TCC и bookmark access после перезапуска всё ещё не проверялись и не обещаются; выход из приложения/повторное открытие (S11-11) и overlap S11-08/S11-10/S11-11 остаются вне проверенного UI-среза.

**Исправление удаления с файлами (2026-11-28; code review PASS).** Пользователь сообщил, что удаление оставляло строку машины в библиотеке со статусом «Каталог машины не найден»; предоставленный screenshot показывал строку после удаления. Причина: удаление bundle предшествовало `Catalog.remove`; после удаления свежий bookmark становился неразрешимым и читался как opaque слот, `notFound` ошибочно трактовался как удалённая запись, а старый in-memory entry оставался в `LibraryModel`. `Catalog.remove` теперь выполняет ограниченный `beforePersist` callback после удаления записи из candidate slots, но до изменения in-memory index/write. `LibraryModel.delete` удаляет bundle внутри этого callback: ошибка файловой операции не меняет Catalog, а успешное удаление позволяет записать пустой/обновлённый index, пока bookmark ещё разрешим. Любая ошибка до подтверждённого удаления bundle теперь возвращается вызывающему коду, даже когда UI-строка удерживается `openedThisRun` и текущая память Catalog не содержит её; ошибка записи индекса после успешного удаления даёт явное предупреждение, не откатывая уже сделанное файловое действие. Независимый review удаления/bookmark preservation/failure classification — PASS; блокирующих замечаний нет.

- Добавлены regressions для persisted bookmark deletion, отказа удаления bundle без `config.plist` и открытой в текущем запуске строки при изменившемся индексе. `SWIFTPM_MODULECACHE_OVERRIDE=/private/tmp/od-s11-06-spm-cache CLANG_MODULE_CACHE_PATH=/private/tmp/od-s11-06-clang-cache swift test --package-path apps --filter 'LibraryModelXCTests|CatalogXCTests'` — 60 tests, 0 failures; запуск потребовал non-sandbox SwiftPM, так как sandbox завершился `sandbox_apply: Operation not permitted`. Независимый reviewer также повторил race regression: 1/1 прошёл. Более поздняя ручная проверка и остающиеся критерии описаны ниже; S11-06 пока остаётся `in_progress`.

**Уточнение переданных пользователем скриншотов.** Локальные копии восьми исходных PNG сохранены в ignored `work/stage11/s11-06-evidence/`: сводка создания показывает тестовую машину с диском RAW 1 GB, а не конфигурацию без диска; снимок после удаления показывает оставшуюся строку «Каталог машины не найден» и фиксирует наблюдавшийся отказ. Другие снимки показывают запуск отдельной тестовой машины, паузу, продолжение и остановку. Пользователь сообщил, что остальные пункты списка работали штатно; сами снимки не содержат raw событий VMHost, process-exit или проверок файловой системы. Fingerprint сборки этого пользовательского прогона не установлен; последующий прогон `da5c382` описан отдельно ниже.

**Смежный случай внешнего удаления (2026-11-29).** Если bundle исчез извне после загрузки списка, но до действия удаления, свежий индекс мог содержать неразрешимый bookmark как opaque: `Catalog.remove` возвращал `notFound`, UI-строка оставалась, индекс не менялся. Первоначальная regression проверяла это поведение (1/1 passed); это другая последовательность, чем исправленный выше исходный сценарий. Первоначально открытое ограничение — [ISSUE-723](../KNOWN_ISSUES.md#issue-723-s11-06-missing-bundle-delete). После исправления явное list-only удаление работает при единственном точном совпадении сохранённого bookmark; delete-with-files отклоняется, неоднозначные и изменённые записи сохраняются. Независимое ревью Sol/high пройдено 2026-11-29 после исправления связи выбранной строки с bookmark при повторной загрузке. Профильный запуск `swift test --package-path apps --disable-sandbox --filter 'CatalogXCTests|LibraryModelXCTests/testDeleteAfterBundleDisappearsRequiresListOnly|LibraryModelXCTests/testRefreshKeepsDisplayedOriginConnectedAcrossBookmarkRenewal|ErrorCatalogXCTests'` с `SWIFTPM_MODULECACHE_OVERRIDE=/private/tmp/od-s11-06-spm-cache` и `CLANG_MODULE_CACHE_PATH=/private/tmp/od-s11-06-clang-cache` прошёл 44/44. Проверка обновления использует моделируемую замену bookmark на другие действительные байты; реальное stale-состояние macOS и ручной UI-прогон остаются непроверенными. Расширенный sandbox run завершился ошибкой теста запуска VMHost (три assertion failures в одном тесте); повтор вне sandbox был остановлен после зависания на вычислении зависимостей, поэтому расширенный прогон остаётся неподтверждённым.

**Ручная проверка текущего билда (2026-11-28; частичный checklist).** Проверялся debug bundle, собранный из committed HEAD `da5c382`: `/private/tmp/od-s11-ui/OpenDesktop.app`, executable SHA-256 `9f15edac670b4ae003f8c4b463d8f46a7008befd5ad0fc9a51257802e0a0fbf1`; машина `Mac15,11`, macOS build `25G241`. Создан test-only one-screen bundle `S11-06-delete-check`: без гостя и дисков, память 4096 MiB. В меню наблюдались running с цветными test-pattern bars, paused, resume/running и stopped. После остановки проверка `ps` показала приложение OpenDesktop PID 44551 и отсутствие `od-vmhost`.

Проверены оба подслучая пункта 7: удаление только из библиотеки убрало строку; Finder open panel показывал, что `.odvm` bundle и его `config.plist`, `lock`, `snapshots/`, `tpm/`, `firmware/`, `logs/`, `disks/` оставались на месте; затем bundle открылся снова. Удаление с файлами убрало строку; финальный экран библиотеки показывал только ранее существовавшую машину `ыу`, а `ls -ld '/Users/senya/Documents/Open Desktop/S11-06-delete-check.odvm'` сообщил `No such file or directory`. UI показывал observed lifecycle states; raw VMHost/control event text, код выхода VMHost и lock release отдельно не зафиксированы, поэтому не приписываем их этому evidence. Running-pattern и final-library screenshots были захвачены inline в CUA, но не сохранены по файловому пути и не вложены как артефакты в отчёт.

Эти наблюдения подтверждают пользовательский сценарий, но не завершают его долговечное evidence: running-pattern/final-library screenshots отсутствуют как сохраняемые файлы в отчёте, а требуемые для lifecycle шагов raw VMHost/control event text не сохранены. Поэтому S11-06 остаётся `in_progress` и checkbox плана не отмечается. Выход/повторный запуск приложения — отдельная задача S11-11 и не используется как blocker для S11-06. TCC/bookmark access после перезапуска приложения остаются непроверенными. [DESKTOP_APP testing guide](../testing/DESKTOP_APP.md) содержит актуальную границу доказательств.

### S11-07. C ABI создания и проверки RAW-образа

**Исторический статус (2026-11-06):** реализован в рабочем дереве, ревью пройдено, **не принят** (архитектурного принятия нет).

**Текущий статус (2026-11-27): принято после независимого code/spec review.** Scope — RAW create/inspect C ABI и перечисленные проверки; это не принимает S11-08 или Stage 11 целиком.

**Проверка (2026-11-27; реализация без изменений).** Header/Rust ABI ownership, input/output struct bounds, UTF-8 name bounds, directory-relative `openat`, `O_EXCL|O_NOFOLLOW`, identity-checked rollback, injected free-space probe и inspect отказ malformed/non-regular entries подтверждены чтением реализации и 18 focused tests (`cargo test -p od-host --offline storage_abi_v1::tests` — 18 passed). `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline`, `cargo build -p od-host --offline` and `python3 tools/check_layout.py` passed; layout reported OK. C smoke compile/run passed with `-framework AudioToolbox` (full staticlib also contains `audio_output` symbols); без этого framework компоновщик сообщал undefined `_AudioComponentInstanceDispose`, `_AudioOutputUnitStop`, `_AudioUnitUninitialize`, `_ExtAudioFileDispose`. `git diff --check` and changed-document links passed.

- **Полный `od-host` test gate:** в sandbox запуск `cargo test -p od-host --offline` дал 743 passed, 18 failed, 5 ignored; все failed test names были из `nat::*`/loopback. Representative ICMP test получил `EPERM` внутри sandbox и прошёл тот же test вне sandbox; отдельный TCP loopback test тоже прошёл вне sandbox — результат согласуется с ограничением socket access в sandbox, причины всех 18 падений по отдельности не заявляются. Полный elevated run сначала завершился на `tests/system/stage9_storage_kill.rs::killing_the_writer_process_at_every_mutating_call_leaves_old_or_new`: compact step 17 saw signal 6 вместо ожидаемого SIGKILL 9. Один targeted elevated rerun прошёл с обеими исходами старое/новое во всех мутационных точках; следующий полный elevated `cargo test -p od-host --offline` прошёл (включая `stage9_storage_kill`, 2 passed/1 ignored). Этот уже описанный full-load flake записан как [ISSUE-720](../KNOWN_ISSUES.md#issue-720), без утверждения о дефекте данных или ABI.
- **C smoke command:** `clang -std=c11 -Wall -Wextra -Werror -Iinclude tests/system/storage_abi_smoke.c target/debug/libod_host.a -ldl -lpthread -lm -framework Security -framework SystemConfiguration -framework CoreFoundation -framework CoreServices -framework Foundation -framework AudioToolbox -o /private/tmp/od-storage-abi-smoke`; `/private/tmp/od-storage-abi-smoke` — exit 0.
- Не проверено: file-data flush/directory-entry durability для этого create/publication path и power-loss (ISSUE-055; S9-06 закрыта узко для file-data flush на writer route), реальные network/non-APFS тома, `fstatvfs` на объёмах выше saturation bound, cross-compilation вне macOS и полный guest/runtime lifecycle acceptance. VMHost вызывает ABI в `PREPARE_DISK`, но S11-08 integration acceptance remains open. S11-07 accepted scope не снимает эти ограничения.

- Файлы: `crates/od-host/src/storage_abi_v1.rs` (новый, C ABI и 18 тестов), `crates/od-host/src/lib.rs` (модуль только под macOS), `crates/od-host/src/storage_io.rs` (директорно-относительная форма создания `create_new_exclusive_at`; общая часть блокировки и размера вынесена в `lock_and_size`; поведение пути `Anchor::Path` не менялось), `include/open_desktop/storage_abi_v1.h`, `docs/specs/STORAGE_HOST_ABI_V1.md` (новый; создан вопреки запрету `docs/specs/*`, потому что файл назван в «Где» задачи), `tests/system/storage_abi_smoke.c`.
- ABI: `od_storage_abi_version`, `od_storage_create_raw_v1(dir_fd, name, name_len, capacity_bytes, flags, out_error)`, `od_storage_inspect_v1(dir_fd, name, name_len, out_info)`; статусы 0–11 закрытым списком; структуры по 32 байта с `struct_size`.
- Имя по VM_BUNDLE §3.3 (1–249 байт, UTF-8, без `.`/`..`/`/`/управляющих). Ёмкость кратна 512 (512 — гипотеза, кандидат LBA). Создание через `openat(O_CREAT|O_EXCL|O_NOFOLLOW)`; симлинк и любая существующая запись — `ALREADY_EXISTS`; откат только своего файла по совпадению identity; выход за каталог невозможен. Inspect не читает байты образа и не берёт lock.
- Durability создания не заявляется (ISSUE-055); статуса `unsupported_durability` в этом ABI нет по решению VM_BUNDLE §3.4.
- Проверки: `cargo test -p od-host --offline --lib -- storage_ raw_file` — 87 passed, 0 failed; `cargo clippy -p od-host --all-targets` по новым файлам — чисто; `rustfmt --check` по своим файлам — чисто; C smoke собран `clang -std=c11 -Wall -Wextra -Werror` и завершился с exit 0; `python3 tools/check_layout.py` — 45 ошибок (без изменений).
- **Исторические ограничения на 2026-11-06:** полные suite и workspace format failures, зафиксированные тогда, описаны выше как исторический снимок; layout-check тогда сообщил 45 ошибок без новых нарушений. Актуальный layout результат 2026-11-27: `Layout OK`.
- Не проверено на 2026-11-06: реальная потеря питания и durability (ISSUE-055); сетевые и не-APFS тома; `fstatvfs` даёт 32-битный `f_bavail` (место насыщается около 16 ТиБ); открытие символьного устройства `O_RDONLY|O_NONBLOCK` до отказа по `fstat` (низкий риск); Linux-сборка модуля не проверялась (модуль только для macOS). Позднее S11-08 подключил вызов создания из VMHost; его текущие ограничения приведены выше.
- Открытые вопросы: маппинг статусов `od_storage_*` на коды control v2 — S11-03/S11-09; `INSUFFICIENT_SPACE` для smoke S11-08 — только заведомо большая ёмкость, инъекции через ABI нет (нужен test-only механизм в VMHost).

### S11-08. Мастер создания VM и команда `PREPARE_DISK`

**Локальный watchdog мастера (2026-11-30).** READY/CONFIGURE/PREPARE_DISK/STOP и выход helper имеют отдельные абсолютные monotonic сроки; политика и ограничения описаны в [VM_BUNDLE §5.1](../specs/VM_BUNDLE.md#51-создание-bundle-порядок-видимости). При timeout следующий шаг и поздние ответы не продвигают мастер; teardown использует существующий SIGTERM→SIGKILL, а откат до подтверждённого reap не предлагается. Если отдельный срок ожидания reap истёк, UI сообщает неизвестное завершение и запрещает rollback. Это не гарантирует прерывание kernel I/O или удаление частичного файла: [ISSUE-726](../KNOWN_ISSUES.md#issue-726).

Детерминированные clock/scheduler tests проверяют границы каждого ожидания, ответ до и на границе, старые timers, поздние события, PROGRESS без продления и неподтверждённый reap. Реальный test helper с игнорируемым SIGTERM завершён SIGKILL и собран; normal real PREPARE проходит. На macOS 26.7.1 arm64 вне sandbox 75 focused XCTest wizard/control/catalog прошли; внутри sandbox проверка свободного места вернула Zero KB и вызвала отказы существующих wizard fixtures. Wire format не менялся; S11-08 и S11-06 остаются не принятыми.

**Текущий статус (2026-11-06):** S11-08 реализован полностью по частям: S11-08a (VMHost `PREPARE_DISK`, модель мастера, smoke) и S11-08b (окно мастера, исполнение плана §5.1, откат) — в рабочем дереве; ревью пройдено (Opus, блокеров нет); **не принят**; коммит — см. `git log`.

- S11-08b файлы: `apps/macos/Sources/App/CreateMachineWizard.swift` (лист мастера: имя → профиль → память → диск → сводка → выполнение; отмена до «Создать» ничего не создаёт; во время выполнения лист не закрывается), `apps/macos/Sources/App/CreateMachineExecutor.swift` (порядок §5.1: `mkdir` → подкаталоги → `lock` → для машины с диском VMHost без диска, `CONFIGURE` без `disks`, `PREPARE_DISK`, `STOP`, затем `config.plist` с `disks` последним; откат), `apps/macos/Tests/CreateMachineWizardTests.swift` (10 тестов, включая реальный `od-vmhost` с образом 1 MiB). Ошибка «конфигурация уже записана» — `creationConfigConflict`, откат не выполняется.
- Отступления от плана и спецификации: (1) откат удаляет только пустые каталоги, созданные этим запуском (`rmdir`), `lock` и образ не удаляются (VM_BUNDLE §5.1; задача говорила удалить каталог целиком); непустой каталог с `lock` остаётся и убирается пользователем (VM_BUNDLE §11 п. 13); (2) родительский каталог библиотеки создаётся с промежуточными каталогами и в откат не входит; (3) «Повторить» повторяет только запись `config.plist` при `busy` на шаге 4; (4) для машины без диска `lock` отпускается перед записью `config.plist` (writer берёт lock сам); безопасно по анализу ревьюера; (5) шаг ISO не добавлен (S11-08a).
- Известные ограничения, не исправлены в этом срезе: (а) пустые каталоги при откате удаляются без `lock` при отказе до его создания (`mkdir` неудачен) — данные не теряются, `rmdir` удаляет только пустое; (б) проверка «создан этим запуском» — по пути без `st_dev`/`st_ino`; в двухэкземплярном сценарии возможно удалить пустые каталоги чужой машины с тем же именем (содержимое не теряется); (в) нет таймаута на шаги VMHost: если VMHost завис, лист остаётся в «выполнении» — кнопки «Прервать» нет; (г) результат `library.open(bundle:)` не проверяется — при неудачном добавлении текст «Машина создана и добавлена» всё равно показан; (д) тестов «симлинк на месте каталога» и «чужой файл с этим именем» нет (код безопасен: `mkdir` даёт EEXIST); (е) ручной чеклист и вид листа в живом окне не проверены.
- Проверки: `swift build` — exit 0; `swift test` — 217 тестов, 0 падений; `check_layout` — 45 ошибок (без изменений).

### S11-09. Каталог ошибок и их показ

**Request ID, ограниченное исправление (2026-11-30).** `ControlClientV2` сохраняет ID только для отказа, совпавшего с ожидающим запросом; controller и мастер передают его в подробности, не в заголовок. ID 0 отображается как `не определён`. Socketpair и модели проверяют отдельные ID одинаковых отказов, посторонний/нулевой ID, усечённый ERROR и локальное закрытие. Сборка Swift targets и 92 focused XCTest client/controller/wizard/catalog и ещё 17 host sleep tests прошли вне sandbox. В sandbox один реальный VMHost START не прошёл; повтор того же suite вне sandbox прошёл. Формат control v2 не менялся. Это не закрывает S11-09 и ручную приёмку S11-06.

**Текущий статус (2026-11-06):** реализован в рабочем дереве, ревью пройдено (Opus: блокеров нет, замечания исправлены), **не принят** (архитектурного принятия нет).

- Файлы: `docs/specs/USER_FACING_ERRORS.md` (новый; таблицы выведены из кода и проверены), `apps/macos/Sources/Shared/ErrorCatalog.swift` (ODShared: 25 кодов `ERROR` на дату этого отчёта 2026-11-06; текущий каталог содержит 26 кодов по состоянию на 2026-11-27; 2 кода `ACK`, статусы и сигнал VMHost, сбои клиента и каталога, `error.unknown`), `apps/macos/Sources/App/ErrorPresentation.swift`, `apps/macos/Tests/ErrorCatalogTests.swift` (21 тест, включая сверку перечня кодов с таблицей §12.1 спецификации). Изменены `MachineController`, `LibraryModel`, `LibraryView`, `MachineRowView`, `ControlV2`, `ControlClientV2` (только `CaseIterable`), тесты контроллера.
- Исправлено по ревью: таблицы §5, §6, §8 спецификации имели съехавшие колонки (ключ в заголовке, без действия) — перестроены с колонкой «Ключ»; баннеры открытия и сохранения списка показывают «Что делать»; состояние `failed` по `STATE_CHANGED` больше не выдаётся за `ERROR` с кодом (подробности: «Состояние: failed (по событию STATE_CHANGED)»); текст `unsupported_durability` без «(этап 9)» и без привязки только к дискам; «Не получилось создать процесс машины» вместо тавтологии; «гостевой системы» единообразно; `lock_invalid` — «замените файл блокировки пустым обычным файлом».
- Расхождения с планом на момент исходного среза: `Localizable.strings` не создан (в SwiftPM-целях нет ресурсов), русские тексты — в `ErrorCatalog` с ключами; `vmhost.log` никто не пишет (владелец записи не назначен — решить); Request ID тогда не передавался в completion, исправление описано выше; мастер создания — S11-08, его ошибки на тот момент не были в каталоге; severity не использовалась в интерфейсе; слово «заново» допускается там, где это перезапуск или пересчёт, а не повтор небезопасной операции (тест запрещает «повтор», «снова», «ещё раз», «еще раз», «попробуйте», «позже»).
- Проверки: `swift build` — exit 0; `swift test` — 186 тестов, 0 падений; `python3 tools/check_layout.py` — 45 ошибок (без изменений); ссылки спецификации существуют; пробелы в конце строк — пусто; реальные каталоги пользователя не созданы.
- Не проверено: ручной чеклист UI (ни один диалог не показывался на экране); русская грамматика проверена ревьюером по тексту, без словаря.

### S11-10. Окно дисплея и ввод внутри приложения

**Текущий статус (2026-11-06):** реализован в рабочем дереве, ревью пройдено (Opus: блокеров нет; меню и перепроверка закрытия исправлены), **не принят** (архитектурного принятия нет). Окно машины с живой машиной и интерактивное поведение глазами **не проверены**, скриншотов нет.

- Файлы: `apps/macos/Sources/App/MachineWindowController.swift`, `MachineWindowModel.swift` (чистая модель текстов и политики закрытия), `apps/macos/Tests/MachineWindowTests.swift` (31 тест + 1 с настоящим `od-vmhost`); изменены `apps/Package.swift` (библиотечная цель `ODDisplay` из общих файлов `DisplayWindow`, `MetalPresenter`, `InputChannel`, используется приложением и viewer), `Sources/DisplayWindow.swift`, `Sources/MetalPresenter.swift` (overlay, `drawFrame`, захват ввода — поведение viewer сохранено), `Sources/display_viewer_main.swift` (`import ODDisplay`), `App/MachineController.swift` (запуск с `--display-fd 5` и `--input-fd 4` только при открытом окне), `App/LibraryModel.swift`, `App/LibraryView.swift` (меню «Вид»), `App/OpenDesktopApp.swift`.
- Поведение: окно открывается на `running`; до `ANNOUNCE` — «Нет сигнала» (лимит 10 с); «Пауза», «Остановлено», «Остановлено: сбой машины», «Несовместимая версия» — текстом поверх, кадр не замораживается; закрытие при `running`/`paused` — вопрос и `STOP`; захват ввода — ⌃⌥⌘G или меню «Машина», только при `running`, ключевом окне и канале в READY; захват снимается при паузе, остановке, потере фокуса, сворачивании и закрытии.
- Решения по захвату и конфликты — `apps/macos/README.md`; ⌃⌥⌘G сверено только со страницей Apple 102650, конфликты с пользовательскими настройками, Accessibility и сторонними программами не проверены.
- Исправлено по ревью: обновление меню и заголовка только при смене состояния читателя (раньше — на каждом кадре); решение о закрытии перепроверяется после вопроса.
- Проверки: `swift build` — exit 0; `swift test` — 249 тестов, 0 падений; `display_viewer_dump_smoke.py` — exit 0; `display_viewer_scaled_smoke.py` — exit 0; `python3 tools/check_layout.py` — 45 ошибок; `build_app_bundle.py` — exit 0; запуск приложения из bundle с `CFFIXED_USER_HOME` — процесс жив, одно окно 900×450 в `CGWindowList`.
- Отступления от плана: (1) `DisplayWindow`, `MetalPresenter`, `InputChannel` лежат в цели viewer и приложению недоступны — вынесены в библиотечную цель `ODDisplay`, без переноса файлов; (2) правки `DisplayWindow` и `MetalPresenter` нужны приложению (overlay, режимы захвата), для viewer поведение прежнее; (3) чистая модель в отдельном файле `MachineWindowModel.swift` для тестов без AppKit; (4) состояния окна «Запуск…» и «Останавливается…» сверх плана.
- Не проверено глазами: оверлеи, заголовок и подзаголовок; порядок меню «Вид» и «Машина» — возможен дубль с системным «View» (гипотеза), и совпадение ⌃⌘F с системным «Enter Full Screen» (записано в README); полноэкранный режим, скрытие курсора и захват с клавиатуры; вопрос при закрытии; несколько мониторов и @2x.
- Замечания, не исправленные в срезе: проводка `handleKey`/`setInputCaptured` тестами не покрыта (проверена кодом); `package`-модификаторы без внешних пользователей; порядок `display.update` и `setOverlay` (возможен один лишний кадр с фоном при переходе); мёртвый параметр `detail` в `MachineWindowModel.overlay`; Cmd-Q закрывает окна без `STOP` — задача S11-11.
- Остатки: второй экран двухэкранного профиля (S10-15); настройка комбинации захвата; отвязка курсора от мыши; повторное открытие окна для уже идущего запуска.

### S11-11. Выход из приложения, сбой VMHost и повторный запуск

**Текущий статус (2026-11-06):** реализован в рабочем дереве, ревью пройдено (Opus: блокеров нет; замечания по выходу при `shuttingDown` и по smoke исправлены), **не принят** (архитектурного принятия нет). Лист выхода, кнопки и оверлей глазами не проверены; Cmd-Q с работающей машиной и `ps` не прогонялись.

- Файлы: `apps/macos/Sources/App/AppLifecycle.swift` (`QuitRules` — чистая функция решения; `QuitTeardown` — ожидание выхода; `AppLifecycle` — `applicationShouldTerminate` и лист подтверждения), `apps/macos/Tests/AppLifecycleTests.swift` (13 тестов), `tests/system/desktop_vmhost_crash_smoke.py` (smoke без UI: SIGSEGV и SIGKILL в `running` → сигнал, без `STATE_CHANGED → stopped`, lock свободен; `STOP` в `paused` → `stopped`, EOF, exit 0; второй VMHost на тот же bundle → `ERROR busy`, статус 3). Изменены `ControlClientV2.swift` (`processID`), `MachineController.swift` (сбой → `stopped` с причиной, «Запустить снова», «Показать лог», `busy` с pid и «Завершить процесс» только при известном pid), `MachineRowView.swift`, `LibraryModel.swift`, `OpenDesktopApp.swift`, `MachineWindowModel.swift`, `MachineWindowController.swift`, тесты контроллера.
- Выход: при `running`/`paused` — лист с именами и «Остановить и выйти» / «Отмена»; при `shuttingDown` — тоже лист (исправлено по ревью: гость не получает `STOP` без вопроса); машины в `starting` и без `STOP`-возможности завершаются молча; `STOP` всем, ожидание 10 с, затем SIGTERM/SIGKILL по правилам клиента, 3 с запаса.
- Проверки: `swift build` — exit 0; `swift test` — 278 тестов, 0 падений (включая тест с настоящим `od-vmhost`: `kill(SIGSEGV)` → `stopped` с причиной, lock свободен, повторный запуск); `desktop_vmhost_crash_smoke.py` — exit 0, `ok` (5 запусков подряд в ходе работы агента; один повторно при ревью); `vmhost_control_v2_lifecycle_smoke.py` — exit 0; `build_app_bundle.py` — exit 0; `check_layout` — 45 ошибок; `ls` реальных каталогов пользователя — не созданы.
- Отступления от плана и открытые решения: (1) кнопки «Запустить снова» и «Показать лог» стоят в строке библиотеки, в окне машины — только текст; (2) заголовок сигнала совпадает с записью каталога S11-09, текст «Процесс машины завершился: процесс машины аварийно завершился» тавтологичен — подлежит правке; (3) ветка «занята процессом (pid N)» с кнопкой «Завершить процесс» при `start()` в `stopped`/`failed` недостижима из UI (кнопка «Запустить» неактивна при живой сессии) — решение владельца: показывать «Завершить процесс» в строке или разрешить `start` при живой сессии; (4) pid при `busy` от VMHost — pid держателя неизвестен протоколу: текст идёт без pid и без кнопки; (5) SIGTERM без `STOP`, если у машины запрос в полёте (`PAUSE`/`RESUME`), — вопрос обещает «команду остановки», а процесс получает SIGTERM сразу: можно дождаться ответа на запрос; (6) при отказанном при выходе `STOP` ждём 10 с впустую — можно сразу `forceTerminate`; (7) `static var machines` в `AppLifecycle` — глобальное состояние, задаётся в `App.init`; (8) smoke проверяет протокол напрямую, а не через `ControlClientV2`/контроллер (путь через контроллер — только unit-тест с настоящим VMHost); (9) Cmd-Q закрывает окна без `STOP` вне вопроса — учтено выше, сессия мастера создания при выходе не обрабатывается.
- Не проверено глазами: лист выхода, кнопки «Запустить снова», «Показать лог», «Завершить процесс» в строке, оверлей; Cmd-Q с работающей машиной и `ps` после выхода.

### S11-12. Сон/пробуждение Mac, смена дисплеев, нехватка места и памяти

**Текущий статус (2026-11-06):** реализован в рабочем дереве, ревью пройдено (Opus: блокеров нет; замечания по паузе по месту во время сна и завершению таймера исправлены), **не принят** (архитектурного принятия нет). Настоящий сон, смена экранов и давление памяти **не проверялись**; ручная процедура — `docs/testing/DESKTOP_APP.md`, раздел 6.

**Дополнительная проверка (2026-11-14; фиксы `56a14a9` и текущий ISSUE-089):** независимое ревью нашло две гонки: если `START`/`RESUME` переводит машину в `running` уже после `willSleep`, системная PAUSE не отправлялась; при сне во время дисковой `PAUSE` отказ запроса также мог оставить running без system_sleep PAUSE. Сохраняется отложенное намерение системной паузы, которое отправляется после завершения запроса только пока Mac спит и VMHost сообщает `running`; успешный переход в `paused` очищает намерение, пробуждение и завершение сессии тоже очищают его. Отказ `PAUSE reason=system_sleep` теперь пишется в unified logging (`dev.opendesk.OpenDesktop`, категория `MachineLifecycle`) только с числовым кодом; тест проверяет путь отказа и уведомление после wake. Unified log не затрагивает bundle `logs/`, который принадлежит VMHost. Повторное независимое ревью итогового diff: blocker/major/minor нет. Полный `swift test --package-path apps`: 344 tests, 0 failures. Настоящие сон/пробуждение, смена экранов и давление памяти на железе не проверялись; S11-12 остаётся не принятым ([ISSUE-089](../KNOWN_ISSUES.md) решена).

- Файлы: `apps/macos/Sources/App/HostConditions.swift` (сон и пробуждение, смена экранов, проверка места, давление памяти, `WindowPlacement`, `--simulate-host-event`), `apps/macos/Tests/HostConditionsTests.swift` (36 тестов); изменены `MachineController.swift` (`pause(reason:)`, `resume(reason:)`, системная пауза, проверка места перед START), `CreateMachineExecutor.swift` (проверка места перед PREPARE_DISK), `ErrorCatalog.swift` (`HostConditionIssue`, 7 записей `host.*`), `ErrorPresentation.swift`, `LibraryModel.swift`, `LibraryView.swift`, `OpenDesktopApp.swift`, `AppOptions.swift`, `MachineWindowController.swift`, `DisplayWindow.swift`, тесты контроллера и окна; `docs/specs/USER_FACING_ERRORS.md` — раздел «Состояния хоста (S11-12)» (записи добавлены при сверке: агенту это было запрещено).
- Поведение: пауза перед сном только для `running` с `reason = system_sleep`; RESUME после пробуждения — только для системной паузы; пользовательская пауза и пауза по месту не снимаются; если пробуждение пришло раньше ответа на PAUSE, RESUME уходит, когда пауза дошла; отказ PAUSE сохраняется до пробуждения и показывается; START не уходит при жёстком пороге места (5 GiB предупреждение, 1 GiB жёсткий — гипотеза); PREPARE_DISK при жёстком пороге не отправляется; проверка места в running — раз в 30 с; смена экранов переносит окно на основной экран, если оно вне видимой области; баннер давления памяти не останавливает машины.
- Исправлено по ревью: пауза по месту, отправленная до сна, не помечается как «пауза не отправлена» (отдельный флаг, сбрасывается по ответу); таймер и источник давления памяти отменяются при завершении приложения (`willTerminate`); комментарии приведены в соответствие коду.
- Проверки: `swift build` — exit 0; `swift test` — 318 тестов, 0 падений; `desktop_vmhost_crash_smoke.py` — exit 0; `check_layout` — 45 ошибок; `build_app_bundle.py` — exit 0 (сборка до последней правки: повторно не проверялась); реальные каталоги пользователя не созданы.
- Отступления и открытые пункты: (1) машина в `starting` в момент сна пропускается молча и может стать `running` без паузы — не записано в README как ограничение, открыто; (2) `--simulate-host-event low-space` и `sleep` без `wake` действуют на весь запуск и на все машины — описано в README как test-only; (3) RESUME уходит и тогда, когда сон был прерван раньше ответа на PAUSE — сверх плана, чтобы машина не застряла приостановленной системой; (4) Context7: предел времени обработчика `willSleep` и гарантия, что асинхронный PAUSE успеет до сна, не найдены — PAUSE отправляется и не ждётся; (5) пороги места и интервал 30 с — гипотезы без замера; место проверяется по `volumeAvailableCapacityForImportantUsageKey`, ABI проверяет `f_bavail*f_frsize` — расхождение возможно; (6) память — `DispatchSource.makeMemoryPressureSource`, подтверждено Context7.
- Не проверено: сон (крышка, `pmset sleepnow` вручную), пробуждение и перерисовка окна; отключение внешнего монитора; давление памяти и вид баннера; задержка паузы между `willSleep` и сном.

### S11-13. CLI `odctl` на том же контракте

**Текущий статус (2026-11-06):** реализован в рабочем дереве, ревью пройдено (Opus: блокеров нет; пункты «исправить до приёмки» исправлены), **не принят** (архитектурного принятия нет). Ручной вывод на живом Mac по командам CLI не выполнялся, только smoke во временных каталогах.

- Файлы: `apps/cli/Sources/odctl/` (`main`, `Arguments`, `Output`, `Library`, `QueryCommands` — list, inspect, delete; `CreateCommand`; `RunCommand`; `HostSession` — блокирующая обёртка над `ControlClientV2`; `Script`), `apps/cli/README.md`, `docs/specs/CLI.md` (новый), `tests/system/odctl_lifecycle_smoke.py`, `apps/macos/Sources/Shared/OdctlRules.swift` (новый: разбор сценария, имя каталога, правило удаления), `apps/macos/Tests/OdctlRulesTests.swift` (22 теста), `ControlClientV2.closeConnection()`; `apps/Package.swift` (цель `odctl`, зависит только от `ODShared`); `docs/PROJECT_LAYOUT.md` (строка `apps/cli/Sources/odctl` в перечне).
- Поведение: команды `list`, `inspect`, `delete`, `create`, `run` без демона и endpoint; коды 0–4; `"schema": 1` в JSON; машина с диском без `start` — `run` завершается с кодом 0 (соединение закрывается, VMHost видит EOF в `stopped`); `start` или `stop` для машины с диском — код 4 до запуска VMHost; SIGINT/SIGTERM — последняя строка `result` и код 1; `delete --files` держит lock до конца удаления; при нечитаемой конфигурации с `disks/` — код 4, файлы целы.
- Отступления от плана и решения (записаны в `docs/specs/CLI.md` §7): (1) логика создания повторена в CLI, а не вынесена в ODShared (`CreateMachineExecutor` тянет `ErrorPresentation` и `Combine`); (2) правило удаления вынесено в ODShared (`BundleRemoval`) и используется только CLI — приложение (`LibraryModel`) пока на своей копии, перевод — следующий срез; (3) явный `stop` для машины с диском даёт код 4 до запуска — сверх задания; (4) в CLI нет проверки свободного места и отката при ошибке создания; (5) при занятом имени каталога `create` — ошибка, без числового суффикса VM_BUNDLE §2 п. 4; (6) SIGINT/SIGTERM во время `create --disk-gib` не обрабатываются; (7) `ControlClientV2.closeConnection()` и `OdctlRules.swift` добавлены в ODShared — это выход за формулировку «Где» задачи, отмечено здесь.
- Проверки: `swift build` — exit 0; `swift test` — 340 тестов, 0 падений; `odctl_lifecycle_smoke.py` — exit 0, `ok` (3 запуска подряд, и один при сверке); `desktop_vmhost_crash_smoke.py` — exit 0; `check_layout` — 45 ошибок; реальные каталоги пользователя не созданы; `--help` и `docs/specs/CLI.md` совпадают по командам.
- Не проверено: ручной запуск с настоящими `~/Documents` и `~/Library` (намеренно не делался); занятость машины именно приложением (проверена только занятость другим `odctl`, механизм один — `flock`); потеря записи индекса при одновременной записи приложением и CLI (последний выигрывает); `create --disk-gib` на нехватке места и больше 1 GiB.

### S11-14. Сквозной срез оболочки и измерения

**Текущий статус (2026-11-06):** реализован в рабочем дереве, **не принят** (ревью подпрограммой не проводилось). Сценарий и измерения test-only, без гостя.

**Что работает.** `python3 tests/system/desktop_lifecycle_smoke.py` собирает bundle (`build_app_bundle.py`, release) и проходит 5 повторов в одном запуске: `odctl create`, `odctl run --json-events` (start, wait running, pause, wait paused, resume, wait running, stop; переходы stopped→running→paused→running→stopped, exit 0), запуск `OpenDesktop --open <bundle> --vmhost <helper>` на 4 с (процесс жив, stderr пуст), `odctl delete --files`. Каждый повтор во временных библиотеке и home; реальные каталоги пользователя не создаются. Проверено 5 раз подряд отдельными запусками (exit 0) и повторно при сверке.

**Исправлено при сверке.** Первая версия проверки окна искала только окна «на экране» (`CGWindowListCopyWindowInfo` с опцией on-screen) и падала: приложение, запущенное не активированным, показывает окно в списке всех окон (900×450, владелец «Open Desktop»), но `kCGWindowIsOnscreen` пустой. Проверка переведена на все окна: окно процесса должно существовать; состояние «на экране» печатается отдельно (в текущих прогонах 0). Окно глазами и его видимость на экране не проверялись.

**Измерения** (`tools/bench/desktop_lifecycle_bench.py`; данные — `docs/reports/data/stage11/s11-14-*-2026-11-06.json`, каждый не больше 7.2 KiB).
- Условия: Mac15,11 (M3 Max), macOS 26.7.1 (25G241), bundle в release, odctl в debug, ревизия `831fad8` (отслеживаемые файлы чистые), питание от сети, load average 6.0 / 5.5 / 4.2, профиль `display-test-pattern`, 256 MiB.
- 5 учтённых повторов на метрику, прогрев отброшен и записан отдельно (`counted: false`); трактовка «прогрев входит в пять или нет» — решение владельца.
- START → running: median 2.04 мс (min 1.92, max 2.72). Вторая серия START → ACK: median 2.05 мс.
- PAUSE → paused: median 0.109 мс (0.069 … 0.121). Вторая серия PAUSE → ACK: median 0.121 мс.
- PREPARE_DISK 64 GiB (запрос → ACK): median 0.135 мс (0.129 … 0.175). Вся команда `odctl create --disk-gib 64`: median 12.3 мс (11.9 … 12.5). Логический размер 68719476736 байт, выделено 0 байт (sparse). Свободного места было около 66.8 GiB, отказа `insufficient_space` не было. Образ удалялся после каждого прогона.
- RSS od-vmhost: 6208 KiB после READY; около 43.4 MiB через 1 с после running и после paused. RSS приложения: median 91488 KiB (91312 … 92160), через 1 и 4 с после запуска.
- Сравнения вариантов нет: числа — база для порогов S11-12 и S11-61, а не заявление о скорости. Данные test-only, на реальную машину не переносятся.

**Не проверено.** Сон Mac и реальное поведение ОС (`--simulate-host-event` не использовался), смена экранов, нехватка места и памяти; окно глазами и скриншоты; Finder и `open`; macOS 14; контрольный M1 Pro; гостевой уровень; RSS при длительной работе (S11-61). Debug-сборка VMHost не измерялась (бенчмарк — release). Вывод «приложение готово» не делается: нет ОС, агента, сети; машины с дисками не запускаются до S9-06.

### S11-20. ADR-0007 и протокол гостевого агента

**Дата:** 2026-11-28. **Статус:** принято после независимого ADR/protocol review; владелец выбрал COM2 («s11-20 - uart/com2»).

**Результат:** [ADR-0007](../decisions/ADR-0007-agent-channel-transport.md) задаёт COM2 (`0x2F8–0x2FF`, IRQ3), профиль 16450 без FIFO и границу с открытой S4-24: общая UART-регистровая модель и IRQ semantics принадлежат этапу 4; COM2 instance/binding — S11-21. [AGENT_PROTOCOL_V1](../../protocols/guest/AGENT_PROTOCOL_V1.md) принят как нормативный wire contract; реализации host decoder, сервис, устройство и guest agent имеют отдельные открытые follow-ups.

**Граница приёмки:** S11-20 приняло решение и нормативный protocol v1, но само по себе не принимало реализацию host decoder/service/device или гостевую совместимость. Последующая S11-21 теперь принята: реализованы второй UART, host-очереди, pump, IRQ3 → IOAPIC INTIN3 и opt-in публикация COM2 в handoff/DSDT (ISSUE-659 закрыта). CPU PIO end-to-end, guest enumeration и Windows/Linux compatibility остаются неподтверждёнными отдельными follow-ups S11-23 и S11-27/28. В protocol документе отдельно записаны implementation follow-ups S11-22.

### S11-21. Устройство канала агента в `od-machine` и ABI

**Дата:** 2026-11-29. **Статус:** принято после независимых implementation и final regression reviews (`gpt-6.1-sol/high`). Полный 21-step gate и отдельный NI −5 reset measurement прошли; compatibility limits ниже остаются открытыми follow-ups.

**Результат среза:** opt-in `agent_channel` публикует COM2 как type 11 в handoff v1.17 (`PRESENT|PIO`, `0x2F8`, длина 8, GSI 3, UID 2). Семь базовых устройств остаются прежними; COM2 добавляется рядом с включёнными optional entries. Handoff v1.17 расширен append-only заголовком `0xB8`: PE и PKCS#7 capabilities вынесены в поле `0xB0`, `0xB4` остаётся нулевым; minor ≤16 сохраняют прежние version-dependent размеры и байты (v1.9–v1.16 используют `0xB0`) и историческую Secure Boot семантику. Защищённый v1.17 требует ROM с `handoff_minor_max ≥ 17`; COM2-only profile допустим с нулевыми security bits без NVRAM. При channel opt-in ACPI manifest/blob и DSDT получают второй сериал resource `PNP0501`, UID 2, с COM2 I/O и IRQ3; без opt-in сохраняются COM1-only ресурсы. Все COM2 значения берутся из `UartPortSpec::COM2`.

**Проверки:** UEFI library — 423 passed; `od-machine::firmware_board::tests` — 226 passed, 2 ignored (ROM-required); Python firmware builder — 36 passed; rustfmt изменённых Rust файлов — passed; firmware image builder/checker — passed, включая проверку всего linked ELF на запрещённый REP MOVSD. `firmware_boot_smoke.py`, `firmware_esp_boot_smoke.py` и `firmware_nvram_smoke.py` после обновления 17 затронутых COM1 golden-файлов прошли полностью. Во всех 46 захваченных транскриптах единственными изменениями после существующей маски BS/RT CRC были три строки карты памяти: область BootServicesCode увеличилась на страницу (`0x5B` → `0x5C`), соседний Data сдвинулся на страницу, а следующий Data уменьшился на страницу; типы, атрибуты и остальные строки совпали. Golden и SHA-256 манифестов обновлены только для этих трёх suites.

**Полный system check, 2026-11-29:** `python3 tools/build/firmware_check_all.py --reset-cycles 2 --work /private/tmp/od-s11-21-full-regression-20261129 --table-out /private/tmp/od-s11-21-full-regression-20261129/table.txt` завершился exit 0: **21/21 шаг**, всего 1 885 с (31 мин 25 с). Полный suite выполнен unsandboxed от обычного UID 501 с NI 0; приёмочное reset memory measurement при NI −5 выполнено отдельным запуском ниже. Этот запуск собирал `od-host` Release в стандартный `<repo>/target` командой `cargo build --release -p od-host --offline` до Swift VMHost build. Это необходимо, поскольку `apps/Package.swift` линкует точный `target/release/libod_host.a`, которого не создаёт сборка только `od-runner`. После полного прогона harness дополнительно закрепил `--target-dir <repo>/target`, чтобы сохранять ожидаемый Swift путь даже при внешнем `CARGO_TARGET_DIR`. Эта последующая правка проверена отдельно: checker self-tests 5/5, custom-`CARGO_TARGET_DIR` closure `build-od-host-release` → `build-vmhost-release` → ConIn owner smoke 3/3, и input owner smoke 1/1; полный 21-step прогон после этой path-only правки не повторялся. `build-vmhost-release` зависит от `build-od-host-release`; ConIn owner smoke зависит от VMHost Release. Оба ранее незарегистрированных xHCI owner-smokes входят в полный gate. Исторический прогон 20/20 от 2026-11-28 не считается подтверждением: в нём Swift мог использовать устаревший `libod_host.a`; его результаты superseded этим свежим 21-step запуском. Полный запуск включал checker self-tests; расширенная проверка target path выполнена отдельно после него.

ROM и fixture fingerprints полного прогона:
- stock ROM `stock.bin`: 4 194 304 bytes, SHA-256 `7fd99e185ca8c8c1905879c91c8c5638214e90bcdb858a9a8f06213819fa232d`; Secure Boot `firmware.bin` идентичен.
- test-app ROM `apps.bin`: 4 194 304 bytes, SHA-256 `bd274fee11a38c5d83127a309650a6dbf604a019888e1e96b296ed7c6ecfbb90`.
- Secure Boot ESL fixtures from this run: PK `701ec5b540f2ce3981ac888aded76c1ec0f5c667f4570df43cdb83d85c7a0626` (814 bytes); KEK `d5dec8b5940e5ec2a53d805b1b5c129babb1a7d18cadac4049536e23efb972b1` (814 bytes); db `951a6a43925098122003f5b3ba650064ab9f220782ff01daaab12d1c6139aaa8` (814 bytes); dbx `29ff7d2e2f02c9d1a7e4fe3764ab1f184ae283169f4b035764f4fe69af14b1d4` (76 bytes).
- TPM startup-failure ESP image: 41 943 040 bytes, SHA-256 `a0d231b610938c2b5b075520a0fbccf202e88653346d84f01f226c34ae9feac7`.
- both xHCI owner scripts independently generated the same probe ROM twice: 4 194 304 bytes, SHA-256 `9c995f17c017b24d2e30efc380311c36c239cb3c909ecaa14831d374120aaefb`. ConIn READY/DOWN/UP frame hashes: `5fb54a52d1ff462760e082c3affd1c70184d14b36c32b805cf531bba28347279`, `c496aeb060e1332889e16df0e7374e97ec40b98cb9231342dd96f01b3c3b2e27`, `ce8d0b31eed3a2a78cc828b265788551a28734e80fc823f96a0ade93d42438a1`.

Per-step result table (exit code and wall seconds):

| Шаг | Exit | с |
|---|---:|---:|
| build-runner | 0 | 0 |
| build-od-host-release | 0 | 0 |
| build-vmhost-release | 0 | 14 |
| build-rom-stock | 0 | 12 |
| build-rom-test-apps | 0 | 17 |
| firmware_boot_smoke | 0 | 184 |
| firmware_esp_boot_smoke | 0 | 30 |
| firmware_nvram_smoke | 0 | 31 |
| firmware_failure_smoke (3 passes) | 0 | 133 |
| firmware_install_media_smoke | 0 | 25 |
| firmware_pkcs7_smoke | 0 | 11 |
| firmware_secure_boot_smoke (5 repetitions) | 0 | 143 |
| firmware_tpm_smoke | 0 | 354 |
| firmware_xhci_smoke | 0 | 131 |
| firmware_xhci_conin_v2_owner_smoke | 0 | 82 |
| firmware_xhci_input_owner_smoke | 0 | 82 |
| firmware_reset_smoke (2 cycles, NI 0) | 0 | 368 |
| host-tests-firmware-uefi | 0 | 1 |
| ignored-tpm-startup-failure | 0 | 8 |
| ignored-secure-boot-pcr7 | 0 | 195 |
| python-selftests | 0 | 63 |

Reset-only measurement gate, повторённый при требуемом приоритете: `sudo -n /usr/bin/nice -n -5 /usr/bin/sudo -u senya /bin/sh -c 'id -u; ps -o pid=,ni= -p $$; exec python3 tools/build/firmware_check_all.py --only firmware_reset_smoke --reset-cycles 2 --work /private/tmp/od-s11-21-reset-nice5-20261128 --table-out /private/tmp/od-s11-21-reset-nice5-20261128/table.txt'`. Shell показал UID 501 / NI −5; во время замера checker, reset script и `od-runner` также имели UID 501 / NI −5 (сохранённый [process snapshot](data/stage11/s11-21-reset-nice5-process-2026-11-29.txt)). Два цикла завершились exit 0: BootCount 1..2, PCR0 `3003002e2026f37911cc89c722cc4d0054b09b944c34d25c63e1116a0e1f6a7d`, retired 365 748 001..365 781 029 на цикл, RSS 188 032→156 528 KiB, footprint 182 992→185 584 KiB (рост 2 592 KiB, предел 4 096), 343 110 ms. ROM — 4 194 304 bytes, SHA-256 `11228012a69fea2ca2649f22cd1a85e24f28cfe67aae4b552e8ca438e8d38e8f`. В новом полном run reset smoke с NI 0: BootCount 1..2, тот же PCR0 и диапазон retired; RSS 188 336→159 344 KiB, footprint 183 312→185 648 KiB (рост 2 336 KiB, предел 4 096), 350 502 ms. Reset runner не изменялся между измерением NI −5 и полным прогоном; полный прогон добавил только prerequisite сборку host staticlib и VMHost до других smoke suites.

Логи и таблицы авторитетного прогона: `/private/tmp/od-s11-21-full-regression-20261129/logs` и `/private/tmp/od-s11-21-full-regression-20261129/table.txt`; reset-only при NI −5: `/private/tmp/od-s11-21-reset-nice5-20261128/logs` и `table.txt`. `python-selftests` — exit 0; оба owner-smoke включены в checker и прошли против собранного в этом прогоне VMHost/staticlib. Полный прогон не проверяет CPU PIO end-to-end, гостевую ОС, Windows/Linux serial compatibility или влияние кода на main.

**Ограничения:** COM2 остаётся профилем 16450 без FIFO. Общая регистровая семантика/IRQ остаётся границей открытой S4-24; IRQ3 через 8259 на плате не подключён. Полная guest OS serial compatibility и CPU PIO end-to-end остаются последующими проверками S11-23/S11-27/28 и здесь не заявляются.

### S11-22. Сервис агента в VMHost: handshake, время, shutdown

**Приёмка (2026-11-29):** принята в ограниченном объёме host v1 без файлов/clipboard, проверенном на test-only канале без гостя. Независимое acceptance review подтвердило соответствие исходным host-критериям; bridge `7ef33f7` и VMHost session binding `eb9e64d` также прошли review. Это не подтверждает гостевой PIO/HELLO, OS compatibility, реальные timeout-пороги или поведение настоящей гостевой ОС после `SHUTDOWN_DONE`. Эти follow-ups остаются S11-23/27/28 и ISSUE-701; этап и его gates остаются непринятыми.

**Дата:** 2026-11-26. **Статус:** реализовано в ветке `stage11`, ревью пройдено, **не принято** (агента в госте нет, проверка только на test-only канале).

**Что сделано.** Host-сторона [AGENT_PROTOCOL_V1](../../protocols/guest/AGENT_PROTOCOL_V1.md) без файлов и буфера обмена:
- `apps/vmhost/Sources/AgentProtocol.swift`: собственная таблица CRC32 (контрольное значение `0xCBF43926`, пример §2 совпадает); заголовок 24 байта; разбор потока §7 — ресинхронизация по одному байту, `T_BYTE` 2 с, лимит приёма 1 024 до `CAPABILITIES` и 61 440 после, `payload_too_large`.
- `AgentService.swift`:
  - `HELLO` → `CAPABILITIES`: включаются только `SHUTDOWN` и `TIME_SET`;
  - `PING` каждые 10 с, агент считается отсутствующим после 30 с тишины;
  - `TIME_SYNC` после `HELLO`, после `RESUME` и раз в 60 с;
  - `SHUTDOWN_REQUEST`: 3 отправки по 5 с, ожидание `DONE` 90 000 мс;
  - на паузе таймеры стоят и потом сдвигаются на её длительность;
  - `ERROR` сопоставляется по seq и `offending_type`;
  - кадры буфера обмена и файлов получают отказ своей операции.
- `Lifecycle.swift`: `SHUTDOWN` — первый запрос «в полёте» (повтор ID — `ACK in_progress`, `QUERY` — `STATE`, `STOP` прерывает, остальное — `operation_in_progress`). Исходы:
  - `DONE` → `STATE_CHANGED → stopped` (`guest_shutdown`), `ACK`, статус 0;
  - тайм-аут → `STATE_CHANGED → running` и `shutdown_timeout`;
  - отказ агента → `STATE_CHANGED → running` и новый код 26 `shutdown_refused`.
- TEST-ONLY: флаги VMHost `--agent-test-inject FD` и `--agent-test-shutdown-timeout-ms`, функция `od_agent_channel_test_drain_v1` в `od-host` (байты host → гость читаются через LSR/RBR отсоединённого устройства).

**Решения** (записаны в CONTROL_PROTOCOL_V2 §13 п. 22):
1. S9-06 закрыта владельцем 2026-11-18, поэтому `SHUTDOWN` без диска идёт к агенту; диск по-прежнему даёт `unsupported_durability` (VM_BUNDLE §3.4 п. 4).
2. Агент без бита `SHUTDOWN` считается отсутствующим (`unsupported_no_agent`).
3. Новый `HELLO` во время ожидания переотправляет запрос.
4. На test-only профиле `DONE` сразу даёт `stopped`. Для настоящего гостя вопрос открыт (ADR-0007 п. 5).

Код 26 добавлен в `ODShared`, `ErrorCatalog` и [USER_FACING_ERRORS.md](../specs/USER_FACING_ERRORS.md). Переход `shutting_down → running` разрешён клиенту.

**Проверки** (M3 Max, macOS 26.7.1):
- `swift test --filter 'AgentServiceXCTests|LifecycleXCTests'` — 36 пройдены;
- `ErrorCatalogXCTests|ControlClientV2` — 51 пройден;
- `cargo test -p od-host --lib agent_abi_v1` — 11 пройдены;
- `python3 tests/system/vmhost_agent_service_smoke.py --repeat 5` — 25/25 сценариев: мусор до `HELLO`, поля `CAPABILITIES`/`TIME_SYNC`, `PING`/`PONG`, кадр, оборванный посередине, неизвестный тип, `RESUME` → `TIME_SYNC` reason 2, shutdown с ACK/DONE, с тайм-аутом, с отказом, прерванный `STOP`, без агента, ошибки аргументов;
- `vmhost_control_v2_lifecycle_smoke.py` и `vmhost_control_v2_prepare_disk_smoke.py` — ok.

**Ревью** (Claude Opus, high): blocker и major нет. Исправлены 7 minor:
- сопоставление `ERROR` по `offending_type`;
- переотправка после отсутствия агента и отсутствие кадров отсутствующему;
- проброс ошибок канала вместо `try?`;
- счётчики неизвестного типа и версии;
- устаревшие формулировки «до S9-06» в документах;
- строка статуса протокола;
- недостающие тесты.

Исправлены и nit: `ERROR` любой версии остаётся без ответа, `canShutdown` учитывает 30 с, проверка `status` в `FILE_*`, регистрация test-канала под одним захватом реестра. Повторная проверка — ниже, если выполнена.

**Дополнительная проверка (2026-11-28, срез не закрывает S11-22):**
- `ControlV2Options.parse` проверяет test agent FD через `getsockopt(SO_TYPE)` до передачи управления host; `TestAgentChannel.init` повторяет проверку до `setsockopt`, `fcntl` и создания ABI handle. Это ограничено `--agent-test-inject`; проверки `--display-fd` и `--input-fd` сюда не входят.
- `ControlV2ConnectionFailureXCTests` — 3/3: stream socket принимается; regular file, pipe, datagram и закрытый FD отклоняются; при инъекции однократного ABI read или write status реальный `ControlV2Connection.run()` выдаёт `STATE_CHANGED → failed`, fatal `ERROR host_failure`, не добавляет кадров после него и возвращает status 6. Тестовый harness закрывает локальный FD и подтверждает EOF. Production CLI fault-injection flag не добавлялся.
- `swift build --disable-sandbox` — ok. `swift test --disable-sandbox --filter ControlV2ConnectionFailureXCTests` — 3/3. `python3 tests/system/vmhost_agent_service_smoke.py apps/.build/debug/od-vmhost --repeat 5` — 30/30 сценариев, включая новые типы FD. `vmhost_control_v2_lifecycle_smoke.py` — ok при запуске с scoped escalation: sandbox-вызов до этого завершался ошибкой `shm_open errno 1`. `python3 tools/check_layout.py`, `py_compile` smoke и `git diff --check` — ok.
- Context7 не нашёл документацию Darwin POSIX sockets; для `SO_TYPE` использована первичная страница Apple [`getsockopt(2)`](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/getsockopt.2.html).

**Не сделано и не проверено:**
- канал сессии S10-09 (настоящий COM2) и гость;
- все таймауты — гипотезы.

См. [ISSUE-701](../KNOWN_ISSUES.md).

**Дополнительный узкий follow-up S11-22 (2026-11-28, не закрывает задачу):**
- Статические поля `CLIPBOARD_ACK`, `FILE_OFFER_REPLY` и `FILE_RESULT` проверяются до обновления liveness/unmatched counters, даже при отсутствии ожидающего запроса. Для `FILE_RESULT` проверяются UTF-8 и синтаксис имени §5.6; Unicode-нормализация и сравнение без учёта регистра не реализованы. Clipboard/file transfer и guest integration остаются открыты.
- Oversized `ERROR` любого version молча отбрасывается, parser продолжает искать следующий кадр; для обычного oversized кадра сохраняется `ERROR payload_too_large` и дальнейшая ресинхронизация.
- `swift test --disable-sandbox --scratch-path /private/tmp/stage11-swiftpm-cache --filter AgentServiceXCTests` — 24/24 passed; `swift build --disable-sandbox --scratch-path /private/tmp/stage11-swiftpm-cache --product od-vmhost` — passed. `vmhost_agent_service_smoke.py ... --repeat 5` — 5 rounds × 6 scenarios = 30 total; `vmhost_control_v2_lifecycle_smoke.py` — passed. `py_compile` smoke scripts, `git diff --check` и проверка 1 654 локальных markdown-ссылок в затронутой документации — passed. `python3 tools/check_layout.py` завершился на существующем `Unmapped root directory: .build`. Sol review статического validation-среза — PASS (`6044fb5`). Это не принимает S11-22 и не закрывает guest integration.

**Дополнительный follow-up startup failure S11-22 (2026-11-29; Sol review PASS, `fbca9d2`):**
- Создание test-only канала перенесено после preflight корректного первого `HELLO` и до `READY`. Read-only проверка аргументов/FD остаётся до HELLO; bundle lock failure имеет приоритет и не вызывает channel factory.
- Подтверждённая OS-ошибка подготовки сокета с известным `errno` и cleanup даёт fatal `ERROR io_error` (ID 0, failed_kind 0, stopped, `aux0 = errno`), EOF/status 3, без READY/STATE_CHANGED. Неожиданный ABI status, `INTERNAL_ERROR` либо `OK` + NULL дают `STATE_CHANGED(stopped → failed)` и fatal `ERROR host_failure` (ID 0), EOF/status 6. Malformed initial control frame даёт EOF/status 4 без вызова factory. ABI status не переводится в errno.
- Тесты выполнялись на macOS arm64, macOS SDK 27.0, командой `swift test --cache-path /private/tmp/open-desktop-swiftpm-cache --config-path /private/tmp/open-desktop-swiftpm-config --scratch-path /private/tmp/open-desktop-swiftpm-build --filter ControlV2ConnectionFailureXCTests`: 8/8 passed. Они исполняют реальный `ControlV2Connection.run()` и проверяют точные фреймы, порядок, EOF/status, отсутствие READY/обработки CONFIGURE, malformed HELLO без channel create, lock precedence и однократное закрытие transferred/untransferred FD. Сборка целевого Swift package прошла; были только две прежние warning-строки в несвязанных тестах.
- Клиентский процессный regression (`ControlClientV2XCTests`) прошёл 32/32: клиент принимает только `STATE_CHANGED(stopped → failed, host_failure, ID 0)` перед fatal `ERROR host_failure`; произвольные события, READY или EOF вместо ERROR отвергаются. Процессный сценарий подтверждает порядок событий, `other(code:25)`, EOF и status 6; disposition остаётся `hostFailed`.
- Предел: тестовый fault seam подтверждает recoverable ошибки до ABI и классификацию ABI статусов. Он не обещает recovery после Rust OOM/panic при возможном частичном изменении registry. Настоящий COM2 и гостевая интеграция не проверялись. Этот bounded-срез сам по себе на дату своего выполнения не закрывал S11-22; последующая host-scope приёмка отражена выше.

**Дополнительный клиентский regression S11-22 (2026-11-29; граница закрыта только для host client):**
- Socketpair-тест с реальным reader/delivery path `ControlClientV2` и управляемым fake VMHost отправляет настоящий control-запрос `SHUTDOWN` через generic `send`, получает `STATE_CHANGED running → shutting_down → running`, затем ответ `ERROR shutdown_timeout` либо `shutdown_refused` с `failed_kind = shutdown`. В обоих случаях completion получает `.refused`, события состояния приходят перед ERROR, состояние в отчёте `running`, а следующий QUERY тем же клиентом завершается успешно и возвращает `running`; на проводе один HELLO/START/SHUTDOWN/QUERY с ID 0/1/2/3. EOF/выход между SHUTDOWN и QUERY отсутствует. Таймеры и frames синтетические: это не измерение гостевого timeout.
- `ACK in_progress` остаётся намеренно неподдержанным: протокол разрешает его как ответ повторного запроса, но ControlClientV2 не повторяет запросы; отдельный ACK такого типа нарушает текущий контракт клиента. Гостевая сторона, COM2, реальные тайминги и визуальное отображение в приложении/CLI в этой регрессии не проверялись.
- Проверки на macOS arm64, SDK 27.0: `swift test --filter ControlClientV2XCTests` — 33/33 клиентских тестов passed; отдельно `swift test --filter 'LifecycleXCTests|AgentServiceXCTests'` — 41/41 VMHost lifecycle/agent-service тест passed. Фильтр также встретил один отдельный opt-in AppKit product smoke, который был пропущен по умолчанию. `swift build --product od-vmhost` passed. В sandbox запуск блокировался доступом к Xcode module cache; повторные запуски с разрешённым системным доступом прошли. Ошибок реализации клиента не обнаружено; устранён пробел в регрессионном покрытии.

**Дополнительный bounded-срез session→COM2 (2026-11-29; на дату среза acceptance S11-22 не заявлялась).** Добавлен opt-in профиль 8 display-session ABI, который загружает Stage 10 probe с `handoff_minor_max=17`, включает COM2 на той же firmware board и предоставляет additive getter `od_display_session_agent_channel_v1`. Референсы учитывают owner session: каждый getter создаёт самостоятельный handle общей `AgentChannel`, release снимает одну ссылку, а destroy инвалидирует все оставшиеся до освобождения платы. Default/profile 2 S10-09 не менялся; профили без COM2 возвращают `NO_AGENT_CHANNEL` без записи в output slot. Для проверяемости сохранён отдельный probe image fixture с соответствующим handoff minor.

Расширенные ABI boundary tests покрывают NULL/unaligned output, непустой output slot, NULL/forged/destroyed session, BUSY, failed state, destroy while acquire is busy и повторный acquire после освобождения. Owner-isolation test создаёт две сессии и подтверждает, что destroy одной инвалидирует только её channel handle. Отдельный profile-8 public path квантует `step` до HLT (25 983 retired), `read_frame` побайтно совпадает с bars golden; полученный COM2 handle остаётся валиден после HLT и инвалидируется на destroy.

Проверки: `cargo test -p od-host --offline --lib display::tests::` — 31 passed; `cargo test -p od-host --offline --lib agent_abi_v1::` — 11 passed; `cargo check -p od-host --all-targets --offline` — passed; `cargo fmt --all -- --check` — passed; `cargo test -p od-machine --offline stage10_display_probe::` — 8 passed; `python3 -m unittest tools.build.test_build_stage10_display_probe` — 14 passed; C11/C++17 syntax checks обоих ABI headers — passed. Сборки показывали прежние warnings в `od-machine`/`od-host`, новый warning не появился. `python3 tools/check_layout.py` остановился на unmapped root `.build`; текущий bounded-срез не добавляет новых каталогов. Независимое review bridge прошло PASS; в связке с session-binding review PASS это закрывает review host bridge.

**Дополнительный bounded-срез VMHost session binding (2026-11-29; независимое review PASS `eb9e64d`).** `ControlV2Configure` принимает явный test-only профиль 8 только с одним экраном; в `DisplayProfileRunner` отображение профиля сделано явным, и начальное отсутствие активного режима остаётся штатным no-signal состоянием. После создания сессии `Lifecycle.start` получает отдельный owner-tracked COM2 reference через `od_display_session_agent_channel_v1`, создаёт тот же `AgentService` для connection I/O loop и команд PAUSE/RESUME, затем отвечает START. STOP освобождает сервисную ссылку до `od_display_session_destroy`; process teardown делает идемпотентное освобождение до `runner.teardown`. Сочетание profile 8 с `--agent-test-inject` отклоняется до создания сессии. C ABI не менялся.

Socketpair runtime regression `testControlV2Profile8UsesSessionCOM2AndKeepsShutdownUnsupportedWithoutGuestHello` прошёл: CONFIGURE → START → QUERY → `SHUTDOWN unsupported_no_agent` → STOP. Отдельная lifecycle regression фиксирует порядок acquire → release → destroy и проверяет отказ detached injection. Это подтверждает только VMHost↔session ABI binding. COM2 PIO из гостевого кода, HELLO/CAPABILITIES, передача TIME_SYNC в guest RAM и SHUTDOWN_ACK/DONE остаются S11-23; ОС-совместимость и тайминги не подтверждены.

Проверки на macOS arm64, SDK 27.0: свежий `cargo build -p od-host --offline` — passed (нужен, чтобы VMHost не линковал stale `libod_host.a` без additive getter); `swift test --disable-sandbox --scratch-path /private/tmp/stage11-session-bind-cache --filter 'LifecycleXCTests|ControlV2XCTests|AgentServiceXCTests|ControlV2ConnectionFailureXCTests'` — VMHost 52/52 passed, Shared ControlV2 11/11 passed, один opt-in native product test skipped.

### S11-23. Freestanding probe агента — сквозной срез без ОС

S11-22 принята в ограниченном host v1 объёме, поэтому S11-23 разблокирована. Test-only profile 32 загружает ODFWIMG1 fixture с handoff minor 17; guest code — 1116 bytes (SHA-256 `f5dee2bd5a0fd663819ce86c911c757e77e472c1dfee6423ba68f1b28ae6f58d`), image SHA-256 `dc8566b49f18ce03be50dc71e455f803b4dd8f7fae9078eb3c107a6a8ad25396`. Guest accepts a nonzero random production `hostSessionID`, validates dynamic positive `CLOCK_MONOTONIC`/nonnegative `CLOCK_REALTIME` TIME_SYNC fields and records actual CAPS/TIME_SYNC values in RAM. Rust test `cargo test -p od-host --offline --lib --quiet stage11_agent_probe_profile_completes_caps_time_sync_and_shutdown_over_com2` — 1 passed: после HELLO/CAPS и TIME_SYNC/TIME_SYNC_ACK guest CPU проверяет SHUTDOWN_REQUEST header/CRC/type/seq 2/length/timeout/reserved, сохраняет payload по GPA `0x008000e0`, отправляет точные SHUTDOWN_ACK status 0 и SHUTDOWN_DONE phase 1 с seq 2, затем HLT. Guest RAM и точный вывод кадров проверены Rust board test.

Swift test `swift test --package-path apps --filter OpenDesktopVMHostTests.AgentSessionIntegrationXCTests` — 1 passed после `cargo build -p od-host --offline` и `swift build --package-path apps --product od-vmhost`. XCTest соединяет guest CPU и production AgentService в общей engine session через session-owned COM2; проверяет accepted HELLO, TIME_SYNC_ACK, shutdown request bytes/seq, `shutdownAcksAccepted == 1`, `shutdownDoneAccepted == 1`, outcome `.done` и HLT.

ControlV2 profile32 доступен только с CLI fixture flag `--stage11-agent-probe-test`; профиль не доступен UI picker, не сочетается с detached `--agent-test-inject` и не требует display/input FDs. `DisplayProfileRunner` использует 64-инструкционные кванты только для профиля 32, поскольку guest UART wait loop с общим квантов 1 000 000 мешал event loop обслуживать control socket. `python3 -u tests/system/vmhost_stage11_agent_lifecycle_smoke.py` — 5/5 runs passed: каждый сообщает readiness только после принятого TIME_SYNC_ACK (nonzero random hostSessionID), затем получает SHUTDOWN, события `shutting_down`→`stopped`, ACK, EOF и exit 0. До release/destroy runner фиксирует engine outcome `HALTED`; если DONE пришёл в последнем guest frame раньше HLT, он ограниченно продвигает ту же session не более 128 квантов по 64 инструкции и отказывает путь при отсутствии HLT. Только затем smoke получает private, profile32-only snapshot fixed fixture records и сверяет `engine_halted=1`, CAPS плюс динамические TIME_SYNC UTC/monotonic values с точными payload, сохранёнными `AgentService` данного процесса; он также сверяет synthetic ACK и shutdown timeout. Отдельный XCTest без ответных host frames детерминированно подтверждает no-HLT refusal. Для live process флаг evidence равен 4 (получен только valid CAPS); отдельный Rust fixture test с bad-CRC и invalid CAPS ожидает 7. Snapshot declaration остаётся только в `apps/vmhost/Sources/ODHostABI/include/VMHostABI.h`, а Rust entry point отказывает любой профиль кроме 32 и не принимает GPA/range, поэтому это не public diagnostic ABI и не arbitrary RAM read. Teardown counters подтверждают HELLO/TIME_SYNC_ACK/SHUTDOWN_ACK/DONE по 1 и channel release до session destroy. SHUTDOWN_ACK status 0 / DONE являются синтетическими wire-level ответами: fixture не вызывает OS shutdown API. TIME_SYNC status 2 и offset -250,000,000 ns тоже test data; OS clock не меняется. Профиль 8 и display golden не изменялись. Non-install regeneration fixture дал byte-identical `.bin`/`.img`, а committed manifest hashes/sizes source/linker/artifacts сверены. `python3 tools/check_layout.py` выявил только уже существующий unmapped root `.build`.

S11-23 принята после независимого Sol/high re-review в исходной freestanding границе: доказана цепочка guest code → COM2 device → session ABI → VMHost/production `AgentService` → control v2 events, включая terminal HLT в той же engine session до snapshot/release/destroy. Финальные проверки плана: `cargo test -p od-machine --offline --quiet` прошёл в изолированном `CARGO_TARGET_DIR` (основная группа 2 835 passed, 20 ignored; остальные unit/doctest groups passed); provenance fixture — passed; `check_layout.py` не прошёл исключительно из-за уже существующего unmapped root `.build`. Реальный гостевой OS agent, вызов OS shutdown/time-setting и совместимость ОС не проверены и не заявляются; это последующая работа S11-27/S11-28 и ISSUE-701, а не условие S11-23. profile8/display goldens не менялись.

### S11-24. Буфер обмена (текст): host-часть

**Bounded host/UI code slice reviewed PASS 2026-12-01 (gpt-6.1-sol/high).** Добавлен Control v2 wire contract для `SET_CLIPBOARD` kind 12 и события `CLIPBOARD_CHANGED` kind 69; нормативный формат guest agent v1 §5.5 не менялся. Host ↔ VMHost bridge отправляет только opt-in UTF-8 текст до 60 000 байт, VMHost ограничивает очередь одним in-flight значением плюс одним coalescing latest, а успешный ACK control kind 12 означает только приём в очередь. VMHost публикует guest-origin событие request_id 0 после валидного `CLIPBOARD_SET` и успешного `CLIPBOARD_ACK status=0`; гостевая запись и доставка ОС не подтверждаются. Повтор текста/generation и echo последнего host-origin значения подавляются; повтор последнего guest `CLIPBOARD_SET` seq replay-ит точный ACK/ERROR без повторного действия. UI опрашивает NSPasteboard каждые 500 мс только при opt-in, running машине и активном окне; превышение лимита вызывает одно bounded warning. `clipboard_sync=1` допускается только для профиля с test-only injected agent 1/4; глобальная launch refusal policy сохранена для обычных профилей.

**Проверки:** `swift test` targeted suites прошли: AgentService 32/32, ClipboardSync 7/7, ControlClientV2 36/36, ControlV2 11/11 и Lifecycle 22/22 (всего 108 passed, 0 failed). `python3 tests/system/vmhost_agent_service_smoke.py` прошёл 9 сценариев, включая clipboard roundtrip, разделение control queue ACK и guest ACK, capability loss и подавление echo. AgentService cache regression проверяет §3 retry того же `CLIPBOARD_SET` seq: точный ACK replay без повторного события или перезаписи нового host текста; неверный payload и nonzero status также replay-ятся. Все host smoke сценарии используют test injection без гостевой ОС. Предварительный XCTest benchmark того же `ClipboardSync` 500 ms Timer + NSPasteboard пути дал 0,00565–0,00592% одного ядра сверх no-timer baseline в трёх 30-секундных парах; measurement artifact не сохраняет PID/NI snapshot, а nested-sudo launch не является достаточным доказательством nice самого измеренного process. Значения считаются предварительными до повторения через проверенный UID-drop wrapper. Это proxy с `isActive=true`, не product window: реальная `NSApp.keyWindow`/MachineWindowCenter связь и guest delivery не измерены. Full S11-24 remains open pending signed foreground CPU/key-window gate; см. [ISSUE-728](../KNOWN_ISSUES.md#issue-728) и [CPU evidence](data/stage11/s11-24-clipboard-polling-cpu-2026-12-01.txt).

**Подготовка измерения (2026-12-01):** добавлен opt-in test-only режим подписанного приложения с отдельным `ClipboardSync` fixture и реальным `NSPasteboard.changeCount`. Текстовые read/write запрещены и подсчитываются; каждый реальный timer firing считается отдельно от проверок активности. Baseline/active идут в порядке BAABBA по 30 секунд с 3-секундным settle; CPU приложения определяется по user+system `getrusage` и monotonic wall. Утрата active/key window или running state защёлкивается уведомлениями, затем interval invalid; завершение требует шести допустимых интервалов и трёх пар. Production `pollOnce` не менялся. `ClipboardSyncTests` 10/10 и `swift build --package-path apps --product OpenDesktop` прошли; независимое Sol high re-review закрыло два P2. Signed запуск и CPU результат ещё не выполнены, поэтому вывод о foreground overhead отсутствует.

**Внешняя обвязка:** `tools/bench/clipboard_cpu_gate.py` сохраняет app `getrusage` пары, raw event trace, подписи и SHA-256 app/helper, проверяет UID обычного пользователя/NI −5 и PID generation на двенадцати границах (планируемый запуск — UID 501). Проверенная через `codesign --verify --strict`/`--deep` ad-hoc подпись записана как ad-hoc, без Developer ID доверия. PASS разрешён только после шести допустимых интервалов, завершения приложения, очистки группы и отсутствия app/helper поколения; задержанные снимки и signal cancellation дают failed evidence. `ps cputime` VMHost служит грубой диагностикой с записанным raw значением и его фактическим разрешением. Три P2 и несовместимость с ad-hoc подписью исправлены; narrow Sol high re-review PASS, 16 pure Python тестов прошли. Full main cancellation и подписанный foreground запуск остаются непроверенными до окончания S11-61 soak.

### S11-25. Drag-and-drop файлов: контракт и host-часть

_Не начата. Раздел заполняется вместе с задачей._

### S11-26. Общие папки: контракт и host-сервис с защитой корня

**Проект квоты/роста, 2026-11-30.** [ADR-0025](../decisions/ADR-0025-shared-folder-growth-quota.md) фиксирует выбранную владельцем per-share область бюджета будущей версии и перечисляет остальные решения владельца, без изменения v1 и runtime-подтверждения квот. HFS+ evidence ниже относится только к существующим host-тестам; S11-26 и ISSUE-656 остаются открытыми.

**HFS+ evidence, 2026-11-29.** На временном Journaled HFS+ с `fpathconf` case-sensitive=0 и case-preserving=1 существующие `shared_folders::tests` прошли: 38 passed, 0 failed, 1 ignored (opt-in benchmark). Внешний sentinel сохранил SHA-256, том успешно снят. `cargo fmt -p od-host -- --check` и `cargo check -p od-host --all-targets --offline` прошли. [Команды, конфигурация и raw output](data/stage11/s11-26-hfs-case-insensitive-2026-11-29.txt). AF_UNIX subcase условен при EPERM и не подтверждён захваченным выводом. Нативный `DT_UNKNOWN`, другие не-APFS и сетевые тома, guest integration и выбор владельца для case-sensitive тома остаются открытыми; это не приёмка S11-26.

Статус S11-26 в целом остаётся **не принят**. 2026-11-28 выполнен отдельный кодовый срез ISSUE-656(2): `stat` конечной записи, fallback-классификация `open_dir` и `unlink` используют `fstatat` относительно проверенного родительского дескриптора с `AT_SYMLINK_NOFOLLOW`, без открытия конечной записи. Версия ABI сверена с текущим macOS SDK 27.0 и закреплённым `libc 0.2.190`: `struct stat` 144 байта, align 8, проверенные offsets mode=4, ino=8, mtime=48, mtime_nsec=56, size=96, flags=116, gen=120; C-проверка сигнатуры `fstatat` скомпилирована. Регрессии покрывают mode-000 file, final symlink, FIFO/socket classification и ошибки промежуточного пути/выхода за корень. `cargo test -p od-host --offline --lib shared_folders::` — 27 passed, 0 failed; в тесте FIFO подтвердился, но AF_UNIX bind запрещён host-окружением (EPERM), поэтому socket subcase пропущен. `cargo fmt --all -- --check`, `cargo check -p od-host --all-targets --offline`, `python3 tools/check_layout.py` и проверка относительных ссылок изменённых документов — прошли; `git diff --check` — чисто. Независимое ревью ISSUE-656(2) прошло 2026-11-28; статус acceptance не меняется. Остальные ограничения ISSUE-656 остаются открытыми.

Дополнительный bounded-срез ISSUE-656(4), 2026-11-28: `readdir` теперь уточняет только `DT_UNKNOWN` через тот же `metadata_at` helper, пока `fdopendir`-дескриптор жив; `AT_SYMLINK_NOFOLLOW` сохраняет классификацию симлинка, ошибка или гонка удаления оставляет имя как `Other`. Для известных `d_type` метаданные не запрашиваются. Forced-unknown seam проверяет файл с mode `000`, каталог, симлинк на внешний объект, FIFO, сортировку/страницы, fallback при `ENOENT` и успешный metadata lookup при открытом directory descriptor. `cargo test -p od-host --offline --lib shared_folders::` — 29 passed, 0 failed. Non-APFS volume check остаётся открытым; это не меняет статус S11-26.

Дополнительный bounded-срез ISSUE-656(6), 2026-11-28: при `Read`/`Write`/`Truncate` конечная запись сначала проверяется через `metadata_at` (`fstatat` с `AT_SYMLINK_NOFOLLOW`); уже существующие симлинк, каталог, FIFO, socket/device получают соответствующий отказ до leaf `openat`. `CreateNew` сохраняет прямой атомарный `O_CREAT|O_EXCL` без exists-preflight. Проверка фактически открытого FD сохранена и остаётся авторитетной при гонке после предварительной проверки; truncate идёт только после подтверждения regular file. Реальный mode-000 FIFO, symlink, directory и synthetic FIFO/char/block/socket vectors проверяют отказ без вызова leaf opener; raced replacement regular→FIFO проверяет повторную классификацию FD и отсутствие truncate. Это не устраняет TOCTOU против конкурентного владельца host-каталога; такая подмена вне гарантии §9 контракта.

`cargo test -p od-host --offline shared_folders::tests --quiet` — 31 passed, 0 failed; `cargo check -p od-host --offline`, `cargo fmt -p od-host -- --check`, `python3 tools/check_layout.py` и `git diff --check` прошли. Полный `cargo test -p od-host --offline --quiet` завершился с 771 passed, 18 failed, 5 ignored; все failure names находятся в `nat::icmp`, `nat::udp`, `nat::tcp_tests` и `nat::loopback_bench`, то есть вне изменённых shared-folder файлов. На чистом detached baseline `5b4664f` целевой `nat::icmp::tests::echo_request_waits_exactly_5_seconds_then_is_forgotten` также упал при создании ICMP socket: `EPERM` / `PermissionDenied` (`crates/od-host/src/nat/icmp.rs:343`); baseline `shared_folders::tests` прошёл 29/29. Это подтверждает sandbox-ограничение для данного теста, но полный NAT baseline не запускался. Независимое ревью ISSUE-656(6) прошло 2026-11-28. S11-26 в целом остаётся **не принят**: вне этих bounded-срезов сохраняются открытые пункты ISSUE-656 и нет общего ABI/transport или guest-driver пути.

2026-11-29 выполнен bounded production-срез ISSUE-656(3): после общего public validation/path/enumeration/classification/error path `SharedFolder::readdir` выбирает страницу через `select_nth_unstable_by`, затем сортирует страницу по байтам. Test-only baseline сохраняет full-list sort и вызывает тот же общий `readdir_using`; нет runtime-флага, cache/snapshot, изменения протокола или production-изменения контракта. Каждый запрос перечитывает каталог; существующая семантика курсора сохраняет возможность дубликатов/пропусков после изменений между запросами.

Дополнительно добавлена real-FS регрессия лимита открытых файлов: при 64 действующих handles `CreateNew` на новый путь и `Truncate` sentinel отказывают без побочных эффектов; после освобождения слотов операции проходят, а `close_all` делает handles недействительными. Проверка `cargo test -p od-host --offline --lib --quiet open_limit_refusals_do_not_create_or_truncate_and_recover_after_close` прошла: 1 passed, 0 failed, 809 filtered out (2026-11-29). Это runtime-подтверждение только указанного теста; оно не меняет acceptance S11-26 и не закрывает остальные требования ISSUE-656.

Parity покрывает byte order, типы file/directory/symlink, skipped colon names, cursor/EOF, invalid page/path, traversal, missing/non-directory/symlink-directory paths, forced `DT_UNKNOWN` с no-follow, metadata-error fallback, отказ на 65 537 записях, page boundaries при 65 536 и mutation между page calls. Детерминированная common-helper fixture сравнивает `DT_UNKNOWN + ENOENT -> Other` в обоих selectors. Дополнительный тестовый reader делегирует реальному `readdir` до четырёх полученных non-dot имён, затем возвращает NULL с `errno=EIO`: enumeration выдаёт `Io(EIO)` без частичной страницы, closer подтверждает один вызов `closedir`, а следующая свежая публичная listing полна. Отдельный forced-`DT_UNKNOWN` seam удаляет точное имя `race-link` после копирования из `readdir` и перед настоящим `metadata_at`/`fstatat`; имя сохраняется как `Other`, selection и full-sort совпадают, symlink target остаётся целым. Host syscall failure, самостоятельно возникший в реальной библиотечной `readdir`, произвольная мутация во время enumeration и raw descriptor identity после возможного reuse не проверялись.

Release A/B: три fixture — 64 mixed entries, 4 096 files, 65 536 files; страницы 1/16/64 для малой и 4 096-entry fixture, cap только page64; одна страница и full traversal, кроме cap/page1 и cap/page16 full traversal. Пять process pairs, порядок `full_sort,page_select,page_select,full_sort,full_sort,page_select,page_select,full_sort,full_sort,page_select`; 140 raw data rows (14 cases × 2 × 5), 10 process records. Независимые процессы выполняли каждый полный matrix; external `ps` и in-test assertions подтвердили UID 501 / NI -5. Fingerprint, operation и entries-examined parity совпали в 70/70 paired cases.

Для 4 096 entries one-page paired median ratios (page-select/full-sort) составили 0.857 [0.619–1.050], 0.859 [0.852–0.929], 0.853 [0.827–0.913] для page 1/16/64; соответствующие full-traversal ratios — 0.860 [0.853–0.900], 0.865 [0.847–0.912], 0.879 [0.856–0.957]. Cap/page64 one-page: 38.231 → 32.659 ms, ratio 0.854 [0.801–0.892]; full traversal: 37.967 → 32.330 s, ratio 0.841 [0.833–0.874]. Для 64 mixed entries абсолютные измерения были около десятков микросекунд: page64 one-page 0.036 → 0.039 ms; full traversal 0.036 → 0.037 ms. Page16 one-page ratio 0.987 [0.934–1.709], full 0.992 [0.954–1.229]; p1 one-page spread crossed 1 broadly. Эти малые абсолютные колебания не дают надёжного заключения о малых списках. Результат поддерживает удержание узкого selection среза для больших immutable directories, но является предварительной whole-path latency оценкой: она включает enumeration/classification, алгоритм выбора/сортировки, clone/public-path setup и test harness; это не изолированный sort benchmark. Не утверждаются снижение памяти/syscalls, выигрыш для real-user/mutable directories или итоговое закрытие пункта.

Release build `cargo test -p od-host --release --offline --no-run` занял 30m09s; матрица — 498.8s. Host: macOS 26.7.1, Darwin 25.6.0, arm64; `system_profiler SPHardwareDataType` сообщил MacBook Pro `Mac15,11`, Apple M3 Max, 14 cores (10 performance/4 efficiency), 36 GB memory. Временный том `/dev/disk2s5`; тип файловой системы не установлен. Пиковую память и metadata syscall counts не измеряли. Raw artifacts, hashes и команды — [README](data/stage11/s11-26-readdir/README.md), [`release-ab.tsv`](data/stage11/s11-26-readdir/release-ab.tsv), [`processes-ab.tsv`](data/stage11/s11-26-readdir/processes-ab.tsv). `release-ab.tsv` SHA-256: `3efe8ec83b5795849d683b3130936e6c08f94f215f2615176c8cca2b707fc2a5`.

Focused `cargo test -p od-host --lib --offline shared_folders::tests` — 35 passed, 0 failed, 1 ignored. Release no-run build прошёл. `cargo check -p od-host --all-targets --offline`, `cargo fmt -p od-host -- --check`, `git diff --check` и проверка локальных Markdown-ссылок прошли после A/B правки; дополнительный пустой-directory parity case проверен targeted suite. S11-26 и ISSUE-656 остаются открытыми для остальных требований, включая квоту, `S11-29` операции и тесты на других файловых системах.

2026-11-29 выполнен bounded-срез ISSUE-656(7): vendored utf8proc 2.11.3 (архив SHA-256 `abfed50b6d4da51345713661370290f4f4747263ee73dc90356299dfc7990c78`, Unicode 17.0.0) реализует точный `GuestNameKeyV1` в `ODShared`. `BundleConfigCodec` и `ControlV2Configure` теперь проверяют уникальность `guest_name` через NFD/full-default-casefold key; исходные строки в plist и исходные байты control v2 не переписываются. Существующая проверка NFC/NFD имён дисков остаётся без изменения. Векторы покрывают `Data/data`, NFC/NFD, `Straße/STRASSE`, сигмы, различия `I/ı` и `A/Ａ`, invalid UTF-8/NUL и результат ключа длиннее 64 байт. `swift test --package-path apps --filter 'BundleConfigXCTests|ControlV2XCTests'` — 31 passed, 0 failed. S11-26 и ISSUE-656 остаются открытыми: квота/рост и остальные контрактные пункты не закрыты.
### S11-27. Гостевой агент Windows

_Не начата. Раздел заполняется вместе с задачей._

### S11-28. Гостевой агент Linux

_Не начата. Раздел заполняется вместе с задачей._

### S11-29. Гостевые драйверы общих папок и сквозной срез

_Не начата. Раздел заполняется вместе с задачей._

### S11-30. ADR-0008 и контракт сети

Статус: S11-30 принята как архитектурное решение и контракт 2026-12-01 в рамках поручения владельца исполнителю решать архитектурные вопросы. [ADR-0008](../decisions/ADR-0008-network-backend.md) фиксирует backend в `od-host`, вариант А — собственный ограниченный стек, запасной вариант Б только для TCP по критериям К1–К5, а также исходящий доступ к LAN/non-loopback host и запрет петли host. [Контракт сети](../specs/NETWORK.md) задаёт режимы, адресацию, лимиты L1–L19 и таблицу «что видит гость». Исходные коммиты `06d5f23`, `964b9d3`, «S11-30 review fixes 2» прошли ревью Opus high 2026-11-22; обновление решения прошло независимое ревью `gpt-6.1-sol/high` 2026-12-01: два minor (устаревшее условие отсутствия NIC и ссылка на уже закрытый вопрос) исправлены и повторно проверены, remaining замечаний нет. Позднее появились host-only NAT, trait, opt-in NIC и preliminary loopback measurement; их acceptance и работа гостя остаются отдельными открытыми задачами. Не проверены продуктовый NIC/NAT путь, поведение `getaddrinfo` и ICMP в итоговом VMHost, применимость запасного варианта Б и производительность в госте.

### S11-31a. Trait backend, очереди, разбор L2/L3 и устойчивость к мусору

**Статус:** принята 2026-12-01 после независимого ревью `gpt-6.1-sol/high` — только bounded host foundation. Этот срез подтверждает trait, ограниченные очереди, ARP/IPv4 classification и устойчивость парсера к мусору только на host-side тестах. Он не подтверждает NIC integration, живой цикл backend в VMHost или сеть гостя: цикл остаётся открытым по [ISSUE-665](../KNOWN_ISSUES.md#issue-665-nat-io-loop-not-wired). S11-31b (DHCP/DNS), S11-31c (UDP/ICMP) и S11-31d (TCP) сохраняют отдельные критерии приёмки; S11-32/33 остаются отдельной границей NIC и гостевого пути.

**Проверки:** `cargo test -p od-host --offline nat::tests::` — 53 passed, 0 failed; покрыты пределы L2/L3 очередей, ARP/IPv4 правила и контрольные суммы, все префиксы базовых кадров, все одиночные значения байта только для первых `min(frame.len(), 80)` позиций, 60 000 seeded mutation rounds и 20 000 кадров в garbage-stream accounting. Длины 0–1600 проверяются шестью вариантами на длину, включая пустой, `0xFF`, seeded garbage и иногда исправленные интересующие Ethernet поля. `cargo check --workspace --all-targets --offline` завершился успешно (warnings only). Первый обычный `cargo test -p od-host --offline` завершился 787 passed, 18 failed, 6 ignored: все 18 падений были socket/ICMP loopback сценариями с `Operation not permitted` в sandbox. Повторный запуск вне sandbox прошёл `od-host` lib suite (805 passed, 0 failed, 6 ignored, включая NAT), но полный package command завершился ошибкой позже в `tests/system/stage9_storage_kill.rs::killing_the_writer_process_at_every_mutating_call_leaves_old_or_new`: при import 30 ожидался SIGKILL (9), получен SIGABRT (6), см. [ISSUE-720](../KNOWN_ISSUES.md#issue-720). Поэтому полный `cargo test -p od-host --offline` пока не считается пройденным; это не дефект S11-31a и не меняет открытый product-loop статус.

### S11-31b. DHCP и DNS-пересылка

**Статус (2026-12-01):** частичная реализация, S11-31b не принята. В ограниченном NAT backend уже есть DHCP и DNS с системным резолвером; после независимого code review устранены два подтверждённых дефекта DNS. При первом опросе позже пятисекундного deadline запрос теперь возвращает SERVFAIL даже тогда, когда результат резолвера успел попасть в очередь. OPT в Answer/Authority отвергается FORMERR; отдельные тесты сохраняют проверку двух OPT в Additional и неверного расположения OPT.

**Проверено:** `cargo fmt --all -- --check`, 37/37 целевых `nat::dns_tests`, `cargo check -p od-host --all-targets --offline`, `git diff --check`. Тест позднего результата удерживает resolver, освобождает его до первого опроса после deadline и проверяет единственный SERVFAIL и освобождение слота. Полный `cargo test -p od-host --offline` не использован как доказательство этой задачи: известный несвязанный сбой Stage 9 и sandbox socket EPERM описаны отдельно. Продуктовый NIC/цикл доставки, VPN/scoped resolver и отсутствие сети здесь не проверялись; [ISSUE-671](../KNOWN_ISSUES.md#issue-671) остаётся открытой.

### S11-31c. UDP и ICMP echo

**Статус (2026-12-01):** частичная реализация, S11-31c не принята. `nat/udp.rs` содержит неблокирующий сокет на flow, лимит 64 flow, 120-секундный таймаут бездействия, пересылку ответов и ICMP-ошибок. `nat/icmp.rs` содержит синтетический echo шлюза/DNS и ограниченные внешние echo-запросы. Есть тесты синтетических кадров и loopback. Отчёт S11-31a фиксирует 805 passed, 0 failed, 6 ignored при запуске `od-host` lib suite вне sandbox, включая NAT; это прежний общий результат, не отдельная проверка S11-31c. В sandbox 18 socket/ICMP loopback тестов получили `Operation not permitted`, а полный package gate позже упал на несвязанном Stage 9 writer-kill test ([ISSUE-720](../KNOWN_ISSUES.md#issue-720)). В рамках этого аудита тесты не запускались. Продуктовый NIC/NAT путь, итоговые VMHost entitlements и внешняя сеть не подтверждены ([ISSUE-665](../KNOWN_ISSUES.md#issue-665-nat-io-loop-not-wired), [ISSUE-669](../KNOWN_ISSUES.md#issue-669), [ISSUE-670](../KNOWN_ISSUES.md#issue-670)).

### S11-31d. TCP

**Статус (2026-12-01):** частичная реализация, S11-31d не принята. В TCP backend исправлен порядок приёма: неприемлемый номер последовательности пустого ACK теперь проверяется до изменения состояния ACK/окна. Ранее старый SEG.SEQ мог подтвердить и удалить ожидающие host bytes, после чего RTO не повторял их; в SynReceived такой ACK мог завершить handshake. Два детерминированных regression test проверяют сохранение байтов/повторной передачи и отказ перехода SynReceived. Независимый Sol high review не нашёл P1/P2.

**Проверено:** `cargo fmt --all -- --check`, `cargo check -p od-host --offline`, оба новых regression test и FIN exception test; `git diff --check`. Широкий `nat::tcp_tests` запуск дал 42 pass и два отказа loopback socket с sandbox `Operation not permitted`; третий сбой FIN exception после правки проверен отдельным успешным повтором, вся группа заново не запускалась. Продуктовый цикл ввода-вывода, внешний TCP и гостевой путь не проверены ([ISSUE-665](../KNOWN_ISSUES.md#issue-665-nat-io-loop-not-wired), [ISSUE-666](../KNOWN_ISSUES.md#issue-666)).

### S11-31e. Измерение NAT на loopback

**Дата:** 2026-11-26. **Статус:** замер выполнен как **предварительный** (без NIC и гостя). Ревью Opus high выполнено, замечания по стенду исправлены; повторное ревью — пункты закрыты, три правки текста внесены; **не принято**.

**Как сделано.** Генератор кадров гостя и сценарии лежат в `crates/od-host/src/nat/loopback_bench.rs` под `cfg(all(test, unix))`: доступ к петле есть только в тестах (NETWORK.md §14 п. 4), в продукт ничего не попадает. Обвязка `tools/bench/nat_loopback_bench.py` собирает release-бинарь тестов, запускает его с nice −5 (значение проверяется изнутри процесса, иначе ошибка) и записывает fingerprint с sha256 бинаря и исходников. Каждая серия — 1 прогрев и 7 учтённых прогонов. Данные: [s11-31e-nat-loopback-2026-11-26.json](data/stage11/s11-31e-nat-loopback-2026-11-26.json) (66,5 KB). Стенд: Mac15,11, macOS 26.7.1, нагрузка host не контролировалась (load average 6,3–6,9).

**Числа (медианы):**
- **TCP, плотный цикл:** гость → host 1875 MB/s, host → гость 2647 MB/s. Гость → host в этом замере занижено примерно вдвое дефектом окна ([ISSUE-706](../KNOWN_ISSUES.md), исправлен 2026-11-26: после исправления гость → host равен host → гость — 65 028 байт за такт, 51,1 против 51,4 MB/s при такте 1,27 мс). Серия чувствительна к нагрузке: в первом, несохранённом прогоне при load average 3,6 было 2831 и 4528 MB/s.
- **TCP, `sleep(1 мс)` (такт 1,5 мс):** 22,0 и 43,1 MB/s. Это предел: половина окна и окно за период.
- **UDP гость → host:** медиана 509 MB/s, разброс 448…659 MB/s (stdev 16 %). В 2 из 7 прогонов доставлено только 85–86 %: потери равны дельте `netstat`, доставку ограничил буфер серверного сокета стенда, а не backend.
- **UDP host → гость, плотный цикл:** 372 MB/s, это нижняя граница — скорость задаёт сервер.
- **UDP host → гость, `sleep(1 мс)`:** доля потерь 0,899 (около 90 %; буфер сокета flow, подтверждено `netstat`). Если сервер дозировать до 15,2 MB/s, потерь нет.
- **RTT:** медианы 11–22 мкс, p99 16–29 мкс.
- **Холостой `run_at`:** 39 нс без flow; 545 нс при 1 TCP flow; 68,5 мкс при 128 TCP; 14,8 мкс при 64 UDP; 86,6 мкс при 128 TCP + 64 UDP (около 8,7 % ядра при периоде 1 мс).

**Лимиты (L\*):** счётчики `drop_tx_queue_full` и `drop_rx_queue_full` равны нулю. Наибольшее число кадров за такт — 45 при лимите L3 = 256. Стоимость опроса — около 535 нс на TCP flow и около 230 нс на UDP flow.

**Ревью** (Opus high): blocker нет. Подтверждён дефект окна TCP (ISSUE-706; исправлен позже отдельной правкой, ревью и повторное ревью без замечаний). Исправлено оформление: пометки искажённых серий, оговорки к сериям с периодом, fingerprint и способ воспроизведения, зависание сервера UDP, обязательный nice −5, суффикс `--only`, тексты.

**Проверки:** `cargo test -p od-host --lib nat::` — 183 пройдены, 1 ignored (сам замер); полный `cargo test -p od-host` — 917 пройдены, 0 упало.

### S11-32. Модель NIC, совместимая с Intel 82540EM

**Статус: partial S11-32 slice; bounded BAR2 code/spec review PASS 2026-12-01 (gpt-6.1-sol/high). Full S11-32 remains open.** The default board remains unchanged; BAR2 is present only with the opt-in NIC profile. This review does not imply guest-driver recognition or network delivery: those belong to S11-33, and no Linux or Windows guest run was performed.

**BAR2 slice.** PCI BAR2 at config offset `0x18` is an 8-byte I/O resource (`0xFFFF_FFF9` probe mask), assigned at port `0xC000` by the opt-in profile. Command.IO bit 0, a nonzero valid base, and no active BAR probe gate the dynamic exact `[base, base+7]` binding. BAR relocation removes the old alias; an overlap disables NIC decode while preserving the existing port owner. IOADDR at `+0` and IODATA at `+4` share BAR0 register state, preserving CTRL.RST and read-to-clear ICR semantics. IOADDR writes are DWORD-only; reads permit byte/word/dword and return the low subset; IODATA internal-register writes are DWORD-only and partial writes are ignored. Unsupported flash/undefined IOADDR ranges return an explicit device error. The board refreshes the NIC PIO binding at instruction boundaries; normal port access uses the bus's sorted binding list.

**Intel source and limit.** Intel *PCI/PCI-X Family of Gigabit Ethernet Controllers Software Developer's Manual*, document 317453-006, revision 4.0, March 2009: §4.1/Table 4-2 pp.73–74 describe the 8-byte BAR resource; §4.1/Table 4-3 p.77 defines Command.IO bit 0 (Table 4-4 p.78 is PCI Status); §13.2.2 pp.217–219 describes IOADDR/IODATA and also says an allocated I/O BAR opens a 32-byte window. The implementation follows the BAR resource size and decodes only `[base,base+7]`; offsets 8–31 remain unmapped. This is a bounded reset-path slice, not full chip-aperture equivalence.

**Проверки** (macOS arm64): `cargo test -p od-machine --lib nic_e1000::tests --offline` — 59 passed; `cargo test -p od-machine --lib firmware_board::tests::nic_board --offline` — 18 passed; `cargo check -p od-machine --all-targets --offline` — passed.

**Оставшееся:** full S11-32 NIC behavior, including interrupt/NAT path, TX context/checksum/TSO, IFCS=0, snapshot integration and full I/O aperture reconciliation; Linux/Windows guest evidence remains in S11-33. См. [NIC_DEVICE.md](../specs/NIC_DEVICE.md) и [ISSUE-674](../KNOWN_ISSUES.md).

### S11-33. Сквозной сетевой срез с Linux

_Не начата. Раздел заполняется вместе с задачей._

### S11-34. Измерения сети с гостем

_Не начата. Раздел заполняется вместе с задачей._

### S11-40. Класс аудиоустройства, правка платы и контракт

**Статус: открыта, не принята.** Owner decision от 2026-11-26 выбрал Intel HDA-compatible PCI `8086:2668`; строка «Звук» уже есть в `VIRTUAL_BOARD.md`, но `FirmwareBoardConfig::audio` выключено по умолчанию и включается только opt-in. Контракт обновлён в [AUDIO_DEVICE.md](../specs/AUDIO_DEVICE.md): указаны нормативные LPIB sequence по Intel HDA 1.0a, BCIS отдельно от отложенной model IOC обработки, единая фаза передачи 480-frame блока/10 ms, flush/reset и 40-ms priming latency. §8 сохраняет дату прежней проверки и помечен историческим.

Windows driver inventory в документе подтверждает INF в Windows образе. Linux evidence дополнено 2026-11-27 по подтверждённым результатам статического audit: [AUDIO_DEVICE.md §1.1](../specs/AUDIO_DEVICE.md#11-частичное-статическое-linux-evidence-s11-40-2026-11-27) фиксирует immutable Linux `v7.0` commit `028ef9c96e96197026887c0f092424679298aae8` (annotated tag object `3131ff5a117498bb4b9db3a238bb311cbf8383ce`). Подтверждены `HDA_ICH6 = 0x2668`, PCI binding `AZX_DRIVER_ICH | AZX_DCAPS_INTEL_ICH`, ICH caps `OLD_SSYNC | NO_ALIGN_BUFSIZE`, очистка TCSEL bits 0–2 при отсутствии `NO_TCSEL` и fallback auto position path на LPIB при недопустимом position-buffer значении. Это source-level controller audit, не guest-run и не подтверждение совместимости кодека/ISS = 0.

#### Local artifact inventory (2026-11-29)

**Evidence root:** `/Users/senya/projects/open_desktop` — primary checkout, outside the `stage11` worktree. All `work/...` paths in this inventory are relative to that root; the artifacts are local ignored files and are not part of this documentation change.

Повторная read-only проверка локальных артефактов: `work/stage4/linux-7.0.0-38.38/STAGED.json` (SHA-256 `6e7a5bd4e0bfe300004a50b61f29ad7bd1fcc08a736db0aaf4fa556d6f6f5c30`) ссылается на `docs/reports/data/stage4/s4-00a-source-audit-2026-11-05.json` (SHA-256 `fffaa5e0f3e0e667c6baf409c4d178f060d72cdd3cafd80015f17cef5b0eeb52`) и сообщает `authenticated: false`; все 10 из 10 staged-файлов имеют совпадающие ожидаемые/фактические SHA-256. Ключевые локальные файлы: `work/stage4/linux-7.0.0-38.38/linux-image-7.0.0-38-generic_7.0.0-38.38_amd64.deb` — `f268d635efaa2e19a18e12813ffdbc2e32db2390cf67d4416abd59292975e7aa`; `.../source/linux-source-7.0.0_7.0.0-38.38_all.deb` — `997a13a0c7fd0172a93b0c1ae9a4ffc7d3cbbf91d2fdd91d85334193580687de`; `.../source/linux-source-7.0.0.tar.bz2` — `1610ed026817da29c6be30c2d9c639287ea472d5b805a1f23e2d576be6be6222`; `.../source/extracted/config` — `6cb18717c6914d4947489eedf8cb69ac23db3faa8ef9b9f563ff02c346dcd32d`. Config побайтно совпадает с `./usr/lib/linux/7.0.0-38-generic/config` внутри `work/vms/s2-00-ubuntu-26.04.1/buildinfo-data.tar` (архив SHA-256 `c80fda30cff4ad5b148c8e7fc5246468db458ee797de05484e7159985a7d83e6`). В том же архиве `./usr/share/doc/linux-buildinfo-7.0.0-38-generic/copyright` имеет SHA-256 `4ab34baa23c94237ffef144c80348b982d2d8e814c46b3a6a3538a706ef26114`. Controller source `linux-source-7.0.0/sound/hda/controllers/intel.c` в staged tar имеет SHA-256 `5a7afc7bf59329c37713416ee3b4ba4348070a27c74c663e2ac10531c61e0149` и побайтно совпал с ранее аудированной копией. Это проверка содержимого локальных файлов, не проверка подписи, repository chain или связи source/config с binary.

Для кандидата `ubuntu-26.04.1-live-server-amd64.iso` [SUPPORT_MATRIX.md](../specs/SUPPORT_MATRIX.md#частичная-проверка-linux-baseline-для-s11-40-2026-11-27) записывает publisher reference SHA-256 `cc8a95cde20f6ced61a322420de00f10cc3c90ced545daa46cb9c1a117f1d927` и опубликованный filelist `linux-modules-7.0.0-38-generic`, где перечислены `snd-hda-intel.ko.zst` и HDA core modules. Подпись publisher metadata в этом повторном аудите не проверялась. В обследованных каталогах основного checkout `/Users/senya/projects/open_desktop/work/` и `/Users/senya/projects/open_desktop/iso/` отсутствуют выбранный ISO, пакет `linux-modules-7.0.0-38-generic` и `.ko`; ISO bytes, модуль и его включение в образ не подтверждены. `STAGED.json` отдельно перечисляет отсутствующие подписанные `dsc`/orig/diff, signed `Sources`/`InRelease` и authenticated source-to-binary mapping; поэтому exact local source `.deb`, tar и config не создают доказательство, что они породили выбранный binary. Следующий шаг — получить локальный ISO и exact modules package, проверить их publisher hashes/inclusion и восстановить authenticated source-to-binary provenance. S5-07 и S11-40 остаются blocked/unaccepted и open/not accepted соответственно; предыдущие отдельные boot-наблюдения из SUPPORT_MATRIX не расширяются этим evidence.

S11-42/ISSUE-703 остаётся открытой для guest driver behavior и различия нормативной LPIB последовательности от текущей модели; принятие S11-40 не закрывает runtime-проверки гостя.

### S11-41. Host backend звука с offline-проверкой

_Не начата. Раздел заполняется вместе с задачей._

### S11-42. Модель аудиоустройства

**Дата:** 2026-11-26. **Статус:** реализовано и проверено unit-тестами и тестами платы без ОС; ревью пройдено; **не принято** — класс и PCI ID ждут подтверждения владельца, распознавание драйверами и звук в госте не проверялись (S11-43, blocked до ОС).

**Что сделано.** Собственная модель PCI-контроллера, совместимого с Intel High Definition Audio, по Intel HDA Specification Revision 1.0a (June 17, 2010). Код: `crates/od-machine/src/audio_hda.rs` и подмодули `regs`, `codec`, `stream`, `irq_source`; trait `AudioSink` — `crates/od-machine/src/audio_sink.rs`.
- **Контроллер.** Регистры со значениями сброса; CRST; WALLCLK 24 МГц от виртуального времени; CORB/RIRB на 256 записей; Immediate Command.
- **Поток.** Один выходной поток. BDL до 256 записей с проверкой лимитов. LPIB и буфер позиций DMA считаются по виртуальному времени и не обгоняют выбранные данные. Выборка в `AudioSink` блоками по 10 мс. BCIS/IOC по позиции линии. DESE при плохом дескрипторе или чтении вне RAM. Формат только 48 кГц/16 бит/стерео.
- **Кодек.** Адрес 0, узлы 0/1/2/3 по контракту.
- **Прерывания.** INTx на GSI 19: вход IOAPIC INTIN19 подключается только при `audio`, по образцу `com2_wired`.

Размещение: PCI `8086:2668` (ICH6 HDA), `00:07.0`, 64-битный BAR0 `[0xFC00_C000, 0xFC01_0000)`. Плата получает устройство только opt-in: `FirmwareBoardConfig::audio`, по умолчанию `false`; опция требует `pci_ecam` и отвергается с `linux_profile`. Без опции плата, handoff и хеш ACPI-манифеста прежние (golden-тест зелёный). В `od-host` trait реализует `AudioProducer` из S11-41.

Значения §9, сверка со спецификацией и отклонения модели — [AUDIO_DEVICE.md](../specs/AUDIO_DEVICE.md) §9, §11. API — MACHINE_CONTRACT.md, раздел «S11-42». Окно BAR — FIRMWARE_BOOT.md.

**Проверки** (M3 Max, macOS 26.7.1):
- `cargo fmt --check`, `cargo check -p od-machine --all-targets` — ок.
- `cargo test -p od-machine --lib audio` — 64 пройдены (49 модели, 12 платы, 3 IOAPIC).
- `firmware_board::tests::` — 205 пройдены; `io_apic` — 59; `apic` — 243; `local_apic` — 81; `golden` — 3; `nic` — 90; `xhci` — 436; `paged_probe` — 15.
- `cargo test -p od-host --lib audio_output` — 12 пройдены, 2 ignored.
- Полный прогон `od-machine` не выполнялся.

**Ревью** (Claude Opus, high). Первое ревью blocker не нашло. Исправлены 2 major:
- гость мог заставить плату исполнять кванты по одной инструкции (RUN без BME);
- пробуждение по IOC выпускало CPU из HLT без прерывания.

Исправлены 5 minor: ложный BCIS после стопа, лишние пробуждения при замаскированной линии, гейт INTIN19, Status.Interrupt Status без маски INTx Disable, документы.

Повторное ревью: пункты закрыты. Оно нашло предел платы, общий с NIC и xHCI: на допустимой плате с `audio` IOAPIC-цепочки нет, прерывания и срез квантов не исполняются. Предел записан в AUDIO_DEVICE.md §11.5 и [ISSUE-702](../KNOWN_ISSUES.md). Порядок `service` в ветке `previous_halt` исправлен.

**Не проверено и не сделано:**
- драйверы Windows и Linux, звук в госте;
- доставка GSI 19 на плате (ISSUE-702);
- `_PRT`/`_CRS` в ACPI;
- снимок состояния (ISSUE-704);
- подключение к VMHost (ISSUE-705);
- производительность обслуживания (замеров нет);
- PCI ID и поведение драйверов (ISSUE-703).


**ISSUE-702 (2026-11-26, после S11-42).** Путь прерываний opt-in PCI-функций (HDA — GSI 19, NIC — 18, xHCI — 17) исполняется на ОС-профиле платы из ROM: `linux_profile` и Windows-вариант объединённого цикла. Опции `audio`, `nic` и `xhci` разрешены с `linux_profile`. Linux direct, параллельные циклы и Linux-вариант unified (8259) их отвергают.

Прошивка описывает найденные в ECAM функции в `PCI0._CRS` и `_PRT`, handoff при этом не меняется. Сборка прошивки теперь отвергает `REP MOVSD`: эту регрессию первой версии нашёл тест на настоящем ROM.

Проверки:
- Сквозные тесты на плате: IOC → INTIN19 → вектор с пробуждением из HLT, срез кванта, NIC → INTIN18, xHCI → INTIN17.
- ROM-тест DSDT.
- Прошивка: 409 тестов.

Ревью и повторное ревью (Opus high): блокеров и major нет. Остатки — [ISSUE-707](../KNOWN_ISSUES.md).
### S11-43. Сквозной аудиосрез

_Не начата. Раздел заполняется вместе с задачей._

### S11-50. Scope интеграции гостевых окон

_Не начата. Раздел заполняется вместе с задачей._

### S11-51. Scope USB-классов и печати

**Статус (2026-11-06): не принят.** Scope написан: [`docs/specs/USB_PRINT_SCOPE.md`](../specs/USB_PRINT_SCOPE.md). Кода нет (по плану). Исполнитель не принимает свой документ; подтверждения владельца нет.

- **Рекомендации (не решения):** в v0.1 USB-классов сверх HID нет (HID уже в плате); путь печати A — IPP на принт-сервер host (CUPS) по сети, если владелец подтвердит сетевой стек и доступ гостя к CUPS. Путь B (USB-принтер) не рекомендуется. Путь C («печать в файл» через общую папку, S11-26/S11-29) — только как проверочный путь гостевой части.
- **Первое ревью** (Opus, medium): 10 замечаний, 5 major. Исправлено в документе: номера задач (S11-25 — drag-and-drop, общие папки — S11-26, гостевой драйвер — S11-29); разделы роадмапа; выбор пути A подан как решение; статус «принят» у исполнителя; зависимость пути A от доступа гостя к CUPS на host (порт 631, общий доступ к принтерам в macOS выключен по умолчанию) не описана; «S11-31e» как NAT (это только замер); причина для passthrough и IOMMU; «ноль» для классов при включённом HID; ссылка на S10 без номера; IPP без RFC 8010 и PWG.
- **Открытые вопросы владельцу:** (1) подтвердить отсутствие USB-классов сверх HID; (2) подтвердить путь A и зависимость от сетевого стека (ADR-0008, S11-30); (3) нужен ли путь C как проверочный; (4) как гость достигает CUPS на host (адрес, порт, общий доступ к принтерам) — не покрыто S11-31a…d.
- **Ограничение:** внешние спецификации (USB-IF, RFC 8010/8011, PWG IPP Everywhere) названы по памяти, ссылки не сверялись с первоисточником.
- **Второе ревью** (Opus, medium): все 10 замечаний первого ревью исправлены; новых major нет; ревьюер принимает документ как текст, при этом статус «принят» остаётся за ответами владельца на вопросы §6.

### S11-60. Полный пользовательский сценарий

**Статус: не выполнена (2026-11-06). Подготовлено, не пройдено.**

- **Что подготовлено.** Interim-сценарий — чеклист из 8 шагов в [`DESKTOP_APP.md`, раздел 2](../testing/DESKTOP_APP.md): создание через мастер, запуск, окно, пауза, продолжение, остановка, удаление с подтверждением, выход из приложения. Чеклист ссылается на test-only профиль без гостя.
- **Что не выполнено.** Чеклист должен пройти человек на основном host дважды в разные дни с приложенными скриншотами (план S11-60, «Проверить»). Исполнитель этого не сделал и не может: нет доступа к записи экрана и assistive access (зафиксировано в S11-06b, S11-08, S11-10), и два прохода в разные дни одним сеансом не выполнить.
- **Что не доказывает CLI-проверка.** `odctl` и `odctl_lifecycle_smoke.py` проходят на чистом checkout (S11-62, раздел 8), но это не шаги UI и не закрывают пункт «ни одного шага через терминал».
- **Финальный критерий roadmap** («полный рабочий сценарий без диагностических команд») остаётся blocked: установка из ISO, запуск приложения из матрицы поддержки, сеть, буфер обмена, звук — это этапы 5, 7, 8 и S9-06.
- **Что нужно, чтобы закрыть:** пользователь проходит чеклист §2 дважды в разные дни, прикладывает скриншоты и текст событий (формат записан в `DESKTOP_APP.md`, раздел 2).

### S11-61. Длительный прогон приложения

**Статус:** два исторических часовых RSS прогона выполнены (2026-11-06); задача **не принята**. Старый RSS критерий по «начало и конец» не является доказательством утечки или её отсутствия (+22.21 % и −23.5 % в двух прогонах). 2026-12-01 подготовлен новый app-owned `phys_footprint` test-only harness, но текущий locked GUI session блокирует active/key-window gate ([ISSUE-729](../KNOWN_ISSUES.md#issue-729)). Полного scored artifact нет; готовность и отсутствие утечки не заявляются.

**Команды:** прежний A/B runner: `python3 tools/bench/desktop_soak.py --duration-minutes 60 --configuration release`; app-owned companion для scored части: `sudo -n /usr/bin/nice -n -5 /usr/bin/python3 tools/bench/desktop_app_soak.py --drop-to-user "$SOAK_USER" --duration-minutes 60` (укажите обычную учётную запись в `SOAK_USER`; нужны signed release bundle и `odctl`). Full gate требует оба runner одновременно; synthetic 130-sample JSON size check не заменяет full artifact.

**Поправка 2026-12-01 — частичная подготовка, не приёмка.** Прежний A/B runner сохранён без изменений. `OpenDesktop.app` получил opt-in `--desktop-soak-test <event-log> <minutes>` режим, который открывает выбранную машину через `selected.start()`, наблюдает реальный accepted frame и выбранное active/key machine window, симулирует bounded host events, делает STOP/reap. `tools/bench/desktop_app_soak.py` использует точный `footprint --pid --format bytes` parser (ровно одно положительное `phys_footprint: N B`), PID/starttime/UID/NI bracket, 5-minute warm-up, 30-second sample interval и 60-minute scoring по медианам первых/последних 10 минут в settled running phase. Его score gate — `E−B <= max(8 MiB, 5%×B)`. Полный combined run ещё не проходил; никакой результат по leak/threshold не получен.

**Подтверждённые проверки частичного harness.** `python3 -m py_compile tools/bench/desktop_soak.py tools/bench/desktop_app_soak.py` прошёл; синтетические positive/negative sleep→systemSleep pause→wake→running проверки и P3 process-group/CLI provenance parser прошли. Release `swift build -c release --product OpenDesktop` прошёл; `python3 tools/build/build_app_bundle.py --configuration release --skip-build` и `codesign --verify --strict --deep` для app/helper прошли. Проверенный `footprint` preflight выполнялся обычным UID 501, `NI=-5`; финальная signed startup probe также видела app и VMHost как UID 501, `NI=-5`, app PID 66030 и VMHost PID 66033, accepted frame count=1. Отдельно записанная геометрия NSWindow: width 800, height 628; это размер окна, не размер accepted guest/display frame. App window был visible/onActiveSpace/canBecomeKey, но app-active и exact machine-key оставались false, поэтому probe не дала `ready` или footprint samples. На момент probe `CGSessionCopyCurrentDictionary` вернул `CGSSessionScreenIsLocked=1`, `kCGSSessionOnConsoleKey=1`; `NSWorkspace.frontmostApplication` был `loginwindow` PID 397. Controlled TERM остановил машину, app/VMHost были reaped, process group осталась пустой. Два предыдущих шестиминутных smoke также были неуспешны: один из-за STOP schedule collision, другой из-за sampler boundary; оба не дали scored evidence. 6.5-минутный smoke и полный run не запускались.

**Ограничения.** App-owned smoke остаётся test-only: без гостя и диска. На момент startup probe GUI session была заблокирована; `NSApp` active/key gate не ослаблялся. Synthetic 130+ sample JSON из двух metric series и score fields был независимо проверен как 7,388 bytes; полный metadata-inclusive artifact ещё не получен, поэтому это не подтверждает лимит для full run. После разблокировки нужен повтор signed startup smoke, затем combined 65-minute run с сохранением A/B gates прежнего runner. До этого S11-61 остаётся открытой и **не принятой**.

**Что делал прогон.** Профиль `display-test-pattern`, 256 MiB, test-only, без гостя и без диска. Три машины создаются через `odctl create` во временной библиотеке (`HOME` и `CFFIXED_USER_HOME` временные): две soak-машины A и B и третья `soak-app` только для приложения. Каждую soak-машину держит сессия control v2; `odctl run` не использовался, потому что его сценарий фиксирован и процесс заканчивается вместе со сценарием. Каждые 5 минут — PAUSE, 2 с, RESUME по очереди на A и B. Каждые 15 минут — STOP одной машины (код 0), затем новый `od-vmhost`, CONFIGURE, START. Приложение одно долгоживущее на весь прогон (`--open soak-app --simulate-host-event memory`). События sleep, wake, screens, low-space, memory поочерёдно запускают короткоживущие экземпляры приложения по 3 с. Это симуляция обработчиков через `--simulate-host-event`, не сон Mac, не реальные экраны, место и память. Скрипт запущен под `caffeinate -i`.

**Проверочные раунды.** Для окон «первые и последние 10 минут» расписания дают мало образцов, поэтому добавлены проверочные раунды (`source = probe`): 20 PAUSE/RESUME и 6 STOP/START. Они посчитаны отдельно от расписания и записаны в JSON.

**Прогоны.**

| Прогон | Скрипт | Итог по критериям | RSS приложения, начало → конец | Ряд замеров приложения (61 точка) | Макс. рост VMHost за поколение |
|---|---|---|---|---|---|
| run1 | до правок ревью | «RSS приложения» не пройдено: +22.21 % | 97968 → 119728 KiB | 67904–139920 KiB, медиана 122064 | 2.22 % |
| run2 | после правок ревью | все критерии выполнено, RSS приложения −23.5 % | 98320 → 75216 KiB | 74800–98576 KiB, медиана 75232 | 0.44 % |

Ряды замеров взяты из лога прогона; лог лежит во временном каталоге и в репозиторий не вошёл. Файлы: `docs/reports/data/stage11/s11-61-soak-2026-11-06-run1-prefix.json` (run1) и `docs/reports/data/stage11/s11-61-soak-2026-11-06.json` (run2).

**Результаты run2 по критериям.** Зависаний 0 (204 команды, 204 ответа; 120 проверок QUERY совпали с событиями). Переходов вне таблицы 0, событий без команды 0. Нераспознанных кадров 0, строк stderr у VMHost и приложения 0. VMHost с кодом не 0: 0; принудительных завершений (SIGKILL): 0; ошибок при остановке: 0; оставшихся `od-vmhost`: нет. Реальные каталоги пользователя не появились. Циклы: pause/resume 11 по расписанию и 20 проверочных; stop/start 3 и 6; симулированные события sleep 3, wake 3, screens 2, low-space 2, memory 3.

**Задержки, run2 (медианы, мс; первые → последние 10 минут).** PAUSE → paused 0.136 → 0.085 (n 11 → 12); RESUME → running 0.137 → 0.134 (n 11 → 12); STOP → stopped 0.074 → 0.113 (n 3 → 3); START → running 2.573 → 2.293 (n 5 → 3, START входит в «extra»). Порога для задержек нет; отношения записаны как наблюдение, а не как критерий. Вывода «быстрее» или «медленнее» по ним делать нельзя. Задержки run1 (файл run1-prefix): PAUSE 0.133 → 0.105, RESUME 0.164 → 0.088, STOP 0.117 → 0.143, START 2.111 → 2.032 мс.

**Почему RSS по `ps` не годится как мера утечки.**
- Ряд RSS приложения за один прогон колеблется примерно от 68 до 140 MiB (run1) и от 75 до 99 MiB (run2). Значения «начало» и «конец» попадают в разные фазы этого колебания, поэтому знак и величина изменения определяются моментом замера.
- RSS VMHost по `ps` у «спящих» процессов падает примерно с 43 MiB до 5.8 MiB за 5–20 минут жизни (вероятно, сжатие страниц macOS; гипотеза не проверена). Поэтому «рост VMHost ≤ 10 %» формально выполняется и при отрицательных значениях, что не говорит об освобождении памяти процессом.
- Нужна другая мера: `phys_footprint` (`footprint -p <pid>` или `top -stats mem`), со множеством замеров внутри прогона, а не только в двух точках.

**Ревью скрипта.** Раунд 1 (Opus, medium): четыре major — принудительные завершения и ошибки остановки не влияли на вердикт, проверка сирот шла после очистки, «не оценено» не мешало `passed = true`, SIGTERM не запускал `finally`. Все четыре исправлены. Проверки исправлений: короткий прогон на 2 минуты проходит по всем критериям; SIGTERM в середине прогона даёт код 1, процессов и временного каталога не остаётся. Независимого повторного ревью исправлений не было; оно входит в S11-62.

**Не исправлено (minor из ревью).** `percent_growth` при нулевом первом значении даёт 0; STATE_CHANGED с чужим ID считается нераспознанным, а не событием без команды; таймаут `recv` может вдвое превысить заявленный; холодный START попадает в первое окно задержек; мёртвый код `force_wait` и `Machine.last_command`.

**Не проверено.** Настоящий сон Mac и пробуждение; реальная смена дисплеев; настоящее давление памяти и нехватка места; окно машины и окно приложения глазами; PAUSE/RESUME на работающей машине приложения (приложение без окна не запускает машину, поэтому `soak-app` всё время `stopped`, а обработчики sleep/wake/low-space проверены без машины приложения); гость (ОС, агент, сеть). Условия не контролировались: обычная интерактивная сессия; свободное место 63.5 → 58.4 GiB (run1).

**Решения владельца.** (1) Заменить метрику RSS на `phys_footprint` с несколькими замерами внутри прогона и провести новый прогон; (2) решить, какой порог принимать, и подтвердить, что гипотеза 10 % не является критерием до замера; (3) решить, нужен ли приложению окно или отдельный тестовый режим, чтобы проверять PAUSE/RESUME при симулированных событиях на работающей машине приложения.


### S11-62. Промежуточное ревью и приёмка gates G1–G3

**Поправка статуса (2026-11-27):** сведения ниже фиксируют ревью на 2026-11-06. Решение (б) ADR-0006, тогда отмеченное как неподтверждённый blocker G1, владелец подтвердил 2026-11-07. Это снимает только owner-decision blocker; G1 остаётся не принятым из-за расхождений плана и спецификации и непроверенных runtime-свойств `SCM_RIGHTS`/TCC. Lock реализован в VMHost как Swift `BundleLock` поверх `open`/`flock`, без C ABI в `od-host`; план S11-04 и VM_BUNDLE §11 п. 12 синхронизированы с этой реализацией. Сохраняются требования flock/open semantics; непроверенные гонки и поведение иных файловых систем не объявляются закрытыми. Остальные исторические замечания и результаты ревью не меняются.

**Статус:** ревью выполнено 2026-11-06 (Claude Opus, high, только чтение, HEAD `d769a5b`). Гейты: **G1 — не принят; G2 — не принят; G3 — принят частично.** G4–G6 не оценивались и не приняты. Этап 11 не принят.

**Проверка одной командой.** Команда из [`DESKTOP_APP.md`, раздел 8](../testing/DESKTOP_APP.md#8-одна-команда-проверки-гейтов-g1g3-s11-62) запущена на чистом клоне коммита `d769a5b`: `CHAIN_EXIT=0`, протокол control v2 — все группы `ok`, `desktop_lifecycle_smoke.py` — 5 из 5 повторов, `odctl_lifecycle_smoke.py` — `ok`. Первый запуск на клоне упал на линковке `od-vmhost` (`swift build` ищет debug-библиотеку, которую bundle не собирает); добавлен шаг `cargo build -p od-host --offline`.

**G1 — контракты оболочки: не принят.**
- *Blocker.* Решение (б) ADR-0006 не подтверждено владельцем (`ADR-0006…md:4,82`). По самой спецификации `ATTACH_RESOURCE` (§8) не принят без этого подтверждения (`CONTROL_PROTOCOL_V2.md:303`); план §8 относит такое к blocker. Из-за этого `Library.plist` хранит путь, а не bookmark (S11-06a).
- *Major.* Расхождения план ↔ спецификация не закрыты, хотя §13 п. 1, 2, 19, 21 требуют исправить план: `STAGE_11.md:317` и `:331` (`SHUTDOWN` без агента — `unsupported_no_agent`), `:329` (`busy` и ответ по спецификации на неверную версию).
- *Major, историческое замечание ревью 2026-11-06.* Lock — Swift-обёртка над `open`/`flock` (`BundleLock.swift:7`); на дату ревью план §4.1 требовал «эксклюзивное открытие `od-host`». Поправка от 2026-11-27 выше: план и VM_BUNDLE §11 п. 12 приведены к фактической реализации; это замечание закрыто документально, без заявления о полном тестировании lock.
- *Minor.* Устаревшие строки «в коде нет» в `CONTROL_PROTOCOL_V2.md:3` и `VM_BUNDLE.md:3`; `ADR-0006:28,73` называет `SCM_RIGHTS` гипотезой, хотя smoke `scenario_attach` проверяет тип и режим через `fstat`/`fcntl` (TCC не проверен); толкование «запрос в полёте» только в `apps/vmhost/README.md`, в спецификации §5 его нет.

**G2 — приложение и lifecycle: не принят.**
- *Blocker.* Ручной чеклист UI не выполнен: нет доступа к записи экрана и assistive access. Окно машины, мастер, диалоги и лист выхода никто не видел, скриншотов нет. Запрет «диалогов с кодами» проверен только unit-тестом заголовков. План требует чеклист в S11-06, S11-08, S11-10 и S11-11.
- *Major.* S11-05c и S11-14 — реализованы, но ревью подпрограммой не проводилось (так записано в их разделах отчёта); по §6 плана такие задачи не считаются принятыми зависимостями.
- *Major.* Шаги VMHost в мастере не ограничены таймаутом, кнопки «Прервать» нет (S11-08 (в)).
- *Major.* Текст «Машина создана и добавлена в список» показывается без проверки результата `library.open` (`CreateMachineWizard.swift:224,294`).
- *Major на момент ревью.* `logs/vmhost.log` никто не пишет: «Показать лог» отвечает «журнал не ведётся». Request ID тогда не передавался в подробности отказов; ограниченное исправление описано в разделе S11-09 выше.
- *Minor.* Режим сборки bundle в фингерпринте записан как объявленный, не проверенный; `odctl` в замерах собран в debug; тест полноты каталога ошибок делает `XCTSkip`, если файла спецификации нет (`ErrorCatalogTests.swift:86`).

**G3 — поведение на host: принят частично.**
- *Принято с замечаниями:* S11-13 `odctl` — работает через общий `ControlClientV2` из `ODShared`, без сокетов, `listen` и демона; `unsupported_durability` выдаётся до запуска VMHost (`RunCommand.swift:116-122`). S11-12 в коде — обработчики меняют состояние машины: `PAUSE` с причиной `system_sleep` и `disk_space`, `RESUME` с `system_wake` только для паузы, поставленной на время сна (`MachineController.swift:438-521`); VMHost принимает и отвергает причины по §6.8, это проверено smoke (`vmhost_control_v2_lifecycle_smoke.py:365,384`).
- *Не принято:* S11-61 — критерий RSS не выполнен, метрика признана ненадёжной; машина приложения `soak-app` всё время `stopped`, поэтому симулированные sleep/wake/low-space не действовали на работающей машине приложения, и устойчивость самого приложения за час не показана. Это blocker по G3.
- *Major.* Сон, смена мониторов и давление памяти на железе не проверялись; обработчики проверены unit-тестами с поддельной сессией.
- *Major.* Машина в `starting` в момент сна пропускается молча (`MachineController.swift:442`) и может оказаться `running`, не получив паузу; в README это не записано.
- *Minor.* Отказ `PAUSE` не пишется в лог (план S11-12 п. 1); `odctl create` не проверяет свободное место и не откатывается при ошибке; smoke `odctl` прогнан 3 + 1 раз вместо 5; занятость машины именно приложением не проверена.

**Проверено ревьюером без находок.** `Lifecycle.swift` против §7.2: `STOP` из `stopped` отвечает `ACK` без `STATE_CHANGED`; проверки `PAUSE`/`RESUME` по состоянию и причине; ненулевой operation ID отвечается до проверки состояния; кольцо повторов, `request_id_conflict`/`stale`; порядок `SHUTDOWN`. Обхода `unsupported_durability` не найдено. `SCM_RIGHTS`: `recvmsg` с запасом, `FD_CLOEXEC`, `MSG_CTRUNC` — фатальная ошибка, `fstat`/`F_GETFL` до хранения. Процессы: `waitid(WNOWAIT)`, затем флаг под lock, затем `waitpid`; сигналы только пока процесс не забран. `flock` с `O_EXCL|O_NOFOLLOW`. `libod_host.a` линкует только `od-vmhost`. Каталог ошибок разбирает таблицу §12.1 (25 кодов на дату этого review 2026-11-06; current — 26 кодов). Замеры записывают модель, сборку, ревизию, нагрузку, прогрев и не менее 5 повторов. В отчёте нет ни одного «принято».

**Не проверено ревьюером.** Сборка и тесты (он не запускал); окна, сон, мониторы, память; тексты ошибок на экране; FIFO и файлы устройств в `BundleLock`; побайтное соответствие ширин `ControlV2.swift` §6; построчно `desktop_soak.py` и `desktop_lifecycle_bench.py`; два способа расчёта свободного места (`volumeAvailableCapacityForImportantUsage` и `f_bavail`).

**Что исправлено по итогам ревью этим шагом.** Устаревшие строки: `DESKTOP_APP.md` (статусы «появится» для `odctl` и библиотеки, раздел 0 и уровни 2–3), запись S11-00 «коммита нет» (коммит `db70d1a`), запись S11-06b «не закоммичен» (коммит `fa0ec52`). Остальные замечания открыты.

**Исторический список решений владельца по ревью 2026-11-06 (поправка 2026-11-27):** (1) решение (б) ADR-0006 подтверждено 2026-11-07; runtime-свойства `ATTACH_RESOURCE`/`SCM_RIGHTS`/TCC остаются непроверенными. (2) Расхождения план ↔ спецификация (`SHUTDOWN` без агента, `busy`) остаются открыты. (3) Lock choice больше не открыт: Swift `BundleLock` поверх `open`/`flock`, см. поправку выше. (4) Метрика и порог для S11-61 (см. его раздел). (5) Проверка сна, мониторов и давления памяти на железе. (6) Ручной UI-чеклист: нужен доступ к экрану и assistive access, иначе G2 не закрывается.


### S11-70. Независимое итоговое ревью host-частей

**Статус: blocked, не выполнена (2026-11-06).** Зависит от S11-62 (выполнен частично: G1, G2 не приняты; G3 частично), S11-24, S11-25, S11-26, S11-31e, S11-40 (контракт актуализирован, но не принят: нет выбранного Linux образа и завершённого static driver audit), S11-41 — backend реализован, но итоговый статус см. соответствующую запись (этапы 4/5/8 и решения владельца по ADR-0007/0008). Итоговое ревью host-частей не проводилось, потому что его объект (полный набор host-частей) ещё не существует; S11-22 уже принято, остальные перечисленные задачи и gates остаются открытыми.

### S11-71. Документация и приёмка этапа в достигнутых границах

**Статус: не выполнена (2026-11-06).** Зависит от S11-70 (blocked). Приёмка этапа в достигнутых границах не заявлена: G1 и G2 не приняты, G3 принят частично, ни один срез не принят архитектурным ревью. Этот отчёт и раздел 4 фиксируют состояние; финальной приёмки нет.

## 4. Открытые ограничения

- Этапы 5, 7 и 8 не начаты: загружающейся гостевой ОС нет; все задачи с гостем blocked, оболочка проверяется только на test-only профилях дисплея (1 и 4) без гостя.
- Durability (ISSUE-055, S9-06): до закрытия mutating операции VM и durable operation record недоступны, ответ — `unsupported_durability`; durability создания bundle, диска и записи `config.plist` не заявляется.
- Сессия «CPU + устройства» (S10-09) и PCI (S4-30) не выполнены: probe агента, модель NIC и PCI-аудио blocked.
- Открытые вопросы для S11-13 (`CLI.md`): как `odctl` находит `od-vmhost`; как `odctl run` без UI получает ISO и диски вне bundle (пути из аргументов или сценария: кто открывает файл, как путь превращается в дескриптор для `ATTACH_RESOURCE`, допускает ли сценарий пути) — правило ADR-0006 «пути только через `NSOpenPanel`» относится к приложению.
- Транспорт агента S11-20 подтверждён владельцем 2026-11-28; вариант А стека NAT S11-30 подтверждён исполнителем по делегированным архитектурным полномочиям и прошёл независимое ревью 2026-12-01. Решение (б) ADR-0006 подтверждено 2026-11-07; runtime-гипотезы о `SCM_RIGHTS` и TCC остаются непроверенными. Решение по аудио S11-40 подтверждено 2026-11-26; остаётся Linux static driver evidence.
