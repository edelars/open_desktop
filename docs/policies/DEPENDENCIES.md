# Политика зависимостей и происхождения

**Статус:** действует; уточнена по согласованию с пользователем. **Дата:** 22 октября 2026 года.

Политика задаёт границу между разрешённой инфраструктурой и собственными ключевыми компонентами Open Desktop. Начальный стек описан в [ADR-0001](../decisions/ADR-0001-dependencies-and-boundaries.md), разрешение библиотек общего назначения — в [ADR-0002](../decisions/ADR-0002-general-purpose-libraries.md). Общего запрета сторонних runtime-пакетов больше нет.

## Начальный стек

- Приложение macOS и его UI пишутся на Swift с системными SwiftUI/AppKit API.
- CPU, JIT, модели машины и прочее host-ядро пишутся на Rust.
- Для межъязычной границы применяется небольшой собственный C ABI; формат ABI описывается отдельно до его реализации.

Это начальные решения, а не утверждение, что перечисленные компоненты уже реализованы.

## Разрешённые инструменты и системные компоненты

Допустимы стандартные библиотеки языков, штатные компиляторы и линкеры, SDK, системные framework и API macOS, Metal, системная криптография, файловые и сетевые API. Системный компилятор Rust может использовать LLVM как backend при сборке. Это не разрешает подключать LLVM к приложению как библиотеку runtime-JIT или транслятора.

Допустимы штатные компоненты поддерживаемой гостевой ОС, включая её загрузчик и драйверы. Они используются как часть гостевой ОС и не копируются в проект как реализация Open Desktop.

## Разрешённые библиотеки общего назначения

Допустимы сторонние библиотеки в runtime, dev- и build-зависимостях, если они предоставляют общую инфраструктуру и не заменяют собственную ключевую технологию:

- логирование, диагностика, CLI и конфигурация;
- сериализация и разбор общих форматов данных;
- коллекции, очереди, синхронизация и асинхронная инфраструктура;
- bindings системных API, файловые и сетевые вспомогательные средства;
- криптографические примитивы без готовой реализации TPM/firmware;
- инструменты тестирования, генерации входов, fuzzing и измерений.

Это категории разрешённых зависимостей, а не поручение заранее добавить пакеты каждой категории. Список не является жёстким whitelist имён. Решение принимается по фактической ответственности пакета, включённым features и транзитивным зависимостям. Правила действуют и для Rust, и для других языков проекта с учётом ограничений target/runtime.

Например, общий сериализатор может кодировать сообщения, но wire format, проверка ограничений, версионирование и поведение нашего протокола остаются проектными. Общая очередь не реализует модель памяти x86; системный binding не становится готовым JIT runtime. Криптографические примитивы не требуется писать самостоятельно.

## Самостоятельная реализация

В runtime продукта используются только собственные реализации следующих компонентов:

- семантика и декодер x86, интерпретатор, промежуточное представление, ARM64 emitter и JIT runtime;
- гостевая MMU/TLB, архитектурная модель памяти и модели виртуальной платы/устройств;
- firmware/UEFI, логика TPM-протокола и его состояния;
- собственные гостевые драйверы и графическая трансляция гостевых API;
- собственные форматы дисков/снимков и их семантика, с возможностью применять общие средства кодирования данных.

Готовые сторонние реализации этих компонентов запрещены как прямые и транзитивные зависимости, а также как перенесённые исходники/таблицы. LLVM не используется как runtime-движок. Общая библиотека не может служить обёрткой, скрывающей подключение готового эмулятора, decoder, assembler/emitter, JIT, firmware, TPM или графического транслятора.

## Учёт и проверка зависимостей

Перед добавлением внешней зависимости фиксировать в описании соответствующего компонента или решении:

1. Назначение и причину, почему стандартной библиотеки/уже имеющихся средств недостаточно.
2. Категорию: toolchain, системный API, общая runtime/dev/build-библиотека либо запрещённый ключевой компонент.
3. Источник, версию, лицензию и необходимые features. Проект распространяется под `AGPL-3.0-only` и по коммерческим лицензиям владельца, поэтому лицензия зависимости должна допускать оба варианта: MIT, Apache-2.0, BSD-2/3-Clause, ISC, Zlib, Unlicense, Unicode-3.0 или эквивалентная пермиссивная. Copyleft-лицензии (GPL, LGPL, AGPL, MPL, EUPL и подобные) требуют предварительного согласования с владельцем.
4. Существенные транзитивные зависимости и подтверждение, что они не включают запрещённый компонент.
5. Применимый target, ограничения runtime и способ проверки. Для критичного по скорости применения — ссылку на воспроизводимые замеры.

Разрешённые зависимости добавляются в рамках текущей задачи без отдельного подтверждения пользователя. Неясную категорию сначала исследовать. Пакет не добавляется, пока его соответствие политике не установлено. Исключение для запрещённого ключевого компонента требует явного изменения требования и архитектурного решения; прототип или test-only использование не являются способом обойти границу самостоятельной реализации.

