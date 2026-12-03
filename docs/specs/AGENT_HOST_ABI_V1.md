# Host ABI канала агента, версия 1

**Задача:** [S11-21](../plans/STAGE_11.md#s11-21-устройство-канала-агента-в-od-machine-и-abi). **Объявления:** [`agent_abi_v1.h`](../../include/open_desktop/agent_abi_v1.h). **Реализация:** [`agent_abi_v1.rs`](../../crates/od-host/src/agent_abi_v1.rs). **Устройство:** [AGENT_CHANNEL_DEVICE.md](AGENT_CHANNEL_DEVICE.md). **Решение о канале:** [ADR-0007](../decisions/ADR-0007-agent-channel-transport.md) (ждёт подтверждения владельца).

ABI не меняет `host_abi.h` и `session_abi_v1.h`; display session ABI содержит additive getter, который выдаёт принадлежащую сессии ссылку `od_agent_channel *`. Это опциональный C ABI: VMHost читает байты, которые гость записал в COM2, и пишет байты, которые гость прочтёт. Формат кадров — [AGENT_PROTOCOL_V1.md](../../protocols/guest/AGENT_PROTOCOL_V1.md); ABI передаёт байты и не разбирает их.

## 1. Версия

`OD_AGENT_ABI_VERSION_V1 = 0x00010000` — идентификатор точного совпадения, не арифметика. Только структура статистики несёт `abi_version` и `struct_size` (оба задаёт вызывающий до вызова). Новые коды статусов добавляются в конец; существующие не меняются и не переиспользуются. Расширение — новые символы и новые структуры с новой версией; структуры v1 не меняются.

## 2. Handle, владение и потоки

- `od_agent_channel *` — непрозрачный идентификатор из процессной таблицы, не указатель; значение 0 не выдаётся, идентификаторы не переиспользуются. Устаревший, подделанный или освобождённый handle даёт `INVALID_HANDLE`, а не неопределённое поведение.
- Handle — **ссылка host** на канал. COM2 принадлежит сессии `od-host`, которая исполняет гостевой код с шиной и устройствами; `od_display_session_agent_channel_v1` выдаёт новые ссылки только для сессий с opt-in COM2. `od_agent_channel_release_v1` снимает одну ссылку; destroy owning session инвалидирует все выданные ею handles. Вызов, начатый до invalidation/release, завершается нормально.
- Любой поток может вызывать любые функции с одним handle: канал сериализует вызовы собственной блокировкой, статуса `BUSY` нет. Вызов, начатый до `release` на другом потоке, завершается нормально.
- Паника Rust не пересекает границу C: она даёт `INTERNAL_ERROR`.
- Буферы принадлежат вызывающему на время вызова; ABI не хранит указатели.

## 3. Привязка к сессии (S11-22 bounded bridge)

S10-09 принят для display probe. Его обычный профиль 2 сохраняет прежнюю конфигурацию платы без COM2; отдельный test-only профиль 8 (`OD_DISPLAY_PROFILE_STAGE11_AGENT_SESSION_TEST`) загружает тот же guest probe на плате с включённым COM2. `od_display_session_agent_channel_v1` получает `AgentChannel` с этой же платы, а не создаёт detached UART. Getter статусы использует из `od_display_status`; `NO_AGENT_CHANNEL` означает profile без COM2. Вызов не меняет layout `od_display_session_config` или reserved-поля.

Каждый успешный getter регистрирует отдельный host reference на ту же очередь/устройство. `od_agent_channel_release_v1` удаляет только этот reference. При destroy display session все оставшиеся handles этой session удаляются из agent registry до drop платы; последующие calls возвращают `INVALID_HANDLE`. Вызовы, уже получившие собственную channel reference, завершаются. Detached `od_agent_channel_test_create_v1` остаётся отдельным test-only adapter для VMHost service smoke и не участвует в bridge-проверке.

Нижележащий channel ABI до session bridge проверялся:

1. тестовым конструктором `od_agent_channel_test_create_v1` (канал без сессии, устройство отсоединено от шины; гостевая сторона — `test_inject` и `test_drain`); так его использует test-only флаг VMHost `--agent-test-inject` (S11-22, [apps/vmhost/README.md](../../apps/vmhost/README.md));
2. unit-harness в `od-host`: устройство на шине по `0x2F8` без CPU, гостевая сторона — обращения к портам, host — ABI (тест `bytes_cross_between_port_accesses_of_the_guest_and_the_abi`).

Текущие bridge tests проверяют успешный getter для opt-in profile 8, независимость повторных handles, общее состояние очереди, release одной ссылки, invalidation при destroy, изоляцию между двумя сессиями, а также NULL/unaligned output, непустой slot, чужой/уничтоженный handle, BUSY и неисправную сессию. Дополнительно публичные `step`/`read_frame` ABI исполняют probe до HLT и сравнивают кадр с golden; канал остаётся доступен до destroy. Это не исполняет guest COM2 PIO; полный freestanding probe/VMHost диалог остаётся S11-23.

## 4. Функции

Все возвращают `uint32_t` статус.

| Функция | Назначение |
|---|---|
| `od_agent_channel_read_v1(channel, buf, len, out_read)` | гость → host, не блокирует; копирует до `len` байт, число — в `*out_read` (0 — очередь пуста, статус OK); перед копированием выполняет pump |
| `od_agent_channel_write_v1(channel, buf, len, out_written)` | host → гость, не блокирует; принимает сколько влезло, число — в `*out_written`; остаток отвергнут и учтён в `rx_overflow_bytes`; короткий счёт — не ошибка |
| `od_agent_channel_stats_v1(channel, out_stats)` | ёмкости, заполнение, счётчики (структура 88 байт, выравнивание 8) |
| `od_agent_channel_release_v1(channel)` | снимает ссылку host |
| `od_display_session_agent_channel_v1(session, out_channel)` | описана в `DISPLAY_HOST_ABI_V1.md`; возвращает отдельную session-owned ссылку. Статусы этого getter — `od_display_status`, включая `NO_AGENT_CHANNEL`; остальные channel functions используют `od_agent_status` |
| `od_agent_channel_test_create_v1(out_channel)` | **TEST-ONLY.** Канал без сессии, ёмкости по умолчанию; `*out_channel` должен быть NULL |
| `od_agent_channel_test_inject_v1(channel, buf, len, out_injected)` | **TEST-ONLY.** Байты «от гостя» без CPU; правило переполнения TX как у настоящего байта; не часть контракта продукта |
| `od_agent_channel_test_drain_v1(channel, buf, len, out_drained)` | **TEST-ONLY** (S11-22). Байты host → гость, прочитанные так, как их прочёл бы гость: LSR (бит DR), затем RBR через отсоединённое устройство, pump между байтами. Только для канала из `test_create`; другой handle — `INVALID_HANDLE`. Нужен smoke сервиса агента VMHost, не часть контракта продукта |

`len = 0` допустим (тогда `buf` может быть NULL). Порядок байтов сохраняется в обоих направлениях.

## 5. Статусы

| Код | Имя | Когда |
|---|---|---|
| 0 | `OK` | успех |
| 1 | `INVALID_ARGUMENT` | NULL handle, NULL или невыровненный указатель результата, NULL `buf` при `len > 0`, `len > PTRDIFF_MAX`, буфер пересекается с указателем результата, непустой слот `out_channel` |
| 2 | `ABI_MISMATCH` | `abi_version` или `struct_size` структуры статистики отличается от заголовка |
| 3 | `INVALID_HANDLE` | неизвестный, подделанный или освобождённый handle |
| 4 | `INTERNAL_ERROR` | сбой host (пойманная паника) |

Порядок проверки: форма аргументов (`INVALID_ARGUMENT`, `ABI_MISMATCH`), затем handle (`INVALID_HANDLE`).

ABI-статусы не являются кодами ОС и не содержат `errno`. В частности, `INTERNAL_ERROR` (`4`) от `test_create` означает сбой host ABI и не должен переводиться в control `io_error`; VMHost классифицирует его как `host_failure`. `OK` без ненулевого возвращённого handle также является нарушением результата ABI. Только отдельно обнаруженная ошибка системной подготовки сокета до вызова ABI может передать настоящий `errno` в control `io_error`. `test_create` не гарантирует восстановление после OOM/panic, если registry мог измениться частично.

## 6. Очереди и потери

Ёмкости RX и TX — 65 536 байт каждая (гипотеза до замера, [AGENT_CHANNEL_DEVICE.md](AGENT_CHANNEL_DEVICE.md), раздел 4). Переполнение — потеря с учётом: `rx_overflow_bytes` (host → гость, вызывающий видит принятое число) и `tx_overflow_bytes` (гость → host). Протокол агента переносит потерю байтов. Счётчики только растут.

## 7. Что не проверено

- Гостевой CPU PIO обмен через COM2 и полный VMHost agent dialogue (S11-23); текущая проверка доказывает session ownership/getter и channel-handle lifetime, но probe image не обращается к COM2.
- Скорость канала: pump и стоимость PIO-обращения не измерены (порог перехода — ADR-0007).
- Вызовы из Swift/C: с S11-22 заголовок компилируется в цель `ODHostABI` пакета `apps/`, а VMHost вызывает `test_create`, `read`, `write`, `test_inject`, `test_drain`, `release` (smoke `tests/system/vmhost_agent_service_smoke.py`); `stats` из Swift не вызывается.
