# od-host

Системные host-примитивы и входная граница движка.

macOS JIT memory, host I/O и glue для публичного C ABI. Верхний слой собирает machine из библиотек; нижние библиотеки не зависят от od-host. Swift UI остаётся в apps/macos.

S3-07 добавил `PublishedCode::publish` для macOS ARM64: publisher создаёт приватный
`MAP_JIT` mapping, временно открывает JIT write access на текущем потоке, копирует
байты, закрывает write access, синхронизирует instruction cache и только затем
возвращает owning handle. Drop освобождает mapping через `munmap`. В одном
процессе `od-host` допускает только один одновременно живой published mapping;
вторая попытка получает `MappingAlreadyLive`, а C ABI возвращает существующий
`OD_STATUS_BUSY`. После Drop slot можно использовать повторно. Другие платформы
возвращают `UnsupportedPlatform`.

`pthread_jit_write_protect_np` действует на текущий поток. Publisher не меняет
код после публикации, но это не задаёт process-wide write-protection для других
JIT-пользователей процесса. API не позволяет безопасно вызвать произвольный
`PublishedCode`; legacy `CompiledFragment` сохраняет владеющий mapping на время
своего verified fragment entry. S3-18b добавляет host-only
`PublishedArenaBackend`: одна MAP_JIT region с 1..=16 фиксированными 4096-byte
slots и отдельными owning handles. Это не меняет release-on-return callbacks.
`PublishedArenaBackend` теперь сообщает slot capacity через отдельный
multi-block cached-backend contract; `od-jit::dispatch::MultiEntryBlockCache`
может использовать эту arena в bounded FIFO partial. Cache rejects limits
выше arena capacity. Capacity 16 и FIFO policy предварительные, без
performance evidence; concurrency/global write-protection contract не
расширен.

S3-23b's exact ARM64 acceptance test invalidates an inactive cached memory
pair after return and successfully publishes it again with the owner's updated
dependency snapshot and fresh CPU/RAM inputs. Success under the existing
single-live MAP_JIT rule confirms the previous mapping was dropped before the
new publication. This is fixture-only between-call behavior.

Локальная проверка S3-07 выполнена на macOS 26.7.1 ARM64, Xcode/macOS SDK 27.0:
`od-host` unit tests, подписанный ad-hoc VMHost smoke с Hardened Runtime и
`com.apple.security.cs.allow-jit`, и запуск JIT fragment через launcher. SDK
объявляет `pthread_jit_write_protect_np` доступным с macOS 11.0; Rust unit-test
binary имеет `LC_BUILD_VERSION minos 11.0`. Подписанный Swift smoke binary имеет
`minos 26.0`, поскольку команда сборки не задаёт deployment target. Репозиторий
не задаёт явный deployment target для конечного приложения; другой Mac не проверен.
Developer ID/notarization, packaged application и полный GUI lifecycle остаются
непроверенными; см. [VMHost smoke](../../apps/vmhost/README.md),
[стенд](../../docs/testing/STAND.md) и
[ISSUE-004](../../docs/KNOWN_ISSUES.md#issue-004--s0-08-developer-id-distribution-и-проверка-конечного-bundle).

S3-08 закрепил host-side разбор `BlockEntry` result: helper status 0 может
завершиться raw `RuntimeExitTag`; любой ненулевой status генерирует отдельный
`RAW_HELPER_CONTRACT_FAILURE_V1`, который `decode_block_entry_result` возвращает
как host error, не guest exit. Тестовый generated probe проверяет ARM64 frame
chain, сохранение x19-x29/LR/SP, D8-D15 canaries и helper output staging; helper
делает nested host call и намеренно пишет в staging даже при ошибке, чтобы
проверить, что entry не читает/не публикует output и не retire-ит guest state на
failure. Native tests прошли как ad-hoc подписанный Hardened Runtime процесс с
`com.apple.security.cs.allow-jit` на macOS 26.7.1 ARM64. Это ABI probe, не block
compiler/dispatcher, не arithmetic helper semantics и не универсальная safe
обёртка для произвольного entry pointer. Raw invocation остаётся unsafe;
`PublishedCode` owner удерживается до конца вызова.

Для будущего block runtime `od-host` остаётся владельцем executable mapping:
mapping должен жить на всём протяжении generated call. `od-jit` описывает
runtime tags и same-build offsets, но не зависит от `od-host` и не владеет
публикацией кода. Текущий `CompiledFragment` по-прежнему выполняет только
legacy `FragmentState` path.

S3-12 adds `PublishedCode::publish_block` and a safe `execute_block` wrapper for
production-emitted register-only blocks. The mapping owner retains immutable
`PcMap` metadata for its full lifetime; entry RIP and production-helper
provenance are checked before the generated call. Runtime tests cover planned
STOP/budget/stop-RIP exits, JZ/JNZ, committed prefixes and helper-failure
attribution. The map does not recover arbitrary host faults, panics, ABI
violations or asynchronous snapshots. Independent review found no remaining
concrete defects; the primary-checkout layout check remains with the root task.
See the JIT contract and stage plan for exact scope/evidence.

S3-18b uses the same `MapJitLease` and verified entry/result decoder for a
bounded fixed-slot arena. A live arena blocks standalone/another MAP_JIT
publication until its final backend/slot handle drops. Tests exercise two
resident blocks, independent execution, dropped-slot reuse, full-capacity
recovery, foreign-handle rejection and mapping-owner lifetime. Native tests
passed in the local macOS ARM64 Cargo test run. These tests do not constitute a separate
Hardened Runtime/allow-jit signed arena smoke. Slot count remains provisional;
no performance claim is made.

S3-38a changes only the existing V0 C ABI consumer: `od_fragment_execute`
routes immutable S0-09 fragments through `run_multi_cached_controlled` and
`PublishedArenaBackend`. The backend and its cache are created on the calling
thread and dropped before return; they are not stored on the C handle or shared
with Swift workers. This is a bounded register-only integration, not persistent
cache ownership, memory execution through the ABI, or full VM lifecycle. See
the [S3-38a report](../../docs/reports/STAGE_3_S3-38a_2026-10-29.md).

S11-41 добавил `audio_output` — host-вывод звука для будущего аудиоустройства
([AUDIO_DEVICE.md](../../docs/specs/AUDIO_DEVICE.md) разделы 5, 6 и 10): lock-free кольцо
из 16 блоков по 480 кадров (48 кГц, 16 бит, стерео), потребитель `AudioConsumer::fill`
(тишина и счётчик при underrun, `flush`), вывод через Default Output audio unit
(`DeviceOutput`) и offline-запись WAV через ExtAudioFile (`WavFileOutput`). Модели
устройства и подключения к VMHost ещё нет, поэтому звук гостя не воспроизводится;
проверено offline на синтетическом тоне, вывод на динамики не проверялся.

The S7-32 M1a turbo path adds `JitArena::split`: page-aligned, disjoint
`JitArenaPart`s of at most 128 MiB share one owning `MAP_JIT` mapping and its
lease. Parts can move to their vCPU threads and write only within their
assigned ranges. This is the turbo runner arena and does not change the
fixed-slot `PublishedArenaBackend` fixture contract.