- Rust: `Cargo.lock` хранится в Git. Изменения `Cargo.toml` и `Cargo.lock` проверяются вместе; новые пакеты должны иметь явное обоснование, происхождение и проверку соответствия этой политике. Получение/обновление заявленных пакетов выполняется отдельным шагом; после подготовки кеша проверка сборки выполняется с `--locked --offline`. Отсутствие пакета в локальном кеше не означает запрет этой зависимости. Сам по себе `--offline` не доказывает отсутствие сторонних пакетов или сетевых обращений build scripts.
- Swift: если будет добавлен Swift Package Manager, декларации зависимостей и разрешённые версии проверяются вместе; `Package.resolved` хранится в Git для приложения. Системные framework фиксируются как системные зависимости, а не как внешние пакеты. `apps/Package.swift` создан в S11-05a; внешних зависимостей нет, `Package.resolved` не возникает. `unsafeFlags` в манифесте нужны только для линковки `target/<profile>/libod_host.a` в `od-vmhost`; для корневого пакета это допустимо, как зависимость пакет не подключается.
- Firmware и гостевые компоненты собираются отдельно от host runtime; их зависимости проверяются по тем же правилам самостоятельной реализации.

### utf8proc для `GuestNameKeyV1` (ISSUE-656(7), решение 2026-11-28)

