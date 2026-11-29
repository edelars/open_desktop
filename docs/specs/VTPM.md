# Контракт собственного vTPM 2.0

Дата создания 7 ноября 2026 года. Ограниченный профиль фазы A принят по
результатам независимого ревью 2026-11-18.

Срезы фазы B входят в текущую ветку. Коммиты и результаты проверок сведены
в [отчёте этапа 7](../reports/STAGE_7_REPORT.md#s7-23--реализация-и-проверки-фазы-b).
Проверены legacy-шаблоны EK по TCG EK Credential Profile 2.7. Для завершения
S7-23 требуется закрыть обязательные требования PTP 1.07. Издатель EK и
проверка доверия Windows (T-04) отслеживаются отдельно. [ISSUE-599](../KNOWN_ISSUES.md#issue-599), [ISSUE-598](../KNOWN_ISSUES.md#issue-598).
Реализация CRB, таблицы TPM2, TCG2,
measured boot и журнала событий относится к S7-22. Границы TPM/PTP для
фазы A перечислены в [ISSUE-510](../KNOWN_ISSUES.md#issue-510-s7-21-phase-a-acceptance-scope).
Раздел «Состояние и границы» закреплён [ADR-0009](../decisions/ADR-0009-vtpm-placement-and-crypto.md).

Нормативные редакции: TPM 2.0 Library version 185, PC Client Platform TPM Profile 1.07 Errata 1.1 ([VIRTUAL_BOARD.md](VIRTUAL_BOARD.md), «Нормативные источники и редакции»). Что именно из них сверено — раздел «Источники и сверка» ниже.

## Целевой профиль PC Client PTP 1.07

2026-11-19 владелец подтвердил PTP 1.07 как цель S7-23. Ниже зафиксирована точка отсчёта для реализации. Указанные настройки — целевой профиль. Фактически объявленные возможности остаются привязаны к проверенной реализации. [ADR-0009, решение 3](../decisions/ADR-0009-vtpm-placement-and-crypto.md#решение-3-профиль-команд), [PTP 1.07](https://medias.cdn.trustedcomputinggroup.org/production/PC_Client_Specific_Platform_TPM_Profile_for_TPM_2p0_v1p07_Pub_5643562943.pdf), [Errata 1.1](https://medias.cdn.trustedcomputinggroup.org/production/TCG_Errata_v1_1_for_PTP_1_07_pub_f1aca71996.pdf).

| Область | Что требуется | Состояние и необходимые проверки |
|---|---|---|
| §4.2, таблица 2, и §4.6.4 | Свойства `TPM_PT`, как минимум два одновременно загруженных ML-DSA-объекта максимального поддерживаемого набора, минимум шесть NV-счётчиков (два с `ORDERLY`) и два PIN-индекса | Сверить свойства и доступные ресурсы на предельных размерах. Срез 3: `ORDERLY` у счётчиков, PIN-индексы и недостающие свойства Table 2 реализованы (см. «Фаза B, срез 3»). Срез 7: отдельного лимита на ML-DSA-65 нет, объекты ML-DSA занимают общие слоты объектов; `HR_TRANSIENT_AVAIL` — минимум свободных слотов объектов и sequence (см. «Фаза B, срез 7»). |
| Таблицы 3 и 4 | Обязательные хеши SHA-256/384/512, RSA-3072, RSASSA/PSS/OAEP, ECDSA/ECDH NIST P-256 и P-384, AES-128/256-CFB, SYMCIPHER, ML-KEM-768 или 1024, ML-DSA-65 или 87 и остальные `M`. SHA-1 — `N` | Проверить каждый заявленный алгоритм в поддерживаемых контекстах команд, включая размер ключа и схемы, `TestParms`, capabilities, восстановление существующих ключей и воспроизводимые внешние векторы. AES-128/256-CFB проверены для сессий, Storage keys, дублирования и credential. SHA-256, SHA-384 и SHA-512 работают как `nameAlg` объектов, `authHash` сессий, хеш подписей и политик. Реализованы RSA-3072, ECC P-384 и самостоятельные объекты SYMCIPHER. ML-DSA-65 (срез 7): объекты, `SignDigest`/`VerifyDigestSignature` с внешним mu, последовательности, аттестация и `PolicySigned`; наборы 44 и 87 не реализованы. |
| §4.7, PCR и firmware event log | Два банка по умолчанию SHA-256 и SHA-384. По 24 PCR на банк с `PCR_Allocate` и переназначением при старте | Оба банка включены по умолчанию. `PCR_Allocate` принимает целые банки и применяет выделение при следующем `_TPM_Init`. |
| §4.9, self-tests | `SelfTest(NO)` возвращает `TPM_RC_TESTING` при оставшихся проверках с продолжением тестирования. `SelfTest(YES)` возвращает результат полного прогона | Текущий профиль завершает проверки на `Startup`, поэтому работоспособный TPM возвращает успех на `SelfTest(NO)` и пустой список на `IncrementalSelfTest`. Проверки нужно расширять вместе с алгоритмами и схемами профиля. |
| §5.2, таблица 16 | 101 команда `TPM2_*` категорий `M`/`MD` и 4 платформенных сигнала `M` | Объявлены все 101 кодов из списка. Для объявленных команд проверить обязательные варианты объектов, алгоритмов, схем, сессий и отказов. `_TPM_Init` и `_TPM_Hash_Start/Data/End` доступны платформенной стороне, включая измерение PCR17 и сохранение establishment. Гостевой D-RTM требует доверенного производителя этих сигналов. |
| §6, CRB | Locality 0 допустима при `CapLocality=0`. Размеры команды/ответа и транспорт должны покрывать весь реализуемый профиль | CRB revision 3 передаёт до 8192 байт чанками через MMIO-окно в 3968 байт. Проверены транспорт и EFI. Кадры с подписью ML-DSA-65 проверены на уровне `od-tpm` (срез 7); проход через устройство CRB и гостя остаётся частью приёмки. При `CapLocality=1` применяются требования к арбитражу дополнительных software localities и Seize. |
| §4.10, обновление TPM | Механизм firmware upgrade обязателен. При Library-defined варианте обязательна пара `FieldUpgradeStart`/`FieldUpgradeData` | Host lifecycle, решение 6 ADR-0009, v3…v8 читаются, FieldUpgrade* — O, не реализованы. Команды `FieldUpgradeStart`/`FieldUpgradeData`/`FirmwareRead` отвечают `TPM_RC_COMMAND_CODE`; снимок вне диапазона версий отвергается (см. «Состояние и границы»). |
| §4.6.3, EK | При vendor preprovisioning нужен комплект RSA-3072 или P-384 вместе с ML-KEM в установленном профилем сочетании | Legacy L-1/L-2 и хранение DER проверены; шаблоны High Range H-6 (RSA-3072), H-3 (P-384) и H-27 (ML-KEM-768) реализованы (см. раздел EK). Предустановка сертификатов, issuer и production provisioning не сделаны: решение владельца, ISSUE-598. |

Errata 1.1 уточняет применимость ECC для `Encapsulate`/`Decapsulate`, рекомендацию о трёх наборах ML-DSA и опциональность external μ. Обязательные коды остаются в инвентаре. Результат приёмки требует host-векторов, проверки ошибок и capability, подтверждения сохранения при reset/restore и гостевого CRB/TCG2 прогона на целевом профиле. [Errata 1.1, §§2.1–2.3 и 3.2](https://medias.cdn.trustedcomputinggroup.org/production/TCG_Errata_v1_1_for_PTP_1_07_pub_f1aca71996.pdf).

### Платформенные сигналы H-CRTM

Владелец `LoadedFirmwareBoard` получает `tpm_platform_port()` для
сигналов `HASH_START`, `HASH_DATA`, `HASH_END` и `resetEstablishment`.
В этот интерфейс передаются биты `TPM_LOC_CTRL` вместе с кадром данных
locality 4. Кадр `HASH_DATA` содержит длину BE16 и до 3966 байт сообщения.
Запись с `HASH_DATA | HASH_END` обрабатывает данные перед завершением.
Доступ принадлежит платформе. Записи гостя в страницы localities 3 и 4
на доверенный путь не попадают. `HASH_START` принимается после освобождения
обычной locality 0. На время измерения локальность 4 удерживается платформой.
При нехватке контекста освобождается последний слот последовательности.

До `Startup(CLEAR)` завершённый S-HCRTM задаёт `PCR0 = H(0…04 || H(data))`
в активных банках. `Startup(STATE)` сверяет наличие S-HCRTM с предыдущим
запуском и восстанавливает сохранённый PCR0. После Startup сигнал D-RTM
устанавливает PCR17–22 в ноль перед `PCR17 = H(0…00 || H(data))`. На
`HASH_END` увеличиваются `restartCount` и `pcrUpdateCounter`, а сохранённое
`Shutdown(STATE)` становится недействительным. Момент обновления
`restartCount` выбран по специальной норме Part 3 §22.11. Указание Part 1
§33.5 связывает его с `HASH_START`.

CRB показывает establishment одинаково во всех окнах. Завершение D-RTM
устанавливает это состояние перед записью PCR. Флаг сохраняется в v7 и
переживает Init, Startup и Clear. В состоянии Ready или Idle доверенная
locality 3 или 4 может сбросить флаг. Этим выполнено нормативное правило
PTP §6.5.3.5.1 о постоянстве, включая случаи нового Startup. Ошибка размера
активного кадра прекращает измерение и включает failure mode. Для запуска
D-RTM из гостевой ОС нужен доверенный источник платформенных сигналов.
[TPM Library v185 Part 1 §§31.1–31.3, 33.5](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf),
[Part 3 §§22.9–22.11](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf),
[PC Client PTP 1.07 §§5.3.1 и 6.5.3.5](https://www.trustedcomputinggroup.org/resources/documents/pc-client-platform-tpm-profile-ptp-specification).

### ML-KEM-768 и команды KEM

`TPM_ALG_MLKEM` имеет тип `0x00A0`. `TPM_PT_ML_PARAMETER_SETS` объявляет
ML-KEM-768 с идентификатором `0x0002`. В `TPMS_MLKEM_PARMS` идут
симметричные параметры и набор. Для создаваемых unrestricted decrypt
ключей симметричные параметры равны NULL. В открытой части хранится
канонический 1184-байтовый ключ, в чувствительной части `d || z`
длиной 64 байта. `Import` и восстановление проверяют соответствие
открытого ключа seed. `CreatePrimary` использует все 64 байта Primary Seed.
Обычный `Create` использует DRBG текущего TPM. Закрытый контейнер,
ContextSave и snapshot v8 сохраняют канонический seed.

`Encapsulate` (`0x1A7`) принимает загруженный открытый ключ и возвращает
32-байтовый секрет, затем 1088-байтовый шифротекст. Атрибуты ключа
для этого публичного вызова не требуются. `Decapsulate` (`0x1A8`)
использует роль USER для unrestricted ключа с `decrypt`. Шифротекст
должен иметь длину 1088 байт. Вариант с изменённым шифротекстом допустимой
длины возвращает секрет implicit rejection согласно FIPS 203. Ответы
обеих команд поддерживают шифрование секрета. `Decapsulate` также
принимает шифрование входного шифротекста.

Номенклатура `TestParms` ограничена набором ML-KEM-768 и симметричным
алгоритмом NULL или AES-128/256-CFB (последний — для restricted decrypt),
а также SYMCIPHER с AES-128/256-CFB. Ключ может быть объектом `Certify` с
классическим ключом подписи.

**Restricted ML-KEM Storage parent (срез 5).** Ключ с `restricted` и
`decrypt`, без `sign`, и `symmetric` AES-128/256-CFB — родитель. Его
`seedValue` (один дайджест `nameAlg`, как у RSA и ECC) защищает `outPrivate`
детей обычным образом (Part 1 §§20.3–20.5). KEM участвует только там, где
seed передаётся получателю. Это labeled KEM (Part 1 §8.4.5.2, таблица 5;
§47.4, уравнение 67):
`seed = KDFa(nameAlg, K, label, ciphertext, publicKey, 8 × размер дайджеста)`.
K — 32-байтовый секрет ML-KEM, `ciphertext` — 1088 октетов целиком (это же
содержимое `TPM2B_ENCRYPTED_SECRET`), `publicKey` — 1184 октета. В KDFa
идут только содержимое буферов без размеров; KDFa сама добавляет нулевой
октет после метки.

| Протокол | Метка | Сверено с текстом v185 |
|---|---|---|
| MakeCredential/ActivateCredential | `IDENTITY` | да, таблица 5 Part 1 |
| Соль StartAuthSession | `SECRET` | да, таблица 5 |
| Duplicate/Import (Rewrap не реализован) | `DUPLICATE` | да, таблица 5 |

NOT VERIFIED: §47.4 называет K «64-байтовым секретом». У FIPS 203 и у
`Encapsulate` профиля секрет 32 байта, KDFa принимает его как есть. Код
ошибки неверного размера шифротекста — `TPM_RC_VALUE` (параметр
`inSymSeed`/`secret`/`encryptedSalt`), больше 1088 октетов — `TPM_RC_SIZE`;
изменённый шифротекст правильной длины даёт другой seed (implicit rejection
FIPS 203) и `TPM_RC_INTEGRITY` на HMAC. Независимая проверка (OpenSSL 4.1.0:
инкапсуляция и декапсуляция по seed `d || z`; Python `hmac`) закреплена
векторами в `tests_symcipher_mlkem.rs`.

**SYMCIPHER (срез 5).** Тип `0x0025`, параметры — `TPMT_SYM_DEF_OBJECT`:
AES, 128 или 256 бит, CFB (иначе `TPM_RC_VALUE` для длины, `TPM_RC_MODE` для
режима, `TPM_RC_SYMMETRIC` для NULL и других алгоритмов).
`unique = H(seedValue || key)` (Part 1 уравнение 48). Ключ либо создаёт TPM,
либо передаёт вызывающий в `inSensitive.data` (не больше размера ключа, иначе
`TPM_RC_SIZE`; короче — дополняется нулями со старшего конца). Шифрование
данных (`EncryptDecrypt`) не входит в профиль. Объект с `restricted` и
`decrypt` — Storage parent; секрет он не разделяет, поэтому не может быть
новым родителем `Duplicate` и ключом `MakeCredential`/`ActivateCredential`
(NOT VERIFIED: код `TPM_RC_TYPE`). `TPM_ALG_SYMCIPHER` (`0x0025`) входит в
`TPM_CAP_ALGS` с битом `object` (NOT VERIFIED). Выпуск производственного EK и
PQC-подпись остаются в ISSUE-599.
[TPM Library v185 Part 2 §§11.2.6, 12.2.3.8](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-2-Structures_Version-185_pub.pdf),
[Part 3 §§14.10–14.11](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf),
[FIPS 203](https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.203.pdf).

### AES-256-CFB для сессий

`TPM2_StartAuthSession` принимает `AES/256/CFB` для SHA-256-сессий.
Для шифрования первого `TPM2B` вычисляется
`KDFa(SHA-256, sessionValue, "CFB", nonceNewer, nonceOlder, 384)`.
Первые 32 байта образуют ключ AES, следующие 16 байт — IV. Размер
буфера передаётся открыто. `cpHash` и `rpHash` включают шифротекст.
Неподдерживаемый размер ключа возвращает `TPM_RC_VALUE` для параметра
4, неподдерживаемый режим — `TPM_RC_MODE` для того же параметра.
`ContextSave` и `ContextLoad` сохраняют выбор алгоритма сессии.
Форматы NULL, XOR и AES-128 используют прежние значения в контексте.
Выбор AES для контейнеров объектов описан в
[разделе о Storage keys](#aes-256-cfb-для-storage-keys).
[TPM Library v185 Part 1 §18](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf),
[Part 2 §11.1.2](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-2-Structures_Version-185_pub.pdf),
[результаты проверки](../reports/STAGE_7_REPORT.md#s7-23--aes-256-cfb-для-сессий).

### AES-256-CFB для Storage keys

RSA-2048, RSA-3072 и P-256 Storage keys с `nameAlg=SHA-256` принимают
`TPMT_SYM_DEF_OBJECT` с AES-128/256-CFB. Storage key определяет
алгоритм при создании и загрузке `outPrivate`, при `ObjectChangeAuth`,
для внешней части дубликата и для credential. Длина результата
`KDFa(SHA-256, seed, "STORAGE", Name, NULL, keyBits)` равна длине
ключа AES. IV контейнера `outPrivate` имеет длину 16 байт, внешняя обёртка
дубликата и credential используют 16 нулевых байт. Проверка HMAC
предшествует дешифрованию. Форматы AES-128, контекста и snapshot v8
сохраняются.

При `TPM2_Create` дочерний Storage key с установленным `fixedParent`
должен совпадать с родителем по `nameAlg` и симметричным параметрам.
`Create` возвращает `TPM_RC_HASH` или `TPM_RC_SYMMETRIC` для
`inPublic` при несовпадении. `Load` продолжает проверять целостность
и соответствие закрытой части опубликованному ключу.
[TPM Library v185 Part 3 §§12.1–12.2](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf).

Алгоритм внутренней обёртки Duplicate/Import задаётся отдельно.
Ключ AES имеет длину 16 или 32 байта. Duplicate генерирует ключ
выбранной длины при пустом `encryptionKeyIn` и возвращает его через
`encryptionKeyOut`. Самостоятельные объекты SYMCIPHER описаны в разделе «ML-KEM-768 и команды KEM».
[TPM Library Part 1 §§20–22](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf),
[результаты проверки](../reports/STAGE_7_REPORT.md#s7-23--aes-256-cfb-для-storage-keys).

### Проверка параметров объектов

`TPM2_TestParms` (`0x18A`) принимает один `TPMT_PUBLIC_PARMS` и возвращает пустой ответ при успехе. Он использует тот же декодер параметров, что и `TPMT_PUBLIC`. Покрыты RSA-2048 и RSA-3072 с экспонентой по умолчанию или 65537, NIST P-256 и P-384, KEYEDHASH с NULL или HMAC-SHA256, SYMCIPHER, ML-KEM-768 и ML-DSA-65 (с `allowExternalMu` 0 и 1). Проверяются доступные схемы, симметричные параметры и хеши. Ключи RSASSA, RSAPSS и ECDSA со схемой на SHA-256, SHA-384 или SHA-512 принимают `TestParms`, `Create` и команды подписи, аттестации и проверки. Проверки атрибутов объекта, родителя, `nameAlg`, policy и уникального поля выполняются при работе с полным `TPMT_PUBLIC`. Команда объявлена в `TPM_CAP_COMMANDS` без handles и шифруемых параметров. Обычный вызов не меняет persistent state и поток случайных чисел. Вызов с сессией аудита остаётся за общим расширением dispatcher. [TPM Library v185, Part 3 §30.3](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=337), [ISSUE-599](../KNOWN_ISSUES.md#issue-599).

`TPM2_ECC_Parameters` (`0x178`) возвращает `TPMS_ALGORITHM_DETAIL_ECC` для NIST P-256 и P-384 с рекомендуемым KDF1-SP800-56A (SHA-256 для P-256, SHA-384 для P-384), `sign=NULL`, шестью числами (по 32 октета для P-256, по 48 октетов для P-384) и кофактором `01`. Неподдерживаемая кривая даёт `TPM_RC_CURVE` для первого параметра. `TPM2_ECDH_KeyGen` (`0x163`) использует загруженный публичный ключ P-256 или P-384, включая ключ без sensitive area и ключ для подписи. Генерирует одноразовый скаляр из DRBG методом с дополнительными случайными битами (Part 1 v185 §44.6) и возвращает две `TPM2B_ECC_POINT`, сначала общую точку, затем одноразовую публичную. Команда не выделяет объектный handle и не меняет persistent state. Обе команды проверены без сессии. `ECDH_KeyGen` также поддерживает шифрование `zPoint` дополнительной сессией. Сессии аудита работают с обеими командами через общий dispatcher. [TPM Library v185, Part 3 §§14.4, 14.6](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf), [TCG Algorithm Registry v1.35 §5.2.4](https://medias.cdn.trustedcomputinggroup.org/production/TCG_Algorithm_Registry_Family_2_0_Level_00_Revision_1_35_pub_9c67cf7b1f.pdf), [NIST SP 800-186 §3.2.1.3](https://nvlpubs.nist.gov/nistpubs/SpecialPublications/NIST.SP.800-186.pdf).

### Дополнительные сессии шифрования параметров

В области авторизации помещается до трёх сессий. Первые сессии авторизуют обязательные handles. Последующие HMAC- и policy-сессии могут установить `decrypt`, `encrypt` или оба атрибута. Дополнительная сессия использует только `sessionKey` в HMAC и KDFa. Она сохраняет policy assertions и не участвует в DA. `cpHash` включает имена всех handles из заголовка команды, в том числе не требующих авторизации. Хеши команды и ответа покрывают шифротекст. HMAC первой сессии включает nonce других сессий шифрования по правилам привязки. [TPM Library v185, Part 1 §§16.6.3.4, 16.7, 19](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf).

`TPM_ST_SESSIONS` требует `authorizationSize` не менее девяти байтов. Пустая, усечённая или переполненная область даёт `TPM_RC_AUTHSIZE`. `Startup`, `FlushContext`, `ContextSave` и `ContextLoad` со сессиями дают `TPM_RC_AUTH_CONTEXT`. Дополнительная парольная, trial-сессия или сессия без применимого назначения даёт `TPM_RC_ATTRIBUTES`. При неверном HMAC дополнительной сессии TPM возвращает `TPM_RC_BAD_AUTH` с её номером. [TPM Library v185, Part 3 §5.5](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf).

В `ECDH_KeyGen` шифруется содержимое первой `TPM2B_ECC_POINT` (`zPoint`). Размер `zPoint` и вся `pubPoint` остаются открытыми. В `StartAuthSession` защищаются `nonceCaller` и `nonceTPM`, в `GetTestResult` — содержимое `outData`. [TPM Library v185, Part 3 Tables 12–15, 48–49](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf), [ISSUE-599](../KNOWN_ISSUES.md#issue-599).

### Потоковое вычисление HMAC

`TPM2_HMAC_Start` (`0x15B`) по авторизации keyed-hash ключа создаёт transient-объект со своим `authValue`. Для открытого по схеме ключа требуется указать SHA-256. Для ключа с HMAC-SHA-256 допустим также `TPM_ALG_NULL`. Команда принимает шифрование первого параметра `auth`. Состояние HMAC хранится в существующих трёх sequence-слотах. Оно продолжает работать после выгрузки исходного ключа.

`SequenceUpdate` добавляет фрагменты без накопления сообщения в памяти. `SequenceComplete` принимает последний фрагмент, возвращает HMAC и NULL Hashcheck ticket и освобождает слот. Код ошибки при неверном `authValue` или вызове `EventSequenceComplete` сохраняет состояние sequence. SHA-256 и буфер HMAC очищаются при освобождении объекта. Контекст sequence сохраняется и восстанавливается через `ContextSave`/`ContextLoad` (раздел о контекстах). [TPM Library v185, Part 3 §17.2](https://trustedcomputinggroup.org/resource/tpm-library-specification/).

### Аттестация создания объекта

`TPM2_CertifyCreation` (`0x14A`) проверяет HMAC билета по Name объекта и предоставленному `creationHash`. Авторизацию требует только первый handle подписи. В `TPMS_CREATION_INFO` возвращаются Name и хеш создания. `TPMS_ATTEST` подписывается RSA или ECC, а при `signHandle = TPM_RH_NULL` возвращает NULL Signature. Доступны шифрование входного `qualifyingData` и выходного `certifyInfo`.

`Create` и `CreatePrimary` в иерархии Null выдают непустой билет для текущего цикла TPM с `nullProof`. Пустой NULL-тикет предыдущего профиля и билеты с изменёнными Name, хешем или HMAC отвергаются с `TPM_RC_TICKET`. Формат persistent snapshot сохраняется. [TPM Library v185, Part 1 §34.4.4, Part 2 Tables 110 и 149, Part 3 §18.3](https://trustedcomputinggroup.org/resource/tpm-library-specification/).

### Аудит сессий и аттестация

Дополнительная HMAC-сессия SHA-256 с флагом `audit` ведёт дайджест `SHA256(old || cpHash || rpHash)` только для успешных команд. Если параметры защищены шифрованием, используются хеши байтов команды и ответа на проводе. Первый успешный аудит снимает привязку сессии и начинает эксклюзивную последовательность с нулевого дайджеста. `auditReset` начинает новую последовательность. Отклонённая команда сохраняет дайджест, nonce и эксклюзивность. Ответ возвращает фактический `auditExclusive`, очищает `auditReset` и включает полученные атрибуты в HMAC.

Успешная команда, допускающая сессии, прекращает текущую эксклюзивную последовательность, если прошла без её аудита. `ReadClock` допускает аудит согласно Part 3, Table 232. `ContextSave` и `ContextLoad` сохраняют дайджест и резерв слота. `FlushContext` или успешная команда с очищенным `continueSession` освобождает сессию. Дайджест хранится в версионированном хвосте зашифрованного и аутентифицированного session context. Прежний формат context декодируется без дайджеста.

`GetSessionAuditDigest` требует авторизацию Endorsement и ключа подписи. Третий handle входит в cpHash как Name сессии. Ответ содержит `TPMS_ATTEST` с `TPMS_SESSION_AUDIT_INFO`, состояние эксклюзивности и дайджест до обновления текущей командой. При `signHandle = TPM_RH_NULL` возвращается NULL Signature. Поддерживаются RSASSA и ECDSA текущего профиля, а также защита `qualifyingData` и `auditInfo`. HMAC-сессия с `audit` может одновременно авторизовать handle в любой позиции. Policy- и trial-сессия с `audit`, а также вторая audit-сессия в команде получают `TPM_RC_ATTRIBUTES` с номером сессии, `auditExclusive` без эксклюзивности — `TPM_RC_EXCLUSIVE`. Ключ HMAC команды и ответа первого аудита привязанной сессии — `sessionKey` без `authValue` (Equation 22); после ответа привязка снимается, и со следующей команды `authValue` входит в ключ (Part 1 rev 01.83 §20.1). Команда, меняющая `authValue`, отвечает ключом с новым значением. Ошибка авторизации или DA lockout не продлевает дайджест и не меняет nonce и эксклюзивность. Привязка к объектам и NV и salted-сессии реализованы; аудит policy-сессией отвечает `TPM_RC_ATTRIBUTES`, как описано выше. Сверено: текст Part 1 rev 01.83 §§18.6.1 (Table 6), 18.6.4, 19.6.1, 19.6.10, 20.1 и Errata 1.5, п. 2.15. NOT VERIFIED: нумерация этих пунктов в v185 и Part 2 v185 Table 38. Причина: сетевой доступ к TCG в сессии ревью 2026-11-21 был недоступен; Part 4 не читалась. Из v185 подтверждено чтение только Part 1 §44.6 и §11.5 и Part 2 Table 6 и Table 42, к ключу ответа аудита они не относятся. Ключ ответа первого аудита привязанной сессии текст определяет неоднозначно: выбор реализации и тест записаны как [неоднозначность A-1](#неоднозначность-a-1-ключ-ответа-при-первом-аудите-привязанной-сессии). [TPM Library v185, Parts 1 §§18.6, 19.6, 20, 2 Table 38, 3 §18.5](https://trustedcomputinggroup.org/resource/tpm-library-specification/).

#### Неоднозначность A-1: ключ ответа при первом аудите привязанной сессии

**Ситуация.** HMAC-сессия начата с `bind` на сущность с `authValue` (например, Owner) и первой же командой одновременно авторизует эту сущность и аудирует (позиция сессии в команде свободна, Part 1 rev 01.83 §19.6.1). Часть 1 §20.1 говорит, что привязка снимается при первом использовании сессии для аудита, и последующие авторизации включают `authValue` в ключ (Equation 21 вместо 22). Текст не определяет явно, снята ли привязка уже к моменту расчёта HMAC ответа той же команды. Errata 1.5, п. 2.15 называет этот случай ошибкой референсного кода в HMAC ответа последующих авторизаций, но не задаёт ключ ответа.

**Варианты.** (1) **Выбран:** ключ HMAC ответа равен ключу HMAC команды, то есть `sessionKey` без `authValue`; привязка снимается после построения ответа. Основание: §19.6.10 даёт один ключ на команду и ответ. (2) Отвергнут: ответ подписан ключом `sessionKey || authValue`, потому что привязка якобы уже снята.

**Последствия выбора.** Клиент, считающий ответный HMAC по варианту (2), отвергнет ответ TPM первой аудированной команды. Со следующей команды оба чтения совпадают: привязки нет, `authValue` входит в ключ. Команда, меняющая `authValue`, отвечает ключом с новым значением.

**Реализация и тесты.** `crates/od-tpm/src/dispatch.rs` (`classify_sessions`, построение ответа: `used_auth` описывает ключ команды, `session.bound` к этому моменту уже пуст). Выбор закреплён тестом `first_audit_of_a_bound_session_answers_with_the_session_key_alone` (`tests_session_audit.rs`): HMAC ответа пересчитан из байтов ответа независимо от `check_hmac_ack`, равен варианту (1) и отличается от варианта (2); после ответа привязка снята. Сценарий с несколькими командами — `session_audit_bound_session_authorizes_owner_then_includes_the_auth_value`.

**Не проверено.** Поведение референсной реализации TCG и Windows TBS на этом случае не наблюдалось. Если трасса Windows TBS (S7-32, [ISSUE-598](../KNOWN_ISSUES.md#issue-598)) покажет другой ключ ответа, выбор переключается одной ветвью в `dispatch.rs`, а тест меняется вместе с ним. Нумерация пунктов v185 и Part 2 v185 Table 38 не сверены (причина и перечень прочитанного из v185 — выше и в разделе «Источники и сверка»).

### Аттестация содержимого NV

`TPM2_NV_Certify` (`0x184`) авторизует ключ подписи и проверяет право чтения индекса. `nvIndex` идёт третьим handle. Для диапазона возвращаются Name, смещение и до 512 байт данных. `size=0, offset=0` даёт Name и SHA-256 всего индекса, включая индексы больше 512 байт. Незаписанный или заблокированный для чтения индекс возвращает ошибку. Аттестация не меняет NV.

С поддерживаемым RSA-2048, RSA-3072 или P-256 возвращается подпись над `TPMS_ATTEST`. При `TPM_RH_NULL` подпись пуста, а полный digest требует явной схемы подписи с SHA-256 в `inScheme`. Без схемы или при NULL hash возвращается `TPM_RC_SCHEME`. Дополнительная сессия может защитить `qualifyingData` и `certifyInfo`. [TPM Library v185 Part 3, §31.16](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=371).

### Подготовка credential

`TPM2_MakeCredential` (`0x168`) выполняется с публичным Storage key
RSA-2048, RSA-3072 или P-256 с SHA-256 и AES-128/256-CFB. Параметры ключа проверяются
до генерации seed. Публичный ключ, загруженный через `LoadExternal`,
достаточен для вызова. Команда принимает до 32 байт credential и Name
до 34 байт. Дополнительная сессия может аудировать команду и защищать
входной credential и выходной `credentialBlob`.

RSA защищает свежий seed через OAEP (хеш метки и MGF1 — `nameAlg` Storage key: SHA-256, SHA-384 или SHA-512) с меткой `IDENTITY` и
завершающим нулём. ECC генерирует временный P-256 ключ из 320 случайных
битов по Part 1 §44.6 и выводит seed через KDFe. В `TPM2B_ID_OBJECT`
внутренний размер credential шифруется вместе с его байтами. HMAC
покрывает шифротекст и Name. [TPM Library v185 Part 1 §§21.4–21.5 и 44.6–44.7](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf), [Part 3 §12.6](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=78).

`TPM2_ActivateCredential` (`0x147`) требует закрытые части двух загруженных
объектов и авторизацию ADMIN для `activateHandle` и USER для Storage key.
Для RSA-2048 и RSA-3072 seed восстанавливается через OAEP с хешем `nameAlg` Storage key и той же меткой.
Допустим seed длиной до 32 байт. Профиль возвращает `TPM_RC_VALUE` для
некорректного RSA-секрета. Для P-256 команда проверяет две 32-байтовые
координаты временной точки, вычисляет ECDH и применяет тот же KDFe.
Некорректная точка даёт `TPM_RC_ECC_POINT`.

TPM проверяет HMAC от шифротекста и Name загруженного `activateHandle`
перед расшифровкой. Несовпадение даёт `TPM_RC_INTEGRITY`. Проверенный
контейнер должен содержать ровно один `TPM2B_DIGEST`, включая допустимое
пустое значение. Дополнительная сессия может защищать `credentialBlob`
и `certInfo` на проводе. [TPM Library v185 Part 1 §§21.4, 43.10, 44.5](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf), [Part 3 §12.5](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=77).

### Смена авторизации загруженного объекта

`TPM2_ObjectChangeAuth` (`0x150`) требует авторизацию ADMIN для дочернего
объекта. Для `parentHandle` авторизация не нужна. TPM проверяет, что handle
указывает на Storage key с закрытой частью, и проверяет отношение родителя
по Qualified Name. Допустим persistent alias родителя. Профиль возвращает
`TPM_RC_PARENT` для неверного родителя и для первичного объекта, созданного
непосредственно в иерархии, и `TPM_RC_TYPE` для объекта, который не является
загруженным Storage key.

Выходной `outPrivate` содержит только замену `authValue` в исходной
закрытой области и защищён исходным родителем со свежим IV. Открытая
часть, Name, Qualified Name и seed дочернего объекта сохраняются.
Текущий объект, включая persistent handle, продолжает использовать прежнюю
авторизацию. Она также используется в HMAC ответа и шифровании выходного
параметра авторизующей сессией. Новая авторизация начинает действовать
при `Load` выходного контейнера. Формат snapshot сохраняется.
[TPM Library v185 Part 1 §§16.2 и 24.7](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf), [Part 3 §12.8](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=83).

### Импорт дубликата

`TPM2_Import` (`0x156`) авторизует новый Storage key как USER.
Команда принимает RSA-2048, RSA-3072, P-256 и KEYEDHASH с `nameAlg=SHA-256`.
У импортируемого объекта сброшены `fixedTPM` и `fixedParent`.
`encryptedDuplication` требует внутреннюю и внешнюю защиту.
Открытый дубликат, каждая обёртка отдельно и их сочетание допустимы
в пределах атрибутов объекта и родителя.

Внешний seed восстанавливается RSA-OAEP (хеш — `nameAlg` нового родителя) или P-256 ECDH/KDFe
с меткой `DUPLICATE\0`. Внешний HMAC проверяется над шифротекстом
и Name до AES-CFB с нулевым IV и размером ключа нового родителя.
Внутренний AES-CFB использует предоставленный 16- или 32-байтовый
ключ по `symmetricAlg` и нулевой IV. После дешифрования TPM
проверяет SHA-256 от полного `TPM2B_SENSITIVE` и Name без его длины.

Канонический RSA-дубликат содержит один 128-байтовый множитель.
TPM восстанавливает второй по модулю, проверяет диапазоны обоих
множителей и соответствие открытому модулю. Для P-256 допускается
скаляр длиной от 1 до 32 байт. Для Storage key требуется от 16 байт
`seedValue` при SHA-256, для KEYEDHASH требуется 32 байта.
Авторизация, закрытый материал и `seedValue` проходят в локальный
`outPrivate` под ключом нового родителя со свежим IV. Для использования
объекта вызывается обычный `Load`. Формат локальных контейнеров
и snapshot сохраняется. Сессия может защищать `encryptionKey` и
выходной `outPrivate` на проводе.
[TPM Library v185 Part 1 §§19.4–19.5, 20.3.2, 24.7.4, 43.1, 43.10 и 44.7](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf),
[Part 3 §13.3](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf).

### Дублирование объекта

`TPM2_Duplicate` (`0x14B`) использует роль DUP и требует реальную
сессию с ограничением команды `Duplicate`. Эту политику можно
составить через `PolicyCommandCode`. Авторизация зависит от
`authPolicy` исходного объекта. При `PolicyAuthValue` сессия также
доказывает знание его `authValue`. Для нового родителя достаточно
загруженной открытой части Storage key, и отдельная авторизация
родителя не требуется.

Команда дублирует загруженный объект с закрытой частью и очищенным
`fixedParent`, включая допускаемый первичный объект. При явном
`TPM_RH_NULL` внешняя обёртка и `outSymSeed` отсутствуют. Атрибут
`encryptedDuplication` требует Storage key в качестве родителя и внутреннего
AES-128/256-CFB. При пустом `encryptionKeyIn` с AES TPM генерирует
и возвращает 16- или 32-байтовый ключ. При переданном ключе или NULL
алгоритме `encryptionKeyOut` пуст. Запрос и ответ защищают первый
параметр через сессию шифрования.

Транскрипты внутренней и внешней защиты совпадают с `Import`.
`outSymSeed` содержит RSA-OAEP с `DUPLICATE\0` либо временную точку
P-256. RSA sensitive в дубликате содержит один множитель.
При дублировании Storage key его `seedValue` сохраняет возможность
загрузить прежние дочерние `outPrivate`. Исходный объект остаётся
доступен с прежним состоянием.
[TPM Library v185 Part 1 §20.3.2](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf),
[Part 3 §§5.6 и 13.1](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf).

`TPM2_PolicyDuplicationSelect` (`0x188`) ограничивает реальную сессию
командой `Duplicate` и сохраняет SHA-256 конкатенации Name объекта и
нового родителя. `includeObject` управляет только включением Name
объекта в `policyDigest`. При проверке авторизации участвуют оба
фактических Name. Размеры `TPM2B` в дайджесты не входят. Trial-сессия
вычисляет `policyDigest` без установки ограничений. `ContextSave`,
`ContextLoad` и `PolicyAuthorize` сохраняют установленную привязку в
реальной сессии. Команда принимает шифрование первого Name и аудит.
[TPM Library v185 Part 3 §§23.1, 23.2.4 и 23.15](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf).

### Имена команды и подписанная авторизация политики

`TPM2_PolicyNameHash` (`0x170`) сохраняет SHA-256 от последовательности
Name всех handle команды в порядке на проводе. В хеш входят и handle
без своей авторизации. При несовпадении возвращается `TPM_RC_POLICY_FAIL`
с номером сессии. Код команды, параметры и размеры Name исключены
из транскрипта. Ограничение использует общий слот с `PolicyCpHash`
и с `cpHashA` у `PolicySecret`. В реальной сессии занятый слот
отклоняет `PolicyNameHash` с `TPM_RC_CPHASH`, включая повтор того же
значения. Trial обновляет только дайджест политики.

`TPM2_PolicyAuthorize` (`0x16A`) принимает билеты `VERIFIED`,
`DIGEST_VERIFIED` и `MESSAGE_VERIFIED`. TPM сверяет `approvedPolicy`
с текущим дайджестом и проверяет билет по защищённому значению иерархии.
В проверку `MESSAGE_VERIFIED` входит исходное `approvedPolicy || policyRef`.
Для билетов подписи дайджеста вычисляется хеш этих двух полей. Алгоритм
берётся из Name подписанта для `VERIFIED` и из метаданных для `DIGEST_VERIFIED`.
Проверка поддерживает SHA-256 и SHA-384. Текущие схемы выдачи билетов
используют SHA-256 для подписи. Ключ подписанта может быть выгружен.
Билет используется, пока связанная с ним иерархия включена.
Успех заменяет дайджест политики значением, полученным из нулевого
дайджеста, Name ключа и `policyRef`. Условия сессии, включая NameHash
и locality, сохраняются. Trial принимает структурно корректный NULL
билет и вычисляет итоговый дайджест.

Обе команды допускают шифрование первого входного параметра.
При сохранении сессии код `1` общего слота сохраняет прежнее значение
CpHash, а код `2` представляет NameHash. Контекст с NameHash допускает
одновременное сохранение locality. Версия persistent snapshot сохраняется.
[TPM Library v185 Part 3 §§23.14 и 23.16](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=243).

### Проверка подписи дайджеста

`TPM2_VerifyDigestSignature` (`0x1A5`) принимает пустой контекст и
32-байтовый SHA-256 дайджест. Он проверяет готовый дайджест по открытой
части ключа с фиксированной схемой RSASSA, RSAPSS или ECDSA. Тип подписи и
хеш должны совпадать со схемой ключа. Сессия может аудировать вызов
и защищать поле контекста. Авторизация ключа не требуется.

Формат `DIGEST_VERIFIED` содержит тег `0x8027`, handle иерархии,
алгоритм подписанного хеша и `TPM2B_DIGEST` с HMAC. HMAC вычисляется
от тега, подписанного дайджеста, Name ключа и алгоритма без полей
размера. При NULL-иерархии поле HMAC пусто. Формат `VERIFIED` от
legacy `VerifySignature` сохраняется; `VerifySignature` сверяет алгоритм схемы ключа, а не хеш (прежнее поведение). Проверка RSAPSS принимает любую длину соли, как эталон (см. «Фаза B, срез 2а»).
[TPM Library v185 Part 2 §§10.6.4–10.6.5, 11.3.7](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-2-Structures_Version-185_pub.pdf),
[Part 3 §20.4](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf).

### Подпись дайджеста и HASHCHECK

`TPM2_SignDigest` (`0x1A6`) авторизует ключ с ролью USER. Для RSA-2048, RSA-3072
и P-256 команда принимает пустой контекст и 32-байтовый SHA-256 дайджест.
Подпись использует фиксированную схему RSASSA, RSAPSS или ECDSA из параметров
ключа. Сессия может защищать первый входной параметр.

Restricted-ключ требует действительный `HASHCHECK` от включённой
иерархии. Иерархия билета может отличаться от иерархии ключа.
Unrestricted-ключ принимает канонический NULL-билет или действительный
`HASHCHECK`. Legacy `Sign` использует ту же проверку билета и сохраняет
свой выбор схемы через `inScheme`.

`Hash` и `SequenceComplete` выдают `HASHCHECK` для SHA-256, SHA-384 и SHA-512
по формуле `HMAC-SHA256(proof, BE16(0x8024) || digest)`. Проверка длины
дайджеста перед проверкой билета различает поддерживаемые алгоритмы.
Иерархия NULL, первые байты `FF 54 43 47` и первая порция короче четырёх
байтов дают NULL-билет. Для последовательности первая успешно принятая
порция определяет возможность выдачи билета. HMAC-последовательность
возвращает NULL-билет. Действительность выданного билета зависит от
постоянного proof иерархии и сохраняется при обычном сбросе TPM.
[TPM Library v185 Part 2 §10.6.7](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-2-Structures_Version-185_pub.pdf),
[Part 3 §§15.4, 17.7–17.8 и 20.5–20.7](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf).

### Потоковая подпись

`SignSequenceStart` (`0x1AA`) резервирует один из общих слотов
последовательностей, задаёт его `authValue` и сохраняет Name и схему
ключа. Текущий профиль поддерживает фиксированные RSASSA, RSAPSS и ECDSA с
RSA-2048, RSA-3072, P-256, SHA-256 и пустым контекстом. Авторизация ключа происходит в
`SignSequenceComplete` (`0x1A4`). Эта команда авторизует сначала
последовательность, затем ключ, оба в роли USER. Защита параметров
доступна для `auth` при старте и последней порции при завершении.

`SequenceUpdate` принимает порции сообщения. `SignSequenceComplete`
добавляет последнюю порцию и проверяет Name ключа. Тот же ключ можно
загрузить с другим handle. Префикс первых четырёх байтов собирается
через границы порций, поэтому restricted-ключ отклоняет любое сообщение,
начинающееся с `TPM_GENERATED_VALUE`, с кодом `TPM_RC_VALUE` первого
параметра. Так реализована проверка полного префикса из §20.6.
Правило первой порции из §17.7 применяется к обычной хеш-последовательности,
которая выдаёт дайджест с `HASHCHECK`. Успешное завершение освобождает слот. При ошибке накопленный
хеш и префикс остаются доступны для повторной попытки.
[TPM Library v185 Part 3 §§17.5, 17.7 и 20.6](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf),
[Errata 1 §2.2](https://medias.cdn.trustedcomputinggroup.org/production/Eratta_Trusted_Platform_Module_2_0_Library_Version_185_pub_17260f83c0.pdf).

### Потоковая проверка подписи

`VerifySequenceStart` (`0x1A9`) открывает последовательность для
публичного ключа с фиксированной RSASSA, RSAPSS или ECDSA и SHA-256. Поля `hint`
и `context` пусты. `SequenceUpdate` добавляет порции сообщения.
`VerifySequenceComplete` (`0x1A3`) авторизует последовательность и
проверяет подпись по ключу с тем же Name. Успех освобождает слот.
При ошибке текущий поток сохраняется для повторной попытки.

`MESSAGE_VERIFIED` несёт тег `0x8026`, handle иерархии и `TPM2B_DIGEST`
с HMAC от тега, исходного сообщения и Name. Для NULL-иерархии HMAC пуст.
Три инкрементальных HMAC состояния дают возможность завершить поток с
тем же Name под Owner, Platform или Endorsement. Размер состояния
фиксирован. Если proof выбранной иерархии сменился между Start и Complete,
реализация возвращает `SIGN_CONTEXT_KEY` второго handle. Предел связан
с версией proof в накопленном HMAC. Для неизменной иерархии тот же поток
можно завершить с тем же Name и действительным билетом.
[TPM Library v185 Part 2 §10.6.5](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-2-Structures_Version-185_pub.pdf),
[Part 3 §§17.6, 20.3 и 23.16](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf).

### Ограничения шаблона и параметров команды

`TPM2_PolicyTemplate` (`0x190`) проверяет SHA-256 от переданного
`TPMT_PUBLIC` внутри `inPublic` при `Create` и `CreatePrimary`.
Внешнее поле размера не входит в хеш. Параметры `inSensitive` и
`outsideInfo` могут меняться. TPM проверяет шаблон после команды,
дайджеста политики, PCR и locality. Для команды без применимого
шаблона профиль возвращает `TPM_RC_POLICY_FAIL`. Политика Owner,
Endorsement или Platform может авторизовать `CreatePrimary` с этим
ограничением.

`TPM2_PolicyParameters` (`0x19C`) проверяет SHA-256 от кода команды
и всего блока параметров на проводе. В хеш входят поля размеров и
зашифрованные значения. Name и handle исключены из транскрипта.
Хеши шаблона и параметров взаимоисключающие с `CpHash` и `NameHash`.
Занятый слот даёт `TPM_RC_CPHASH`. При повторе `PolicyTemplate` с другим
хешем шаблона возвращается `TPM_RC_VALUE`. Для повтора с тем же хешем
использовано буквальное чтение `CPHASH` из §23.21. Trial вычисляет
дайджест политики без установки отложенного ограничения.

Обе команды допускают шифрование первого входного параметра и
совместимы с `PolicyAuthorize`. Коды `3` и `4` в контексте
сессии представляют TemplateHash и ParametersHash. Старые значения
слота и формат snapshot сохраняются.
[TPM Library v185 Part 3 §§23.21 и 23.24](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=259).

### Сравнение Time и Clock в политике

`TPM2_PolicyCounterTimer` (`0x16D`) сравнивает до 25 байт канонического
`TPMS_TIME_INFO` с входным операндом. Поддерживаются все 12 операций
`TPM_EO`, в том числе сравнения знаковых чисел в дополнительном коде
и битовые маски. Операнд может пересекать границы полей. В дайджест
политики входит хеш октетов операнда, смещения и операции. Trial
вычисляет этот дайджест без обращения к текущему времени. Первый
параметр допускает шифрование.

Для `UNSIGNED_LT` при смещении 0 и восьмибайтовом операнде применяется
особый случай v185 для полного поля `Time`. Операнд задаёт число секунд
от формирования текущего `nonceTPM`. При смещении 0 операнды другой
длины сравниваются с выбранным диапазоном `TPMS_TIME_INFO`.
Реализация принимает сроки до 2 147 483 647 секунд и хранит самый
ранний заданный срок. Авторизация допустима в момент срока включительно.
`ClockSet` не влияет на срок, поскольку меняет `Clock`, а срок
привязан к `Time`. `PolicyRestart` очищает срок и сохраняет исходный
момент формирования nonce. При использовании сессии только для
шифрования параметров обновляется момент nonce, а срок остаётся прежним.

Хвост закрытого контекста policy-сессии с тегом 3 содержит locality,
момент формирования nonce и необязательный срок. Оба момента содержат
миллисекунды и 16-байтовую случайную эпоху `Time`. После нового Startup
срок из сохранённого контекста истекает, даже если сам контекст доступен
после Restart или Resume. Старый контекст без отметки nonce можно
использовать для обычной политики. Для задания срока понадобится новый
nonce. Формат persistent snapshot v4 сохраняется.
[TPM Library v185 Part 1 §16.7.12](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf),
[Part 3 §§5.6 и 23.10](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=233).

### Срок действия PolicySecret и PolicyTicket

`TPM2_PolicySecret` (`0x151`) принимает знаковый `expiration` в
секундах. Модуль ненулевого значения без `nonceTPM` задаёт абсолютное
TPM `Time`. С совпадающим `nonceTPM` срок отсчитывается
от формирования этого nonce. Сохраняется самый ранний срок политики.
На границе срока авторизация ещё допустима. Ранее сохранённая сессия
после смены эпохи `Time` получает `TPM_RC_EXPIRED`.

Нулевой и положительный варианты возвращают пустой `timeout` и NULL
билет. Отрицательный `expiration` выдаёт `TPMT_TK_AUTH` с отдельным
сроком этого утверждения. Trial проверяет авторизацию источника
секрета, затем вычисляет дайджест без проверок срока, значения nonce
и ограничений `cpHashA`. Для реальной сессии проверка срока
предшествует конфликту `cpHashA`, а конфликт предшествует проверке
его длины.
[TPM Library v185 Part 3 §§23.2 и 23.4](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=209).

`TPM2_PolicyTicket` (`0x172`) принимает `timeout`, `cpHashA`,
`policyRef`, `authName` и билет. Для реальной сессии проверяются срок
и конфликт `cpHashA`, затем HMAC. Билет задаёт исходный код команды
для двух расширений дайджеста. Восстанавливаются ограничения срока
и `cpHashA`. Trial после разбора полей выполняет только расширения
дайджеста по §23.1. Референсная реализация Microsoft отклоняет такой
trial с `ATTRIBUTES`. [TPM Library v185 Part 3 §§23.1 и 23.5](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf).

Кодировка билета в этом TPM использует ровно восемь байт `timeout`.
Младшие 63 бита содержат миллисекунды `Time`. Старший бит означает,
что nonce при выдаче отсутствовал. HMAC-SHA-256 защищает тег,
`cpHashA`, `policyRef` и `authName` с их префиксами длины TPM2B,
само восьмибайтовое значение срока и 16 байт эпохи `Time`.
При установленном старшем бите в HMAC также идут восемь байт
`totalResetCount` в big-endian. Префиксы длины позволяют
однозначно различать пустые и заполненные поля. Источник использует
proof своей иерархии. Для Lockout это Owner proof. Для NV выбор
определяет `PLATFORMCREATE`.
[TPM Library v185 Part 2 §§10.3.10 и 10.6.6](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-2-Structures_Version-185_pub.pdf).

После смены эпохи билет в новой сессии получает `TICKET` при
несовпадении HMAC. Истёкший срок или старая эпоха самой сессии
дают `EXPIRED`. `Clear` меняет Owner и Endorsement proof.
Билет Platform сохраняет силу до истечения срока или смены
эпохи. Первый параметр `PolicyTicket` поддерживает шифрование.

### Подписанное утверждение политики

`TPM2_PolicySigned` (`0x160`) принимает загруженный публичный
объект и целевую policy-сессию. Доступны RSA-2048 и RSA-3072 с RSASSA или RSAPSS и SHA-256
и NIST P-256/ECDSA/SHA-256. Ключ должен допускать подпись.
Фиксированная схема ключа должна совпадать со схемой подписи.
Для схемы ключа `NULL` подходит поддержанная схема его семейства.
Секрет ключа для авторизации не требуется.

Подписываются октеты `nonceTPM`, big-endian `expiration` типа
INT32, `cpHashA` и `policyRef`. Размеры TPM2B в подписанные
данные не входят. После проверки nonce, срока и `cpHashA` невалидная
подпись выдаёт `POLICY_FAIL` без изменений политики. Целевая
trial-сессия принимает структурно допустимую подпись `NULL` и
выполняет только расширение дайджеста с Name ключа и `policyRef`.

При отрицательном `expiration` реальная сессия выдаёт билет
`AUTH_SIGNED`. Он использует тот же формат срока и HMAC,
что и `AUTH_SECRET`. `PolicyTicket` может применить его после
выгрузки авторизующего ключа. Первый входной `nonceTPM` и
выходной `timeout` допускают шифрование параметров.
[TPM Library v185 Part 3 §23.3](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=214).

### Сравнение значения NV в политике

`TPM2_PolicyNV` (`0x149`) принимает Owner, Platform или тот же индекс
для авторизации чтения и отдельный handle целевой policy-сессии.
Действуют `OWNERREAD`, `PPREAD` и `AUTHREAD`. Иерархии могут
авторизовать через свою политику. Собственная policy-сессия индекса
требует `POLICYREAD`. [Политики NV-индексов](#политики-nv-индексов).

Целевая сессия сравнивает октеты обычного индекса, счётчика, битового
поля или extend-дайджеста по смещению. Для всех типов учитывается
переданное смещение. По диапазону действуют все 12 операций
`TPM_EO`. Для реальной сессии незаписанный индекс возвращает
`NV_UNINITIALIZED` до сравнения пароля собственного индекса и без
учёта в DA. Запрет чтения, выход за границу и несовпадение возвращают
`NV_LOCKED`, `NV_RANGE` и `POLICY` соответственно. Trial
требует авторизацию чтения и пропускает проверки данных.

Дайджест политики включает хеш октетов операнда, смещения и
операции, а также текущее полное имя индекса, включая изменения
`WRITTEN` и `READLOCKED`. Проверка выполняется при расширении
политики. Изменение, блокировка или удаление индекса после неё не
мешает использовать уже сформированную политику. Первый параметр
допускает шифрование, а контекст сессии хранит итоговый дайджест.
[TPM Library v185 Part 3 §§23.9 и 31.1](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=230).

### Политики NV-индексов

`NV_DefineSpace` принимает `POLICYREAD` и `POLICYWRITE` вместе
с любыми разрешёнными режимами авторизации чтения и записи. Достаточно
одного разрешённого режима в каждом направлении. Пустой `authPolicy`
допустим при определении, но не совпадает с дайджестом сессии. Явный
SHA-256 из 32 нулей соответствует исходному состоянию policy-сессии.
Атрибуты и дайджест хранятся в существующих полях snapshot v4.

Для индекса, авторизующего доступ к собственным данным, пароль и HMAC
требуют `AUTHREAD` или `AUTHWRITE`. Policy-сессия требует
`POLICYREAD` или `POLICYWRITE`, даже когда политика включает
`PolicyAuthValue` или `PolicyPassword`. Отсутствующий режим возвращает
`TPM_RC_AUTH_UNAVAILABLE` после применимых проверок DA. Owner и
Platform используют свои флаги доступа. Правило применяется к
чтению и записи, блокировкам, счётчику, битовому полю и extend,
а также к читающей авторизации в `PolicyNV` и `NV_Certify`.

`PolicySecret` с поддерживаемым NV-индексом требует `AUTHREAD` и
доказательства знания `authValue`. Policy-сессия доказывает знание
через флаг `PolicyAuthValue` или `PolicyPassword`. Индекс может
оставаться незаписанным. Отключение иерархии, создавшей индекс,
возвращает ошибку handle. Для индексов Platform доступно
удаление по политике. [Удаление по политике](#удаление-nv-индекса-по-политике).
[TPM Library v185 Part 3 §§5.6, 23.4, 31.1 и 31.3](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf).

### Состояние записи NV в политике

`TPM2_PolicyNvWritten` (`0x18F`) добавляет в дайджест политики код
команды и байт `TPMI_YES_NO`. Реальная сессия сохраняет требуемое
значение `WRITTEN`. Повтор того же значения снова расширяет дайджест.
Конфликт возвращает `TPM_RC_VALUE` для параметра 1. Trial вычисляет
дайджест без ограничения состояния. Команда поддерживает аудирование.

При авторизации проверяется NV-индекс, которому соответствует слот
авторизации. Совпадение требуется с текущим, а не ранее прочитанным
`WRITTEN`. Политика Owner с таким ограничением отклоняется, даже если
сама команда принимает подходящий NV-индекс. §23.20 требует отказа,
оставляя выбор кода и порядка реализации. Здесь используется
`TPM_RC_POLICY_FAIL` с номером сессии после проверок дайджеста,
PCR, locality и шаблона и до проверки доказательства `authValue`.

`PolicyAuthorize` сохраняет ограничение. `PolicyRestart` и успешная
авторизация очищают его. Хвост контекста сессии сохраняет прежний
формат, а биты 4 и 5 флага состояния кодируют наличие ограничения
и ожидаемое значение. Старые контексты декодируются без этого
ограничения. Persistent snapshot v4 не меняется.
[TPM Library v185 Part 3 §§5.6 и 23.20](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=256).

### Одобрение политики через NV

`TPM2_PolicyAuthorizeNV` (`0x192`) принимает ту же авторизацию
чтения, что `PolicyNV`. Отдельная сессия может аудировать команду,
у которой нет входных или выходных параметров для шифрования.

Реальная сессия сравнивает текущий дайджест со значением
`TPMT_HA` в начале записанного и доступного для чтения индекса.
В текущем профиле это двухбайтовый `TPM_ALG_SHA256` и 32 байта
дайджеста. За ними могут находиться метаданные. Ошибки недостаточной
длины, алгоритма и несовпадения обозначаются `INSUFFICIENT`, `HASH` и
`VALUE` с номером handle 2. Реализация проверяет читаемый селектор
алгоритма до длины его дайджеста. Trial требует действующую авторизацию
чтения и использует Name без проверки содержимого и блокировки.

Новый дайджест равен SHA-256 от нулевого дайджеста, кода команды
и полного актуального Name индекса. Например, для вычисления стабильного
дайджеста trial вызывают после первой записи, когда уже установлен
`WRITTEN`. Все остальные ограничения сессии, включая время истечения и
`PolicyNvWritten`, сохраняются. Изменение одобрения влияет на новые
вызовы. Уже выполненное утверждение не обращается к индексу при
последующей авторизации.
[TPM Library v185 Part 3 §23.22](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=260).

### Смена секрета NV-индекса

`TPM2_NV_ChangeAuth` (`0x13B`) требует ADMIN-авторизацию policy-сессией
с `PolicyCommandCode(NV_ChangeAuth)`. Для неё не нужны атрибуты
обычного доступа USER. Команда меняет только `authValue` и действует
для всех реализованных типов индекса, включая незаписанные или
заблокированные индексы. Данные, Name, блокировки и `authPolicy`
сохраняются. Snapshot v4 хранит изменённый `authValue` в том же поле.

Входный `TPM2B_AUTH` ограничен 32 байтами до удаления нулей с конца.
Пустой или состоящий из нулей параметр очищает секрет. Входной HMAC
`PolicyAuthValue` и шифрование параметра используют старый секрет.
HMAC ответа с `PolicyAuthValue` использует новый секрет.
`PolicyPassword` передаёт старый пароль, а ответ защищает ключом
сессии. Чистая policy-сессия также защищает HMAC ключом сессии, при
этом шифрование входа авторизующей сессии использует старый секрет.
[TPM Library v185 Part 3 §31.15](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=369).

### Удаление NV-индекса по политике

`NV_DefineSpace` принимает `POLICY_DELETE` только для индекса,
созданного Platform с `PLATFORMCREATE`. Обычная `NV_UndefineSpace`
возвращает `TPM_RC_ATTRIBUTES` для такого индекса после авторизации
Platform. `Clear` сохраняет индексы Platform. При восстановлении
снимка проверяется сочетание `POLICY_DELETE` с `PLATFORMCREATE`.

`TPM2_NV_UndefineSpaceSpecial` (`0x11F`) требует в первом слоте
ADMIN-политику индекса с `PolicyCommandCode(NV_UndefineSpaceSpecial)`,
а во втором авторизацию Platform. Отдельная сессия может аудировать
команду. Удаление допустимо и для заблокированного или незаписанного
индекса. При определении допустим пустой `authPolicy`, который делает
удаление недоступным. Максимум счётчиков сохраняется при удалении индекса.

Первый HMAC запроса использует прежний `authValue` индекса, если
политика его требует. После удаления этот слот использует пустой
`authValue` в HMAC ответа. Слот Platform использует секрет Platform.
Оба слота соблюдают свои `continueSession`.
[TPM Library v185 Part 3 §§31.3–31.5](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=349).

### Политики иерархий

`TPM2_SetPrimaryPolicy` (`0x12E`) принимает Owner, Endorsement, Platform
или Lockout. Текущая авторизация USER выбирается по `authValue` или уже
установленной политике. Пара `SHA256` и 32 байта устанавливает дайджест.
`NULL` и пустой параметр очищают политику. Пустая политика не даёт
доступа policy-сессии. Явно установленный дайджест из 32 нулей совпадает
с исходным дайджестом новой сессии. Первый параметр допускает шифрование.

`TPM_CAP_AUTH_POLICIES` (`0x9`) принимает начальный handle из диапазона
permanent. Ответ перечисляет Owner, Lockout, Endorsement и Platform по
возрастанию, включая отключённые иерархии и отсутствующие политики.
После handle идёт `TPMT_HA`. Для `NULL` дайджест отсутствует, для
`SHA256` идут 32 байта без поля размера.

Owner, Endorsement и Lockout сохраняются в snapshot v4. Platform хранится
в volatile state и переживает только `Startup(STATE)` после
`Shutdown(STATE)` в том же экземпляре TPM. `HierarchyChangeAuth`
сохраняет политики. `Clear` очищает три постоянные политики и сохраняет
Platform. `DictionaryAttackLockReset` с рабочей Lockout policy может
восстановить доступ, когда `lockoutAuth` заблокирован.
[TPM Library v185 Part 3 §§9.3.1, 24.3, 24.6, 25.2 и 30.2](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=285).

### Изменение Clock

`TPM2_ClockSet` (`0x128`) допускает авторизацию Owner или Platform. Новое значение в миллисекундах должно быть не меньше текущего `Clock` и не больше `0xFFFF_0000_0000_0000`. Равенство допустимо. Команда меняет сохранённую базу и продолжает отсчёт с текущего времени включения. `Time`, флаг `safe`, счётчики запуска и таймеры DA не меняются.

Снимки `ODTPMSTA` v3–v8 сохраняют текущее значение. Профиль обновляет базу в памяти синхронно, а запись snapshot остаётся обязанностью host. `TPM_PT_CLOCK_UPDATE` = 0 — принятое отклонение: у TPM нет собственной NV, а копию `Clock` фиксирует снимок host. S7-33 передаёт S9-27 требование писать снимок не реже нормы Part 1 и публиковать этот интервал вместо 0 (см. свойства `TPM_PT` ниже, [ISSUE-599](../KNOWN_ISSUES.md#issue-599), п. 2). [TPM Library v185 Part 3 §29.2](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=327), [ISSUE-599](../KNOWN_ISSUES.md#issue-599).

### Калибровка Time и Clock

`TPM2_ClockRateAdjust` (`0x130`) принимает авторизацию Owner или
Platform и один байт `TPM_CLOCK_ADJUST` от −3 до +3. Ноль оставляет
скорость прежней. Мелкий, средний и грубый шаги соответствуют
1, 1 000 и 10 000 ppm. Они прибавляются к текущей поправке.
Профиль задаёт для входного виртуального времени допустимую
поправку от −150 000 до +150 000 ppm. Выход за предел возвращает
`TPM_RC_VALUE` для параметра 1. Допуск калибровки выбран для
виртуального устройства. Нативные прогоны сверяют его с виртуальным
временем платы.

Поправка применяется к последующему приросту времени. Дробная часть
миллисекунды сохраняется между тиками и при новой поправке.
`Time`, `Clock`, сроки политик и таймеры DA используют один
калиброванный счётчик. `ClockSet` и `Clear` меняют базу `Clock`
с сохранением текущей поправки и отсчёта `Time`.
Snapshot сохраняет накопленный `Clock`. После нового включения
`Time` отсчитывается с нуля с номинальной скоростью.
[TPM Library v185 Part 2 §6.7](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-2-Structures_Version-185_pub.pdf),
[Part 3 §29.3](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=329).

### Привязка политики к команде и locality

`TPM2_PolicyCpHash` (`0x16E`) добавляет в policy digest 32 байта SHA-256 без префикса длины и сохраняет ограничение на cpHash будущей команды. Повтор того же хеша допустим. Другой сохранённый хеш вызывает `TPM_RC_CPHASH`. Дополнительная сессия может шифровать входной параметр. TPM проверяет HMAC по байтам шифротекста и сохраняет расшифрованный хеш. При использовании политики cpHash команды должен совпасть, включая её wire-параметры.

`TPM2_PolicyLocality` (`0x16F`) добавляет исходный октет в digest и пересекает стандартные маски locality. Расширенная locality задаётся однозначно. Несовместимое ограничение выдаёт `TPM_RC_RANGE`. При авторизации неподходящая locality даёт `TPM_RC_LOCALITY`. Текущий CRB принимает команды через locality 0. Политики, исключающие locality 0, могут вычислять digest, а авторизация команды с ними отклоняется.

`PolicyRestart` сбрасывает оба ограничения. `ContextSave` и `ContextLoad` их сохраняют. Поле cpHash использует существующий формат, а необязательное поле locality отсутствует в ранее выпущенных контекстах. Формат persistent snapshot не менялся. [TPM Library v185, Part 3 §§5.6, 23.8 и 23.13](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf).

## Состояние и границы

| Что | Владелец | Источник решения |
|---|---|---|
| Процессор команд TPM 2.0 и его состояние, кодек persistent state | `crates/od-tpm/` (фаза A — S7-21) | ADR-0009, решение 1 (D8) |
| CRB-устройство в окне `[0xFED4_0000, 0xFED4_5000)`, только locality 0 | `crates/od-machine/src/tpm_crb.rs` (S7-22) | ADR-0009, решение 4; [FIRMWARE_BOOT.md](FIRMWARE_BOOT.md), разделы 2 и 6 |
| Выдача/приём байтов TPM state host-стороне | `od-machine` public API (S7-22) | ADR-0009, решение 1 |
| Защита ключей, хранение в bundle, rollback | этап 9, S9-27 | решение владельца D1 |

- **Persistent** (snapshot `ODTPMSTA` v8, читаются v3–v7): seeds иерархий, `ownerAuth`/`endorsementAuth`/`lockoutAuth`, их политики и флаги иерархий, NV-индексы всех поддержанных типов (ordinary, counter, bit field, extend: атрибуты, auth, данные) и наибольшее значение NV-счётчика, persistent objects с приватными частями, состояние DA, `Clock`-база, `resetCount`, `restartCount`. Не сохраняются: состояние DRBG (при создании и `restore` владелец передаёт свежую энтропию), `platformAuth` (volatile по Part 3, 9.3.1).
- **Volatile:** PCR, сессии, transient objects, загруженные контексты, hash/event sequences, locality, признак `Startup`.
- Байты persistent state версионные; неизвестная версия (в том числе прежние v1 и v2) отвергается. **Snapshot — чувствительные данные:** в нём seeds, auth иерархий и NV, данные NV и приватные ключи в открытом виде; до S9-27 (защита, host) он выдаётся владельцу машины как есть, не логируется и не хранится без защиты.
- Seeds, приватные ключи, `authValue`, ключи сессий, состояние и выход DRBG, данные NV и `Unseal` никогда не логируются и не попадают в отчёты и эталоны.

- **Обновление и миграция (§4.10, [решение 6](../decisions/ADR-0009-vtpm-placement-and-crypto.md#решение-6-обновление-прошивки-410)).** Прошивка vTPM — код `od-tpm` в сборке host-процесса; обновление — замена сборки владельцем машины, а постоянное состояние переходит через снимок `ODTPMSTA`. Новая сборка читает каждую версию от `MIN_SNAPSHOT_VERSION` (v3) до `SNAPSHOT_VERSION` (v8), заполняет недостающие поля по правилам этой версии (`totalResetCount` = `resetCount` до v5, оба банка PCR до v6, `established` = false до v7, хвосты seeds из DRBG до v8) и записывает только текущую версию. Версия вне диапазона (v1, v2 или новее сборки, то есть откат на старую сборку) — `StateError::UnsupportedVersion`, TPM не стартует и не подменяется пустым. Volatile state при обновлении сбрасывается, как при `_TPM_Init`. `FieldUpgradeStart`, `FieldUpgradeData` и `FirmwareRead` (PTP: `O`) не реализованы, `TPM_RC_UPGRADE` не используется; `TPM_PT_FIRMWARE_VERSION_1/2` и `firmwareVersion` аттестации берутся из одной константы. Тесты: `restore_v5_*`…`restore_v7_*` в `state.rs`, `old_snapshot_versions_migrate_to_the_current_one_and_keep_the_ek`, `field_upgrade_commands_are_absent`, `get_capability_and_quote_report_the_same_firmware_version`, `snapshots_of_another_version_are_refused` и случай новее сборки в `firmware_board.rs`. NOT VERIFIED: п. 4 PTP §4.10 (NIST SP 800-193, откат при сбое записи — хранение, S9-27), поведение Windows без `FieldUpgrade*`, переживание смены сборки контекстами и билетами гостя.

Подробности, альтернативы и открытые вопросы — в [ADR-0009](../decisions/ADR-0009-vtpm-placement-and-crypto.md), решения 1, 4, 5 и 6.

## API `od-tpm` (фаза A)

Crate не знает про шину, потоки, файлы, ОС-часы и ОС-энтропию; время и энтропию передаёт владелец.

| Вызов | Смысл |
|---|---|
| `Tpm::new(entropy: &[u8]) -> Result<Tpm, StateError>` | Новый TPM; не менее 48 октетов энтропии host (32 entropy input + 16 nonce, SP 800-90A для 256 бит) заводят HMAC_DRBG, тот генерирует три seed'а иерархий. Состояние — после `_TPM_Init`: первой должна прийти `TPM2_Startup`. Меньше 48 октетов — `StateError::InsufficientEntropy`. |
| `Tpm::execute(locality: u8, command: &[u8], now_ms: u64) -> Vec<u8>` | Одна команда → полный ответ. `locality` ≠ 0 → `TPM_RC_LOCALITY` (ADR-0009: функциональна только locality 0). `now_ms` — миллисекунды с `_TPM_Init`, не убывают (меньшее значение игнорируется); из них `TPM2_ReadClock` строит `Time` и `Clock`. Любая ошибка гостевой команды — ответ с `TPM_RC`; паники и `Err` на входных данных нет. |
| `Tpm::init()` | `_TPM_Init` того же объекта (сброс питания): volatile состояние теряется, persistent и состояние `Shutdown(STATE)` сохраняются, `Clock` копит время прошлого питания; дальше нужна `TPM2_Startup`. |
| `Tpm::persistent_snapshot() -> Vec<u8>` | Байты persistent state (формат ниже). Содержат seeds открытым текстом. |
| `Tpm::restore(snapshot, entropy) -> Result<Tpm, StateError>` | Восстановление; другая версия, повреждение или мало энтропии — ошибка, «пустой TPM молча» не создаётся. Энтропия пересевает DRBG. TPM в состоянии после `_TPM_Init`. |

`Debug` у `Tpm`, DRBG и пароля сессии не печатает состояние; seeds, состояние DRBG и authValue sequence-объектов (`AuthValue`) стираются при уничтожении (`zeroize`); при проверке пароля `handle_auth` возвращает клон `AuthValue` (буфер фиксированного размера, стирается при `Drop`), копии в обычный `Vec` нет; пароль из команды (`TPM2B_AUTH` в области авторизации) — срез входного буфера команды, им владеет вызывающий, `od-tpm` его не стирает.

## Самопроверка TPM

Успешный `Startup` завершает проверки текущего набора алгоритмов. `SelfTest(YES)`
повторяет их, а `SelfTest(NO)` сразу возвращает успех. Несовпадение с эталоном
переводит экземпляр TPM в режим отказа, который виден через `GetTestResult`.
`IncrementalSelfTest` проверяет входной список по тем же идентификаторам, что
перечисляет `TPM_CAP_ALGS`. У прошедшего `Startup` TPM список `toDoList` пуст.

Самопроверка использует известные открытые значения для SHA-256, SHA-384, SHA-512, HMAC, HMAC_DRBG,
KDFa, KDFe, XOR, AES-CFB, RSASSA и RSAPSS (RSA-2048 и RSA-3072), RSAES, OAEP (SHA-256), ECDSA и ECDH. Проверяются
подписи и их верификация, обе операции RSAES/OAEP и оба направления защиты
параметров. Случайные входы тестов берутся из отдельных детерминированных
генераторов. Отдельно остаются проверки источника энтропии, генерации ключей,
операции RSA без padding и ветвей отказа для неправильного padding.
[TPM Library v185, Part 3 §10](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf),
[RFC 6979 A.2.5](https://www.rfc-editor.org/rfc/rfc6979.html#appendix-A.2.5).

## Команды фазы A

Команды фазы A, фазы B и последующего расширения PTP входят в таблицу `crates/od-tpm/src/dispatch.rs`. `TPM2_GetCapability(TPM_CAP_COMMANDS)` перечисляет 92 реализованных кода. Тест сверяет их с независимым перечнем и проверяет ответ `TPM_RC_COMMAND_CODE` на остальные коды диапазона 0x11F–0x1A1.

| Команда | Код | Авторизация | Границы фазы A |
|---|---|---|---|
| `TPM2_Startup` | `0x144` | — | `CLEAR`, `STATE`; повторная — `TPM_RC_INITIALIZE`; `STATE` без `Shutdown(STATE)` — `TPM_RC_VALUE` (параметр 1: `0x1C4`); выполняет самопроверки текущего набора алгоритмов |
| `TPM2_Shutdown` | `0x145` | — | `CLEAR`, `STATE`; `STATE` сохраняет PCR с `TPM_PT_PCR_SAVE` (0–15) и `pcrUpdateCounter`; изменение PCR после `Shutdown(STATE)` обесценивает сохранённое (Part 3, 9.4.1) |
| `TPM2_SelfTest` | `0x143` | — | `fullTest` YES повторяет тесты, NO — нечего проверять (всё проверено на `Startup`); `TPM_RC_TESTING` не возвращается |
| `TPM2_IncrementalSelfTest` | `0x142` | — | `TPML_ALG` из 0–64 идентификаторов, повторы разрешены. Успех возвращает пустой `toDoList`. Необъявленный алгоритм даёт `VALUE.p1`, превышение лимита `SIZE.p1`. Поддерживается аудит сессии. |
| `TPM2_GetTestResult` | `0x17C` | — | `outData` пуст, `testResult` `TPM_RC_SUCCESS` или `TPM_RC_FAILURE` (режим отказа) |
| `TPM2_GetCapability` | `0x17A` | — | `TPM_CAP_ALGS` включает SHA-256, SHA-384 и SHA-512 (SHA-512 — хеш, не банк PCR). `TPM_CAP_PCRS` возвращает полное выделение PCR с `moreData=NO`. Остальные текущие возможности описаны ниже. |
| `TPM2_GetRandom` | `0x17B` | — | не более одного дайджеста за вызов; после hash agility (шаги A–B) дайджест максимальный — 64 октета (SHA-512), больший запрос — без ошибки, 64 октета (Part 3, 16.1) |
| `TPM2_StirRandom` | `0x146` | — | до 128 октетов (`TPM_RC_SIZE` выше); данные подмешиваются в DRBG через `Update`, как «additional information», энтропией не считаются |
| `TPM2_PCR_Read` | `0x17E` | — | SHA-256 и SHA-384 в порядке селекторов, внутри по возрастанию PCR. В ответе до 8 значений, `pcrSelectionOut` показывает возвращённые PCR. |
| `TPM2_PCR_Allocate` | `0x12B` | Platform USER, handle 1 | Полный или пустой банк. Новое выделение действует после `_TPM_Init`. |
| `TPM2_PCR_Extend` | `0x182` | password, handle 1 | PCR 0–16 и 23 на locality 0. Для PCR 17–22 — `TPM_RC_LOCALITY`. `TPM_RH_NULL` разбирает запрос без изменения. До двух дайджестов SHA-256/SHA-384. Повтор одного тега повторно расширяет банк в порядке запроса. |
| `TPM2_PCR_Event` | `0x13C` | password, handle 1 | `eventData` 0…1024 октетов. Ответ содержит оба дайджеста, включая вызов для `TPM_RH_NULL`. |
| `TPM2_PCR_Reset` | `0x13D` | password, handle 1 | только PCR 16 и 23; остальные — `TPM_RC_LOCALITY` (Part 3, 22.8); `TPM_RH_NULL` — `TPM_RC_VALUE` |
| `TPM2_Hash` | `0x17D` | — | SHA-256, SHA-384 или SHA-512, до 1024 октетов, `hierarchy` ∈ owner/platform/endorsement/null. `validation` — NULL-ticket (см. ниже). |
| `TPM2_HashSequenceStart` | `0x186` | — | `hashAlg` SHA-256, SHA-384 или SHA-512 для hash sequence, `TPM_ALG_NULL` для event sequence. До 3 sequence-объектов одновременно. Четвёртый — `TPM_RC_OBJECT_MEMORY`. `auth` до 32 октетов, handle `0x8000000n`. |
| `TPM2_SequenceUpdate` | `0x15C` | password, handle 1 | работает на hash и event sequence, до 1024 октетов за вызов |
| `TPM2_SequenceComplete` | `0x13E` | password, handle 1 | только hash sequence (`TPM_RC_MODE` на event); sequence уничтожается при успехе (`{F}`); `validation` — NULL-ticket |
| `TPM2_EventSequenceComplete` | `0x185` | password, handles 1 и 2 | только event sequence (`TPM_RC_MODE` на hash). Оба банка расширяются своими дайджестами. Sequence уничтожается при успехе. |
| `TPM2_ReadClock` | `0x181` | — | `TPMS_TIME_INFO` (25 октетов): `time`, `clock`, `resetCount`, `restartCount`, `safe` |

**Не реализовано и отвечает `TPM_RC_COMMAND_CODE`:**

- `TPM2_PCR_SetAuthPolicy` (`0x12C`), `TPM2_PCR_SetAuthValue` (`0x183`) — не поддерживаются (ADR-0009, открытый вопрос 6). PTP 1.07 (clause 4.7, item 7) допускает их отсутствие, а реализованные обязаны вернуть `TPM_RC_VALUE`.
- Реализация расширений фазы B и оставшиеся коды перечислены в [инвентаре PTP 1.07](#целевой-профиль-pc-client-ptp-107).

Оба банка используют общие атрибуты PCR. `Extend`, `Event` и
`EventSequenceComplete` увеличивают счётчик по одному разу на банк,
который был расширен. `PCR_Reset` и повторная инициализация PCR при
Startup увеличивают его один раз за операцию. Атрибут `NO_INCREMENT`
исключает соответствующий PCR. `Shutdown(STATE)` сохраняет оба банка
для Resume, а Restart переинициализирует их. Снимок хранит выделение
банков. Значения PCR в снимок не входят.

`Quote`, `PolicyPCR` и хеш PCR в данных создания используют внешний
SHA-256 и конкатенацию полных значений 32/48 байт в порядке селекторов.
Размеры digest в политике, nameAlg, подписи и авторизация сессий
остаются в текущем профиле SHA-256.
[TPM Library v185, Part 3 §§17, 22 и 23.7](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf).

### Выделение банков PCR

`PCR_Allocate` принимает до двух селекторов SHA-256/SHA-384. Для каждого
банка поддержаны карты из одних нулей или единиц. При повторе банка
действует последний селектор. Банк вне запроса сохраняет ранее
записанное выделение. Частичная итоговая карта получает `NO_RESULT`.
Отключение обоих банков получает `PCR`. Поддержанный профиль всегда
оставляет PCR0 и PCR17 как минимум в одном банке. Успех возвращает
`allocationSuccess=YES`, `maxPCR=24`, `sizeNeeded` 768, 1152 или 1920
октетов и `sizeAvailable=1920`. Доступен аудит. Шифрование параметров
для этой команды недоступно: запрос и ответ начинаются с полей фиксированной длины.

Команда сохраняет запрошенное выделение в persistent state.
`GetCapability(PCRS)` показывает действующее выделение и нулевую карту
отключённого банка до следующего `_TPM_Init`. Успешный запрос, включая
пустой и повторяющий действующее состояние, аннулирует ранее сохранённое
состояние Resume и запрещает `Shutdown(STATE)` с `TYPE.p1` до
`_TPM_Init`. `Shutdown(CLEAR)` остаётся доступен.

`PCR_Read`, `Quote`, данные создания и реальные `PolicyPCR`
исключают PCR отключённого банка. Extend на отключённый банк не меняет
поколение. Trial `PolicyPCR` использует исходную карту запроса для
вычисления политики другой конфигурации. `Hash`, `PCR_Event` и
`EventSequenceComplete` сохраняют поддержку обоих алгоритмов.
[TPM Library v185, Part 3 §§9.4, 22.5 и 23.7](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf),
порядок обновления описан в TPM Library v185 Part 4 (Supporting Routines), модуль PCR; Part 4 входит в ту же редакцию спецификации TCG.

### Кадрирование и коды ответа

- Команда: `tag` (`0x8001` `TPM_ST_NO_SESSIONS` / `0x8002` `TPM_ST_SESSIONS`), `commandSize`, `commandCode`, handle area, для `0x8002` — `authorizationSize` и область авторизации, затем параметры. Ответ об ошибке — ровно 10 октетов, тег `0x8001`. Успешный ответ с сессиями содержит `parameterSize` и по одному подтверждению на сессию команды (пустые nonce и HMAC, `continueSession` = 1).
- Сессии: password session `TPM_RS_PW` (`0x40000009`): пустой `nonceCaller`, допустим только бит `continueSession`, `hmac` — пароль. Пароль сравнивается с `authValue` без ранних выходов, с отбрасыванием хвостовых нулей у обоих значений (Part 1, 17.4). `authValue` PCR — пустой (PTP 1.07, 4.7, п. 5). С среза A фазы B — ещё HMAC-сессии (раздел «Фаза B, срез A»). Handle policy-сессии и не загруженной HMAC-сессии — предупреждение `TPM_RC_REFERENCE_Sn`. Число сессий в команде равно числу авторизуемых handle: меньше — `TPM_RC_AUTH_MISSING`, больше — `TPM_RC_AUTHSIZE`.
- Порядок проверок: locality → заголовок (`TPM_RC_COMMAND_SIZE`, `TPM_RC_TAG`) → код команды (`TPM_RC_COMMAND_CODE`) → режим отказа (`TPM_RC_FAILURE`) и `Startup` (`TPM_RC_INITIALIZE`) → handle area (`TPM_RC_INSUFFICIENT`) → допустимость handle → авторизация → параметры → действие. Размер параметров должен совпасть с командой (`TPM_RC_SIZE`).
- Коды `TPM_RC` с индексами параметра (`+0x40 + N<<8`), handle (`N<<8`) и сессии (`+0x800 + N<<8`) — Part 2, 6.6.2; значения из Table 20 (сверено): `INITIALIZE 0x100`, `FAILURE 0x101`, `AUTH_MISSING 0x125`, `COMMAND_SIZE 0x142`, `COMMAND_CODE 0x143`, `AUTHSIZE 0x144`, `ATTRIBUTES 0x82`, `HASH 0x83`, `VALUE 0x84`, `MODE 0x89`, `HANDLE 0x8B`, `SIZE 0x95`, `TAG 0x97`, `INSUFFICIENT 0x9A`, `BAD_AUTH 0xA2`, `OBJECT_MEMORY 0x902`, `LOCALITY 0x907`, `REFERENCE_Hn 0x910+n`, `REFERENCE_Sn 0x918+n`.
- Режим отказа (known-answer тест не прошёл, в production недостижим): все команды кроме `GetTestResult` и `GetCapability` отвечают `TPM_RC_FAILURE`; эти две — только с тегом `0x8001`. Выход — `_TPM_Init`.

## PCR

Один банк — **SHA-256**, **24 PCR (0–23)**, `TPM_PT_PCR_SELECT_MIN` = `PCR_SELECT_MAX` = 3 октета (бит PCR *n* — бит *n* mod 8 октета *n* / 8, Part 1, 15.5). SHA-1 не реализуется (PTP 1.07, Table 3: `N`, «Made Not Allowed as of PTP 1.07»); SHA-384 и SHA-512 **не реализовывались в фазе A** (PTP 1.07 помечает их `M`); позднее SHA-384 стал вторым банком PCR (см. «Measured boot»), SHA-512 — не банк PCR, но реализован как хеш (hash agility, шаги A–B, см. «Отклонения»). Сброс по `Startup`, `PCR_Reset`, расширение:

- **Расширение:** `PCR.new = SHA-256(PCR.old ‖ digest)` (Part 3, 22.2.1). Проверено на векторе, вычисленном независимо (Python `hashlib`): для `digest = SHA-256("abc")` PCR 0 из нулей даёт `589f9ffe…faee8d`, повторное — `bdeb6c6d…58a926`, PCR 17 из `0xFF…` — `ded4cee9…063efb`. PCR расширяются ровно переданным дайджестом (контракт плана §4.3).
- **`pcrUpdateCounter`.** Успешное расширение или сброс учитываемого PCR изменяет счётчик. `TPM_PT_PCR_NO_INCREMENT` исключает PCR 16, 21, 22 и 23. TPM Reset начинает с нуля. Restart и Resume используют сохранённый счётчик и добавляют за `Startup` единицу, если инициализированы учитываемые PCR. При Resume PCR 0–15 восстанавливаются с прежними значениями, а PCR 17–20 инициализируются и учитываются при обновлении счётчика. [TPM Library v185 Part 3, §9.3.1](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=44), [§22.1](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=192), [ISSUE-588](../KNOWN_ISSUES.md#issue-588).
- **Таблица атрибутов** (PTP 1.07, Table 14; колонки по localities 4, 3, 2, 1, 0 — Y/N; код реализует только колонку locality 0, остальные записаны для S7-22/DRTM и **не реализованы**):

| PCR | Alias | SAVE | NO_INCREMENT | Reset командой L4,L3,L2,L1,L0 | Extend L4,L3,L2,L1,L0 | Значение после `Startup(CLEAR)` на L0 |
|---|---|---|---|---|---|---|
| 0–15 | Static RTM | 1 | 0 | N,N,N,N,N | Y,Y,Y,Y,Y | 0 (PCR 0 — индикатор locality, для L0 это 0) |
| 16 | Debug | 0 | 1 | N,Y,Y,Y,Y | Y,Y,Y,Y,Y | 0 |
| 17 | Locality 4 | 0 | 0 | N,N,N,N,N | Y,Y,Y,N,N | `0xFF…FF` |
| 18 | Locality 3 | 0 | 0 | N,N,N,N,N | Y,Y,Y,N,N | `0xFF…FF` |
| 19 | Locality 2 | 0 | 0 | N,N,N,N,N | N,Y,Y,N,N | `0xFF…FF` |
| 20 | Locality 1 | 0 | 0 | N,Y,Y,N,N | N,Y,Y,Y,N | `0xFF…FF` |
| 21, 22 | Dynamic OS | 0 | 1 | N,Y,Y,N,N | N,N,Y,N,N | `0xFF…FF` |
| 23 | Application | 0 | 1 | N,Y,Y,Y,Y | Y,Y,Y,Y,Y | 0 |

  (Колонка «Reset командой» для PCR 17–19 в PTP равна N на всех localities; для PCR 20–22 — Y на localities 3 и 2.) Следствия для фазы A на locality 0: расширяются PCR 0–16 и 23; сбрасываются командой только PCR 16 и 23 (`TPM_RC_LOCALITY` для остальных); PCR 17–22 нельзя ни расширить, ни сбросить — сброс PCR 20–22 возможен только с localities 2/3 (DRTM), которые не поддержаны (ADR-0009). PCR 17–22 после старта `0xFF…FF`, их единственное изменение — перезапуск.
- **Политика PCR:** пустая `authPolicy` и пустой `authValue` для всех PCR (PTP 1.07, 4.7, п. 5–6); групп PCR нет.
- **Чтение:** `TPM2_PCR_Read` возвращает не более 8 значений за ответ.

## Фаза B, срез A: иерархии, HMAC-сессии, NV-база (S7-23)

Исходная реализация среза в коммите `435d7f6`. Независимое ревью `gpt-6.1-sol` / `high` от 2026-11-18 одобрило заявленный объём. Не входило в срез A: ключи RSA/ECC и команды с объектами (срез B — раздел ниже; `RSA_*`, `ECDH_ZGen`, `TPM2_HMAC` — срез C), policy-сессии и `Policy*`, шифрование параметров (AES-CFB, XOR), salted-сессии, `ContextSave/Load`, `NV_Increment/Extend/SetBits` и счётчики, DA (`DictionaryAttack*`), `SetPrimaryPolicy`, `ChangePPS/EPS`, EK-шаблоны, `Quote/Certify/GetTime`, persistent state v1 (hierarchy auth и NV пока **не входят в snapshot**).

| Команда | Код | Авторизация | Границы среза A |
|---|---|---|---|
| `TPM2_HierarchyControl` | `0x121` | handle 1: owner, platform, endorsement | `enable` ∈ owner/platform/endorsement/`TPM_RH_PLATFORM_NV`. Срез B: выключение иерархии сбрасывает её transient-объекты, её persistent-объекты недоступны (`TPM_RC_HIERARCHY`), пока она выключена. Platform: CLEAR `phEnable` (SET нельзя), SET/CLEAR `phEnableNV`, `shEnable`, `ehEnable`; owner — только CLEAR `shEnable`, endorsement — только CLEAR `ehEnable`; прочее — `TPM_RC_AUTH_TYPE`. `{NV E}` |
| `TPM2_HierarchyChangeAuth` | `0x129` | handle 1: owner, platform, endorsement, lockout | новое значение до 32 октетов (`TPM_RC_SIZE`, параметр 1), хранится без хвостовых нулей; HMAC ответа — под новым значением; `TPM_RH_NULL` — `TPM_RC_VALUE` (handle 1). `{NV}` |
| `TPM2_Clear` | `0x126` | handle 1: lockout, platform | после `ClearControl` — `TPM_RC_DISABLED`; новый storage seed (из DRBG); `shEnable`, `ehEnable` SET; owner/endorsement/lockout auth пустые; NV-индексы без `PLATFORMCREATE` удалены; `Clock` с нуля, `resetCount` и `restartCount` 0, `safe` YES, `pcrUpdateCounter` + 1. В срезе B добавлено: объекты Storage и Endorsement (transient и persistent) уничтожаются, `shProof` и `ehProof` меняются вместе с новым storage seed (они выводятся из seeds). Не применимо: пустые policy. `{NV E}` |
| `TPM2_ClearControl` | `0x127` | handle 1: lockout, platform | platform SET/CLEAR `disableClear`; lockout только SET (CLEAR — `TPM_RC_AUTH_FAIL`). `{NV}` |
| `TPM2_StartAuthSession` | `0x176` | — (handles: `tpmKey`, `bind`) | см. «HMAC-сессии» ниже; `rHandle` |
| `TPM2_FlushContext` | `0x165` | сессии запрещены (`TPM_RC_AUTH_CONTEXT`) | `flushHandle` — параметр: загруженная сессия (тип `0x02` или `0x03`, старший октет игнорируется) или sequence-объект; прочие типы — `TPM_RC_VALUE`, не загружено — `TPM_RC_HANDLE` (параметр 1) |
| `TPM2_NV_DefineSpace` | `0x12A` | handle 1: owner, platform | см. «NV-база». `{NV}` |
| `TPM2_NV_UndefineSpace` | `0x122` | handle 1: owner, platform; handle 2 — индекс | platform удаляет любой индекс, owner — только без `PLATFORMCREATE` (`TPM_RC_NV_AUTHORIZATION`). `{NV}` |
| `TPM2_NV_ReadPublic` | `0x169` | — | `TPM2B_NV_PUBLIC` и `TPM2B_NAME` |
| `TPM2_NV_Write` | `0x137` | handle 1: platform, owner, сам индекс; handle 2 — индекс | `data` ≤ 512 октетов, `offset`; `{NV}` |
| `TPM2_NV_Read` | `0x14E` | как у `NV_Write` | `size` ≤ 512, `offset` |
| `TPM2_NV_WriteLock` | `0x138` | как у `NV_Write` | не в списке плана; нужен для `WRITEDEFINE`/`WRITE_STCLEAR`. `{NV}` |
| `TPM2_NV_ReadLock` | `0x14F` | как у `NV_Read` | не в списке плана; нужен для `READ_STCLEAR`. `{NV}` |

**Иерархии.** Platform, Owner (Storage), Endorsement, Null и Lockout-авторизация (Part 1 v184, 11.2–11.5, 12.4). Persistent: `ownerAuth`, `endorsementAuth`, `lockoutAuth`, `disableClear`, флаги `TPMA_PERMANENT.*AuthSet`, seeds platform/owner/endorsement (в snapshot, начиная со среза C1, входит всё перечисленное). Volatile: `platformAuth`, `phEnable`, `phEnableNV`, `shEnable`, `ehEnable`, Null seed. Правила `Startup` (Part 3, 9.3.1): на любом `Startup` `phEnable` SET, сессии и sequence-объекты сброшены; Reset — `platformAuth` пуст, новый Null seed, `phEnableNV`/`shEnable`/`ehEnable` SET, блокировки NV сняты; Restart — то же, Null seed сохранён; Resume — всё сохранённое `Shutdown(STATE)` восстановлено (`phEnable` SET). Отключённая иерархия (`enable` CLEAR) не может авторизовать: `TPM_RC_HIERARCHY` (с номером handle). Значение `TPMA_STARTUP_CLEAR` и `TPMA_PERMANENT` читаются `GetCapability(TPM_PT_STARTUP_CLEAR/TPM_PT_PERMANENT)`. Нет: `authPolicy`/`SetPrimaryPolicy`. DA — срез C1: неверный `lockoutAuth` — `TPM_RC_AUTH_FAIL` и блокировка `lockoutAuth`; auth остальных иерархий DA не защищён (`TPM_RC_BAD_AUTH`, см. «Фаза B, срез C1»). Срез C1 включает `ownerAuth`, `endorsementAuth`, `lockoutAuth` и флаги в snapshot; `platformAuth` остаётся volatile. Proof-значения (`phProof`, `shProof`, `ehProof`, `nullProof`) в срезе B выводятся из seeds (см. «Фаза B, срез B»).

**HMAC-сессии.** `TPM2_StartAuthSession`: `sessionType` только `TPM_SE_HMAC`; `tpmKey` только `TPM_RH_NULL` (salted не поддержаны, `encryptedSalt` пуст); `bind` — `TPM_RH_NULL` (unbound+unsalted, ключ сессии пуст) или авторизация иерархии (owner, platform, endorsement, lockout): `sessionKey = KDFa(SHA-256, authValue_bind, "ATH", nonceTPM, nonceCaller, 256)`; `authHash` только SHA-256; `symmetric` только `TPM_ALG_NULL` в срезе A (срез C3 принимает также AES-128-CFB и XOR(SHA-256) и атрибуты `decrypt`/`encrypt`, см. «Фаза B, срез C3»; `audit*` — `TPM_RC_ATTRIBUTES`). `nonceCaller` 16…32 октета (`TPM_RC_SIZE`), размер задаёт размер `nonceTPM`; позже `nonceCaller` может быть пустым или до этого размера (`TPM_RC_NONCE` выше). Слотов 64 (`TPM_PT_HR_LOADED_MIN` = `TPM_PT_ACTIVE_SESSIONS_MAX` = 64), handle `0x02000000 + n`, наименьший свободный; нет слота — `TPM_RC_SESSION_HANDLES`. Авторизация (Part 1, 17.6.5, формулы 17, 21, 22): `authHMAC = HMAC-SHA-256(sessionKey ‖ authValue, cpHash ‖ nonceCaller ‖ nonceTPM_прошлый ‖ атрибуты)`; для сессии, привязанной к тому же объекту (тот же handle и тот же `authValue`, что записаны при старте), ключ — только `sessionKey`; пустой ключ допускает пустой HMAC (17.6.15) и ответ тоже с пустым HMAC. cpHash = `H(commandCode ‖ Name₁ ‖ … ‖ параметры)` (Name: handle для PCR и постоянных, `nameAlg ‖ H(public)` для NV, пустой для sequence), rpHash = `H(responseCode ‖ commandCode ‖ параметры ответа)`; ответ: `nonceTPM` новый, HMAC над `rpHash ‖ nonceTPM_новый ‖ nonceCaller ‖ атрибуты` с `authValue` **после** команды (для `HierarchyChangeAuth` и `Clear` по lockout — новое значение; для сущности, которой уже нет, — пустой). Сессия меняет `nonceTPM` только при успехе; `continueSession` CLEAR закрывает сессию после успеха. Один handle сессии — один раз в команде (иначе `TPM_RC_VALUE`, сессия 2…). Любой `Startup` и `_TPM_Init` закрывают все сессии. HMAC-сессии работают для всех авторизуемых команд (фаза A и срез A).

**NV-база.** Только `TPM_NT_ORDINARY` (в срезе A; срез C3 добавил `TPM_NT_COUNTER`, `TPM_NT_BITS` и `TPM_NT_EXTEND`, см. «Фаза B, срез C3»; пункт о `TPM_NT` ниже описывает срез A). `DefineSpace` (`TPMS_NV_PUBLIC`: handle `0x01xxxxxx`, `nameAlg` SHA-256, атрибуты, `authPolicy` пуст или 32 октета, `dataSize`): `TPM_RC_NV_DEFINED`; `TPM_RC_ATTRIBUTES` — `WRITTEN`/`READLOCKED`/`WRITELOCKED` заданы, нет ни одного бита чтения или записи, `PLATFORMCREATE` не соответствует авторизации (platform — SET, owner — CLEAR), и то, чего срез A не умеет: `TPM_NT` counter/bits/extend/pin (Part 3, 31.3.1 прямо предписывает `TPM_RC_ATTRIBUTES`) и reserved, `POLICYREAD`, `POLICYWRITE`, `POLICY_DELETE`, `GLOBALLOCK`, `ORDERLY`, `CLEAR_STCLEAR`; `TPM_RC_SIZE` — `dataSize` > 8500 (`TPM_PT_NV_INDEX_MAX`), `WRITEALL` при `dataSize` > 512 (`TPM_PT_NV_BUFFER_MAX`, Part 3, 31.3.1), `auth` > 32; `TPM_RC_NV_SPACE` — больше 128 индексов или 16384 октетов данных в сумме (минимум PTP 1.07: 68 индексов и 11026 октетов); platform при `phEnableNV` CLEAR — `TPM_RC_HIERARCHY`. Доступ: platform — `PPREAD`/`PPWRITE`, owner — `OWNERREAD`/`OWNERWRITE`, сам индекс (handle 1 = handle 2, иначе `TPM_RC_NV_AUTHORIZATION`) — `AUTHREAD`/`AUTHWRITE` с `authValue` индекса; роль не разрешена атрибутами — `TPM_RC_AUTH_TYPE` (до проверки пароля). Индекс, созданный с `PLATFORMCREATE`, доступен только при `phEnableNV` SET, без него — только при `shEnable` SET (иначе `TPM_RC_HANDLE`, Part 2, Table 43). Чтение не записанного индекса — `TPM_RC_NV_UNINITIALIZED` (до проверки `authValue`, Part 3, 31.1; даже для `size` 0). `Write`: после авторизации `WRITELOCKED` — `TPM_RC_NV_LOCKED`, `WRITEALL` при размере ≠ `dataSize` и `offset + size` > `dataSize` — `TPM_RC_NV_RANGE`; успех ставит `WRITTEN`. `Read`: `READLOCKED` — `TPM_RC_NV_LOCKED`, `offset + size` > `dataSize` — `TPM_RC_NV_RANGE`. `WriteLock` (нужен `WRITEDEFINE` или `WRITE_STCLEAR`, иначе `TPM_RC_ATTRIBUTES`) и `ReadLock` (нужен `READ_STCLEAR`) ставят блокировки; `Startup(CLEAR)` снимает `READLOCKED` и `WRITELOCKED` для индексов с `WRITEDEFINE` CLEAR или `WRITTEN` CLEAR (Resume ничего не снимает). Name индекса — `nameAlg ‖ H(TPMS_NV_PUBLIC)` и меняется с `WRITTEN`/блокировками (Part 1, 14). NV-данные переживают `_TPM_Init` и (срез C1) входят в snapshot вместе с атрибутами и auth индексов.

**GetCapability среза A.** `TPM_CAP_HANDLES`: PCR, определённые NV-индексы, загруженные HMAC-сессии (тип `0x02`), sequence-объекты, постоянные handle (`TPM_RH_OWNER`, `NULL`, `LOCKOUT`, `ENDORSEMENT`, `PLATFORM`); сохранённые сессии (`0x03`) и постоянные объекты — пусто. `TPM_CAP_TPM_PROPERTIES` добавляет `TPM_PT_HR_LOADED_MIN`, `ACTIVE_SESSIONS_MAX`, `NV_INDEX_MAX`, `NV_BUFFER_MAX`, `PERMANENT`, `STARTUP_CLEAR`, `HR_NV_INDEX`, `HR_LOADED`, `HR_LOADED_AVAIL`, `HR_ACTIVE`, `HR_ACTIVE_AVAIL`; `TPM_PT_TOTAL_COMMANDS` = 30 (в срезе A; в срезе B — 39); `TPMA_CC` помечает `{E}` (бит `extensive`) для `HierarchyControl` и `Clear`. Остальные свойства по-прежнему не перечисляются (см. «Отклонения»).

## Фаза B, срез B: объекты и ключи (S7-23)

Исходная реализация среза в коммите `454f351`. Независимое ревью `gpt-6.1-sol` / `high` завершено без новых дефектов в объёме среза. Код: `crates/od-tpm/src/{object.rs,object_cmd.rs}`, маршалинг — `marshal.rs`, примитивы — `crypto.rs`. Соответствие и сертификация TCG не заявляются. Источник: Library v184 (Part 1: 14, 20.3–20.5, 24.3–24.5, 25.4–25.9; Part 2: Tables 11, 12, 23, 36, 38, 39, 41, 52, 78–84, 109, 110, 160, 168, 169, 172, 189, 193–216, 219, 220, 224, 225, 246, 247; Part 3: 12.1–12.4, 12.7, 20.1, 20.2, 24.1, 24.2, 24.6, 28.5, 30.2), прочитано 2026-11-07; **v185 недоступна**, всё ниже — «по v184, NOT VERIFIED против v185». Part 4 (коды ответа по командам) в открытом виде не использовалась: коды, которых нет в тексте Part 2/3, перечислены в «NOT VERIFIED», пп. 21–32.

| Команда | Код | Авторизация | Границы среза B |
|---|---|---|---|
| `TPM2_CreatePrimary` | `0x131` | handle 1: owner, platform, endorsement или `TPM_RH_NULL` (роль USER; пароль или HMAC) | шаблон RSA (`keyBits` 2048 или 3072)/ECC P-256/sealed data, nameAlg SHA-256; `inSensitive` (`userAuth` до 32, `data`), `outsideInfo` до 34, `creationPCR` (один банк SHA-256); ответ: handle объекта, `outPublic`, `creationData`, `creationHash`, `creationTicket`, `name`; `TPM_RC_OBJECT_MEMORY` без свободного слота; platform без проверки physical presence |
| `TPM2_Create` | `0x153` | handle 1: родитель, USER | родитель — storage key (`restricted`+`decrypt`, без `sign`, асимметричный) с обеими частями (иначе `TPM_RC_TYPE`, handle 1); ключ из DRBG; ответ: `outPrivate`, `outPublic`, `creationData`, `creationHash`, `creationTicket`; слота не занимает |
| `TPM2_Load` | `0x157` | handle 1: родитель, USER | integrity проверяется до расшифровки (`TPM_RC_INTEGRITY`), затем приватная часть сверяется с публичной (`TPM_RC_BINDING`/`TPM_RC_KEY_SIZE`); ответ: handle, `name` |
| `TPM2_LoadExternal` | `0x167` | нет | только публичная часть: `inPrivate` должен быть пуст (иначе `TPM_RC_VALUE`, параметр 1); точка ECC на кривой (`TPM_RC_ECC_POINT`), модуль RSA 2048 или 3072 бит и нечётный (`TPM_RC_KEY`), экспонента 65537 (`TPM_RC_RANGE`); `hierarchy` ∈ owner/platform/endorsement/NULL; Qualified Name = Name; ответ: handle, `name` |
| `TPM2_ReadPublic` | `0x173` | нет | `outPublic`, `name`, `qualifiedName` для transient и persistent; sequence-объект — `TPM_RC_SEQUENCE`; приватная часть и `seedValue` в ответ не попадают |
| `TPM2_Unseal` | `0x15E` | handle 1: объект, USER | keyed-hash объект без `sign`/`decrypt`/`restricted` (иначе `TPM_RC_ATTRIBUTES`; другой тип — `TPM_RC_TYPE`); `outData` до 128 октетов |
| `TPM2_EvictControl` | `0x120` | handle 1: owner или platform (USER); handle 2 — объект без авторизации | transient → persistent и evict по Part 3, 28.5.1 (`TPM_RC_ATTRIBUTES`: Null hierarchy, только публичная часть, `stClear`; `TPM_RC_HIERARCHY`; `TPM_RC_RANGE`: owner `0x81000000–0x817FFFFF`, platform `0x81800000–0x81FFFFFF`; `TPM_RC_NV_DEFINED`; `TPM_RC_NV_SPACE`); значение вне persistent-типа — `TPM_RC_VALUE` (Table 52); persistent-состояние **только в памяти** (срез C). `{NV}` |
| `TPM2_Sign` | `0x15D` | handle 1: ключ, USER | RSASSA-PKCS1-v1_5, RSAPSS (соль — длина дайджеста, из DRBG) и ECDSA над дайджестом SHA-256 (32 октета); схема ключа главнее, `inScheme` её повторяет или NULL, ключ со схемой NULL берёт `inScheme`; `TPM_RC_KEY` без `sign`, `TPM_RC_ATTRIBUTES` при `x509sign`; `validation` — [HASHCHECK для restricted-ключа](#подпись-дайджеста-и-hashcheck) |
| `TPM2_VerifySignature` | `0x177` | нет | публичной части достаточно; неверная подпись — `TPM_RC_SIGNATURE` (RSAPSS: любая длина соли принимается; проверяется алгоритм схемы ключа, не хеш); успех — `TPMT_TK_VERIFIED` (HMAC под proof иерархии ключа, для Null hierarchy — NULL-тикет) |

**Объекты.** *Primary* (`CreatePrimary`, из seed иерархии и шаблона), *child* (`Create`, случайный ключ из DRBG фазы A), *external* (`LoadExternal`, без приватной части и без `authValue`: любая попытка авторизации — `TPM_RC_AUTH_UNAVAILABLE`). Типы: RSA-2048 (экспонента 65537, схема RSASSA или NULL), ECC NIST P-256 (схема ECDSA или NULL; kdf всегда NULL), keyed-hash как sealed data (схема NULL; HMAC- и XOR-ключи не реализованы: `sign`/`decrypt` у keyed hash — `TPM_RC_ATTRIBUTES`); `nameAlg` и хеш подписи — SHA-256. Правила атрибутов `TPMA_OBJECT` — Part 2, 8.3.3 и Part 3, 12.1.1 (`fixedTPM`/`fixedParent`/`encryptedDuplication` относительно родителя, `restricted` вместе с `sign`+`decrypt`, `sensitiveDataOrigin` ⇔ пустые `inSensitive.data`, `x509sign` только с `sign`; `firmwareLimited`/`svnLimited` не поддержаны — `TPM_RC_ATTRIBUTES`). Коды разбора публичной области — по интерфейсным типам Part 2 (Table 211 `TPM_RC_TYPE`, Table 78 `TPM_RC_HASH`, Table 81 `TPM_RC_SYMMETRIC`, Table 82 `TPM_RC_MODE`, Table 83 `TPM_RC_KDF`, Table 189 `TPM_RC_VALUE` для схемы RSA, Table 199 `TPM_RC_SCHEME` для схемы ECC, Table 194 `TPM_RC_VALUE` для размера ключа RSA, Table 200 `TPM_RC_CURVE`). Авторизация объекта — только роль USER: пароль или HMAC-сессия по `authValue`; при `userWithAuth` CLEAR пароль и HMAC не годятся (`TPM_RC_AUTH_UNAVAILABLE` в срезе B; со срезом C2 — `TPM_RC_POLICY_FAIL`, авторизует policy-сессия, см. «Фаза B, срез C2»). Name = `nameAlg ‖ SHA-256(TPMT_PUBLIC)`; Qualified Name = `nameAlg ‖ SHA-256(QN родителя ‖ Name)`, для primary родитель — handle иерархии (Part 1, 24.5). Handle transient-объекта `0x80000003 + слот`, 8 слотов (sequence-объекты занимают `0x80000000–0x80000002`); persistent — до 16. `FlushContext` освобождает transient-объект; `Startup` и `_TPM_Init` сбрасывают все transient-объекты; `TPM_PT_HR_TRANSIENT_AVAIL` — свободные слоты обоих видов (11 при старте), `TPM_PT_HR_PERSISTENT`, `_AVAIL`, `_MIN` — persistent.

**Primary: детерминизм.** Part 1, 25.6.3: способ получения энтропии для primary — «vendor option». Выбор проекта: `material = KDFa(SHA-256, seed иерархии, "ODTPM-PRIMARY", SHA-256(шаблон TPMT_PUBLIC вместе с unique), inSensitive.data, 384 бита)` заводит HMAC_DRBG (`random.rs`), из него берутся `seedValue` и затем ключ. Одинаковые seed, шаблон и `data` дают тот же объект (тесты: TPM с той же энтропией, snapshot → `restore`, повторное создание после `FlushContext`); `userAuth`, `outsideInfo` и `creationPCR` ключ не меняют; другой шаблон, иерархия или seed — другой ключ; в вывод не входит ни одно proof-значение: endorsement primary (EK) — функция только endorsement seed (EPS) и шаблона (Part 1, 12.4.2: EK меняется лишь через `TPM2_ChangeEPS`). `TPM2_Clear` меняет storage seed (а с ним `shProof` и `ehProof`), но не EPS, поэтому EK переживает `Clear` (тест `endorsement_key_survives_clear`); смена `endorsementAuth` EK тоже не меняет (тест `endorsement_auth_does_not_change_the_ek`). Обычные (не primary) объекты Endorsement-иерархии `Clear` уничтожает (flush иерархии). **`TPM2_ChangeEPS` не реализована** (не сделано: нет команды, EPS не меняется после создания TPM). **Ограничения:** (1) алгоритм вывода — собственный (отклонение от референсного кода, который Part 1 допускает, совместимости ключей с другими TPM нет); (2) поиск простых RSA — алгоритм `rsa`/`crypto-primes` при зафиксированных версиях: смена версии крейтов может изменить RSA-primary для тех же входов (важно для persistent state, срез C); ключи ECC выводятся нашим кодом (32 октета DRBG, повтор до значения в `[1, n−1]`). Эталонные ключи закреплены тестом `golden_primaries_are_pinned_and_their_signatures_verify_externally`.

**`outPrivate` на момент среза B.** Актуальные варианты шифрования описаны в [AES-256-CFB для Storage keys](#aes-256-cfb-для-storage-keys). Формат следует Part 1, 20.3–20.5: `integrity (TPM2B) ‖ symIv (TPM2B, 16 октетов из DRBG) ‖ encSensitive`, `symKey = KDFa(SHA-256, seedValue родителя, "STORAGE", Name, NULL, 128)`, `HMACkey = KDFa(SHA-256, seedValue родителя, "INTEGRITY", NULL, NULL, 256)`, `outerHMAC = HMAC(HMACkey, symIv ‖ encSensitive ‖ Name)`, integrity проверяется до расшифровки (`TPM_RC_INTEGRITY`). `encSensitive` — это `TPM2B_SENSITIVE`, зашифрованный AES-128 в режиме CFB (полноблочная обратная связь; крейты `aes =0.9.4` и `cfb-mode =0.9.1`, ADR-0009) ключом `symKey` (16 октетов) и IV `symIv`, как и объявляет шаблон storage key (`TPM_ALG_AES`, 128, `TPM_ALG_CFB`); `TPM_CAP_ALGS` перечисляет AES и CFB. Тесты: вектор NIST SP 800-38A (F.3.13), round-trip, испорченный блоб, пустой, неполный блок и максимальный размер. **Сверено со срезом C1 по тексту Part 1 v184, 20.2–20.5 (Part 1 v184 скачивается, см. «Источники и сверка»):** `symKey = KDFa(pNameAlg, seedValue родителя, "STORAGE", Name, NULL, bits)`, шифр — симметричный шифр родителя в режиме CFB со случайным `symIv` размером в блок, `HMACkey = KDFa(pNameAlg, seedValue, "INTEGRITY", NULL, NULL, bits дайджеста)`, `outerHMAC = HMAC(HMACkey, symIv ‖ encSensitive ‖ Name)` (`symIv` — маршалированный `TPM2B_IV`, размер входит в HMAC), integrity перед IV, integrity проверяется до расшифровки (в тексте: «size and buffer fields» `TPM2B_SENSITIVE` шифруются) — реализация совпадает. **NOT VERIFIED (остаток):** блоб с другим TPM не проверялся; sensitive-область RSA-ключа хранит `p ‖ q`, а не одно простое (отклонение). В sensitive-области ключа RSA лежат оба простых числа `p ‖ q` (256 октетов), а не одно; `authValue` дополняется нулями до 32 октетов (Part 1, 25.7.3). Формат блоба в срезе C1 не менялся и в snapshot не входит (persistent-объекты хранятся там как `TPM2B_SENSITIVE`, см. «Состояние»).

**Тикеты.** Creation ticket — `HMAC-SHA-256(proof, TPM_ST_CREATION ‖ Name ‖ SHA-256(TPMS_CREATION_DATA))`, verified ticket — `HMAC-SHA-256(proof, TPM_ST_VERIFIED ‖ digest ‖ keyName)` (Part 2, 10.7.3–10.7.4), proof берётся из иерархии объекта. Для проверочного билета в Null используется NULL-тикет, для билета создания используется `nullProof`, меняющийся при TPM Reset. Proof-значения не хранятся: `proof = KDFa(SHA-256, seed, "ODTPM-PHPROOF"/"ODTPM-SHPROOF"/"ODTPM-EHPROOF", [storage seed для ehProof], NULL, 256)` (Part 3, 24.6 разрешает выводить proof из Primary Seeds, для `ehProof` — из SPS и EPS), поэтому `TPM2_Clear` (новый SPS) меняет `shProof` и `ehProof` (и инвалидирует тикеты и объекты Endorsement-иерархии, но не её primary: EK зависит только от EPS); `nullProof` не нужен (тикеты Null hierarchy — NULL). Выдача и проверка `HASHCHECK` описаны выше. [Подпись дайджеста и HASHCHECK](#подпись-дайджеста-и-hashcheck).

**Секреты.** Приватные ключи RSA (`rsa::PrivateKey`, стирается при `Drop`) и ECC (`SigningKey`, стирается), `seedValue`, `authValue`, данные sealed-объекта и промежуточные буферы sensitive-области хранятся в стираемых типах; ни одна структура с секретом не печатается `Debug`; приватные значения не выходят из TPM ни в одном ответе (тесты ищут скаляр, простые числа, `seedValue` и открытые данные в ответах и в `outPrivate`). Сравнение `authValue` — прежним путём среза A (без ранних выходов), integrity — `Mac::verify_slice`. **Приватные RSA-операции (`Sign`; со среза C1 и `RSA_Decrypt`) используют стабильную `rsa =0.10.0` с 2026-11-18.** Host migration passed all 264 `od-tpm` tests, including deterministic RSA key/signature golden checks and external RSA encryption/decryption interoperability; workspace check and formatting also passed. API/feature compatibility is established, but this is not a constant-time certification. Independent review approved the migration on 2026-11-18, resolving ISSUE-064; firmware-target integration is S7-24. Upstream RustSec RUSTSEC-2023-0071 marks `>=0.10.0` patched and RustCrypto release notes describe hardening. ECDSA uses `p256 =0.14.0`: constant-time remains a provider claim (`crypto-bigint`), not independently verified.

**Не сделано в срезе B (срез C1 — сделано: `RSA_Encrypt/RSA_Decrypt`, `ECDH_ZGen`, DA, persistent state; остальное — срез C2 или вне профиля):** `RSA_Encrypt/RSA_Decrypt` (C1), `ECDH_ZGen` (C1)/`ECDH_KeyGen`, HMAC- и XOR-ключи (`TPM2_HMAC`), `TPM2_ObjectChangeAuth`, `CreateLoaded`, `ContextSave/Load`, `ActivateCredential`/`MakeCredential`, `Certify`/`Quote`/`GetTime`, policy-сессии и `Policy*` (объекты с `userWithAuth` CLEAR создаются, но не авторизуются), шифрование параметров сессий (AES-CFB/XOR; AES-128-CFB для `outPrivate` сделан), salted-сессии и bind к объектам, `TPM2_ChangeEPS`/`ChangePPS`, `LoadExternal` с приватной частью, DA, шаблоны EK, persistent state v1 (объекты, persistent-объекты и proof не входят в snapshot; proof выводятся из seeds, поэтому после `restore` тикеты прежних seeds остаются действительными, а persistent-объекты и transient-объекты теряются), `TPM_ALG_SHA1`/`SHA384`.

## Фаза B, срез C1: RSA_Encrypt/Decrypt, ECDH_ZGen, DA, persistent state v2 (S7-23)

Исходная реализация среза в коммите `46f0300`. Код: `crates/od-tpm/src/{asym.rs,da.rs,snapshot.rs}`; изменены `dispatch.rs` (таблица, DA вокруг проверки авторизации), `state.rs` (snapshot v2), `marshal.rs`/`object.rs` (схемы RSAES/OAEP/ECDH в шаблонах ключей), `crypto.rs`, `capability.rs`, `hierarchy.rs`, `startup.rs`, `nv.rs`; тесты — `src/tests_c1.rs`. Соответствие и сертификация TCG не заявляются. **Не входит в срез C1 (срез C2 или вне профиля):** policy-сессии и `Policy*`, шифрование параметров, `ContextSave/Load`, `Quote/Certify/GetTime`, `TPM2_HMAC`, шаблоны EK, NV counters/Extend/SetBits, `ECDH_KeyGen`, `ObjectChangeAuth`, CRB (S7-22).

| Команда | Код | Авторизация | Границы среза C1 |
|---|---|---|---|
| `TPM2_RSA_Encrypt` | `0x174` | нет (нужна только публичная часть) | RSA-2048 или RSA-3072, 65537; `inScheme` (`TPMT_RSA_DECRYPT`): NULL, `TPM_ALG_RSAES`, `TPM_ALG_OAEP`+SHA-256/SHA-384/SHA-512 (хеш ключа и `inScheme` совпадают, иначе `TPM_RC_SCHEME`, параметр 2); выбор padding — Part 3, Table 42 (схема ключа и `inScheme`); NULL+NULL — «сырой» RSA (`m^e mod n`, `m < n`); `label` — пусто или оканчивается нулевым октетом (нуль входит в метку OAEP); `message` ≤ 190/158/126 (OAEP SHA-256/384/512, RSA-2048) или 318/286/254 (RSA-3072), ≤ 245 (RSA-2048) или ≤ 373 (RSA-3072) октетов (RSAES); длиннее модуля — `TPM_RC_SIZE` (NOT VERIFIED, пункт 61). Атрибуты ключа не проверяются (Part 3, 14.2.1) |
| `TPM2_RSA_Decrypt` | `0x159` | handle 1: ключ, USER | RSA-ключ (`TPM_RC_KEY`) с `restricted` CLEAR и `decrypt` SET (`TPM_RC_ATTRIBUTES`); тот же выбор padding и те же схемы; результат — `message`; «сырой» RSA возвращает 256 (RSA-2048) или 384 (RSA-3072) октетов (с ведущими нулями) |
| `TPM2_ECDH_ZGen` | `0x154` | handle 1: ключ, USER | ECC P-256 (`TPM_RC_KEY`), `restricted` CLEAR и `decrypt` SET (`TPM_RC_ATTRIBUTES`), схема ключа ECDH или NULL (`TPM_RC_SCHEME`); `inPoint` (`TPM2B_ECC_POINT`) должна лежать на кривой (`TPM_RC_ECC_POINT`); ответ `outPoint` = **обе координаты** `Z = [d]Q` (Part 3, Table 51; план S7-23 говорил об одном `x`: `x` — первая координата, KDF/хеш — забота вызывающего); кофактор 1 |
| `TPM2_DictionaryAttackLockReset` | `0x139` | handle 1: `TPM_RH_LOCKOUT` (`TPM_RC_VALUE` для другого handle) | `failedTries` = 0 и `lockoutAuth` снова включён; выполняется и в lockout (DA-счётчика), пока `lockoutAuth` не заблокирован. `{NV}` |
| `TPM2_DictionaryAttackParameters` | `0x13A` | handle 1: `TPM_RH_LOCKOUT` | `newMaxTries`, `newRecoveryTime`, `lockoutRecovery` (UINT32, секунды); `failedTries` не меняется. `{NV}` |

**Схемы ключей.** Шаблон RSA-ключа: unrestricted decrypt — схема NULL, `TPM_ALG_RSAES` (без hash на проводе, `TPMS_EMPTY`) или `TPM_ALG_OAEP`+SHA-256/SHA-384/SHA-512 (Part 2, Table 215); restricted decrypt и sign+decrypt — NULL. Шаблон ECC-ключа: unrestricted decrypt — NULL или `TPM_ALG_ECDH`+SHA-256 (Table 216). Это расширило `TPMT_PUBLIC` (`marshal.rs`) и проверку шаблона (`object.rs`); `LoadExternal` принимает те же схемы. `TPM_CAP_ALGS` перечисляет ещё RSAES, OAEP, ECDH.

**Отклонения RSA.** (1) RSAES: крейт `rsa` реализует *implicit rejection* — неверный padding не даёт ошибки, а даёт детерминированное синтетическое сообщение (защита от padding-oracle); Part 3, 14.3.1 требует `TPM_RC_VALUE`. Оставлено как более безопасное отклонение (тест `rsaes_decryption_rejects_invalid_padding_implicitly`). OAEP-неудача и выход за диапазон — `TPM_RC_VALUE` (параметр 1). (2) MGF1 и хеш метки — один хеш, SHA-256, SHA-384 или SHA-512 (хеш OAEP из другого набора — `TPM_RC_HASH`; у ключа со схемой OAEP хеш ключа и `inScheme` совпадают, иначе `TPM_RC_SCHEME`, параметр 2). (3) «Сырой» RSA (NULL) включён: feature `hazmat` крейта `rsa` (`rsa_encrypt`, `rsa_decrypt_and_check` с blinding от DRBG); приватная операция — та же, что у `Sign` ([ISSUE-064](../KNOWN_ISSUES.md#issue-064-s7-rsa-private-ops-not-constant-time) — **теперь достижима и через `RSA_Decrypt`**; host stable migration and independent review are complete; ISSUE-064 is resolved).

**ECDH.** `crates/od-tpm/src/crypto.rs`, `ecc_ecdh`: умножение точки `p256` (`arithmetic`, уже включён `ecdsa`), результат — аффинные координаты. Feature `ecdh` крейта `p256` (ADR-0009: `arithmetic`, `ecdsa`, `ecdh`) **не включён**: `ecdh::diffie_hellman` отдаёт только `x`, а `TPM2_ECDH_ZGen` возвращает точку; feature тянул бы `hkdf` без пользы (KDFe появится вместе с командами, которым она нужна). Постоянное время — заявление поставщика (`crypto-bigint`), нами не проверялось.

**DA (Part 1, 17.8; Part 3, 5.6 и 25; `da.rs`).** Под защитой DA: authValue объекта с `noDA` CLEAR, NV-индекса с `TPMA_NV_NO_DA` CLEAR, `lockoutAuth`. Не защищены: `ownerAuth`, `endorsementAuth`, `platformAuth`, Null, PCR, sequence-объекты (Part 1, 17.8.1: «permanent entity, other than TPM_RH_LOCKOUT»; это уже, чем «auth всех иерархий»), а также объекты иерархии platform и индексы `PLATFORMCREATE` (Part 3, 25.1: «never locked out»). Поведение:

- После проверки наличия закрытой части TPM проверяет DA lockout до роли,
  условий политики и доказательства `authValue`. Это относится к паролю,
  HMAC, `PolicyAuthValue` и `PolicyPassword`. Политика без этих двух
  утверждений при проверке целевой сущности освобождена от DA. Для
  заблокированного `lockoutAuth` также возвращается `TPM_RC_LOCKOUT`.
  Отдельно проверяется DA-защита, унаследованная от `bind`.
- `StartAuthSession` сохраняет DA-класс сущности, использованной для
  вывода `sessionKey`. В текущем профиле это отдельная защита
  `lockoutAuth` для `TPM_RH_LOCKOUT`. Класс сохраняется при аудите,
  сбросе утверждений политики и сохранении контекста. У pure policy
  он действует независимо от DA целевой сущности. Дополнительные
  сессии и `PolicyPassword` также проходят проверку класса привязки.
  Если защищены обе сущности, проверяются оба условия блокировки.
  При неверном доказательстве приоритет имеет защита `lockoutAuth`.
  [TPM Library v185 Part 1 §§16.8.5, 16.8.7](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf), [Part 3 §11.1](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf); проверка учёта описана в TPM Library v185 Part 4 (Supporting Routines), модуль SessionProcess.
- Тело контекста сессии сохраняет DA-класс в битах 2–3 существующего
  поля флагов. У старого HMAC-контекста с записанным handle Lockout класс
  восстанавливается из handle. В старых policy и audit контекстах без
  handle происхождение ключа восстановить невозможно. Они декодируются
  с прежним поведением DA. Reset аннулирует сохранённые сессии, а snapshot
  их не включает. Привязка к объектам и NV остаётся вне текущего профиля.
- Неверный authValue защищённой сущности — `TPM_RC_AUTH_FAIL` (с номером сессии) и `failedTries` + 1; незащищённой — прежний `TPM_RC_BAD_AUTH`, без последствий. `recoveryTime` = 0 — DA выключена: `TPM_RC_BAD_AUTH`, счётчик не растёт, lockout нет; `maxTries` = 0 при включённой DA — lockout всегда.
- Неверный `lockoutAuth` — `TPM_RC_AUTH_FAIL` и отдельное состояние (Part 1, 17.8.5): `lockoutAuth` недоступен (`TPM_RC_LOCKOUT`) пока не пройдёт `lockoutRecovery` секунд `Time` (если 0 — до следующего `Startup`) или не выполнится `DictionaryAttackLockReset` (оно тоже требует доступного `lockoutAuth`, поэтому на практике ждут). `failedTries` при этом не растёт.
- Самовосстановление: через каждые `recoveryTime` секунд `Time` без новых неудач `failedTries` уменьшается на 1, не ниже 0; каждая неудача перезапускает отсчёт. Таймеры volatile (непрерывное питание; после `_TPM_Init` отсчёт начинается заново).
- `Startup` после неупорядоченного выключения (в `orderly` до `Startup` — «нет», то есть `Shutdown` не был вызван до снимка): `failedTries` + 1, если он ещё не равен `maxTries` (Part 1, 17.8.6; **NOT VERIFIED against TPM 2.0 Library v184 17.8.6**: условие и предел записаны по памяти, текст не сверен). Для host-snapshot отдельная оговорка: снимок, снятый на работающем TPM без `Shutdown`, считается неупорядоченным и при `restore` + `Startup` добавляет попытку; «крах до сохранения» (изменение, не попавшее в снимок) эта реализация не видит — это решает защита и частота снимков на host, S9-27 (отклонение, не сверено со спецификацией).
- `TPM2_Clear`: `failedTries` = 0, параметры по умолчанию, `lockoutAuth` включён.
- **Значения по умолчанию** (выбор реализации, NOT VERIFIED: текст отсылает к platform-specific specification, PTP 1.07 их не задаёт): `maxTries` 32, `recoveryTime` 600 с, `lockoutRecovery` 86400 с.
- `TPMA_PERMANENT.inLockout` (бит 9) = DA включена и `failedTries >= maxTries`. `GetCapability(TPM_PT_LOCKOUT_COUNTER/MAX_AUTH_FAIL/LOCKOUT_INTERVAL/LOCKOUT_RECOVERY)` отдаёт `failedTries`, `maxTries`, `recoveryTime`, `lockoutRecovery`.

**Persistent state v2.** Формат `ODTPMSTA` версии 2 (заголовок и SHA-256 — `state.rs`, раскладка payload — `snapshot.rs`): payload = seeds (3 × 32), `Clock`, `resetCount`, `restartCount`, `orderly`; `ownerAuth`, `endorsementAuth`, `lockoutAuth` (`lv8`) и флаги (`ownerAuthSet`, `endorsementAuthSet`, `lockoutAuthSet`, `disableClear`); DA (`failedTries`, `maxTries`, `recoveryTime`, `lockoutRecovery`, `lockoutAuth` включён); NV (до 128 индексов: handle, `nameAlg`, атрибуты, `authPolicy`, `authValue`, данные); persistent-объекты (до 16: handle, иерархия, `TPMT_PUBLIC`, Qualified Name, маршалированный `TPM2B_SENSITIVE` с приватной частью). Все длины ограничены и проверяются, лишние октеты — отказ; handle объекта должен лежать в диапазоне его иерархии; приватная часть должна принадлежать публичной области (иначе отказ); NV-handle — тип `0x01`, без дубликатов. `restore` отвергает: другую версию (**версия 1 — только каркас S7-21, существовала лишь в тестах, — отвергается как `UnsupportedVersion(1)`, а не восстанавливается в TPM с молча пустыми auth и NV**), другую магию, ненулевые флаги, неверную длину, неверный SHA-256, любое поле вне диапазона; никакого «тихого» отката к пустому TPM. SHA-256 защищает от повреждения, не от подмены (аутентификация — S9-27).

**Snapshot — чувствительные данные.** В байтах `Tpm::persistent_snapshot()` лежат seeds, auth иерархий, auth и данные NV, приватные ключи в открытом виде (ADR-0009, решение 5: защита — S9-27, host). Их нельзя логировать (ни crate, ни вызывающий), записывать без защиты или класть в отчёты и эталоны; тест `snapshot_holds_secrets_in_clear_text_and_says_so` фиксирует это свойство, а `Debug` у `Tpm` и ошибок содержимого не печатает. Не в snapshot (volatile по Part 3, 9.3.1): `platformAuth` (после `Startup(CLEAR)` пуст), Null seed, enables, PCR, сессии, transient-объекты, состояние `Shutdown(STATE)` (поэтому `restore` + `Startup(STATE)` — `TPM_RC_VALUE`), DRBG, `Time`, таймеры DA.

**Зависимости среза C1 (исходное состояние на 2026-11-07).** Тогда использовался `rsa =0.10.0-rc.22` с feature `hazmat`; stable migration 2026-11-18 обновила host dependency и lockfile (см. [DEPENDENCIES.md](../policies/DEPENDENCIES.md)). `p256 =0.14.0`: feature `ecdh` не нужен (см. выше). Новых пакетов в `Cargo.lock` нет. Подробности — [DEPENDENCIES.md](../policies/DEPENDENCIES.md).

**Тесты среза C1** (`src/tests_c1.rs`, `cargo test -p od-tpm --offline`): RSA — расшифровка шифртекстов, сделанных независимым Python-кодом (OAEP без метки и с меткой `lbl\0`, RSAES, «сырой» RSA) для закреплённого deterministic-primary; обратное направление (`RSA_Encrypt` к внешнему ключу OpenSSL, `LoadExternal`; «сырой» вывод закреплён, OAEP/RSAES расшифрованы приватными простыми внешнего ключа, и те же шифртексты расшифровал `openssl pkeyutl -decrypt`); round-trip для всех сочетаний схем ключа и `inScheme`; границы размеров; ошибки (ключ не RSA, атрибуты, метка, схема, hash, размеры, авторизация, handle). ECDH — `Z` независимого Python (аффинная арифметика P-256, `[d_B]Q_A` с закрытым ключом OpenSSL, `openssl pkeyutl -derive` дал тот же `x`), равенство `[d_A]Q_B` и `[d_B]Q_A` между двумя ключами TPM, ошибки (точка вне кривой, размеры, атрибуты, тип ключа, авторизация). DA — порог (`maxTries`) и `TPM_RC_LOCKOUT`, что защищено и что нет, самовосстановление и перезапуск таймера, нулевые параметры, `DictionaryAttackLockReset` и `DictionaryAttackParameters` только с `lockoutAuth`, блокировка `lockoutAuth` (`lockoutRecovery` > 0 и = 0, `Startup`), HMAC-сессии, `Clear`, переживание `_TPM_Init`. Snapshot — round-trip (те же auth, NV с блокировкой, DA, persistent-объекты owner/endorsement/platform; те же подписи ECDSA/RSASSA; тот же primary; байт-в-байт тот же повторный snapshot), каждый бит и каждое усечение — отказ, чужие версии (0, 1, 3, …) и v1-снимок, внутренне несогласованные поля при верном SHA-256, мутационные тесты (команды и payload) без паники. Независимые векторы получены Python (стандартная библиотека, `hashlib`/`pow`) 2026-11-07 и сверены с OpenSSL 4.1.0; скрипт в репозитории не хранится (как векторы прежних срезов), метод описан в заголовке `tests_c1.rs`.

## Фаза B, срез C2: policy-сессии, ContextSave/Load, TPM2_HMAC, Quote, Certify (S7-23)

Исходная реализация среза в коммите `2da9887`. Код: новые модули `crates/od-tpm/src/{policy.rs,context.rs,attest.rs}` и `src/tests_c2.rs`; изменены `dispatch.rs` (таблица 56 команд, проверка авторизации policy-сессией, роль USER/ADMIN), `session.rs` (виды сессий, сохранённые сессии), `object.rs`/`object_cmd.rs`/`marshal.rs` (keyed-hash ключи с HMAC-схемой, `userWithAuth`/`adminWithPolicy` при авторизации), `state.rs`/`startup.rs` (состояние контекстов), `capability.rs`, `codes.rs`, `response.rs`. Соответствие и сертификация TCG не заявляются. Источник: Library v184 (Part 1: 17.7.1–17.7.8, 17.8.3, 28.2–28.6 (Equations 50–52); Part 2: Table 14, Table 20 (`TPM_RC_POLICY_FAIL/POLICY_CC/PCR_CHANGED/CPHASH/EXPIRED/POLICY`), Tables 23, 25, 241–245, 10.12.2–10.12.13 (Tables 142, 143, 151, 152), 14.1–14.7; Part 3: 5.6, 11.1, 11.2, 15.5, 18.1, 18.2, 18.4, 23.1–23.7, 23.11, 23.17–23.19, 28.2–28.4, 30.2), прочитано 2026-11-07; **v185 недоступна**: всё ниже «по v184, NOT VERIFIED против v185». Part 4 не использовалась.

| Команда | Код | Авторизация | Границы среза C2 |
|---|---|---|---|
| `TPM2_PolicyRestart` | `0x180` | — (handle: policy-сессия) | digest в нули, `commandCode`, `cpHash`, `pcrUpdateCounter` и признаки `isAuthValueNeeded`/`isPasswordNeeded` в начальное состояние; `nonceTPM` сохраняется; параметров нет (`TPM_RC_SIZE`) |
| `TPM2_PolicyPCR` | `0x17F` | — | параметры `pcrDigest` (до 32 октетов), `pcrs` (один или оба банка SHA-256 и SHA-384, `sizeofSelect` 3); digest PCR — SHA-256 по полным значениям в порядке селекторов и затем индексов; несовпадение `pcrDigest` — `TPM_RC_VALUE` (параметр 1), digest сессии не меняется; пустой `pcrDigest` берёт значение TPM; запоминается `pcrUpdateCounter`, изменение любого PCR → `TPM_RC_PCR_CHANGED`; extend: `H(policyDigest ‖ 0000017F ‖ pcrs ‖ digestTPM)` |
| `TPM2_PolicyOR` | `0x171` | — | `TPML_DIGEST` от 2 до 8 записей (`TPM_RC_SIZE`, параметр 1); текущий digest должен быть в списке (`TPM_RC_VALUE`); новый digest `H(0…0 ‖ 00000171 ‖ digests)` |
| `TPM2_PolicyAuthValue` | `0x16B` | — | extend `H(policyDigest ‖ 0000016B)`, `isAuthValueNeeded` SET, `isPasswordNeeded` CLEAR |
| `TPM2_PolicyCommandCode` | `0x16C` | — | команда вне таблицы — `TPM_RC_POLICY_CC` (параметр 1), другой код после установленного — `TPM_RC_VALUE`; extend `H(policyDigest ‖ 0000016C ‖ code)` |
| `TPM2_PolicySecret` | `0x151` | handle 1 (`authHandle`: иерархия, объект, NV-индекс; USER) паролем, HMAC- или policy-сессией; handle 2 — policy-сессия | параметры `nonceTPM`, `cpHashA`, `policyRef`, `expiration`; PolicyUpdate двумя extend: `H(d ‖ 00000151 ‖ Name(authHandle))`, затем `H(· ‖ policyRef)`; `nonceTPM` непустой должен совпасть с nonce сессии; `cpHashA` — пусто или 32 октета (`TPM_RC_SIZE`, параметр 2), другой при установленном — `TPM_RC_CPHASH`; **`expiration` только 0** (иначе `TPM_RC_VALUE`, параметр 4: нужны timeout и билеты); ответ: пустой `timeout` и NULL-билет `TPM_ST_AUTH_SECRET`; авторизация проверяется и для trial-сессии |
| `TPM2_PolicyGetDigest` | `0x189` | — | `TPM2B_DIGEST` текущего digest |
| `TPM2_PolicyPassword` | `0x18C` | — | extend `H(policyDigest ‖ 0000016B)`, `isPasswordNeeded` SET, `isAuthValueNeeded` CLEAR |
| `TPM2_ContextSave` | `0x162` | сессии запрещены (`TPM_RC_AUTH_CONTEXT`) | transient-объект или сессия; sequence-объект и прочие handle — `TPM_RC_VALUE` (handle 1) |
| `TPM2_ContextLoad` | `0x161` | сессии запрещены | см. «Контексты» |
| `TPM2_HMAC` | `0x155` | handle 1: ключ (USER) | см. «TPM2_HMAC» |
| `TPM2_Quote` | `0x158` | handle 1: ключ подписи (USER) | см. «Аттестация» |
| `TPM2_Certify` | `0x148` | handle 1: сертифицируемый объект (**ADMIN**), handle 2: ключ подписи (USER) | см. «Аттестация» |

**Policy-сессии.** `TPM2_StartAuthSession` теперь принимает `TPM_SE_POLICY` и `TPM_SE_TRIAL` (без salt, `symmetric` NULL, `authHash` SHA-256, как у HMAC-сессий; `bind` для policy-сессии только вычисляет `sessionKey`, привязки нет: Part 3, 11.1.1). Handle policy-сессии — `0x03nnnnnn`, HMAC — `0x02nnnnnn`, общие 64 слота. Начальный `policyDigest` — нулевой (32 октета). Trial-сессия обновляет digest без проверок (кроме разбора параметров и авторизации `PolicySecret`) и **не авторизует** (`TPM_RC_ATTRIBUTES`, сессия n). Digest считается по Part 3, 23.x: `H(old ‖ commandCode ‖ данные)`; векторы проверены Python (`hashlib`). **Использование policy-сессии в авторизации** (Part 3, 5.6, шаг 8; Part 1, 17.7): `cpHash` установленный должен совпасть (`TPM_RC_POLICY_FAIL`), `commandCode` установленный — совпасть (`TPM_RC_POLICY_CC`), `policyDigest` — равен `authPolicy` сущности (`TPM_RC_POLICY_FAIL`; у иерархий `authPolicy` нет — policy-сессия не годится), `pcrUpdateCounter` установленный — равен текущему (`TPM_RC_PCR_CHANGED`); при `isAuthValueNeeded` ключ HMAC — `sessionKey ‖ authValue`, пустой HMAC — отказ, иначе ключ — `sessionKey` (пустой ключ допускает пустой HMAC, Part 1, 17.7.6); policy-отказ не считается попыткой DA (Part 1, 17.8.3); ошибка HMAC при нужном authValue — `TPM_RC_AUTH_FAIL` (DA-защищённая сущность). ADMIN-роль с policy-сессией требует `PolicyCommandCode` (шаг 6, `TPM_RC_POLICY_FAIL`). Роли (шаги 5, 7): для USER-роли объекта при `userWithAuth` CLEAR пароль и HMAC — `TPM_RC_POLICY_FAIL` (было `TPM_RC_AUTH_UNAVAILABLE` в срезе B; шаг 1 по-прежнему даёт `TPM_RC_AUTH_UNAVAILABLE` объекту без приватной части); для ADMIN-роли (`objectHandle` `TPM2_Certify`) при `adminWithPolicy` SET пароль и HMAC — `TPM_RC_AUTH_TYPE`. [Политики NV-индексов](#политики-nv-индексов) расширяют исходные правила среза. Доступные команды и недостающие обязательные варианты перечислены в [целевом профиле PTP](#целевой-профиль-pc-client-ptp-107). Авторизация `authHandle` в `PolicySecret` — обычная авторизация handle (DA, `phEnable` и т. п. как у любой другой команды); отключённая иерархия — `TPM_RC_HIERARCHY`. Если `PolicySecret` авторизуется policy-сессией, для неё требуется `isAuthValueNeeded` или `isPasswordNeeded` (`TPM_RC_MODE` при отсутствии обоих флагов, Part 3, §23.4.1).

`PolicyPassword` и `PolicyAuthValue` обновляют digest одним кодом `0x16B`. Последнее из двух утверждений выбирает проверку пароля или HMAC. При активном `isPasswordNeeded` policy-сессия передаёт `authValue` в поле `hmac`. Состояние политики проверяется до пароля, неверный пароль учитывается DA для защищённой сущности. Для непустого поля TPM возвращает HMAC по `rpHash` с ключом `sessionKey`, для пустого оставляет поле ответа пустым. При `ContextSave/Load` используется существующий флаг. [TPM Library v185 Part 1, §§16.4, 16.6.16](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf#page=129), [Part 3, §23.18](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=252).

После успешной команды авторизующая policy-сессия с `continueSession = 1` получает новый `nonceTPM` и начальные значения `PolicyState`. Сброс выполняется после вычисления шифротекста и HMAC ответа. `policyDigest` становится нулевым, ограничения команды, cpHash и поколения PCR снимаются, флаги `PolicyAuthValue` и `PolicyPassword` возвращаются к исходным. Ошибка сохраняет состояние политики и nonce. С `continueSession = 0` успешная команда освобождает сессию. Отдельная целевая сессия `PolicySecret` сохраняет добавленный assertion. [TPM Library v185 Part 1, §§16.7.1 и 16.7.8](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf#page=139), [ISSUE-584](../KNOWN_ISSUES.md#issue-584).

При `PolicySecret` `authHandle` обычного объекта должен иметь `userWithAuth = SET`, включая авторизацию policy-сессией. Для поддерживаемого непинового NV-индекса требуется `AUTHREAD = SET`. Модель возвращает `TPM_RC_POLICY_FAIL` для объекта и `TPM_RC_AUTH_TYPE` для индекса при отсутствии соответствующего атрибута. Проверка идёт до обновления целевой политики. [TPM Library v185 Part 3, §23.4.1](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=218), [ISSUE-590](../KNOWN_ISSUES.md#issue-590).

**Контексты (`context.rs`).** Формат по Part 1, 28.3 (Equations 50–52) и Part 2, 14.5: `TPMS_CONTEXT = sequence ‖ savedHandle ‖ hierarchy ‖ contextBlob`; `contextBlob = integrity (TPM2B) ‖ encContext`, `encRoot = KDFa(SHA-256, hProof, "ODTPM-CTXENC", resetValue, empty, 256)`, `(symKey, symIv) = KDFa(SHA-256, encRoot, "CONTEXT_ENCRYPT", sequence, handle, 256)` (16 + 16 октетов; ключ и IV строятся после проверки integrity), `encContext = AES-128-CFB(TPM2B_CONTEXT_SENSITIVE = размер ‖ sequence ‖ тело)`, `integrity = HMAC-SHA-256(hProof, resetValue [‖ clearCount] ‖ sequence ‖ handle ‖ encContext)`; `clearCount` — отдельный volatile-счётчик TPM Restart (Part 1, 28.3: растёт на каждом Restart; хранится в `ContextState`, ездит с `Shutdown(STATE)`, Resume его не меняет, Reset обнуляет; не `restartCount` из `TPMS_CLOCK_INFO`, который растёт и на Resume) — только для `savedHandle` `0x80000002` (объект с `stClear`). `hProof` — proof иерархии контекста (`shProof`/`phProof`/`ehProof` из seeds; для Null и всех сессий — `nullProof = KDFa(SHA-256, Null seed, "ODTPM-NULLPROOF", …)`), `resetValue = KDFa(SHA-256, Null seed, "ODTPM-CTXRESET", …)` (Null seed новый на каждый Reset и сохраняется на Restart/Resume — срок жизни `resetValue`, который называет текст; отдельного значения нет). Следствия (тесты): контекст не загружается после `TPM2_Clear` (новый storage seed; для Endorsement — тоже), после TPM Reset (для всех иерархий, включая Null), при выключенной иерархии (`TPM_RC_HIERARCHY`, параметр 1); переживает Restart (`Shutdown(STATE)` + `Startup(CLEAR)`) и Resume; объект со `stClear` переживает Resume, но не Restart (`TPM_RC_INTEGRITY`). Отказы: чужое или повреждённое тело — `TPM_RC_INTEGRITY` (параметр 1; любой изменённый бит заголовка или блоба отвергается, тест перебирает все биты), `sequence` больше выданных — `TPM_RC_VALUE`, неизвестный `savedHandle`/`hierarchy` — `TPM_RC_VALUE`, блоб, не делящийся на integrity и шифртекст, — `TPM_RC_SIZE`; верная integrity с другим внутренним `sequence` — режим отказа (`TPM_RC_FAILURE`, `failed` SET; Part 2, 14.5; покрыто unit-тестом `context.rs`). Объекты: тело — публичная часть, Qualified Name, иерархия, приватная часть (`TPM2B_SENSITIVE`); сохранённый объект остаётся загруженным, контекст можно загрузить много раз (каждая загрузка занимает слот: `TPM_RC_OBJECT_MEMORY`); счётчик `sequence` объектов растёт с каждым сохранением. Сессии: `ContextSave` вынимает сессию из слота, слот остаётся за ней (handle не меняется), сессия считается активной (`TPM_PT_HR_ACTIVE`), загрузка — один раз, только контекст последнего сохранения (`TPM_RC_HANDLE`, параметр 1, для чужого, устаревшего и использованного), `FlushContext` забывает сохранённую сессию; `TPM_CAP_HANDLES` с типом `0x03` перечисляет сохранённые (с типом `0x02`: TPM не знает тип). Записи о сохранённых сессиях и счётчики — volatile, входят в состояние `Shutdown(STATE)` (Restart и Resume), Reset и `_TPM_Init` без `STATE` их обнуляют; в snapshot не входят. **Sequence-объекты (срез 8).** Сохраняются hash-sequence (SHA-256/384/512), sign- и verify-sequence (RSA, ECC, ML-DSA): `savedHandle` `0x80000001`, `hierarchy` `TPM_RH_NULL` (proof — `nullProof`, Reset обрывает контекст), `sequence` — счётчик объектов. Тело (наше): authValue, состояние хеша (сериализованное состояние SHA-2 или буфер сообщения ML-DSA), Name ключа, схема, контекстная строка ML-DSA, флаг первого буфера, первые 4 октета сообщения (проверка `TPM_GENERATED`); у verify-sequence ещё три аккумулятора билета (`HmacSha256Stream`: идентификатор proof = SHA-256(proof) и внутреннее состояние хеша; сам proof и блок ключа в тело не пишутся, при `ContextLoad` блок ключа выводится заново из текущего proof, а контекст после смены proof иерархии — `TPM_RC_INTEGRITY` (параметр 1), без режима отказа; NOT VERIFIED: код отказа выбран проектом). Как у объекта, sequence остаётся загруженной, контекст грузится много раз (слот sequence: `TPM_RC_OBJECT_MEMORY`); устаревший контекст возвращает sequence к сохранённому состоянию. HMAC-, event- и платформенные sequence не сохраняются (`TPM_RC_VALUE`, handle 1); контекст больше 4096 октетов (сообщение ML-DSA около 3993 октетов и больше) — `TPM_RC_SIZE`, handle 1. Верная integrity с телом, которое не разбирается, — режим отказа, как у объектов и сессий. **`TPM_RC_CONTEXT_GAP` (срез 8).** Окно `contextID` сохранённых сессий — `CONTEXT_GAP_MAX` = 0xFFFF (`TPM_PT_CONTEXT_GAP_MAX`): сохранение сессии, чей `contextID` дальше этого от самой старой сохранённой сессии, — `TPM_RC_CONTEXT_GAP` (предупреждение, без номера handle/параметра; сессия остаётся загруженной, счётчик не меняется); `TPM_RC_CONTEXT_GAP` возвращается только при сохранении; при загрузке контекст сессии, которого нет среди сохранённых (устаревший), — `TPM_RC_HANDLE` (параметр 1) на любом расстоянии от счётчика, как и для несохранённой сессии; сохранённая сессия загружается при любом расстоянии. Объекты и sequence под пробел не подпадают. Значение 0xFFFF и места отказов не сверены с Part 3/4.

Ключ и IV шифрования контекста зависят от `resetValue`. Он меняется при TPM Reset и сохраняется при Restart и Resume. Разметка контекста и проверка integrity сохраняют существующий формат. [TPM Library v185 Part 3, §9.3.1](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf#page=43), [ISSUE-586](../KNOWN_ISSUES.md#issue-586).

**TPM2_HMAC и keyed-hash ключи (`attest.rs`, `object.rs`).** Шаблон `KEYEDHASH` теперь может быть ключом HMAC: `sign` SET, `decrypt` и `restricted` CLEAR, схема `TPM_ALG_HMAC` (SHA-256) или NULL (иначе `TPM_RC_ATTRIBUTES`/`TPM_RC_SCHEME`, параметр 2); ключ — из `inSensitive.data` (до 128 октетов, `sensitiveDataOrigin` CLEAR) или сгенерированный TPM (32 октета, data пусто, `sensitiveDataOrigin` SET); sealed data по-прежнему без `sign`, схема NULL. `TPM2_HMAC` (Part 3, 15.5): `TPM_RC_KEY` без `sign`, `TPM_RC_TYPE` для другого типа ключа, `TPM_RC_ATTRIBUTES` для `restricted`; `hashAlg` — SHA-256 или NULL, иначе `TPM_RC_HASH` (параметр 2); хеш схемы ключа задаёт `hashAlg` (NULL или тот же), для ключа с NULL-схемой `hashAlg` обязан быть SHA-256 (`TPM_RC_VALUE`, параметр 2; Part 3, Table 75); `buffer` до 1024 октетов (`TPM_RC_SIZE`). Вектор RFC 4231 (случаи 1–4) проходит для обеих схем. Это **ответ на T-03/K-10 `WINDOWS_PLATFORM_REQUIREMENTS.md`** (требование Microsoft к `TPM2_HMAC`): команда есть; что именно из Windows её вызовет — гипотеза до трассы S7-32. TPM реализует `TPM2_HMAC`, не `TPM2_MAC` (один код команды, Part 3, 15.5.1). `TPM2_Sign` с HMAC-ключом (HMAC-подпись) и `TPM2_Unseal` не поддержаны для такого ключа (`TPM_RC_KEY`, `TPM_RC_ATTRIBUTES`), restricted keyed-hash и XOR-ключи не реализованы.

**Аттестация (`attest.rs`).** `TPMS_ATTEST` (Part 2, Table 151): `magic = 0xFF544347`, `type` (`0x8018` Quote, `0x8017` Certify), `qualifiedSigner` — Qualified Name ключа подписи, `extraData` = `qualifyingData` (до 34 октетов), `clockInfo`, `firmwareVersion` (`TPM_PT_FIRMWARE_VERSION_1 << 32`), `attested`; подписывается SHA-256 от этих октетов (RSASSA-PKCS1-v1_5 или ECDSA по схеме ключа; схема ключа главнее, `inScheme` NULL или та же; для ключа с NULL-схемой `inScheme` обязана быть не NULL: `TPM_RC_SCHEME`; хеш только SHA-256). Ответ — `TPM2B_ATTEST` и `TPMT_SIGNATURE`. `Quote`: `TPMS_QUOTE_INFO` — выбор PCR (один банк SHA-256) и SHA-256 по значениям выбранных PCR в порядке индексов (пустой выбор — SHA-256 пустой строки). `Certify`: `TPMS_CERTIFY_INFO` — Name и Qualified Name объекта, нужна его приватная часть (иначе `TPM_RC_AUTH_UNAVAILABLE` на шаге 1 авторизации); ADMIN-роль: с `adminWithPolicy` нужна policy-сессия с `PolicyCommandCode(TPM_CC_Certify)`. Ключ без `sign` — `TPM_RC_KEY`, `x509sign` — `TPM_RC_ATTRIBUTES` (handle n); restricted signing key подписывает аттестации (её назначение). **Обфускация** (Part 3, 18.1): для ключа вне Endorsement и Platform `resetCount`, `restartCount` и `firmwareVersion` увеличиваются на части `KDFa(SHA-256, shProof, "OBFUSCATE", QN ключа, пусто, 128)` (октеты 0–7, 8–11, 12–15, big-endian с переполнением; порядок текст оставляет реализации); `Clock` не обфусцируется. **Не реализовано:** `GetTime`, `CertifyCreation`, `GetSessionAuditDigest`, `GetCommandAuditDigest`, `NV_Certify`, `CertifyX509`, `signHandle` = `TPM_RH_NULL` (текст допускает неподписанную аттестацию), ECDAA.

**GetCapability.** `TPM_CAP_COMMANDS` — таблица из 56 команд (тест сверяет список и `TPM_PT_TOTAL_COMMANDS`); `TPM_CAP_ALGS` — 12 алгоритмов (добавлен `TPM_ALG_HMAC` `0x0005`, биты hash+signing); `TPM_CAP_HANDLES` с `0x02xxxxxx` — загруженные сессии обоих семейств под их типами (`0x02`/`0x03`), с `0x03xxxxxx` — сохранённые (с типом `0x02`); `TPM_PT_HR_ACTIVE` считает загруженные и сохранённые сессии.

**Не сделано в срезе C2 (S7-23 не принимается целиком).** *Обновление: срез C3 закрыл шифрование параметров (AES-128-CFB и XOR, на авторизующих сессиях), NV `Increment`/`Extend`/`SetBits` со счётчиками, `TPM2_GetTime` и `signHandle` = `TPM_RH_NULL`; текст ниже — состояние на конец среза C2.* Из плана S7-23 остались: **шифрование параметров** (`TPMA_SESSION.decrypt/encrypt`, AES-CFB и XOR: `TPM_RC_SYMMETRIC`; salted-сессии и `bind` к объекту), **шаблоны EK по TCG EK Credential Profile и сертификат EK/NV-индекс** (T-04; EK как primary Endorsement есть, шаблон профиля и сертификат — нет), **NV `Increment`/`Extend`/`SetBits` и счётчики** (определение такого индекса — `TPM_RC_ATTRIBUTES`), **`TPM2_GetTime`**, `PolicySigned`/`PolicyTicket`/`PolicyNV`/`PolicyLocality`/`PolicyPassword`/`PolicyCpHash`/`PolicyAuthorize` и др., `SetPrimaryPolicy`, `ChangePPS/EPS`, `ObjectChangeAuth`, `CreateLoaded`, `ActivateCredential`/`MakeCredential`, `TPM2_Sign` с тикетами для restricted-ключей (`Hash`/`SequenceComplete` выдают NULL-билеты), HMAC-подпись (`Sign` с keyed-hash), `PolicySecret` с ненулевым `expiration`. Решение, что из этого нужно Windows, — S7-30/S7-32 (трасса загрузчика не снята).

**Зависимости среза C2.** Новых пакетов нет, `Cargo.toml` и `Cargo.lock` не менялись: AES-128-CFB (`aes`, `cfb-mode`), HMAC/KDFa (`hmac`, `sha2`) и RSA/ECDSA для контекстов, `Quote`/`Certify` и `TPM2_HMAC` уже подключены срезами A–C1.

**Тесты среза C2** (`src/tests_c2.rs` и unit-тесты `context.rs`; `cargo test -p od-tpm --offline`): policy — digest `PolicyAuthValue`, `PolicyCommandCode`, `PolicyPCR` (PCR 0 и 4 после `PCR_Extend`), `PolicyOR`, `PolicySecret` совпадают с векторами Python `hashlib` (`H(old ‖ CC ‖ данные)`); `PolicyPCR` с неверным digest/PCR, изменённым PCR (`TPM_RC_PCR_CHANGED`), `PolicyRestart` (сброс, nonce сохранён), `PolicyOR` (меньше двух, нет совпадения, trial), `PolicyCommandCode` (код вне таблицы, другой код, trial), `PolicySecret` (неверный пароль, HMAC-сессия, nonce, `cpHashA`, `expiration`, не policy-handle, отключённая иерархия, авторизация policy-сессией и `TPM_RC_MODE`); объект с `authPolicy` и `userWithAuth` CLEAR: пароль → `TPM_RC_POLICY_FAIL`, верная policy-сессия → успех (повторно тоже), чужой digest → `POLICY_FAIL`, другой command code → `POLICY_CC`, trial → `ATTRIBUTES`, `PolicyAuthValue` с HMAC (неверный и пустой — `AUTH_FAIL` и DA, policy-отказ — без DA), `PolicyPCR` + смена PCR, `PolicyOR` как `authPolicy`; ADMIN-роль `Certify`. Контексты — round-trip объекта (тот же ключ подписывает те же октеты), перебор каждого бита контекста (все отвергаются), коды отказов, смерть контекста после `Clear`, Reset, выключенной иерархии, `stClear` после Restart, сессии (сохранить/загрузить один раз, устаревший контекст, `Flush`, привязанная HMAC-сессия, Restart/Resume/Reset), ошибки handle, `TPM_RC_OBJECT_MEMORY`. `TPM2_HMAC` — RFC 4231 (случаи 1–4, обе схемы), ключ, созданный TPM, все ошибки, шаблоны. Аттестации — `Quote` платформенного ключа ECDSA: структура собрана байт в байт по Part 2, подпись проверена TPM `VerifySignature` и **внешним Python** (ECDSA P-256, аффинная арифметика, детерминированная подпись закреплена), `Certify` ключом RSA-2048: подпись RSASSA проверена Python (`pow(sig, 65537, n)` против EMSA-PKCS1-v1_5 от SHA-256); обфускация ключа Storage пересчитана в тесте; ошибки `Quote`/`Certify`. Persistent HMAC-ключ и ключ с `authPolicy` переживают snapshot. Прогон искажённых команд всех 12 новых кодов (случайные параметры, разные handle, с сессиями и без) не вызывает паники. Эталоны Python получены 2026-11-07 (стандартная библиотека), скрипт в репозитории не хранится (как векторы прежних срезов); метод описан в заголовке `tests_c2.rs`.

## Фаза B, срез C3: NV counter/bits/extend, GetTime, signHandle NULL, шифрование параметров, snapshot v3 (S7-23)

Исходная реализация среза в коммите `9c7f46c`. Код: `crates/od-tpm/src/nv.rs` (типы индексов, `Increment`/`Extend`/`SetBits`), `attest.rs` (`GetTime`, NULL-подпись), новый модуль `paramenc.rs` (шифрование параметров), `session.rs`/`context.rs` (`symmetric` сессии, в контексте сессии), `dispatch.rs` (таблица 60 команд, проверка и применение `decrypt`/`encrypt`), `snapshot.rs`/`state.rs` (snapshot v3), `marshal.rs` (`TpmtSignature::Null`), `capability.rs` (`TPM_ALG_XOR`); тесты — `src/tests_c3.rs`, unit-тесты `paramenc.rs`. Соответствие и сертификация TCG не заявляются. Источник: Library v184 (Part 1: 19.1–19.3, 9.4.7.3, 17.7; Part 2: Table 11, 13.2 (Tables 231, 233), 10.11.6, 10.12.2 (Tables 140, 141), 11.1.3–11.1.6 (Tables 156–159), Table 14 (коды `NV_Increment` 0x134, `NV_SetBits` 0x135, `NV_Extend` 0x136, `GetTime` 0x14C), Table 23 (`TPM_ST_ATTEST_TIME` 0x8019); Part 3: 11.1.1, 18.1, 18.7, 23.2.2–23.2.5, 23.4, 31.2, 31.3.1, 31.7–31.10).

| Команда | Код | Авторизация | Границы среза C3 |
|---|---|---|---|
| `TPM2_NV_Increment` | `0x134` | handle 1: platform, owner, сам индекс (как у `NV_Write`); handle 2 — индекс | индекс `TPM_NT_COUNTER` (иначе `TPM_RC_ATTRIBUTES`, затем `TPM_RC_NV_LOCKED` при `WRITELOCKED`); счётчик — 8 октетов, big-endian; первое увеличение начинает с наибольшего значения любого счётчика (хранится, в snapshot) плюс 1 (Part 3, 31.2), далее +1; `WRITTEN` SET; `u64::MAX` — `TPM_RC_NV_RANGE`, ничего не меняется. `{NV}` |
| `TPM2_NV_Extend` | `0x136` | как у `NV_Increment` | индекс `TPM_NT_EXTEND` (иначе `TPM_RC_ATTRIBUTES`, затем `TPM_RC_NV_LOCKED`); `data_new = SHA-256(data_old ‖ data)`, для незаписанного индекса `data_old` — нулевой digest; `data` до 512 октетов (`TPM2B_MAX_NV_BUFFER`; больше — `TPM_RC_SIZE`, параметр 1), может быть пустым. `{NV}` |
| `TPM2_NV_SetBits` | `0x135` | как у `NV_Increment` | индекс `TPM_NT_BITS` (иначе `TPM_RC_ATTRIBUTES`, затем `TPM_RC_NV_LOCKED`); параметр `bits` — `UINT64`, OR с текущим 8-октетным значением (незаписанный индекс — нули); `WRITTEN` SET, даже если ни один бит не изменился. `{NV}` |
| `TPM2_GetTime` | `0x14C` | handle 1: `TPM_RH_ENDORSEMENT` (`privacyAdminHandle`, USER; нужен `ehEnable`), handle 2: ключ подписи (USER) или `TPM_RH_NULL` | параметры `qualifyingData` (до 34 октетов), `inScheme`; ответ — `TPM2B_ATTEST` с `TPM_ST_ATTEST_TIME` (0x8019) и `TPMT_SIGNATURE`; см. «GetTime» |

**NV-типы** (расширение «NV-базы» среза A). `DefineSpace` принимает `TPM_NT_ORDINARY` (0), `TPM_NT_COUNTER` (1), `TPM_NT_BITS` (2), `TPM_NT_EXTEND` (4). `TPM_RC_SIZE` (параметр 2), если `dataSize` счётчика или bit field не 8, extend-индекса не 32 (digest `nameAlg`; поддержан только SHA-256) — Part 3, 31.3.1. `TPM_NT_PIN_FAIL`, `TPM_NT_PIN_PASS`, reserved значения (0x3, 0x5–0x7, 0xA–0xF) и `CLEAR_STCLEAR` — `TPM_RC_ATTRIBUTES`, как и прочие неподдержанные атрибуты среза A. `NV_Write` счётчика, bit field и extend-индекса — `TPM_RC_ATTRIBUTES` (после проверки `WRITELOCKED`, Part 3, 31.7.1); `NV_Read` читает любой тип (незаписанный — `TPM_RC_NV_UNINITIALIZED`). Имя индекса меняется с `WRITTEN`, как раньше. `TPM2_Clear` удаляет созданные owner'ом счётчики и extend-индексы, как любые другие; наибольшее значение счётчика остаётся (счётчик, удалённый и определённый заново, не идёт назад).

**GetTime** (`attest.rs`). `TPMS_ATTEST` (`magic`, `TPM_ST_ATTEST_TIME`, `qualifiedSigner`, `extraData` = `qualifyingData`, внешний `clockInfo`, внешний `firmwareVersion`) и `TPMS_TIME_ATTEST_INFO` (Table 141): `TPMS_TIME_INFO` (`Time` — миллисекунды питания, `power_ms`, то же значение, что `TPM2_ReadClock`; `TPMS_CLOCK_INFO`) и `firmwareVersion`. Внутренние копии — в открытом виде; внешние `clockInfo.resetCount`, `restartCount` и `firmwareVersion` обфусцируются, если ключ не в Endorsement и не в Platform (Part 3, 18.1, 18.7.1: у ключа Storage и у `TPM_RH_NULL` внешние и внутренние копии различаются). Подпись и схема — как у `Quote` (RSASSA-PKCS1-v1_5 или ECDSA, SHA-256; схема ключа главнее). Проверка подписи внешним кодом: открытый ключ, `TPM2B_ATTEST` и подпись (RFC 6979 делает ECDSA детерминированной) закреплены в `tests_c3.rs`, подпись проверена 2026-11-07 чистым Python (аффинная арифметика P-256 над SHA-256 от attest; изменённый attest не проходит).

**signHandle = `TPM_RH_NULL`** (Part 3, 18.1; `Quote`, `Certify`, `GetTime`). Команда выполняет всё остальное, подпись — NULL-подпись: `TPMT_SIGNATURE` из одного `sigAlg` = `TPM_ALG_NULL`; `inScheme` обязана быть корректной схемой подписи (RSASSA, ECDSA, NULL; другая — `TPM_RC_SCHEME`, параметр 2), на формат не влияет; значения обфусцированы с Qualified Name `TPM_RH_NULL` (4 октета handle: «The QN for TPM_RH_NULL is TPM_RH_NULL», Part 3 v184, 18.1), и те же 4 октета записаны в `qualifiedSigner` («Qualified Name of the signing key», Part 2, Table 151; вывод из двух текстов, прямой фразы о NULL-подписанте нет — NOT VERIFIED). Авторизации у `TPM_RH_NULL` нет: сессия проверяется против пустого `authValue`, как и в других местах, где допустим этот handle (непустой пароль — `TPM_RC_BAD_AUTH`). `Certify` по-прежнему требует ADMIN-авторизацию сертифицируемого объекта.

**Шифрование параметров на момент среза C3** (`paramenc.rs`, Part 1 v184, 19). Действующие размеры ключей, обработка ошибок и derivation описаны в [AES-256-CFB для сессий](#aes-256-cfb-для-сессий). `TPM2_StartAuthSession` принимает `symmetric` (`TPMT_SYM_DEF`): `TPM_ALG_NULL`; XOR (`TPM_ALG_XOR`, хеш SHA-256, без режима); AES-128-CFB (`TPM_ALG_AES`, 128 бит, режим `TPM_ALG_CFB`). Прочее — с номером параметра 4: другой алгоритм `TPM_RC_SYMMETRIC`, другой размер ключа AES `TPM_RC_KEY_SIZE`, другой режим `TPM_RC_MODE` (Part 3, 11.1.1), другой хеш XOR `TPM_RC_HASH`. Атрибут `decrypt`: первый параметр команды (размерный буфер) приходит зашифрованным, TPM расшифровывает его область данных (размер не шифруется) после проверки авторизации, cpHash считается по зашифрованным октетам (Part 1, 19.1: шифрование до cpHash). Атрибут `encrypt`: TPM шифрует область данных первого параметра ответа до расчёта rpHash. `sessionValue = sessionKey ‖ authValue` сущности, которую сессия авторизует (привязка игнорируется, Part 1, 19.1), для HMAC- и policy-сессий. XOR: `mask = KDFa(SHA-256, sessionValue, "XOR", nonceNewer, nonceOlder, 8·размер)`; CFB: `KDFa(SHA-256, sessionValue, "CFB", nonceNewer, nonceOlder, 256)`, первые 16 октетов — ключ AES, следующие 16 — IV. Для команды `nonceNewer` — `nonceCaller` сессии, `nonceOlder` — `nonceTPM` до команды; для ответа `nonceNewer` — новый `nonceTPM`, `nonceOlder` — `nonceCaller`. Отказы (с номером сессии): сессия с NULL `symmetric` и `decrypt`/`encrypt` — `TPM_RC_SYMMETRIC`; `decrypt` у команды без размерного первого параметра, `encrypt` у команды без размерного первого параметра ответа, второй `decrypt` или второй `encrypt` в команде — `TPM_RC_ATTRIBUTES`; парольная сессия с `decrypt`/`encrypt` — `TPM_RC_ATTRIBUTES`. `symmetric` сохраняется в контексте сессии (`ContextSave/Load`). Списки команд, к которым применимо `decrypt` (STIR_RANDOM, HASH, HASH_SEQUENCE_START, SEQUENCE_UPDATE, SEQUENCE_COMPLETE, EVENT_SEQUENCE_COMPLETE, PCR_EVENT, NV_DEFINE_SPACE, NV_WRITE, NV_EXTEND, HIERARCHY_CHANGE_AUTH, CREATE_PRIMARY, CREATE, LOAD, LOAD_EXTERNAL, SIGN, VERIFY_SIGNATURE, RSA_ENCRYPT, RSA_DECRYPT, ECDH_Z_GEN, HMAC, QUOTE, CERTIFY, GET_TIME, POLICY_PCR, POLICY_SECRET) и `encrypt` (GET_RANDOM, HASH, SEQUENCE_COMPLETE, UNSEAL, RSA_ENCRYPT, RSA_DECRYPT, ECDH_Z_GEN, HMAC, NV_READ, NV_READ_PUBLIC, READ_PUBLIC, CREATE, CREATE_PRIMARY, LOAD, LOAD_EXTERNAL, QUOTE, CERTIFY, GET_TIME, POLICY_GET_DIGEST, POLICY_SECRET) выведены из таблиц команд Part 3 (первый параметр — `TPM2B_*`); `TPM2_StartAuthSession` исключена. **Покрыто тестами:** `NV_Write` (decrypt, AES и XOR, сессия unbound и привязанная к owner) и `NV_Read` (encrypt, AES и XOR); остальные команды списков используют тот же общий код, отдельных тестов у них нет. **Не покрыто:** сессия, которая только шифрует и не авторизует handle (команда без авторизуемых handle, например `GetRandom`, и сессия сверх числа авторизуемых handle — `TPM_RC_AUTHSIZE`), salted-сессии (`tpmKey` не NULL), привязка (`bind`) к объекту, шифрование не первого параметра (Part 1 такого и не допускает), audit-сессии, шифрование параметров `Policy*` со вторым и далее параметрами не требуется.

**GetCapability.** `TPM_CAP_COMMANDS` — таблица из 60 команд (тест сверяет список с отдельно выписанным перечнем кодов, атрибутами `TPMA_CC` новых команд и `TPM_PT_TOTAL_COMMANDS`); `TPM_CAP_ALGS` — 13 алгоритмов (добавлен `TPM_ALG_XOR` `0x000A`, биты hash+symmetric).

Для первой авторизации HMAC команды охватывает прежние TPM nonce других сессий `decrypt` и `encrypt` в этом порядке, по одному на сессию. Если первая авторизация использует пароль, следующие HMAC используют обычный набор полей. HMAC ответа использует `rpHash`, новый `nonceTPM`, `nonceCaller` и атрибуты. [TPM Library v185 Part 1, §§16.6.3.4 и 16.6.5](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf#page=119), [ISSUE-585](../KNOWN_ISSUES.md#issue-585).

**Snapshot v3** (`snapshot.rs`, `state.rs`). Тип NV-индекса — биты 7:4 его атрибутов (отдельного тега нет: формат записи индекса не менялся). Добавлено одно поле: наибольшее значение NV-счётчика (`u64`, после списка NV-индексов, перед persistent-объектами; Part 3, 31.2 требует, чтобы счётчик не шёл назад). Версия поднята до **3**: snapshot v2 (срез C1) **отвергается** как `UnsupportedVersion(2)`, он не восстанавливается в пустой TPM. Отказ — выбор, не необходимость: v2 не содержала счётчиков, поэтому `counter_max` = 0 был бы точным; отказ выбран, чтобы не читать старый формат неявно. `restore` теперь проверяет каждый NV-индекс на согласованность с типом: нет reserved и неподдержанных атрибутов, тип из поддержанных, размер 8 (counter, bit field) или 32 (extend), есть бит чтения и бит записи, данные нулевые при `WRITTEN` CLEAR; записанный счётчик не больше сохранённого максимума. Нарушение — `StateError::BadField`, усечённая нагрузка — `BadLength`. Пустой TPM: payload 145 октетов, snapshot 193 октета.

Проверка связи RSA-ключа при декодировании `TPM2B_SENSITIVE` принимает публичный `exponent`, закодированный как `0` (значение по умолчанию) или `65537`. Обе кодировки сохраняют исходные public bytes и соответствующие Name и Qualified Name при восстановлении snapshot v3. Несовместимое значение даёт `TPM_RC_BINDING` при декодировании и `StateError::BadField` при `Tpm::restore`. [ISSUE-587](../KNOWN_ISSUES.md#issue-587).

**Исторический статус C3.** В исходном срезе оставалось ограничение `PolicySecret expiration = 0` (`TPM_RC_VALUE`, параметр 4). Правила таймаута (Part 3, 23.2.2, 23.2.4) и вход HMAC билета (23.2.5) в тексте есть, но значение `timeout`, `timeEpoch` и `resetCount` названы «implementation-specific», а отрицательный `expiration` (билет) осмыслен только вместе с `TPM2_PolicyTicket`, которой нет; нужны время старта сессии, `timeEpoch` и билеты разом. Не сверено, какое представление ждёт Windows (S7-30/S7-32). Запись — NOT VERIFIED, `policy.rs`.

**Исходные ограничения C3.** На момент завершения среза профиль поддерживал `PolicySecret` с нулевым `expiration`, шифрование параметров на авторизующей сессии и подпись нерестриктированными RSA/ECC-ключами. Потребность Windows в `PolicySecret` с таймаутом, `PolicyTicket`, `PolicySigned`, `PolicyNV`, `PolicyLocality`, `PolicyPassword`, `PolicyCpHash`, `PolicyAuthorize`, `SetPrimaryPolicy`, `ChangePPS/EPS`, `ObjectChangeAuth`, `CreateLoaded`, `ActivateCredential`/`MakeCredential`, подписи с тикетами для restricted-ключей, HMAC-подписи через `Sign`, `NV_Certify`, `NV_UndefineSpaceSpecial`, `NV_GlobalWriteLock`, PIN-индексах, `TPMA_NV_ORDERLY`, salted-сессиях, сессиях только для шифрования и аудите проверяется по трассе S7-32. [ISSUE-598](../KNOWN_ISSUES.md#issue-598).

**Зависимости среза C3.** Новых пакетов нет, `Cargo.toml` и `Cargo.lock` не менялись: AES-128-CFB (`aes`, `cfb-mode`) и KDFa/HMAC (`hmac`, `sha2`) подключены срезами A–C1; SHA-256 для `NV_Extend` — `sha2`.

**Тесты среза C3** (`src/tests_c3.rs` и unit-тесты `paramenc.rs`; `cargo test -p od-tpm --offline`): NV — счётчик (рост, запрет `Write`/`Extend`/`SetBits`, чтение, частичное чтение, Name следует `WRITTEN`), счётчик не идёт назад после удаления, повторного определения и `TPM2_Clear`, ошибки `Increment`/`Extend`/`SetBits` (handle, авторизация, роль, `WRITELOCKED`, параметры), HMAC-авторизованный `Increment`, `Extend` (векторы `hashlib`: `SHA-256(0^32 ‖ "abc")`, затем `‖ "def"`, затем пустой буфер; предельный буфер), `SetBits` (OR, 64 бита, `WRITTEN` без изменения битов), размеры и типы в `DefineSpace`, platform-счётчик переживает `Clear`; snapshot — round-trip всех типов и максимума, идентичность байтов, отказ при повреждении (тип, размер, reserved и неподдержанные атрибуты, данные без `WRITTEN`, счётчик выше максимума, нет максимума, версия 2, усечение, бит под digest); переполнение счётчика (`TPM_RC_NV_RANGE`) на восстановленном snapshot; `GetTime` (структура, подпись, внешняя проверка Python, обфускация внешних копий, RSA-ключ, все ошибки, HMAC-сессия); `signHandle` NULL у `GetTime`, `Quote`, `Certify` (структура, NULL-подпись, схемы, пароль, HMAC-сессия); шифрование — векторы XOR и AES-128-CFB (Python `hmac` + `openssl enc -aes-128-cfb`), decrypt `NV_Write` и encrypt `NV_Read` с клиентом из формул Part 1, привязанная сессия, cpHash по шифртексту, открытый текст с флагом `decrypt` расшифровывается в мусор, отказы по атрибутам, symmetric сессии в `ContextSave/Load`; `GetCapability` (60 команд, `TPMA_CC`, 13 алгоритмов); «обрезанные» команды не вызывают panic.

## Фаза B, срез 2а: RSA-3072, RSAPSS и OAEP с SHA-384/SHA-512 (S7-23)

- **Размеры ключа.** RSA-ключ — `keyBits` 2048 или 3072 (экспонента 65537); `LoadExternal` принимает модуль 2048 или 3072 бит (иначе `TPM_RC_KEY`). Самопроверка `self_test.rs` содержит фиксированный ключ RSA-3072.
- **Схемы подписи.** RSASSA и RSAPSS с SHA-256, SHA-384 и SHA-512 (MGF1 того же хеша). Подпись RSAPSS: соль — длина дайджеста (Part 1, Annex B.7), случайные байты из DRBG. **Отклонение (выбор проекта):** проверка принимает любую допустимую длину соли, как эталонный TPM (`PssDecode` в `CryptRsa.c`: разделитель `0x01` после нулевого заполнения, остаток блока — соль), а не только соль длиной в дайджест; подписи `openssl` с солью 0, 20 и максимальной принимаются, испорченная подпись и неверный дайджест отвергаются (`TPM_RC_SIGNATURE`).
- **OAEP.** Хеш OAEP (метка и MGF1 — один и тот же хеш) — SHA-256, SHA-384 или SHA-512. У ключа со схемой OAEP хеш ключа и `inScheme` совпадают, иначе `TPM_RC_SCHEME` (параметр 2); другой хеш — `TPM_RC_HASH`. Seed credential и дубликата защищается OAEP с хешем `nameAlg` Storage key.
- **`TPM2_VerifySignature`** сверяет с фиксированной схемой ключа алгоритм схемы, не хеш (прежнее поведение, не менялось).
- **`MAX_PRIVATE` = 768** (было 512). Размер контейнера `TPM2B_PRIVATE` (integrity, IV и зашифрованный `TPM2B_SENSITIVE`) для RSA-3072 с SHA-512 равен 606 октетам (`sizeof(_PRIVATE)` эталона больше): 768 — наш нижний предел разбора. Дубликат RSA-3072 с SHA-512 занимает около 470 октетов.
- **Не сверено.** `TPM2_RSA_Encrypt` с сообщением длиннее модуля: `TPM_RC_SIZE`, у эталона `TPM_RC_VALUE` (NOT VERIFIED, пункт 61 списка выше).
- Тесты: `crates/od-tpm/src/tests_rsa3072.rs`; внешние эталоны (`openssl`) отмечены в заголовке файла.

## Фаза B, срез 3: ORDERLY-счётчики, PIN_FAIL/PIN_PASS и свойства TPM_PT таблицы 2 (S7-23)

- **ORDERLY.** `TPMA_NV_ORDERLY` допустим только у `TPM_NT_COUNTER`; у индекса другого типа `DefineSpace` отвечает `TPM_RC_ATTRIBUTES`. Текущее значение живёт в данных индекса (RAM), в NV (`NvIndex::saved`) оно попадает при первом приращении (переход в `WRITTEN`), при каждом 255-м приращении (`MAX_ORDERLY_COUNT`), при `Shutdown(CLEAR)`/`Shutdown(STATE)` и при каждом приращении после `Shutdown` до следующего `Startup` (сквозная запись, аналог `g_clearOrderly` эталона: такой снимок `Startup` читает как упорядоченный и 255 не прибавляет, поэтому значение только в RAM откатило бы счётчик к значению `Shutdown`). Snapshot хранит значение NV. Снимок без `Shutdown` (путь без `Shutdown`) откатывает счётчик к значению NV, а `Startup` после такого неупорядоченного завершения прибавляет к восстановленному значению 255 и поднимает наибольшее значение счётчиков (`counter_max`), так что счётчик не повторяет сообщённое значение. После `Shutdown` восстановленное значение не меньше последнего сообщённого. `Startup(CLEAR)` ORDERLY-счётчик не сбрасывает; упорядоченное `Shutdown` и `Startup` значение сохраняют. Версия snapshot не меняется (v8): ORDERLY и PIN — биты уже хранимых атрибутов, данные ORDERLY-счётчика — значение NV; снимок v8 прежних сборок читается как раньше (ни ORDERLY, ни PIN нет), снимок с ORDERLY или PIN прежние сборки отклоняют (`BadField`).
- **PIN.** `TPM_NT_PIN_FAIL` (0x8) и `TPM_NT_PIN_PASS` (0x9): 8 октетов, `pinCount` (PIN_FAIL) или `passCount` (PIN_PASS) и `pinLimit`, оба u32 big-endian. `TPM2_NV_Write` пишет все 8 октетов целиком (частичная запись — `TPM_RC_NV_RANGE`). PIN_FAIL требует `TPMA_NV_NO_DA` (иначе `TPM_RC_ATTRIBUTES`), чтобы неверный PIN не считался ещё и в блокировке DA. Пока индекс записан (`WRITTEN`), авторизация, доказывающая `authValue` индекса (пароль, HMAC или политика с `PolicyAuthValue`/`PolicyPassword`: `NV_Read`, `NV_Write`, `PolicyNV` и др.), при счётчике, достигшем лимита, отклоняется `TPM_RC_LOCKOUT` (до проверки значения); неверное доказательство прибавляет 1 к `pinCount`, верное обнуляет его; верное доказательство прибавляет 1 к `passCount`. У PIN-индекса нет `TPMA_NV_AUTHWRITE` и `TPMA_NV_WRITEDEFINE`: `DefineSpace` (и загрузка snapshot) отклоняет их (`TPM_RC_ATTRIBUTES`), иначе тот, кто доказал PIN, переписал бы `passCount`/`pinCount` и лимит через `NV_Write`. Владелец (OWNER, PLATFORM или политика) может записать индекс заново и снять блокировку.
- **Свойства Table 2.** Реальные значения: `NV_COUNTERS_MAX` = 128 (любой индекс может быть счётчиком, лимит — число индексов), `NV_COUNTERS` (число счётчиков), `NV_COUNTERS_AVAIL` (сколько счётчиков ещё можно определить: остаток слотов индексов и пула данных, уменьшается при `DefineSpace` счётчика), `ORDERLY_COUNT` = 255, `CONTEXT_HASH` = SHA-256, `CONTEXT_SYM` = AES, `CONTEXT_SYM_SIZE` = 128, `MAX_OBJECT_CONTEXT` = `MAX_SESSION_CONTEXT` = 2066 (наибольший `TPMS_CONTEXT`, который принимает `ContextLoad`: 8 + 4 + 4 + 2 + 2048; с среза 7 — 4114: 8 + 4 + 4 + 2 + 4096), `LOADED_CURVES` = 1 (P-256, как в `TPM_CAP_ECC_CURVES`). `CONTEXT_GAP_MAX` = 0xFFFF (срез 8, `context.rs`): окно `contextID` контекстов сессий; `TPM_RC_CONTEXT_GAP` возвращается при `ContextSave` сессии, чей `contextID` оказался бы дальше окна от самого старого сохранённого контекста (сессия остаётся загруженной); при `ContextLoad` устаревший (не числящийся сохранённым) контекст сессии — `TPM_RC_HANDLE` (параметр 1), а не `TPM_RC_CONTEXT_GAP` (NOT VERIFIED: Part 4 недоступна, где именно возвращается `TPM_RC_CONTEXT_GAP`). Нулевые значения (отклонения, записаны): `CLOCK_UPDATE` — `Clock` попадает в NV только со snapshot, который пишет host, интервала на стороне TPM нет (сверка интервала — открыта, ISSUE-599); `SPLIT_MAX` — нет `TPM2_Commit`; `MODES` — нет режима FIPS; `NV_WRITE_RECOVERY` — износ NV не моделируется, восстановления записи нет; `AUDIT_COUNTER_0`/`AUDIT_COUNTER_1` — нет `TPM2_SetCommandCodeAuditStatus`, команды не аудируются. `TPM_PT_MEMORY` и `TPM_PT_ALGORITHM_SET` не добавлены (не входили в срез).
- Тесты: `crates/od-tpm/src/tests_nv_props.rs` (включая `sha256_golden_unchanged`: хеш ответов и двух snapshot фиксированного сценария без новых возможностей снят на коммите fbb4f38 до правок). Изменены ожидания трёх прежних тестов: PIN_PASS и ORDERLY у счётчика больше не отклоняются (`tests_b`, `tests_c3`), число переменных свойств после `LOCKOUT_COUNTER` выросло (`tests_c1`).

## Фаза B, срез 6: ECC P-384 (S7-23)

Кривая NIST P-384 (`TPM_ECC_NIST_P384`, `0x0004`) добавлена к P-256 для ECDSA (дайджест SHA-256/384/512), `TPM2_ECDH_ZGen`, `TPM2_ECDH_KeyGen`, Storage-родителей (KDFe) и `TPM_CAP_ECC_CURVES` (P-256 и P-384 по возрастанию; `TPM_PT_LOADED_CURVES` = 2). Крейт `p384 =0.14.0` (ADR-0009, решение 2). Отклонения от эталона и асимметрии (записаны, не скрыты; тесты: `crates/od-tpm/src/tests_p384.rs`):

- **Пределы размеров по кривой (строже эталона).** Координаты `unique` открытой точки и `inPoint` в `TPM2_ECDH_ZGen` проверяются по размеру кривой ключа (32 октета у P-256, 48 у P-384): значение длиннее — `TPM_RC_SIZE` (строже эталона, сверка с эталоном не выполнялась). Простые числа `TPMS_ALGORITHM_DETAIL_ECC` (`p`, `n`, `a`, `b`, `Gx`, `Gy`) имеют размер кривой (32 или 48 октетов).
- **Хеш схемы ECDH.** У ключа P-384 схема ECDH принимает любой из SHA-256, SHA-384, SHA-512; у ключа P-256 — только SHA-256 (`TPM_RC_HASH` для остальных, как до среза 6). Асимметрия спецификацией не требуется; записана как отклонение, чтобы не менять поведение P-256.
- **Пределы значений подписи.** Предел `r` и `s` в `TPMS_SIGNATURE_ECDSA` общий для всех кривых: 48 октетов (размер P-384). Для P-256 значение длиной 33–48 октетов разбирается и не проходит проверку (`TPM_RC_SIGNATURE`), длиной больше 48 — `TPM_RC_SIZE`. Предел по кривой строже; текущий общий предел не требуется спецификацией. Фиксируется тестом `p256_signature_value_limits_are_signature_below_49_octets_and_size_above`.
- **Nonce ECDSA.** `k` детерминирован (HMAC_DRBG по RFC 6979) и привязан к хешу кривой (SHA-384 у P-384, SHA-256 у P-256), а не к хешу сообщения (`sign_prehash` крейта `ecdsa`). Подписи RFC 6979 A.2.6 для SHA-256 и SHA-512 побайтно не воспроизводятся (SHA-384 — воспроизводится), но проходят проверку; обе проверяются в самопроверке (`ecc384_known_answers`), SHA-512 дайджест (64 октета) усекается до левых 48 октетов (FIPS 186-4, 6.4).
- Описание «`LOADED_CURVES` = 1» в срезе 3 выше относится к состоянию до среза 6.

## Фаза B, срез 7: ML-DSA-65 (S7-23)

Тип `TPM_ALG_MLDSA` (`0x00A1`) с набором параметров ML-DSA-65 (`TPM_MLDSA_65` = `0x0002`, Part 2 v185, Table 208). Крейт `ml-dsa =0.1.2` (ADR-0009, решение 2). Тесты: `crates/od-tpm/src/tests_mldsa.rs`; значения вне реализации получены OpenSSL 4.1 (`genpkey`, `pkeyutl -sign/-verify` с `deterministic:1`, `context-string`, `mu:1`) и Python (`hashlib`: SHA-256, SHAKE256); самопроверка запускает векторы NIST ACVP (ревизия `975de31e`).

- **Объект.** `TPMS_MLDSA_PARMS` — `parameterSet` (UINT16) и `allowExternalMu` (`TPMI_YES_NO`), `unique` — `TPM2B_PUBLIC_KEY_MLDSA` из 1952 октетов, Name — `nameAlg || H(TPMT_PUBLIC)`. Закрытое значение — 32-октетный сид ξ (Table 211): он же лежит в `outPrivate`, в контексте и в snapshot (формат snapshot не менялся). Ключ ML-DSA только подписывает: `sign` SET, `decrypt` CLEAR; `x509sign` и `allowExternalMu` YES вместе с `restricted` — `TPM_RC_ATTRIBUTES`. Наборы 44 и 87 и любое другое значение — `TPM_RC_PARMS` (в `TestParms` тоже), байт `TPMI_YES_NO` вне 0 и 1 — `TPM_RC_VALUE`, данные ключа от вызывающего — `TPM_RC_VALUE` (параметр 1). Открытый ключ `LoadExternal` не из 1952 октетов — `TPM_RC_KEY`.
- **Подпись.** Детерминированный вариант FIPS 204 (`rnd` из нулей), как RFC 6979 у ECDSA: подпись ключа побайтно совпадает с `openssl pkeyutl -sign -pkeyopt deterministic:1`. `TPMT_SIGNATURE` — `TPM_ALG_MLDSA` и `TPM2B_SIGNATURE_MLDSA` (3309 октетов, без хеша). Подпись другой длины: до 3309 октетов — `TPM_RC_SIGNATURE` (как RSA), больше — `TPM_RC_SIZE`; подпись с другой меткой (`ECDSA`, `RSASSA`, `HASH_MLDSA`) — `TPM_RC_SCHEME`.
- **Последовательности.** `SignSequenceStart` и `VerifySequenceStart` ключа ML-DSA принимают контекст до 255 октетов (у ключей других типов непустой контекст — `TPM_RC_SIZE`, как раньше); сообщение копится в буфере (предел реализации — 8192 октета, больше — `TPM_RC_SIZE`) и подписывается целиком в `SignSequenceComplete`. Ключ `restricted` не подписывает сообщение с префиксом `TPM_GENERATED_VALUE` (`TPM_RC_VALUE`).
- **`SignDigest` и `VerifyDigestSignature`.** Дайджест — внешний mu из 64 октетов (Part 2, Table 230; FIPS 204, Algorithm 7, строка 6), только при `allowExternalMu` YES у ключа без `restricted`: иначе `TPM_RC_SCHEME` (handle 1); mu другой длины — `TPM_RC_SIZE` (параметр 2); непустой контекст — `TPM_RC_SIZE` (mu его уже включает). Подпись mu совпадает с подписью сообщения, из которого mu получен. Билет проверки несёт `TPM_ST_DIGEST_VERIFIED` и хеш `TPM_ALG_NULL`. Устаревшие `TPM2_Sign` и `TPM2_VerifySignature` ключ ML-DSA не принимают (`TPM_RC_SCHEME`, handle 1 и параметр 2; Part 3 v185, Table 115).
- **Аттестация.** `Certify`, `CertifyCreation`, `GetTime`, `NV_Certify` и аудит подписывают сам `TPMS_ATTEST` (без дайджеста, пустой контекст). `inScheme` — только `TPM_ALG_NULL` (в `TPMU_SIG_SCHEME` нет члена ML-DSA), иначе `TPM_RC_SCHEME`. `Quote` ключом ML-DSA — `TPM_RC_SCHEME` (параметр 2): хеш `pcrDigest` берётся из схемы подписи (Part 3, 18.4.1), а у ML-DSA схемы и хеша нет. `NV_Certify` всего индекса (`nvDigest`) по той же причине — `TPM_RC_HASH`.
- **`PolicySigned`.** Подпись — по `toBeSigned = nonceTPM || expiration || cpHashA || policyRef` целиком (Part 3 v185, Equation 3), с пустым контекстом, без хеша; неверная подпись и подпись другого типа — `TPM_RC_POLICY_FAIL`.
- **Загруженные объекты.** У ML-DSA нет собственного лимита: объекты ML-DSA занимают общие слоты `MAX_OBJECTS` (8), как все остальные типы. Спецификация требует «как минимум два» (PTP, Table 2), и восемь слотов это требование покрывают. Persistent-объекты transient-слот не занимают. `TPM_PT_HR_TRANSIENT_AVAIL` — меньшее из чисел свободных слотов объектов и sequence, поэтому значение не меньше 1 гарантирует загрузку объекта любого типа (ADR-0009, решение 7, п. 5).
- **Контекст.** Предел `contextBlob` `ContextLoad` поднят с 2048 до 4096 октетов (контекст объекта ML-DSA-65 около 2,1 КиБ): `TPM_PT_MAX_OBJECT_CONTEXT` и `TPM_PT_MAX_SESSION_CONTEXT` — 4114.
- **Capabilities.** `TPM_CAP_ALGS` перечисляет `TPM_ALG_MLDSA` (атрибуты — наше чтение таблицы 11); `TPM_PT_ML_PARAMETER_SETS` = `0x52` (`mlKem_768`, `mlDsa_65`, `extMu`).
- **Самопроверка.** `mldsa_known_answers`: ACVP keyGen (сид в открытый ключ) и sigGen (внешний интерфейс с контекстом; внутренний с внешним mu) для ML-DSA-65; ключи ACVP читает `ExpandedSigningKey::from_expanded` (помечен в крейте устаревшим, TPM хранит сиды).
- **CRB.** `NV_Certify` на 512 октетов с ключом ML-DSA-65 даёт ответ больше окна 3968 байт и меньше 8192; `VerifySequenceComplete` с подписью в 3313 октетов — команду того же порядка (`crb_frame_carries_mldsa_signature_of_3309_octets`). Проход таких кадров через устройство CRB в `od-machine` и гостя остаётся частью приёмки.

## Endorsement Key (S7-23)

`od_tpm::ek::LowRangeEk` задаёт стандартные legacy-шаблоны L-1 (RSA-2048) и L-2 (ECC NIST P-256). Клиент передаёт полный `TPMT_PUBLIC` в `TPM2_CreatePrimary` для `TPM_RH_ENDORSEMENT` с пустым `inSensitive.data`. Оба EK — restricted decrypt, SHA-256 и AES-128-CFB. Поле `unique` во входном шаблоне заполнено нулями по таблицам L-1/L-2. Для использования созданного ключа как storage parent авторизующая сессия выполняет `PolicySecret(TPM_RH_ENDORSEMENT)` с пустым `policyRef` и `expiration = 0`, получая PolicyA. `TPM2_Clear` и смена авторизации Endorsement сохраняют EPS, поэтому тот же входной шаблон даёт тот же ключ, в том числе после восстановления снимка. [TCG EK Credential Profile 2.7 от 2026-03-16, §§2.2.2.4 и 5.3, таблицы 4 и 5](https://medias.cdn.trustedcomputinggroup.org/production/TCG_EK_Credential_Profile_for_TPM_Family_2_0_Level_0_Version_2_7_Pub_cafa3d55b0.pdf).

Сертификаты размещаются в `0x01C00002` (L-1) и `0x01C0000A` (L-2) после выпуска для конкретного EK. У нового vTPM эти индексы отсутствуют. При стандартных шаблонах индексы nonce и template также оставляют неопределёнными. Для подготовки сертификата host получает открытый ключ через `CreatePrimary`/`ReadPublic`, передаёт издателю открытые данные, проверяет доверие к издателю и совпадение `SubjectPublicKeyInfo` сертификата с открытым ключом EK. Затем host может записать DER как обычные данные NV через Platform с `PLATFORMCREATE | PPWRITE | OWNERREAD | AUTHREAD | NO_DA | WRITEDEFINE`, пустыми auth и policy, порциями до 512 байт, и выполнить `NV_WriteLock`. Такой индекс читается через Owner или авторизацию самого индекса и переживает `Clear` и восстановление снимка. Движок TPM хранит байты DER, а проверку X.509 выполняет вызывающая сторона. [TCG EK Credential Profile 2.7, §2.2.2.2](https://medias.cdn.trustedcomputinggroup.org/production/TCG_EK_Credential_Profile_for_TPM_Family_2_0_Level_0_Version_2_7_Pub_cafa3d55b0.pdf).

Локальная проверка использовала временный тестовый CA. Выпуск доверенных Windows сертификатов, выбор профиля для эксплуатации и проверка Windows TBS/provisioning остаются в [ISSUE-598](../KNOWN_ISSUES.md#issue-598).

### High Range (S7-23)

`od_tpm::ek::HighRangeEk` задаёт три шаблона High Range: H-6 (RSA-3072), H-3 (ECC NIST P-384) и H-27 (ML-KEM-768). Все три — restricted decrypt с `nameAlg = SHA-384`, атрибутами `0x000300F2` (`fixedTPM`, `fixedParent`, `sensitiveDataOrigin`, `userWithAuth`, `adminWithPolicy`, `restricted`, `decrypt`), симметрикой AES-256-CFB для дочерних ключей и `authPolicy = PolicyB` (SHA-384, `POLICY_B_SHA384`). Схема RSA и ECC — NULL, KDF у P-384 — NULL, поле `unique` во входном шаблоне пустое (пустой буфер или пустая точка, в отличие от Low Range). PolicyB — `PolicyOR(PolicyA, PolicyC)`, где PolicyC — `PolicyAuthorizeNV` на зарезервированный индекс `0x01C07F02` (I-2); движок хранит только дайджест. Из-за `userWithAuth` EK с пустым authValue авторизуется паролем, а по политике — `PolicySecret(TPM_RH_ENDORSEMENT)` и `PolicyOR`. Ключ создаётся тем же `TPM2_CreatePrimary` под Endorsement из EPS, поэтому детерминирован так же, как L-1/L-2; поведение L-1/L-2 не менялось (golden-дайджест снят на 7a2cb9b). Индексы DER-сертификатов: `0x01C0001C` (H-6), `0x01C00016` (H-3), `0x01C00062` (H-27); запись идёт по тем же правилам, что у L-1/L-2 (Platform, `PLATFORMCREATE | PPWRITE | OWNERREAD | AUTHREAD | NO_DA | WRITEDEFINE`, порции до 512 байт, `NV_WriteLock`); индекс EK Nonce в High Range не используется. [TCG EK Credential Profile 2.7, §§2.2.2.5, 5.4, таблицы 7–9, 11, 13, A.2](https://medias.cdn.trustedcomputinggroup.org/production/TCG_EK_Credential_Profile_for_TPM_Family_2_0_Level_0_Version_2_7_Pub_cafa3d55b0.pdf).

Таблицы 7, 8, 9, 11 и 13 и индексы сверены с текстом PDF профиля 2.7 (`pdftotext`, 2026-11-20); PolicyA, PolicyC и PolicyB для SHA-384 пересчитаны отдельно (Python hashlib) по A.2.2–A.2.5 и совпали с таблицами 19, 21 и 8. Не реализованы остальные шаблоны H-x (RSA-2048 H-1, P-256 H-2, P-521, SM2, RSA-4096, ML-KEM-512/1024, подписывающие и firmware-limited), потому что срез ограничен тремя профилями. Резерв индексов I-1…I-4 (`0x01C07F01`–`0x01C07F04`) и запись политики в них движок не предустанавливает.

**Не сделано: решение владельца / [ISSUE-598](../KNOWN_ISSUES.md#issue-598).** Выдача и предустановка EK-сертификатов издателем (ни для L-1/L-2, ни для High Range), выбор профиля для эксплуатации и цепочка доверия Windows (T-04). У нового vTPM индексы сертификатов остаются неопределёнными; DER записывает вызывающая сторона.

## CRB

Плата с `FirmwareBoardConfig::tpm` требует ACPI и handoff v1.13. Она публикует устройство 6 и одно принадлежащее ему окно MMIO `[0xFED4_0000, 0xFED4_5000)`. В DSDT устройство `\_SB.TPM0` имеет `_HID = MSFT0101` и `_CRS` на всё окно. В XSDT появляется TPM2 ревизии 4, 52 байта, класс PC Client 0, `Control Area = 0xFED4_0040`, `StartMethod = 7`. Параметры StartMethod и поля ACPI LAML/LASA не нужны этому профилю. Журнал предоставляется через EFI. Ревизия 4 — по TCG ACPI Specification Version 1.3 Revision 8 (5.08.2021), на которую ссылаются требования совместимости Windows 11: «Windows Hardware Compatibility Specifications for Windows 11 25H2/26H1 – Systems» (© 2025; архив «WHCP_Documents_Windows 11, version 25H2.zip» по ссылке <https://go.microsoft.com/fwlink/?linkid=2335853> со страницы <https://learn.microsoft.com/en-us/windows-hardware/design/compatibility/whcp-specifications-policies>), требование System.Fundamentals.TPM20.PlatformSpecifications, п. 3, с. 205: «TCG ACPI Specification», «Version 1.3 Revision 8» dated August 5, 2021 (обращение 2026-11-28). TCG ACPI 1.5 (12.12.2025, <https://trustedcomputinggroup.org/wp-content/uploads/TCG-ACPI-General-Specification_v1.50_pub.pdf>, Table 7) требует «Value MUST be 6» при той же раскладке 52 байт, но драйвер TPM выбранного образа Windows 11 с ревизией 6 к устройству не обращается: до S7-32, срез W, таблица была ревизии 6 и ОС не трогала CRB; с ревизией 4 драйвер работает ([ISSUE-738](../KNOWN_ISSUES.md#issue-738), [ADR-0009, дополнение](../decisions/ADR-0009-vtpm-placement-and-crypto.md#дополнение-s7-32-срез-w-2026-11-29-ревизия-tpm2-и-locality-при-передаче-ос)).

Регистр `INTF_ID = 0x0002_4C31` объявляет MMIO CRB revision 3 с `CapCRBChunk=1`, 32- и 64-битный обмен и software locality 0. Для chunking применяется значение версии из PTP 1.07 Table 24. Текст §6.4.2.2 по-прежнему указывает 2 для MMIO CRB. RID/DID/VID нулевые. Селектор CRB фиксирован, `IntfSelLock` остаётся сброшенным при одном интерфейсе. В `0x1C` и `0x38..0x3F` чтение возвращает 0, запись игнорируется. При отключённой контрольной сумме `0x10` и `0x14` возвращают FF в доступных байтах. Регистры прерываний возвращают 0, запись игнорируется. [PTP 1.07, §§6.4.2.2, 6.5.3, 6.8](https://trustedcomputinggroup.org/wp-content/uploads/PC-Client-Specific-Platform-TPM-Profile-for-TPM-2p0-v1p07_Pub.pdf), [Errata 1.1, §2.5](https://medias.cdn.trustedcomputinggroup.org/production/TCG_Errata_v1_1_for_PTP_1_07_pub_f1aca71996.pdf).

| Область | Поведение |
|---|---|
| `LOC_STATE` | На каждой странице 0x81 без назначения, 0x83 при назначенной locality 0. |
| `LOC_CTRL`, `LOC_STS` | `requestAccess` назначает locality 0, `relinquish` освобождает её и очищает CRB. `LOC_STS.Granted` виден только на странице 0. Запросы, seize и управление D-RTM на страницах 1–4 игнорируются. |
| CTRL, адреса/размеры, данные | Без назначенной locality и на неактивных страницах возвращают 0 и игнорируют запись. На странице 0 адрес и ёмкость команды и ответа неизменяемы: `0xFED4_0080` и 3968 байт. Буфер принадлежит устройству, окна DMA и указателей гостевой RAM нет. |
| Переходы | Idle → cmdReady → Ready → запись данных → START → Completion → goIdle → Idle. Промежуточные чанки принимает `nextChunk`. Повторный cmdReady при приёме очищает незавершённую команду. START завершается синхронно после помещения первого чанка ответа. `STS.idle` устанавливается при goIdle. |
| Целостность доступа | Регистры MMIO little-endian, кадры TPM big-endian. Принимаются выровненные обращения в пределах регистра и байты/слова/двойные слова/четверные слова внутри буфера. Пересечение регистра и неверное выравнивание дают ошибку до эффекта. Некорректная команда получает TPM_RC. |

Физическое окно в 3968 байт заканчивается вместе со страницей
locality 0. Размер целого кадра указан в его первом заголовке.
Клиент передаёт полные промежуточные чанки через `CTRL_START.nextChunk`
и завершает последний чанк через `START`, включая последний чанк
полного размера. В Completion `nextChunk` выдаёт следующую часть
ответа, а `crbRspRetry` выдаёт первую часть заново. Повтор ответа
использует сохранённые байты. Хвост последней страницы заполнен нулями.
Передача допускает до 8192 байт и принимает непрерывные записи в окне.
Сообщение с пропуском чанка или превышением предела получает
`TPM_RC_COMMAND_SIZE` при START. `goIdle` и освобождение locality
очищают состояние передачи.

EFI TCG2 определяет поддержку по `CapCRBChunk` и объявляет 8192 байт
для команды и ответа. При прежнем CRB без флага предел равен 3968.
[PC Client PTP 1.07 §§6.4.2.2, 6.5.3.9–6.5.3.11](https://medias.cdn.trustedcomputinggroup.org/production/PC_Client_Specific_Platform_TPM_Profile_for_TPM_2p0_v1p07_Pub_5643562943.pdf).

Внутри firmware-кванта время берётся на START по позиции инструкции. Обычная шина использует текущее время платы. Часы TPM получают миллисекунды от включения.

**Locality при передаче ОС (S7-32, срез W).** В успешном `ExitBootServices` прошивка оставляет locality 0 назначенной ([UEFI_PROFILE.md, Trusted Computing](UEFI_PROFILE.md#trusted-computing)); модель CRB при этом штатная: с назначенной locality 0 адреса и размеры буферов и область управления отвечают по Table 51 PTP 1.07. Драйвер Windows (Start Method 7) работает по области управления — `cmdReady`, команда, `Start`, опрос `Start`, ответ, затем запись в `CTRL_CANCEL` — и `TPM_LOC_CTRL`/`TPM_LOC_STATE` не трогает. В прогоне до экрана Setup ОС послала 30 команд (`GetCapability`, `PCR_Read`, `ReadClock`, `GetRandom`, `ReadPublic`, `CreatePrimary`, `EvictControl`, `FlushContext`, `NV_ReadPublic`).

**Диагностический журнал команд (S7-32, срез W).** CRB считает каждую команду, которую гость запустил записью `START` (в том числе отвергнутую с `TPM_RC_COMMAND_SIZE`), и хранит первые 256 записей: время платы в момент `START` (нс; те же часы, что `virtual_ns` прогона), `TPM_CC` из заголовка команды и `TPM_RC` из заголовка ответа (оба — big-endian со смещения 6, TPM 2.0 Library Part 1, раздел 18.2). Если CRB получил меньше 10 октетов или отбросил цепочку чанков, кода команды нет. Кроме команд, журнал считает каждое принятое обращение гостя к регистрам CRB по странице locality, регистру (начало регистра; все байты буфера — как `0x80`) и направлению, с временем платы первого и последнего обращения (для ISSUE-738: видно, трогает ли ОС устройство без `START`); отвергнутые обращения (ошибка шины до эффекта) не считаются, проигнорированные записи (чужая locality, нет назначенной locality) — считаются. Время обращения — часы платы с точностью до кванта. Параметры, значения регистров, данные ответа и авторизации в журнал не попадают. Журнал принадлежит плате, а не TPM: сброс платформы (`_TPM_Init`) его не очищает, в снимок `tpm_state_snapshot()` и в состояние TPM он не входит. Гостю он не виден. Время — часы платы, а не номер исполненной инструкции: устройство на шине видит только часы (`VirtualClockHandle`), счётчик инструкций единого цикла до него не доходит; решение координатора среза W от 2026-11-28. Доступ — `LoadedFirmwareBoard::tpm_command_log()`; runner выводит его в поле отчёта `tpm_log` по флагу `--tpm-log` (только вместе с `--tpm`, [WINDOWS.md, раздел 17](../testing/WINDOWS.md#17-журнал-команд-tpm-и-трасса-вызовов-прошивки-s7-32-срез-w)); без флага отчёт прежний. Тесты — `tpm_crb::tests::s7_32_w_*`, `firmware_board::tests::s7_32_w_only_a_board_with_a_tpm_has_a_command_log`, в runner — `tpm_log_needs_tpm_and_is_off_by_default`, `a_tpm_log_run_reports_the_crb_commands_and_a_run_without_it_does_not`.

Снимок `tpm_state_snapshot()` обновляет clock до текущего времени платы и возвращает постоянное состояние ODTPMSTA v8, включая establishment и секреты. Чтения данных из ROM внутри одной страницы разрешены firmware-профилю с TPM после обычной трансляции; ROM остаётся NX и read-only. Восстановление при создании платы использует `TpmConfig::snapshot` и свежий host entropy (не менее 48 байт), проверяет весь снимок до запуска гостя и сбрасывает транспорт и volatile state. Состояние PCR, сессии и локальность в снимок не входят. Сохранение защищённой копии на диск относится к S9-27.

## Measured boot

`Startup(CLEAR)`, `SelfTest` и `GetCapability` проходят через гостевой MMIO, прежде чем публикуется `EFI_TCG2_PROTOCOL`. Прошивка принимает полное выделение PCR 0–23 в одном или обоих банках SHA-256 и SHA-384. Она определяет поддерживаемые банки через `TPM_CAP_ALGS`, а активные через `TPM_CAP_PCRS`. Новый TPM запускает оба банка. После `PCR_Allocate` применяется выделение, сохранённое в снимке или в том же экземпляре TPM. `TPM_CAP_PCR_PROPERTIES` выдаёт свойства SAVE, RESET_L0, NO_INCREMENT и нулевую карту DRTM_RESET с пагинацией. Теги отсутствующих локальностей и неподдержанных PCR policy/auth отсутствуют. [TPM Library Part 2 v185, §6.14, Table 29](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-2-Structures_Version-185_pub.pdf).

| PCR | События |
|---|---|
| 0 | `EV_S_CRTM_VERSION` со строкой версии, `EV_EFI_PLATFORM_FIRMWARE_BLOB2` с хешами неизменяемого ROM и описанием физического диапазона. |
| 1 | `EV_EFI_HANDOFF_TABLES2` с дайджестом ODHANDOF и записью указателя с GUID Open Desktop, `EV_EFI_VARIABLE_BOOT2` с хешем полного `UEFI_VARIABLE_DATA` для BootOrder и Boot####. |
| 4 | События попытки загрузки и `EV_EFI_BOOT_SERVICES_APPLICATION` с Authenticode-хешами исходного PE и параметрами загрузки, включая полный путь, когда он известен. |
| 5 | `EV_EFI_GPT_EVENT2` выбранной проверенной копии GPT, с нулевыми DiskGUID и UniquePartitionGUID, и события вызова и результата ExitBootServices. |

Перед первым ReadyToBoot прошивка записывает separator в PCR0–7. Для locality 0 этот профиль не публикует StartupLocality. Встроенные до загрузки драйверы покрывает измерение ROM в PCR0. Внешние pre-boot драйверы измеряются в PCR2. Образы, загруженные через LoadImage в рамках попытки загрузки после первого separator, измеряются в PCR4. Изменения BootOrder после начала попыток остаются для измерения на следующем запуске. События политики Secure Boot для PCR7 добавит S7-24. [PC Client PFP 1.06 r52, §§3.3.4, 8.2.4, 10.2, 10.4](https://medias.cdn.trustedcomputinggroup.org/production/TCG_PC_Client_Platform_Firmware_Profile_Version_1_06_Revision_52_pub_3_1184065dfc.pdf).

## Event log

Журнал TCG_2 начинается с legacy `TCG_PCR_EVENT` Spec ID Event03, где перечислены активные алгоритмы и длины их дайджестов. Последующие записи `TCG_PCR_EVENT2` и команда `PCR_Extend` получают по одному дайджесту из каждого активного банка. Буфер 32 KiB имеет тип BootServicesData. После первого успешного GetEventLog все последующие события также попадают в отдельный `EFI_TCG2_FINAL_EVENTS_TABLE` версии 1, выделенный в RuntimeServicesData. Повторный вызов сохраняет уже записанный хвост. EV_NO_ACTION имеет нулевой дайджест для каждого активного банка и не меняет PCR. При исчерпании журнала расширение продолжается, незавершённая запись не публикуется, а HashLogExtendEvent сохраняет статус EFI_VOLUME_FULL. Флаг ExtendOnly по-прежнему исключает запись. SubmitCommand сообщает статус транспорта EFI отдельно от TPM_RC в ответе. SetActivePcrBanks возвращает EFI_UNSUPPORTED. GetResultOfSetActivePcrBanks сообщает успешное чтение с признаком отсутствия запрошенной операции. [TCG EFI Protocol r13, §§6.4–7](https://medias.cdn.trustedcomputinggroup.org/production/EFI_Protocol_Specification_rev13_160330final_791550543b.pdf).

## Состояние

Фаза A держала каркас persistent state. Срез C1 ввёл snapshot v2, C3 добавил v3 с NV-счётчиками, v4 хранит политики постоянных иерархий, v5 добавил `totalResetCount`, v6 — выделение банков PCR, v7 — флаг establishment, v8 — продолжения seed'ов (см. разделы форматов ниже). Действует разделение persistent и volatile state из ADR-0009, решение 5.

- **Persistent (в snapshot v8):** три seed'а иерархий (platform, owner/storage, endorsement; по 32 октета в v3–v7 и по 64 октета в v8 за счёт продолжения, генерируются DRBG от энтропии владельца), база `Clock` (мс), `resetCount`, `totalResetCount` (v5), выделение банков PCR (маска в один байт, v6), флаг establishment D-RTM (v7), `restartCount`, флаг «последнее завершение работы упорядоченное», `ownerAuth`, `endorsementAuth`, `lockoutAuth`, политики Owner, Endorsement и Lockout, флаги `AuthSet` и `disableClear`, состояние DA, NV-индексы (ordinary, counter, bit field, extend, PIN_FAIL, PIN_PASS; у ORDERLY-счётчика — значение NV, срез 3) и наибольшее значение NV-счётчика (срез C3), persistent-объекты (срез C1).
- **Volatile:** значения PCR и `pcrUpdateCounter`, sequence-объекты, transient-объекты (срез B; сбрасываются `Startup`, `_TPM_Init`, `FlushContext`), HMAC-сессии, `platformAuth` и `platformPolicy`, enables иерархий, Null seed, признаки `started`/`failed`, состояние `Shutdown(STATE)` (PCR с `TPM_PT_PCR_SAVE` и volatile-блок иерархий), DRBG, `Time`.
- **Volatile и не в snapshot, хотя похоже на постоянное:** `platformAuth` (Part 3, 9.3.1: на TPM Reset — Empty Buffer), таймеры DA (непрерывное питание). После `restore` TPM в состоянии после `_TPM_Init`: первая команда — `Startup`.
- **`Startup`/`Shutdown` (Part 3, 9.3.1):** *Reset* — `Startup(CLEAR)` после `Shutdown(CLEAR)` или без `Shutdown` (`resetCount` + 1, `restartCount` = 0); *Restart* — `Startup(CLEAR)` после `Shutdown(STATE)` (`restartCount` + 1, PCR в начальных значениях); *Resume* — `Startup(STATE)` после `Shutdown(STATE)` (`restartCount` + 1, PCR 0–15 восстановлены, остальные в начальных значениях). Все transient-объекты (здесь — sequence) сбрасываются на любом `Startup`. Сохранённое `Shutdown(STATE)` состояние живёт в объекте `Tpm` и **в snapshot не входит**; после перезапуска процесса `Startup(STATE)` вернёт `TPM_RC_VALUE`.
- **`safe`** в `TPMS_CLOCK_INFO`: `YES` только если предыдущее завершение работы было упорядоченным (`Shutdown`) или TPM новый.

### Формат snapshot `ODTPMSTA` версия 3

Все числа big-endian. Содержит seeds, auth, NV и приватные ключи **открытым текстом** — это чувствительные данные; шифрование и хранение — S9-27 (host). Раскладка payload (порядок полей, `lv8`/`lv16`, пределы) — в `crates/od-tpm/src/snapshot.rs`.

| Смещение | Размер | Поле |
|---|---|---|
| 0 | 8 | магия `ODTPMSTA` |
| 8 | 2 | версия формата (3) |
| 10 | 2 | флаги (0; иное отвергается) |
| 12 | 4 | длина payload `L` (не более 1 MiB; на практике до ~60 KiB) |
| 16 | `L` | payload: seeds (3 × 32), `Clock` мс (u64), `resetCount` (u32), `restartCount` (u32), orderly (u8); три auth (`lv8`) и флаги иерархий (u8); DA (4 × u32 и флаг u8); NV (u16 счётчик, затем индексы), наибольшее значение NV-счётчика (u64, срез C3); persistent-объекты (u8 счётчик, затем объекты с `TPM2B_SENSITIVE`) |
| 16 + `L` | 32 | SHA-256 payload (контроль повреждения, не аутентификация) |

Пустой TPM в v3 даёт payload 145 октетов и snapshot 193 октета.
При восстановлении v3 политики иерархий пусты.

### Формат snapshot `ODTPMSTA` версия 4

Writer v4 записывал `4` в поле версии. В конец payload v3
добавлены три обязательные записи политик в порядке Owner, Endorsement,
Lockout. Запись содержит `hashAlg` (u16 big-endian) и 32 байта при SHA-256.
Для NULL после алгоритма дайджеста нет. Platform policy в snapshot
отсутствует. Пустой TPM даёт payload 151 октет и snapshot 199 октетов.

### Формат snapshot `ODTPMSTA` версия 5

После трёх политик v4 версия 5 добавляет обязательный
`totalResetCount` как big-endian u64. Счётчик растёт
при TPM Reset с насыщением. `Clear`, Restart и Resume сохраняют его.
Для v3 и v4 при восстановлении берётся доступная нижняя граница
из `resetCount`. Эти версии выписывали только NULL билеты.
Пустой TPM даёт payload 159 байт и snapshot 207 байт.

### Формат snapshot `ODTPMSTA` версия 6

Writer записывает `6` в поле версии и добавляет после `totalResetCount`
один байт желаемого выделения PCR. Бит 0 соответствует SHA-256, бит 1
соответствует SHA-384. Допустимы значения 1, 2 и 3. Восстановление
применяет выделение при создании TPM. Снимки v3–v5 восстанавливаются
с обоими банками. Пустой TPM даёт payload 160 байт и snapshot 208 байт.

### Формат snapshot `ODTPMSTA` версия 7

Writer записывает `7` в поле версии и добавляет байт establishment после
маски PCR. `1` означает, что D-RTM установлен. `0` означает сброшенное
состояние. Версии v3–v6 восстанавливаются с `0`. Пустой TPM даёт payload
161 байт и snapshot 209 байт.

### Формат snapshot `ODTPMSTA` версия 8

В v8 поле establishment завершает прежнюю часть payload. За ним идут
32-байтовые продолжения PPS, SPS и EPS в этом порядке. Вместе с тремя
префиксами на прежних смещениях получаются Primary Seeds длиной 64 байта.
Пустой TPM даёт payload 257 байт и snapshot 305 байт. Null seed имеет
ту же длину и хранится в оперативном состоянии. Reset заменяет обе его
половины. Restart и Resume их сохраняют. `Clear` заменяет обе половины SPS.

При первом чтении v3–v7 TPM порождает продолжения из свежей энтропии
host через отдельный HMAC_DRBG с собственной строкой персонализации.
При чтении v8 используются сохранённые продолжения. Стабильность полной
длины между повторными открытиями начинается после сохранения v8.
Текущие шаблоны Primary, иерархические proof и старые контексты по-прежнему
опираются на исходные префиксы. Старый поток `GetRandom` воспроизводится
при той же входной энтропии и последовательности команд. ML-KEM-768
использует полный seed при создании Primary.
[TPM Library v185 Part 1 §§11.4–11.5, 24.6](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-1-Architecture_Version-185_pub.pdf).

`restore` принимает v3–v8. Для всех версий проверяются магия, нулевые
флаги, точная длина и SHA-256 payload. Неизвестные алгоритмы, лишние
байты и несогласованные поля дают `BadField`, усечённая запись даёт
`BadLength`. Версии v1, v2 и неизвестные версии дают `UnsupportedVersion`.
Проверки энтропии и обработка чувствительных данных сохраняются.

### Host API и persistence

`od-tpm` владеет состоянием, кодеком и проверкой версии. `od-machine` предоставляет `LoadedFirmwareBoard::tpm_state_snapshot() -> Option<Vec<u8>>` между квантами. Для платы без TPM результат — `None`. Для платы с TPM результат содержит только persistent state описанной версии и учитывает время платы к моменту захвата.

При создании платы `FirmwareBoardConfig::tpm` принимает `None` без TPM либо `Some(TpmConfig { entropy, snapshot })`. `snapshot: Some(bytes)` вызывает `Tpm::restore` и сохраняет идентичность существующего TPM. У `snapshot: None` вызов `Tpm::new` создаёт другую идентичность. Оба пути требуют от host не менее 48 байт новой энтропии. Ошибка разбора, неподдержанная версия либо невозможность открыть ожидаемое состояние должны прервать восстановление. Отсутствие файла для уже созданной VM решает политика S9-27. Явное создание нового TPM требует отдельной операции и может лишить гостя доступа к данным, привязанным к прежним ключам.

Снимок не включает PCR, активные сессии и восстановление `Startup(STATE)` после перезапуска процесса. База `Clock` попадает в снимок только в момент его захвата, а `TPM_PT_CLOCK_UPDATE` сейчас равен 0 (принятое отклонение S7-23, [ISSUE-599](../KNOWN_ISSUES.md#issue-599), п. 2): S9-27 должен писать снимок не реже нормы TCG Part 1 для обновления NV-копии `Clock` и публиковать этот интервал вместо 0. См. [Изменение Clock](#изменение-clock) и [отклонения](#отклонения-от-ptp-107-и-плана-записаны-не-скрыты) (пункт про `TPM_PT_CLOCK_UPDATE`). SHA-256 обнаруживает случайное повреждение. Состояние содержит секреты в открытом виде. S9-27 определяет host-шифрование с аутентификацией, доступ к ключу, связь с идентичностью VM, политику отката и совместный захват с диском и UEFI. Байты нельзя писать в логи или сохранять в открытом виде. [Контракт участника сохранения](../plans/STAGE_9.md#s9-27-включить-vtpm-и-определить-securityrollback-policy).

Постоянное состояние переживает и сброс платы внутри процесса. `LoadedFirmwareBoard::platform_reset` (`crates/od-machine/src/firmware_board.rs`) вызывает `TpmCrbHandle::platform_reset`, а тот — `Tpm::init_at(now_ms)` (`crates/od-tpm/src/state.rs`): это `_TPM_Init` на работающей платформе. Время до сброса добавляется в `Clock`, отсчёт часов владельца начинается с момента сброса; seeds, NV, постоянные объекты и счётчики сохраняются, PCR, сессии и загруженные объекты теряются. Следующая команда должна быть `TPM2_Startup`: прошивка выполняет `TPM2_Startup(CLEAR)` при загрузке. `ResetSystem` не посылает `TPM2_Shutdown`, поэтому поведение `resetCount`, `restartCount` и защиты от перебора (DA) после такого сброса не описано и не проверено: [ISSUE-625](../KNOWN_ISSUES.md#issue-625).

## Источники и сверка

Тексты открыты и прочитаны 2026-11-07 (прямые ссылки на PDF):

- TPM 2.0 Library Part 1, Part 2, Part 3 **v184, 2025/03/20**: `https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-{1,2,3}-Version-184_pub.pdf`. Проверены: коды команд (Part 2, Table 14), `TPM_RC` (Table 20) и их кодирование (6.6.2), `TPM_ST`, `TPM_SU`, `TPM_CAP`, `TPM_PT`, `TPM_ALG_ID`, `TPM_RH`, `TPM_HT`, структуры Part 2 (Tables 38, 40, 45, 91–98, 105–106, 112–114, 120–128, 136, 139–140, 153–154), таблицы команд Part 3 (9.3, 9.4, 10.2, 10.4, 15.4, 16.1, 16.2, 17.4–17.7, 22.2–22.5, 22.8, 29.1, 30.2), Part 1 (9.2, 15.1, 15.5, 17.4, DRBG). Срез A S7-23 (прочитано 2026-11-07 по тем же PDF v184): Part 1 — 9.4.10.2 (KDFa), 11.2–11.5 (иерархии, enables), 12.4.5 (Null seed), 14 и Table 6 (Names), 16.6.3–16.6.4 и Table 12 (атрибуты сессии), 16.7–16.8 (cpHash, rpHash), 17.6.3–17.6.17 (nonce, HMAC, sessionKey, bound-сессия, пустой HMAC, завершение), Part 2 — Table 20 (коды NV/сессии/иерархии), Table 25 (`TPM_SE`), Table 30 (`TPM_PT` var-группа), Tables 36, 40, 42, 43, 45, 58, 61–70, 159, 227–235; Part 3 — 9.3.1 (эффекты `Startup`), 11.1, 24.2, 24.6–24.8, 28.4, 30.2, 31.1–31.14.
- Срез B S7-23 (прочитано 2026-11-07 по тем же PDF v184, `pdftotext`): Part 1 — 14, 20.3–20.5 (защита sensitive-области), 24.3–24.5 (sensitive, private, Qualified Name), 25.4–25.9 (создание объектов, primary как «vendor option»), Part 2 — Tables 11, 12, 23, 36, 38, 39, 41, 52, 78–84, 109, 110, 160, 168, 169, 172, 189, 193–216, 219, 220, 224, 225, 246, 247, коды Table 20; Part 3 — 12.1–12.4, 12.7, 20.1, 20.2, 24.1, 24.2, 24.6, 28.5, 30.2.
- Срез C1 S7-23 (прочитано 2026-11-07 по тем же PDF v184, `pdftotext`): Part 1 — 11.7 (Lockout Control), 17.8.1–17.8.5 (Dictionary Attack Protection), 20.1–20.5 (защита sensitive-области), 17.6.8 (AUTH_FAIL/BAD_AUTH для DA-исключений); Part 2 — Table 8/11 (коды и типы `TPM_ALG_RSAES` 0x15, `OAEP` 0x17, `ECDH` 0x19), Table 14 (`DictionaryAttackLockReset` 0x139, `DictionaryAttackParameters` 0x13A, `ECDH_ZGen` 0x154, `RSA_Decrypt` 0x159, `RSA_Encrypt` 0x174), Table 20 (`TPM_RC_LOCKOUT` = `RC_WARN + 0x021`, `TPM_RC_ECC_POINT`), Table 30 (`TPM_PT_LOCKOUT_COUNTER/MAX_AUTH_FAIL/LOCKOUT_INTERVAL/LOCKOUT_RECOVERY`), Table 42 (`inLockout`, бит 9), Tables 215, 216 (схемы ключей); Part 3 — 5.6 (порядок проверок авторизации, шаг 3 «lockout»), 9.3.1 (`lockoutAuth` на `Startup`, `platformAuth` на TPM Reset), 14.2–14.5 (`RSA_Encrypt`, `RSA_Decrypt`, `ECDH_ZGen`; Tables 42–51), 24.6 (`Clear`), 25.1–25.3 (DA-команды, Tables 193–196).
- Срез C2 S7-23 (прочитано 2026-11-07 по тем же PDF v184, `pdftotext`): Part 1 — 17.7.1–17.7.8 (policy-сессии, контекст сессии, правила extend и OR), 17.8.3, 28.2–28.6 (защита контекста, Equations 50–52, управление контекстами объектов и сессий); Part 2 — Table 14 (коды `ContextLoad` 0x161, `ContextSave` 0x162, `Certify` 0x148, `HMAC` 0x155, `Quote` 0x158, `PolicySecret` 0x151, `PolicyAuthValue` 0x16B, `PolicyCommandCode` 0x16C, `PolicyOR` 0x171, `PolicyPCR` 0x17F, `PolicyRestart` 0x180, `PolicyGetDigest` 0x189), Table 20 (`TPM_RC_POLICY`, `PCR_CHANGED`, `CPHASH`, `POLICY_FAIL`, `EXPIRED`, `POLICY_CC`), Table 23 (теги аттестации и `TPM_ST_AUTH_SECRET`), Table 11 (`TPM_ALG_HMAC` 0x0005), 10.12 (Tables 142, 143, 151, 152), 14.1–14.7 (Tables 241–245); Part 3 — 5.6 (порядок проверок авторизации, шаги 1–10), 11.1, 11.2, 15.5, 18.1, 18.2, 18.4, 23.1–23.7, 23.11, 23.17–23.19, 28.2–28.4, 30.2 (`TPM_CAP_HANDLES` для сессий).
- Срез C3 S7-23 (прочитано 2026-11-07 по тем же PDF v184, `pdftotext`): Part 1 — 9.4.7.3 (XOR obfuscation), 19.1–19.3 (session-based encryption: `sessionValue`, nonce-порядок, XOR и CFB), 17.7; Part 2 — Table 11 (`TPM_ALG_XOR` 0x000A, `TPM_ALG_AES` 0x0006, `TPM_ALG_CFB` 0x0043), 13.2 (Table 231 `TPM_NT`, Table 233 `TPMA_NV`), 10.11.6 и 10.12.2 (Tables 140, 141), 11.1.3–11.1.6 (Tables 156–159, `TPMT_SYM_DEF`), Table 14 (коды), Table 23 (`TPM_ST_ATTEST_TIME`); Part 3 — 11.1.1 (`symmetric`, `TPM_RC_MODE`), 18.1 (`signHandle` `TPM_RH_NULL`, обфускация), 18.7 (`GetTime`), 23.2.2–23.2.5 и 23.4 (`PolicySecret`, timeout и тикеты — реализация не сделана), 31.2 (NV counters), 31.3.1 (размеры и атрибуты по типам), 31.7–31.10 (`Write`, `Increment`, `Extend`, `SetBits`).
- **Part 1 v184 скачивается** по ссылке выше (проверено; текст извлекается `pdftotext`, но таблицы и формулы приходят вперемешку — каждое используемое место перепроверено чтением). Ранняя запись «Part 1 v184 недоступна / открытая копия недоступна» (срез B, разделы про `outPrivate`) была неверной и исправлена: Part 1 прочитана, формулы 20.3–20.5 для `outPrivate` и правила DA 17.8 по ней сверены. Не сверено по Part 1 v184: всё, что в списке NOT VERIFIED ниже, а также Part 4 (недоступна). Library v185 (запись уточнена 2026-11-21 по итоговому ревью фазы B): сетевой доступ к TCG в сессии ревью был недоступен, поэтому полный текст v185 не сверялся. Из v185 документы подтверждают чтение только Part 1 §44.6 и §11.5 и Part 2 Table 6 и Table 42 (ссылки на них есть в разделе «Свойства `TPM_PT`» и в отклонениях ниже). Не прочитаны: Part 4; нумерация §§18.6.1, 18.6.4, 19.6.1, 19.6.10, 20.1 в v185 (по этим пунктам сверялся Part 1 rev 01.83) и Part 2 Table 38. Остальные ссылки на v185 в документе (Part 1 §§11.4, 18, 24.6, 31.1–31.3, 33.5; Part 2 §§11.2.6, 12.2.3.8, Table 230; Part 3 §§5.6, 12.1–12.2, 29.2 и перечень `TPM_PT` Part 2) документами как прочитанные по тексту не подтверждены: пометки NOT VERIFIED для них сохраняются.
- PC Client Platform TPM Profile **1.07, 3/23/2026**: `https://medias.cdn.trustedcomputinggroup.org/production/PC_Client_Specific_Platform_TPM_Profile_for_TPM_2p0_v1p07_Pub_5643562943.pdf` (ссылка со страницы `https://trustedcomputinggroup.org/resource/pc-client-platform-tpm-profile-ptp-specification/`) и Errata 1.1: `https://medias.cdn.trustedcomputinggroup.org/production/TCG_Errata_v1_1_for_PTP_1_07_pub_f1aca71996.pdf`. Проверены: PCR (4.7.1, Tables 14–15), минимумы свойств (Table 2), алгоритмы (Table 3), обязательные команды (Table 16), требования к PCR (4.7). Срез A S7-23: минимумы сессий и NV (Table 2: `TPM_PT_HR_LOADED_MIN` 3, `ACTIVE_SESSIONS_MAX` 64, `NV_INDEX_MAX` 8500, `NV_BUFFER_MAX` 512), поддержка атрибутов NV (Table 12), объём NV (4.6.2: 68 индексов, 11026 октетов). Регистры CRB в S7-21 не использовались и не сверялись (S7-22; тот же PTP открыт по этой ссылке).
- **Library v185.** Опубликованные [Part 2](https://trustedcomputinggroup.org/wp-content/uploads/Trusted-Platform-Module-2.0-Library-Part-2-Structures_Version-185_pub.pdf) и [Part 3](https://medias.cdn.trustedcomputinggroup.org/production/Trusted_Platform_Module_2_0_Library_Part_3_Commands_Version_185_pub_87a5c10230.pdf) использованы при расширении PTP 1.07. Для срезов A–C3 пометки NOT VERIFIED сохраняются до сверки с v185. `TPM_PT_REVISION` отдаёт 185, `TPM_PT_YEAR` и `TPM_PT_ERRATA` равны 0 (Part 2 v185, Table 6: `TPM_SPEC_YEAR` shall be zero, `TPM_SPEC_ERRATA` = 0).

### Не сверено с текстом (NOT VERIFIED)

Каждый пункт помечен в исходниках комментарием `NOT VERIFIED`:

1. Все числа выше — по v184, не по v185 (см. выше).
2. Код ответа `TPM_RC_LOCALITY` на расширение PCR, недопустимое для locality (Part 3, 22.2 не перечисляет его для `PCR_Extend`; названо только для `PCR_Reset`).
3. Коды для password session с непустым nonce (`TPM_RC_BAD_AUTH` + сессия), с лишними битами атрибутов (`TPM_RC_ATTRIBUTES` + сессия), для некорректной области авторизации (`TPM_RC_AUTHSIZE`) и для handle не загруженной сессии (`TPM_RC_REFERENCE_Sn`).
4. (Срез C1: DA реализована, пункт заменён пунктами 38–44.) В фазе A и срезах A, B любой неверный пароль был `TPM_RC_BAD_AUTH` («без последствий для DA»); sequence-объекты освобождены от DA по Part 1, 17.8.1 (проверено в C1).
5. Порядок проверки `TPM_RC_INITIALIZE` относительно `TPM_RC_COMMAND_CODE` (неизвестная команда до `Startup` отвечает `COMMAND_CODE`).
6. Ответ `TPM_CAP_TPM_PROPERTIES` для `property` вне групп 1 и 2 (пустой список); `TPM_CAP_HANDLES` для постоянных handle иерархий (в фазе A — пустой список, в срезе A S7-23 — список, см. п. 19); `TPM_PT_MANUFACTURER` = `ODTP` (не зарегистрирован в TCG), версия firmware 1.0.
7. `TPM_RC_MODE` с номером handle для sequence не того вида.
8. Пустой `outData` у `GetTestResult` и отсутствие `TPM_RC_TESTING`.
9. Построение HMAC_DRBG по SP 800-90A: текст SP 800-90A не читался. Реализация сверена с независимой реализацией на Python (`hmac`, `hashlib`), не с векторами NIST CAVP; Part 1 (DRBG Protected Capability) рекомендует SP 800-90A для не-FIPS TPM, HMAC_DRBG — такой механизм (закрывает часть открытого вопроса 1 ADR-0009; FIPS не заявляется).
10. В фазе A `Hash` и `SequenceComplete` выдавали только NULL-билеты. Текущая выдача `HASHCHECK` описана выше. [Подпись дайджеста и HASHCHECK](#подпись-дайджеста-и-hashcheck).
11. `TPM_ST_SESSIONS` с `authorizationSize = 0` (и вообще `authorizationSize` < 9): команда без авторизуемых handle (например, `GetRandom`) обслуживается; **NOT VERIFIED against TPM 2.0 Library v185/v184: TPM_RC_AUTHSIZE при authorizationSize < 9 для SESSIONS.** Поведение сохранено; комментарии в `command.rs` (`parse_auth_area`) и `dispatch.rs`.

Срез A фазы B (S7-23), пометки `NOT VERIFIED` в `hierarchy.rs`, `session.rs`, `nv.rs`, `dispatch.rs`, `capability.rs`, `startup.rs`:

12. Коды, которых открытый текст v184 не называет: `TPM_RC_AUTH_TYPE` в `HierarchyControl` (роль не вправе менять этот enable, SET `phEnable`) и в NV-командах (роль не разрешена атрибутами индекса); `TPM_RC_AUTH_FAIL` (handle 1), когда lockout пытается CLEAR `disableClear`; `TPM_RC_VALUE` с номером handle для handle не того типа (по примечанию `#TPM_RC_VALUE` Part 2, Tables 61–70, это ответ на ошибку типа; индекс — по 6.6.2); `TPM_RC_HIERARCHY` (с номером handle) при авторизации отключённой иерархией (Part 3 называет код для `SetPrimaryPolicy`, Part 1, 11.2 — общее правило); `TPM_RC_HANDLE` с номером handle/параметра для неопределённого или недоступного NV-индекса и для `flushHandle`.
13. `TPM2_StartAuthSession`: `TPM_RC_VALUE` (параметр 3) для policy/trial; `TPM_RC_VALUE` (параметр 2) для непустого `encryptedSalt` при `tpmKey` NULL; `TPM_RC_VALUE` (handle 2) для `bind`, который не NULL и не авторизация иерархии (NV, PCR, объекты); `TPM_RC_SYMMETRIC` (параметр 4) для любого `symmetric` кроме NULL; `TPM_RC_HASH` (параметр 5) для любого `authHash` кроме SHA-256.
14. HMAC-сессия в команде: `TPM_RC_NONCE` для `nonceCaller` больше `nonceTPM` сессии; `TPM_RC_ATTRIBUTES` для reserved-битов и `audit*`; `TPM_RC_SYMMETRIC` для `decrypt`/`encrypt` (у сессии нет симметричного алгоритма); `TPM_RC_VALUE` (сессия n) при повторе handle сессии; ошибка HMAC и пароля — `TPM_RC_BAD_AUTH` (не `TPM_RC_AUTH_FAIL`: DA нет, Part 1, 17.6.8 говорит, что для сущности вне DA код заменяется на `BAD_AUTH`).
15. Сравнение привязки (bound): handle и `authValue`, записанные при старте, сравниваются с текущими (текст говорит «Name и authValue», для NV и persistent — authValue); `authValue` в `KDFa` берётся без хвостовых нулей (17.6.5 говорит так об авторизационных вычислениях); handle сессии `0x02nnnnnn` и `0x03nnnnnn` при flush называют один слот (28.4: «старший октет игнорируется»; пример текста содержит опечатку).
16. Name sequence-объекта в cpHash — пустой (Part 1, Table 6, примечание 1); HMAC ответа для сущности, которой команда уже нет (sequence после `SequenceComplete`), — с пустым `authValue` (текст говорит так только про `NV_UndefineSpaceSpecial`).
17. NV: `TPM_RC_RESERVED_BITS` для reserved-битов `TPMA_NV` в `DefineSpace`; `TPM_RC_ATTRIBUTES` для типов и атрибутов, которых срез A не поддерживает (см. «NV-база»); `TPM_RC_SIZE` для `size` `TPM2B_NV_PUBLIC`, не равного разобранной структуре, и для `authPolicy`, не пустого и не 32 октета; `TPM_RC_VALUE` (параметр 1) для `size` чтения больше 512; `TPM_RC_NV_RANGE` для `offset` за пределами; `TPM_RC_NV_LOCKED` (названо в 31.7.1 и 31.13.1, номер handle не нужен). Лимиты 128 индексов, 16384 октетов в сумме, 8500 на индекс, 512 на буфер — выбор реализации (минимумы PTP 1.07 выполнены), не значения из текста.
18. `Startup`: Null seed при Restart сохраняется (текст перечисляет смену Null seed только для Reset; для Restart — выведено из умолчания); `platformAuth` при Resume сохраняется (9.3.1: Resume «сохраняет platform controls кроме phEnable»), для этого `Shutdown(STATE)` сохраняет volatile-блок иерархий. Порядок: `phEnableNV` не влияет на `NV_UndefineSpace`/`ReadPublic` иначе, чем через доступность индекса (Table 43).
19. `GetCapability`: содержимое списка постоянных handle (`OWNER`, `NULL`, `LOCKOUT`, `ENDORSEMENT`, `PLATFORM`; какие значения `TPM_RH_*` перечисляет TPM, текст не говорит); значения `TPM_PT_HR_LOADED_MIN` = `ACTIVE_SESSIONS_MAX` = 64 (не «минимум» PTP, а ёмкость реализации).
20. `TPM2_Clear` обнуляет `Clock` смещением (`Clock` = база + время питания − момент Clear), `Time` не трогает; новые `shProof`/`ehProof` не создаются (их нет); `lockoutAuth` в срезе A — только значение без DA.

Срез B фазы B (S7-23), пометки `NOT VERIFIED` в `object.rs`, `object_cmd.rs`, `marshal.rs`, `dispatch.rs`, `capability.rs`:

21. Все коды ответа команд среза B, которых нет в открытом тексте Part 2/3 v184 (Part 4 недоступна): `TPM_RC_TYPE` с номером handle для родителя, не являющегося storage key (Part 3 называет `TPM_RC_TYPE` для `ActivateCredential`, не для `Create`); `TPM_RC_ATTRIBUTES` для keyed-hash с `sign`/`decrypt`/`restricted` (HMAC/XOR-ключи не реализованы), `TPM_RC_SCHEME` для сочетаний схемы и атрибутов шаблона, `TPM_RC_RANGE` для экспоненты RSA, отличной от 65537, `TPM_RC_HASH` для `nameAlg` NULL в создаваемом объекте, `TPM_RC_SIZE` для пустого `inPrivate` и для `authPolicy` не пустого и не из 32 октетов, `TPM_RC_SENSITIVE`, `TPM_RC_KEY_SIZE`, `TPM_RC_BINDING` для приватной области, не подходящей к публичной (Part 3, 12.2.1 называет `TPM_RC_BINDING` и `TPM_RC_KEY_SIZE`, но не порядок проверок), `TPM_RC_INTEGRITY` как код нарушения integrity (называется в Table 20, но не в тексте `Load`).
22. Номера параметров и handle в этих кодах (`TPM_RC_*` + `P`/`H`), включая `TPM_RC_SEQUENCE` для sequence-объекта в командах, кроме `ReadPublic` (там Part 3 называет код), и `TPM_RC_HIERARCHY` с номером handle для persistent-объекта выключенной иерархии.
23. `TPM_RC_AUTH_UNAVAILABLE` для авторизации объекта без приватной части (external) и для объекта с `userWithAuth` CLEAR: код есть в Table 20 (Part 3 использует его для `ActivateCredential`), применение к `Sign`/`Unseal`/`Create` — выбор реализации.
24. `TPM_RC_VALUE` (параметр 1) для непустого `inPrivate` в `LoadExternal`: загрузка sensitive-области не реализована; `TPM_RC_TYPE` для `LoadExternal` объекта keyed hash; `TPM_RC_HIERARCHY` (параметр 3) при `LoadExternal` в выключенную иерархию; `TPM_RC_HASH` для `nameAlg` NULL в `LoadExternal` (текст допускает такой объект без Name; не поддержано).
25. Qualified Name: вход хеша `nameAlg ‖ H(QN родителя ‖ Name)`, обе величины с префиксом `nameAlg` (формула Part 1, 24.5 не говорит, включается ли префикс); для primary родитель — четыре октета handle иерархии (так сказано), Qualified Name внешнего объекта — его Name (так сказано).
26. Входы хешей: `creationHash` — SHA-256 по маршалированной `TPMS_CREATION_DATA` без размера; Name в тикете — буфер Name без размера (Part 2, 10.7.3: «name»); `pcrDigest` — хеш `nameAlg` создаваемого объекта по значениям выбранных PCR в порядке индексов (пустой при пустом выборе; Part 1, 25.4 говорит только «hashed according to the creation data algorithm»).
27. Вывод proof-значений из seeds (Part 3, 24.6 разрешает; соответствие «второму HMAC с EPS» формулировки проверено только по смыслу), а также вывод primary-ключей (Part 1, 25.6.3: «vendor option»): наши метки KDFa `ODTPM-PRIMARY`, `ODTPM-PHPROOF`, `ODTPM-SHPROOF`, `ODTPM-EHPROOF` не стандартные.
28. `outPrivate`: формат контейнера по формулам Part 1, 20.3–20.5, шифр — AES-128-CFB (п. 33; см. «Фаза B, срез B»); `TPM_RC_SIZE` для контейнера, не разбираемого до integrity; размер `TPM2B_PRIVATE` ≤ 768 октетов (`MAX_PRIVATE`, поднят с 512 в срезе 2а) — предел реализации.
29. `Sign`: `TPM_RC_SIZE` (параметр 1) для дайджеста не 32 октета (текст: размер должен совпадать с хешем схемы; код не назван); `TPM_RC_KEY` для не-signing ключа (так сказано); `TPM_RC_SCHEME` (параметр 2) для схемы ECC-подписи NULL при ключе без схемы.
30. `VerifySignature`: `TPM_RC_SCHEME` для подписи другого типа, чем ключ (в т. ч. `sigAlg` NULL), `TPM_RC_KEY` для ключа без `sign`, `TPM_RC_SIZE` для неверного размера дайджеста; `TPM_RC_SIGNATURE` без номера параметра (так сказано).
31. `EvictControl`: номера handle/параметра в `TPM_RC_ATTRIBUTES`, `TPM_RC_HIERARCHY`, `TPM_RC_RANGE`, `TPM_RC_HANDLE` (сами коды и порядок — Part 3, 28.5.1); `TPM_RC_NV_SPACE` при заполнении 16 persistent-слотов (ёмкость — выбор реализации); отсутствие проверки stClear у предков (проверяется только сам объект).
32. Ёмкости: 8 transient-объектов, 16 persistent-объектов, `TPM_PT_HR_PERSISTENT_MIN` = 16 (минимум PTP 1.07 для persistent-объектов не сверялся); `TPM_PT_HR_TRANSIENT_MIN` = 3 (прежнее значение: гарантируемый минимум любой смеси).
33. Шифрование `encSensitive` (AES-128-CFB, `symKey` по KDFa, случайный `symIv`) и биты `TPMA_ALGORITHM` для AES (symmetric, object) и CFB (encrypting) в `TPM_CAP_ALGS`: коды алгоритмов 0x0006 и 0x0043 взяты из Table 8, но Table 11 и точный текст Part 1 о защите приватной области не сверялись.
34. Поведение `Sign` при `validation` сверено с Part 3 v185 §20.5.1. Непустой билет проверяется для обоих видов ключей. [Подпись дайджеста и HASHCHECK](#подпись-дайджеста-и-hashcheck).

Срез C1 фазы B (S7-23), пометки `NOT VERIFIED` в `asym.rs`, `da.rs`, `snapshot.rs`, `crypto.rs`, `capability.rs`, `dispatch.rs`:

35. Коды ответа `RSA_Encrypt`/`RSA_Decrypt`/`ECDH_ZGen`, которых нет в открытом тексте Part 2/3 v184 (Part 4 недоступна): номера параметров и handle у `TPM_RC_VALUE` (параметр 1 — сообщение/шифртекст, 2 — неизвестный селектор `inScheme`, 3 — метка без нулевого октета), `TPM_RC_SCHEME` (параметр 2; handle 1 для схемы ключа ECDH), `TPM_RC_KEY`/`TPM_RC_ATTRIBUTES` (handle 1), `TPM_RC_ECC_POINT` (параметр 1), `TPM_RC_SIZE`/`TPM_RC_INSUFFICIENT` для искажённой `TPM2B_ECC_POINT`; `TPM_RC_HASH` (параметр 2) для OAEP с хешем не из SHA-256, SHA-384, SHA-512, включая NULL (текст: «may not be TPM_ALG_NULL», код не назван); `TPM_RC_SCHEME` для RSA-ключа со схемой подписи (таблица 42 такого случая не описывает); `TPM_RC_VALUE` для любого отказа приватной операции, включая невозможность получить случайные байты.
36. RSAES-расшифровка использует implicit rejection `rsa` (отклонение от Part 3, 14.3.1; см. «Фаза B, срез C1»).
37. Биты `TPMA_ALGORITHM` для RSAES («A E»), OAEP («A E H»), ECDH («A M») — по колонке типов Part 2, Table 11; сами таблицы битов не сверялись с v185.
38. DA: объекты платформенной иерархии и индексы `PLATFORMCREATE` исключены целиком, включая подсчёт неудач (Part 3, 25.1 говорит о блокировке; о счёте — только Part 1, 11.7 «generally not applied»).
39. DA: неверный `lockoutAuth` не увеличивает `failedTries` (текст: особое состояние наступает «regardless of» `failedTries`/`maxTries`; увеличивает ли оно счётчик, не сказано).
40. DA: `recoveryTime` = 0 даёт `TPM_RC_BAD_AUTH` (а не `TPM_RC_AUTH_FAIL`), `maxTries` = 0 при включённой DA — вечный lockout; приоритет «DA выключена» над «`failedTries >= maxTries`» — наше прочтение Part 3, 25.3.1.
41. DA: порядок проверки целевой сущности и унаследованная защита
    `bind=TPM_RH_LOCKOUT` сверены с Library v185 и проверены через CRB.
    Привязка к объектам и NV остаётся в рамках расширения профиля.
    [ISSUE-599](../KNOWN_ISSUES.md#issue-599).
42. DA: значения по умолчанию (32 / 600 с / 86400 с); `TPM2_Clear` как «установка нового владельца» (сброс `failedTries` и параметров, включение `lockoutAuth`); время выключенного питания не засчитывается ни в самовосстановление, ни в `lockoutRecovery` (Part 1, 17.8.2 это допускает, но не требует); для `lockoutRecovery` > 0 заблокированный `lockoutAuth` после перезапуска ждёт заново.
43. DA: `lockoutAuth enabled` хранится в snapshot (в эталонной реализации — NV; текст на это не указывает); `TPMA_PERMANENT.inLockout` = DA включена и `failedTries >= maxTries`.
44. Snapshot v2: раскладка, пределы и набор полей — наш выбор (формат TCG не определяет); то, что Part 3, 9.3.1 называет volatile (`platformAuth`, Null seed, enables), в snapshot не входит — по тексту v184; совместимость с другими TPM не заявляется.

Срез C2 фазы B (S7-23), пометки `NOT VERIFIED` в `policy.rs`, `context.rs`, `attest.rs`, `dispatch.rs`, `object.rs`, `object_cmd.rs`, `session.rs`, `capability.rs`:

45. Policy: номера handle и параметров в кодах (Part 4 недоступна); `TPM_RC_VALUE` (handle n) для handle, не являющегося policy-сессией, и `TPM_RC_REFERENCE_Hn` для незагруженной; `TPM_RC_ATTRIBUTES` (сессия n) для trial-сессии в авторизации; `TPM_RC_SIZE` для `TPML_DIGEST` из менее чем двух записей и для `cpHashA` не из одного digest; порядок проверок `TPM2_PolicyPCR` (сравнение `pcrDigest` до `pcrUpdateCounter`: текст называет сравнение первым); trial-сессия не проверяет код `PolicyCommandCode` и не запоминает `commandCode`.
46. `TPM2_PolicySecret`: `expiration` ≠ 0 — `TPM_RC_VALUE` (параметр 4; реализация без timeout и билетов); `timeout` всегда пуст, билет — NULL (`TPM_ST_AUTH_SECRET`, Null hierarchy); `TPM_RC_MODE` (сессия n) — наше сопоставление фразы Part 3, 23.4.1 с порядком проверок среза.
47. Авторизация policy-сессией: `TPM_RC_POLICY_FAIL` с номером сессии для `userWithAuth` CLEAR и неподходящего digest, `TPM_RC_POLICY_CC` с номером сессии, `TPM_RC_PCR_CHANGED` (без индекса); `TPM_RC_AUTH_TYPE` без индекса для `adminWithPolicy`; отсутствие DA-эффекта у policy-отказов (Part 1, 17.8.3; текст 17.8.3 упоминает TPM_RC_POLICY, реализован TPM_RC_POLICY_FAIL по Part 3, 5.6 — расхождение записано, NOT VERIFIED) и у policy-сессии без `isAuthValueNeeded`; `TPM_RC_AUTH_FAIL` (DA-защита) для пустого или неверного HMAC при `isAuthValueNeeded`; ключ HMAC ответа policy-сессии (`sessionKey`, плюс authValue при `isAuthValueNeeded`; для ветки `isPasswordNeeded`, недостижимой командами, — `sessionKey`); `TPM_RC_AUTH_UNAVAILABLE` для policy-сессии на NV-индексе; порядок проверок 8.2–8.5 шага 8 Part 3, 5.6 выполнен как в тексте, шаги 4–7 (DUP не нужен) — упрощены до ролей USER и ADMIN.
48. Контексты: собственные метки `ODTPM-NULLPROOF`, `ODTPM-CTXRESET` и `ODTPM-CTXENC`; раскладка тела контекста объекта и сессии и порядок полей — наши (текст оставляет вендору); AES-128-CFB и SHA-256 как «vendor» алгоритмы (`TPM_PT_CONTEXT_HASH` и `TPM_PT_CONTEXT_SYM*` в `GetCapability` не перечисляются); `sequence` в KDFa и HMAC — 8 октетов big-endian, `handle` — 4; `clearCount` — отдельный счётчик (растёт на Restart, не на Resume), его хранение в `ContextState` и обнуление на Reset — наша раскладка (текст требует лишь «incremented on each TPM Restart» и потерю `stClear`-контекстов при `Startup(CLEAR)`; точный текст Part 1 v184 здесь не открывался заново — NOT VERIFIED); коды `TPM_RC_VALUE` (handle 1) для handle, который нельзя сохранить, `TPM_RC_HANDLE` (handle 1) для незагруженной сессии, `TPM_RC_HANDLE` (параметр 1) для не сохранённой, устаревшей или уже загруженной сессии (текст называет только `TPM_RC_INTEGRITY` и `TPM_RC_HIERARCHY`), `TPM_RC_VALUE` (параметр 1) для неизвестных `savedHandle` и `hierarchy` и для `sequence` объекта больше выданных, `TPM_RC_SIZE` (параметр 1) для блоба без ciphertext, `TPM_RC_OBJECT_MEMORY` вместо `TPM_RC_MEMORY`; `TPM_RC_FAILURE` и `failed` при несовпадении внутреннего sequence и разбора тела после верной integrity; сохранённая сессия занимает слот, поэтому `TPM_RC_SESSION_HANDLES` наступает от суммы загруженных и сохранённых.
49. Время жизни состояния контекстов: счётчики и записи сохранённых сессий сбрасываются на TPM Reset и `_TPM_Init` без `Shutdown(STATE)`, сохраняются Restart и Resume (в состоянии `Shutdown(STATE)`), в snapshot не входят; `resetValue` и `nullProof` выводятся из Null seed (он новый на каждый Reset, п. 18). Окно `contextID` (`TPM_RC_CONTEXT_GAP`, срез 8) считается по этим же записям и счётчику, поэтому после Restart/Resume идентификаторы продолжаются, после Reset начинаются заново; в snapshot состояние не входит.
50. `TPM2_HMAC` и keyed-hash: коды `TPM_RC_KEY`/`TPM_RC_TYPE`/`TPM_RC_ATTRIBUTES` (порядок и номер handle), `TPM_RC_HASH` (параметр 2) для неподдерживаемого `hashAlg`, `TPM_RC_VALUE` (параметр 2) для выбора хеша (Table 75); `TPM_RC_ATTRIBUTES`/`TPM_RC_SCHEME` для шаблонов keyed hash (XOR, restricted, схема у sealed data); размер сгенерированного ключа (32 октета) и предел ключа от вызывающего (128); `TPMA_ALGORITHM` для `TPM_ALG_HMAC` (hash + signing по колонке «H K X» Part 2, Table 11; значение `K` не расшифровано).
51. Аттестация: коды `TPM_RC_KEY`/`TPM_RC_ATTRIBUTES` (handle n) для не-signing и `x509sign` ключей, `TPM_RC_SCHEME` (параметр 2) для схем, не подходящих к ключу, `TPM_RC_SIZE` для `qualifyingData` выше `TPM2B_DATA`; `firmwareVersion` = `TPM_PT_FIRMWARE_VERSION_1 << 32 | _2`; раскладка обфускации (октеты 0–7, 8–11, 12–15) и обрезка 128 бит; `pcrDigest` квоты — хеш схемы подписи ключа (Part 3, 18.4.1; эталон `Quote.c`: `PCRComputeCurrentDigest` с `hashAlg` схемы после `CryptSelectSignScheme`: SHA-256, SHA-384 или SHA-512; для `TPM_RH_NULL` — хеш `inScheme`, при NULL-схеме SHA-256), для пустого выбора — дайджест пустой строки тем же хешем (эталон хеширует и пустой набор); `qualifiedSigner` — Qualified Name ключа (для ключа с анонимной схемой текст требует без него: анонимные схемы не реализованы). Для `RH_NULL` с inScheme `pcrDigest` берётся по хешу inScheme — выбор проекта; поведение эталона при NULL-схеме не сверено (NOT VERIFIED).
52. `TPM_CAP_HANDLES` для сессий: загруженные политические сессии под типом `0x03`, сохранённые под типом `0x02` (Part 3, 30.2); `TPM_PT_HR_LOADED`/`HR_LOADED_AVAIL` учитывают сохранённые сессии как занятые слоты (`HR_ACTIVE` — тоже).

Срез C3 фазы B (S7-23), пометки `NOT VERIFIED` в `nv.rs`, `attest.rs`, `paramenc.rs`, `dispatch.rs`, `capability.rs`, `policy.rs`, `snapshot.rs`:

53. NV-счётчик: `TPM_RC_NV_RANGE` при переполнении `u64` (текст не говорит, что делает счётчик на максимуме); начальное значение — наибольшее значение любого счётчика (определённого или удалённого) плюс 1, одно общее значение на TPM (текст 31.2 допускает «largest count of any NV Counter, deleted or currently defined», а требует «greater than any value a counter Index with the same Name has had»: наш вариант строже, чем «одноимённый индекс»); порядок проверок: у `Write` сначала `WRITELOCKED`, потом тип (порядок абзацев 31.7.1), у `Increment`/`Extend`/`SetBits` сначала тип (31.8.1, 31.9.1, 31.10.1); `Extend` принимает пустой `data`.
54. Snapshot v3: поле «наибольшее значение NV-счётчика» (u64) и его место в payload — наш выбор; строгие правила согласованности при `restore` (нет данных при `WRITTEN` CLEAR; записанный счётчик не выше максимума; нужны оба бита доступа) — наши, TCG формат не определяет. Тип индекса в атрибутах, отдельного тега нет.
55. `GetTime`: `TPM_RC_VALUE` (handle 1) для `privacyAdminHandle` не `TPM_RH_ENDORSEMENT`; прочие коды (`TPM_RC_KEY`, `TPM_RC_ATTRIBUTES`, `TPM_RC_SCHEME`, `TPM_RC_SIZE`, `TPM_RC_HASH`) — как у `Quote`, номера handle 2 и параметров 1 и 2; `Time` — `power_ms`, значение `firmwareVersion` — как в срезе C2.
56. `signHandle` = `TPM_RH_NULL`: текст Part 3 v184, 18.1 прочитан (2026-11-07, `pdftotext`): он даёт «The QN for TPM_RH_NULL is TPM_RH_NULL» и формулу `KDFa(signHandle→nameAlg, shProof, "OBFUSCATE", signHandle→QN, 0, 128)`, но не говорит, что лежит в `qualifiedSigner`. Код и тест согласованы: `qualifiedSigner` = QN = 4 октета handle `TPM_RH_NULL` (поле Table 151 — «Qualified Name of the signing key»; вывод, не цитата), обфускация по тем же 4 октетам (раньше поле было пустым при обфускации по 4 октетам — противоречие устранено); SHA-256 как «hash used for context integrity» (текст не называет алгоритм для NULL); тест построен из той же формулы, что и код, и с реальным TPM не сверен; NULL-подпись — `sigAlg` = `TPM_ALG_NULL` без других полей (Part 2, TPMT_SIGNATURE); непустой пароль для `TPM_RH_NULL` — `TPM_RC_BAD_AUTH`; другие корректные схемы подписи (RSAPSS, ECDAA, ECSCHNORR, HMAC) при NULL-handle — `TPM_RC_SCHEME` (мы их не поддерживаем).
57. Шифрование параметров: `TPM_RC_ATTRIBUTES` (номер сессии) для `decrypt`/`encrypt` у команды без размерного первого параметра (ответа) и для второй сессии с тем же атрибутом (текст даёт правила, не код); списки команд `decrypt`/`encrypt` — выведены из таблиц команд Part 3 (первый параметр — `TPM2B_*`), `TPM2_StartAuthSession` исключена; `TPM_RC_KEY_SIZE` (AES не 128) и `TPM_RC_HASH` (хеш XOR не SHA-256) у `StartAuthSession`, `TPM_RC_MODE` для режима не CFB — по Part 3, 11.1.1; в `sessionValue` `authValue` без хвостовых нулей; атрибуты в ответе сессии повторяют присланные (в том числе `decrypt` и `encrypt`); `sessionValue` для policy-сессии включает `authValue` без `PolicyAuthValue` (Part 1, 19.1); TPM_ALG_XOR в `TPM_CAP_ALGS` с битами hash+symmetric (по колонке типов Table 11).
58. `PolicySecret` с `expiration` ≠ 0 не реализован (`TPM_RC_VALUE`, параметр 4): значения `timeout`, `timeEpoch`, `resetCount` в тексте implementation-specific, ticket без `PolicyTicket` не используется.
59. Шифрование ответа: `sessionValue` берёт `authValue` сущности, как он есть ПОСЛЕ выполнения команды (так же, как HMAC ответа); текст Part 1, 19.1 момент снятия `authValue` для ответа не называет (NOT VERIFIED). Команды, меняющие auth авторизующего handle (`HierarchyChangeAuth`, `NV_ChangeAuth`), параметров ответа не возвращают, а `ObjectChangeAuth` не меняет auth загруженного объекта (меняется только возвращаемый `outPrivate`), поэтому порядок в результате не проявляется; теста нет.
60. Срез 2а (RSA-3072, RSAPSS, OAEP с SHA-384/SHA-512), пометки в `crypto.rs`, `asym.rs`, `object.rs`: подпись RSAPSS делается с солью длиной в дайджест (Part 1, Annex B.7; генерация), а проверка принимает любую допустимую длину соли (разделитель `0x01` ищется после нулевого заполнения, остаток блока считается солью). Это выбор проекта и отклонение от строгого чтения спецификации; текст Annex B.7 недоступен, поэтому сверка с ним остаётся открытой, а поведение подтверждено подписями, сделанными независимым инструментом; подписи, сделанные `openssl` с солью 0, 20 и максимальной (350 октетов для RSA-3072/SHA-256), принимаются (`rsapss_verify_accepts_any_salt_length_but_refuses_corrupted_sig`).
61. `TPM2_RSA_Encrypt` для сообщения длиннее модуля ключа: у нас `TPM_RC_SIZE` (параметр 1), у эталонной реализации `TPM_RC_VALUE`; код по тексту Part 3/4 не сверен.
62. ORDERLY (срез 3): значение 255 у `TPM_PT_ORDERLY_COUNT`, правило «записать в NV при первом и каждом 255-м приращении, при неупорядоченном `Startup` прибавить 255» и ограничение `ORDERLY` типом counter — выбор реализации; по тексту Part 2/3 не сверены (VTPM.md текста об ORDERLY не содержал).
63. PIN_FAIL и PIN_PASS (срез 3): расположение полей, требование `NO_DA` у PIN_FAIL, обнуление `pinCount` при успехе, прирост `passCount`, `TPM_RC_LOCKOUT` у лимита и целая запись 8 октетов — минимум плана среза, по Part 3 (31.3.1, 31.7) и Part 2 (Table 231) не сверены.
64. Нулевые значения означают «не поддерживается/не отслеживается», а не «всегда актуально»: `CLOCK_UPDATE` = 0 (интервал фиксации NV не моделируется). Значения `TPM_PT_CLOCK_UPDATE`, `SPLIT_MAX`, `MODES`, `NV_WRITE_RECOVERY`, `AUDIT_COUNTER_0/1` (все 0), `MAX_OBJECT_CONTEXT`/`MAX_SESSION_CONTEXT` (4114 с среза 7, до него 2066) и `NV_COUNTERS_MAX` (128) и `CONTEXT_GAP_MAX` (0xFFFF, срез 8: окно `contextID` сессий) — по факту реализации; перечень свойств сверён с Part 2 (Table 23, 70 свойств), значения моделируются как описано выше.

- **ML-DSA-65 (срез 7), Part 2 v185 Table 230 и Part 3 v185, 20.1–20.7, 23.3, 18.4.** Описание `allowExternalMu` называет внешний mu значением «512-byte»; принято 64 октета (μ ∈ B^64, FIPS 204, Algorithm 7, строка 6; OpenSSL `mu:1` принимает 64) — вероятная опечатка. Коды отказа без текста спецификации: `TPM_RC_SCHEME` для `SignDigest`/`VerifyDigestSignature` без `allowExternalMu` или с `restricted`, для `Sign` и `VerifySignature` ключом ML-DSA, для `Quote`; `TPM_RC_SIZE` для mu не из 64 октетов и контекста в `SignDigest`; `TPM_RC_HASH` для `nvDigest`; `TPM_RC_ATTRIBUTES` для `allowExternalMu` YES с `restricted`. Спецификация требует «как минимум два» загруженных объекта ML-DSA (Table 2): лимит `MAX_LOADED_MLDSA` снят, объекты ML-DSA делят общие слоты (решение 7, п. 5). Подпись детерминированная (рандомизированный, hedged, вариант с `rnd` из DRBG не используется). Предел буфера последовательности (8192 октета) и `contextBlob` (4096 октетов) — выбор реализации. Хеш билета `TPM_ST_DIGEST_VERIFIED` над mu — `TPM_ALG_NULL`. Биты `TPMA_ALGORITHM` у `TPM_ALG_MLDSA` — наше чтение таблицы 11.

### Отклонения от PTP 1.07 и плана (записаны, не скрыты)

- Состояние на фазу A (устарело): SHA-384 (PTP: `M`, банк PCR) и SHA-512 (`M`) не были реализованы. Теперь SHA-256 и SHA-384 — банки PCR (оба активны по умолчанию), SHA-512 — хеш без банка PCR. SHA-384 и SHA-512 работают в KDFa, HMAC, подписях RSASSA/RSAPSS/ECDSA, как `nameAlg` объектов, NV-индексов и credential, как `authHash` сессий (в том числе salted и привязанных), в политиках, контекстах, иерархиях и snapshot; HASHCHECK-ticket остаётся HMAC-SHA-256 от proof; `GetRandom` отдаёт до 64 октетов, `TPM_PT_MAX_DIGEST` = 64. Реализованы также ECC P-384 и объекты SYMCIPHER, сохранение и восстановление sequence-контекстов. Прежняя запись: план S7-21 считает SHA-384 опциональным, SHA-1 для PCR запрещён PTP 1.07 (Table 3, `N`), что снимает вопрос банка SHA-1 «по S7-30». TCG2 и event log используют оба банка (S7-22).
- `TPM2_PCR_Allocate` (PTP: `M`) в фазе A не была поддержана (отказ `TPM_RC_COMMAND_CODE`); устарело, сейчас принимает до двух селекторов SHA-256/SHA-384 (см. «Measured boot»).
- В S7-22 `TPM_CAP_PCR_PROPERTIES` добавлена для locality 0; поддержанные теги и границы перечислены в [Measured boot](#measured-boot).
- Состояние на фазу A (устарело): `TPM_CAP_TPM_PROPERTIES` перечисляла только свойства реализованных возможностей (PTP 4.2, п. 2 требует все определённые); свойства сессий, NV, контекстов, DA, audit, persistent-объектов и атрибутов иерархий должны были появиться с фазой B. Теперь (ADR-0009, решение 7, п. 3) перечислены все свойства таблицы `TPM_PT` Part 2 v185, см. «Свойства `TPM_PT`» ниже. `TPM_PT_HR_TRANSIENT_MIN` = 3 — это число sequence-слотов.
- `TPM_PT_MAX_COMMAND_SIZE` = `TPM_PT_MAX_RESPONSE_SIZE` = 8192 (размер целого кадра, ADR-0009, решение 4), `TPM_PT_INPUT_BUFFER` = 1024, `TPM_PT_MAX_DIGEST` = 64 (с hash agility, шаги A–B), `TPM_PT_MAX_CAP_BUFFER` = 1024. Расхождение до шага C: `TPM_PT_MAX_DIGEST` = 64, а `TPM2B_DIGEST` в остальных командах (auth, `HashSequenceStart`, `PolicyPCR`, `Sign`/`VerifySignature` и др.) по-прежнему ограничен 32 октетами; единая граница 64 — шаг C.
- Минимальные значения PTP Table 2 для сессий, persistent-объектов, NV (`TPM_PT_HR_*_MIN`, `TPM_PT_NV_*`) в фазе A не заявляются: этих возможностей нет.
- Срез 3: перечислены `NV_COUNTERS_MAX`, `NV_COUNTERS`, `NV_COUNTERS_AVAIL`, `ORDERLY_COUNT`, `CONTEXT_*`, `MAX_OBJECT_CONTEXT`, `MAX_SESSION_CONTEXT`, `LOADED_CURVES`. Со значением 0 как отклонение: `CLOCK_UPDATE`, `SPLIT_MAX`, `MODES`, `NV_WRITE_RECOVERY`, `AUDIT_COUNTER_0/1`. Состояние среза 3 (устарело): `TPM_PT_MEMORY` и `TPM_PT_ALGORITHM_SET` не были перечислены; теперь перечислены, оба равны 0 (ADR-0009, решение 7, п. 3, см. ниже).
- Криптозависимости: обязательство S7-21 выполнено в срезе A S7-23 — HMAC-SHA-256 для DRBG теперь крейт `hmac =0.13.0` (`crypto.rs`; версии не было в офлайн-кеше, получена `cargo fetch`), самописный HMAC удалён, векторы RFC 4231 (случаи 1, 2, 6) и DRBG проходят с прежними значениями; записано в [DEPENDENCIES.md](../policies/DEPENDENCIES.md). `zeroize =1.9.1` (транзитивный по ADR) подключён напрямую для стирания секретов, со срезом A — с feature `alloc` (стирание `Vec<u8>`).
- Срез A: `TPM2_NV_WriteLock` и `TPM2_NV_ReadLock` реализованы сверх списка плана (иначе `WRITELOCKED`/`READLOCKED` недостижимы); в `TPM_CAP_TPM_PROPERTIES` по-прежнему нет свойств контекстов, DA, audit, persistent-объектов и NV-счётчиков; PTP 1.07 Table 12 допускает неподдержку `GLOBALLOCK`, `ORDERLY`, `CLEAR_STCLEAR`, `READ_STCLEAR`: первые три refused (`TPM_RC_ATTRIBUTES`), `READ_STCLEAR` поддержан; `TPM2_PCR_Allocate` по-прежнему отказ.

- Срез C1 S7-23: `ECDH_ZGen` возвращает точку `(x, y)` (Part 3, Table 51), а не одну координату; RSAES-расшифровка — implicit rejection вместо `TPM_RC_VALUE`; feature `ecdh` крейта `p256` не включён (ADR-0009 его перечисляет; для точки он не нужен); `rsa` с feature `hazmat` ради «сырого» RSA (NULL); DA защищает только объекты, NV-индексы и `lockoutAuth` (а не все иерархии: так в тексте Part 1, 17.8.1); значения DA по умолчанию — наш выбор; snapshot v1 не восстанавливается; в `TPM_CAP_TPM_PROPERTIES` по-прежнему нет свойств контекстов, audit, NV-счётчиков; не реализованы `ECDH_KeyGen`, `ObjectChangeAuth`, policy-сессии (срез C2).
- Срез B S7-23: `outPrivate` защищается по формулам Part 1, 20.3–20.5 с AES-128-CFB (`aes`/`cfb-mode`, подключены после ревью; формулы сверены с текстом Part 1 v184 в срезе C1, см. «Фаза B, срез B»); совместимость блобов с другими TPM не проверялась. Primary-ключи выводятся собственным алгоритмом («vendor option», Part 1, 25.6.3). Ключ RSA в sensitive-области хранится как `p ‖ q`. HMAC- и XOR-ключи keyed-hash, `RSA_Encrypt/Decrypt`, `ECDH_ZGen`, `TPM2_HMAC`, `ObjectChangeAuth` не реализованы (`TPM2_HMAC` требует ключ-объект; его нет в списках S7-21/S7-23, решение — S7-30/срез C). Тикеты `Hash`/`SequenceComplete` по-прежнему NULL. `TPM_CAP_ALGS` перечисляет RSA, AES, KEYEDHASH, SHA256, RSASSA, ECDSA, ECC, CFB (SHA-1/SHA-384/ECDH не перечисляются; устарело: теперь перечисляются SHA-384 и SHA-512); добавлен `TPM_CAP_ECC_CURVES` (только NIST P-256). `PCR_Allocate` по-прежнему отказ.

- Срез C2 S7-23: policy-сессии без `PolicySigned`, `PolicyTicket`, `PolicyNV`, `PolicyLocality`, `PolicyPassword` и др. (план требует `PolicyPCR/OR/AuthValue/CommandCode/Secret` «по S7-30» — они есть); `PolicySecret` только с `expiration` 0; контексты sequence-объектов не реализованы; шифрование параметров, EK, NV counters/Extend, `GetTime` не сделаны; `TPM2_HMAC` вместо `TPM2_MAC` (один код команды); для не-Endorsement/Platform ключей аттестации обфусцируются по тексту, порядок битов — наш; `signHandle` `TPM_RH_NULL` не поддержан; при `userWithAuth` CLEAR пароль/HMAC — `TPM_RC_POLICY_FAIL` вместо `TPM_RC_AUTH_UNAVAILABLE` среза B (исправление по Part 3, 5.6, шаг 7).
- `TPM_PT_HR_TRANSIENT_AVAIL` — оценка, не превышающая числа свободных слотов ни одного пула (объекты `MAX_OBJECTS` и sequence `MAX_SEQUENCES`): берётся меньшее из двух. Значение не меньше 1 означает, что загрузится объект любого типа (ключ, sealed data, sequence, ML-DSA). Спецификация допускает занижение. Лимита двух ML-DSA-объектов нет.

Тесты: `cargo test -p od-tpm --offline` (133 теста: 88 фазы A без изменения ожидаемых значений, плюс срез A — unit-тесты `crypto.rs`/`nv.rs`/`marshal.rs` и `src/tests_b.rs`: каждая новая команда — успех, 2–3 ошибки, отказ авторизации (пароль и HMAC), не загруженная сессия; «смена auth — старый не работает» для всех четырёх авторизаций; правила `Startup` для иерархий; независимый вектор сессионного обмена (Python `hmac`/`hashlib`: DRBG, KDFa, cpHash/rpHash, HMAC команды и ответа, unbound и bound-сессия); перечень `TPM_CAP_COMMANDS` (30); прогон искажённых команд срезов A без паники).
Тесты среза B: `cargo test -p od-tpm --offline` — 171 тест (133 прежних, часть ожиданий обновлена: 39 команд, `TPM_CAP_ALGS`, `HR_TRANSIENT_AVAIL`; плюс 3 unit-теста `object.rs` и 35 тестов `src/tests_obj.rs`). Для каждой из 9 команд: успех, ошибка аргумента, отказ авторизации (неверный пароль, нет сессии; HMAC-сессия у `Sign`; для команд без авторизации — отказ сессии `TPM_RC_AUTHSIZE`), объект не найден (`TPM_RC_REFERENCE_H0`/`H1`, `TPM_RC_HANDLE`, `TPM_RC_SEQUENCE`). Сквозные: `CreatePrimary`/`Create` → `Load` → `Sign` → `VerifySignature` для ECC и RSA (верная подпись проходит, испорченные подпись и дайджест — `TPM_RC_SIGNATURE`); `CreatePrimary` детерминирован (тот же TPM, второй TPM с той же энтропией, snapshot → `restore`; другой шаблон, иерархия, seed и `TPM2_Clear` дают другой ключ); `ReadPublic` и ответы `Create` не содержат скаляр, простые числа, `seedValue` и данные sealed-объекта; `Load` отвергает испорченный `outPrivate`, чужой публичный блок и чужого родителя (`TPM_RC_INTEGRITY`), а после `TPM2_Clear` — старый блоб; `EvictControl` — границы диапазонов owner/platform, `TPM_RC_NV_DEFINED`, `TPM_RC_NV_SPACE`, evict, выживание persistent-объекта после `Shutdown`/`_TPM_Init`/`Startup`, уничтожение `Clear`, недоступность при выключенной иерархии; `GetCapability` (`ALGS`, `ECC_CURVES`, `HANDLES`, `COMMANDS` = реализованные 39). Независимые эталоны: RSA-2048 и ECDSA P-256, подписанные OpenSSL 4.1.0 (`genpkey`, `dgst -sha256 -sign`, 2026-11-07), загружаются через `LoadExternal` и проверяются `VerifySignature`, а их корректность подтверждена чистой арифметикой Python (`pow` и аффинная проверка ECDSA); подписи эталонных primary-ключей (ECC и RSA), созданных этим TPM, проверены тем же кодом Python и закреплены тестом `golden_primaries_are_pinned_and_their_signatures_verify_externally`; `TPMT_PUBLIC` проверен байтами, написанными вручную по Part 2, Tables 216, 219; хеши (Name, creation hash, PCR digest) пересчитываются в тестах через `sha2`; 1000+ искажённых команд среза не вызывают панику.
Тесты среза C1: `cargo test -p od-tpm --offline` — 199 тестов (174 прежних минус `snapshot_does_not_carry_hierarchy_auth_or_nv_yet`, плюс 1 unit-тест `da.rs` и 25 тестов `src/tests_c1.rs`; часть ожиданий прежних тестов обновлена: 44 команды, `TPM_CAP_ALGS` (11), `AUTH_FAIL` вместо `BAD_AUTH` для объектов, NV-индексов и `lockoutAuth`, версия snapshot 2); подробный список — «Фаза B, срез C1».
Тесты среза C2: `cargo test -p od-tpm --offline` — 232 теста (было 202: 30 новых — 28 в `src/tests_c2.rs` и 2 unit-теста `context.rs`; ожидания прежних тестов обновлены: 56 команд, `TPM_CAP_ALGS` (12), `TPM_RC_POLICY_FAIL` вместо `TPM_RC_AUTH_UNAVAILABLE` для `userWithAuth` CLEAR, типы сессий и шаблон keyed hash с `sign`); подробный список — «Фаза B, срез C2».
Тесты среза C3: `cargo test -p od-tpm --offline` — 264 теста (было 232: 29 новых в `src/tests_c3.rs` и 3 unit-теста `paramenc.rs`; ожидания прежних тестов обновлены: 60 команд, 13 алгоритмов в `TPM_CAP_ALGS`, счётчики/bits/extend больше не `TPM_RC_ATTRIBUTES` в `DefineSpace`, `symmetric` AES/XOR принимается, snapshot v3 и версии 2 и 4 отвергаются).


- **Свойства `TPM_PT` (ADR-0009, решение 7, п. 3).** `GetCapability(TPM_PT)` возвращает все свойства таблицы `TPM_PT` Part 2 v185 (`PT_FIXED` + 0…20 и 22…49, `PT_VAR` + 0…20; +21 зарезервирован); тест `get_capability_lists_every_tpm_pt_of_part2_v185` сверяет перечень. Значения:
  - `TPM_PT_MEMORY` = 0 (`TPMA_MEMORY`, Table 42, все биты сброшены). Пулы сессий, transient-объектов и sequence раздельны (`sharedRAM` = 0). Persistent-объекты и NV-индексы лежат в отдельных хранилищах (`sharedNV` = 0). Persistent-объект используется на месте, без transient-слота (`objectCopiedToRam` = 0).
  - `TPM_PT_ALGORITHM_SET` = 0: `TPM2_SetAlgorithmSet` не реализована, набор алгоритмов не ограничен.
  - `TPM_PT_FIRMWARE_SVN` и `TPM_PT_FIRMWARE_MAX_SVN` = 0: SVN-ограниченные иерархии (`TPM_RH_SVN_*`) не реализованы, SVN и его будущий максимум равны нулю (требование «не больше UINT16_MAX» выполнено). NOT VERIFIED: нужны ли эти свойства Windows и PTP 1.07; Part 2 v185 их перечисляет.
  - `TPM_PT_ERRATA` (`PT_FIXED` + 3; до v185 — `TPM_PT_DAY_OF_YEAR`) = 0 и `TPM_PT_YEAR` = 0: Part 2 v185, Table 6, задаёт `TPM_SPEC_ERRATA` = 0 и «`TPM_SPEC_YEAR` shall be zero». Прежние значения 79 и 2025 были заглушками по v184. Уровень Errata 1 учитывается точечно (список в разделе «Источники и сверка»), номер errata-документа не заявляется.
  - Нули — фактические значения, а не заглушки. `TPM_PT_SPLIT_MAX` = 0: `TPM2_Commit` вне обязательного набора и не реализована. `TPM_PT_MODES` = 0: FIPS-режим и сертификация не заявляются (решение 3). `TPM_PT_NV_WRITE_RECOVERY` = 0: NV — память процесса и снимок host, задержки восстановления после записи нет. `TPM_PT_AUDIT_COUNTER_0/1` = 0: `TPM2_SetCommandCodeAuditStatus` не реализована, счётчик аудита команд не растёт (аудит сессией работает отдельно).
  - `TPM_PT_CLOCK_UPDATE` = 0 — принятое отклонение: у TPM нет собственной NV, копию `Clock` фиксирует снимок host. S7-33 передаёт S9-27 требование писать снимок не реже нормы Part 1 и публиковать этот интервал вместо 0.
- **Размер proof (Part 1 v185 §11.5, ADR-0009, решение 7, п. 4).** Текст §11.5 — рекомендация (Note, «should»): proof не меньше большего из размера самого большого дайджеста и удвоенного размера самого большого симметричного ключа (здесь 512 бит при SHA-512 и AES-256). Proof этой реализации — 256 бит (`KDFa(SHA-256, …, 256)`). Принято отклонение. Влияние: билеты (HMAC-SHA-256 под proof) и контексты (integrity-HMAC под proof) привязаны к текущему размеру; смена размера сделала бы выданные билеты и сохранённые гостем контексты негодными, а формат контекстов снимком не версионируется (ADR-0009, решение 6, NOT VERIFIED 4). Ключ HMAC в 256 бит даёт стойкость SHA-256 (SP 800-57); рекомендация не обязательна.
- **Генерация ECC-ключей (Part 1 v185 §44.6, ADR-0009, решение 7, п. 4).** §44.6 описывает ключи ECC методом FIPS 186-5, Annex A.2.1 (дополнительные случайные биты: `c` из `length(n) + 64` бит, `d = (c mod (n - 1)) + 1`). `TPM2_Create`, `TPM2_ECDH_KeyGen` и временный ключ `MakeCredential` используют этот метод (`ecc_generate_extra_random_bits`, P-256 и P-384). Вывод Primary остаётся на rejection sampling: способ получения энтропии для Primary — vendor option (Part 1 §25.6.3), а смена метода изменила бы EK и SRK. Ключи, созданные до изменения, не затронуты: загрузка и снимки не зависят от способа генерации. После изменения детерминированные ответы `Create` и все последующие ответы одного потока DRBG другие; golden-тесты `od-tpm` перепривязаны.
- **Внешняя проверка подписей — разовая (итоговое ревью фазы B, 2026-11-21).** Комментарий в `crates/od-tpm/src/tests_sha2_sign.rs` (`sign_digest_rsassa_sha384_matches_openssl`) ссылается на `openssl dgst -sha384 -verify` и на скрипт `verify_vectors.py`. Скрипта в репозитории нет, поэтому внешняя сверка подписей выполнена один раз вне репозитория, а в тестах закреплены только готовые векторы. Регулярной проверки внешней библиотекой нет; повторить сверку по записанной команде `openssl` можно, но в этой правке она не повторялась. Нового кода и скрипта эта запись не добавляет.
