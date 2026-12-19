# Минимальный NVMe-контроллер (S7-16)

**Статус S7-16: принят минимальный профиль.** Реализованы регистры, admin-очереди и Admin-команды, `Read`, `Write`, `Flush` и подключение backend. Фиксированное firmware MMIO использует опрос. Опциональный PCI endpoint использует INTx и пять MSI-X векторов. Драйвер Linux подтвердил чтение RAW и MSI-X для Admin и I/O. [Гостевая проверка](../reports/STAGE_7_REPORT.md#чтение-raw-и-msi-x-в-linux) · [Границы приёмки](../reports/STAGE_7_REPORT.md#границы-приёмки-s7-16).

Код: `crates/od-machine/src/nvme/{mod,controller,queues,admin,io,backend}.rs`, интеграция в плату — `crates/od-machine/src/firmware_board.rs`. Тесты — `nvme/tests.rs`, `nvme/queues.rs` (PRP), `firmware_board.rs` (handoff и `run_boot`).

## 1. Источники и статус сверки

Редакция по плану: NVM Express Base Specification 2.4, NVM Command Set Specification 1.3, NVMe over PCIe Transport Specification 1.4 (ratified 2026-07-31, [VIRTUAL_BOARD.md](VIRTUAL_BOARD.md)).

На 2026-11-18 получены [NVMe Base 2.4](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf) и [PCIe Transport 1.4](https://nvmexpress.org/wp-content/uploads/NVM-Express-NVMe-over-PCIe-Transport-Specification-Revision-1.4-Ratified-2026.07.31.pdf). Figure 31 Base 2.4 требует от I/O controller страницы `0x00`, `0x05` и `0x12`. Их форматы и объявление поддержки в Identify Controller сверены по разделу 9.2. §5.3.4 допускает явное и неявное завершение команд удаляемой SQ. §3.5.1 и §3.8.1 PCIe Transport описывают INTx и BAR; §3.8.4 оставляет MSI-X опциональным в стандарте, а план S7-16 включает MSI-X в объём проекта. Сверка принятых функций отражена в разделах по регистрам, очередям, Identify, Features, журналам и I/O.

Перед включением контроллера спецификация требует допустимые значения `CC.AMS`, `CC.MPS` и `CC.CSS`. Figure 41 связывает допустимые `CC.IOSQES` и `CC.IOCQES` с SQES/CQES в Identify Controller. Таблицы статусов Create I/O CQ и Create I/O SQ относят `Invalid Queue Size` к неинициализированному `CC.IOCQES` и `CC.IOSQES` соответственно. Модель проверяет соответствующее поле при обработке каждой команды. [NVMe Base 2.4, с. 59–60](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=85), [Figure 574](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=554), [Figure 579](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=557), [ISSUE-589](../KNOWN_ISSUES.md#issue-589).

`CAP.CQR` сверено по Figure 36. Бит 16 при значении 1 требует физически непрерывных очередей и PC в Create I/O SQ/CQ. В модели выставлен бит 16, а `queue_geometry` проверяет PC. [NVMe Base 2.4, с. 58](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=84)

При первой сверке 2026-11-07 использовался заголовок Linux `include/linux/nvme.h` (master):

- страница `https://nvmexpress.org/specifications/` открывается, но прямых ссылок на PDF не содержит (загрузка идёт через форму);
- PDF Base 2.4 по угаданным адресам не найден (HTTP 404); в архиве (`nvm-express-specification-archives/`) последняя найденная редакция — Base 2.3 (`NVM-Express-Base-Specification-Revision-2.3-2025.08.01-Ratified.pdf`);
- `WebFetch` для этого PDF отказал (размер больше 10 MiB), индексатор вернул сырые сжатые потоки PDF без текста. NVM Command Set 1.3 и PCIe Transport 1.4 не открывались.

**Сверено с Linux `include/linux/nvme.h` (master, 2026-11-07), не с текстом NVMe Base 2.4:**

- регистры CAP, VS, INTMS, INTMC, CC, CSTS, NSSR, AQA, ASQ, ACQ, doorbells (с `0x1000`);
- биты CC: EN 0, CSS 4, MPS 7, AMS 11, SHN 14, IOSQES 16, IOCQES 20;
- биты CSTS: RDY, CFS, SHST;
- поля CAP: MQES[15:0], TO[31:24], CSS, MPSMIN 48;
- admin-opcode 0x00, 0x01, 0x02, 0x04, 0x05, 0x06, 0x08, 0x09, 0x0A, 0x0C; I/O Flush, Write, Read = 0, 1, 2;
- CNS 0–3;
- FID 0x01, 0x02, 0x04, 0x05, 0x07, 0x08, 0x09, 0x0A, 0x0B;
- LID 0x01–0x03;
- статусы generic 0x01, 0x02, 0x04, 0x0B, 0x0C, 0x13 и command specific 0x100, 0x101, 0x102, 0x105, 0x108, 0x109, 0x10C;
- смещения Identify Controller и Identify Namespace;
- смещения Error log, SMART, Firmware Slot log.

Сверка обязательных Admin-команд, Identify и features для принятого профиля приведена в разделах 7–9. Подробности по остающимся краевым случаям PRP и статусам собраны в разделе 11.

## 2. Размещение и handoff block

- **Окно MMIO:** `[0xFC00_1000, 0xFC00_3000)`, 8 KiB (`NVME_MMIO_BASE`, `NVME_MMIO_BYTES`). Регистры — `0x0000..0x1000`, doorbells — с `0x1000`, шаг 4 байта (`CAP.DSTRD = 0`). Выбранный диапазон лежит в зарезервированном «свободном» участке `[0xFC00_1000, 0xFEC0_0000)` ([FIRMWARE_BOOT.md](FIRMWARE_BOOT.md) 2), сразу за регистрами дисплея, и не меняет число страниц `BOOT_PAGE_TABLES` (тот же блок 2 MiB). После S4-30 окно заменяет BAR0; адрес окна — решение v1, не требование спецификации NVMe.
- **Handoff block.** В v1.0 поля NVMe нет (коды 8–15 зарезервированы). Поэтому устройство добавляется как запись кода 8 и повышает `version_minor` до 1 ([FIRMWARE_BOOT.md](FIRMWARE_BOOT.md) 6.3–6.4): `PRESENT = 1`, MMIO, `base = 0xFC00_1000`, `length = 0x2000`, `gsi = 0xFFFF_FFFF` (нет IRQ), `irq_flags = 0`, `param0 = param1 = 0`; в таблицу регионов добавляется регион `MMIO` с `owner_device = 7`.
- **Включается опционально:** `FirmwareBoardConfig::nvme: Vec<NvmeConfig>`. По умолчанию список пуст: handoff остаётся v1.0 байт в байт (эталон `REFERENCE_HANDOFF_HEX` не менялся), окна нет, `Unmapped`. При одной записи образ обязан объявлять `handoff_minor_max ≥ 1`, иначе загрузка отклоняется (`ImageHeader { field: "handoff_minor_max" }`). Списки с двумя–четырьмя различными конфигурациями проверяются, но сборка платы пока отклоняет их. Прошивка использует единственную запись для подключения драйвера и публикации Block I/O, Disk I/O и GPT-разделов. [Профиль хранения](UEFI_PROFILE.md#хранилище).
- Устройство подключается к шине только когда запись PRESENT; без конфигурации оно не существует и не объявляется.
- **Linux direct boot с `nvme_pci`.** Endpoint `00:04.0` (class `010802`) доступен через ECAM и conf1. 64-битный non-prefetchable BAR0/1 занимает `[0xFC00_4000, 0xFC00_8000)`. MMIO разрешено при MSE и запрограммированном адресе этой апертуры, DMA при BME. Адрес вне апертуры выключает декодирование модели. ACPI публикует окно в `PCI0._CRS` и INTA → GSI 16 в `PCI0._PRT`. Этот режим требует Linux execution profile `X8664V1Stage4AApic` (Linux direct boot); с S7-32 (срез D) его принимает и плата из ROM в едином цикле (`--cpu-loop unified --nvme-pci`), где прошивка находит функцию через ECAM ([FIRMWARE_BOOT.md](FIRMWARE_BOOT.md), код 8); в ветке Windows единого цикла MSI-X доставляется (S7-32, срез V), в ветке Linux прерывания в госте не доставляются ([ISSUE-688](../KNOWN_ISSUES.md#issue-688)). Привязка драйвера, чтение и MSI-X подтверждены в запущенном Linux. [Гостевой прогон](../reports/STAGE_7_REPORT.md#чтение-raw-и-msi-x-в-linux).

### 2.1. Несколько контроллеров S8-20: проект контракта

Архитектурное ревью этого контракта выполнено 2026-12-02 до реализации S8-20. Реализованы парсер и host-построитель handoff v1.20 с проверкой записей и регионов. Сборка платы с несколькими описанными контроллерами требует ROM с поддержкой v1.20. Контракт платы допускает ноль–четыре экземпляра NVMe; один экземпляр сохраняет прежние адреса и побайтный handoff. При двух–четырёх экземплярах выбирается handoff v1.20 ([FIRMWARE_BOOT §6.3–6.4](FIRMWARE_BOOT.md#63-таблица-устройств-запись-48-байт)). Вся группа работает либо в fixed firmware-профиле, либо в PCI-профиле; смешанный профиль не допускается. Каждый экземпляр имеет отдельные controller state, Admin/I/O queues, DMA, namespace backend, reset и interrupt state; namespace ID остаётся 1 внутри своего контроллера. Динамическое добавление во время работы не входит в первый срез.

| Ordinal | Fixed MMIO, polling | PCI BAR0/1, 64-bit non-prefetchable | PCI BDF | INTA → GSI |
|---:|---|---|---|---:|
| 0 | `[0xFC00_1000, 0xFC00_3000)` | `[0xFC00_4000, 0xFC00_8000)` | `00:04.0` | 16 |
| 1 | `[0xFC04_0000, 0xFC04_2000)` | `[0xFC04_0000, 0xFC04_4000)` | `00:08.0` | 20 |
| 2 | `[0xFC04_4000, 0xFC04_6000)` | `[0xFC04_4000, 0xFC04_8000)` | `00:09.0` | 21 |
| 3 | `[0xFC04_8000, 0xFC04_A000)` | `[0xFC04_8000, 0xFC04_C000)` | `00:0A.0` | 22 |

Ordinal 1–3 используют уже отображаемый загрузочными таблицами 2 MiB блок и не пересекают NIC `00:06.0`/`[0xFC02_0000, 0xFC04_0000)`, xHCI `00:05.0`/`[0xFC00_8000, 0xFC00_C000)`, audio `00:07.0`/`[0xFC00_C000, 0xFC01_0000)` или ECAM `[0xFC10_0000, 0xFC20_0000)`. Для fixed-профиля каждая запись handoff типа 8 содержит `PRESENT`, своё окно длиной `0x2000`, `gsi = 0xFFFF_FFFF`, `irq_flags = 0`, `param0 = param1 = 0`. Для PCI-профиля запись содержит `PRESENT`, BAR base, длину `0x4000`, GSI из таблицы, `irq_flags = 0b11`, `param0 = PCI device number`, `param1 = 0`; прошивка сверяет адрес, класс `010802` и BAR каждого BDF до включения MSE/BME. В `PCI0._CRS` публикуется каждое PCI-окно, в `_PRT` — маршрут INTA каждого BDF; остальные PCI-функции сохраняют прежние маршруты.

У каждой PCI-функции собственные пять MSI-X table entries `0..4`, capability offset `0x50`, table `BAR+0x2000`, PBA `BAR+0x3000`. Номера entries локальны контроллеру; APIC message vectors задаёт гостевой драйвер. INTx линии 16/20/21/22 имеют одинаковую level/Remote-IRR/EOI семантику, но независимые состояния. Прошивка публикует Block I/O/Disk I/O и разделы каждого контроллера с отдельным Device Path; ESP допустим на любом ordinal. Конфигурация обязана задавать попарно различные serial, subsystem UUID и namespace UUID среди всех контроллеров; дубликаты отклоняются до запуска. Ordinal 0 сохраняет прежние значения конфигурации, включая явно заданные владельцем; для ordinal 1–3 требуются собственные стабильные идентификаторы, иначе дублирующиеся Identify-данные могут слить устройства в гостевой ОС. Идентификаторы не выводятся из порядка host-файлов. Критерии проверки и ограничения гостевых ОС — [S8-20](../plans/STAGE_8.md#s8-20-добавить-дополнительные-nvme-контроллеры-платы).

### 2.2. Tools media S11-27: проект PCI-only исключения

**Подготовительный срез платы 2026-12-02; product-путь не принят.** [ADR-0032](../decisions/ADR-0032-tools-media-session.md#pci-only-tools-nvme-проект-исключения) предлагает отдельный явно включаемый board-профиль: не больше одного обычного primary NVMe и ровно один дополнительный tools controller. Контракт S8-20 в §2.1, включая запись типа 8 на каждый контроллер и ESP на любом ordinal, сохраняется для handoff-описанных контроллеров. Это исключение не снимает общий production guard: обычный список с несколькими NVMe по-прежнему отклоняется, tools snapshot поступает через отдельный проверенный session-путь. Любой обычный диск сохраняет product-отказ `unsupported_durability`.

Primary при наличии сохраняет `00:04.0`, BAR0/1 `[0xFC00_4000, 0xFC00_8000)`, INTA → GSI 16, свою запись типа 8 и прежнюю boot-семантику. Tools занимает `00:08.0`, class `010802`, BAR0/1 `[0xFC04_0000, 0xFC04_4000)`, INTA → GSI 20, namespace ID 1; MSI-X использует собственные пять entries и страницы BAR+`0x2000`/`0x3000` по §2.1. Этот слот и окно взаимоисключаются с ordinal 1 S8-20: одновременное назначение запрещено до запуска. У обоих контроллеров независимы очереди, DMA, reset и IRQ state; serial, subsystem UUID и namespace UUID tools должны быть стабильными и попарно отличаться от primary. Идентификаторы не выводятся из порядка host-файлов.

Tools — **PCI-only, firmware-unmanaged**: для него нет записи типа 8 и связанного с ней `owner_device`; окно присутствует в карте памяти и таблице регионов как MMIO с `owner_device = 0xFFFF_FFFF`. Число именно handoff-описанных NVMe определяет необходимость v1.20; tools само по себе не повышает minor. Прошивка обязана ограничивать storage-публикацию проверенными записями типа 8: ECAM-перечисление tools служит только ACPI, не создаёт для него Block I/O, Disk I/O, Simple File System или partition handles/Device Path. BootOrder, BootNext, fallback и поиск ESP не получают tools как firmware boot target, даже при наличии ESP/EFI-файлов в образе. Исключение не мешает гостевой ОС после загрузки перечислить PCI и прочитать tools своим NVMe-драйвером.

Первый допустимый execution profile ограничен одним vCPU и Windows unified board с `linux_profile`, PCI ECAM, PCI NVMe и ACPI (включая PM и таблицы). Linux direct, unified-профиль с 8259 и parallel/multi-vCPU явно отклоняются до отдельной реализации и проверки. Указание `linux_profile` обозначает существующий board-профиль APIC/PCI, а не приёмку Linux tools. ACPI-скан должен включить slot 8/class `010802`, BAR-окно и GSI 20 по [FIRMWARE_BOOT §6.3](FIRMWARE_BOOT.md#63-таблица-устройств-запись-48-байт), не дублируя маршрут будущей записи типа 8 S8-20.

Controller policy tools неизменяемо read-only независимо от backend: NSATTR сообщает write protection, Write отвергается, Flush успешен без изменения snapshot; reset не снимает policy. Backend владеет теми же проверенными private owned bytes ненулевого GPT/FAT32 raw-образа размером до 128 МиБ включительно. Переключение в writable, повторное открытие source и hotplug отсутствуют. Плата принимает отдельные owned bytes и identity, но product session и перенос проверенного snapshot ещё не подключены; полноценная проверка отсутствия firmware storage handles для образа с ESP и guest Windows gate отложены. Результаты и ограничения host-проверок — в [ADR-0032](../decisions/ADR-0032-tools-media-session.md#подготовительный-pci-only-board-срез).

### 3.1. Прерывания PCI

С выключенным MSI-X очередь с `IEN = 1` удерживает level/active-low INTA, пока остаются неподтверждённые CQE. На линию влияют PCI Command.INTx Disable и `INTMS/INTMC`. При MSI-X Enable линия INTA снимается на следующей выборке источника. `INTMS/INTMC` управляют только INTA.

MSI-X capability по смещению `0x50` объявляет пять векторов. Таблица из пяти записей по 16 байт расположена с `BAR0 + 0x2000`. PBA расположен с `BAR0 + 0x3000`. Отдельные страницы таблицы и PBA входят в окно PCI. Биты Enable и Function Mask доступны для записи. В каждой табличной записи доступны адрес сообщения, данные и бит Vector Mask. У PBA доступны только чтения. При создании платы все векторы замаскированы, `Enable = Function Mask = 0`, PBA пуст. [PCIe Transport 1.4, §3.8.4](https://nvmexpress.org/wp-content/uploads/NVM-Express-NVMe-over-PCIe-Transport-Specification-Revision-1.4-Ratified-2026.07.31.pdf#page=24).

Admin CQ использует вектор 0, I/O CQ выбирает вектор через `IV` в Create I/O CQ. После успешной записи CQE контроллер формирует событие для соответствующего вектора. Function Mask или Vector Mask удерживают его в PBA. Запись CQ head не очищает PBA. Событие отправляется при снятии обеих масок и наличии BME. `CC.EN` сбрасывает очереди, а состояние MSI-X относится к PCI-функции и сохраняется. Сообщение — в формате xAPIC (Intel SDM Vol. 3A 11.11.1–11.11.2). Адрес: `0xFEE` в битах 31:20, ID назначения в битах 19:12, RH (бит 3) и DM (бит 2) принимаются с S7-32 (срез A); остальные биты адреса и Message Upper Address равны нулю. При DM = 0 назначение — физический xAPIC ID существующего vCPU, при DM = 1 — логическое: Fixed получает каждый vCPU, чей LDR при его DFR совпадает с ID; Lowest Priority получает первый совпавший vCPU (арбитраж не моделируется; [ISSUE-735](../KNOWN_ISSUES.md#issue-735) решена). Данные: вектор в битах 7:0, режим доставки Fixed (`000`) или Lowest Priority (`001`, с S7-32, одна цель) в битах 10:8, edge (бит 15 = 0); бит 14 (level) для edge не учитывается. Зарезервированные биты данных 13:11 и 31:16 не интерпретируются (с S7-32, срез V): `stornvme` пишет в данные вектора Admin `0x4990` — вектор `0x90`, Lowest Priority, бит 14 и бит 11, позиция Destination Mode записи перенаправления I/O APIC. Level trigger (бит 15 = 1), прочие режимы доставки (SMI, NMI, INIT, ExtINT), адрес вне формата, несуществующая цель или отказ LAPIC оставляют флаг PBA установленным. Повторная доставка пробуется при записи конфигурации, записи таблицы и выборке источника PCI IRQ. [PCIe Transport 1.4, §3.5.2](https://nvmexpress.org/wp-content/uploads/NVM-Express-NVMe-over-PCIe-Transport-Specification-Revision-1.4-Ratified-2026.07.31.pdf#page=15), [Intel SDM Vol. 3A, Message Signalled Interrupts](https://cdrdv2-public.intel.com/812386/253668-sdm-vol-3a.pdf).

## 3. Модель обслуживания (DMA)

`BusDevice::read/write` не имеют доступа к RAM гостя. Поэтому запись в doorbell только запоминает новое значение хвоста/головы очереди и выставляет флаг (`NvmeHandle::doorbell_pending()`). Команды извлекаются из SQ, исполняются, а completion записываются в CQ вызовом `NvmeHandle::service(&mut MachineBus, committed_write)` **между квантами гостя**. `LoadedFirmwareBoard::run_boot` делает это: останавливает квант после doorbell-записи, вызывает `service` после каждого кванта и один раз перед началом. Следствия:

- завершение команды видно гостю не сразу после записи в doorbell, а после ближайшего `service`; драйвер, который опрашивает фазовый бит в CQ (прошивка), это допускает; время виртуальной машины между doorbell и completion не моделируется;
- все команды исполняются полностью внутри одного `service`; поэтому `Abort` никогда не находит команду в работе (раздел 7), а AER — единственный вид команды, который остаётся невыполненным;
- DMA разрешён только в RAM (`MemoryRegionKind::Ram`); PRP, указывающий в MMIO (в том числе в окно самого NVMe), ROM, framebuffer или вне карты, — `Data Transfer Error` команды, а не доступ и не паника. Записи в RAM сообщают диапазон в `committed_write`, как любые другие записи гостевой RAM.
- **Проверка doorbell.** Драйвер Linux публикует команды Admin и I/O через doorbells PCI-профиля. В госте получены завершения и проверено чтение RAW. `run_boot_executes_commands_submitted_before_the_guest_starts` отдельно проверяет в firmware-профиле команды, поданные до старта гостя. [Гостевой прогон](../reports/STAGE_7_REPORT.md#чтение-raw-и-msi-x-в-linux).
- Очередь SQ/CQ в не-RAM (ASQ/ACQ, I/O-очереди) обнаруживается при обращении: ошибка чтения SQE или записи CQE переводит контроллер в `CSTS.CFS = 1`; выход — сброс (`CC.EN = 0`).

## 4. Регистры контроллера

Доступ — только `Dword` на 4-байтовых регистрах; 64-битные `CAP`, `ASQ`, `ACQ` — `Qword` по выровненному адресу либо двумя `Dword` (младшая и старшая половины). Другая ширина — `UnsupportedWidth`; невыровненный адрес — `Misaligned`; `Qword` через границу регистров — `CrossesRegister`; запись в регистр только для чтения — `ReadOnly`; запись в `AQA/ASQ/ACQ` при `CC.EN = 1` — `Busy` (значение не меняется). Чтение зарезервированных регистров (`0x18`, `0x20` `NSSR`, `0x38..0x1000`: CMB, boot partition, PMR) даёт 0, запись игнорируется. Значения сверены с Linux `include/linux/nvme.h`, кроме отмеченных NOT VERIFIED в разделе 1.

| Смещение | Регистр | Реализация |
|---|---|---|
| `0x00` | `CAP` (RO, 64) | `MQES = 1023` (1024 записи); `CQR = 1` (только физически непрерывные очереди); `AMS = 0` (только round robin); `TO = 1` (500 мс; `RDY` меняется синхронно); `DSTRD = 0`; `NSSRS = 0`; `CSS`: бит 37 (NVM command set); `MPSMIN = MPSMAX = 0` (страница 4 KiB); `BPS`, `CPS`, `PMRS`, `CMBS`, `NSSS`, `CRMS` = 0. Значение `0x0000_0020_0101_03FF` |
| `0x08` | `VS` (RO) | `0x0002_0000` (2.0.0). Заявлена 2.0.0, а не 2.4.0: набор реализованного (раздел 11) не претендует на более новую редакцию |
| `0x0C` | `INTMS` (RW1S) | Маска pin-based прерываний. Запись 1 ставит бит, чтение возвращает маску. Бит 0 маскирует INTA в PCI-профиле при выключенном MSI-X |
| `0x10` | `INTMC` (RW1C) | Запись 1 снимает бит; чтение возвращает ту же маску |
| `0x14` | `CC` (RW) | Записываемые биты: `EN`, `CSS[6:4]`, `MPS[10:7]`, `AMS[13:11]`, `SHN[15:14]`, `IOSQES[19:16]`, `IOCQES[23:20]`. `CRIME` не реализован. Для включения нужны `CSS = 0`, `MPS = 0` и `AMS = 0`. При создании I/O-очереди поддерживаются `IOSQES = 6` (SQE 64 байта) и `IOCQES = 4` (CQE 16 байт) |
| `0x1C` | `CSTS` (RO) | `RDY` бит 0, `CFS` бит 1, `SHST[3:2]`; `NSSRO`, `PP` = 0 |
| `0x20` | `NSSR` | не реализован (`CAP.NSSRS = 0`), чтение 0, запись игнорируется |
| `0x24` | `AQA` | `ASQS[11:0]` и `ACQS[27:16]`, 0-based; допустимо 2…1024 записей |
| `0x28` | `ASQ` (64) | база admin SQ; биты `[11:0]` читаются как 0 |
| `0x30` | `ACQ` (64) | база admin CQ; биты `[11:0]` читаются как 0 |
| `0x1000+` | doorbells | раздел 5 |

**Включение и сброс.**

- При переходе `CC.EN` 0 → 1 проверяются `CSS/MPS/AMS` и размеры `AQA`. При успехе создаются пустые admin SQ/CQ с записями 64 и 16 байт соответственно, `CSTS = RDY`. При ошибке `CSTS = CFS`, `RDY = 0`, очереди не создаются (поведение при неверных значениях — NOT VERIFIED, раздел 11). Выход из `CFS` — запись `CC.EN = 0`.
- `CC.EN` 1 → 0 — сброс контроллера. Очереди, features, невыполненные AER и записи Error Information очищаются, `CSTS = 0`. Идентификатор последней ошибки и счётчик SMART сохраняются в экземпляре контроллера. [NVMe Base 2.4, §5.2.13.1.2](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=244)
- При `CC.EN = 1` можно записать `SHN` и независимо менять `IOSQES` и `IOCQES`, пока отсутствуют I/O-очереди соответствующего типа. При наличии таких очередей результат изменения поля спецификацией не определён. Модель сохраняет прежнее значение поля до удаления последней очереди этого типа. Запись `SHN = 01b/10b` сразу выставляет `CSTS.SHST = 10b` (shutdown complete).
- Контроллер не «всегда готов»: до `CC.EN = 1` `RDY = 0`, doorbells возвращают `UnsupportedConfiguration`, `service` ничего не делает.

## 5. Doorbells

Doorbell очереди `y`: SQ tail — `0x1000 + 8·y`, CQ head — `0x1000 + 8·y + 4`; `y = 0` — admin; `y = 1..4` — I/O (`MAX_IO_QUEUES = 4`). Только `Dword` (`UnsupportedWidth`), выровненный адрес (`Misaligned`). Чтение — `WriteOnly`. Смещение за doorbell очереди 4 (`≥ 0x1028`) — `UnknownOffset` (чтение и запись). Запись при `RDY = 0` — `UnsupportedConfiguration`. Значение — младшие 16 бит.

- Doorbell несозданной очереди (в пределах `y ≤ 4`): запись принимается, значение не используется; в Error Information log добавляется запись, контроллер отправляет асинхронное событие «Write to Invalid Doorbell Register» (тип 0, info 0, log page 1).
- Значение `≥` размера очереди: запись принимается, значение игнорируется, запись в Error Information log, событие «Invalid Doorbell Write Value» (тип 0, info 1, log page 1).
- Остальные значения обновляют `tail` (SQ) или `head` (CQ) и помечают работу как ожидающую.

## 6. Очереди, команды и completion

- SQE — 64 байта, CQE — 16 байт. Очереди физически непрерывные (`PC = 1`), база выровнена по странице 4 KiB; размер 2…1024 записей. Admin — очередь 0; I/O: до четырёх пар. Идентификаторы SQ и CQ — разные пространства; число очередей по умолчанию 4 (`Set Features / Number of Queues` может уменьшить, пока нет I/O-очередей).
- Команда: `OPC[7:0]`, `FUSE[9:8]`, `PSDT[15:14]`, `CID[31:16]`; `NSID`, `PRP1/PRP2`, `CDW10..13` (`MPTR` и `CDW2/3/14/15` не используются). `FUSE ≠ 0` и `PSDT ≠ 0` (SGL) — `Invalid Field in Command`.
- CQE: `DW0` — команда-специфично; `DW2`: `SQHD[15:0]` (голова SQ после извлечения команды), `SQID[31:16]`; `DW3`: `CID`, фазовый бит `P` (бит 16), `SC[24:17]`, `SCT[27:25]`, `DNR` (бит 31); `CRD`, `M` = 0.
- Фазовый бит: CQ создаётся с `P = 1` и с нулевыми записями гостя; контроллер пишет запись целиком одной операцией и переворачивает `P` при каждом проходе `tail` через конец очереди. CQ считается заполненной, когда остаётся один свободный слот (`tail + 1 == head`): `service` перестаёт извлекать команды из SQ этой CQ, пока гость не сдвинет `head` doorbell'ом; запись не затирается.
- Round robin обслуживает одну команду из каждой готовой SQ за круг, включая Admin SQ. Посещения идут по номеру SQ, порядок команд внутри одной SQ сохраняется. Эффективный burst равен 1 и укладывается в ограничения `Arbitration Burst`. [NVMe Base 2.4, §3.4.4](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=129)
- Ошибки команды — статус NVMe в CQE; `DNR = 1` для всех, кроме `Data Transfer Error` (повтор разрешён) — соглашение v1, NOT VERIFIED.
- **PRP.** Поддержаны `PRP1` со смещением (кратно 4 байтам), `PRP2` как вторая страница или как PRP list (в том числе со смещением внутри страницы), цепочка листов через последний элемент страницы; элементы листа и `PRP2`-страница обязаны быть выровнены по 4 KiB (`PRP Offset Invalid`, SC `0x13`); не более 1024 страниц на команду. Максимум передачи для I/O-команд: `MDTS = 8` (256 страниц, 1 MiB; одна страница PRP list вмещает 512 элементов, цепочка листов для этого размера не нужна). Это значение по умолчанию: тестовый параметр `NvmeConfig::mdts` (1…8; в runner — `boot-firmware --nvme-mdts <n>`) уменьшает предел, чтобы проверить драйверы, которые делят передачи. Значение попадает в байт 77 Identify Controller и ограничивает Read, Write и Get Log Page; вне 1…8 конфигурация отклоняется (`NvmeConfigError::InvalidMdts`). Успешные Read и Write и их сектора доступны хосту через `NvmeHandle::io_counts` (те же счётчики, что Host Read/Write Commands журнала SMART); runner выводит их в отчёт как `nvme_io` (контроллер загрузочного диска, ordinal 0); при нескольких `--disk` каждый дополнительный контроллер имеет свои счётчики, они перечислены по ordinal в `nvme_io_extra`, а `--nvme-mdts` задаёт один предел для всех контроллеров. При `--reset-restarts` каждая загрузка создаёт новый контроллер со своими счётчиками: верхнее поле `nvme_io` отчёта относится к последней загрузке, значения прежних — в `previous_boots[*].nvme_io` (суммы по загрузкам runner не выводит). SGL не поддержан (`SGLS = 0`).
- **Путь передачи данных (2026-12-04, ветка `perf-exp`).** Наблюдаемое поведение не меняется: сегменты, статусы и их порядок — те же, что у обхода PRP list. Меняется только способ:
  - `prp_segments` строит сегменты передачи не больше двух страниц (только `PRP1` или `PRP1` + `PRP2` как вторая страница) без чтения листа (`prp_direct`). Остальные передачи по-прежнему идут через обход листа.
  - Read читает сектора backend прямо в повторно используемый буфер потока (`with_transfer` в `nvme/io.rs`). Буфер выделяется под длину команды и сохраняет ёмкость до 256 KiB; большую ёмкость он возвращает после команды. Затем данные пишутся в RAM гостя по сегментам.
  - Write собирает данные гостя тем же буфером (`read_from_host_into`): размер буфера равен длине передачи, каждый байт перезаписан. Запись при включённом кэше записи без FUA (`write_sectors_cached`) идёт через тот же буфер, что и сквозная (`write_sectors`): backend получает заимствованный срез и копирует данные до возврата (у `PersistentNvmeBackend` — в образ без `fsync`), ссылку на буфер он не сохраняет.
  - Ошибка backend при Read (`Internal Error`) не пишет в RAM гостя ничего, в том числе остатков буфера от прошлой команды.
  - Контракт backend: `read_sectors` заполняет весь переданный буфер или возвращает ошибку. На нём держится повторное использование буфера (содержимое буфера между командами не определено). Его выполняют `InMemoryBackend`, `ReadOnlyBytes`, оба backend RAW-образа в `od-host` (`ReadOnlyNvmeBackend`, `PersistentNvmeBackend`; тест `persistent_nvme::tests::raw_image_reads_fill_the_whole_buffer_or_fail`) и `ToolsDiskSnapshot` (`crates/od-host/src/tools_disk.rs`: пустой буфер, длина не кратная 512 или выход за конец снимка — `OutOfRange`, иначе `copy_from_slice` ровно на длину буфера).
  - Write с неверным элементом листа или страницей вне RAM завершается статусом до вызова backend.
  - Тесты: `prp_segments_and_write_to_host_match_the_list_walk_on_the_whole_grid`, `read_from_host_into_resizes_a_reused_buffer_and_overwrites_every_byte` (`nvme/queues.rs`), `the_transfer_buffer_takes_each_length_and_gives_back_a_large_capacity` (`nvme/io.rs`), `a_failed_backend_read_leaves_the_guest_buffer_untouched_after_a_good_read`, `transfers_of_changing_sizes_return_exactly_their_own_sectors`, `a_read_after_a_longer_one_gets_no_byte_of_it_from_any_backend`, `a_smaller_mdts_limits_every_transfer_and_is_reported`, `a_write_with_a_bad_listed_page_never_reaches_the_backend` (`nvme/tests.rs`).

## 7. Admin-команды (срез A)

Для `Create/Delete I/O SQ/CQ`, `Abort`, `Asynchronous Event Request`, `Identify Controller` и реализованных controller-scoped Features требуется `NSID = 0`, иначе `Invalid Field`. `Error Recovery` остаётся namespace-scoped и применяет отдельную проверку (раздел 9.1); Identify Namespace/List также сохраняют собственные правила раздела 8.

Delete I/O SQ сначала обслуживает команды, уже покрытые текущим SQ tail, и публикует их CQE до успешного CQE удаления. Если связанная CQ не имеет места для completion всех поданных команд, оставшиеся SQ entries implicitly aborted без исполнения и I/O CQE; SQ удаляется успешно. Неподтверждённый CQ-full статус не вводится.

Мандаторные Admin-команды NVMe Base для контроллера ввода-вывода (по знанию авторов; обязательность NOT VERIFIED, сами opcode сверены с Linux `nvme.h`): `Delete I/O SQ`, `Create I/O SQ`, `Get Log Page`, `Delete I/O CQ`, `Create I/O CQ`, `Identify`, `Abort`, `Set Features`, `Get Features`, `Asynchronous Event Request`. Все десять реализованы. Любой другой opcode — `Invalid Command Opcode` (SC `0x01`, DNR), в том числе опциональные команды, которые контроллер не объявляет в `OACS`/`ONCS` (раздел 10).

| Opcode | Команда | Поведение и границы |
|---|---|---|
| `0x00` | Delete I/O SQ | `CDW10[15:0]` = QID. QID 0, больше 4 или не создана — `Invalid Queue Identifier` (SCT 1, SC `0x01`) |
| `0x01` | Create I/O SQ | QID — `1..=NSQA+1`, не занят. `CDW10[31:16]` = QSIZE (0-based), `CDW11`: `PC` (бит 0, обязан быть 1), `CQID[31:16]`. Порядок проверок: QID → CQID (нет такой CQ — `Completion Queue Invalid`, SCT 1, SC `0x00`) → `IOSQES = 6` и размер (2…1024, иначе `Invalid Queue Size`, SC `0x02`) → `PC = 0` или `PRP1` не выровнен по странице (`Invalid Field`). `QPRIO` игнорируется (WRR нет). Область памяти очереди при создании не проверяется |
| `0x02` | Get Log Page | раздел 9 |
| `0x04` | Delete I/O CQ | как Delete SQ; если к CQ привязана SQ — `Invalid Queue Deletion` (SCT 1, SC `0x0C`) |
| `0x05` | Create I/O CQ | QID — `1..=NCQA+1`, не занят. `CDW11` содержит `PC` (обязан быть 1), `IEN` (бит 1), `IV[31:16]`. Порядок проверок — QID → `IOCQES = 4` и размер (2…1024, иначе `Invalid Queue Size`, SC `0x02`) → `PC`/выравнивание → при `IEN = 1` допустимый `IV` (`0` в режиме INTx, `0..=4` при MSI-X, иначе `Invalid Interrupt Vector`, SCT 1, SC `0x08`). Профиль firmware MMIO использует опрос |
| `0x06` | Identify | раздел 8 |
| `0x08` | Abort | `CDW10`: `SQID[15:0]`, `CID[31:16]`. Несуществующая SQ — `Invalid Field`. Иначе успех с `DW0` бит 0 = 1 (команда не прервана): к моменту исполнения `Abort` все ранее извлечённые команды уже завершены (раздел 3). Лимит одновременных `Abort` объявлен `ACL = 3` и не может быть превышен. Прерывать нечего: команд в работе нет |
| `0x09` | Set Features | раздел 9 |
| `0x0A` | Get Features | раздел 9 |
| `0x0C` | Asynchronous Event Request | принимается и остаётся в очереди без completion, пока не произойдёт событие (раздел 9). Одновременно не более 4 (`AERL = 3`); пятый — `Asynchronous Event Request Limit Exceeded` (SCT 1, SC `0x05`). Сброс контроллера отбрасывает невыполненные AER |

Коды статусов (сверены с Linux `include/linux/nvme.h`, не с NVMe Base 2.4): `Invalid Command Opcode 0/0x01`, `Invalid Field in Command 0/0x02`, `Data Transfer Error 0/0x04`, `Invalid Namespace or Format 0/0x0B`, `Command Sequence Error 0/0x0C`, `PRP Offset Invalid 0/0x13`; command specific (SCT 1): `Completion Queue Invalid 0x00`, `Invalid Queue Identifier 0x01`, `Invalid Queue Size 0x02`, `Asynchronous Event Request Limit Exceeded 0x05`, `Invalid Interrupt Vector 0x08`, `Invalid Log Page 0x09`, `Invalid Queue Deletion 0x0C`.

## 8. Identify

Обе формы Identify Controller (`0x01`, `0x06`) требуют `NSID = 0` (`Invalid Field` при ненулевом NSID). Формы `0x05`–`0x07` проверяют `CDW11[31:24]` (CSI). Поддержан NVM (`CSI = 0`), другой CSI даёт `Invalid Field in Command`. [NVMe Base 2.4, §5.2.14](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=362)

`CDW10[7:0]` = CNS; результат — 4096 байт по PRP, остальное содержимое страницы — нули. Поддержаны:

| CNS | Структура | Границы |
|---|---|---|
| `0x00` | Identify Namespace | `NSID = 1`. Другое (0, 2…, `0xFFFF_FFFE`, `0xFFFF_FFFF`) — `Invalid Namespace or Format` |
| `0x01` | Identify Controller | раздел 8.1 |
| `0x02` | Список активных NSID | `[1]` при `NSID < 1`, иначе пустой (нули); `NSID ≥ 0xFFFF_FFFE` — `Invalid Namespace or Format` |
| `0x03` | Список Namespace Identification Descriptor | `NSID = 1`: дескриптор `NIDT = 2` (NGUID, 16 байт), затем `NIDT = 4` (CSI = 0, NVM command set), затем нулевой терминатор |
| `0x05` | NVM I/O Command Set Specific Identify Namespace | `NSID = 1`. Все поля нулевые для LBA без metadata и protection information. Остальные NSID дают `Invalid Namespace or Format` |
| `0x06` | NVM I/O Command Set Specific Identify Controller | Все поля нулевые. Дополнительные лимиты и варианты NVM-команд не объявлены |
| `0x07` | Список активных NSID для NVM | Правила `0x02`, поскольку единственное пространство имён принадлежит NVM |
| `0x08` | I/O Command Set Independent Identify Namespace | `NSID = 1`. Бит `RESCAP.IEKS` установлен согласно версии, типы резерваций не объявлены. `NSTAT.NRDY = 1` при подключённом backend. Остальные NSID дают `Invalid Namespace or Format` |

Остальные CNS (в том числе `0x1C`, NVM Set, secondary controller, allocated namespace list) дают `Invalid Field in Command`. [NVM Command Set 1.3, §4.1.5](https://nvmexpress.org/wp-content/uploads/NVM-Express-NVM-Command-Set-Specification-Revision-1.3-Ratified-2026.07.31.pdf#page=83)

### 8.1. Identify Controller — объявленные значения

Остальные поля — 0 (не поддержано либо значение «не сообщается»).

| Смещение | Поле | Значение | Смысл |
|---|---|---|---|
| 0, 2 | `VID`, `SSVID` | `0xD1A6`, `0x0000` в PCI-профиле | Значения берутся из PCI Configuration Header. Для фиксированного MMIO-профиля без PCI оба поля равны 0. [NVMe Base 2.4, Figure 338](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=366) |
| 4 | `SN` (20) | `NvmeConfig::serial`, по умолчанию `OD-NVME-0001` + пробелы | ASCII `0x20..=0x7E`, дополнено пробелами |
| 24 | `MN` (40) | `Open Desktop Virtual NVMe` + пробелы | |
| 64 | `FR` (8) | `0.1.0` + пробелы | |
| 72 | `RAB` | 0 | burst арбитража 1 |
| 73 | `IEEE` (3) | 0 | OUI проекту не выдан |
| 76 | `CMIC` | 0 | один контроллер, без multi-path/SR-IOV |
| 77 | `MDTS` | 8 | максимум 2^8 страниц = 1 MiB; тестовый параметр `NvmeConfig::mdts` задаёт 1…8 |
| 78 | `CNTLID` | 0 | |
| 80 | `VER` | `0x0002_0000` | совпадает с `VS` |
| 92 | `OAES` | 0 | необязательных асинхронных событий нет |
| 96 | `CTRATT` | 0 | |
| 111 | `CNTRLTYPE` | 1 | I/O controller |
| 256 | `OACS` | 0 | нет Security, Format NVM, Firmware, Namespace Management, Device Self-test и других необязательных Admin-команд |
| 258 | `ACL` | 3 | четыре `Abort` (0-based) |
| 259 | `AERL` | 3 | четыре AER (0-based) |
| 260 | `FRMW` | `0x03` | слот 1 только для чтения; один слот |
| 261 | `LPA` | `0x06` | Поддерживаются расширенный `NUMD`, байтовый `LPO` и Commands Supported and Effects. `MLPS = 0` допускает страницы `0x00` и `0x12` без объявления областей действия команд в `0x05`. SMART доступен для всего контроллера |
| 262 | `ELPE` | 63 | 64 записи Error Information log |
| 263 | `NPSS` | 0 | одно состояние питания |
| 266, 268 | `WCTEMP`, `CCTEMP` | 343, 358 K | пороги предупреждения и критический |
| 280 | `TNVMCAP` (16) | `namespace_sectors · 512` | `UNVMCAP = 0` (нет Namespace Management) |
| 512 | `SQES` | `0x66` | только SQE 64 байта |
| 513 | `CQES` | `0x44` | только CQE 16 байт |
| 516 | `NN` | 1 | |
| 520 | `ONCS` | 0 | необязательных NVM-команд нет: `Read`/`Write`/`Flush` в `ONCS` не объявляются (NOT VERIFIED: какие команды обязательны); Compare, Write Uncorrectable, Dataset Management, Write Zeroes, Verify, Copy — не реализованы |
| 522 | `FUSES` | 0 | fused-операций нет |
| 525 | `VWC` | `0x04` по умолчанию, `0x05` для выбранного RW-диска | Бит `VWCP` объявляет энергозависимый кэш в [диагностическом профиле](#147-диагностический-кэш-записи). `FB = 10b`: `Flush` с `NSID = 0xFFFF_FFFF` даёт `Invalid Namespace or Format`. С `NSID = 1` вызывается `flush` backend |
| 536 | `SGLS` | 0 | SGL не поддержан |
| 768 | `SUBNQN` | `nqn.2014-08.org.nvmexpress:uuid:<UUID>` | UUID из `NvmeConfig::subsystem_uuid`, дополнено нулями |
| 2048 | `PSD0` | `MP = 2500` (25,00 Вт), задержки 0 | описание единственного состояния питания |

### 8.2. Identify Namespace (NSID 1)

`NSZE = NCAP = NUSE = namespace_sectors` (поддержки thin provisioning нет); `NSFEAT = 0`; `NSATTR = 0` (бит 0 «Write Protected» = 1 только у защищённого namespace, раздел 14.6; S8-21); `NLBAF = 0` (один формат LBA); `FLBAS = 0`; `NVMCAP = namespace_sectors · 512`; `NGUID = namespace_uuid`; `EUI64 = 0`; `LBAF0`: `MS = 0`, `LBADS = 9` (512 байт), `RP = 0`. **Решение о 4 KiB LBA:** в v1 формат один, 512 байт; формат 4096 не объявляется (сектор 512 байт — единица `od-storage` и размер, который принимают `stornvme`, прошивка и GPT S7-17). Расширение — отдельное решение до среза B.

## 9. Features и log pages

### 9.1. Features

Controller-scoped FID требуют `NSID = 0`; `Error Recovery (0x05)` проверяет namespace (0, 1 или `0xFFFF_FFFF`).

`CDW10[7:0]` = FID; Get — `CDW10[10:8]` = SEL: поддержаны `0` (текущее) и `1` (значение по умолчанию); `2` (сохранённое) и `3` (возможности) — `Invalid Field`. Set — бит `SV` (31): сохранение не поддержано (`ONCS` бит 4 = 0), `SV = 1` — `Invalid Field`. Features сбрасываются к значениям по умолчанию сбросом контроллера. Неподдержанный FID — `Invalid Field`.

| FID | Feature | Поддержка |
|---|---|---|
| `0x01` | Arbitration | сохраняет `AB`, `LPW/MPW/HPW`; по умолчанию `AB = 7`. Проход round robin выбирает по одной команде на SQ. Приоритеты WRR вне выбранного механизма |
| `0x02` | Power Management | только `PS = 0`, без workload hint; иное — `Invalid Field` |
| `0x04` | Temperature Threshold | Единственный датчик composite (`TMPSEL = 0`). Set с `TMPSEL = 0xF` также применяет порог composite. Over (`THSEL = 0`) по умолчанию 343 K, under (`THSEL = 1`) по умолчанию 0 K. Неподдерживаемый селектор или ненулевой `TMPTHH` даёт `Invalid Field`. Достижение или пересечение порога устанавливает `SMART.TTC` |
| `0x05` | Error Recovery | `TLER[15:0]`, `DULBE` не поддержан (`Invalid Field`); `NSID` — 0, 1 или `0xFFFF_FFFF`, иначе `Invalid Namespace or Format` |
| `0x07` | Number of Queues | Get — текущее число (по умолчанию 4 SQ и 4 CQ, 0-based `3`, `DW0 = NSQA \| NCQA << 16`); Set — `NSQR/NCQR`, значение больше доступного усекается, `0xFFFF` — `Invalid Field`; после создания любой I/O-очереди — `Command Sequence Error` |
| `0x08` | Interrupt Coalescing | `THR/TIME` хранятся, на доставку не влияют |
| `0x09` | Interrupt Vector Configuration | `IV = 0` в режиме INTx, `IV = 0..=4` при MSI-X. Set Features в режиме MSI-X требует I/O CQ с `IEN = 1` и соответствующим вектором. `CD` хранится отдельно для каждого вектора. Get Features возвращает `IV` и `CD` |
| `0x0A` | Write Atomicity Normal | `DN` хранится |
| `0x0B` | Asynchronous Event Configuration | Допустимы биты `[7:0]` SMART/Health critical warning. Бит 1 разрешает событие Temperature Threshold. `OAES = 0` |

`0x06` Volatile Write Cache доступна для [явно выбранного RW-диска](#147-диагностический-кэш-записи). При `VWC.VWCP = 0` она возвращает `Invalid Field`. Тот же статус возвращают `0x03` LBA Range Type, `0x0C` APST, `0x0D…0x0F`, `0x80` Software Progress Marker и остальные неподдержанные поля.

### 9.2. Get Log Page

Команда читает `(NUMD + 1) · 4` байт с байтового смещения `LPO`. `CDW10` содержит `LID[7:0]`, `RAE` (бит 15) и `NUMDL[31:16]`. `CDW11[15:0]` содержит `NUMDU`. `CDW12/CDW13` задают смещение, кратное 4. Для поддерживаемых страниц допустимы `NSID = 0` и `0xFFFF_FFFF`. `CDW14.OT = 1`, смещение больше размера страницы или длина больше `MDTS` дают `Invalid Field`. Для `0x00`, `0x05` и `0x12` ненулевой `UIDX` также даёт `Invalid Field`. Неизвестный `LID` даёт `Invalid Log Page` (SCT 1, SC `0x09`). Контроллер заполняет нулями участок буфера за концом страницы. [ISSUE-066](../KNOWN_ISSUES.md#issue-066-s7-16-nvme-spec-values-not-verified).

| LID | Страница | Содержимое |
|---|---|---|
| `0x00` | Supported Log Pages (1024) | 256 little-endian `u32`, по одному на LID. `LSUPP = 1` для шести страниц в таблице. Индексы записей как `LPO` и параметры `LIDSP` не объявлены |
| `0x01` | Error Information | До 64 записей по 64 байта, новейшая первой. Ошибочный CQE со `M = 1` и запись содержат общий статус. Ошибка параметра указывает байт и бит начала поля SQE в `Parameter Error Location`. Если конкретное поле команды неприменимо, значение нулевое. Ошибка doorbell вне команды даёт `SQID = CID = Parameter Error Location = 0xFFFF`. `LBA Out of Range` указывает первый недопустимый LBA. `NSID` берётся из команды (`0xFFFF_FFFF`, если 0). `Error Count` начинается с 1 и после `u64::MAX` начинается снова. Неиспользованные записи нулевые. [NVMe Base 2.4, Figure 212](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=245) · [NVM Command Set 1.3, Figure 110](https://nvmexpress.org/wp-content/uploads/NVM-Express-NVM-Command-Set-Specification-Revision-1.3-Ratified-2026.07.31.pdf#page=76) |
| `0x02` | SMART / Health Information (512) | `Critical Warning.TTC` определяется порогами FID `0x04`. `Composite Temperature = 300` K; `Available Spare = 100`, `Threshold = 10`; `Percentage Used = 0`; `Data Units Read/Written` (смещения 32/48) — тысячи секторов по 512 байт, с округлением вверх, `Host Read/Write Commands` (64/80) — число успешных `Read`/`Write` с включения питания (срез B; NOT VERIFIED: единицы и округление); `Controller Busy Time` = 0 (нет времени); `Power Cycles = 1`; `Number of Error Information Log Entries` — живой счётчик ошибок; остальное 0. **`Power On Hours`, `Controller Busy Time` = 0, так как у устройства нет источника времени** — разрыв |
| `0x03` | Firmware Slot Information (512) | `AFI = 0x01` (активен слот 1, следующий — нет); `FRS1` = `FR`; слоты 2–7 пусты (нули) |
| `0x05` | Commands Supported and Effects (4096) | 256 little-endian `u32` для Admin с байта 0 и 256 для NVM I/O с байта 1024. `CSUPP = 1` для реализованных команд, `LBCC = 1` для NVM `Write`. Зарезервированный остаток обнулён |
| `0x12` | Feature Identifiers Supported and Effects (1024) | 256 little-endian `u32`, по одному на FID. `FSUPP = 1` для реализованных features. `FSP` указывает namespace для Error Recovery и controller для остальных. Зарезервированные поля обнулены |

Успешное чтение с `RAE = 0` очищает Error event для `0x01` и SMART/Health event для `0x02`. Остальные поддержанные журналы не сбрасывают эти события. Поскольку `CC.CSS = 0`, `CSI` не влияет на эти три страницы. [Base 2.4, Figures 204–211](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=239), [Figures 216–217](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=253), [Figures 270–271](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=302), [NVM Command Set 1.3, Figure 92](https://nvmexpress.org/wp-content/uploads/NVM-Express-NVM-Command-Set-Specification-Revision-1.3-Ratified-2026.07.31.pdf#page=64).

### 9.3. Асинхронные события

- Ошибочные doorbell создают Error event (тип 0, `info` 0 или 1, `LID = 0x01`).
- Переход к разрешённому предупреждению `TTC` создаёт SMART/Health event (тип 1, `info = 1`, `LID = 0x02`). Постоянная composite temperature равна 300 K. Порог можно пересечь изменением настройки; включение уведомления при действующем предупреждении тоже создаёт событие.
- `DW0` completion AER содержит тип, `info << 8` и `LID << 16`. Если AER ещё нет, событие ждёт запроса. Успешное чтение связанного журнала с `RAE = 0` очищает уже доставленное или ожидающее событие. Следующее пересечение порога может создать новое SMART-событие. [NVMe Base 2.4, §5.2.2](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.4-Ratified-2026.07.31.pdf#page=209)

## 10. Что не сделано и почему

| Что | Причина и статус |
|---|---|
| I/O `Read`, `Write`, `Flush` | реализованы в срезе B (раздел 13). Остальные NVM-команды (`Write Zeroes`, `Dataset Management`, `Compare`, `Write Uncorrectable`, `Verify`, `Copy`) — `Invalid Command Opcode`; обязательность и состав набора для заявляемой редакции не сверены (раздел 11) |
| Файловый backend / CoW-образ | `od-machine` содержит только trait `NvmeBackend` и `InMemoryBackend` (раздел 13); подключение `od-storage` — за владельцем машины |
| Namespace Management/Attachment, несколько NS | вне scope S7-16; один NS `NSID = 1`, `OACS` бит 3 = 0 |
| Firmware Image Download/Commit | вне scope; `FRMW` объявляет слот 1 только для чтения |
| Device Self-test, Format NVM, Sanitize, Security Send/Receive, Keep Alive, Directives, Virtualization, Doorbell Buffer Config | вне scope; `Invalid Command Opcode` |
| SGL | вне scope; `PSDT ≠ 0` — `Invalid Field`, `SGLS = 0` |
| Прерывания в профиле firmware MMIO | `gsi = 0xFFFF_FFFF`. Прошивка опрашивает CQ |
| Доставка MSI-X в PCI-профиле | Edge, Fixed или Lowest Priority (с S7-32), физическое или логическое назначение (RH/DM, с S7-32; одна цель), зарезервированные биты данных 13:11 и 31:16 не интерпретируются (S7-32, срез V); раздел 3.1. Linux подтвердил сообщения обоих используемых векторов через `/proc/interrupts` (Fixed, физическое назначение). Windows `stornvme` получает прерывания с данными `0x4990` (S7-32, срез V: очереди ввода-вывода и чтения; [отчёт](../reports/STAGE_7_REPORT.md#срез-v-s7-32-setup-видит-носитель-2026-11-28)). Level trigger и прочие режимы доставки удерживаются в PBA |
| Changed Attached Namespace List, телеметрия | `Invalid Log Page` |
| Время (`Power On Hours`, `Controller Busy Time`, `TO`) | у устройства нет виртуальных часов; `RDY` выставляется синхронно, объявлено `TO = 1` |
| `NSSR` (NVM subsystem reset), `CRIME`, CMB, PMR, boot partitions, WRR | вне реализованного профиля; `CAP` их не объявляет |
| Идентификаторы для поставки | PCI-профиль использует тестовый `VID`, нулевой `SSVID` и нулевой `IEEE`. Тестовый `VID` инициализируется в PCI Configuration Header и отображается в Identify |
| Моделирование времени исполнения команд | команды завершаются в `service`, без виртуальной задержки |

## 11. NOT VERIFIED: места, где расхождение наиболее вероятно

Здесь перечислены оставшиеся вопросы для расширения профиля и более широкой проверки соответствия. Приёмка минимального профиля охватывает команды, регистры и сценарии, указанные в плане S7-16. Подтверждённые результаты описаны в соответствующих разделах и отчёте.

- положение и значения полей `CAP` (`MQES`, `TO`, `CSS` бит 37, `MPSMIN/MPSMAX`) и значение `VS` для заявляемой редакции (2.0.0 против 2.4.0; согласовать с `Identify Controller.VER`);
- битовые поля `CC`, `CSTS`, `AQA` и поведение при недопустимых значениях `CC` (здесь — `CSTS.CFS = 1`, `RDY = 0`) и при записи `AQA/ASQ/ACQ` при `CC.EN = 1` (здесь — `Busy` на шине, без эффекта);
- смещения и размеры остальных полей Identify Controller / Namespace, `FRMW`, `LPA`, `SQES/CQES`, `SUBNQN`, `PSD0`, значение `CNTRLTYPE`. Применимые `CNS 0x00`–`0x03` и `0x05`–`0x08` сверены в Figure 336;
- подробная сверка `SEL` и сохранения feature-значений при расширении выявленных возможностей. Обязательные Admin-команды и features для принятого контроллера перечислены в разделах 7 и 9.1;
- коды статусов и их SCT, особенно `PRP Offset Invalid`, `Invalid Interrupt Vector`, `Invalid Queue Deletion`, порядок проверок при создании очередей, `DNR`;
- применимость прочих расширенных полей Error Information к отдельным ошибкам и сохранение счётчиков через новый экземпляр контроллера. Проверенные поля `Parameter Error Location` и `LBA` описаны в разделе 9.2;
- расширенные правила AER для других типов событий вне текущего профиля. Маскирование и `RAE` для Error и SMART описаны в разделе 9.3;
- ответ `Abort`, когда цель не найдена (`DW0` бит 0 = 1), и поведение при несуществующей SQ;
- реакция на doorbell несозданной очереди и на значение вне диапазона (здесь — запись принимается, событие и запись в журнал, а не ошибка шины);
- правила PRP: допустимое смещение `PRP1` и `PRP2`-листа, цепочка листов.

**Открытые вопросы среза B (для ревью и S7-17):** см. раздел 13.5.

**Открытые вопросы среза A (для ревью и S7-17):**

1. `VS = 2.0.0` (и `Identify Controller.VER`) против 2.4.0.
2. Doorbells проверены в госте в профиле PCI. [Отчёт](../reports/STAGE_7_REPORT.md#чтение-raw-и-msi-x-в-linux).
3. Коды AER info, правила PRP, умолчания features, поведение при ошибках — NOT VERIFIED (раздел 1).

## 12. Проверка

`cargo test -p od-machine --offline` — модуль `nvme` (регистры, ошибки доступа, `CC.EN/RDY/CFS`, Identify побайтно, active NS list, создание/удаление очередей с фазовым битом и заполненной CQ, ошибка создания SQ без CQ, Features, шесть log pages, AER, Abort, неверный doorbell, неподдержанная команда, PRP на границе страницы и со списком) и `firmware_board` (handoff v1.1 с NVMe, окно не отображено без устройства, `run_boot` выполняет заранее поданные команды, проверены ECAM, BAR и PCI-прерывания). Срез B: тесты `nvme/tests.rs` (раздел «I/O») и `nvme/backend.rs`, `nvme/queues.rs` (`read_from_host`): Write → Read через PRP1+PRP2 и PRP list, максимум 1 MiB, Flush, LBA/NSID/NLB/поля/PRP-ошибки, ошибка backend, нет backend, полная CQ, отсутствующая SQ, счётчики SMART. Путь передачи без чтения листа, буфер потока и порядок проверок записи — тесты раздела 6 («Путь передачи данных»). Тесты, зависящие от значений раздела 1, проверяют только то, что объявлено здесь; они не доказывают соответствие спецификации (сверка — с Linux `nvme.h`, раздел 1).

## 13. Срез B: I/O

Код: `nvme/io.rs` (команды), `nvme/backend.rs` (trait и `InMemoryBackend`), `nvme/controller.rs` (`attach_backend`, исполнение команд очереди I/O). I/O-команды берутся из SQ 1…4 тем же циклом `service`, что и admin (раздел 6): порядок, фазовый бит, полная CQ, `SQHD` — без изменений.

### 13.1. Команды

Раскладка `Read` и `Write` сверена с NVM Command Set 1.3. Для условий и DNR отдельных статусов остаются пункты сверки в разделе 13.5. [Формат Read](https://nvmexpress.org/wp-content/uploads/NVM-Express-NVM-Command-Set-Specification-Revision-1.3-Ratified-2026.07.31.pdf#page=49) · [Формат Write](https://nvmexpress.org/wp-content/uploads/NVM-Express-NVM-Command-Set-Specification-Revision-1.3-Ratified-2026.07.31.pdf#page=54)

| Поле | Read / Write |
|---|---|
| `NSID` | только 1 |
| `PRP1`, `PRP2` | данные; правила PRP — раздел 6 |
| `CDW10`, `CDW11` | `SLBA` (младшие, старшие 32 бита) |
| `CDW12[15:0]` | `NLB`, 0-based: 1…2048 секторов (512 байт … 1 MiB, `MDTS = 8`) |
| `CDW12[31:16]` | `FUA` (бит 30) и `LR` (31) допустимы. Контроллер обслуживает команду целиком. При [включённом кэше](#147-диагностический-кэш-записи) `FUA` требует подтверждения записи до завершения команды. Для `Write` `DTYPE` игнорируется при выключенных директивах. Остальные биты должны быть нулевыми |
| `CDW13` | `DSM[7:0]` содержит подсказки, которые контроллер не использует для оптимизации. `AF[3:0]` допустим от 0 до 8 для `Read` и от 0 до 6 для `Write`. Для `Write` `DSPEC[31:16]` игнорируется при выключенных директивах. Остальные биты должны быть нулевыми |
| `CDW14`, `CDW15`, `MPTR` | игнорируются: защиты данных (`PRINFO = 0`) и метаданных (`MS = 0`) нет |

`Flush`: `NSID = 1`; `PRP`, `CDW10..15` игнорируются; на защищённом namespace (раздел 14.6) — успех без обращения к backend. `NSID = 0xFFFF_FFFF` (все пространства имён) не принимается: `Invalid Namespace or Format`.

**Порядок проверок** (первая ошибка — статус команды): opcode (`Invalid Command Opcode`) → `FUSE ≠ 0` или `PSDT ≠ 0` (`Invalid Field`) → `NSID ≠ 1` (`Invalid Namespace or Format`) → backend не подключён (`Namespace Not Ready`) → (Read/Write) недопустимые биты в `CDW12`/`CDW13` или зарезервированное значение `AF` (`Invalid Field`) → `NLB + 1 > 2048` (`Invalid Field`) → `SLBA + NLB + 1 > NSZE` с проверкой переполнения 64 бит (`LBA Out of Range`) → (Write на защищённом namespace, раздел 14.6) `Namespace is Write Protected` → передача.

**Передача.** `Read`: чтение из backend, затем запись в память гостя по PRP. `Write`: сначала весь буфер читается из памяти гостя по PRP, потом пишется в backend; при ошибке PRP диск не меняется. Память гостя — только RAM (раздел 3).

### 13.2. Статусы

| Статус | SCT/SC | DNR | Когда | Источник значения |
|---|---|---|---|---|
| Success | 0/`0x00` | | | |
| Invalid Command Opcode | 0/`0x01` | 1 | неизвестный I/O-opcode | значение `nvme.h`; DNR и условие NOT VERIFIED |
| Invalid Field in Command | 0/`0x02` | 1 | поля выше, `PSDT`, `FUSE`, `NLB` больше `MDTS`, `PRP1` не кратен 4 | значение `nvme.h`; DNR и условие NOT VERIFIED |
| Data Transfer Error | 0/`0x04` | 0 | PRP, список PRP или данные вне RAM | значение `nvme.h`; DNR и условие NOT VERIFIED |
| Invalid Namespace or Format | 0/`0x0B` | 1 | `NSID ≠ 1` | значение `nvme.h`; DNR и условие NOT VERIFIED |
| PRP Offset Invalid | 0/`0x13` | 1 | `PRP2` или элемент списка не выровнен по 4 KiB | значение `nvme.h`; DNR и условие NOT VERIFIED |
| LBA Out of Range | 0/`0x80` | 1 | выход за `NSZE` | значение `nvme.h`; DNR и условие NOT VERIFIED |
| Internal Error | 0/`0x06` | 0 | `BackendError` любого вида при обращении к диску | значение `nvme.h`; DNR и условие NOT VERIFIED (медиа-ошибки SCT 2 `Write Fault`/`Unrecovered Read Error` не используются) |
| Namespace Not Ready | 0/`0x82` | 0 | backend не подключён | значение `nvme.h`; DNR и условие NOT VERIFIED |
| Namespace is Write Protected | 0/`0x20` | 1 | `Write` на namespace, подключённом через `attach_backend_read_only` (раздел 14.6, S8-21) | значение `nvme.h` по памяти; DNR и условие NOT VERIFIED против NVMe Base 2.4 |

Каждая неуспешная команда попадает в Error Information log (раздел 9.2). Паник нет: любая ошибка PRP, диапазона, поля или backend — статус.

### 13.3. Backend и namespace

- `trait NvmeBackend`: `sector_count`, `read_sectors(lba, &mut [u8])`, `write_sectors(lba, &[u8])`, `flush`; буфер — целое число секторов по 512 байт; ошибки — `BackendError` (`OutOfRange`, `Io`, `InvalidSize`), не паника. Контроллер проверяет диапазон сам, но реализация обязана отвергать выход за пределы.
- `InMemoryBackend` (`new(sectors)`, `from_bytes`, `as_bytes`, `flush_count`) — нулевой вектор фиксированного размера для тестов и мини-образов. **Точка интеграции host-файла:** владелец машины реализует `NvmeBackend` над контрактами `od-storage` (`STORAGE_FORMAT.md`) и передаёт его в `NvmeHandle::attach_backend(Box<dyn NvmeBackend + Send>)`; host-контракт Stage 5 описан в §14. Файлового ввода-вывода в `od-machine` нет. Для текущего `VWC.VWCP = 0` Stage 5 выбирает write-through: каждый успешный `write_sectors` имеет durable file-data ack до `Ok(())`. `Flush` остаётся поддержанным и вызывает `NvmeBackend::flush`, в том числе при `VWC.VWCP = 0` (кроме защищённого namespace, раздел 14.6: там backend не вызывается). Это фиксирует политику host-интеграции и не меняет регистры, Identify или команды контроллера, которыми владеет `S7-16`.
- `attach_backend_read_only` (S8-21): то же подключение с признаком защиты от записи, раздел 14.6.
- `attach_backend`: допустим только пока `CC.EN = 0` (`NvmeAttachError::ControllerEnabled`), backend с нулём секторов — `EmptyBackend`. `NSZE = NCAP = NUSE`, `NVMCAP`, `TNVMCAP` становятся `sector_count()` backend и заменяют `NvmeConfig::namespace_sectors`; Identify Namespace/Controller и проверка диапазона используют одно и то же значение. Заменить backend можно только при выключенном контроллере.
- **Решение: устройство существует и без backend.** До `attach_backend` контроллер работает (регистры, admin, Identify с размером из `NvmeConfig`), а любая `Read`/`Write`/`Flush` завершается `Namespace Not Ready` (после проверки NSID). Альтернатива — не создавать устройство без backend — отвергнута: `FirmwareBoardConfig::nvme` и handoff остаются как в срезе A, а владелец машины подключает диск позже.
- **Решение: один формат LBA, 512 байт** (`LBAF0`, `LBADS = 9`). 4 KiB LBA не поддержан и не объявляется (`NLBAF = 0`): 512 байт — единица `od-storage`, GPT S7-17 и размер, который ждут прошивка и `stornvme`.

### 13.4. Что не сделано (срез B)

| Что | Статус |
|---|---|
| LBA 4 KiB, несколько форматов LBA, Format NVM | не поддержаны (решение выше) |
| Команды `Dataset Management`, `Write Zeroes`, `Compare`, `Write Uncorrectable`, `Verify`, `Copy` | `Invalid Command Opcode`. Подсказки DSM в `Read`/`Write` принимаются независимо от `ONCS` |
| `PRINFO`, `STC` (защита данных), метаданные | формат LBA без метаданных и защиты данных. `PRINFO` и `STC` должны быть нулевыми |
| Namespace Management, несколько NS, широковещательный `NSID = 0xFFFF_FFFF` | вне scope; Flush на `0xFFFF_FFFF` отвергается |
| SGL | `PSDT ≠ 0` — `Invalid Field`, `SGLS = 0` |
| Файловый/CoW backend | вне `od-machine` (`od-storage`) |
| Прерывания | Firmware MMIO опрашивает CQ. PCI использует `IEN` для INTx или MSI-X в границах раздела 3.1 |
| PCI-привязка | Opt-in Linux direct boot использует класс `010802`, BAR0/1, INTx и MSI-X. FLR отслеживается отдельно в [ISSUE-591](../KNOWN_ISSUES.md#issue-591) |
| Атомарность записи (`AWUN`/`AWUPF`), `Write Atomicity` | Identify Controller возвращает `AWUN = AWUPF = 0` (поля не заполняются; значение 0 в формате 0-based формально означает атомарность одного логического блока, соответствие реализации — NOT VERIFIED). Многосекторная `Write` может быть записана backend не целиком при отказе; гарантии атомарности для гостя нет, реализация её не проверяет |
| Время исполнения, ограничение скорости | нет |
| I/O без созданной SQ | `Invalid Queue Identifier` невозможна: doorbell несозданной SQ даёт событие среза A (invalid doorbell register); `Invalid Queue Identifier` проверяется на Delete SQ несозданной очереди |

### 13.5. Открытые вопросы среза B (NOT VERIFIED)

1. Значения `LBA Out of Range` (`0x80`), `Namespace Not Ready` (`0x82`), `Internal Error` (`0x06`) сверены с `nvme.h`; `DNR` для них и условия применения — NOT VERIFIED против NVMe Base 2.4; для отказа backend спецификация, вероятно, предписывает медиа-статусы SCT 2.
2. Точный статус для ненулевых полей защиты данных в `Read`/`Write` при формате LBA без метаданных и защиты данных.
3. `Flush` с `NSID = 0` и поведение `Flush` без volatile write cache (`VWC.VWCP = 0`). Отказ для `NSID = 0xFFFF_FFFF` сверён с объявленным `VWC.FB = 10b`.
4. Порядок проверок (`Namespace Not Ready` после `NSID`, до полей), `MDTS`: статус при превышении (`Invalid Field`).
5. Округление `Data Units Read/Written` сверено с Figure 213. `Write Zeroes` и `Dataset Management` — необязательные команды выбранного NVM-профиля. Проверка операционной системы Windows относится к S7-32.
6. `AWUN`/`AWUPF` — NOT VERIFIED, расхождение ОТКРЫТО. `AWUPF = 0` формально объявляет атомарность одного логического блока при сбое питания, тогда как §13.4 говорит, что гарантии атомарности для гостя нет. Feature `Write Atomicity` (FID `0x0A`) принимается и хранится (`admin.rs`, около строк 863 и 942), но на поведение контроллера не влияет. Решение (объявить иное значение или обеспечить атомарность блока в backend) не принято; проверка при потере питания относится к S9-39/ISSUE-055.

## 14. Постоянный backend на стороне host (S5-02)

**Статус:** host contract S5-02 принят; host-side реализация `NvmeBackend` в S5-03 принята после независимого ревью кода и контрактов; проверенный исходный коммит S5-03 — `c20e3d6`. Этот раздел задаёт только host-side prerequisite для S5-03/S5-04. Приёмка минимального S7-16 описана в начале документа. Сквозная проверка guest storage и `Flush` относится к [S9-13](../plans/STAGE_9.md#s9-13-подключить-guest-storage-и-flush); её срез и его границы — [§14.5](#145-сквозной-срез-s9-13-guest-doorbell--persistent-backend). Stage 9 владеет storage format/durability evidence (`STORAGE_FORMAT.md`), snapshots, capacity/explicit-zero/discard ([S9-18](../plans/STAGE_9.md#s9-18-capacity-explicit-zero-и-discard)) и power-loss testing ([S9-39](../plans/STAGE_9.md#s9-39-контролируемые-power-loss-испытания)); этап 5 не дублирует эти области.

### 14.1. Состав и владение

- `od-host` владеет открытием host-файла, единоличным write lock, проверкой его identity и преобразованием host/storage ошибок в `BackendError`. `od-storage` владеет проверяемым файловым API (`CheckedStorage`) и геометрией RAW (`RawImage`). `od-machine` владеет только `NvmeBackend` trait/controller; он не открывает файлы и не зависит от `od-host` или `od-storage`.
- Writable open использует существующий RAW regular file: `HostFileStorage::open_read_write_exclusive(path)` открывает его и немедленно берёт `flock(LOCK_EX | LOCK_NB)` на том же дескрипторе; второй writer получает `WriterBusy`, ожидания нет. Identity `(dev, ino)` проверяется после lock и до мутаций. Host open, lock, identity, длина/геометрия или durability-capability failure прекращают подготовку persistent VM до старта гостя; не подменять диск `InMemoryBackend` и не продолжать как будто он постоянный.
- Образ имеет тип `RawImage<HostFileStorage>`: `RawImage` хранит внутри `CheckedStorage<HostFileStorage>`, RAW не имеет header, а размер логического пространства равен размеру файла. `sector_count = logical_size / 512`; host adapter проверяет целые 512-byte сектора и checked LBA→byte arithmetic. Прочитанный `RawImage`/`CheckedStorage` не принимает файловый формат с заголовком.
- `HostFileStorage::open_read_only` не даёт lease и не защищает чтение от параллельного writer. Инструмент, которому нужно согласованное чтение, использует `ReadLease::open(path)` (`flock(LOCK_SH | LOCK_NB)`); shared lease несовместим с writable guest backend и остаётся отдельным reader path.

### 14.2. Write-through и durable completion

- При объявленном контроллером `VWC.VWCP = 0` каждая NVMe `Write` должна пройти: host adapter принимает полный backend buffer → проверяет диапазон/512-byte alignment → пишет его в `RawImage` → получает file-data durable acknowledgement из `CheckedStorage::flush_file_durable` → только затем возвращает `Ok(())` из `write_sectors`. Запись без успешного ack всегда возвращает ошибку; `RawImage::write_at` само означает только write completion и durability не подтверждает.
- Существующая композиция для S5-03: `RawImage::write_aligned` пишет через внутренний `CheckedStorage`; `RawImage::into_storage(self)` передаёт это checked-значение для `flush_file_durable()`. После успешного `DurableAck` host adapter заново создаёт RAW view через `RawImage::reopen_read_write_checked` на том же `CheckedStorage`, с неизменным logical size и block size 512. Этот narrow API сохраняет исходный writer lock и sticky state; при size/geometry validation error он возвращает тот же `CheckedStorage` вместе с `RawError`, чтобы terminal adapter мог удержать owner и не выпустить `LOCK_EX`. Не извлекать backend, не строить новый `CheckedStorage` и не сбрасывать sticky reconcile state при повторной обёртке. Повторное создание RAW view допускается только после успешного `DurableAck`. Если file flush после записи вернул `UnsupportedDurability` (включая `ENOTSUP`) или другую ошибку, операция не получает success, adapter переходит в terminal failed state, а host lifecycle помечает RAW backing quarantined; это не on-disk marker и не разрешает повторный path open. При недетерминированной ошибке `CheckedStorage` остаётся в sticky `ReconcileRequired`. Файл можно использовать снова только после отдельно определённой inspection/reconcile procedure, которая устанавливает состояние затронутых данных; такая процедура для RAW здесь не задаётся, и обычное повторное открытие recovery не является.
- `NvmeBackend::flush` всегда вызывает `CheckedStorage::flush_file_durable` и возвращает success только при `DurableAck`, даже при `VWC.VWCP = 0` или отсутствии ранее видимых writes. Отдельная guest `Flush` не является заменой per-Write barrier при `VWC.VWCP = 0`.
- `HostFileStorage` объявляет file durability только для writer с lock на macOS; там вызов `flush_file_durable` использует `fcntl(F_FULLFSYNC)` на этом дескрипторе. На не-macOS durability не объявляется, поэтому такая конфигурация не может присоединить persistent backend с `VWC.VWCP = 0`. Реальное поведение выбранного носителя и end-to-end `F_FULLFSYNC` не подтверждены испытаниями.
- Код отдельно классифицирует errno `ENOTSUP` как `UnsupportedDurability`, но это защитное предположение: источник не подтверждает этот errno для `F_FULLFSYNC`, фактическое появление ветки не проверено. Если capability/refusal известна до attach (`file_durability = false` либо explicit `UnsupportedDurability` при preflight до guest mutation), persistent VM не запускается: CQE нет, RAW не менялся гостем и не помещается в quarantine. Runtime NVMe `Flush` после attach всегда завершается CQE; explicit `UnsupportedDurability` до любой guest Write/mutation отображается в `Internal Error`, переводит adapter в terminal failed state для этой VM (новые Write/Flush запрещены), но RAW остаётся неизменным и не помещается в quarantine. Если explicit refusal или другая flush ошибка случилась после guest Write/mutation, file-data ack отсутствует, операция неуспешна, adapter terminally fails, RAW помечается host lifecycle как quarantined: возможные bytes нельзя считать сохранёнными, обычное переоткрытие не разрешено. Любой non-explicit flush failure до или после guest writes переводит `CheckedStorage` в sticky `ReconcileRequired`; runtime команда получает `Internal Error`, preflight прерывает запуск без CQE, а RAW остаётся недоступен до отдельной inspection/reconcile. Любой Write error, который мог оставить partial bytes, также переводит adapter в terminal failed state и помещает RAW в quarantine.
- Durability здесь касается только file contents. Namespace durability для create/rename/directory entry отсутствует (`flush_namespace_durable` → `unsupported`); создание или перемещение image не получает гарантию сохранения имени. Никакая из этих границ не заявляет сохранность при потере питания, kernel panic или отказе накопителя; эти испытания и claims принадлежат Stage 9/S9-39 ([STORAGE_FORMAT.md §7](STORAGE_FORMAT.md#7-host-durability-api--статус-частично-реализовано-не-подтверждено-испытаниями)).

### 14.3. Host failure → guest completion

| Событие | Host adapter | NVMe command result |
|---|---|---|
| Writer open/lock/identity/RAW geometry, `file_durability = false` либо explicit `UnsupportedDurability` обнаружен в preflight до attach/start | Ошибка подготовки persistent VM; не начинать guest execution и не подключать volatile substitute. Нет guest write; explicit refusal до mutation не quarantine image. | Нет CQE: backend ещё не подключён. Если тестовый/controller path намеренно работает без backend, существующая политика возвращает `Namespace Not Ready` (`SCT=0, SC=0x82`) на Read/Write/Flush. |
| Indeterminate file-flush failure во время preflight (не explicit UnsupportedDurability) | `CheckedStorage` становится sticky `ReconcileRequired`; abort startup и host-side quarantine. Ни guest bytes, ни CQE. | Нет CQE: команда не запускалась; ordinary reopen не разрешает image reuse. |
| Host Read failure после attach | Свернуть detail к `BackendError::Io`; не изменяет disk contents. | `Internal Error` (`SCT=0, SC=0x06, DNR=0`) по текущему generic mapping §13.2. |
| Runtime `Flush` error после attach, до любой guest Write/mutation | Свернуть detail к `BackendError::Io`; terminal failed adapter на эту VM, новые Write/Flush запрещены. Явный `UnsupportedDurability` не изменил RAW и сам по себе не quarantine; любой иной/indeterminate flush failure сохраняет sticky `ReconcileRequired` и quarantine. | CQE `Internal Error` (`SCT=0, SC=0x06, DNR=0`) для команды Flush — текущий generic mapping §13.2. |
| Host Write operation failure, который мог оставить partial bytes, либо file-flush failure после любой guest Write/mutation (включая `ENOTSUP`) | Свернуть detail к `BackendError::Io`; `write_sectors` не ack-ает без `DurableAck`. Terminal failed state + host-side quarantine; при indeterminate flush сохраняется sticky `ReconcileRequired`. | CQE `Internal Error` (`SCT=0, SC=0x06, DNR=0`) для Write/Flush — текущий generic mapping §13.2. Точная DNR/status-условность не сверена с NVMe Base 2.4; это документирует текущий controller contract, а не самостоятельное заявление о стандарте. |
| Host adapter получает некорректный sector range/length или `RawError::OutOfRange` | `BackendError::OutOfRange`; по текущему `NvmeBackend` contract это defense-in-depth, так как controller проверяет `SLBA/NLB/NSZE` до вызова backend | LBA-ошибка, обнаруженная самим controller — `LBA Out of Range` (`0/0x80`). Неожиданный `BackendError::OutOfRange` из backend идёт по общей ветке backend failure → `Internal Error` (`0/0x06`) согласно текущему §13.2. |
| Guest PRP или data transfer вне RAM | Обрабатывается до/при DMA стороне контроллера | Существующий `Data Transfer Error` (`SCT=0, SC=0x04`); это не код для host file failures. |
| Guest LBA выходит за `NSZE` до обращения к backend | Контроллер отвергает запрос до host I/O | Существующий `LBA Out of Range` (`SCT=0, SC=0x80`). Если сам backend неожиданно возвращает `BackendError::OutOfRange` после контроллерской проверки, текущая общая ветка backend errors всё равно даёт `Internal Error`; host error не меняет NVMe controller policy. |

Каждая runtime ошибка уходит гостю как CQE status; panic процесса, unwinding через boundary или ложный success запрещены. Значения и DNR остаются в области текущих оговорок §13.1–13.2; для отдельного media error (`Write Fault`/`Unrecovered Read Error`) источника или реализации нет, поэтому S5-02 их не выдумывает.

**Текущее evidence mapping:** [`nvme/io.rs`](../../crates/od-machine/src/nvme/io.rs) `check_common` возвращает `Namespace Not Ready` при отсутствующем backend, `check_transfer` возвращает `LBA Out of Range` до вызова backend, а Read/Write/Flush преобразуют любой backend `Err(_)` в `Status::INTERNAL_ERROR`; PRP/DMA status возвращается отдельным transfer path. Тесты [`nvme/tests.rs`](../../crates/od-machine/src/nvme/tests.rs) проверяют `BackendError::Io` → `(0, 0x06)`, отсутствующий backend → `(0, 0x82)` и guest transfer/range failures. Это evidence текущей реализации; статусные условия и DNR не сверены с NVMe Base 2.4 (§13.1–13.2).

### 14.4. Формат и границы

- S5-03/S5-04 используют один RAW image. CoW-format, snapshot metadata/chain, recovery и alternate disk formats не входят в Stage 5 host adapter; они остаются в Stage 9 (`STORAGE_FORMAT.md`, S9-08…22). Capacity/explicit-zero/discard остаются [S9-18](../plans/STAGE_9.md#s9-18-capacity-explicit-zero-и-discard), guest-level storage/flush acceptance — [S9-13](../plans/STAGE_9.md#s9-13-подключить-guest-storage-и-flush), controlled power-loss tests — [S9-39](../plans/STAGE_9.md#s9-39-контролируемые-power-loss-испытания). Stage 5 не копирует эти правила в NVMe layer.
- `NvmeHandle::attach_backend` вызывается только при `CC.EN = 0`; Attach при включённом контроллере остаётся `ControllerEnabled`. До старта гостевого исполнения host adapter проверяет nonzero 512-byte geometry, секторную ёмкость и file-durability capability. Контракт не меняет `VWC`, Identify Namespace/Controller, командный набор, LBA format или error status table, принадлежащие `S7-16`.
- `VWC.VWCP = 0` и per-Write ack не гарантируют atomicity многосекторной записи, guest filesystem consistency, namespace persistence или power-loss recovery. Indeterminate flush error либо любой failure после возможной guest mutation переводит backend в terminal failed state и RAW в quarantine до отдельно определённой inspection/reconcile; normal reopen или retry не доказывает, какие bytes durable. Explicit `UnsupportedDurability` до guest mutation тоже terminally fails adapter, но RAW остаётся unchanged и не quarantined. Это согласуется с неизвестным durability scope [ISSUE-055](../KNOWN_ISSUES.md#issue-055-s9-host-durability-guarantee-unconfirmed). Отдельная строка `S9-13` проверяет сквозной guest-storage/flush contract; S5-02/S5-03 описывают и реализуют только host-side prerequisite.

### 14.5. Сквозной срез S9-13: guest doorbell → persistent backend

**Статус (2026-11-20): срез реализован и проверен, gate guest-level остаётся ОТКРЫТЫМ.** Тесты — `crates/od-host/src/paged_host_loop/tests/s9_13.rs` (только macOS/aarch64, как остальные тесты JIT host loop); тестовый хелпер — `s9_13_support` в `crates/od-host/src/persistent_nvme.rs` (`Send`-хранилище со счётчиками и отказом n-го `flush_file_durable` под настоящим `PersistentStorage`: `FaultBackend` из `od-storage` основан на `Rc` и не может быть подключён к контроллеру).

**Что в срезе настоящее.** Гостевой машинный код (включение Local APIC, store в doorbell через гостевые таблицы страниц, `HLT`, IDT с обработчиками, считающими прерывания и подтверждающими EOI), контроллер с DMA/PRP, запись CQE и MSI-X, производственный автомат durable-записи/flush (`PersistentNvmeBackend` на файле; `PersistentStorage` на тестовом хранилище).

**Чего в срезе нет.** Гостевого NVMe-драйвера нет. Admin-очереди (Create I/O CQ/SQ), SQE, PRP-буферы и запись таблицы MSI-X подготавливает хост-тест; гость только включает LAPIC и звонит в doorbell. Поэтому условие «guest-visible completion с документированной durability» из S9-13 проверено на уровне контроллера и host loop, но не доказано гостевым драйвером или ОС. Сценарий (c) ниже управляется doorbell-записью хоста, а не гостем, и это указано в тесте.

**Сценарии (все выполнены, 3 теста, `cargo test -p od-host --offline --lib s9_13`).**

| Сценарий | Что проверено |
|---|---|
| (a) `s9_13_guest_doorbells_on_three_queues_persist_writes_and_flush` | Гость звонит в doorbell трёх очередей: `Write` A (2 сектора, PRP1 = последний сектор страницы + PRP2), `Write` B (2 сектора за PRP1), `Flush`. На каждую команду ровно один CQE (во втором слоте CQ пусто, SQHD/SQID/CID/phase/status 0) и один запуск обработчика прерывания гостя (счётчики 1/1/1, `irqs_delivered = 3`; см. ограничение счёта прерываний ниже). Порядок на backend: Write A, Write B, Flush. После drop машины (снимается writer lock) `PersistentNvmeBackend::open` читает файл побайтно ожидаемым |
| (b) `s9_13_failed_durable_flush_gives_the_guest_internal_error_and_quarantines_raw` | Отказ первого `flush_file_durable` после `Write`: гость получает SCT 0 / SC `0x06` / DNR 0 для этой `Write`, для следующей `Write` и для `Flush`; по одному CQE и одному запуску обработчика на команду. Адаптер terminal и quarantined; в хранилище была одна запись и один flush (`write_calls`, `flush_calls`), повторных обращений к хранилищу нет. Неизменность durable-байтов в тесте — свойство скриптованной фикстуры (отказ происходит до того, как flush что-либо сделал durable), а не независимая проверка |
| (c) `s9_13_write_cqe_follows_the_backend_write_and_flush_runs_one_durable_flush` | Обёртка пишет порядок событий backend и диапазонов, которые контроллер сообщает как записи в память гостя: `WriteEnter` → `WriteReturn` (после него уже один durable flush) → запись CQE → `FlushEnter` → `FlushReturn` (ровно один дополнительный durable flush, всего 2) → запись CQE. CQE `Write` не публикуется до возврата `write_sectors` |

**Ограничение счёта прерываний.** У каждой очереди свой вектор и свой счётчик обработчика. Тест проверяет: один запуск обработчика на команду, отсутствие пропущенного прерывания и отсутствие лишней доставки после обработки. Утверждение «контроллер выдал ровно один MSI на команду» тест не доказывает: повторный MSI того же вектора до доставки сливается в IRR Local APIC и не отличается от одного. Счётчик MSI на стороне контроллера не добавлялся.

**Документированная durability CQE.** При `VWC.VWCP = 0` успешный CQE `Write` означает: backend вернул `Ok` из `write_sectors`, то есть получен `DurableAck` на file data (§14.2; на macOS — `F_FULLFSYNC`, сам вызов не проверен испытаниями носителя, ISSUE-055). Успешный CQE `Flush` означает успешный отдельный `flush_file_durable`. CQE с ошибкой (`Internal Error`) не означает ни сохранённых, ни потерянных байтов: адаптер terminal, RAW quarantined до отдельной процедуры inspection/reconcile. Прерывание вектора очереди публикуется для любого CQE, в том числе с ошибкой (проверено по запуску обработчика, см. ограничение выше).

**Не проверено и границы.**

- Реальный гостевой NVMe-драйвер (Linux/Windows) поверх persistent backend и guest filesystem consistency.
- Per-Write ack `F_FULLFSYNC` на реальном файле не считался (подсчёт вызовов выполнен на тестовом хранилище под тем же `PersistentStorage`, а не на `HostFileStorage`).
- Power loss, потеря питания и поведение носителя (S9-39, ISSUE-055); namespace durability; атомарность многосекторной `Write` (`AWUN/AWUPF`, §13.4); FUA/barrier как отдельное свойство не отличается от обычной `Write` при write-through.
- Порядок завершения при одновременно поданных командах разных очередей не проверялся: тесты подают doorbell по одному, порядок между очередями определяется round robin (§6).
- Фикстура `s9_13.rs` намеренно копирует часть вспомогательного кода `s6_42c.rs` (его функции приватны): вынос общей фикстуры — открытый пункт (ссылка на отчёт этапа удалена: в отчёте его нет).

### 14.6. Диск только для чтения (S8-21)

Статус: **реализовано в коде, поведение гостевых драйверов не проверено (NOT VERIFIED).** `od-runner boot-firmware --disk <path>,ro` подключает файл только для чтения, а namespace объявляет защищённым от записи. Значения NSATTR (байт 99, бит 0) и статуса (SC `0x20`, generic) взяты по памяти исполнителя (Linux `nvme.h`: `NVME_NS_ATTR_RO`, `NVME_SC_NS_WRITE_PROTECTED`); в этой работе источники не открывались, по тексту NVMe Base 2.4 они **не сверены**, поведение Windows Setup и `stornvme` на защищённый namespace не проверялось.

**Почему не `Internal Error`.** Без признака защиты каждая запись в файл, открытый только для чтения, завершилась бы `Internal Error` (0/`0x06`, DNR = 0; раздел 13.2) — повторяемой ошибкой носителя вместо признака «диск защищён от записи». Гость, по-видимому, не отличил бы её от сбоя устройства (NOT VERIFIED), поэтому такой вариант не принят.

**Что делает контроллер (`crates/od-machine/src/nvme`).**

- `NvmeHandle::attach_backend_read_only(backend)` — то же, что `attach_backend`, с признаком защиты (допустим только при `CC.EN = 0`). Признак задаёт host при подключении, а не гость, и принадлежит подключению: следующий `attach_backend` снимает его; сброс контроллера (`CC.EN` 1 → 0) его сохраняет. Set Features `Namespace Write Protection` (FID `0x84`) по-прежнему не поддержан (`Invalid Field`, раздел 9.1), так что гость признак изменить не может.
- Identify Namespace: `NSATTR` (байт 99) бит 0 «Write Protected» = 1; остальные поля не меняются.
- `Write` на защищённом namespace завершается статусом «Namespace is Write Protected» (SCT 0, SC `0x20`, DNR = 1; раздел 13.2). Проверка стоит после проверок `NSID`, backend, полей, `NLB` и `LBA Out of Range` (они сохраняют старшинство, раздел 13.1) и **до** чтения буфера гостя по PRP: память гостя и backend не затрагиваются ни при каком содержимом команды (FUA и `DSM` ничего не меняют).
- `Read` проходит как обычно. `Flush` — успех без обращения к backend (на защищённом диске нечего сбрасывать).
- Write Zeroes, Dataset Management и другие команды записи контроллер не объявляет (`ONCS = 0`), они остаются `Invalid Command Opcode`; при их появлении они обязаны получить тот же статус.

**UEFI.** Драйвер читает бит 0 `NSATTR` из Identify Namespace и отклоняет остальные установленные биты как неподдержанные текущим профилем устройства. Для всего диска и каждого раздела `BlockMedia.ReadOnly` отражает этот бит. Допустимая ненулевая запись через Block I/O или Disk I/O на защищённый носитель возвращает `EFI_WRITE_PROTECTED` до обращения к буферу или контроллеру; проверки наличия и идентификатора носителя, а для Block I/O — кратности размера и переполнения адресации, выполняются раньше. Запрос нулевого размера успешен. Защита host-контроллера остаётся независимой. Локальные unit-тесты проверяют признак, отказ записи и порядок указанных проверок; сквозная проверка UEFI с настоящим NVMe и проверка чтения/Flush в этом сценарии ещё не выполнены. [UEFI 2.11 §13.9.4](https://uefi.org/specs/UEFI/2.11/13_Protocols_Media_Access.html#efi-block-io-protocol-writeblocks) задаёт приоритет `EFI_NO_MEDIA`/`EFI_MEDIA_CHANGED` перед проверками диапазона и размера, но не определяет полный порядок всех возможных статусов.

**Host (`crates/od-host/src/persistent_nvme.rs`).** `attach_read_only_nvme(handle, path)` открывает существующий регулярный файл без доступа на запись и берёт общую блокировку `flock(LOCK_SH)` (`ReadLease` из `storage_io`). Это строже предложения исходной версии раздела (`HostFileStorage::open_read_only` без блокировки): живой писатель с `LOCK_EX` даёт отказ (`LeaseBusy`, runner — exit 3), пока ro-диск открыт, писатель не может заблокировать файл, несколько ro-прогонов одного файла совместимы. Блокировка рекомендательная: процесс, который её не берёт, по-прежнему может изменить файл — это ответственность оператора. Размер образа — ненулевое целое число 512-байтных секторов. Файл не копируется в память: чтение секторов — `pread`. `PersistentNvmeBackend` (с `file_durability` и `LOCK_EX`) для ro не используется; `ReadOnlyNvmeBackend::write_sectors` отказывает (`BackendError::Io`), `flush` успешен.

**Проверено.** Тесты `od-machine` (`nvme::tests::write_protected_*`, `a_protected_namespace_*`, `write_to_a_protected_*`, `write_protection_survives_*`): NSATTR, статус и DNR, отказ до PRP (PRP вне RAM всё равно даёт 0/`0x20`), диск не изменился, Read и Flush, порядок проверок, сохранение признака после сброса и снятие новым `attach_backend`; `od-host` (`read_only_backend_*`): чтение, отказ записи, SHA/байты файла, общие читатели и исключение писателя; runner (`read_only_disk_refuses_guest_writes_and_leaves_the_file_unchanged`, `firmware_boot_cli::read_only_disk_is_attached_and_the_file_stays_unchanged`): запись гостя через MMIO отклоняется статусом `0x20` с DNR, SHA-256 файла до и после совпадают. Что **не** проверено: поведение Windows Setup и `stornvme`, сквозной сценарий UEFI с защищённым namespace и значения `NSATTR`/SC/DNR по тексту NVMe Base 2.4.

### 14.7. Диагностический кэш записи

`boot-firmware --disk-write-cache <path>` включает профиль для указанного записываемого RAW-образа. Аргумент можно повторить до четырёх раз с разными путями. Каждый путь должен совпадать ровно с одним подключённым диском с правом записи. WinPE launcher `launch-install --write-cache` передаёт в этот параметр путь целевого диска. Штатный профиль файловых дисков описан в §14.2.

**Обязательная политика установленной Windows.** [По прямому решению владельца](../decisions/ADR-0034-windows-install-from-iso-route.md#политика-дисков) при запуске установленной Windows план включает этот профиль по умолчанию на системном диске и на всех дополнительных NVMe. Менять политику можно только по прямому указанию владельца проекта. Поведение гостевых команд управления кэшем сохраняется. Флаг `--fast-storage` применяется при установке отдельно.

- Identify Controller объявляет `VWC.VWCP = 1`, а Get/Set Features `0x06` отражает и меняет `WCE`. Значение по умолчанию для этого подключения — enabled.
- Обычная `Write` при `WCE=1` завершает проверенную запись в файловый кэш хоста. `Flush`, запись FUA, чтение FUA и отключение кэша синхронизируют данные до возврата успеха. При `WCE=0` обычная запись использует write-through. [NVMe Base 2.3, §5.2.26.1.4](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.3-2025.08.01-Ratified.pdf#page=428).
- Штатный `CC.SHN` синхронизирует данные до `CSTS.SHST=Complete`. Runner синхронизирует каждый выбранный диск после возврата управления из гостя и до переноса backend при Reset, публикации состояния и handoff. Ошибка синхронизации передаётся как failure с карантином backend по §14.3. После ошибки на одном контроллере runner пытается синхронизировать остальные. При ошибке запрещены успешное завершение, передача backend следующей плате и публикация новой пары NVRAM и TPM.
- При принудительном завершении хоста записи из энергозависимого кэша, ещё не подтверждённые синхронизацией, могут быть потеряны. Успешная гостевая запись при `WCE=1` даёт видимость данных при чтении, а устойчивость подтверждает синхронизация.