- Назначение: Unicode 17 NFD и full default case folding для ключа сравнения `guest_name`. Swift Foundation не используется как определение wire/config семантики из-за зависимости результата от версии ОС/Unicode; библиотека даёт стабильные таблицы Unicode и явные длины, а сам алгоритм ключа и поведение коллизий остаются контрактом Open Desktop.
- Категория и граница: общая permissive Unicode primitive library, без транзитивных зависимостей и без guest-name policy. Vendored в `apps/macos/Sources/ODUtf8proc/` как небольшой C target leaf `ODUtf8proc`, подключённый **только из `ODShared`** и не добавляемый в `ODHostABI`; общий C API не экспортируется в публичный host ABI.
- Источник: upstream tag [`v2.11.3`](https://github.com/JuliaStrings/utf8proc/tree/v2.11.3), commit prefix `e5e7992`; source archive URL `https://github.com/JuliaStrings/utf8proc/archive/refs/tags/v2.11.3.tar.gz`, SHA-256 `abfed50b6d4da51345713661370290f4f4747263ee73dc90356299dfc7990c78`.
- Лицензия: новые исходники utf8proc — MIT; исходники оригинальной библиотеки также сохраняют отдельное MIT notice. Файл [`LICENSE.md` в tag v2.11.3](https://raw.githubusercontent.com/JuliaStrings/utf8proc/v2.11.3/LICENSE.md) содержит отдельный раздел **Unicode data license** с copyright Unicode, Inc. 1991–2007 и условиями: сохранять copyright/permission notice в копиях и документации, а при изменении данных указывать это в данных и документации. Этот bundled data notice описывается по его фактическому тексту; переобозначать его как SPDX `Unicode-3.0` без подтверждения источника нельзя. При vendoring сохранять upstream `LICENSE.md` целиком рядом с данными.
- Необходимые API/флаги: `utf8proc_map` с явной длиной входа, только `STABLE`, `DECOMPOSE`, `CASEFOLD`; никаких `NULLTERM`, `COMPAT`, `IGNORE`, `STRIPMARK`, locale- или Turkic-specific режимов. Дополнительные compile-time features и runtime dependencies не нужны.
- Реализация: архив `v2.11.3` проверен по указанному SHA-256; vendored `utf8proc.c`, `utf8proc_data.c`, `utf8proc.h` и полный upstream `LICENSE.md`. `utf8proc_data.c` включается upstream `utf8proc.c` и не компилируется отдельной translation unit.
- Target и проверка: macOS app/CLI через `ODShared`; unit-тесты фиксируют Unicode-векторы, locale-independent default folding, отсутствие изменения исходных plist/wire bytes и поведение двух валидаторов. Критичное по скорости применение не заявлено; ключ строится при валидации конфигурации, не в файловом I/O path.

На момент S0-01 workspace содержал шесть собственных crate без объявленных внешних зависимостей; Swift Package-манифесты отсутствовали. Это исходное состояние, а не запрет будущих разрешённых пакетов. Текущее уточнение политики само по себе не добавляет зависимостей и не означает готовность CPU-прототипа.

### Криптографические библиотеки vTPM и прошивки (S7-20)

Записи сделаны до добавления в `Cargo.toml` (план этапа 7, S7-20). Категория — общая runtime-библиотека (криптопримитивы и DER без реализации TPM/firmware), источник — crates.io, семейство RustCrypto по решению владельца D9. Версии и features ниже перенесены из [ADR-0009, решение 2](../decisions/ADR-0009-vtpm-placement-and-crypto.md#решение-2-криптография-d9), как того требует D9; назначение, цели, host/firmware features по отдельности, условие проверки сборки под `x86_64-unknown-none` и статус миграции `rsa` ([ISSUE-064](../KNOWN_ISSUES.md#issue-064-s7-rsa-private-ops-not-constant-time)) — только в ADR. При расхождении приоритет у ADR, правка версии или features делается в обоих документах.

| Crate | Версия | Features (host / прошивка, как в ADR) | Лицензия | `no_std` / `alloc` (по ADR) | Где |
|---|---|---|---|---|---|
| `sha1` | `=0.11.0` | `default-features = false` / `default-features = false` | MIT OR Apache-2.0 | да / нет. Host-сборка и сверка ESSCertID с OpenSSL прошли в S7-24 | `od-uefi-security`, только host-feature `verify` для отпечатка сертификата TSA в ESSCertID. Транзитивные зависимости `cfg-if`, `cpufeatures`, `digest` уже входят в workspace. [RustCrypto SHA-1](https://crates.io/crates/sha1/0.11.0) |
| `sha2` | `=0.11.1` | `default-features = false` / `default-features = false` | MIT OR Apache-2.0 | да / нет; прошла locked-сборка `x86_64-unknown-none` | `od-tpm`, `firmware/uefi/` (S7-06, затем S7-22 и S7-24) |
| `hmac` | `=0.13.0` | `zeroize` / в прошивке только транзитивно | MIT OR Apache-2.0 | да / нет; проверено чтением `src/lib.rs`, сборка не выполнялась | `od-tpm` |
| `aes` | `=0.9.4` | `default-features = false`, `zeroize` / AES-128-CFB для `outPrivate` и AES-128/256-CFB для сессий S7-23. Источник crates.io. `zeroize` очищает развёрнутые ключи через уже подключённый пакет `zeroize`. | MIT OR Apache-2.0 | да / нет | `od-tpm` |
| `cfb-mode` | `=0.9.1` | `default-features = false`, `zeroize` / используется в S7-23, срез B | MIT OR Apache-2.0 | да / нет; собран и протестирован в S7-23, срез B | `od-tpm` |
| `rsa` | `=0.10.0` (stable; implemented by `od-tpm` in S7-23 migration, firmware target remains S7-24) | Host: `default-features = false`, `pkcs1v15`, `hazmat`; firmware target: `default-features = false`, `pkcs1v15`, `encoding` (PKCS#1 public-key decoding) | MIT OR Apache-2.0 | Host integration built/tested on 2026-11-18; firmware target integration remains unverified pending S7-24 | `od-tpm` (S7-23), `firmware/uefi/` (S7-24) |
| `p256` | `=0.14.0` | `default-features = false`, `arithmetic`, `ecdsa`, `ecdh` / не используется | Apache-2.0 OR MIT | да / нет; проверено чтением `src/lib.rs`, сборка не выполнялась | `od-tpm` (S7-23) |
| `ecdsa` | `=0.17.0` | `default-features = false`, `digest` / не используется (прямая зависимость только если S7-23 нужна напрямую) | Apache-2.0 OR MIT | да / нет; проверено чтением `src/lib.rs`, сборка не выполнялась | `od-tpm` |
| `der` | `=0.8.3` | не зафиксировано; фиксирует задача, которая подключит crate на host / `default-features = false`, `alloc`, `oid` | Apache-2.0 OR MIT | да / нет; проверено чтением `src/lib.rs`, сборка не выполнялась | `firmware/uefi/` (S7-24); host, если понадобится |
| `x509-cert` | `=0.3.0` | не зафиксировано; фиксирует задача, которая подключит crate на host / `default-features = false` | Apache-2.0 OR MIT | да / да; проверено чтением `src/lib.rs`, сборка не выполнялась | `firmware/uefi/` (S7-24) |
| `spki` | `=0.8.1` | не зафиксировано; фиксирует задача, которая подключит crate на host / `default-features = false`, `alloc` | Apache-2.0 OR MIT | да / нет; проверено чтением `src/lib.rs`, сборка не выполнялась | `firmware/uefi/` (S7-24) |

Для `der`, `x509-cert`, `spki` host-features в ADR не заданы (host-использование не предполагается или условно), поэтому записано «не зафиксировано; фиксирует задача, которая подключит crate на host». Первоначальные версии, даты выпусков, MSRV, лицензии и features остальных crate'ов проверены по crates.io API 2026-11-07; stable `rsa =0.10.0` и RUSTSEC-2023-0071 дополнительно проверены 2026-11-18 по указанным в ADR официальным источникам. `no_std` и обязательность `alloc` проверены чтением исходников; host-интеграция stable `rsa` собрана и протестирована в S7-23 2026-11-18; сборка firmware target не выполнялась и остаётся задачей S7-24 (ADR, «Источники проверки зависимостей»).

**Транзитивные зависимости** (ADR-0009, решение 2; разрешены `cargo tree -e normal`, компиляция не выполнялась): полный набор всех 11 crate'ов разрешается в 52 пакета вместе с прямыми (11 прямых и 41 транзитивный); firmware-набор (`sha1`, `sha2`, `rsa`, `der`, `x509-cert`, `spki`, target `x86_64-unknown-none`) разрешается в 30 пакетов вместе с прямыми, подмножество полного набора. Полный список пакетов с версиями — в ADR. Ни один пакет не является реализацией TPM, UEFI или эмулятора (проверено по именам и назначению crate'ов).

**Лицензии транзитивных пакетов**, отличные от «MIT OR Apache-2.0» (перенесены из ADR): `subtle` — BSD-3-Clause; `flagset` — Apache-2.0; `ff`, `group` — «MIT/Apache-2.0»; `unicode-ident` — «(MIT OR Apache-2.0) AND Unicode-3.0» (proc-macro, в runtime не входит). По политике этого документа BSD-3-Clause и Apache-2.0 разрешены; вопрос принятия лицензий `subtle` и `flagset` закрыт при ревью ADR-0009 2026-11-18.

- `crates/od-tpm/` (host, S7-21/S7-23): `sha1`, `sha2`, `hmac`, `aes`, `cfb-mode`, `rsa`, `p256`, `ecdsa` (только если нужен напрямую).
- **Фактически подключено в S7-21 (фаза A):** `sha2 =0.11.1` (`default-features = false`; MIT OR Apache-2.0; MSRV 1.88) и `zeroize =1.9.1` (`default-features = false`; Apache-2.0 OR MIT; MSRV 1.85; стирание seeds, состояния DRBG и паролей; в ADR-0009 это транзитивный пакет, а не прямой — подключён напрямую, чтобы обнулять секреты в `od-tpm`, и записан здесь как отклонение для ревью). Оба пакета и их транзитивные (`digest 0.11.3`, `block-buffer 0.12.1`, `crypto-common 0.2.2`, `hybrid-array 0.4.15`, `typenum 1.20.1`, `cpufeatures 0.3.1`, `cfg-if 1.0.5`, `libc`) разрешились офлайн из локального кеша (`cargo build -p od-tpm --offline`); сборка и тесты на host-target прошли. `sha1`, `hmac`, `aes`, `cfb-mode`, `rsa`, `p256`, `ecdsa` в S7-21 не подключены (фаза B, S7-23): `hmac =0.13.0` в офлайн-кеше не было, поэтому HMAC-SHA-256 для HMAC_DRBG был написан в `random.rs` на `sha2` (векторы RFC 4231); в срезе A S7-23 он заменён крейтом `hmac` (следующий пункт). В workspace теперь две версии `sha2` (`0.10.9` в `od-testkit`, `0.11.1` в `od-tpm`), как предусматривает ADR-0009 («Последствия»).
- **Фактически подключено в S7-23, срез A:** `hmac =0.13.0` (`default-features = false`, feature `zeroize`; MIT OR Apache-2.0; источник crates.io, контрольная сумма в `Cargo.lock`) — HMAC-SHA-256 для сессий (`session.rs`), KDFa и HMAC_DRBG (`crypto.rs`, `random.rs`); самописный HMAC удалён (обязательство S7-21 выполнено, векторы RFC 4231 случаи 1, 2 и 6 и векторы DRBG проходят с прежними ожидаемыми значениями). Версии в офлайн-кеше не было: получена `cargo fetch` (сеть доступна), дальше `cargo build/test --offline` проходят. Новые транзитивные пакеты (все `Apache-2.0 OR MIT`): `ctutils 0.4.8` (через feature `mac` крейта `digest 0.11.3`, константное сравнение тега) и `cmov 0.5.4` (его зависимость; `subtle` у `ctutils` не включён); `digest 0.11.3` получил зависимость `zeroize` (feature `zeroize`). `Cargo.lock` изменился не только добавлением пакетов `ctutils 0.4.8`, `cmov 0.5.4` и `hmac 0.13.0`: `block-buffer 0.12.1` получил новое ребро зависимости `zeroize`, а `digest 0.11.3` — рёбра `ctutils` и `zeroize`. MSRV `ctutils 0.4.8` — Rust 1.87 (`rust-version` из её `Cargo.toml` в реестре; ниже 1.88 у `sha2`). Сравнение тега HMAC — `Mac::verify_slice` крейта (за постоянное время), ключ и тег не печатаются. Запрещённых компонентов (TPM, UEFI, эмулятор) среди пакетов нет. Сборка под `x86_64-unknown-none` не проверялась (host-only; `hmac` в прошивку — только транзитивно через `rsa`, S7-24).
- **Изменение features `zeroize` в S7-23, срез A:** `zeroize =1.9.1` теперь с `default-features = false`, `features = ["alloc"]` (стирание `Vec<u8>`: данные NV-индексов, ключи сессий, выход KDFa); `alloc` не тянет новых пакетов. ADR-0009 («Последствия») дополнен тем же.
- **Фактически подключено в S7-23, срез B:** изначально использовался `rsa =0.10.0-rc.22`; отдельный migration slice 2026-11-18 заменил его на выбранный стабильный `rsa =0.10.0` (`default-features = false`, `features = ["pkcs1v15", "hazmat"]`, без `getrandom`/`std`/`encoding`: энтропию даёт DRBG `od-tpm` через `rand_core`; MIT OR Apache-2.0; MSRV 1.87). Host RSA-2048, детерминированная генерация ключей, RSASSA-PKCS1-v1_5/SHA-256, OAEP/RSAES/raw RSA и внешний interop сохранены тестами; миграция прошла полный `od-tpm` suite (264/264) и workspace check/fmt. Lockfile обновлён: `rsa 0.10.0`, `crypto-bigint 0.7.11`. Firmware target features `pkcs1v15` и `encoding` предназначены для RSA signature verification и PKCS#1 public-key decoding; S7-24 проверит target integration. Independent review одобрило миграцию 2026-11-18; ISSUE-064 закрыта. `p256 =0.14.0` (`default-features = false`, `features = ["ecdsa"]`; в ADR перечислены ещё `arithmetic` (входит в `ecdsa`) и `ecdh` — он нужен `ECDH_ZGen`, срез C, и не включён; Apache-2.0 OR MIT; MSRV 1.85) — ECC P-256, ECDSA (RFC 6979, подпись и проверка по дайджесту); `ecdsa 0.17.0` — транзитивно через `p256` (ADR: прямая зависимость только если нужна напрямую; не нужна). Источник — crates.io, контрольные суммы в `Cargo.lock`; версий не было в офлайн-кеше, получены `cargo fetch` (сеть доступна), дальше `cargo build/test --offline` проходят. **`der =0.8.3` и `spki =0.8.1` в срезе B не подключены** (они нужны прошивке, S7-24; `der 0.8.3` попал транзитивно через `ecdsa` и `sec1`, `spki` не попал); `sha1`, `x509-cert` не добавлены (`aes`, `cfb-mode` подключены после ревью среза B, см. следующий пункт). Срез B добавил 18 пакетов (2 прямых и 16 транзитивных; в дереве `cargo tree -p od-tpm -e normal` теперь 34 пакета кроме самого `od-tpm`, было 16); лицензии новых — `Apache-2.0 OR MIT` или `MIT OR Apache-2.0`, кроме `ff 0.14.0` и `group 0.14.0` — «MIT/Apache-2.0». Новые транзитивные: `crypto-bigint 0.7.10` (MSRV 1.87; initial slice lock, updated to 0.7.11 by 2026-11-18 stable migration), `crypto-primes 0.7.2`, `elliptic-curve 0.14.3` (MSRV 1.87), `ecdsa 0.17.0`, `primefield 0.14.0`, `primeorder 0.14.0`, `sec1 0.8.1`, `rfc6979 0.6.0`, `signature 3.0.0`, `der 0.8.3`, `base16ct 1.0.0`, `ff 0.14.0`, `group 0.14.0`, `wnaf 0.14.1`, `cpubits 0.1.1`, `num-traits 0.2.19`; `rand_core 0.10.1`, `const-oid 0.10.2`, `subtle 2.6.1` (BSD-3-Clause) и остальные уже были транзитивными. Proc-macro и `serde` в дерево не входят. Ни один пакет не является реализацией TPM, UEFI или эмулятора (примитивы, большие числа, кодирование, константное время).
- **Подключено в S7-23 после ревью среза B (шифрование `outPrivate`):** `aes =0.9.4` (`default-features = false`, без `hazmat`; MIT OR Apache-2.0; MSRV 1.89 — наибольший в дереве `od-tpm`; используется `Aes128`) и `cfb-mode =0.9.1` (`default-features = false`, `features = ["zeroize"]`; MIT OR Apache-2.0; MSRV 1.85) — AES-128 в режиме CFB с полноблочной обратной связью, `crates/od-tpm/src/object.rs`. Транзитивно новых пакета два: `cipher 0.5.2` (MIT OR Apache-2.0; MSRV 1.85) и `inout 0.2.6` (MIT OR Apache-2.0; MSRV 1.85); `crypto-common 0.2.2`, `hybrid-array`, `cpubits 0.1.1`, `cpufeatures 0.3.1`, `zeroize 1.9.1` уже были в дереве. Всего срез B добавил 22 пакета (18 записаны в предыдущем пункте, 4 — здесь). Источник — crates.io, контрольные суммы в `Cargo.lock`; пакеты получены `cargo fetch` (сеть доступна), дальше `cargo build/test --offline` проходят. Backend AES на host-target выбирается самим крейтом (`cpufeatures`); для `x86_64-unknown-none` решение остаётся за прошивкой (ADR-0009, «Последствия»).
- **Подключено в S7-23, срез C1 (`TPM2_RSA_Encrypt/Decrypt`, `TPM2_ECDH_ZGen`):** новых пакетов нет, `Cargo.lock` не изменился. `rsa =0.10.0-rc.22`: к `pkcs1v15` добавлен feature `hazmat` (`default-features = false` сохранён; feature не тянет зависимостей) — только ради «сырого» RSA (схема NULL: `rsa::hazmat::rsa_encrypt`/`rsa_decrypt_and_check`, blinding от DRBG); RSAES-PKCS1-v1_5 (`Pkcs1v15Encrypt`, feature `pkcs1v15`) и RSAES-OAEP (`Oaep<Sha256>`, без feature) доступны уже без него. RSAES-расшифровка в этой версии `rsa` использует implicit rejection (отклонение от Part 3, 14.3.1 записано в `VTPM.md`). `p256 =0.14.0`: feature **`ecdh` не включён** — ADR-0009 и таблица выше его перечисляют, но `p256::ecdh::diffie_hellman` отдаёт только координату `x`, а `TPM2_ECDH_ZGen` возвращает точку `(x, y)`; она считается умножением точки `p256` под feature `arithmetic` (входит в `ecdsa`), и feature `ecdh` тянул бы `hkdf` без пользы. `ecdh` вернётся, если срезу C2 понадобится KDFe/`diffie_hellman`; решение ADR-0009 о семействе и версиях не меняется.
- **S7-23, срез C2 (policy-сессии, `ContextSave/Load`, `TPM2_HMAC`, `Quote`, `Certify`):** новых пакетов и изменений features нет, `Cargo.toml` и `Cargo.lock` не менялись. Контексты используют `aes`/`cfb-mode` (AES-128-CFB), `hmac`/`sha2` (HMAC-SHA-256, KDFa) срезов A–B; `Quote`/`Certify` — `rsa`/`p256` среза B; `TPM2_HMAC` — `hmac`.
- **S7-23, срез C3 (NV counter/bits/extend, `TPM2_GetTime`, NULL `signHandle`, шифрование параметров, snapshot v3):** новых пакетов и изменений features нет, `Cargo.toml` и `Cargo.lock` не менялись. Шифрование параметров использует уже подключённые `aes` и `cfb-mode` (AES-128-CFB, общая функция с `outPrivate`) и `hmac`/`sha2` (KDFa для XOR и CFB); `TPM2_NV_Extend` — `sha2`. XOR-обфускация, KDFa, формат snapshot — собственные.
- **Фактически подключено в firmware S7-06:** `sha2 =0.11.1` из crates.io для Authenticode SHA-256 с `default-features = false`. Locked-дерево на `x86_64-unknown-none` включает `cfg-if 1.0.5`, `cpufeatures 0.3.1`, `digest 0.11.3`, `block-buffer 0.12.1`, `crypto-common 0.2.2`, `hybrid-array 0.4.15` и `typenum 1.20.1`. `libc 0.2.190` в lockfile относится к другим целям и отсутствует в дереве firmware. SHA-2 собирается c `sha2_backend="soft"`, `alloc` не включён. [Проверка](../reports/STAGE_7_REPORT.md#s7-06--дайджест-authenticode).
- **S7-22:** `od-machine` связывает собственный `od-tpm` с MMIO и напрямую использует уже зафиксированный `zeroize =1.9.1` из crates.io (Apache-2.0 OR MIT, `default-features = false`, feature `alloc`) для очистки host-конфигурации, буфера CRB и временного ответа TPM. Новых пакетов в lockfile нет. Прошивка использует существующий программный SHA-256 из S7-06 для measured boot.
- **S7-23, второй банк PCR:** `od-machine` использует зафиксированный `sha2 =0.11.1` из crates.io (MIT OR Apache-2.0, `default-features = false`) как dev-зависимость для проверки SHA-384 в журнале гостевой прошивки. Набор пакетов основной сборки не меняется.
- **S7-24, общий декодер и host-проверка Auth2:** `od-uefi-security` подключает `der =0.8.3` (`default-features = false`, `oid`, Apache-2.0 OR MIT) и `sha2 =0.11.1` (`default-features = false`, MIT OR Apache-2.0). Feature `verify` добавляет `sha2/oid`, `rsa =0.10.0` (`default-features = false`, `pkcs1v15`, `encoding`, MIT OR Apache-2.0) и `x509-cert =0.3.0` (`default-features = false`, Apache-2.0 OR MIT). `der` разбирает типы DER в собственном PKCS#7 декодере, `rsa` проверяет RSA/SHA-256, `x509-cert` разбирает сертификат и расширения, а логика цепочки и доверия остаётся собственной. `spki =0.8.1` подключён транзитивно для `SubjectPublicKeyInfo`.
- **Изменение locked-дерева S7-24.** Источник пакетов — crates.io, контрольные суммы в workspace `Cargo.lock`. Ветка host verification добавила `base64ct 1.8.3`, `der_derive 0.8.0`, `flagset 0.4.7`, `pem-rfc7468 1.0.0`, `pkcs1 0.8.0`, `pkcs8 0.11.0`, `spki 0.8.1`, `syn 2.0.119` для derive и `x509-cert 0.3.0`. `flagset` — Apache-2.0, остальные новые зависимости используют Apache-2.0 и MIT. В отдельном firmware lock базовое дерево без `verify` добавило `der 0.8.3` и `const-oid 0.10.2`. Boot ROM и RTPE на этом срезе используют базовые форматы без `alloc`. [ADR-0009](../decisions/ADR-0009-vtpm-placement-and-crypto.md), [ADR-0011](../decisions/ADR-0011-secure-boot-keys.md).

- **S7-23, ML-KEM-768:** `ml-kem =0.3.3` из crates.io для примитива FIPS 203 только на host. Features `zeroize` и `hazmat`, `default-features = false`. `hazmat` даёт интерфейс для вызова с `m`, полученным TPM DRBG с проверкой ошибки. Новые пакеты в lockfile — `kem 0.3.0`, `module-lattice 0.2.4`, `sha3 0.12.0`, `shake 0.1.0`, `keccak 0.2.2` и `sponge-cursor 0.1.0`. Все перечисленные пакеты используют Apache-2.0 OR MIT. [Пакет и зависимости](https://docs.rs/crate/ml-kem/0.3.3), [ADR-0009](../decisions/ADR-0009-vtpm-placement-and-crypto.md#ml-kem-768-для-host-s7-23).
- **S7-23, ML-DSA-65 (срез 7):** `ml-dsa =0.1.2` из crates.io (RustCrypto; индекс crates.io 2026-11-20, версия не отозвана, MSRV 1.87; лицензия по `Cargo.toml` крейта — `Apache-2.0 OR MIT`) для примитива FIPS 204 только на host: ключи объектов `TPM_ALG_MLDSA` (сид ξ из 32 октетов, открытый ключ 1952, подпись 3309 октетов), подпись и проверка сообщения с контекстом и внешнего mu (`SignDigest`, `VerifyDigestSignature`, последовательности, аттестация, `PolicySigned`). Features: `default-features = false`, `alloc`, `zeroize` (`alloc` кладёт расширенный ключ (десятки КиБ) в `Box` и подключает `alloc` у `hybrid-array`, `module-lattice` и `signature`; `zeroize` стирает ключ при освобождении). Features `hazmat` у крейта нет, `getrandom`, `rand_core` и `pkcs8` не включены. Транзитивные пакеты: новых нет, `crypto-common 0.2.2`, `ctutils 0.4.8`, `hybrid-array 0.4.15`, `module-lattice 0.2.4`, `shake 0.1.0`, `signature 3.0.0` и `zeroize 1.9.1` уже были в дереве; `Cargo.lock` получил пакет `ml-dsa` и ребро `od-tpm → ml-dsa`. Контрольные суммы в `Cargo.lock`; пакет получен `cargo fetch`, дальше `cargo build/test --offline` проходят. Firmware target не затронут. [ADR-0009](../decisions/ADR-0009-vtpm-placement-and-crypto.md#ml-dsa-65-для-host-s7-23-срез-7).

- **S7-23, RSA-3072, RSASSA-PSS и OAEP с SHA-384/SHA-512 (срез 2a):** новых пакетов и изменений features нет: зависимости и features в `Cargo.toml` не менялись (добавлен только комментарий), `Cargo.lock` не менялся. Назначение — RSAPSS по TPM 2.0 Part 1 (Annex B.7: подпись с солью размера digest; проверка принимает любую длину соли, как эталон), ключи RSA-3072 и OAEP с SHA-384/SHA-512 для `TPM2_RSA_Encrypt/Decrypt`. `rsa =0.10.0` (`default-features = false`, features `pkcs1v15` и `hazmat` прежние): модуль `rsa::pss` (`PrivateKey::pss_sign_prehash_with_rng`, `pss::VerifyingKey::new_with_auto_salt_len` с `PrehashVerifier::verify_prehash`) и `rsa::Oaep` в этой версии собираются без feature, отдельного feature `pss` у `rsa 0.10.0` нет (features крейта по его `Cargo.toml`: `default`, `encoding`, `getrandom`, `hazmat`, `pkcs1v15`, `pkcs5`, `serde`, `std`), поэтому он не добавлялся. Ключ RSA-3072 создаёт тот же `PrivateKey::new` из DRBG `od-tpm` с `bit_size = 3072`; соль PSS и blinding берутся из того же DRBG. Firmware target не затронут. P-384 и ML-DSA в срез не входят (отдельные срезы с ревью зависимостей).

- **S7-23, ECC P-384 (срез 6):** `p384 =0.14.0` из crates.io (RustCrypto, та же линейка, что `p256 =0.14.0`; индекс crates.io, версия не отозвана, MSRV 1.85; лицензия по `Cargo.toml` крейта — `Apache-2.0 OR MIT`). Назначение: ECDSA (подпись и проверка по дайджесту SHA-256/384/512, детерминированный nonce по схеме RFC 6979 с хешем кривой), `TPM2_ECDH_ZGen`/`ECDH_KeyGen` (умножение точки) и ключи NIST P-384 для `od-tpm`. Features: `default-features = false`, `ecdsa` (как у `p256`; он включает `arithmetic` и `sha384`; `ecdh` не включён по той же причине, что у `p256`: нужна точка `(x, y)`, а не только `x`). Транзитивные пакеты: новый только `fiat-crypto 0.3.0` (лицензия «MIT OR Apache-2.0 OR BSD-1-Clause»; исходный код без зависимостей). Это зависимость `p384` только при `cfg(p384_backend = "fiat")`: в `Cargo.lock` пакет присутствует, но в сборку `od-tpm` не входит (`cargo tree -p od-tpm -e normal` его не показывает); по умолчанию арифметику поля даёт бэкенд `bigint` (`crypto-bigint`, уже в дереве); `ecdsa 0.17.0`, `elliptic-curve 0.14.3`, `primefield 0.14.0`, `primeorder 0.14.0` и `sha2 0.11.1` уже были в дереве (общие с `p256`), `Cargo.lock` получил пакеты `p384` и `fiat-crypto` и ребро `od-tpm → p384`. Контрольные суммы в `Cargo.lock`; пакеты получены `cargo fetch`, дальше `cargo build/test --offline` проходят. Firmware target не затронут (P-384 только на host). В ADR-0009 решение 2 `p384` перечислен в таблице крейтов и в подразделе «ECC P-384 для host S7-23 (срез 6)».

Собственными остаются протокол TPM, KDFa/KDFe, HMAC-DRBG, логика PKCS#7/Authenticode и политика цепочки сертификатов. Добавление crate'а сверх этого перечня, смена версии или features требует правки ADR-0009.

### `serde_json` в `od-machine` (S6-19, коммит `bd578de`)

- Назначение: разбор JSON fixture корпуса litmus загрузчиком (`serde_json::Value`, без `derive`); альтернатива — свой разбор JSON — отвергнута как большая и хрупкая.
- Версия: `=1.0.151`, источник — crates.io; та же версия, что в `od-host`, `od-testkit`, `tools/bench`, `tools/runner`, `tools/x86-runner`.
- Лицензия: MIT OR Apache-2.0. Features: по умолчанию.
- Категория: обычная зависимость `od-machine` (`[dependencies]`; до S6-19 была dev-зависимостью).
- Транзитивные: `itoa`, `memchr`, `serde_core`, `zmij`; запрещённых компонентов нет.
- Полное решение этапа 6: [MACHINE_CONTRACT.md](../specs/MACHINE_CONTRACT.md), раздел с записью «Зависимость `serde_json` … изменение S6-19»; запись внесена в эту политику замечанием S7-40.

### `sha2` и `serde_json` в `od-host` для S11-27

- `sha2 =0.11.1` (crates.io, MIT OR Apache-2.0, `default-features = false`) стал прямой runtime-зависимостью `od-host`: SHA-256 полного снимка диска инструментов и файлов внутри него. Примитив уже использовался в workspace; формат образа и правила проверки определяет наш код.
- `serde_json =1.0.151` (crates.io, MIT OR Apache-2.0, features по умолчанию) стал прямой runtime-зависимостью `od-host` для канонического встроенного manifest образа. Пакет уже использовался в workspace; схема manifest и пределы остаются собственным контрактом. Стандартная библиотека не предоставляет JSON-кодек или SHA-256.
- `od-image-tool` получил внутреннюю dev-зависимость от `od-machine` только для интеграционного теста read-only NVMe backend. Новых внешних пакетов и features в `Cargo.lock` нет: добавлены рёбра к уже закреплённым версиям `sha2` и `od-machine`. Существующие внешние транзитивные пакеты SHA/JSON, в том числе `digest`, `crypto-common`, `block-buffer`, `cpufeatures`, `serde_core`, `itoa`, `memchr` и `zmij`, не содержат реализаций NVMe, GPT/FAT или прошивки. Связанный host-only контракт — [ADR-0030](../decisions/ADR-0030-guest-agent-delivery.md).

### JSON в `od-storage` для снимков остановленной VM

Для метаданных снимка подключены `serde =1.0.229` с `derive` и `serde_json =1.0.151` с настройками по умолчанию. Обе зависимости из crates.io, лицензии MIT OR Apache-2.0. Схему и проверки задаёт `cold_snapshot.rs`. Версии уже закреплены в `Cargo.lock`. Транзитивные зависимости включают `serde_core`, `serde_derive`, `proc-macro2`, `quote`, `syn`, `unicode-ident`, `itoa`, `memchr` и `zmij`. Новых внешних пакетов в workspace нет.

### `libc` в `od-runner` для S8-24

- `libc =0.2.190` (crates.io, MIT OR Apache-2.0, `default-features = false`, дополнительных features нет) стал прямой зависимостью `od-runner` для Unix. Эта версия уже закреплена в workspace через `od-host`.
- Используются системные флаги `O_NOFOLLOW` и `O_NONBLOCK` при открытии файла TPM state, чтобы не следовать по символической ссылке и не блокироваться на FIFO до проверки открытого дескриптора. Формат TPM state и правила его передачи остаются собственными.

### Подпись тестового драйвера дисплея (S10-22)

[Сценарий подписи](../../tools/build/build_display_package.py) вызывает
внешние программы только при явной подготовке носителя. Для проверки
на macOS использованы [osslsigncode 2.16](https://github.com/mtrojnar/osslsigncode/releases/tag/2.16)
(GPL-3.0-or-later, готовая сборка Homebrew для arm64, Authenticode PE)
и [OpenSSL 4.1.0](https://github.com/openssl/openssl/releases/tag/openssl-4.1.0)
(Apache-2.0, Homebrew, генерация ключа и сертификата, библиотека для
osslsigncode). Использованы обычные команды CLI без сетевого сервиса
меток времени. В варианте для WDK каталог создаёт штатная программа
Inf2Cat, подпись выполняет SignTool. Программы и их библиотеки не входят
в приложение, исходники драйвера или носитель с готовым подписанным пакетом.

Отдельный [локальный набор для тестовой VM](../testing/DISPLAY.md#s10-22-first-boot)
собирается из уже полученных пользователем архивов разработки Microsoft.
Из [Microsoft.Windows.WDK.x64 10.0.26100.6584](https://www.nuget.org/packages/Microsoft.Windows.WDK.x64/10.0.26100.6584)
используются Inf2Cat для x86 и сопутствующие библиотеки и данные,
из [Microsoft.Windows.SDK.CPP 10.0.26100.9457](https://www.nuget.org/packages/Microsoft.Windows.SDK.CPP/10.0.26100.9457)
— SignTool для x64 и его зависимости. Это инструменты Microsoft с условиями
WDK (`LICENSE.txt` архива) и [Windows SDK](https://aka.ms/WinSDKLicenseURL).
Назначение — локальная разработка и тестирование собственного драйвера
в изолированной Windows. [Сборщик](../../tools/build/make_display_test_kit.py)
фиксирует SHA-256 обоих архивов и список извлекаемых файлов.
Не включать архивы, образ комплекта или ключи в Git и распространяемые сборки.

## Происхождение собственных данных

Собственные таблицы, генераторы и тестовые fixtures должны сопровождаться указанием исходного публичного стандарта или спецификации, её редакции и правил преобразования в проектный формат. Нельзя переносить сторонние исходники, таблицы или тестовые данные без зафиксированного разрешённого происхождения. Для каждого результата теста сохраняется способ его воспроизведения.

## Архитектура и производительность

Границы CPU, UI и процессов определяются ответственностью компонентов, изоляцией сбоев и явными интерфейсами. Любое решение, влияющее на критичный по производительности участок, принимается по повторяемым замерам целевого сценария с проверкой корректности; теоретическая сложность служит гипотезой, а не результатом.

Если применимая лицензия, происхождение или категория зависимости неясны, пакет не добавляется до прояснения вопроса и фиксации решения.
