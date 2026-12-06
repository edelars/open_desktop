# Контракт входа в прошивку и handoff block (firmware board v1)

**Статус.** Контракт S7-02 принят после полного архитектурного ревью 2026-11-18. Native ROM подтверждает вход через handoff, установку собственной GDT/IDT и карты страниц, Boot Services и запуск EFI PE32+ по Device Path из FV. При вызове образа сохраняются требования UEFI 2.11 §2.3.4 к CPU. [Карта памяти](../reports/STAGE_7_REPORT.md#s7-04--начальная-карта-памяти-uefi), [запуск из FV](../reports/STAGE_7_REPORT.md#s7-06--загрузка-по-device-path-встроенного-fv). Гостевое чтение данных ROM через paged translation вне профиля v1. Резервации handoff остаются поддиапазонами backing RAM для доступа прошивки.

Связанные документы: [виртуальная плата](VIRTUAL_BOARD.md), [контракт машины](MACHINE_CONTRACT.md) (разделы «Адреса и карта», «Stage 4 flat probe image and direct handoff (S4-32a)», «Huge-page и mode admission boundary», «Caller-driven virtual clock and RDTSC boundary», «Bounded COM1 polling UART»), [дисплейное устройство](DISPLAY_DEVICE.md) §3 и §16.3, [CPU contract](CPU_CONTRACT.md), [правила каталога прошивки](../../firmware/AGENTS.md), [архитектура](../ARCHITECTURE.md).

Нормативные источники: UEFI Specification 2.11 (декабрь 2024), §2.3.4 «x64 Platforms»; SMBIOS Reference Specification 3.9 (System UUID, Type 1); редакции — по разделу «Нормативные источники и редакции» `VIRTUAL_BOARD.md`. Перечень требований и значения FCW и MXCSR сверены по официальному тексту. [UEFI 2.11, §2.3.4](https://uefi.org/specs/UEFI/2.11/02_Overview.html#x64-platforms).

## 1. Граница контракта

- Это **собственный документированный boot entry** платы (`firmware/AGENTS.md`: «явно фиксировать boot entry, CPU state»). Машина передаёт управление прошивке сразу в Long64, как flat probe S4-32a.
- Плата передаёт управление прошивке сразу в Long64; этот контракт не реализует reset vector `0xFFFF_FFF0`, ROM reset path или BIOS и не требует real/protected-mode входа для firmware handoff. Это не исключает отдельный AP startup path: выбранный для S6 Linux target запускает AP через INIT/SIPI и ограниченный real→protected→long-mode trampoline из [SMP contract](SMP_CONTRACT.md) и [S6-14a CPU profile](CPU_CONTRACT.md#s6-14a--bounded-ap-startup-trampoline-profile). Тот профиль относится только к AP startup и не создаёт общего обещания поддержки real/protected mode или исполнения этих режимов прошивкой.
- Карту платы назначает `od-machine`; прошивка её не меняет и не содержит других констант адресов, кроме перечисленных в разделе 2 как архитектурные константы платы.

## 2. Карта адресов firmware board v1

Ширина физического адреса — 36 бит (`MachineMemoryMap::new(36, …)`), как у всех текущих карт `od-machine`. Все границы — полуоткрытые `[начало, конец)`.

| Диапазон | Длина | `MemoryRegionKind` | Владелец и назначение | Константа платы |
|---|---|---|---|---|
| `[0x0000_0000, low_end)` | `low_end` | `Ram` | Нижняя RAM, внутри неё boot reservations (таблица ниже) | да (начало) |
| `[0xF400_0000, 0xF640_0000)` | 36 MiB | `Framebuffer` | Экран 1, только в конфигурации с двумя экранами (`DISPLAY_DEVICE.md` §16.3) | из `DISPLAY_DEVICE.md` |
| `[0xF800_0000, 0xFA40_0000)` | 36 MiB | `Framebuffer` | Экран 0 (`DISPLAY_DEVICE.md` §3) | из `DISPLAY_DEVICE.md` |
| `[0xFC00_0000, 0xFC00_1000)` | 4 KiB | `Mmio` | Регистры дисплея | из `DISPLAY_DEVICE.md` |
| `[0xFC00_1000, 0xFC00_3000)` | 8 KiB | `Mmio` | Окно NVMe-контроллера (регистры и doorbells); только когда устройство включено конфигурацией платы (S7-16, handoff v1.1). Статус: расширение S7-16 срез A, ожидает ревью; S7-02 не меняется по существу | `NVME_DEVICE.md` §2 |
| `[0xFC00_4000, 0xFC00_8000)` | 16 KiB | `Mmio` | BAR0/1 NVMe-контроллера в PCI-профиле (`00:04.0`, class `010802`); только когда плата собрана с PCI-режимом NVMe (S7-16); не отдельная запись handoff, окно объявляется ACPI `PCI0._CRS` | `NVME_DEVICE.md` §2, `NVME_PCI_BAR_BASE` |
| `[0xFC00_8000, 0xFC00_C000)` | 16 KiB | `Mmio` | BAR0 xHCI-контроллера (`00:05.0`, class `0C0330`); только когда устройство включено конфигурацией платы. Статус (2026-11-22): модель реализована (S8-42, S8-43) и подключена опцией `FirmwareBoardConfig::xhci`; регион `MMIO` без владельца есть в карте платы и в таблице регионов handoff, отдельного кода устройства нет. С ISSUE-702 (2026-11-26) окно есть в `PCI0._CRS`, а `00:05` INTA → GSI 17 — в `PCI0._PRT`: прошивка находит функцию сканированием ECAM (раздел 6.3, «Opt-in PCI-функции в DSDT») | `XHCI_DEVICE.md` §2 |
| `[0xFC00_C000, 0xFC01_0000)` | 16 KiB | `Mmio` | BAR0 (64-битный) аудиоконтроллера, совместимого с Intel High Definition Audio (`00:07.0`, `8086:2668`, class `040300`); только когда плата собрана с opt-in `FirmwareBoardConfig::audio` (S11-42, по умолчанию выключено). Регион `MMIO` без владельца есть в карте платы и в таблице регионов handoff; кода устройства в таблице устройств нет; хеш ACPI-манифеста не меняется; окно в `PCI0._CRS` и `00:07` INTA → GSI 19 в `PCI0._PRT` прошивка добавляет по скану ECAM (ISSUE-702) | `AUDIO_DEVICE.md` §9 п. 3, §11.5 |
| `[0xFC02_0000, 0xFC04_0000)` | 128 KiB | `Mmio` | BAR0 NIC, совместимой с Intel 82540EM (`00:06.0`, class `020000`); только когда плата собрана с `FirmwareBoardConfig::nic` (S11-32). Регион `MMIO` без владельца есть в карте платы и в таблице регионов handoff; кода устройства в таблице устройств нет; хеш ACPI-манифеста не меняется; окно в `PCI0._CRS` и `00:06` INTA → GSI 18 в `PCI0._PRT` прошивка добавляет по скану ECAM (ISSUE-702) | `NIC_DEVICE.md` §2 |
| `[0xFC04_0000, 0xFC04_C000)` | до 48 KiB | `Mmio` | Проект S8-20 для дополнительных NVMe ordinal 1–3: в PCI-профиле по 16 KiB на `00:08.0`–`00:0A.0`; в fixed-профиле первые 8 KiB каждого 16 KiB слота. Только при двух–четырёх NVMe и handoff v1.20; профили взаимоисключающие. Контракт ниже и в [NVME_DEVICE.md](NVME_DEVICE.md#21-несколько-контроллеров-s8-20-проект-контракта) прошёл архитектурное ревью до кода; аппаратная интеграция ещё не начата. | S8-20 |
| `[0xFEC0_0000, 0xFEC0_1000)` | 4 KiB | `Mmio` | IOAPIC (`IO_APIC_MMIO_BASE/SIZE`) | из кода `od-machine` |
| `[0xFED4_0000, 0xFED4_5000)` | 20 KiB | `Mmio` | TPM CRB, localities 0–4 по PC Client PTP; только когда устройство есть (S7-22) | из плана §2 |
| `[0xFEE0_0000, 0xFEE0_1000)` | 4 KiB | `Mmio` | Local APIC (`LOCAL_APIC_MMIO_BASE/SIZE`) | из кода `od-machine` |
| `[0xFF00_0000, 0xFF04_1000)` | 260 KiB | `Mmio` | **Окно NVRAM**: данные store `[0xFF00_0000, 0xFF04_0000)` (256 KiB) + страница регистров `[0xFF04_0000, 0xFF04_1000)`; только когда устройство есть (S7-10) | **S7-02** |
| `[0xFF04_1000, 0xFF10_0000)` | — | не отображается | Резерв роста NVRAM; доступ = `Unmapped` | **S7-02** |
| `[0xFF10_0000, 0xFFC0_0000)` | — | не отображается | Резерв роста ROM; в v1 не RAM и не устройства | **S7-02** |
| `[0xFFC0_0000, 0x1_0000_0000)` | 4 MiB | `Rom` | **ROM прошивки**, образ ровно `0x0040_0000` байт | **S7-02** |
| `[0x1_0000_0000, 0x1_0000_0000 + high)` | `high` | `Ram` | Верхняя RAM, если она есть | да (начало) |

Правила RAM:

- Общий объём RAM `R` кратен 2 MiB, `128 MiB ≤ R ≤ 0xF_F400_0000` (63,8125 GiB). Нижняя граница нужна для boot reservations, собственных таблиц и heap прошивки; верхняя следует из ширины 36: `high_end = 0x1_0000_0000 + (R − 0xF400_0000) ≤ 2^36`.
- `low_end = min(R, 0xF400_0000)`, `high = R − low_end`. RAM ниже 4 GiB никогда не заходит выше `0xF400_0000` (`DISPLAY_DEVICE.md` §16.3).
- Нижняя RAM — **один** регион `Ram` карты, а не набор смежных регионов: `PhysicalMemory` отвергает доступ, пересекающий границу регионов (`AccessCrossesRegion`), и не даёт backing регионам `Reserved`. Поэтому boot reservations ниже — поддиапазоны этого `Ram`, описанные типами в handoff block (раздел 6.2), а не отдельные `Reserved`-регионы `MachineMemoryMap`.
- Диапазон `[0xFC00_3000, 0xFEC0_0000)` и окна HPET, ACPI fixed hardware этим документом не назначаются: их выбирает S7-14 вне перечисленных выше диапазонов (`[0xFC00_1000, 0xFC00_3000)` занят окном NVMe, S7-16; `[0xFC00_4000, 0xFC00_8000)` — BAR NVMe PCI-профиля и `[0xFC00_8000, 0xFC00_C000)` — BAR0 xHCI, см. строки таблицы выше). Окно ECAM `[0xFC10_0000, 0xFC20_0000)` выбрано в S4-30a (MACHINE_CONTRACT.md); запись кода 7 — `PRESENT = 0`, пока плата не собрана с opt-in флагом `pci_ecam` (S4-30c), и `PRESENT = 1` с флагом.

Boot reservations в нижней RAM (архитектурные константы платы):

| Диапазон | Длина | Тип в handoff block | Назначение |
|---|---|---|---|
| `[0x0000_0000, 0x0010_0000)` | 1 MiB | `RAM` | Обычная RAM (прошивка не размещает здесь своих структур; нижний 1 MiB остаётся ОС) |
| `[0x0010_0000, 0x0011_0000)` | 64 KiB | `HANDOFF` | Handoff block, `RDI` при входе = `0x0010_0000` |
| `[0x0011_0000, 0x0015_0000)` | 256 KiB | `BOOT_STACK` | Временный стек, `RSP` при входе = `0x0015_0000` |
| `[0x0015_0000, 0x0020_0000)` | 704 KiB | `RAM` | Обычная RAM |
| `[0x0020_0000, 0x0060_0000)` | 4 MiB | `FIRMWARE_SHADOW` | Копия образа из ROM; адрес компоновки образа (link base) |
| `[0x0060_0000, 0x0060_0000 + 4096·N)` | `4096·N` | `BOOT_PAGE_TABLES` | Временные identity-таблицы машины, `CR3` при входе = `0x0060_0000`; `N` — раздел 4 |
| остаток до `low_end` | — | `RAM` | Обычная RAM |

## 3. Образ прошивки, ROM и решение об исполнении

### 3.1. Решение 1: исполнение из shadow-копии в RAM (вариант (а))

**Выбрано:** машина при старте копирует образ из ROM в регион `FIRMWARE_SHADOW` и передаёт управление туда. Исполнение из ROM не вводится.

**Причина:** page generations и code tracking в машине поддерживаются для `Ram`, а instruction fetch в paged/identity адаптерах остаётся RAM-only (`MACHINE_CONTRACT.md`, S4-27b: «instruction fetch remains RAM-only»). Выполнение кода из ROM потребовало бы нового класса кода в `physical_memory.rs`, `page_walk.rs` и инвалидации JIT (`od-jit`), меняя принятые контракты этапа 4 ради одного потребителя. Принятый S7-03 shadow-путь использует read backing ROM как источник образа и копирует его в RAM через loader-only API; поколения страниц shadow повышаются обычным путём. RT-код всё равно должен жить в RAM-регионах `EfiRuntimeServicesCode` (решение 4).

**Исполнитель:** S7-03 (ROM read backing, копирование, тесты), S7-04 (разметка shadow в UEFI memory map), S7-26 (повторное копирование при сбросе: [раздел 12.1](#121-сброс-платы-внутри-процесса-s7-26a)).

Семантика ROM (реализует S7-03):

- ROM — источник истины образа и read-only. Машинный физический интерфейс чтения ROM на шине возвращает backing bytes; загрузчик использует отдельный loader-only API для заполнения ROM. Гостевой доступ через текущую paged-трансляцию к данным ROM отклоняется (`UnreadableRegion(Rom)`), поскольку `page_walk` допускает только Ram и Framebuffer. Исполнение образа идёт из shadow, поэтому гостевой data read ROM не входит в профиль v1; это не открытый вопрос S7-04.
- Запись гостя в ROM — backend-ошибка `MemoryAccessError::ReadOnlyRegion(Rom)` (существующая классификация), запись не игнорируется. Если аудит S7-30 покажет, что Windows пишет в это окно, контракт меняется новой версией документа.
- Instruction fetch из ROM по контракту не происходит: образ исполняется только из shadow. Гостевой fetch по VA, отображённому на ROM, **нормативно** завершается архитектурным `#PF` на этапе page walk, до обращения к физическому региону: листья ROM помечены `P|NX` (раздел 4; то же обязаны делать собственные таблицы прошивки S7-04, раздел 7), `EFER.NXE = 1`, поэтому `page_walk.rs` отказывает fetch с `PageFaultReason::Protection { execute_denied: true, .. }`, error code `0x11` (P = 1, I/D = 1; W = U/S = RSVD = 0 при CPL0), линейный адрес — адрес fetch. Paged-квант возвращает этот fault как архитектурный результат (`MACHINE_CONTRACT.md`, S4-21b); если у прошивки уже есть IDT, он доставляется ей и ведёт к останову `code=0x10` с `detail` = вектор `14` (раздел 12). Backend-ошибка `UnreadableRegion(Rom)` fetch-пути (`page_walk.rs`: fetch допущен только для `Ram`) достижима лишь при листе ROM без NX, то есть при нарушении этого контракта таблицами машины или прошивки; S7-03 проверяет тестом, что fetch из ROM по временным таблицам даёт именно `#PF` с error code `0x11`, а не backend-ошибку.
- Page generations и code tracking для ROM не создаются.
- При каждом старте и сбросе машины shadow перезаписывается байтами ROM; изменения shadow гостем сброс не переживают.

### 3.2. Заголовок образа v1

Образ — плоский файл ровно `0x0040_0000` байт; он компонуется по адресу `0x0020_0000` (link base). Первые `0x40` байт — заголовок, который читает `od-machine`; остальную раскладку (секции, встроенный firmware volume) определяет S7-01 в `firmware/uefi/README.md`. Все поля little-endian.

| Смещение | Ширина | Поле | Значение v1 |
|---|---|---|---|
| `0x00` | 8 | `magic` | ASCII `ODFWIMG1` (`0x3147_4D49_5746_444F` как u64 LE) |
| `0x08` | 4 | `format_version` | `1` |
| `0x0C` | 4 | `header_size` | `0x40` |
| `0x10` | 8 | `image_size` | `0x0040_0000` |
| `0x18` | 8 | `link_base` | `0x0020_0000` |
| `0x20` | 8 | `entry_offset` | `header_size ≤ entry_offset < image_size`; `RIP = link_base + entry_offset` |
| `0x28` | 2 | `handoff_major` | `1` — major версии handoff block, которую понимает образ |
| `0x2A` | 2 | `handoff_minor_max` | наибольший понимаемый minor (для v1.0 — `0`) |
| `0x2C` | 4 | `flags` | `0` |
| `0x30` | 4 | `image_crc32` | CRC-32 (раздел 6.6) всего образа с этим полем, равным нулю |
| `0x34` | 12 | `reserved` | нули |

Машина проверяет все поля до создания vCPU; любое несовпадение (magic, версия, размер, link base, entry вне диапазона, ненулевые `flags`/`reserved`, CRC, `handoff_major ≠ 1`, `handoff_minor_max` меньше minor блока, который машина собирается выдать) — host-side ошибка загрузки, гость не запускается. Машина не парсит PE и не исполняет логику UEFI.

## 4. Временные таблицы страниц машины

- Формат: Long64, 4 уровня, **только страницы 4 KiB** (`MACHINE_CONTRACT.md` «Huge-page и mode admission boundary»: PS в PD → `UnsupportedPageSize`; PS в PDPT → гостевой RSVD `#PF`, S4-10c).
- Покрытие: identity (`VA = GPA`) для каждого региона карты — `Ram`, `Rom`, `Mmio`, `Framebuffer`. Дыры и неотображаемые резервы не отображаются.
- Флаги листьев: RAM — `P|RW`; ROM — `P|NX`; `Mmio`/`Framebuffer` — `P|RW|NX`. Промежуточные уровни — `P|RW`. Биты A/D изначально нули, `U/S = 0`. NX на листьях ROM нормативен: из-за него гостевой fetch из ROM — `#PF` (раздел 3.1), а не backend-ошибка.
- Расположение: PML4 — первая страница `BOOT_PAGE_TABLES` (`CR3 = 0x0060_0000`); порядок остальных страниц внутри региона — дело S7-03. Прошивка эти таблицы не разбирает и после переключения на собственные (S7-04) возвращает регион в `EfiConventionalMemory`.
- Объём: `N = (#различных 2 MiB-блоков, задетых отображаемыми регионами) + (#различных 1 GiB-блоков) + (#различных 512 GiB-блоков) + 1`. Машина вычисляет `N` по фактической карте и записывает длину региона `BOOT_PAGE_TABLES` в handoff block.

Вычисленные значения (окна раздела 2 при двух экранах и присутствующих NVRAM и TPM CRB; проверено `python3`):

| RAM | PT | PD | PDPT | PML4 | `N` | Объём |
|---|---|---|---|---|---|---|
| 128 MiB (минимум) | 106 | 2 | 1 | 1 | 110 | 440 KiB |
| 4 GiB (целевой минимум Windows) | 2090 | 5 | 1 | 1 | 2097 | 8 589 312 B ≈ 8,19 MiB |
| 63,8125 GiB (максимум при ширине 36) | 32714 | 64 | 1 | 1 | 32780 | 134 266 880 B = `0x0800_C000` ≈ 128,05 MiB |

Резервирование: регион `BOOT_PAGE_TABLES` начинается в `0x0060_0000` и для максимальной RAM заканчивается в `0x0860_C000` — внутри нижней RAM при любом `R`, потому что `N` растёт вместе с `R`. Собственные таблицы прошивки (S7-04) покрывают тот же набор регионов и требуют того же `N` страниц из `EfiConventionalMemory`; пиковая потребность до освобождения временных таблиц — `2·N` страниц (≈ 16,4 MiB при 4 GiB, ≈ 256,1 MiB при максимуме). Windows требует large pages (зависимость S7-32 от S4-10); на прошивку v1 это не влияет.

Подготовка S7-04 использует длину `BOOT_PAGE_TABLES` как ёмкость нового
дерева. Прошивка выбирает первый подходящий непрерывный `RAM`-регион
выше нижнего 1 MiB. В нём последовательно размещаются новые таблицы,
неотображённая страница 4 KiB и стек 256 KiB. Структура сохраняет identity
mapping областей handoff, пропускает `RESERVED` и guard. В новой карте
страницы кода shadow имеют `P`, `.rodata`, подлинный ROM и handoff имеют
`P|NX`, а writable shadow, RAM и окна устройств имеют `P|RW|NX`. **Исключение (S7-31f):** `AllocatePages` с типом `EfiLoaderCode` или `EfiBootServicesCode` (а также `EfiRuntimeServicesCode`) делает страницы выделения исполняемыми (`P|RW`, XD сброшен; известное ограничение — страницы кода `RWX`) в этих же таблицах; данные остаются `P|RW|NX`, `FreePages` возвращает `P|RW|NX`. Основание — типы памяти UEFI 2.11: код выделяется как код; иначе загрузчик ОС, исполняющий выделенные страницы после `ExitBootServices`, получает `#PF` по XD (ISSUE-632). Правило и тесты: `firmware/uefi/src/bs/memory.rs`.
Промежуточные записи используют `P|RW`, начальные A/D равны нулю.
После подготовки прошивка переключает CR3 гостевым `MOV CR3`, заменяет
RSP и вызывает продолжение на собственном стеке. Paged firmware-квант
использует тот же root для следующих fetch и data access, в том числе
через границу квантов. [Проверка S7-04](../reports/STAGE_7_REPORT.md#s7-04--активация-собственных-таблиц-и-стека).

## 5. Состояние CPU при handoff (машина → прошивка)

| Элемент | Значение |
|---|---|
| Режим | Long64, CPL0, один vCPU, `CpuActivity::Running`, STI shadow clear |
| `CR0` | `0x8001_0033` (PE, MP, ET, NE, WP, PG; EM = TS = 0) — как S4-32a |
| `CR4` | `0x0000_0020` (только PAE) — как S4-32a. Это единственное значение `CR4` при входе: paged-квант принимает только его (`Cr4Profile::PagedMovLong64V1`, [CPU_CONTRACT.md](CPU_CONTRACT.md), S4-21b). `0x0000_0620` (PAE, OSFXSR, OSXMMEXCPT) — **не** состояние входа, а состояние вызова EFI-образа (раздел 7); его ставит сама прошивка записью `MOV CR4` в S7-04 |
| `EFER` | `0x0000_0D00` (LME, LMA, NXE) — как S4-32a |
| `CR3` | `0x0060_0000` |
| `RIP` | `0x0020_0000 + entry_offset` |
| `RSP` | `0x0015_0000` (вершина `BOOT_STACK`, `RSP mod 16 = 0`, адреса возврата на стеке нет) |
| `RDI` | `0x0010_0000` — GPA handoff block |
| Остальные GPR | `0` |
| `RFLAGS` | `0x2` (IF = 0, DF = 0) |
| Сегменты, `GDTR`, `IDTR` | как S4-32a: значения `LongModeState::default()`; GDT/IDT не заданы. Прошивка загружает собственные GDT и IDT (`LGDT`/`LIDT`, S4-18a/b) и переходит на свои селекторы (`CS = 0x08` — far return `LRETQ` или `IRETQ`; `SS/DS/ES/FS/GS = 0x10` — загрузка сегментных регистров) до `STI` и до первого вызова EFI-образа. Профиль прошивки поддерживает этот переход через `LRETQ` и загрузку селекторов из GDT. **Единый цикл S7-31c** (`run_firmware_unified`, цикл набора CPL0, ADR-0013 вариант (b)) перед запуском моделирует то, что набору нужно для `LGDT` и загрузки селекторов, функцией `model_unified_entry_descriptors` (`crates/od-machine/src/firmware_board.rs`; поле задаётся, только если оно не смоделировано): `GDTR` = (base 0, limit 0xFFFF) — значение после сброса (Intel SDM Vol. 3A, 10.1.1, табл. 10-1); скрытые кэши `SS/DS/ES/FS/GS` — плоские: limit 0xFFFF_FFFF, access 0x93, flags 0xC, `SS` selector 0. Кэши **не являются значениями сброса** (после сброса limit 0xFFFF): это плоские значения входа Linux (`linux_entry_state`); в 64-битном режиме база и предел этих регистров не используются, поэтому гость их не наблюдает. Прошивка заменяет всё это своей GDT в `od_fw_install_gdt`. Цикл профиля прошивки (`run_boot`) состояние по-прежнему не моделирует. |
| LAPIC, IOAPIC | состояние устройств после включения машины; машина их не программирует, прошивка v1 не снимает маски маршрутов IOAPIC и LVT и не запускает APIC timer |
| COM1 (порт `0x3F8`) | **уже настроен машиной** так же, как при загрузке flat probe S4-32a ([MACHINE_CONTRACT.md](MACHINE_CONTRACT.md), раздел «Stage 4 flat probe image and direct handoff (S4-32a)»): загрузчик пишет `LCR = 0x83`, `DLL = 0x01`, `DLM = 0x00`, `LCR = 0x03`; при входе `LCR = 0x03` (8N1, DLAB = 0), делитель 1, IER = 0, FIFO выключен, holding и shift пусты. Без этого polling UART отклоняет запись THR. Повторная инициализация прошивкой по разделу 11 допустима и записывает те же значения |
| Исполнимые инструкции | Базовый allowlist paged-кванта `PagedCpl0ProbeV1` ([CPU_CONTRACT.md](CPU_CONTRACT.md), S4-21b и «Расширение S7-03»): `MOV RAX,[RBX]`, `MOV [RBX],RCX`, `IN AL,DX`, `OUT DX,AL`, `HLT`, bare `CLD` (`FC`, S7-04), exact entry `MOV RAX,imm32` (`48 C7 C0 id`), `CMP RDI,RAX` (`48 39 C7`), `CMP RDI,0x00100000` (`48 81 FF 00 00 10 00`), helper `CMP RDX,0x9f` (`48 81 FA 9F 00 00 00`), exact firmware/helper `JNZ +0x24` (`75 24`), Rust-helper `JNZ +0x38` (`75 38`), `JNZ +0x2A` (`75 2A`), `JNZ +0x4A` (`75 4A`) and `JNZ -0x52` (`75 AE`), plus Rust-entry `JNZ +0x77` (`75 77`), helper `JA/JNBE +0x0e` (`77 0E`) and Rust-helper `JAE/JNB +0x4c` (`73 4C`), `MOV R8,RDI` (`49 89 F8`), `LEA RDI,[RIP+disp32]` (`48 8D 3D disp32`), `LEA RCX,[RIP+disp32]` (`48 8D 0D disp32`), Rust-entry/helper `LEA RDI,[RSP+8]` (`48 8D 7C 24 08`) and `LEA RDI,[RSP+0x50]` (`48 8D 7C 24 50`), `SUB RCX,RDI` (`48 29 F9`, Intel order; AT&T `subq %rdi,%rcx`), `XOR EAX,EAX` (`31 C0`), `REP STOSB` (`F3 AA`), `MOV RDI,R8` (`4C 89 C7`), exact `MOV ESI,0x00100000` (`BE 00 00 10 00`), exact `MOV EDX,0x00010000` (`BA 00 00 01 00`), exact helper `MOVZX EDI,word ptr [RSI+8]` (`0F B7 7E 08`), `MOVZX EBX,word ptr [RSI+0xA]` (`0F B7 5E 0A`), exact Rust-helper `MOVZX ECX,BX` (`0F B7 CB`), exact Rust-helper `MOV R8,0x7ffffffffffffffc` (`49 B8 FC FF FF FF FF FF FF 7F`), exact `MOV EDI,dword ptr [RSI+0x14]` (`8B 7E 14`) and `MOV R14D,dword ptr [RSI+0x34]` (`44 8B 76 34`) and exact Rust-helper `MOV EDI,dword ptr [RSI+0x38]` (`8B 7E 38`) and exact `CMP EDI,0x20` (`83 FF 20`) and exact Rust-helper `LEA EDI,[R14-1]` (`41 8D 7E FF`) and `CMP EDI,0x80` (`81 FF 80 00 00 00`), exact Rust-helper `MOV R9D,0xffffffff` (`41 B9 FF FF FF FF`), exact `XOR R10D,R10D` (`45 31 D2`) and `XOR R11D,R11D` (`45 31 DB`), exact operand-size-prefixed NOP (`66 90`), exact `MOVZX R14D,byte ptr [RSI+R11]` (`46 0F B6 34 1E`), exact `MOVZX R15D,byte ptr [RSI+R11+1]` (`46 0F B6 7C 1E 01`), exact `MOV R15,R11` (`4D 89 DF`), exact `AND R15,R8` (`4D 21 C7`), exact `MOV R12D,R9D` (`45 89 CC`), exact `SHR R12D,8` (`41 C1 EC 08`), exact `CMP R15,0x14` (`49 83 FF 14`), exact `CMOVZ R14D,R10D` (`45 0F 44 F2`), exact `CMOVZ R15D,R10D` (`45 0F 44 FA`), exact `MOVZX R9D,R9B` (`45 0F B6 C9`), exact `XOR R9D,R14D` (`45 31 F1`), exact `XOR R12D,dword ptr [R9*4+0x202680]` (`46 33 24 8D 80 26 20 00`), exact `MOVZX R14D,R12B` (`45 0F B6 F4`), exact `MOV R9D,R12D` (`45 89 E1`), exact `SHR R9D,8` (`41 C1 E9 08`), exact `XOR R14D,R15D` (`45 31 FE`), exact SIB `XOR R9D,dword ptr [R14*4+0x202680]` (`46 33 0C B5 80 26 20 00`), exact `ADD R11,2` (`49 83 C3 02`), exact `CMP RBP,R11` (`4C 39 DD`), `MOV ECX,dword ptr [RSI+0xC]` (`8B 4E 0C`), exact `MOV ECX,dword ptr [RSI+0x10]` (`8B 4E 10`), exact `LEA EDI,[RCX-0xA0]` (`8D B9 60 FF FF FF`), and `CMP ECX,0xa0` (`81 F9 A0 00 00 00`), exact Rust-helper `CMP R15D,0xa0` (`41 81 FF A0 00 00 00`), exact Rust-helper `JB rel8 +0x4c` (`72 4C`), exact Rust-helper `MOV RDI,R14` (`4C 89 F7`), exact Rust-helper `SHL RDI,5` (`48 C1 E7 05`), exact Rust-helper `ADD RDI,R15` (`4C 01 FF`), exact Rust-helper `CMP RDI,RBP` (`48 39 EF`), exact Rust-helper `JA rel8 +0x3d` (`77 3D`), exact Rust-helper `MOV R13D,dword ptr [RSI+0x3c]` (`44 8B 6E 3C`), `MOV R12D,dword ptr [RSI+0x40]` (`44 8B 66 40`) and `MOV R8D,dword ptr [RSI+0x44]` (`44 8B 46 44`), exact Rust-helper `TEST ECX,ECX` (`85 C9`), exact Rust-helper `JZ rel8 +0x35` (`74 35`), exact Rust-helper `CMP R12D,7` (`41 83 FC 07`), exact Rust-helper `JZ rel8 -0x30` (`74 D0`), exact Rust-helper `JNZ rel32 +0xD6` (`0F 85 D6 00 00 00`) and exact helper `JZ rel32 +0xB4` (`0F 84 B4 00 00 00`), exact `MOV EBP,ECX` (`89 CD`), exact `CMP EDI,0xff61` (`81 FF 61 FF 00 00`), exact `CMP RDX,RBP` (`48 39 EA`), exact `SETAE R8B` (`41 0F 93 C0`), exact `AND R8B,DIL` (`41 20 F8`), exact `TEST BPL,7` (`40 F6 C5 07`), exact `SETZ DIL` (`40 0F 94 C7`), exact `TEST R8B,DIL` (`41 84 F8`), exact helper `CMP DI,1` (`66 83 FF 01`) and `CMP BX,CX` (`66 39 CB`), exact helper `CMP BX,3` (`66 83 FB 03`), `SETA CL` (`0F 97 C1`) and `SETAE DIL` (`40 0F 93 C7`), exact `SETB DIL` (`40 0F 92 C7`), and `OR DIL,CL` (`40 08 CF`) and `JZ +0x3B` (`74 3B`), exact `XOR ECX,ECX` (`31 C9`), exact `PUSH R14`/`PUSH R15`/`PUSH R13`/`PUSH R12` (`41 56`/`41 57`/`41 55`/`41 54`), bare exact `PUSH RBX` (`53`) and `PUSH RBP` (`55`), exact firmware/helper `CALL rel32` forms (`E8 83 01 00 00`, `E8 8D 02 00 00`, `E8 59 08 00 00`), Rust/helper stack reserves `SUB RSP,0x58` (`48 83 EC 58`) and `SUB RSP,0x38` (`48 83 EC 38`), plus `SUB RSP,0xb8` (`48 81 EC B8 00 00 00`), plus exact Rust-helper `MOV RBX,RDI` (`48 89 FB`), `MOV RAX,RDI` (`48 89 F8`), and handoff magic load `MOV RDI,0x464f444e4148444f` (`48 BF 4F 44 48 41 4E 44 4F 46`), exact qword handoff comparison `CMP qword ptr [RSI],RDI` (`48 39 3E`), exact `NOT R9D` (`41 F7 D1`), exact `CMP EDI,R9D` (`44 39 CF`), `MOV r8,imm8` (`B0+r ib`), `MOV r16,imm16` (`66 B8+r iw`). Константы (порт в `DX`, байт в `AL`) заглушка входа задаёт сама этими `MOV`; машина не выдаёт их в GPR |
| Виртуальное время | `VirtualClock` с `now_ns = 0` и частотой `tsc_hz` из handoff block |

Обычный запуск образа через `boot-firmware` дополняет базовый список
формами `MOV ECX,imm32` и `CALL rel32`. Версию handoff block задаёт
код прошивки, смещение вызова определяется при компоновке. Контроль CPU и
4 KiB перевод адресов остаются на пути paged probe. Детали допуска
описаны в [контракте CPU](CPU_CONTRACT.md#расширение-s7-04-операнды-входа-прошивки).

В парсере handoff этот режим также допускает сравнение версии `CMP BX,imm8`,
смещения таблицы CRC в двух индексированных XOR и смещения прямых Jcc.
[Контракт разбора handoff](CPU_CONTRACT.md#расширение-s7-04-сравнение-версии-и-разбор-handoff)

Выбор обработчика записи handoff использует `MOV ECX,ECX` и косвенный
переход через таблицу qword в образе.
[Контракт перехода](CPU_CONTRACT.md#расширение-s7-04-переход-через-таблицу-handoff)

Вход — ассемблерная заглушка образа, а не функция `efiapi`: она начинает с bare `CLD`, точного entry `MOV RAX,imm32`, `CMP RDI,RAX`, short `JNZ +0x24` и `MOV R8,RDI` (узкие расширения S7-04), сохраняет/проверяет handoff GPA и вызывает Rust entry. Допущены два entry `CALL`: из `0x200068` на `0x2001f0` с return RIP `0x20006d`, и из `0x20020e` на `0x2004a0` с return RIP `0x200213`; exact helper `CALL` из `0x2004b2` переходит на `0x200d10`. Runner исполняет Rust-entry `SUB RSP,0x58`, `CMP RDI,0x00100000`, невзятый `JNZ +0x77`, `LEA RDI,[RSP+8]`, exact `MOV ESI,0x00100000`, exact `MOV EDX,0x00010000` и `XOR ECX,ECX`. Затем runner исполняет exact `41 56` (`PUSH R14`), bare `53` (`PUSH RBX`), exact `SUB RSP,0xb8`, `MOV RBX,RDI` и `LEA RDI,[RSP+0x50]`; exact `E8 59 08 00 00` CALL переходит на helper `0x200d10`, exact `CMP RDX,0x9f` выполняется, затем taken `77 0E` (`JA/JNBE`) переходит на `0x200d2a`, где runner загружает handoff magic в RDI этой exact `MOV RDI,imm64` формой, затем сравнивает загруженный magic по `[RSI]` с RDI через exact `48 39 3E`; после exact `JNZ +0x38` (not taken при совпавшем magic) runner исполняет bare `55` (`PUSH RBP`), затем исполняет `41 57` (`PUSH R15`), `41 55` (`PUSH R13`) и `41 54` (`PUSH R12`), затем исполняет `48 83 EC 38` (`SUB RSP,0x38`) и исполняет `0F B7 7E 08` (`MOVZX EDI,word ptr [RSI+8]`) и `0F B7 5E 0A` (`MOVZX EBX,word ptr [RSI+0xA]`), затем исполняет `66 83 FF 01` (`CMP DI,1`), затем исполняет not-taken `75 2A` (`JNZ +0x2A`) после совпадения DI с 1, `66 39 CB` (`CMP BX,CX`), `0F 97 C1` (`SETA CL`, читает CF/ZF и сохраняет флаги), `66 83 FB 03` (`CMP BX,3`) и `40 0F 93 C7` (`SETAE DIL`, читает CF, сохраняет flags) и `40 08 CF` (`OR DIL,CL`, сохраняет верх RDI, делает AF undefined); после 48 инструкций исполняет taken `74 3B` (`JZ +0x3B`) и переходит на `0x200da3`, где исполняет `8B 4E 0C` (`MOV ECX,dword ptr [RSI+0xC]`) через tracked dword read с zero-extension, затем `81 F9 A0 00 00 00` (`CMP ECX,0xa0`), not-taken `0F 85 D6 00 00 00` (`JNZ rel32 +0xD6`), `8B 4E 10` (`MOV ECX,dword ptr [RSI+0x10]`), `89 CD` (`MOV EBP,ECX`), `8D B9 60 FF FF FF` (`LEA EDI,[RCX-0xA0]`), `81 FF 61 FF 00 00` (`CMP EDI,0xff61`) и `40 0F 92 C7` (`SETB DIL`), `48 39 EA` (`CMP RDX,RBP`) и `41 0F 93 C0` (`SETAE R8B`), `41 20 F8` (`AND R8B,DIL`) и `40 F6 C5 07` (`TEST BPL,7`) и `40 0F 94 C7` (`SETZ DIL`) и `41 84 F8` (`TEST R8B,DIL`) и `0F 84 B4 00 00 00` (`JZ rel32 +0xB4`, not-taken при ZF=0); после 64 предыдущих инструкций runner исполняет exact `0F B7 CB` (`MOVZX ECX,BX`), всего retire count достигает 65; затем исполняет exact `49 B8 FC FF FF FF FF FF FF 7F` (`MOV R8,0x7ffffffffffffffc`), всего retired=66, и исполняет `8B 7E 14` (`MOV EDI,dword ptr [RSI+0x14]`), всего retired=67; затем исполняет `41 B9 FF FF FF FF` (`MOV R9D,0xffffffff`), всего retired=68, затем exact `45 31 D2` (`XOR R10D,R10D`), всего retired=69; после exact `45 31 DB` (`XOR R11D,R11D`) всего retired=70; runner исполняет exact `66 90`, всего retired=71, затем exact `46 0F B6 34 1E` (`MOVZX R14D,byte ptr [RSI+R11]`), всего retired=72, exact `4D 89 DF` (`MOV R15,R11`), всего retired=73, exact `4D 21 C7` (`AND R15,R8`), всего retired=74, exact `45 89 CC` (`MOV R12D,R9D`), всего retired=75, и exact `41 C1 EC 08` (`SHR R12D,8`), всего retired=76; затем exact `49 83 FF 14` (`CMP R15,0x14`), всего retired=77; после этого исполняет `45 0F 44 F2` (`CMOVZ R14D,R10D`), всего retired=78; затем `46 0F B6 7C 1E 01` (`MOVZX R15D,byte ptr [RSI+R11+1]`), всего retired=79; затем исполняет `45 0F 44 FA` (`CMOVZ R15D,R10D`), всего retired=80, и exact `45 0F B6 C9` (`MOVZX R9D,R9B`), всего retired=81; затем исполняет `45 31 F1` (`XOR R9D,R14D`), всего retired=82, и exact `46 33 24 8D 80 26 20 00` (`XOR R12D,dword ptr [R9*4+0x202680]`) через tracked dword read, всего retired=83; exact `45 0F B6 F4` (`MOVZX R14D,R12B`) исполняется, всего retired=84; затем exact `45 89 E1` (`MOV R9D,R12D`) исполняется, всего retired=85; затем исполняется exact `41 C1 E9 08` (`SHR R9D,8`), всего retired=86; затем исполняет exact `45 31 FE` (`XOR R14D,R15D`), всего retired=87; затем исполняет exact SIB `46 33 0C B5 80 26 20 00` (`XOR R9D,dword ptr [R14*4+0x202680]`), всего retired=88; затем исполняет exact `49 83 C3 02` (`ADD R11,2`), всего retired=89; затем исполняет exact `4C 39 DD` (`CMP RBP,R11`), всего retired=90; exact `75 AE` (`JNZ rel8 -0x52`, ISSUE-188) проходит цикл; exact `41 F7 D1` (`NOT R9D`, ISSUE-189) и `44 39 CF` (`CMP EDI,R9D`, ISSUE-190) исполняются; `75 4A` (`JNZ rel8 +0x4A`, ISSUE-191) не взята, после 8879 retire runner проходит `8B 7E 38` (`MOV EDI,dword ptr [RSI+0x38]`, ISSUE-196), затем исполняет exact `83 FF 20` (`CMP EDI,0x20`), достигая retired=8880; он останавливается на `75 50` (`JNZ rel8 +0x50`, ISSUE-198, `Unsupported { opcode: 117 }`, RIP `0x200e70`). Полная проверка handoff ещё не завершена; COM1 в машине не достигнут. Остальные формы `MOV`, `CMP`, условных переходов и `CALL` вне allowlist paged-кванта. В машине также исполним мини-образ `build_firmware.py --smoke` (`MOV AL,imm8; MOV DX,imm16; OUT DX,AL; HLT`).

## 6. Handoff block v1.0

Блок лежит по `0x0010_0000`, полный размер — не больше 64 KiB. Все числа little-endian фиксированной ширины; host-pointers, пути файлов и строки без длины запрещены. Блок не дублирует то, что гость читает из устройств (PCI config space, регистры версии APIC/IOAPIC, `CAPS` дисплея): в нём только то, чего гость не может узнать из устройств.

### 6.1. Заголовок

| Смещение | Ширина | Поле | Значение / по умолчанию |
|---|---|---|---|
| `0x00` | 8 | `magic` | ASCII `ODHANDOF` (`0x464F_444E_4148_444F`) |
| `0x08` | 2 | `version_major` | `1` |
| `0x0A` | 2 | `version_minor` | `0` |
| `0x0C` | 4 | `header_size` | `0xA0` для minor 0–4, `0xA8` для minor 5–8, `0xB0` для minor 9–17, `0xB8` для minor 19–20; minor 20 зарезервирован |
| `0x10` | 4 | `total_size` | `header_size ≤ total_size ≤ 0x10000`, кратно 8; для v1.0 — `device_table_offset + device_count × device_entry_size` = `0xA0 + 32 × region_count + 336` |
| `0x14` | 4 | `crc32` | CRC-32 первых `total_size` байт с этим полем, равным нулю |
| `0x18` | 4 | `flags` | `0` (биты зарезервированы) |
| `0x1C` | 4 | `cpu_count` | `1` для v1.0–v1.16; `1..=4` для v1.17 и v1.19–v1.20 |
| `0x20` | 8 | `tsc_hz` | частота TSC vCPU, не ноль; по умолчанию `1_000_000_000` |
| `0x28` | 4 | `board_profile` | `1` — firmware board v1 |
| `0x2C` | 4 | `reserved0` | `0` |
| `0x30` | 4 | `region_table_offset` | от начала блока, кратно 8, `≥ header_size`; для v1.0 — `0xA0` (сразу за заголовком) |
| `0x34` | 4 | `region_count` | `1…128` |
| `0x38` | 4 | `region_entry_size` | `32` |
| `0x3C` | 4 | `device_table_offset` | от начала блока, кратно 8, `≥ header_size`, не внутри таблицы регионов; для v1.0 — `region_table_offset + region_count × region_entry_size` = `0xA0 + 32 × region_count` (сразу за регионами) |
| `0x40` | 4 | `device_count` | число записей устройств (для v1.0 — `7`) |
| `0x44` | 4 | `device_entry_size` | `48` |
| `0x48` | 16 | `system_uuid` | UUID машины в байтовом порядке поля UUID SMBIOS 3.9 (Type 1), копируется без перестановок; по умолчанию все нули («ID отсутствует» по SMBIOS) |
| `0x58` | 2 | `serial_len` | `0…64`; по умолчанию `0` (серийного номера нет) |
| `0x5A` | 6 | `reserved1` | нули |
| `0x60` | 64 | `serial` | первые `serial_len` байт — ASCII `0x20…0x7E`, остальные нули; без NUL-терминатора |
| `0xA0` | 4 | `fv_app` | v1.5 вводит `0` для обычной загрузки, `1` для `hello` и `2` для `ebs`. v1.6 добавляет `3` для `vars`, v1.8 использует `4` для `rt`, v1.9 использует `5` для `acpi`, v1.10 использует `6` для `gop`, v1.11 использует `7` для `blk`, v1.12 использует `8` для `fs`, v1.13 добавляет `9` для `tpm` и `10` для `reboot` (S7-26a; плата требует TPM и NVRAM, `version_minor` тот же, 13). |
| `0xA4` | 4 | `reserved2` | начиная с v1.5: `0` |
| `0xA8` | 4 | `virtual_cpu_mhz` | С v1.9. Номинальная частота циклов vCPU для SMBIOS Type 4. Диапазон `1..=65535`, текущий профиль передаёт `1000`. |
| `0xAC` | 4 | `reserved3` | С v1.9. Ноль. |
| `0xB0` | 4 | `security_features` | С v1.19. Bit 0 — требование PE enforcement; bit 1 — проверка PKCS#7; неизвестные bits запрещены. Для minor ≤16 поле вне заголовка. |
| `0xB4` | 4 | `reserved4` | С v1.19. Ноль. |

UUID и серийный номер задаёт конфигурация VM на host; машина копирует их байты, прошивка использует их только для SMBIOS (S7-13).

**Каноническая раскладка v1.0** (машина v1.0 выдаёт ровно её): заголовок `[0x00, 0xA0)`; таблица регионов с `0xA0`, `region_count` записей по 32 байта; таблица устройств сразу за ней, 7 записей по 48 байт (336 байт); `total_size` — конец таблицы устройств, без хвостовых байт. Например, при 12 регионах `region_table_offset = 0xA0`, `device_table_offset = 0x220`, `total_size = 0x370`; при максимуме 128 регионов `total_size = 0x11F0 ≤ 0x10000`. Все три значения кратны 8 при любом `region_count`. Прошивка проверяет не равенство канонической раскладке, а общие правила этой таблицы и раздела 6.5, чтобы блоки следующих minor с большим `header_size` или `*_entry_size` проходили те же проверки.

### 6.2. Таблица регионов (запись 32 байта)

| Смещение | Ширина | Поле | Значение |
|---|---|---|---|
| `0x00` | 4 | `type` | код из таблицы ниже |
| `0x04` | 4 | `attrs` | для `FRAMEBUFFER` биты 0–7 — номер экрана; для остальных `0` |
| `0x08` | 8 | `base` | кратно 4 KiB |
| `0x10` | 8 | `length` | не ноль, кратно 4 KiB, `base + length ≤ 2^36` |
| `0x18` | 4 | `owner_device` | индекс записи в таблице устройств или `0xFFFF_FFFF` |
| `0x1C` | 4 | `reserved` | `0` |

| Код | Тип | Откуда | UEFI memory map (S7-04) |
|---|---|---|---|
| 1 | `RAM` | `Ram` карты за вычетом boot reservations | `EfiConventionalMemory` (кроме того, что прошивка сама займёт) |
| 2 | `RESERVED` | `Reserved` карты | `EfiReservedMemoryType` |
| 3 | `MMIO` | `Mmio` карты (кроме NVRAM) | `EfiMemoryMappedIO` |
| 4 | `ROM` | `Rom` карты | `EfiReservedMemoryType` |
| 5 | `NVRAM` | окно NVRAM | `EfiMemoryMappedIO` + `EFI_MEMORY_RUNTIME` |
| 6 | `FRAMEBUFFER` | `Framebuffer` карты | `EfiMemoryMappedIO` |
| 7 | `HANDOFF` | поддиапазон RAM | `EfiReservedMemoryType` |
| 8 | `BOOT_STACK` | поддиапазон RAM | `EfiBootServicesData` |
| 9 | `FIRMWARE_SHADOW` | поддиапазон RAM | `EfiBootServicesCode` (код) / `EfiBootServicesData` (данные) по символам компоновки образа |
| 10 | `BOOT_PAGE_TABLES` | поддиапазон RAM | `EfiConventionalMemory` после переключения `CR3` |
| 11 | `ACPI_TABLES` | поддиапазон RAM, только при `version_minor ≥ 2` (S4-31c) | `EfiACPIReclaimMemory` (E820 ACPI reclaim, S4-37) |
| 12 | `ACPI_NVS` | поддиапазон RAM, только при `version_minor ≥ 2` (S4-31c) | `EfiACPIMemoryNVS` (E820 NVS, S4-37) |

Записи отсортированы по `base`, не пересекаются, описывают каждый регион `MachineMemoryMap` и только их; поддиапазоны 7–10 лежат внутри `Ram` и совпадают с константами раздела 2; поддиапазоны 11–12 (только v1.2, ниже) лежат внутри нижней `Ram` по константам из описания кода 9. Тип `RAM` в таблице никогда не накрывает поддиапазоны 7–12. Окончательные атрибуты (`EFI_MEMORY_UC/WB/RUNTIME` и т. п.) фиксирует S7-04 в `UEFI_PROFILE.md`; правило «framebuffer, MMIO, ROM, NVRAM и handoff block никогда не `EfiConventionalMemory`» (план §4.1) не меняется. S7-30 может уточнить типы для MMIO/framebuffer по фактическим требованиям Windows.

### 6.3. Таблица устройств (запись 48 байт)

| Смещение | Ширина | Поле | Значение |
|---|---|---|---|
| `0x00` | 4 | `type` | код устройства |
| `0x04` | 4 | `flags` | бит 0 `PRESENT`; бит 1 `PIO` (иначе MMIO); остальные `0` |
| `0x08` | 8 | `base` | GPA (MMIO) или номер порта (PIO); `0`, если `PRESENT = 0` |
| `0x10` | 8 | `length` | байты или число портов; `0`, если `PRESENT = 0` |
| `0x18` | 4 | `gsi` | вход IOAPIC (global system interrupt) или `0xFFFF_FFFF` — нет |
| `0x1C` | 4 | `irq_flags` | бит 0: 1 = level, 0 = edge; бит 1: 1 = active-low, 0 = active-high |
| `0x20` | 8 | `param0` | по типу |
| `0x28` | 8 | `param1` | по типу |

Устройства v1.0 (каждый тип 1–7 присутствует ровно один раз; отсутствующее устройство — `PRESENT = 0`, нули в адресах):

| Код | Устройство | Значения в firmware board v1 |
|---|---|---|
| 1 | COM1, UART 16550 polling profile | `PRESENT\|PIO`, `base = 0x3F8`, `length = 8`, `gsi = 4`, edge/high (IRQ4 по `VIRTUAL_BOARD.md`; доставки IRQ4 нет, прошивка опрашивает), `param0 = 1` (номер COM) |
| 2 | Local APIC | `PRESENT`, `0xFEE0_0000`, `0x1000`, `param0` = APIC ID (`0`) |
| 3 | IOAPIC | `PRESENT`, `0xFEC0_0000`, `0x1000`, `param0` = GSI base (`0`); при N = 1 ID в MADT и после сброса модели равен 1, при N > 1 runtime SMP-профиль задаёт ID = N. Version модели задаёт MRE = 23 (24 входа). MADT и начальный ID модели должны совпадать; см. [ACPI_SMBIOS_TABLES](ACPI_SMBIOS_TABLES.md) и контракт S4-26/S4-38. |
| 4 | Дисплей | В штатном профиле `PRESENT`, регистры `0xFC00_0000`, `0x1000`; framebuffer-регионы — в таблице регионов с `owner_device` = индекс этой записи. Headless профили могут выставить `FirmwareBoardConfig::display_enabled = false`: код 4 остаётся в таблице один раз с `PRESENT = 0` и нулевыми адресами, а регистры/framebuffer не отображаются в bus или карте памяти. Это не меняет версии handoff или индексы других кодов. |
| 5 | NVRAM | С v1.7 `PRESENT = 1`, MMIO `0xFF00_0000`, длина `0x0004_1000`, GSI отсутствует, `irq_flags` равен нулю. В v1.7–v1.13 `param0 = 0` и `param1 = 0`; в v1.14–v1.16 `param0 = 2`, `param1 = 0` и устройство обязано предоставить защищённый формат. В v1.17 `param0` по-прежнему равен `2` для защищённого формата, а биты `param1` независимо объявляют возможности. В v1.19–v1.20 биты security объявляет поле `security_features` заголовка и `param1 = 0`. Для обычного или отсутствующего NVRAM оба значения `param0`/`param1` равны нулю. В v1.0–v1.6 слот отсутствует. [Регистры](NVRAM_DEVICE.md#устройство) |
| 6 | TPM CRB | С v1.13 `PRESENT = 1`, `base = 0xFED4_0000`, `length = 0x5000`, `gsi = 0xFFFF_FFFF`, остальные поля нулевые. Контрольная область начинается по `base + 0x40`. В v1.14–v1.16 TPM опционален. При включённом TPM требуются ACPI и выделенный MMIO-регион CRB. |
| 7 | PCIe ECAM | `PRESENT = 0` по умолчанию; с opt-in флагом платы `pci_ecam` (S4-30c, `FirmwareBoardConfig::pci_ecam`) — `PRESENT`, MMIO, `base = 0xFC10_0000`, `length = 0x10_0000`, `gsi = 0xFFFF_FFFF`, `param0` = сегмент (`0`), `param1` = `start_bus \| end_bus << 8` (`0`, шины 0–0) |

Коды 8–15 используются для NVMe без PCI (fallback S7-16, код 8), ACPI fixed hardware (код 9, S4-31c), RTC/CMOS (код 10, S7-14), HPET (S7-14, если подтвердит S7-30) и COM2 (код 11, S11-21); остальные коды остаются свободными.

**Код 8, NVMe-контроллер без PCI (S7-16, `version_minor = 1`).** Статус: расширение S7-16 срез A, ожидает ревью; S7-02 не меняется по существу. Запись добавляется **только** когда плата сконфигурирована с NVMe-устройством; без него блок остаётся v1.0 (7 устройств). Запись: `PRESENT`, MMIO (бит `PIO` = 0), `base = 0xFC00_1000`, `length = 0x2000`, `gsi = 0xFFFF_FFFF` (нет IRQ в срезе A), `irq_flags = 0`, `param0 = param1 = 0`; в таблицу регионов добавляется регион типа `MMIO` с `owner_device` = индекс записи (7). При `version_minor = 1` `device_count = 8`, `total_size` вырастает на 48 байт и на один регион (32 байта), CRC считается заново. Образ прошивки, которому машина выдаёт v1.1, обязан объявлять `handoff_minor_max ≥ 1` (машина отклоняет иначе). Прошивка репозитория пока читает только minor 0 — разбор записи NVMe делает S7-17. Контракт устройства — [NVME_DEVICE.md](NVME_DEVICE.md). Устройство на PCI (NVMe после S4-30) в таблицу не входит: прошивка находит его перечислением ECAM.

**Код 9, ACPI fixed hardware: PM-блок и SCI (S4-31c, `version_minor = 2`).** Запись и два региона добавляются **только** при opt-in флаге платы `acpi_tables` (`FirmwareBoardConfig::acpi_tables`, по умолчанию `false`; флаг требует `acpi_pm`, иначе загрузка платы отклоняется: запись описывала бы незарегистрированные порты). Запись: `PRESENT | PIO` (`flags = 3`), `base = 0x0600`, `length = 0x10` (блок портов `0x0600..0x0610`), `gsi = 9`, `irq_flags = 0b11` (level, active-low; SCI идёт через interrupt source override, запись MADT — S4-31f), `param0` — четыре порта по 16 бит: биты 0–15 `PM1a_EVT_BLK` (`0x0600`), 16–31 `PM1a_CNT_BLK` (`0x0604`), 32–47 `PM_TMR_BLK` (`0x0608`), 48–63 `RESET_REG` (`0x060C`), то есть `param0 = 0x060C_0608_0604_0600`; `param1` — биты 0–7 `RESET_VALUE` (`0x06`), 8–15 `SLP_TYP` для S5 (`5`), остальные нули, то есть `param1 = 0x0506`. Длины регистров не передаются, это константы блока (`PM1_EVT_LEN = 4`, `PM1_CNT_LEN = 2`, `PM_TMR_LEN = 4`, `RESET_REG` — один байт); источник значений на машине — `ACPI_PM_DESCRIPTOR` (S7-14a). Индекс записи в таблице устройств: после кода 8, если он есть (девять записей: `ECAM = 6`, `NVMe = 7`, `ACPI = 8`), иначе `7` (восемь записей); прошивка ищет запись по `type`, а не по индексу. Таблица регионов: низкая RAM (`[0, 0x0010_0000)` до первой boot-резервации) режется на `RAM` `[0, 0x000E_0000)`, `ACPI_TABLES` (код 11) `[0x000E_0000, 0x000E_F000)` (в S4-37 это E820 ACPI reclaim; RSDP — на `0x000E_0000`), `ACPI_NVS` (код 12) `[0x000E_F000, 0x000F_0000)` (в S4-37 E820 NVS; сюда ляжет FACS на `0x000E_F000`) и `RAM` `[0x000F_0000, 0x0010_0000)` (нулевая RAM); `owner_device = 0xFFFF_FFFF`. Единая карта платы (`MachineMemoryMap`) не меняется: диапазон — часть нижней RAM, как поддиапазоны 7–10. Область таблиц машина не заполняет: байты таблиц и blob — S4-31d–g; типы E820 здесь только записаны в манифесте как решение, сам E820 соберёт S4-37. С флагом `region_count` растёт на 3, `device_count` на 1, `total_size` на `3 × 32 + 48 = 144` байта, CRC считается заново. Образ, которому машина выдаёт v1.2, обязан объявлять `handoff_minor_max ≥ 2` (машина отклоняет иначе). Разбор записи в репозитории прошивки — `AcpiPmEntry::from_entry` (`firmware/uefi/src/acpi/manifest.rs`, const fn, только проверка и декодирование записи; разбор всего блока — S7-04). Блок v1.0 (`BoardManifest`, семь записей) код 9 не принимает. В профиле с PM1 без reset register старшие 16 бит `param0` и младшие 8 бит `param1` равны нулю. PM1 EVT, CNT и TMR остаются внутри блока. FADT очищает `RESET_REG_SUP`, RESET GAS и RESET_VALUE. Это расширение принимаемых записей для ROM, совместимого с S7-28.
**Код 10, RTC/CMOS base time (S7-14, `version_minor = 4`).** Опциональная запись добавляется, только когда конфигурация платы явно задаёт `rtc_base_unix_seconds`; значение — UTC Unix seconds в диапазоне `0..=253402300799` (до `9999-12-31T23:59:59Z`). Источник — конфигурация host-продукта; host wall clock не читается и скрытый epoch по умолчанию не выбирается. Запись: `PRESENT | PIO` (`flags = 3`), `base = 0x70`, `length = 2`, `gsi = 0xFFFF_FFFF`, `irq_flags = 0`, `param0 = rtc_base_unix_seconds`, `param1 = 0`. При наличии кода 10 версия равна 1.4 независимо от записей кодов 8/9; `device_count` равен 8–10 (базовые семь плюс RTC и независимо настраиваемые NVMe/ACPI). В этой версии код 10 обязателен; код 9 остаётся необязательным. Без RTC-конфигурации сохраняется прежняя версия и байты handoff. Образы v1.0–v1.2 остаются валидными; RTC-плата требует `handoff_minor_max ≥ 4`. Реализация CMOS/чтение времени остаются задачей S7-14; данная запись только задаёт её адрес и детерминированную базу.
**Код 11, COM2 agent channel (S11-21, `version_minor = 19`).** Только при `FirmwareBoardConfig::agent_channel` добавляется `PRESENT | PIO` (`flags = 3`), `base = 0x2F8`, `length = 8`, `gsi = 3`, `irq_flags = 0`, `param0 = 2` (ACPI UID), `param1 = 0`. Значения COM2 берутся из `UartPortSpec::COM2`; код 1 (COM1) и базовый `DEVICE_COUNT = 7` не меняются. Для этой опции обязателен v1.19 header и образ ROM с `handoff_minor_max ≥ 19`. Разбор отклоняет отсутствующую/дублированную или несовпадающую запись; DSDT публикует рядом `COM1` и `COM2` (`PNP0501`, UID 1/2, I/O и IRQ4/IRQ3). Это описание ресурса без заявления о FIFO, полной guest OS serial compatibility или IRQ3 через 8259. Сквозной guest probe остаётся S11-23.

**Несколько NVMe, S8-20, v1.20: контракт и срез формата.** Плата принимает упорядоченный список от одного до четырёх независимых контроллеров; отсутствие NVMe сохраняет прежний профиль. Для нуля или одного контроллера handoff, включая выбор minor, порядок записей и CRC, остаётся побайтно прежним. Два–четыре контроллера выбирают minor 20 и требуют `handoff_minor_max ≥ 20` у ROM. Заголовок остаётся `0xB8`: поля `security_features` и резервные байты имеют семантику v1.19 независимо от присутствия COM2. В v1.20 COM2 опционален; при отдельном выборе COM2 handoff использует v1.19 и требует запись кода 11. Первую запись кода 8 оставляют на прежнем индексе 7; дополнительные записи того же кода дописывают после всех остальных optional devices в порядке списка. Повтор кода 8 разрешён только в v1.20, не более четырёх раз; повтор любого другого кода запрещён. `device_count` — от 9 до 14. Каждой записи соответствует ровно один MMIO-регион с `owner_device`, равным её фактическому индексу; диапазоны, PCI BDF и действительные GSI должны быть уникальны (`0xFFFF_FFFF` как признак отсутствия IRQ может повторяться). Прошивка отклоняет больше четырёх записей, пропуски ordinal, смешение fixed/PCI-профилей, неверную длину/BDF/GSI и пересечение регионов. Таблица адресов и полей — в [NVME_DEVICE.md §2.1](NVME_DEVICE.md#21-несколько-контроллеров-s8-20-проект-контракта). У каждой записи остаются существующие 48 байт; нового типа устройства и изменения формата таблицы нет.

Реализован разбор v1.20 в `Handoff::parse` при явном `supported_minor_max = 20`: проверки числа и порядка записей, фиксированных полей ordinal, регионов и security bits; live ROM объявляет capability максимум 19. Host API `firmware_handoff_block` строит блок v1.20 для 2–4 конфигураций с отдельными записями и регионами; сборка платы отклоняет такие конфигурации даже для синтетического ROM с max20. Аппаратная поддержка нескольких контроллеров отсутствует. Тесты `handoff::tests` проверяют fixed/PCI, COM2 и некорректные записи; гостевой запуск не проводился.

Прошивка публикует отдельные Block I/O, Disk I/O, namespace и GPT partition handles для каждого проверенного контроллера, в том же порядке. Fixed Device Path содержит фактическое MMIO-окно записи; PCI Device Path — `PciRoot(0)/Pci(slot,0)`, затем прежние узлы namespace/partition. ESP допускается на любом ordinal; `BootOrder`, `BootNext` и fallback применяются к полным путям без особого выбора ordinal 0. `ExitBootServices` завершает каждый экземпляр. Эти требования ещё не реализованы и не проверены; собственная EFI-проба должна перечислить все handles и размеры, а старые single-NVMe smoke-наборы подтвердить побайтную совместимость.

**Tools media S11-27, PCI-only: непринятый проект исключения, 2026-12-02.** Контракт S8-20 выше (запись типа 8 на каждый контроллер, v1.20 при нескольких записях, storage handles и ESP на любом ordinal) продолжает относиться к handoff-описанным NVMe. Отдельный [проект tools media](NVME_DEVICE.md#22-tools-media-s11-27-проект-pci-only-исключения) предлагает дополнительную firmware-unmanaged функцию `00:08.0`, class `010802`, BAR0/1 `[0xFC04_0000, 0xFC04_4000)`, INTA → GSI 20. Она не имеет записи типа 8; её MMIO-регион присутствует в карте и таблице регионов с `owner_device = 0xFFFF_FFFF`. Tools не увеличивает число handoff-описанных NVMe и само по себе не выбирает minor 20. Primary, если он есть, сохраняет прежнюю запись типа 8, `00:04.0`, BAR и GSI 16. Это не разрешение обычной multi-NVMe конфигурации: общий production guard остаётся; подготовительный board-путь реализован, product session ещё не подключена. Slot 8/окно/GSI нельзя одновременно назначить tools и ordinal 1 S8-20.

В этом проекте storage-перечисление прошивки допускает только проверенные записи типа 8. Видимость tools через ECAM нужна гостевой ОС и ACPI; она не даёт прошивке основания подключить NVMe storage driver или опубликовать для tools Block I/O, Disk I/O, Simple File System, namespace/partition handles и Device Path. Поэтому firmware boot manager не получает tools как цель BootOrder, BootNext или ESP fallback, в том числе при наличии ESP и EFI executable в raw-образе. Запрет должен быть проверен по фактическим опубликованным handles и boot-путям; отсутствие boot entry в конфигурации само по себе недостаточно. Использование второй записи типа 8 вместо этого исключения потребовало бы ROM с поддержкой v1.20 и нарушило бы эту границу tools: обычный S8-20 разрешает загрузку с любого такого контроллера.

**ACPI-дополнение для tools, подготовительный host-срез.** Скан opt-in PCI-функций включает slot 8/class `010802`, окно 16 KiB, GSI 20, с теми же fail-closed BAR/ECAM/IOAPIC/overlap checks. `_CRS` получает окно, `_PRT` — один маршрут INTA; скан не устанавливает storage protocols и не включает MSE/BME ради storage-публикации. Для BDF, уже описанного проверенной записью типа 8 S8-20, единственный источник окна и маршрута — эта запись: скан пропускает его после сверки class/BAR/GSI, несовпадение означает отказ, дубли `_CRS`/`_PRT` запрещены. Так будущий обычный ordinal 1 не создаст второй маршрут через tools-строку скана. Host tests проверяют scan и сериализованный DSDT, включая дедупликацию; построение DSDT запущенным ROM для tools ещё не проверено. Первый tools-профиль требует один vCPU, Windows unified board с `linux_profile`, PCI ECAM, PCI NVMe, ACPI PM и таблицами; Linux direct, unified 8259 и parallel/multi-vCPU получают явный отказ до отдельной реализации. Метаданные возможностей live ROM и все действующие launch/durability guards этим документом не меняются.

**Opt-in PCI-функции в DSDT (ISSUE-702, 2026-11-26).** У xHCI (`00:05.0`), NIC (`00:06.0`) и аудио (`00:07.0`) кода в таблице устройств нет, и новый код не вводится: handoff, его минорная версия и хеш ACPI-манифеста от этих опций не зависят. Прошивка перед сборкой таблиц (`acpi::install`) читает ECAM шины 0 (`pci::intx_routes`): для каждой строки таблицы платы `pci::INTX_FUNCTIONS` — слот 5, класс `0C0330`, окно 16 KiB, GSI 17; слот 6, `020000`, 128 KiB, GSI 18; слот 7, `040300`, 16 KiB, GSI 19; слот 8, `010802`, 16 KiB, GSI 20 — функция 0 с этим классом в этом слоте даёт маршрут: адрес BAR0 читается без зондирования (memory BAR, 32 или 64 бита). Функция с другим классом в слоте или пустой слот — не opt-in функция, маршрута нет. **Политика для присутствующей функции, которую DSDT описать не может, одна — отказ:** I/O BAR, зарезервированный тип, нулевой адрес или окно выше 4 GiB (`pci::intx_routes` → `Err(слот)`) и окно, которое отвергает `BoardManifest::with_pci_function` (не степень двойки, не выровнено по размеру, пересекает ECAM, окно NVMe или другую функцию; слот > 31 или повтор; GSI вне 16…23; нет записей ECAM и IOAPIC — `ManifestError::BadPciFunction`), одинаково срывают установку ACPI (`LOAD_ERROR`, остановка 79, как при ошибке записи NVMe): ошибка платы не должна молча терять устройство. DSDT добавляет в `PCI0._CRS` по одному `DWordMemory` (producer, fixed, read-write) на функцию и в `PCI0._PRT` по записи `{(slot << 16) | 0xFFFF, 0, 0, GSI}` — после NVMe, в порядке слотов. Без opt-in функций DSDT байт в байт прежний. Предсобранный blob Linux direct (`STAGE4_DEVICES`, `LINUX_NVME_DEVICES`) скана не делает; Linux direct opt-in функции не принимает. Слот, класс, размер окна и GSI — контракт платы, записанный и в `od-machine` (`XHCI_*`, `NIC_*`, `HDA_*`): при изменении правятся обе стороны. Защита от расхождения: литеральная таблица в прошивке (`pci::tests::the_intx_table_is_the_board_contract`) и таблица слотов 5–7 в `od-machine` (`firmware_board::tests::pci_intx_table`: сверка с константами моделей и с тем, что видно через ECAM собранной платы — класс в слоте, тип и адрес BAR0, размер зондом). Slot 8 отдельно проверяют host-тесты `tools_pci_*` на topology и GSI; выполнение ROM для tools не проверено; сквозной тест с настоящим ROM `the_rom_routes_the_opt_in_functions_in_its_dsdt` (`#[ignore]`, `OD_FW_ROM=<абсолютный путь к firmware.bin> cargo test --release --offline -p od-machine --lib the_rom_routes_the_opt_in_functions_in_its_dsdt -- --ignored`) запускает ROM в цикле прошивки (xHCI, NIC, аудио) и в Windows-варианте объединённого цикла (`linux_profile`, PCI NVMe и три функции), читает DSDT из `0xE_0000` (RSDP → XSDT → FADT `X_DSDT`) и сверяет `_PRT` и `DWordMemory` с константами `od-machine`. Этот тест нашёл ошибку первой версии: копия массива маршрутов по значению компилировалась в `rep movsd`, которого профиль ЦПУ прошивки (`run_boot`) не исполняет, и любая плата с `pci_ecam` и `acpi_tables` останавливалась на сборке DSDT; массив теперь передаётся ссылкой (`BoardManifest::pci_functions`).

**Код 8, PCI NVMe в Linux direct boot и в едином цикле прошивки (`version_minor = 3`; плата из ROM — с S7-32, срез D).** Под `FirmwareBoardConfig::nvme_pci` запись описывает апертуру BAR0/1 `[0xFC00_4000, 0xFC00_8000)`. Поля записи — `PRESENT`, `base = 0xFC00_4000`, `length = 0x4000`, `gsi = 16`, `irq_flags = 0b11`, `param0 = 4` (номер устройства на корневой шине 0), `param1 = 0`. `_PRT` публикует маршрут INTA → GSI 16, `_CRS` — окно памяти. PCI capability описывает отдельные страницы таблицы MSI-X и PBA внутри окна. Хеш ACPI-манифеста включает новую длину BAR, поэтому для платы нужен соответствующий ACPI blob. Handoff v1.3 используется загрузчиком Linux для проверки карты платы. Загрузчик образов UEFI этот профиль отклоняет. [Контракт NVMe](NVME_DEVICE.md#31-прерывания-pci). **Плата из ROM (S7-32, срез D, 2026-11-25).** Под `linux_profile` загрузчик ROM принимает `nvme_pci` (`od-runner boot-firmware --cpu-loop unified --nvme-pci`); без `linux_profile` по-прежнему отказ. Прошивка различает запись по адресу: при `base` = фиксированному окну `0xFC00_1000` — прежний драйвер; иначе берёт окно ECAM (код 7) и слот из `param0`, проверяет функцию (класс `010802`, 64-битный BAR0 памяти размера `length` по адресу `base`, `length` не меньше окна регистров и doorbell), зондирует BAR при выключенных MSE/BME, затем включает MSE и BME; при любой последующей ошибке восстанавливает регистр Command. Путь устройства контроллера — `PciRoot(0)/Pci(4,0)` (ACPI-узел `PNP0A03`, UID 0, затем PCI-узел), раздела и пространства имён — тот же префикс с узлами NVMe и HD; путь фиксированного окна прежний (узел memory-mapped). Фиксированное окно в этом режиме не обслуживается. Прерывания (INTx на GSI 16, MSI-X) в едином цикле ещё не доходят до гостя ([ISSUE-688](../KNOWN_ISSUES.md#issue-688)): прошивка опрашивает контроллер, этого достаточно до ExitBootServices.

### 6.4. Правило расширения и версии

- Новые поля добавляются только в конец заголовка (растёт `header_size`) или в конец записи (растёт `*_entry_size`), новые устройства — новыми кодами; каждое такое изменение повышает `version_minor` и описывается здесь с значением по умолчанию для старых minor.
- Несовместимое изменение повышает `version_major`.
- Прошивка принимает блок только при `version_major = 1` и `version_minor ≤ handoff_minor_max` своего образа. Для меньшего minor отсутствующие поля и устройства имеют значения по умолчанию из этого документа. Для неизвестной версии прошивка **останавливается с сообщением** (раздел 12), не пытаясь читать известную часть.
- `version_minor` выбирается по наиболее новой опции: несколько NVMe (2–4) — v1.20; COM2 при `agent_channel` — v1.19; SMP (если `vcpu_count > 1`) — v1.17; защищённый NVRAM с проверкой PE и PKCS7 — v1.16, защищённый NVRAM с проверкой PE и ROM v1.15 — v1.15, защищённый NVRAM с явно отключённым Secure Boot — v1.14, TPM — v1.13, `fs` — v1.12, `blk` — v1.11, `gop` — v1.10, `acpi` — v1.9, `rt` — v1.8, NVRAM — v1.7; FV-приложение `vars` — v1.6, `hello` или `ebs` — v1.5; RTC — v1.4, PCI NVMe — v1.3, ACPI — v1.2, NVMe — v1.1, базовая плата — v1.0. v1.18 зарезервирован: старые образы stage11 использовали его для multi-NVMe с иным поколением host-контракта, поэтому новая плата его не выдаёт и прошивка его отклоняет.
- v1.17 (S7-32 M1a-1) сохраняет layout v1.16 и использует существующее поле `cpu_count`: плата пишет `FirmwareBoardConfig::vcpu_count` только для `N > 1`, выбирает v1.17 и требует merged ROM capability `handoff_minor_max ≥ 19` (чтобы отличить SMP layout от устаревшего stage11 v1.17). Для `N = 1` сохраняется прежняя версия и прежние байты. Прошивка принимает `cpu_count = 1` для minor < 17 и `1..=4` начиная с v1.17. Этот minor не кодирует поддержку NVRAM, Secure Boot или PKCS#7; защищённый профиль остаётся независимым через `param1` записи NVRAM.
- v1.19 добавляет запись типа 11 для COM2 и расширяет заголовок с `0xB0` до `0xB8`: `security_features` (`u32`) находится по `0xB0`, `0xB4..0xB8` зарезервировано и равно нулю. Bit 0 требует PE enforcement, bit 1 включает проверку PKCS#7; неизвестные bits запрещены, PKCS#7 требует PE, PE требует проверенный защищённый NVRAM. При нулевых bits COM2 разрешён без NVRAM. Плата выдаёт v1.19 только при `agent_channel`; ROM должен объявлять `handoff_minor_max ≥ 19`.
- v1.20 сохраняет расширенный заголовок v1.19 и разрешает от двух до четырёх записей типа 8 с отдельным контроллером на каждую. COM2 остаётся необязательным; для профиля с агентом также требуется корректная запись типа 11. Повтор типа 8 означает несколько экземпляров NVMe, а не новый тип.
- Старые stage11 handoff v1.17 (COM2) и v1.18 (multi-NVMe) имеют несовместимую семантику и не принимаются новой прошивкой. Host должен проверять capability ROM, а не только числовой minor, перед использованием новых layout.
- `boot-firmware --fv-app hello|ebs|vars` задаёт `fv_app`. Образу нужен `handoff_minor_max ≥ 5` для `hello` и `ebs`, `≥ 6` для `vars`, иначе машина отклоняет его до запуска vCPU. Без выбора сохраняются версия и байты handoff для тех же устройств. В v1.5–v1.7 обе таблицы начинаются за `0xA8` или далее, CRC охватывает расширение.
- Подключение NVRAM требует `handoff_minor_max ≥ 7`. В v1.7 и v1.8 присутствуют слот устройства 5 и один регион типа `NVRAM` того же размера и адреса. `owner_device` равен индексу этой записи. В v1.7 допустимы селекторы 0–3.
- `boot-firmware --fv-app rt` выбирает v1.8 и требует `handoff_minor_max ≥ 8`. Заголовок остаётся длиной `0xA8`. Профиль `rt` использует селектор 4 и требует записи ACPI fixed hardware и RTC/CMOS вместе с устройством NVRAM. Runner задаёт начальное UTC-время RTC `2024-01-01 00:00:00`. Успешная остановка `rt` даёт в отчёте `exit = "stopped"` и `stop_reason = "Shutdown"`.
- `boot-firmware --fv-app acpi` выбирает v1.9 и требует `handoff_minor_max ≥ 9`. Селектор 5 требует ACPI fixed hardware и двух ACPI reservation. RTC, ECAM и NVRAM описываются, когда присутствуют. Тестовый профиль runner включает PM, RTC и ECAM и передаёт фиксированные тестовые UUID и serial.
- `boot-firmware --fv-app gop` выбирает v1.10 и требует `handoff_minor_max ≥ 10`. Заголовок остаётся длиной `0xB0`. Селектор 6 требует записи дисплея `PRESENT` и её регионов регистров и framebuffer. `--framebuffer-out <file>` сохраняет кадр после успешного возврата тестового приложения из `StartImage`. Отчёт включает геометрию, формат, поколение, число смен режима и SHA-256 файла. [Профиль GOP](UEFI_PROFILE.md#gop).
- `boot-firmware --fv-app blk --nvme-image <raw>` выбирает v1.11 и требует `handoff_minor_max ≥ 11`. Заголовок остаётся длиной `0xB0`. Селектор 7 требует запись NVMe `PRESENT` с фиксированным MMIO. Runner загружает raw-образ в память и подключает его к пространству имён до запуска гостя. [Профиль хранения](UEFI_PROFILE.md#хранилище).
- `boot-firmware --fv-app fs --nvme-image <raw>` выбирает v1.12 и требует `handoff_minor_max ≥ 12`. Селектор 8 использует ту же форму заголовка и обязательную запись NVMe, что и селектор 7. Для успешной пробы `fs` исходный образ содержит ESP с `\EFI\BOOT\README.TXT`. [Профиль файловой системы](UEFI_PROFILE.md#файловая-система).
- `--tpm` и `--fv-app tpm` включают CRB и ACPI в runner и требуют `handoff_minor_max ≥ 13`. Заголовок остаётся длиной `0xB0`; селектор пробы равен 9. Присутствуют коды 6 и 9 и точная MMIO-запись, принадлежащая коду 6. Без FV-селектора и при наличии диска используется обычный boot manager. [Контракт TPM](VTPM.md#crb).
- `boot-firmware --nvme-image <raw>` без `--fv-app` включает фиксированный NVMe и пустую NVRAM, если снимок не передан. Прошивка использует boot manager после инициализации устройства. `--nvram-in <file>` восстанавливает host-снимок `ODNVBANK` v1. `--nvram-out <file>` сохраняет банки после первого запуска и добавляет `nvram_snapshot_sha256` в отчёт. При отсутствии диска и выбранного FV-приложения остаётся диагностическая загрузка прошивки. [Профиль boot manager](UEFI_PROFILE.md#boot-manager), [формат снимка](NVRAM_DEVICE.md#host-api).
- Номинальный цикл выполнения этой виртуальной платы длится 1 нс и начисляется за каждую завершённую инструкцию. Завершённый REP считается одной инструкцией. Ошибка без retirement не начисляет цикл. Время таймеров и ожидания учитывается отдельно. Эта частота задаёт номинальную частоту виртуального исполнения и независима от `tsc_hz` и скорости host.
- `od-runner dump-handoff-block --out <file> [--fv-app <app>]` пишет те же запечатанные байты, которые получит гостевая прошивка с выбранным профилем без NVRAM reboot. Образ ROM для выгрузки не нужен.
- Код 7 (S4-30c) лежит в слоте v1.0: с флагом `pci_ecam` `version_minor` остаётся `0`, `device_count = 7`, образу не нужен `handoff_minor_max ≥ 1`. Меняются только запись 7 (`PRESENT = 1`, поля выше) и таблица регионов: добавляется регион `MMIO` `[0xFC10_0000, 0xFC20_0000)` с `owner_device` = 6 (`region_count` и `total_size` растут на одну запись региона, 32 байта; CRC считается заново). Окно лежит в том же 2 MiB-блоке страниц, что регистры дисплея, поэтому `N` (раздел 4) не меняется. Без флага блок v1.0 прежний байт в байт (golden-тест `handoff_block_is_byte_identical_to_the_reference`). Машина на шине платы при этом не объявляет ни host bridge, ни одной PCI-функции; MCFG и PNP0C02 — S4-31, E820 и loader — S4-37.
- Машина собирает блок одним кодом из той же `MachineMemoryMap` и списка устройств, по которым строит шину (S7-03, п. 2); второго списка констант нет.

### 6.5. Проверки прошивки при входе

Прошивка проверяет в этом порядке и при первой ошибке останавливается с кодом раздела 12: `RDI`; `magic`; версию; `header_size` и `total_size`; CRC; смещения, количества и размеры записей (таблицы внутри `total_size`, не перекрывают заголовок и друг друга); регионы (типы известны: 1–10, а 11–12 только при `version_minor ≥ 2`, сортировка, отсутствие перекрытий, выравнивание, ширина 36, константы раздела 2, `FIRMWARE_SHADOW` = `link_base` и `image_size` самого образа); устройства (типы 1–7 ровно по одному разу, тип 10 обязателен в v1.4, код/флаги/диапазоны/параметры соответствуют выбранному типу); `cpu_count = 1` при minor < 17 и `1..=4` при minor ≥ 17; `tsc_hz ≠ 0`; `serial_len` и символы; нули в зарезервированных полях и, для v1.5–v1.7, допустимое значение `fv_app`.

### 6.6. CRC-32

Везде в этом документе — CRC-32 IEEE 802.3 в отражённой форме: полином `0xEDB8_8320`, начальное значение `0xFFFF_FFFF`, финальный XOR `0xFFFF_FFFF` (контрольное значение для ASCII `123456789` — `0xCBF4_3926`).

## 7. Решение 2: состояние при вызове EFI-образа

**Выбрано:** прошивка вызывает каждый EFI-образ (entry point через `StartImage`) и каждую функцию, которую образ ей передал (notify-функции событий и т. п.), в следующем состоянии; все функции таблиц и протоколов прошивки объявлены `extern "efiapi"`.

- Long64, CPL0, один процессор; страничная трансляция по **собственным** таблицам прошивки (S7-04), только 4 KiB, identity (`VA = PA`) для всех записей UEFI memory map, включая MMIO, ROM, NVRAM и framebuffer; листья ROM — `P|NX`, как во временных таблицах (нормативно, раздел 3.1).
- `CR0 = 0x8001_0033` (EM = 0, TS = 0, MP = 1, NE = 1), `CR4 = 0x0000_0620` (PAE, OSFXSR, OSXMMEXCPT), `EFER = 0x0D00`. Это состояние вызова образа, а не входа: при входе `CR4 = 0x0000_0020` (раздел 5). OSFXSR/OSXMMEXCPT прошивка ставит одной записью `MOV CR4` в начале S7-04, до первого вызова образа.
- x87 FCW = `0x037F`, MXCSR = `0x1F80` по UEFI 2.11 §2.3.4.
- `RFLAGS`: DF = 0, IF = 1 на `TPL_APPLICATION`; при `RaiseTPL(TPL_HIGH_LEVEL)` IF = 0, при возврате ниже — IF = 1. Источников прерываний в v1 нет (раздел 8), поэтому IF = 1 ничего не доставляет; IDT прошивки имеет обработчик для каждого из 256 векторов, исключение или неожиданный вектор — останов с кодом `0x10`.
- Сегменты плоские из GDT прошивки: `CS = 0x08` (64-битный код, DPL 0), `SS = DS = ES = FS = GS = 0x10` (данные). Переход выполняется через `LRETQ` и загрузку сегментных регистров в paged Long64.
- Стек прошивки занимает 256 KiB `EfiBootServicesData` с неотображённой guard-страницей 4 KiB ниже. Каждый активный `StartImage` выделяет отдельный стек такого же размера с собственной guard-страницей. При входе в образ свободно не меньше 128 KiB. Перед `CALL` `RSP mod 16 = 0`, вызывающий выделяет 32 байта shadow space. На входе в образ `(RSP + 8) mod 16 = 0`.
- ABI Microsoft x64: аргументы `RCX, RDX, R8, R9`, далее стек; результат `RAX`; сохраняемые `RBX, RBP, RDI, RSI, R12–R15, XMM6–XMM15`. Entry point образа: `RCX = ImageHandle`, `RDX = *EFI_SYSTEM_TABLE`. `extern "C"` (System V) для интерфейсов UEFI запрещён (план §3, п. 10).

UEFI 2.11 §2.3.4 задаёт исходное состояние для EFI-образа. Значения CR0/EFER совпадают с уже принятым handoff S4-32a; `CR4 = 0x620` входит в допустимую маску `CR4_ALLOWED` `page_walk.rs`.

При явном чтении Word, Dword или Qword через границу 4 КиБ профиль
firmware переводит обе страницы и собирает значение из RAM или
framebuffer. Чтение выставляет биты Accessed. Если вторая страница
недоступна, страничный отказ содержит её адрес. Сохранённый RIP
указывает на прерванную инструкцию, регистр назначения сохраняет
прежнее значение. [Проверки S7-06](../reports/STAGE_7_REPORT.md#s7-06--гостевой-дайджест-authenticode).

**Исполнитель:** S7-04 (GDT/IDT, CR4, стек, собственные таблицы), S7-05 (TPL/IF, сверка §2.3.4), S7-06 (вызов entry point образа).

**Зависимость:** допуск FP-битов CR4 переиспользует маску `Cr4Profile::FpInitLong64V1` (S2-25b). В S7-04 прошивка записывает CR4 гостевой инструкцией `MOV CR4` после установки своего стека и таблиц. Инициализация x87/MXCSR и IF/TPL входят в S7-05.

**Текущее состояние S7-04.** После активации собственных CR3 и RSP прошивка устанавливает GDT и селекторы, заполняет собственную IDT из 256 interrupt gates с IST=0, загружает IDTR и устанавливает `CR4=0x620`. Профиль доставляет `INT3`, `#UD`, `#NP`, `#SS`, `#GP` и `#PF` страничной трансляции через эту IDT. При `IF=0` ближайшая выполненная инструкция или вход в обработчик снимает interrupt shadow от `MOV SS`. Stubs направляют номера векторов общему останову `0x10`, который очищает DF и выравнивает стек перед вызовом Rust. Отказ доставки возвращается как диагностическая ошибка кванта с исходным исключением и причиной отказа. [Проверки S7-04](../reports/STAGE_7_REPORT.md#s7-04--остальные-синхронные-исключения-и-приёмка). [Intel SDM, Vol. 3C](https://cdrdv2-public.intel.com/825750/326019-sdm-vol-3c.pdf).

**Исторический blocker S7-04 — переход на селекторы прошивки** (проверено по коду и контрактам на `feat/s9-stage`, `c1ae3dd`). Для `CS = 0x08` нужен far return (`LRETQ`, `48 CB`) или `IRETQ` с кадром CPL0→CPL0 в paged Long64; для `SS/DS/ES/FS/GS = 0x10` — загрузка сегментных регистров с чтением дескрипторов GDT через страничную трансляцию. На момент проверки:

- `LRETQ` есть только как локальный профиль интерпретатора `od-isa` `LretqProfile::SameCpl0ValidFrameV1` (`CPU_CONTRACT.md`, S2-27l) и в `od-machine` не подключён (ни paged-, ни identity-путь).
- Paged `IRETQ` в `od-machine` есть только в узких профилях: возврат из `#PF`-обработчика после точной последовательности `LEA RSP,[RSP+8]; IRETQ` (S4-19e1) и синтетический выход CPL0→CPL3 (S4-20a, требует нулевых DS/ES/FS/GS); `run_same_cpl0_iretq` (S4-27b) работает только на flat identity-пути диагностической сессии.
- `MOV DS, AX` (`8E D8`, S2-27b) и `MOV ES, AX` (`8E C0`, S2-27c) — только локальные профили `od-isa` для CPL0; `MOV FS, AX`/`MOV GS, AX` (S2-22f/h) — только CPL3; `MOV SS` нет совсем. В paged-сессии `od-machine` ни одна загрузка сегментного регистра не подключена.
- Flat probe S4-32a исполняет только `MOV RAX,[RBX]`, `OUT DX,AL`, `HLT` и сегментов не меняет. Базовый paged-профиль `PagedCpl0ProbeV1` после решения S7-03 добавляет только `MOV r8,imm8` и `MOV r16,imm16` (`CPU_CONTRACT.md`, «Расширение S7-03»); этот blocker он не снимает.

S7-04 закрыл зависимость firmware-профилем `PagedCpl0FirmwareBootV1`. ROM загружает собственные GDT и IDT и переходит на свои селекторы до запуска EFI-образа. [Карта памяти и нативный запуск](../reports/STAGE_7_REPORT.md#s7-04--начальная-карта-памяти-uefi).

## 8. Решение 3: модель таймеров и событий

**Выбрано:** вариант (а) — опрос TSC в фиксированных точках, документированное отклонение от §2.3.4. Рекомендация плана подтверждена. Переход на вариант (б) — прерывания LAPIC timer — после принятия на этапе 4 доставки IRQ в paged-пути (S4-27), пробуждения из `HLT` и APIC timer (S4-28); переход — новая версия этого документа и `UEFI_PROFILE.md`.

**Причина** (проверено 2026-11-07 на базе `feat/s9-stage` HEAD `c1ae3dd`, ответвлённой от `main` в `8e0dc10`, и на `main` HEAD `4dcc340`):

- База `feat/s9-stage`: доставка прерываний в CPU — только caller-driven диагностика `DiagnosticVcpuSession` (S4-27a — вход и первая инструкция обработчика, S4-27b — гостевой EOI и same-CPL0 `IRETQ`) на flat identity-пути; нет автоматического опроса, paged-доставки и пробуждения из `HLT`.
- `main` дополнительно содержит S4-27c (`6d4773f`, `run_sti_apic_quantum`: квант в одну инструкцию по профилю STI), S4-27d (`6484f1a`, `into_halt_wait`/`poll_apic`: явное ожидание после `HLT` и пробуждение по готовому вектору APIC при синхронном опросе вызывающим) и S4-27e (`4dcc340`, `run_apic_quantum`: обычный квант с бюджетом 1 и арбитражем одного вектора на границе). По `MACHINE_CONTRACT.md` в `main` все три среза — diagnostic API на flat identity-пути: они требуют сессии без CR0/CR3/CR4 (то есть не paged), бюджета в одну инструкцию и вызова на каждой границе; нет доставки внутри многоинструкционного кванта или JIT-блока, асинхронного поступления, общего планировщика, интеграции `HLT` с paged-сессией и источника таймера. Parent S4-27 в `STAGE_4.md` `main` открыт.
- APIC timer (S4-28) не начат ни в базе, ни в `main`; без него у варианта (б) нет источника прерываний.

Поэтому вывод одинаков для базы и для `main`: прошивка в paged Long64 не может получать прерывания таймера, и вариант (а) остаётся единственным исполнимым. Вариант (б) сделал бы S7-05 и весь первый срез blocked до приёмки S4-27 (paged-доставка в обычном прогоне) и S4-28. Срезы S4-27c–e этот вывод не меняют; при переходе на (б) они — основа, а не замена paged-доставки.

Правила варианта (а) (реализует S7-05):

- Источник времени — `RDTSC`; длительность в единицах 100 ns переводится в такты как `ceil(t × tsc_hz / 10^7)` с промежуточным 128-битным значением; `tsc_hz` — только из handoff block.
- В кванте исполнения прошивки `RDTSC` читает виртуальное время на входе
  в квант плюс одну наносекунду за каждую уже завершённую инструкцию.
  В такты переводится полное время, чтобы сохранялся дробный остаток между
  квантами. Общие часы начисляют это время один раз при завершении кванта.
  Ошибка переполнения оформляется как ошибка часов машины до записи
  результата `RDTSC`.
- Точки опроса: `RaiseTPL` (без диспетчеризации), `RestoreTPL` (диспетчеризация ожидающих notify с TPL выше нового), `WaitForEvent`, `CheckEvent`, `SignalEvent`, `SetTimer`, `Stall`, `OutputString`/`ClearScreen`/`SetCursorPosition` консоли, `ReadKeyStroke`; все сервисы BS, которые внутри поднимают и восстанавливают TPL, опрашивают через `RestoreTPL`.
- Опрос: просрочка каждого timer-события проверяется по TSC; периодическое событие перевзводится от предыдущего срока, а не от момента опроса; несколько просроченных периодов дают одно срабатывание.
- Ожидание (`WaitForEvent`, `Stall`) — активный опрос без `HLT`: в paged-пути нет пробуждения из `HLT` (S4-27d в `main` — только flat identity-диагностика, см. выше), поэтому в v1 `HLT` у прошивки — только окончательный останов (раздел 12).
- Watchdog (`SetWatchdogTimer`) использует тот же TSC и точки опроса.
  При просрочке во внутренней диагностике прошивка печатает код
  и пишет в reset-регистр ACPI fixed hardware из handoff (код 9).
  Машина фиксирует запрос сброса (`Stopped`, `Reset`), сам сброс выполняет `LoadedFirmwareBoard::platform_reset` ([раздел 12.1](#121-сброс-платы-внутри-процесса-s7-26a)).
- `ExitBootServices` останавливает все timer-события; после него прошивка не опрашивает.
- **Последствие отклонения** (S7-05 записывает в `UEFI_PROFILE.md`): образ, который ждёт notify timer-события в цикле без вызовов сервисов BS, не получит его; задержка notify равна интервалу между вызовами BS.

Требование к машине (реализует S7-03): виртуальное время в `od-machine` продвигается только явным `advance_time_ns` между квантами (`MACHINE_CONTRACT.md`, «Caller-driven virtual clock»). Подкоманда `boot-firmware` после каждого кванта продвигает время на `retired_instructions × 1 ns` — детерминированно, без host wall-clock. Для плат с `acpi_pm` `run_boot` добавляет тик 1 мкс на каждое гостевое чтение `PM_TMR` (`MACHINE_CONTRACT.md`, раздел ACPI, `PM_TMR`); квант заканчивается после такого чтения, поэтому `FirmwareRunReport.quanta` растёт на каждое такое чтение (видимое изменение поля отчёта). Без этого `Stall` и таймеры прошивки не завершаются. Значения `tsc_hz` и шага времени печатаются в отчёте прогона.

При исполнении firmware байтовые обращения к данным RTC используют логическую отметку текущей инструкции `quantum_start_ns + retired_before × 1 нс`. Время вычисляется при обращении к устройству. Общее время начисляется между квантами. [Порты и границы RTC](MACHINE_CONTRACT.md#явно-отсутствующие-порты-s4-29b).

**Исполнитель:** S7-05 (события, TPL, `Stall`, запись отклонения), S7-03 (продвижение времени в runner), S7-07 (опрос в консоли).

## 9. Решение 4: перемещение RT-части после `SetVirtualAddressMap`

**Выбрано:** отдельный перемещаемый RT-образ — PE32+ с `.reloc`, subsystem `EFI_RUNTIME_DRIVER` (12), в firmware volume внутри образа ROM. Static-PIE всей прошивки с собственной таблицей relocations отклонён.

**Причина:** при одной компоновке нельзя гарантировать, что весь код, достижимый из RT (мономорфизации, `core::fmt`, `memcpy`, vtables), попадёт в RT-секции, а не в BS-память, которую ОС заберёт после `ExitBootServices`; отдельная единица компоновки даёт это по построению. Тот же собственный PE loader (S7-06), проверенный на битых образах, загружает RT-образ и применяет его relocations; второго формата relocations не появляется. PE32+ с `.reloc` даёт штатный target `x86_64-unknown-uefi` + `lld-link`, который S7-01 уже вводит для тестовых EFI-приложений; собственный упаковщик ELF→PE не нужен.

Правила (S7-01 — доказательство сборки PE32+ probe; боевой RT-образ и его размещение в FV — S7-11 (зависит от S7-06); S7-06 — загрузка, S7-11 — применение):

- Основной образ ROM — плоский, компонуется по `0x0020_0000`, исполняется только до `ExitBootServices` и relocations не имеет.
- RT-образ: весь образ — `EfiRuntimeServicesCode`; его пул — отдельный диапазон `EfiRuntimeServicesData`, выделенный до `ExitBootServices`; после EBS RT-образ не вызывает BS и не обращается к BS-памяти. Указатели в BS-память RT-образ не хранит. Переменные (S7-09/S7-10/S7-24, включая проверку authenticated variables криптобиблиотеками D9) живут в RT-образе; BS-ядро вызывает их через `gRT`.
- PE loader оставляет `.reloc` в загруженном образе и сохраняет RVA и физическое значение каждого слова `IMAGE_REL_BASED_DIR64` в отдельном журнале в `EfiRuntimeServicesData`. Загрузчик поддерживает раздельные разрешения страниц PE независимо от единого типа `EfiRuntimeServicesCode` в EFI-карте. Сборщик требует непустую `.reloc` у встроенного RT-драйвера.
- `SetVirtualAddressMap` сначала проверяет карту и каждый диапазон RT-образа. Затем оно сигналит `EVT_SIGNAL_VIRTUAL_ADDRESS_CHANGE` в физическом режиме. Обработчики переводят динамические указатели через `ConvertPointer`, включая корень драйвера, пул переменных и окно NVRAM. После уведомлений PE loader повторно применяет DIR64 к словам, сохранившим исходное физическое значение. Драйвер не пишет CR0 (S7-31k): запись fixup идёт через физические алиасы образов, поэтому они должны быть записываемыми. Linux отображает runtime-регионы с правом записи на время `SetVirtualAddressMap`; на собственных таблицах прошивки образы записываемы, потому что при `ExitBootServices` прошивка снимает с них защиту от записи, сохраняя исполняемость (так же поступает EDK2; S7-31l). Затем драйвер публикует указатели в EFI Runtime Services и System Table и пересчитывает их CRC. Слоты `SetVirtualAddressMap` и `ConvertPointer` сохраняют физические адреса. [UEFI 2.11, §8.4](https://uefi.org/specs/UEFI/2.11/08_Services_Runtime_Services.html#virtual-memory-services).
- Окончательная EFI-карта включает `EFI_MEMORY_RUNTIME` для PE, пула, системной и конфигурационных таблиц, строк поставщика, журнала fixup, записей событий и окна NVRAM типа `EfiMemoryMappedIO`. Во время смены карты ОС сохраняет физические отображения и предоставляет виртуальные. Каждый RT-образ переносится с единым смещением. После успешного перехода ОС может снять физические отображения.
- S7-01 использует `x86_64-unknown-none` для основного образа ROM и `x86_64-unknown-uefi` для PE32+ EFI probe. Отдельный RT-образ собирается как EFI-драйвер тем же target, что и EFI-приложения.

**Исполнитель:** S7-01 (доказательство сборки PE32+ probe; боевой RT-образ и его размещение в FV — S7-11, зависит от S7-06), S7-06 (загрузка subsystem 12 в `EfiRuntimeServicesCode`), S7-11 (боевой RT-образ и размещение в FV, `SetVirtualAddressMap`, `ConvertPointer`, тест `rt` с неидентичным отображением).

## 10. Владение памятью

- Прошивка пишет только в RAM (свою и выделенную своим аллокатором), окно NVRAM и регистры устройств из таблицы устройств с `PRESENT = 1`; в ROM не пишет никогда.
- Регион `HANDOFF` прошивка только читает; ACPI/SMBIOS строит из прочитанных значений (S7-13), не из констант.
- Перевод регионов в типы UEFI memory map — таблица раздела 6.2; UEFI memory map, E820 (этап 4) и ACPI описывают одну и ту же карту.
- После `ExitBootServices` прошивка использует только RT-образ, его пул и окно NVRAM; единственное исключение — финальная строка COM1 в `ResetSystem` (раздел 12) до появления reset register.

## 11. Консоль COM1

Консоль прошивки — COM1 по bounded polling-профилю `uart16550.rs` (`MACHINE_CONTRACT.md`, «Bounded COM1 polling UART»):

- Только байтовые `IN AL,DX` и `OUT DX,AL` с портом в `DX` (другие формы I/O не поддержаны CPU-профилем); порт — из записи устройства 1.
- Инициализация: `LCR = 0x80` (DLAB), `DLL = 0x01`, `DLM = 0x00`, `LCR = 0x03` (8N1). IER, FCR и MCR не записываются (IER должен оставаться нулём, FIFO выключен). Машина при входе уже оставляет COM1 в этом конечном состоянии (раздел 5); повторная инициализация прошивкой допустима и его не меняет.
- Передача: перед каждой записью THR прошивка опрашивает `LSR.THRE` (`0x20`) до `65536` раз. При исчерпании опросов диагностика пропускает байт, а Simple Text Output возвращает `EFI_DEVICE_ERROR`. Перенос holding → shift и завершение передачи делает runner (S7-03) между квантами: в `uart16550.rs` они происходят только по явным вызовам `transfer_holding_to_shift`/`complete_transmission` через `Uart16550Handle`, а запись THR при занятом holding отклоняется ошибкой устройства без изменения состояния.
- **Контракт кванта для TX (выбран вариант «квант заканчивается на записи THR»).** Если инструкция кванта сделала holding занятым (`OUT DX,AL` в THR при DLAB = 0), квант завершается на следующей границе инструкции; runner S7-03 переносит и завершает байт, записывает его в транскрипт и только потом продвигает время и начинает следующий квант. При выходе кванта по `Halted`, бюджету или ошибке runner так же забирает оставшийся байт holding/shift до разбора вывода. Механизм есть в машине уже сейчас: paged-квант проверяет caller-предикат STOP на каждой границе до бюджета (`MACHINE_CONTRACT.md`, S4-21b); остановки кванта по событию UART внутри машины нет, предикат реализует runner (способ узнать занятость holding через handle добавляет S7-03). Следствие: каждый первый опрос LSR после записи видит `THRE`, лимит `65536` при соблюдении контракта не достигается, и строки `OD-FW STOP`/`OD-FW RESET` (раздел 12) не теряются при любом размере кванта.
- **Почему не предел кванта по числу опросов:** число инструкций в цикле опроса зависит от компилятора и кода S7-04/S7-07, поэтому безопасный предел пришлось бы подбирать и перепроверять при каждой правке; ошибка подбора молча теряет последние байты, то есть именно строку останова. Цена выбранного варианта — один квант на байт консоли; для отладочной консоли v1 это приемлемо.
- Проверки: S7-03 — тест runner, где прошивка выводит строку длиннее одного кванта при большом бюджете и транскрипт совпадает побайтно; S7-07 — `OutputString` и строки раздела 12 доходят до транскрипта целиком, счётчик потерь консоли равен нулю.
- Приём: `serial_term` опрашивает `LSR.DR` и читает RBR только при наличии байта. Ранняя диагностика выводит один доступный байт в hex. После публикации `ConIn` вход обслуживают `ReadKeyStroke` и таймер опроса.
- Нормальный вход выводит `OD-FW version <версия Cargo>` после инициализации COM1. Затем в транскрипт попадают состояние загрузки и карта памяти. [Эталон и проверка](../testing/FIRMWARE.md#что-проверяет-s7-04-ядро-прошивки).
- Диагностика передаёт ASCII с концами строк `\r\n`. Вызовы `OutputString` передают поддерживаемые UCS-2 символы в UTF-8. [Профиль консоли](UEFI_PROFILE.md#консоль-com1).

## 12. Останов, коды состояния и сброс

Останов прошивки: строка на COM1, затем `CLI; HLT` в цикле. Это окончательное состояние: paged-сессия не выходит из `HLT`, а диагностическое пробуждение S4-27d (только в `main`, раздел 8) при IF = 0 остаётся в ожидании; runner видит `Halted`, забирает оставшийся байт UART по контракту кванта раздела 11 и разбирает последнюю строку.

- Формат: `OD-FW STOP code=0xNN detail=0xDDDDDDDDDDDDDDDD\r\n` (`detail` — смещение поля или значение, 16 hex-цифр).
- Коды: `0x01` — неверный `RDI`; `0x02` — magic; `0x03` — неизвестная версия (`detail = major << 16 | minor`); `0x04` — размеры; `0x05` — CRC; `0x06` — границы таблиц; `0x07` — регион; `0x08` — устройство; `0x09` — недопустимый `cpu_count` для minor; `0x0A` — `tsc_hz`; `0x0B` — серийный номер; `0x0C` — shadow не совпадает с link base/размером образа; `0x0D` — недопустимый `fv_app` (в `detail` исходное значение); `0x10` — исключение CPU или неожиданный вектор (`detail` = вектор); `0x21` — нет дальнейших boot-опций (`detail = 0` после успешного возврата выбранного `hello` или `vars`); `0x30` — внутренняя ошибка прошивки (panic handler).
- `ResetSystem` пишет значение в объявленный reset register для Cold/Warm/PlatformSpecific. Shutdown или отсутствующий reset register направляет запрос в PM1 S5 при наличии fixed hardware. При отсутствии fixed hardware или возврате из аппаратного действия прошивка пишет причину и `STOP code=0x22` с detail 1 или 2 соответственно, затем `CLI` и `HLT` навсегда. Диагностический вход также печатает исходные тип и статус. Перезагрузка целой машины — [раздел 12.1](#121-сброс-платы-внутри-процесса-s7-26a) (S7-26a).

Код `0x31` означает ошибку подготовки собственных таблиц. Значения
`detail` от 1 до 6 соответствуют отсутствию временного резерва,
отсутствию подходящего RAM-диапазона, отсутствию shadow, недопустимым
границам секций shadow, неверному размеру буфера и исчерпанию ёмкости
таблиц. Для неизвестного типа региона младшие 32 бита равны 7, старшие
содержат код типа.

Код `0x32` означает ошибку построения начальной карты EFI. Значение
`detail = 1` означает расхождение активного и ожидаемого root, `2` означает
отсутствие ожидаемого RAM-резерва. При нехватке буфера младшие 32 бита
равны 3, старшие содержат требуемое число записей.

Код `0x33` означает остановку диагностики аллокатора страниц. Значения
`detail` от 1 до 6 соответствуют недопустимому числу страниц,
недопустимому адресу, неверному типу памяти, отсутствию подходящего
диапазона, исчерпанию записей карты и переполнению `MapKey`. Значение
7 означает расхождение с ожидаемым результатом сценария.

Код `0x34` означает остановку диагностики pool. Значения `detail`
от 1 до 7 имеют тот же смысл, что для страничного аллокатора. Значения
8, 9, 10 и 11 соответствуют переполнению размера, недопустимому указателю,
недоступному заголовку и несогласованным полям заголовка.

Код `0x35` означает ошибку диагностики UEFI Boot Services. Значение
`detail = 1` соответствует заполнению и CRC-32 буфера, `2` — копированию,
сдвигу с перекрытием и CRC-32 результата. Значения от `3` до `10` относятся
к сервисам памяти. Они в порядке сценария отмечают запрос размера карты,
первый снимок, выделение страниц, ошибочное повторное выделение по занятому
адресу, выделение pool, снимок после выделений, освобождение и финальный
снимок. Значения от `11` до `16` относятся к диагностике базы
протоколов. Они отмечают выделение интерфейса, установку, поиск,
переустановку маркирующего интерфейса, удаление и освобождение
интерфейса. Значения от `17` до `22` относятся к открытиям протокола.
Они отмечают создание агентов, открытие владельцем, повторное открытие,
проверку конфликтов, читающее открытие и закрытие, затем удаление агентов. Значения
от `23` до `26` отмечают соответственно перечисление handles,
результат `LocateHandleBuffer`, копии GUID и сведения об открытиях. Значения
от `27` до `31` отмечают установку путей устройств, поиск длиннейшего
префикса, точное совпадение и фильтр протокола, повреждённый заголовок и
удаление, затем путь без совпадения и проверку выходного указателя. Значения
от `32` до `36` отмечают пустой список, установку из регистровых и стековых
аргументов, отказ при повторном GUID, проверку полного Device Path и
пакетное удаление. Значения от `37` до `40` относятся к событиям.
Они отмечают создание, маскирование и вложенный callback, ожидающее
уведомление и сигнал группы с закрытием из callback.
Значения от `41` до `44` отмечают регистрацию уведомлений, перечисление
по ключу, обратный вызов при установке и переустановке, затем пакетную
публикацию и отзыв ключей при закрытии события.
Значения от `45` до `48` относятся к созданию таймеров, выбору
события в `WaitForEvent`, маскированию таймера на повышенном TPL и
доставке с последующей отменой последующих срабатываний.
Значения от `49` до `52` отмечают выделение массива
конфигурационных таблиц, публикацию и уведомления, удаление записей и
повторное использование массива в `EfiRuntimeServicesData`.
Значения от `53` до `57` относятся к привязке handle и созданию
событий выхода, обработчикам, отказу со старым ключом карты, успешному
повтору и состоянию System Table после выхода.
Значения `58` и `59` относятся к разбору ACPI fixed hardware для
watchdog и вызовам `SetWatchdogTimer` через таблицу.
Значения от `60` до `63` относятся к выделению Runtime Services,
проверке runtime-страницы callback и карты, двум формам регистрации
смены виртуальных адресов, закрытию события и сохранению `MapKey`.
Значения от `64` до `66` относятся к созданию диагностического handle,
статусам сервисов образов, счётчика и контроллера, а также вызову
`GetVariable` через таблицу Runtime Services.
Значение `81` означает ошибку проверки дисплея, установки режима 0 или
публикации GOP после инициализации Boot Services. Значение `82` относится
к инициализации контроллера NVMe, обнаружению или публикации устройств
хранения. Значение `83` относится к установке Simple File System.
Значение `84` означает ошибку подготовки boot manager. Для `0x21`
значение `detail = 1` отмечает исчерпание опций boot manager.

Код `0x36` (S7-32, срез I) означает, что CPU объявляет MTRR
(`CPUID.01H:EDX[12]`), а таблица регионов handoff не допускает
корректной раскладки MTRR (`firmware/uefi/src/mtrr.rs`). Младший байт
`detail`: `1` — MAXPHYADDR из `CPUID.80000008H` вне 36..=52 (биты 39:32 —
значение); `2` — регион с RAM внутри UC-окна ниже 4 GiB (биты 63:8 —
его base); `3` — регион устройства, заканчивающийся выше 4 GiB (биты
63:8 — base); `4` — окну нужно больше пар, чем `IA32_MTRRCAP.VCNT`
(биты 39:32 — нужно, 47:40 — есть). Без MTRR в CPUID прошивка MSR MTRR не
трогает; сама проверка — `CPUID(1)` сразу после установки IDT и CR4 — исполняется
теперь на всех циклах (firmware-цикл, единые циклы Linux и Windows), той же
формой `push rbx; cpuid; pop rbx`, что и чтение Processor ID для SMBIOS. При
успехе на COM1 печатается
`OD-FW S7-32 MTRR enabled def_type=0x… uc_pairs=0x…`: тип по умолчанию WB с
`E = 1` (`0x806`, фиксированные MTRR выключены) и число UC-пар окна
устройств (от нижнего не-RAM региона до 4 GiB).

### 12.1. Сброс платы внутри процесса (S7-26a)

Запись `0x06` в reset register защёлкивает `MachineStopReason::Reset`; `run_boot` останавливается (`exit = Stopped`). Владелец платы вызывает `LoadedFirmwareBoard::platform_reset(kind)` и снова `run_boot`: плата, шина, часы и процесс те же, ничего не создаётся заново. Это заменяет временную схему, в которой runner собирал плату заново.

| Часть | Что происходит при сбросе |
|---|---|
| CPU и APIC | `reset_cpu_complex` (S6-24): BSP возвращается в состояние входа загрузчика (раздел 5, `EFER = FIRMWARE_EFER`), AP — `WaitForSipi`, LAPIC и маршруты IOAPIC в состоянии сброса. Корень обхода страниц платы снова `FIRMWARE_BOOT_PAGE_TABLES_GPA`: собственный `MOV CR3` прошивки переносит его в её таблицы |
| ROM и shadow | ROM читается заново (источник истины, раздел 3.1) и копируется в shadow `[0x0020_0000, 0x0060_0000)` |
| Handoff и таблицы | Блок handoff по `0x0010_0000` и исходные временные таблицы страниц (раздел 4) записываются заново: прошивка перезаписывает их при работе |
| RAM | `Cold`: каждый байт RAM region обнуляется, затем пишутся shadow, handoff и таблицы. `Warm`: RAM сохраняется, кроме этих трёх областей |
| UART COM1 | сброс регистров и недоставленного байта, затем та же настройка 8N1 и делителя, что при загрузке |
| Дисплей | сброс регистров и режима по DISPLAY_DEVICE.md 10; байты framebuffer и `generation` сохраняются |
| NVMe | очереди, features, события и регистры `CC`, `INTMS`, `AQA`, `ASQ`, `ACQ` (`NvmeHandle::platform_reset`); подключённый backend и диск сохраняются |
| ACPI PM | `PM1_STS`, `PM1_EN`, `PM1_CNT`, защёлка остановки и не принятый такт PM timer (`AcpiPmHandle::platform_reset`) |
| TPM CRB | `_TPM_Init` (`Tpm::init_at`): PCR, сессии, загруженные объекты и сохранённый контекст теряются; seed'ы, NV, постоянные объекты, `Clock` и счётчики остаются; локальность не выдана, команда в полёте сброшена. `TPM2_Startup(CLEAR)` посылает прошивка при каждой загрузке (как после первого включения), хост его не дублирует |
| NVRAM | регистры, staging и запись в полёте теряются, `POLICY_EPOCH` начинается с нуля; закоммиченные банки не трогаются |

Не сбрасываются: виртуальные часы (поэтому PM timer и RTC идут дальше: `virtual_ns` монотонен через сброс), закоммиченные банки NVRAM, постоянное состояние TPM, содержимое диска NVMe. HPET на плате нет, сбрасывать нечего.

**Остаточное поведение и обязанности (записано по ревью S7-26a, не закрыто).**
- *RTC/CMOS целиком, включая маску NMI (бит 7 порта `0x70`), выбранный индекс, `Status A/B` и 128 байт CMOS RAM, сброс переживает.* Основание: у реального MC146818 CMOS питается от батареи и сброс шасси его не трогает, а часы, от которых он считает время, не сбрасываются (`rtc_cmos.rs`, структура `RtcCmos`). Следствие: прошивка, которая включила маску NMI или записала в CMOS, видит это после сброса; текущая прошивка CMOS не использует. Если появится гость, которому нужен сброшенный CMOS, это отдельное решение.
- *`host_stop` (`Arc<AtomicBool>`, запрос остановки от хоста) не сбрасывается*: `platform_reset` снимает только признак `host_stop_honoured` последнего запуска. Если флаг был взведён, цикл CPL0 продолжает заканчивать кванты с пустым бюджетом (выход по бюджету); снять флаг — обязанность владельца платы.
- *`ResetSystem` не посылает `TPM2_Shutdown`.* Сброс платы — `_TPM_Init` без предшествующего `Shutdown`; поведение TPM (DA, `resetCount`, сохранённое состояние) после такого неупорядоченного выключения не описано и не проверено: [ISSUE-625](../KNOWN_ISSUES.md#issue-625). Первые два пункта — [ISSUE-626](../KNOWN_ISSUES.md#issue-626). Плата Linux и плата с Linux-профилем (PIT, пара 8259) `platform_reset` отклоняет (`Config`) до любых изменений: их сброс не реализован: [ISSUE-627](../KNOWN_ISSUES.md#issue-627).

**Выбор Cold/Warm.** Reset register один (`RESET_VALUE = 0x06`), и прошивка пишет его для `Cold`, `Warm` и `PlatformSpecific` (раздел 12, `rt/reset.rs`): запись в него — аппаратный сброс, то есть `Cold` (комментарий `rt/reset.rs`: плата реализует только холодный сброс). `Warm` доступен только через API платы (`PlatformResetKind::Warm`, runner `--reboot-kind warm`): он проверяет, что прошивка загружается на ненулевой RAM (`.bss` обнуляет startup-код, раздел «Вход текущего бинаря» в `firmware/uefi/README.md`).

**Проверка.** Единичные тесты `firmware_board::tests::platform_reset_*` и `cold_reset_*`, `tpm_crb::tests::platform_reset_*`, `od-tpm` `init_at_*`; runner `boot-firmware --fv-app reboot --reboot-cycles N [--reboot-kind cold|warm]` и `tests/system/firmware_reset_smoke.py` ([FIRMWARE.md](../testing/FIRMWARE.md)). Приложение `reboot` (`fv_app = 10`) читает и увеличивает переменную `ODBootCount` (NV + runtime), печатает значение и PCR0 на COM1 и вызывает `ResetSystem(Cold)`. Опция `--nvram-reboot-out` остаётся отдельным сценарием: она пересоздаёт плату из снимка NVRAM, а не сбрасывает её.

## 13. Что прошивка гарантирует и чего нет

Гарантирует (после реализации S7-03…S7-11): не меняет карту платы; не пишет вне разрешённого в разделе 10; не показывает framebuffer, MMIO, ROM, NVRAM и handoff block как `EfiConventionalMemory`; строит собственные таблицы страниц и не зависит от временных; после `ExitBootServices` трогает только RT-регионы; неизвестную версию handoff block не угадывает.

Не гарантирует: MP Services и параллельное SMP (ограниченный Windows SMP с чередованием описан ниже); legacy BIOS/CSM, real mode, reset vector; сетевую загрузку (PXE, HTTP boot, SNP — вне профиля v1, решение D1); large pages в собственных таблицах; прерывания таймера до перехода на вариант (б); S3/S4 resume, capsule update, обновление прошивки из гостя.

## 14. Сводка решений

| № | Вопрос | Вариант | Причина | Реализует |
|---|---|---|---|---|
| 1 | Исполнение из ROM | (а) shadow в RAM `[0x0020_0000, 0x0060_0000)`, ROM read-only | Backing, page generations и fetch в машине только для RAM | S7-03, S7-04, S7-26 |
| 2 | Состояние при вызове образа | §2.3.4: identity 4 KiB, `CR4 = 0x620`, DF = 0, IF = 1, стек ≥ 128 KiB, выравнивание 16, `efiapi` | ABI-переход устанавливает FCW 0x037F и MXCSR 0x1F80. В нативной загрузке подтверждён запуск EFI-образов этим путём. | S7-04, S7-05, S7-06 |
| 3 | Таймеры и события | (а) опрос TSC в точках раздела 8; переход на (б) после S4-27/S4-28 | Нет paged-доставки IRQ, paged `HLT` wakeup и APIC timer; верно для `feat/s9-stage` `c1ae3dd` и для `main` `4dcc340` (S4-27c–e — только flat identity-диагностика) | S7-05, S7-03, S7-07 |
| 4 | RT после `SetVirtualAddressMap` | Отдельный PE32+ RT-образ с `.reloc` | Замыкание RT-кода по построению; один PE loader | S7-01, S7-06, S7-11 |

## 15. Проверка адресов (вычислено `python3`, 2026-11-07)

- ROM `[0xFFC0_0000, 0x1_0000_0000)`, NVRAM `[0xFF00_0000, 0xFF04_1000)` и handoff `[0x0010_0000, 0x0011_0000)` не пересекают `[0xF400_0000, 0xFC00_1000)`, `[0xFEC0_0000, 0xFEC0_1000)`, `[0xFED4_0000, 0xFED4_5000)`, `[0xFEE0_0000, 0xFEE0_1000)` и друг друга; ROM и NVRAM лежат внутри `0xFF00_0000–0xFFFF_FFFF`.
- RAM ниже 4 GiB заканчивается не выше `0xF400_0000`; boot reservations заканчиваются ниже `0x0060_0000 + 0x0800_C000 = 0x0860_C000` и при минимальной RAM — в `0x0066_E000 < 0x0800_0000`.
- Все окна ниже `2^32`, верхняя RAM ≤ `2^36`: карта совместима с `MachineMemoryMap::new(36, …)`; ни одного `Framebuffer` больше двух, их начала и длины кратны 4 KiB и не больше `0x0240_0000`.


## 16. Current S7-04 runner boundary (2026-11-16)

The firmware image enters through the implemented exact `PagedCpl0ProbeV1` profile; after ISSUE-261 it retires 8,954 instructions and stops at firmware RIP `0x2015D6` on `45 8D 7A F3` (`LEA R15D,[R10-0x0d]`, ISSUE-262). COM1 is still empty. ISSUE-248 admits only exact `49 39 D2` (`CMP R10,RDX`) in the base profile: REX.B selects R10 as qword destination and opcode 39 compares it against RDX, updating shared arithmetic flags and definedness without writing a GPR. Final-byte fetch faults are atomic; neighbor register/REX/width/prefix forms, CPL3 and other profiles remain unsupported. ISSUE-247 admits only exact `4C 8D 51 08` (`LEA R10,[RCX+8]`) in the base profile: REX.R selects qword R10, the shared effective-offset calculation wraps RCX+8, and no memory access or canonicality check occurs. Flags/definedness and other GPRs are preserved; final-byte fetch fault is atomic. Neighboring forms, CPL3 and other profiles remain unsupported. ISSUE-246 admits only exact no-prefix `0F 87 CD 02 00 00` (`JA rel32 +0x2cd`) in the base profile: signed displacement from next RIP, taken when CF=0 and ZF=0, preserving flags/definedness and validating canonicality only when taken. Final-byte fetch fault is atomic; neighboring displacements/conditions, prefixes, CPL3 and other profiles remain unsupported. ISSUE-245 admits only exact `48 39 D6` (`CMP RSI,RDX`) in the base profile: opcode 39 compares qword RSI−RDX, writes no GPR and uses shared arithmetic flag and definedness semantics; the final-byte fetch fault is atomic. Other operand orders/widths, reverse opcode, prefixes, CPL3 and other profiles remain unsupported. ISSUE-244 admits only exact `48 8D 71 04` (`LEA RSI,[RCX+4]`) in the base profile: qword RCX+4 wrapping effective offset is written to RSI with no memory access or canonicality check. Only RSI/RIP change; other GPRs, flags and definedness are preserved, and final-byte fetch faults do not retire. Neighboring forms, CPL3 and other profiles remain unsupported. ISSUE-243 admits only exact `48 89 F0` (`MOV RAX,RSI`) in the base profile: opcode 89 copies the ModRM reg source RSI to the qword r/m destination RAX. Other GPRs, flags and flag definedness are preserved; final-byte fetch faults do not retire. Neighbors, CPL3 and other profiles remain unsupported. ISSUE-242 admits only exact no-prefix `0F 84 49 01 00 00` (`JZ rel32 +0x149`): signed rel32 is added to next RIP, ZF and definedness are preserved, and canonicality is checked only for a taken target. Tests cover taken target `0x2016bd`, fall-through `0x201574`, noncanonical taken target, and fetch fault on the last displacement byte. Neighbor conditions/displacements, operand/REX prefixes, CPL3 and other profiles remain unsupported. ISSUE-241 admits only exact qword `4D 85 C0` (`TEST R8,R8`): no GPR result is written, CF/OF clear, SF/ZF/PF follow the qword result, and AF is undefined with its concrete bit retained. Unrelated flags and definedness remain unchanged; fetch faults do not retire the operation. Neighboring registers, widths, prefixes, CPL3, and other profiles remain unsupported. ISSUE-240 admits only exact bare `50` (`PUSH RAX`): it pushes the original qword RAX through the tracked stack-write path, committing RSP/RIP only after success while preserving other GPRs and flags/definedness. Four-level machine tests cover accessed/dirty bits and same-page WP atomicity; prefix, other-register, CPL3 and other-profile forms remain unsupported. ISSUE-239 admits only exact unprefixed `E8 79 05 00 00` (`CALL rel32 +0x579`): at RIP `0x200fe2` it targets `0x201560` and pushes return RIP `0x200fe7` through the tracked qword stack-write path. RSP/RIP commit only after a successful write; four-level machine tests cover accessed/dirty effects and same-page WP fault atomicity. CPL3, other profiles, prefixed, indirect, and neighboring displacement forms remain unsupported. ISSUE-238 admits only exact `4D 89 E1` (`MOV R9,R12`): REX.R/B select R12 as source and R9 as qword destination, preserving flags/definedness and all other GPRs. ISSUE-237 admits only exact `4D 89 F0` (`MOV R8,R14`): REX.R/B select R14 as source and R8 as qword destination, with other GPRs and flags/definedness preserved. ISSUE-236 admits only exact `4C 89 F9` (`MOV RCX,R15`): REX.R selects R15, RCX receives all 64 bits, and flags/definedness and other GPRs are preserved. ISSUE-235 admits only exact `48 8B 54 24 30` (`MOV RDX,qword ptr [RSP+0x30]`): it reads a qword through the tracked memory path and commits RDX/RIP only on success; successful four-level read sets accessed bits without setting dirty bits. ISSUE-234 admits only exact `48 8B 74 24 10` (`MOV RSI,qword ptr [RSP+0x10]`): it reads a qword through the tracked memory path and commits RSI/RIP only on success, preserving other GPRs and flags. ISSUE-233 admits only exact `48 8D 7C 24 18` (`LEA RDI,[RSP+0x18]`): it computes the qword effective offset from RSP, performs no memory access or canonicality check, and preserves flags/definedness and other GPRs. Before that, exact `89 1C 24` is admitted as dword `MOV [RSP],EBX` through the tracked dword write path; it preserves CPU registers and flags, with four-level A/D and write-protection atomicity covered. Before that, exact `76 22` is admitted as `JBE rel8 +0x22`, reading CF=1 or ZF=1, preserving flags and definedness, and checking canonicality only when taken. Before that, exact `4C 39 EF` is admitted as qword `CMP RDI,R13`, using opcode 39 Intel destination/source order and REX.R source selection; shared arithmetic flags/definedness update without GPR writes. Before that, exact `77 1A` is admitted as `JA rel8 +0x1a`, reading CF=0 and ZF=0, preserving flags/definedness, and checking canonicality only when taken. Before that, exact `48 39 E8` is admitted as qword `CMP RAX,RBP`, using opcode 39 Intel destination/source order, updating arithmetic flags/definedness and preserving all GPRs. Before that, exact `4C 01 E8` is admitted as qword `ADD RAX,R13`, preserving Intel destination/source direction, updating only RAX and arithmetic flags/definedness. Before that, exact `48 C1 E0 04` is admitted as qword `SHL RAX,4`, with raw ModRM `/4` pinned, shared shift count/result semantics, CF/PF/ZF/SF defined, AF/OF undefined, and only RAX changed. Before that, exact `4B 8D 04 64` is admitted as `LEA RAX,[R12+R12*2]`: REX.W/X/B and SIB select qword R12 base+index*2; wrapping effective-offset arithmetic changes only RAX/RIP, does not access memory or check canonicality, and preserves flags/definedness. Before that, exact `72 2A` is admitted as `JB/JNAE rel8 +0x2a`, reads CF only, preserves RFLAGS and definedness, and checks canonicality only when taken. Before that, exact `41 81 FD A0 00 00 00` (`CMP R13D,0xA0`, ISSUE-223) compares dword operands using shared arithmetic flags/definedness and preserves all GPRs. The preceding exact `48 89 44 24 08` (`MOV qword ptr [RSP+8],RAX`, ISSUE-222) uses the tracked qword store path; tested write-protection #PF prevents retirement/data commit and does not set leaf D, while cross-page/general rollback remains outside evidence (ISSUE-054). The preceding exact `74 59` (`JZ rel8 +0x59`, ISSUE-221) reads only ZF, preserves flags and definedness, and checks canonicality only for a taken target. The preceding exact `41 F6 C5 07` (`TEST R13B,7`, ISSUE-220) reads R13B through REX.B and shared byte TEST semantics without changing a GPR; it retains the concrete AF bit while marking AF undefined. The preceding exact `48 89 74 24 10` stores qword RSI to `[RSP+0x10]` through the tracked page-walk path, preserving GPRs and flags; like the preceding `48 89 54 24 30` store, the tested same-page write-protection #PF prevents retirement/data commit and does not set leaf D; cross-page/general rollback remains outside evidence (ISSUE-054). Before that, exact `48 89 54 24 30` stores RDX to `[RSP+0x30]`. Before that, exact `41 83 F8 30` is admitted as dword `CMP R8D,0x30`, using shared arithmetic flags/definedness and preserving all GPRs; before that, exact `74 D0` is admitted as `JZ rel8 -0x30`, reading only ZF, preserving flags and definedness, and validating canonicality only when taken; before that, exact `41 83 FC 07` is admitted as dword `CMP R12D,7`, using shared arithmetic flags/definedness and preserving all GPRs; before that, exact `74 35` is admitted as `JZ rel8 +0x35`, reading only ZF, preserving flags and definedness, and validating canonicality only when taken; before that, exact `85 C9` is admitted as `TEST ECX,ECX`, updating logical flags through shared 32-bit semantics, retaining the concrete AF bit while marking AF undefined, and leaving GPRs unchanged; before that, exact `44 8B 46 44` loads R8D through the tracked dword path; before that, exact `44 8B 66 40` loads R12D through the tracked dword path; before that, exact `44 8B 6E 3C` loads R13D through the tracked dword path. Before that, exact `77 3D` is admitted as `JA rel8 +0x3d`, testing CF=0 and ZF=0 while preserving flags and definedness and checking canonicality only for a taken target. Before that, exact `48 39 EF` is admitted as qword `CMP RDI,RBP`, using the shared arithmetic flags and definedness without changing GPRs. Before that, exact `4C 01 FF` is admitted as qword `ADD RDI,R15`, using the shared arithmetic result flags and definedness; among GPRs only RDI changes. Before that, exact `48 C1 E7 05` is admitted as qword `SHL RDI,5`, using the shared count mask, shift result flags and undefinedness. Before that, exact `4C 89 F7` is admitted as `MOV RDI,R14`, copying all 64 bits and preserving other GPRs and flags. Before that, exact `72 4C` is admitted as `JB/JNAE rel8 +0x4c`, checking CF, preserving flags and definedness, and checking canonicality only for a taken target. Before that, exact `41 81 FF A0 00 00 00` is admitted as `CMP R15D,0xA0`, applying dword CMP flag semantics without changing GPRs. Before that, exact `74 64` is admitted as `JZ rel8 +0x64`, preserving flags and definedness and checking canonicality only for a taken target. Before that, `41 F6 C7 07` tests `R15B & 7`, preserves GPRs and unrelated flags, and marks AF undefined through shared TEST semantics. `44 8B 7E 30` loads a dword from `[RSI+0x30]` into R15D through the tracked memory path; R15 is zero-extended after a successful read. The earlier `75 50` is admitted as `JNZ rel8 +0x50` with flags and definedness preserved and canonicality checked only for a taken target. This profile progress does not establish completion of handoff validation, page-table construction, allocator, memory map, or serial output. See the [CPU contract](CPU_CONTRACT.md) and [Stage 7 report](../reports/STAGE_7_REPORT.md).


ISSUE-249 admits only exact no-prefix `0F 87 D7 02 00 00` (`JA rel32 +0x2d7`) in the base paged profile. The branch tests CF=0 and ZF=0, adds signed rel32 to next RIP, preserves flags and definedness, and checks canonicality only for a taken target. Five focused tests cover the predicate/definedness matrix, target selection, taken-only canonicality, final-byte fetch fault, neighboring forms, CPL3 and profile isolation. Independent review approved with no findings.


ISSUE-250 admits only exact `48 8D 71 10` (`LEA RSI,[RCX+0x10]`) in the base paged profile. Qword LEA computes the wrapping effective offset and writes only RSI; it does not access memory or check canonicality. Flags and definedness remain unchanged. Four focused tests cover state/address cases, fetch-fault atomicity, neighbors, CPL3 and profile isolation. Independent review approved with no findings.


ISSUE-251 admits only exact no-prefix `0F 87 E4 02 00 00` (`JA rel32 +0x2e4`) in the base paged profile. The branch tests CF=0 and ZF=0, adds signed rel32 to next RIP, preserves flags and definedness, and checks canonicality only for a taken target. Five focused tests cover the condition/definedness matrix, target choice, taken-only canonicality, final-byte fetch fault, neighbors, CPL3 and profile isolation. Independent review approved with no findings.


ISSUE-252 admits only exact `4C 8D 51 18` (`LEA R10,[RCX+0x18]`) in the base paged profile. REX.R selects qword R10; LEA computes wrapping RCX+0x18 without memory access or canonicality checks. Other GPRs, flags and definedness remain unchanged. Four focused tests cover arithmetic/state, fetch-fault atomicity, neighbors, CPL3 and profile isolation. Independent review approved with no findings.


ISSUE-253 admits only exact no-prefix `0F 87 EE 02 00 00` (`JA rel32 +0x2ee`) in the base paged profile. It branches when CF=0 and ZF=0, adds signed rel32 to next RIP, preserves flags/definedness, and checks canonicality only when taken. Five focused tests cover predicate/definedness, target choice, taken-only canonicality, fetch fault, neighbors, CPL3 and profile isolation. Independent review approved with no findings.


ISSUE-254 admits only exact `48 8D 71 1C` (`LEA RSI,[RCX+0x1c]`) in the base paged profile. Qword LEA computes wrapping RCX+0x1c and writes only RSI, with no memory access or canonicality check; flags and definedness are preserved. Four focused tests cover arithmetic/state, fetch-fault atomicity, neighbors, CPL3 and profile isolation. Independent review approved with no findings.


ISSUE-255 admits only exact no-prefix `0F 87 FB 02 00 00` (`JA rel32 +0x2fb`) in the base paged profile. It branches iff CF=0 and ZF=0, adds signed rel32 to next RIP, preserves flags and definedness, and checks canonicality only when taken. Five focused tests cover predicate/definedness, target choice, taken-only canonicality, fetch faults, neighbors, CPL3 and profile isolation. Independent review approved with no findings.


ISSUE-256 admits only exact `4C 8D 51 20` (`LEA R10,[RCX+0x20]`) in the base paged profile. REX.R selects qword R10; LEA computes wrapping RCX+0x20 without memory access or canonicality checks. Other GPRs, flags and definedness remain unchanged. Four focused tests cover address/state, fetch faults, neighbors, CPL3 and profile isolation. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `JA rel32 +0x2a3` (ISSUE-257)

Base `PagedCpl0ProbeV1` admits only exact no-prefix `0F 87 A3 02 00 00`. The signed rel32 `+0x2a3` is added to next RIP; JA is taken iff CF=0 and ZF=0. RFLAGS and definedness remain unchanged, with canonicality checked only for a taken target. Final-byte instruction-fetch faults are atomic. Adjacent displacement/condition forms, prefixes, short branches, CPL3 and other paged profiles remain unsupported.

Five focused profile tests cover the CF/ZF truth table and definedness masks, target choice, taken-only canonicality, fetch-fault atomicity, neighboring forms, CPL3 and profile isolation. Firmware advances after 8,950 retired instructions to `0F B7 5C 24 40` (`MOVZX EBX,word ptr [RSP+0x40]`, ISSUE-258) at RIP `0x2015C5`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `MOVZX EBX,word ptr [RSP+0x40]` (ISSUE-258)

Base `PagedCpl0ProbeV1` admits only exact no-prefix `0F B7 5C 24 40`. The tracked word read at `[RSP+0x40]` zero-extends into EBX; RFLAGS and definedness are unchanged, and EBX/RIP commit only after a successful read. A noncanonical RSP-based address raises #SS before data access. A data read fault or final-byte instruction-fetch fault is atomic. Neighboring destination/displacement/SIB/base/width/prefix forms, CPL3 and other profiles remain unsupported.

Six focused tests cover successful read/state preservation, read and fetch faults, noncanonical stack address, neighbors, and CPL3/profile isolation. Firmware advances after 8,951 retired instructions to `44 8B 14 08` (`MOV R10D,dword ptr [RAX+RCX]`, ISSUE-259) at RIP `0x2015CA`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `MOV R10D,dword ptr [RAX+RCX]` (ISSUE-259)

Base `PagedCpl0ProbeV1` admits only exact `44 8B 14 08`. REX.R selects R10D; the no-displacement SIB uses RAX as base and RCX as scale-1 index with 64-bit address size. The tracked dword read zero-extends into R10D; only R10/RIP change, and flags/definedness are preserved. Failed data reads or final-byte instruction fetch faults do not commit state. Neighboring index/scale/base/displacement/prefix/width forms, CPL3 and other paged profiles remain unsupported.

Six focused tests cover exact register/address routing, high-bit zero-extension, preserved state, data and instruction-fetch faults, noncanonical effective address, neighbors and isolation. A four-level machine test confirms address/data, page-table accessed bits and no dirty/data writes. Firmware advances after 8,952 retired instructions to `66 83 FB 02` (`CMP BX,2`, ISSUE-260) at RIP `0x2015CE`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `CMP BX,2` (ISSUE-260)

Base `PagedCpl0ProbeV1` admits only exact `66 83 FB 02`. Operand-size override selects the 16-bit BX destination; opcode `83 /7` sign-extends imm8 `0x02` to the word width and applies shared 16-bit CMP flags/definedness. No GPR or memory is written. A fetch fault on the immediate byte is atomic. This slice adds only BX,2 and retains the previously admitted exact BX,3 and DI,1 forms. Other immediate values, destinations/groups, widths, prefixes, memory forms, CPL3 and other paged profiles remain unsupported.

Four focused tests use distinct upper RBX patterns to prove only BX participates, check flags and definedness, final-byte fetch-fault atomicity, neighboring forms and CPL3/profile isolation. Firmware advances after 8,953 retired instructions to `40 0F 92 C5` (`SETB BPL`, ISSUE-261) at RIP `0x2015D2`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `SETB BPL` (ISSUE-261)

Base `PagedCpl0ProbeV1` admits only exact `40 0F 92 C5`. Bare REX `0x40` selects low-byte BPL for ModRM r/m=5; without REX the byte register would be CH. SETB evaluates CF only, writes the resulting byte into BPL while preserving all other RBP bits, and leaves RFLAGS/definedness unchanged. The final ModRM-byte fetch fault is atomic. This slice adds only exact SETB BPL and retains previously admitted exact SETcc forms. Other conditions, byte registers, ModRM values, REX/prefix forms, memory destinations, CPL3 and other paged profiles remain unsupported.

Four focused tests cover CF true/false and definedness, ZF independence, partial-register state, flag preservation, final-byte fetch faults, neighbors and CPL3/profile isolation. Firmware advances after 8,954 retired instructions to `45 8D 7A F3` (`LEA R15D,[R10-0x0d]`, ISSUE-262) at RIP `0x2015D6`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `LEA R15D,[R10-0x0d]` (ISSUE-262)

Base `PagedCpl0ProbeV1` admits only exact `45 8D 7A F3`. REX.R/B select R15D and R10. LEA adds signed disp8 `-0x0d` to R10 using 64-bit wrapping address arithmetic, then writes the low 32 bits to R15D, zero-extending the result. No memory access or canonicality check occurs; other GPRs, flags and definedness remain unchanged. A fault while fetching the final byte does not retire or mutate state. Neighboring displacement/register/base/REX/width/prefix encodings, CPL3 and other paged profiles remain unsupported.

Four focused tests cover normal/wrapping/noncanonical address values, destination truncation and zero-extension, full state/flags preservation, no memory/I/O, fetch-fault atomicity, neighboring forms and CPL3/profile isolation. Firmware advances after 8,955 retired instructions to `41 83 FA 0B` (`CMP R10D,11`, ISSUE-263) at RIP `0x2015DA`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `CMP R10D,0x0b` (ISSUE-263)

Base `PagedCpl0ProbeV1` admits only exact `41 83 FA 0B`. REX.B selects R10D, and `83 /7` sign-extends imm8 `0x0b` to dword width for shared CMP flag/definedness semantics. The compare writes no GPR or memory. Fault while fetching the immediate does not retire or mutate CPU state. Neighboring immediates, register/group/width/prefix and memory forms, CPL3 and other profiles remain unsupported.

Four focused tests cover R10D selection, dword comparisons (including values that differ from word-width results), arithmetic flags/definedness, preserved GPRs, fetch-fault atomicity, neighbors and CPL3/profile isolation. Firmware advances after 8,956 retired instructions to `41 0F 93 C6` (`SETAE R14B`, ISSUE-264) at RIP `0x2015DE`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `SETAE R14B` (ISSUE-264)

Base `PagedCpl0ProbeV1` admits only exact `41 0F 93 C6`. REX.B selects low-byte R14B. SETAE reads CF only and replaces R14B with 1 when CF is clear or 0 when CF is set, preserving the upper 56 R14 bits and all flags/definedness. Fetch fault on the final ModRM byte is atomic. Neighboring conditions/registers/REX/prefix forms, memory destinations, CPL3 and other profiles remain unsupported.

Four focused tests cover CF true/false and definedness, partial-register state, flag/state preservation, final-byte fetch-fault atomicity, neighboring forms, and CPL3/profile isolation. Firmware advances after 8,958 retired instructions to `41 83 FF F4` (`CMP R15D,-0x0c`, ISSUE-265) at RIP `0x2015E5`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `CMP R15D,-0x0c` (ISSUE-265)

Base `PagedCpl0ProbeV1` admits only exact `41 83 FF F4`. REX.B selects R15D. Opcode `83 /7` sign-extends imm8 `0xf4` to -12 at dword width and uses shared CMP arithmetic flag/definedness semantics. No GPR or memory is written; a fault fetching the immediate byte is atomic. Neighboring immediates, registers/groups, widths, prefixes, memory forms, CPL3 and other paged profiles remain unsupported.

Four focused tests cover R15D routing, sign extension and dword-vs-word results, flags/definedness, GPR preservation, final-byte fetch-fault atomicity, neighbors, and CPL3/profile isolation. Firmware advances after 8,959 retired instructions to `0F 82 30 02 00 00` (`JB rel32 +0x230`, ISSUE-266) at RIP `0x2015E9`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `JB rel32 +0x230` (ISSUE-266)

Base `PagedCpl0ProbeV1` admits only exact no-prefix `0F 82 30 02 00 00`. JB evaluates CF only; if taken, the signed rel32 `+0x230` is added to next RIP. Flags and definedness are preserved, and target canonicality is checked only for a taken branch. A final displacement-byte fetch fault is atomic. Other condition/displacement/prefix/short-branch forms, CPL3 and other profiles remain unsupported.

Five focused tests cover CF-only condition with varying ZF and definedness, target/fall-through, taken-only canonicality, fetch-fault atomicity, neighbors, and CPL3/profile isolation. Firmware advances after 8,960 retired instructions to `44 20 F5` (`AND BPL,R14B`, ISSUE-267) at RIP `0x2015EF`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `AND BPL,R14B` (ISSUE-267)

Base `PagedCpl0ProbeV1` admits only exact `44 20 F5`. REX.R selects R14B as the source; REX presence selects low-byte BPL as the destination. The instruction changes only BPL. Shared byte AND semantics clear CF/OF, set SF/ZF/PF from the result, and mark AF undefined while retaining its concrete bit; other flags and definedness are preserved. The final ModRM-byte fetch fault is atomic. Other register orders, REX/prefix forms, memory operands, CPL3 and other profiles remain unsupported.

Four focused tests cover byte result and flags, AF definedness, partial-register/state preservation, fetch-fault atomicity, neighbors, and CPL3/profile isolation. Firmware advances after 8,961 retired instructions to `0F 85 27 02 00 00` (`JNZ rel32 +0x227`, ISSUE-268) at RIP `0x2015F2`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `JNZ rel32 +0x227` (ISSUE-268)

Base `PagedCpl0ProbeV1` admits only no-prefix `0F 85 27 02 00 00`. The branch reads ZF; when ZF=0, its signed rel32 `+0x227` is added to next RIP, and when ZF=1 it falls through. Flags and definedness are preserved. Only a taken target is checked for canonicality, while final-displacement fetch faults are atomic. Adjacent displacement/condition/prefix/short-branch forms, CPL3 and other paged profiles remain unsupported.

Five focused tests cover predicate values and definedness, targets, taken-only canonicality, fetch-fault atomicity, neighbors and CPL3/profile isolation. Firmware advances after 8,962 retired instructions to `8B 6C 08 04` (`MOV EBP,dword ptr [RAX+RCX+4]`, ISSUE-269) at RIP `0x2015F8`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `MOV EBP,dword ptr [RAX+RCX+4]` (ISSUE-269)

Base `PagedCpl0ProbeV1` admits only exact no-prefix `8B 6C 08 04`. The SIB computes a 64-bit address from RAX+RCX plus sign-extended disp8 +4. The tracked dword read writes EBP and zero-extends the result into RBP; only RBP/RIP change on success, while flags and definedness are preserved. Data-read and noncanonical-address faults do not commit the destination, and a final displacement-byte fetch fault is atomic. Other SIB bases/indexes/scales/displacements, destinations, widths, prefixes, CPL3 and other paged profiles remain unsupported.

Six focused profile tests cover address/load behavior, zero-extension, flags/state preservation, read/noncanonical/fetch faults, neighbors and CPL3 isolation. Two machine tests cover a successful four-level read with accessed bits set and dirty bits clear, and a precise unmapped-data page fault without state commit. Firmware advances after 8,964 retired instructions to `81 FD 00 01 00 00` (`CMP EBP,0x100`, ISSUE-270) at RIP `0x2015FF`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `CMP EBP,0x100` (ISSUE-270)

Base `PagedCpl0ProbeV1` admits only exact no-prefix `81 FD 00 01 00 00`. Opcode 81 /7 compares the dword EBP operand to imm32 0x100 using shared dword CMP semantics. Arithmetic flags and definedness update; all GPRs and memory remain unchanged. A fault fetching any immediate byte is atomic. Other register/group/immediate/width/prefix forms, CPL3 and other paged profiles remain unsupported.

Four focused tests cover equality, carry/sign and high dword values that distinguish dword from word semantics, GPR preservation, arithmetic flag results/definedness, immediate-fetch atomicity, neighbors and CPL3/profile isolation. Firmware advances after 8,965 retired instructions to `41 0F 92 C3` (`SETB R11B`, ISSUE-271) at RIP `0x201605`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `SETB R11B` (ISSUE-271)

Base `PagedCpl0ProbeV1` admits only exact `41 0F 92 C3`. REX.B extends ModRM r/m=3 to R11B. SETB reads CF only, writing 1 when set and 0 when clear into only R11's low byte; upper R11 bits, RFLAGS and definedness remain unchanged, including when CF is undefined. A final ModRM-byte fetch fault is atomic. Other SETcc conditions/registers/ModRM/REX/prefix forms, memory destinations, CPL3 and other paged profiles remain unsupported.

Four focused tests cover both CF values with defined and undefined CF, both ZF values, partial-register/full-state preservation, fetch-fault atomicity, neighbors and CPL3/profile isolation. Firmware advances after 8,966 retired instructions to `45 31 F6` (`XOR R14D,R14D`, ISSUE-272) at RIP `0x201609`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `XOR R14D,R14D` (ISSUE-272)

Base `PagedCpl0ProbeV1` admits only exact `45 31 F6`. REX.R and REX.B extend both ModRM register fields to R14D. Dword self-XOR produces zero and zero-extends into R14; R14 is the only GPR changed, while RIP and logical flags/AF definedness also update. Shared logical XOR semantics clear CF/OF, set ZF/PF, clear SF, preserve AF's concrete bit while marking AF undefined, and preserve unrelated flags/definedness. A ModRM-byte fetch fault is atomic. Neighboring registers, operand directions, REX/width/prefix forms, CPL3 and other paged profiles remain unsupported.

Four focused tests cover zero-extension, full register/flag state, AF definedness, final-byte fetch-fault atomicity, neighbors and CPL3/profile isolation. Firmware advances after 8,967 retired instructions to `85 ED` (`TEST EBP,EBP`, ISSUE-273) at RIP `0x20160C`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `TEST EBP,EBP` (ISSUE-273)

Base `PagedCpl0ProbeV1` admits only exact no-prefix `85 ED`. Dword TEST on EBP writes no GPRs; shared logical TEST semantics clear CF/OF, set SF/ZF/PF from the value, preserve AF concrete state while marking AF undefined, and preserve unrelated flags/definedness. A final ModRM-byte fetch fault is atomic. Neighboring registers, byte/word/qword forms, prefixes, CPL3 and other paged profiles remain unsupported.

Four focused tests cover flag results/definedness, AF, full GPR preservation, fetch-fault atomicity, neighboring forms and CPL3/profile isolation. Firmware advances after 8,968 retired instructions to `41 0F 94 C6` (`SETE R14B`, ISSUE-274) at RIP `0x20160E`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `SETE R14B` (ISSUE-274)

Base `PagedCpl0ProbeV1` admits only exact `41 0F 94 C6`. REX.B extends ModRM r/m=6 to R14B. SETE reads ZF and writes 1 or 0 only to R14's low byte; upper R14 and all flags/definedness are preserved, whether ZF is defined or undefined. A final ModRM-byte fetch fault is atomic. Neighboring conditions/registers/ModRM/REX/prefix forms, memory destinations, CPL3 and other paged profiles remain unsupported.

Four focused tests cover ZF true/false with defined and undefined ZF, low-byte-only mutation and full-state preservation, final-byte fetch-fault atomicity, neighbors and CPL3/profile isolation. Firmware advances after 8,969 retired instructions to `41 83 FA 06` (`CMP R10D,6`, ISSUE-275) at RIP `0x201612`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `CMP R10D,6` (ISSUE-275)

Base `PagedCpl0ProbeV1` admits only exact `41 83 FA 06`. REX.B selects R10D; CMP uses dword operands and sign-extends imm8 6 to that width. No GPR is written; shared arithmetic semantics update all arithmetic flags and their definedness. An immediate-byte fetch fault is atomic. Other immediates/registers/opcodes, byte/word/qword widths, prefixes, memory operands, CPL3 and other paged profiles remain unsupported.

Four focused tests cover equal/borrow/signed-overflow/sign/parity cases, high qword and word-vs-dword distinction, full GPR preservation, immediate-fetch atomicity, neighbors and CPL3/profile isolation. Firmware advances after 8,970 retired instructions to `45 0F 44 F3` (`CMOVE R14D,R11D`, ISSUE-276) at RIP `0x201616`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `CMOVE R14D,R11D` (ISSUE-276)

Base `PagedCpl0ProbeV1` admits only exact `45 0F 44 F3`. REX.R extends ModRM.reg to R14D and REX.B extends r/m to R11D. CMOVE reads ZF; when set, it copies the source dword and zero-extends R14. When clear, it writes the old low R14D back, zero-extending and clearing the upper dword as required by 32-bit CMOV in 64-bit mode. Flags and definedness are preserved, and the register source causes no memory access. A final ModRM-byte fetch fault is atomic. Neighboring conditions/registers/directions/REX/width/prefix forms, memory sources, CPL3 and other paged profiles remain unsupported.

Four focused tests cover taken/untaken outcomes with defined and undefined ZF, source routing and dword zero-extension, false-path dword zero-extension, full state/flag preservation, fetch-fault atomicity, neighbors and CPL3/profile isolation. Firmware advances after 8,971 retired instructions to `41 80 FE 01` (`CMP R14B,1`, ISSUE-277) at RIP `0x20161A`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `CMP R14B,1` (ISSUE-277)

Base `PagedCpl0ProbeV1` admits only exact `41 80 FE 01`. REX.B selects the low byte R14B; CMP reads only that byte, writes no GPR, and updates arithmetic flags/definedness with shared byte semantics, preserving upper R14. An immediate-byte fetch fault is atomic. Other immediates/registers/opcodes, widths, prefixes, memory operands, CPL3 and other paged profiles remain unsupported.

Four focused tests cover equality, borrow, sign/overflow, auxiliary carry and parity flags, upper-R14/full-GPR preservation, immediate-fetch atomicity, neighbors and CPL3/profile isolation. Firmware advances after 8,973 retired instructions to `4C 8B 74 08 10` (`MOV R14,qword ptr [RAX+RCX+0x10]`, ISSUE-278) at RIP `0x201620`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `MOV R14,[RAX+RCX+0x10]` (ISSUE-278)

Base `PagedCpl0ProbeV1` admits only exact `4C 8B 74 08 10`. REX.W/R select qword R14 destination; SIB computes RAX + RCX + sign-extended disp8 0x10 in 64-bit address size. The tracked qword read commits R14 and RIP only, preserving flags and other GPRs. Canonicality and memory faults occur before architectural commit. Neighboring destinations/base/index/scale/displacement/width/prefix forms, CPL3 and other paged profiles remain unsupported.

Six focused profile tests cover qword value/address, read/noncanonical/fetch fault atomicity, neighbors and CPL3/profile isolation. A four-level machine test confirms the tracked read sets page-table accessed bits and leaves dirty bits clear. Firmware advances after 8,975 retired instructions to `4D 85 F6` (`TEST R14,R14`, ISSUE-279) at RIP `0x201628`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `TEST R14,R14` (ISSUE-279)

Base `PagedCpl0ProbeV1` admits only exact `4D 85 F6`. The qword self-TEST writes no GPR; shared logical semantics clear CF/OF, derive SF/ZF/PF from R14, preserve unrelated flag values, and mark AF undefined. A final ModRM-byte fetch fault is atomic. Neighboring registers, directions, widths, memory operands, prefixes, CPL3 and other paged profiles remain unsupported.

Four focused profile tests cover qword values, full state preservation, AF definedness, fetch-fault atomicity, neighboring forms and CPL3/profile isolation. Firmware advances after 8,976 retired instructions to `74 33` (`JZ rel8 +0x33`, ISSUE-280) at RIP `0x20162B`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `JZ rel8 +0x33` (ISSUE-280)

Base `PagedCpl0ProbeV1` admits only exact no-prefix `74 33`. ZF selects the taken branch; signed rel8 is added to next RIP, and the not-taken path falls through. RFLAGS and definedness are preserved. Canonicality is checked only for a taken target; displacement-fetch faults are atomic. Neighboring conditions/displacements/prefixes, CPL3 and other paged profiles remain unsupported.

Five focused tests cover ZF outcomes and definedness, both RIP outcomes, taken-only canonicality, fetch-fault atomicity, neighbors and CPL3/profile isolation. Firmware advances after 8,977 retired instructions to `4C 8B 54 08 08` (`MOV R10,[RAX+RCX+8]`, ISSUE-281) at RIP `0x20162D`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `MOV R10,[RAX+RCX+8]` (ISSUE-281)

Base `PagedCpl0ProbeV1` admits only exact `4C 8B 54 08 08`. REX.W/R select qword R10 and the SIB effective address is RAX + RCX + disp8 8 in 64-bit address size. The tracked read changes only R10/RIP and preserves flags; failed reads and noncanonical addresses do not commit state. Neighboring SIB/register/displacement/width/prefix forms, CPL3 and other paged profiles remain unsupported.

Six profile tests cover qword load/address, fault atomicity, neighbors and profile/CPL isolation. Four-level machine tests confirm page-table accessed bits without dirty bits and a precise unmapped-data #PF without destination commit. Firmware advances after 8,978 retired instructions to `44 89 F5` (`MOV EBP,R14D`, ISSUE-282) at RIP `0x201632`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `MOV EBP,R14D` (ISSUE-282)

Base `PagedCpl0ProbeV1` admits only exact `44 89 F5`. REX.R selects R14D as the source; the dword write to EBP zero-extends RBP. Flags/definedness and other GPRs are unchanged. A final ModRM-byte fetch fault is atomic. Neighboring source/destination, opcode, width and prefix forms, CPL3 and other paged profiles remain unsupported.

Four focused tests cover dword source routing/zero-extension, state and flags, fetch faults, neighbors and CPL3/profile isolation. Firmware advances after 8,979 retired instructions to `44 09 D5` (`OR EBP,R10D`, ISSUE-283) at RIP `0x201635`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `OR EBP,R10D` (ISSUE-283)

Base `PagedCpl0ProbeV1` admits only exact `44 09 D5`. REX.R selects the R10D source and EBP is the dword destination; its write zero-extends RBP. OR clears CF/OF, computes SF/ZF/PF and leaves AF undefined; other flags and registers are preserved. A final ModRM-byte fetch fault is atomic. Neighboring routes, widths, operations and prefixes, CPL3 and other paged profiles remain unsupported.

Four focused tests cover source/destination routing, dword result/zero-extension, flags/definedness, fetch faults, neighbors and CPL3/profile isolation. Firmware advances after 8,980 retired instructions to `81 E5 FF 0F 00 00` (`AND EBP,0xfff`, ISSUE-284) at RIP `0x201638`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `AND EBP,0xfff` (ISSUE-284)

Base `PagedCpl0ProbeV1` admits only exact no-prefix `81 E5 FF 0F 00 00`. The dword AND writes EBP and zero-extends RBP. Shared logical semantics clear CF/OF, compute SF/ZF/PF and mark AF undefined while preserving unrelated flags. The final immediate-byte fetch fault is atomic. Other registers/groups/immediates/widths/prefixes, CPL3 and other paged profiles remain unsupported.

Four focused tests cover dword masking and zero-extension, flags/definedness, full state preservation, final-byte fetch-fault atomicity, neighbors and CPL3/profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/821/7/15); all 61 paged machine tests, scoped check, formatting and diff-check pass. Firmware advances after 8,981 retired instructions to `75 20` (`JNZ rel8 +0x20`, ISSUE-285) at RIP `0x20163e`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `JNZ rel8 +0x20` (ISSUE-285)

Base `PagedCpl0ProbeV1` admits only exact no-prefix `75 20`. JNZ tests ZF: ZF=0 adds signed rel8 +0x20 to next RIP; ZF=1 falls through. RFLAGS and definedness are preserved; canonicality is checked only on taken targets. A displacement-byte fetch fault is atomic. Other branch conditions/displacements/prefixes, CPL3 and other paged profiles remain unsupported.

Five focused tests cover ZF outcomes and definedness, taken/fall-through RIP, taken-only canonicality, fetch-fault atomicity, neighboring encodings and CPL3/profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/821/7/15); scoped check, formatting and diff-check pass. Firmware retires 8,982 instructions and falls through to `49 BF 00 00 00 00 10 00 00 00` (`MOV R15,0x1000000000`, ISSUE-286) at RIP `0x201640`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `MOV R15,0x1000000000` (ISSUE-286)

Base `PagedCpl0ProbeV1` admits only exact `49 BF 00 00 00 00 10 00 00 00`. REX.W/B select qword R15 and the instruction transfers the full imm64 `0x1000000000`, rather than sign-extending an imm32. Only R15/RIP change; RFLAGS/definedness are preserved. A final immediate-byte fetch fault is atomic. Other values/registers/widths/opcodes/REX or prefix forms, CPL3 and other paged profiles remain unsupported.

Four focused tests cover imm64 value and R15 routing, full state/flags preservation, final-byte fetch-fault atomicity, neighboring encodings, CPL3 and profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/825/7/15); scoped check, formatting and diff-check pass. Firmware advances after 8,983 retired instructions to `4D 01 D6` (`ADD R14,R10`, ISSUE-287) at RIP `0x20164a`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `ADD R14,R10` (ISSUE-287)

Base `PagedCpl0ProbeV1` admits only exact `4D 01 D6`. Opcode 01 uses ModRM r/m as destination; REX.B selects qword R14 and REX.R selects qword R10, so the operation is R14 += R10. Shared arithmetic semantics update result and all arithmetic flags/definedness, including AF. Only R14/RIP change. A final ModRM-byte fetch fault is atomic. Other register routes/directions/widths/opcodes/prefixes, CPL3 and other paged profiles remain unsupported.

Four focused tests cover qword routing, carry/auxiliary-carry/zero/sign/overflow/parity results, full GPR preservation, fetch-fault atomicity, neighbors and CPL3/profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/829/7/15); all 61 paged machine tests, scoped check, formatting and diff-check pass. Firmware advances after 8,984 retired instructions to `41 0F 92 C2` (`SETB R10B`, ISSUE-288) at RIP `0x20164d`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `SETB R10B` (ISSUE-288)

Base `PagedCpl0ProbeV1` admits only exact `41 0F 92 C2`. REX.B selects low byte R10B from ModRM r/m=2. SETB writes `u8(CF)` to that byte only; upper R10 bits and all other GPRs are preserved. RFLAGS and definedness are unchanged; the condition reads CF only. The exact form retires only after full instruction fetch, so a ModRM fetch fault commits nothing. Neighbor forms, CPL3 and other paged profiles remain unsupported.

Four focused tests cover CF true/false with defined and undefined CF, partial-byte/state preservation, fetch-fault atomicity, neighbors and CPL3/profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/833/7/15); all 61 paged machine tests, scoped check, formatting and diff-check pass. Firmware advances after 8,985 retired instructions to `4D 39 FE` (`CMP R14,R15`, ISSUE-289) at RIP `0x201651`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `CMP R14,R15` (ISSUE-289)

This slice admits only exact `4D 39 FE` in base `PagedCpl0ProbeV1`. REX.W/R/B selects qword r/m destination R14 and reg source R15; the compare computes R14−R15 for arithmetic flags, without writing either GPR. Shared qword semantics update CF/PF/AF/ZF/SF/OF and definedness while preserving non-arithmetic flag values. Fetch faults before the final ModRM byte are atomic. The neighbor tests reject the listed alternate routes, reverse opcode direction, widths and prefixes; existing exact CMP admissions remain unchanged, and CPL3/other paged profiles do not gain this form.

Four focused tests cover qword operand routing, flag values/definedness, GPR preservation, fetch-fault atomicity, neighbors and CPL3/profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/837/7/15); all 61 paged machine tests, scoped check, formatting and diff-check pass. Firmware advances after 8,986 retired instructions to `41 0F 97 C3` (`SETA R11B`, ISSUE-290) at RIP `0x201654`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `SETA R11B` (ISSUE-290)

This slice admits only exact `41 0F 97 C3` in base `PagedCpl0ProbeV1`. REX.B selects R11B, and SETA writes one only when CF=0 and ZF=0. The low byte is the sole GPR change; upper R11, all other registers, RFLAGS and definedness are preserved. A final ModRM fetch fault is atomic. Existing exact SETcc forms are unchanged; the unadmitted neighbors and this form in CPL3/other paged profiles remain unsupported.

Four focused tests cover the condition/definedness truth table, R11 partial-byte preservation, fetch-fault atomicity, neighbors and CPL3/profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/841/7/15); all 61 paged machine tests, scoped check, formatting and diff-check pass. Firmware advances after 8,987 retired instructions to `45 08 D3` (`OR R11B,R10B`, ISSUE-291) at RIP `0x201658`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `OR R11B,R10B` (ISSUE-291)

This slice admits only exact `45 08 D3` in base `PagedCpl0ProbeV1`. REX.B/R select R11B as the destination and R10B as the source. The operation changes only low R11, clears CF/OF, sets SF/ZF/PF from the byte result, and marks AF undefined. The focused neighbor matrix rejects listed other routes/opcodes/prefixes/memory forms; other profiles and CPL3 remain unchanged.

Four focused tests cover byte result/flags, REX routing, upper R11 and full-state preservation, fault atomicity, neighbors and CPL3/profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/845/7/15); all 61 paged machine tests, scoped check, formatting and diff-check pass. Firmware advances after 8,988 retired instructions to `74 1D` (`JZ rel8 +0x1d`, ISSUE-292) at RIP `0x20165b`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `JZ rel8 +0x1d` (ISSUE-292)

This slice admits only exact no-prefix `74 1D` in base `PagedCpl0ProbeV1`. ZF=1 takes signed rel8 +0x1d from next RIP; ZF=0 falls through. It preserves flags and definedness, and checks canonicality only for the taken target. A displacement fetch fault commits no state. The neighbor tests reject the listed adjacent branch/displacement/prefix forms; existing exact Jcc admissions remain unchanged, and CPL3/other paged profiles do not gain this form.

Five focused tests cover the ZF truth/definedness matrix, taken/fall-through targets, taken-only canonicality, fetch-fault atomicity, neighbors and CPL3/profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/845/7/15); all 61 paged machine tests, scoped check, formatting and diff-check pass. Firmware advances after 8,989 retired instructions to `44 8B 6C 08 18` (`MOV R13D,dword ptr [RAX+RCX+0x18]`, ISSUE-293) at RIP `0x20167a`; COM1 remains empty. Independent review approved with no findings.


### S7-04 CPU-profile slice: exact helper `MOV R13D,dword ptr [RAX+RCX+0x18]` (ISSUE-293)

The base `PagedCpl0ProbeV1` admits only exact `44 8B 6C 08 18`. REX.R selects the R13D destination; the SIB computes the 64-bit address RAX + RCX + sign-extended disp8 `0x18`; the tracked dword read zero-extends into R13. Only R13 and RIP change on success; flags/definedness and other GPRs remain unchanged. A read fault or instruction-fetch fault commits no architectural state. The neighboring displacement, destination, REX, SIB, width, prefix and store forms stay unsupported; CPL3 and other paged profiles remain isolated. Successful four-level machine execution sets accessed bits and leaves dirty bits clear for the read.

Six focused profile tests cover result/address/zero-extension, state and flags, read/fetch faults, noncanonical addressing, neighbors and CPL3/other-profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/851/7/15); all 63 paged machine tests pass. Scoped cargo check, rustfmt and diff-check pass; the check reports only the existing unused page-walk helper warning. Firmware image `/private/tmp/od-fw-s7-04-issue256.bin` (SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`) advances after 8,990 retired instructions to `41 83 FD FF` (`CMP R13D,-1`, ISSUE-294) at RIP `0x20167f`; COM1 remains empty. Independent review approved with no findings. ISSUE-201 remains the unrelated CLD expectation issue.


### S7-04 CPU-profile slice: exact helper `CMP R13D,-1` (ISSUE-294)

The base `PagedCpl0ProbeV1` admits only exact `41 83 FD FF`. REX.B selects R13D and opcode 83 sign-extends immediate byte `0xff` to the dword value `0xffff_ffff`. CMP reads only the low dword of R13 and writes no GPR; shared arithmetic semantics update CF/PF/AF/ZF/SF/OF and the corresponding definedness. Immediate-byte fetch faults commit no state. Neighboring registers, operations, widths, immediate sizes and profiles remain unsupported.

Four focused profile tests cover signed immediate and dword edge cases, equality/borrow/sign/overflow/AF, full GPR preservation, immediate-fetch atomicity, neighbors and CPL3/other-profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/855/7/15); all 63 paged machine tests pass. Scoped cargo check, rustfmt and diff-check pass; cargo check reports only the existing unused page-walk helper warning. Firmware image `/private/tmp/od-fw-s7-04-issue256.bin` (SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`) advances after 8,991 retired instructions to `41 0F 95 C2` (`SETNE R10B`, ISSUE-295) at RIP `0x201683`; COM1 remains empty. Independent review approved with no findings. ISSUE-201 remains the unrelated CLD expectation issue.


### S7-04 CPU-profile slice: exact helper `SETNE R10B` (ISSUE-295)

The base `PagedCpl0ProbeV1` admits only exact `41 0F 95 C2`. REX.B selects R10B and SETNE writes `!ZF` to its low byte. Only R10B and RIP change; upper R10, other GPRs, flags and flag definedness remain unchanged. A ModRM fetch fault commits no state. Neighbor conditions/registers, REX variants, memory destination and operand prefixes remain unsupported; CPL3 and other paged profiles remain isolated.

Four focused profile tests cover ZF true/false with defined/undefined ZF, CF independence, low-byte write and upper-register/full-state preservation, fetch-fault atomicity, neighbors and CPL3/other-profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/859/7/15); all 63 paged machine tests pass. Scoped cargo check, rustfmt and diff-check pass; only the existing unused page-walk helper warning remains. Firmware image `/private/tmp/od-fw-s7-04-issue256.bin` (SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`) advances after 8,992 retired instructions to `4D 39 E9` (`CMP R9,R13`, ISSUE-296) at RIP `0x201687`; COM1 remains empty. Independent review approved with no findings. ISSUE-201 remains the unrelated CLD expectation issue.


### S7-04 CPU-profile slice: exact helper `CMP R9,R13` (ISSUE-296)

The base `PagedCpl0ProbeV1` admits only exact `4D 39 E9`. REX.B extends ModRM r/m to qword R9, REX.R extends ModRM.reg to R13, and opcode 39 selects r/m-minus-reg: R9-R13. CMP writes no GPR and uses shared qword subtraction flags and definedness, including AF. A ModRM fetch fault commits no state; neighboring operand order/registers, widths, opcodes, prefixes and CPL3/other paged profiles remain unsupported.

Four focused profile tests cover operand direction, equality/borrow/sign/overflow/AF, full GPR preservation, ModRM-fetch atomicity, neighbors and CPL3/other-profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/863/7/15); all 63 paged machine tests pass. Scoped cargo check, rustfmt and diff-check pass; only the existing unused page-walk helper warning remains. Firmware image `/private/tmp/od-fw-s7-04-issue256.bin` (SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`) advances after 8,993 retired instructions to `41 0F 96 C3` (`SETBE R11B`, ISSUE-297) at RIP `0x20168a`; COM1 remains empty. Independent review approved with no findings. ISSUE-201 remains the unrelated CLD expectation issue.


### S7-04 CPU-profile slice: exact helper `SETBE R11B` (ISSUE-297)

The base `PagedCpl0ProbeV1` admits only exact `41 0F 96 C3`. REX.B selects low byte R11B and SETBE reads CF/ZF, writing `u8(CF || ZF)` to that byte. Only R11B and RIP change; upper R11, other GPRs, flag values and definedness remain unchanged. A ModRM fetch fault commits no state. Neighbor conditions/registers, REX variants and memory/operand-prefix forms remain unsupported; CPL3 and other paged profiles remain isolated.

Four focused profile tests cover all CF/ZF combinations with defined and undefined inputs, partial-register/full-state preservation, fetch-fault atomicity, neighbors and CPL3/other-profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/867/7/15); all 63 paged machine tests pass. Scoped cargo check, rustfmt and diff-check pass; only the existing unused page-walk helper warning remains. Firmware image `/private/tmp/od-fw-s7-04-issue256.bin` (SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`) advances after 8,994 retired instructions to `45 84 DA` (`TEST R10B,R11B`, ISSUE-298) at RIP `0x20168e`; COM1 remains empty. Independent review approved with no findings. ISSUE-201 remains the unrelated CLD expectation issue.


### S7-04 CPU-profile slice: exact helper `TEST R10B,R11B` (ISSUE-298)

The base `PagedCpl0ProbeV1` admits only exact `45 84 DA`. REX.B selects ModRM r/m=R10B as the left operand, while REX.R selects ModRM.reg=R11B as the right operand. TEST performs byte AND for flags without writing a GPR: CF/OF clear; ZF/SF/PF reflect the result; AF is undefined and its value is preserved by shared semantics. A ModRM fetch fault commits no state. Neighbor register order, REX fields, operation, prefixes and memory forms remain unsupported; CPL3 and other paged profiles remain isolated.

Four focused profile tests cover result and logical flag values, AF definedness, no GPR writes, ModRM-fetch atomicity, neighbors and CPL3/other-profile isolation. Full od-isa suites pass (2,322/1,591/126/29/6/871/7/15); all 63 paged machine tests pass. Scoped cargo check, rustfmt and diff-check pass; only the existing unused page-walk helper warning remains. Firmware image `/private/tmp/od-fw-s7-04-issue256.bin` (SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`) advances after 8,995 retired instructions to `74 11` (`JZ rel8 +0x11`, ISSUE-299) at RIP `0x201691`; COM1 remains empty. Independent review approved with no remaining findings. ISSUE-201 remains the unrelated CLD expectation issue.

### Stage 7 runner frontier after ISSUE-299

With exact `74 11` admitted, the Stage 7 firmware runner retires 8,996 instructions and stops at RIP `0x2016a4`, bytes `83 3C 30 00` (`CMP dword ptr [RAX+RSI],0`, ISSUE-300). COM1 remains empty. This is the next unsupported helper form in the bounded paged CPL0 profile.

### Stage 7 runner frontier after ISSUE-300

With exact `83 3C 30 00` admitted, the Stage 7 firmware runner retires 8,997 instructions and stops at RIP `0x2016a8`, bytes `74 0D` (`JZ rel8 +0x0d`, ISSUE-301). COM1 remains empty.

### Stage 7 runner frontier after ISSUE-301

With exact `74 0D` admitted, the Stage 7 firmware runner retires 8,998 instructions and stops at RIP `0x2016b7`, bytes `49 83 F8 01` (`CMP R8,1`, ISSUE-302). COM1 remains empty.

### Stage 7 runner frontier after ISSUE-302

With exact `49 83 F8 01` admitted, the Stage 7 firmware runner retires 8,999 instructions and stops at RIP `0x2016bb`, bytes `75 0A` (`JNZ rel8 +0x0a`, ISSUE-303). COM1 remains empty.

### Stage 7 runner frontier after ISSUE-303

With exact `75 0A` admitted, the Stage 7 firmware runner retires 9,000 instructions and stops at RIP `0x2016c7`, bytes `4C 8D 24 01` (`LEA R12,[RCX+RAX]`, ISSUE-304). COM1 remains empty.

### Stage 7 runner frontier after ISSUE-304

With exact `4C 8D 24 01` admitted, the Stage 7 firmware runner retires 9,001 instructions and stops at RIP `0x2016cb`, bytes `49 83 C4 3C` (`ADD R12,0x3c`, ISSUE-305). COM1 remains empty.

### Stage 7 runner frontier after ISSUE-305

With exact `49 83 C4 3C` admitted, the Stage 7 firmware runner retires 9,002 instructions and stops at RIP `0x2016cf`, bytes `49 C1 E0 05` (`SHL R8,5`, ISSUE-306). COM1 remains empty.

### Stage 7 runner frontier after ISSUE-306

With exact `49 C1 E0 05` admitted, the Stage 7 firmware runner retires 9,003 instructions and stops at RIP `0x2016d3`, bytes `49 83 C0 E0` (`ADD R8,-0x20`, ISSUE-307). COM1 remains empty.

### Stage 7 runner frontier after ISSUE-307

With exact `49 83 C0 E0` admitted, the Stage 7 firmware runner retires 9,004 instructions and stops at RIP `0x2016d7`, bytes `41 BB 01 00 00 00` (`MOV R11D,1`, ISSUE-308). COM1 remains empty.

### Stage 7 runner frontier after ISSUE-308

With exact `41 BB 01 00 00 00` admitted, the Stage 7 firmware runner retires 9,006 instructions and stops at RIP `0x2016df`, bytes `48 8D 34 01` (`LEA RSI,[RCX+RAX]`, ISSUE-309). COM1 remains empty.

### Stage 7 runner frontier after ISSUE-309

With exact `48 8D 34 01` admitted, the Stage 7 firmware runner retires 9,007 instructions and stops at RIP `0x2016e3`, bytes `48 83 C6 24` (`ADD RSI,0x24`, ISSUE-310). COM1 remains empty.

### Stage 7 runner frontier after ISSUE-310

With exact `48 83 C6 24` admitted, the Stage 7 firmware runner retires 9,009 instructions and stops at RIP `0x2016ea`, bytes `0F 87 52 01 00 00` (`JA rel32 +0x152`, ISSUE-311). COM1 remains empty.

### Stage 7 runner frontier after ISSUE-311

With exact `0F 87 52 01 00 00` admitted, the Stage 7 firmware runner retires 9,010 instructions and stops at RIP `0x2016f0`, bytes `4C 8D 14 01` (`LEA R10,[RCX+RAX]`, ISSUE-312). COM1 remains empty.

### Stage 7 runner frontier after ISSUE-312

With exact `4C 8D 14 01` admitted, the Stage 7 firmware runner retires 9,011 instructions and stops at RIP `0x2016f4`, bytes `49 83 C2 28` (`ADD R10,0x28`, ISSUE-313). COM1 remains empty.


### Stage 7 runner frontier after ISSUE-313

With exact `49 83 C2 28` admitted, the Stage 7 firmware runner retires 9,013 instructions and stops at RIP `0x2016fb`, bytes `0F 87 5F 01 00 00` (`JA rel32 +0x15f`, ISSUE-314), `Unsupported { opcode: 135 }`. COM1 remains empty.


### Stage 7 runner frontier after ISSUE-314

With exact `0F 87 5F 01 00 00` admitted, the Stage 7 firmware runner retires 9,015 instructions and stops at RIP `0x201705`, bytes `48 83 C6 30` (`ADD RSI,0x30`, ISSUE-315), `Unsupported { opcode: 131 }`. COM1 remains empty.


### Stage 7 runner frontier after ISSUE-315

With exact `48 83 C6 30` admitted, the Stage 7 firmware runner retires 9,017 instructions and stops at RIP `0x20170c`, bytes `0F 87 68 01 00 00` (`JA rel32 +0x168`, ISSUE-316), `Unsupported { opcode: 135 }`. COM1 remains empty.


### Stage 7 runner frontier after ISSUE-316

With exact `0F 87 68 01 00 00` admitted, the Stage 7 firmware runner retires 9,019 instructions and stops at RIP `0x201716`, bytes `49 83 C2 38` (`ADD R10,0x38`, ISSUE-317), `Unsupported { opcode: 131 }`. COM1 remains empty.


### Stage 7 runner frontier after ISSUE-317

With exact `49 83 C2 38` admitted, the Stage 7 firmware runner retires 9,021 instructions and stops at RIP `0x20171d`, bytes `0F 87 6E 01 00 00` (`JA rel32 +0x16e`, ISSUE-318), `Unsupported { opcode: 135 }`. COM1 remains empty.


### Stage 7 runner frontier after ISSUE-318

With exact `0F 87 6E 01 00 00` admitted, the Stage 7 firmware runner retires 9,023 instructions and stops at RIP `0x201727`, bytes `48 83 C6 3C` (`ADD RSI,0x3c`, ISSUE-319), `Unsupported { opcode: 131 }`. COM1 remains empty.


### Stage 7 runner frontier after ISSUE-319

With exact `48 83 C6 3C` admitted, the Stage 7 firmware runner retires 9,025 instructions and stops at RIP `0x20172e`, bytes `0F 87 77 01 00 00` (`JA rel32 +0x177`, ISSUE-320), `Unsupported { opcode: 135 }`. COM1 remains empty.


### Stage 7 runner frontier after ISSUE-320

With exact `0F 87 77 01 00 00` admitted, the Stage 7 firmware runner retires 9,027 instructions and stops at RIP `0x201738`, bytes `49 83 C2 40` (`ADD R10,0x40`, ISSUE-321), `Unsupported { opcode: 131 }`. COM1 remains empty.


### Stage 7 runner frontier after ISSUE-321

With exact `49 83 C2 40` admitted, the Stage 7 firmware runner retires 9,029 instructions and stops at RIP `0x20173f`, bytes `0F 87 23 01 00 00` (`JA rel32 +0x123`, ISSUE-322), `Unsupported { opcode: 135 }`. COM1 remains empty.


### Stage 7 runner frontier after ISSUE-322

With exact `0F 87 23 01 00 00` admitted, the Stage 7 firmware runner retires 9,030 instructions and stops at RIP `0x201745`, bytes `45 8B 54 04 E4` (`MOV R10D,dword ptr [R12+RAX-0x1c]`, ISSUE-323), `Unsupported { opcode: 139 }`. COM1 remains empty.


### Stage 7 paged-profile MOV R10D,dword ptr [R12+RAX-0x1c]

`PagedCpl0ProbeV1` admits exact bytes `45 8B 54 04 E4`. REX.R/B select R10D/R12, SIB index is RAX with scale 1, and disp8 `0xe4` is -0x1c. The tracked dword load zero-extends into R10 and preserves flags/definedness; address and load faults are atomic.


### Stage 7 runner frontier after ISSUE-323

With exact `45 8B 54 04 E4` admitted, the Stage 7 firmware runner retires 9,032 instructions and stops at RIP `0x20174e`, bytes `40 0F 92 C6` (`SETB SIL`, ISSUE-324), `Unsupported { opcode: 146 }`. COM1 remains empty.


### Stage 7 paged-profile SETB SIL

`PagedCpl0ProbeV1` admits exact bytes `40 0F 92 C6`. Mandatory REX selects SIL instead of DH. CF controls the byte result; only RSI's low byte changes, with upper RSI, flags and definedness preserved. An instruction-fetch fault leaves state unchanged.


### Stage 7 runner frontier after ISSUE-324

With exact `40 0F 92 C6` admitted, the Stage 7 firmware runner retires 9,033 instructions and stops at RIP `0x201752`, bytes `45 8D 6A F3` (`LEA R13D,[R10-0xd]`, ISSUE-325), `Unsupported { opcode: 141 }`. COM1 remains empty.


### Stage 7 paged-profile LEA R13D,[R10-0xd]

`PagedCpl0ProbeV1` admits exact bytes `45 8D 6A F3`. REX.R/B select R13D/R10, and disp8 `0xf3` is -0x0d. The 64-bit effective-address calculation wraps, then the dword result is truncated and zero-extended into R13. LEA does not access memory or check canonicality; flags and definedness are preserved.


### Stage 7 runner frontier after ISSUE-325

With exact `45 8D 6A F3` admitted, the Stage 7 firmware runner retires 9,035 instructions and stops at RIP `0x20175a`, bytes `40 0F 93 C5` (`SETAE BPL`, ISSUE-326), `Unsupported { opcode: 147 }`. COM1 remains empty.


### Stage 7 paged-profile SETAE BPL

`PagedCpl0ProbeV1` admits exact bytes `40 0F 93 C5`. Bare REX selects BPL instead of CH; CF=0 writes one and CF=1 writes zero. Only the low RBP byte changes; flags and definedness are preserved.


### Stage 7 runner frontier after ISSUE-326

With exact `40 0F 93 C5` admitted, the Stage 7 firmware runner retires 9,036 instructions and stops at RIP `0x20175e`, bytes `41 83 FD F4` (`CMP R13D,-12`, ISSUE-327), `Unsupported { opcode: 131 }`. COM1 remains empty.


### Stage 7 paged-profile CMP R13D,-12

`PagedCpl0ProbeV1` admits exact bytes `41 83 FD F4`. Opcode 83 sign-extends imm8 to dword -12; REX.B selects R13D. Shared dword subtraction updates flags/definedness without changing R13 or memory.


### Stage 7 runner frontier after ISSUE-327

With exact `41 83 FD F4` admitted, the Stage 7 firmware runner retires 9,037 instructions and stops at RIP `0x201762`, bytes `0F 82 B7 00 00 00` (`JB rel32 +0xb7`, ISSUE-328), `Unsupported { opcode: 130 }`. COM1 remains empty.


### Stage 7 paged-profile JB rel32 +0xb7

`PagedCpl0ProbeV1` admits exact no-prefix bytes `0F 82 B7 00 00 00`. CF=1 takes the branch to next RIP plus signed displacement +0xb7; CF=0 falls through. Flags/definedness remain unchanged, and canonicality is checked only for a taken target.


### Stage 7 runner frontier after ISSUE-328

With exact `0F 82 B7 00 00 00` admitted, the Stage 7 firmware runner retires 9,038 instructions and stops at RIP `0x201768`, bytes `40 20 EE` (`AND SIL,BPL`, ISSUE-329), `Unsupported { opcode: 32 }`. COM1 remains empty.


### Stage 7 paged-profile AND SIL,BPL

`PagedCpl0ProbeV1` admits exact bytes `40 20 EE`. Bare REX selects SIL/BPL, opcode 20 makes SIL the destination and BPL the source. Only SIL[7:0] is written. CF/OF clear, SF/ZF/PF reflect the result, AF becomes undefined, and other state remains unchanged.


### Stage 7 runner frontier after ISSUE-329

With exact `40 20 EE` admitted, the Stage 7 firmware runner retires 9,039 instructions and stops at RIP `0x20176b`, bytes `0F 85 AE 00 00 00` (`JNZ rel32 +0xae`, ISSUE-330), `Unsupported { opcode: 133 }`. COM1 remains empty.


### Stage 7 paged-profile JNZ rel32 +0xae

`PagedCpl0ProbeV1` admits exact no-prefix bytes `0F 85 AE 00 00 00`. ZF=0 takes the branch to next RIP plus signed displacement +0xae; ZF=1 falls through. Flags/definedness remain unchanged, and canonicality is checked only for a taken target.


### Stage 7 runner frontier after ISSUE-330

With exact `0F 85 AE 00 00 00` admitted, the Stage 7 firmware runner retires 9,040 instructions and stops at RIP `0x201771`, bytes `41 8B 6C 04 E8` (`MOV EBP,dword ptr [R12+RAX-0x18]`, ISSUE-331), `Unsupported { opcode: 139 }`. COM1 remains empty.


### Stage 7 runner frontier after ISSUE-331

With exact `41 8B 6C 04 E8` admitted, the runner retires 9,041 instructions and stops at RIP `0x201776`, bytes `31 F6` (`XOR ESI,ESI`, ISSUE-332), `Unsupported { opcode: 49 }`. Runner image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 output remains empty.

The admitted load uses a 64-bit SIB effective address `R12 + RAX - 0x18`, with signed disp8 and a tracked dword read. It writes EBP with the loaded low dword, thereby zero-extending RBP; it preserves flags. Read or fetch faults do not partially update CPU state. The exact form remains limited to the base `PagedCpl0ProbeV1` profile.


### Stage 7 runner frontier after ISSUE-332

With exact `31 F6` admitted, the firmware runner retires 9,044 instructions and stops at RIP `0x201782`, bytes `45 31 ED` (`XOR R13D,R13D`, ISSUE-333), `Unsupported { opcode: 49 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 remains empty.

The admitted instruction is dword ESI self-XOR: ESI and thus all of RSI become zero. Shared XOR semantics set CF/OF=0, ZF/PF=1, SF=0 and mark AF undefined while preserving its concrete bit. Only RSI and the logical flags/AF definedness change, along with RIP. Admission remains exact and base-profile-only.


### Stage 7 runner frontier after ISSUE-333

With exact `45 31 ED` admitted, the runner retires 9,046 instructions and stops at RIP `0x201787`, bytes `41 0F 94 C5` (`SETE R13B`; REX.B extends ModRM r/m=5 to R13B, ISSUE-334), `Unsupported { opcode: 148 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 remains empty.

The admitted `XOR R13D,R13D` uses REX.R+B to select both operands as R13D; the dword result zero-extends R13. It preserves unrelated state and follows shared logical XOR flag/definedness semantics. The exact encoding is limited to the base paged profile.


### Stage 7 runner frontier after ISSUE-334

With exact `41 0F 94 C5` admitted, the firmware runner retires 9,048 instructions and stops at RIP `0x20178f`, bytes `44 0F 44 EE` (`CMOVE R13D,ESI`, ISSUE-335), `Unsupported { opcode: 68 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 output is empty.

The admitted instruction is SETE R13B: REX.B extends the low-byte destination, ZF determines the written byte, upper R13 is preserved, and neither flags nor their definedness change. Admission is limited to the exact form in the base paged profile. Full od-isa suites and all 67 paged machine quantum tests passed; scoped cargo check, formatting and diff-check passed, with only the existing unused page-walk helper warning. Independent review approved with no remaining findings. ISSUE-201 remains the unrelated stale CLD test expectation caveat.


### Stage 7 runner frontier after ISSUE-335

With exact `44 0F 44 EE` admitted, the firmware runner retires 9,049 instructions and stops at RIP `0x201793`, bytes `45 84 ED` (`TEST R13B,R13B`, ISSUE-336), `Unsupported { opcode: 132 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 output is empty.

Independent review approved with no remaining findings. The admitted CMOVE copies ESI to R13D when ZF=1; otherwise it preserves low R13D while zero-extending R13. Flags and their definedness do not change. Admission remains limited to the exact instruction in the base paged profile. ISSUE-201 remains the unrelated stale CLD test expectation caveat.


### Stage 7 runner frontier after ISSUE-336

With exact `45 84 ED` admitted, the firmware runner retires 9,050 instructions and stops at RIP `0x201796`, bytes `0F 84 D1 FE FF FF` (`JZ rel32 -0x12f`, ISSUE-337), `Unsupported { opcode: 132 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 output is empty.

The admitted byte self-TEST updates logical flags without writing a register; AF becomes undefined, and all unrelated state remains unchanged. Admission is limited to the exact base paged profile form. Full od-isa suites and all 67 paged machine quantum tests passed; scoped cargo check, formatting and diff-check passed, with only the existing unused page-walk helper warning. Independent review approved with no remaining findings. ISSUE-201 remains the unrelated stale CLD test expectation caveat.


### Stage 7 runner frontier after ISSUE-337

With exact `0F 84 D1 FE FF FF` admitted, the firmware runner retires 9,051 instructions and stops at RIP `0x20179c`, bytes `49 8B 74 04 F4` (`MOV RSI,qword ptr [R12+RAX-0x0c]`, ISSUE-338), `Unsupported { opcode: 139 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 output is empty.

The admitted branch is ZF-only; the signed displacement is relative to next RIP, flags/definedness are preserved, and only a taken target is canonicality-checked. Admission is limited to this exact base paged profile encoding. Full od-isa suites and all 67 paged machine quantum tests passed; scoped cargo check, formatting and diff-check passed, with only the existing unused page-walk helper warning. Independent review approved with no remaining findings. Independent review pending. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

### Stage 7 runner frontier after ISSUE-338

With exact `49 8B 74 04 F4` admitted, the firmware runner retires 9,052 instructions and stops at RIP `0x2017a1`, bytes `48 85 F6` (`TEST RSI,RSI`, ISSUE-339), `Unsupported { opcode: 133 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 output is empty.

The admitted qword load uses a 64-bit R12+RAX-0x0c SIB effective address and tracked read. Success updates RSI only; flags are unchanged. Address wrap, canonicality, data faults and instruction-fetch faults are covered. Admission remains exact to the base paged profile. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

### Stage 7 runner frontier after ISSUE-339

With exact `48 85 F6` admitted, the firmware runner retires 9,053 instructions and stops at RIP `0x2017a4`, bytes `0F 84 B6 FE FF FF` (`JZ rel32 -0x14a`, ISSUE-340), `Unsupported { opcode: 132 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 output is empty.

The admitted qword TEST does not write a register; its shared logical flag semantics preserve AF's concrete bit but mark AF undefined. Admission remains exact to the base paged profile. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

### Stage 7 runner frontier after ISSUE-340

With exact `0F 84 B6 FE FF FF` admitted, the firmware runner retires 9,054 instructions and stops at RIP `0x2017aa`, bytes `4D 8B 54 04 EC` (`MOV R10,qword ptr [R12+RAX-0x14]`, ISSUE-341), `Unsupported { opcode: 139 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 output is empty.

The admitted near JZ reads ZF, uses next RIP as rel32 base, preserves flags/definedness and checks canonicality only if taken. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

### Stage 7 runner frontier after ISSUE-341

With exact `4D 8B 54 04 EC` admitted, the firmware runner retires 9,055 instructions and stops at RIP `0x2017af`, bytes `89 F5` (`MOV EBP,ESI`, ISSUE-342), `Unsupported { opcode: 137 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 output is empty.

The qword SIB load uses a tracked four-level read, updates only R10/RIP after success, and leaves the page dirty bits clear. Independent review approved with no findings. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

### Stage 7 runner frontier after ISSUE-342

With exact `89 F5` admitted, the firmware runner retires 9,058 instructions and stops at RIP `0x2017ba`, bytes `0F 85 A0 FE FF FF` (`JNZ rel32 -0x160`, ISSUE-343), `Unsupported { opcode: 133 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 output is empty.

The dword move zero-extends ESI into RBP and preserves RFLAGS/definedness. Independent review approved with no findings. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

### Stage 7 runner frontier after ISSUE-343

With exact `0F 85 A0 FE FF FF` admitted, the firmware runner retires 9,059 instructions and stops at RIP `0x2017c0`, bytes `4C 01 D6` (`ADD RSI,R10`, ISSUE-344), `Unsupported { opcode: 1 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 output is empty.

The JNZ branch tests ZF, uses next RIP as the rel32 base, preserves flags/definedness, and validates canonicality only for a taken target. Independent review approved with no findings. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

### Stage 7 runner frontier after ISSUE-344

With exact `4C 01 D6` admitted, the firmware runner retires 9,061 instructions and stops at RIP `0x2017c7`, bytes `4C 39 FE` (`CMP RSI,R15`, ISSUE-345), `Unsupported { opcode: 57 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 output is empty.

The qword ADD uses the opcode-01 destination/source order, writes RSI, updates arithmetic flags/definedness, and preserves other GPRs. Independent review approved with no findings. ISSUE-201 remains the unrelated stale CLD test expectation caveat.


### Stage 7 runner frontier after ISSUE-345

With exact `4C 39 FE` admitted, firmware retires 9,062 instructions and stops
at RIP `0x2017ca`, bytes `41 0F 97 C5` (`SETA R13B`, ISSUE-346),
`Unsupported { opcode: 151 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin`
has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`;
COM1 output is empty. Independent review approved with no findings. ISSUE-201
remains the unrelated stale CLD test expectation caveat.


### Stage 7 runner frontier after ISSUE-346

With exact `41 0F 97 C5` admitted, firmware retires 9,063 instructions and
stops at RIP `0x2017ce`, bytes `41 08 ED` (`OR R13B,BPL`, ISSUE-347),
`Unsupported { opcode: 8 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin`
has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`;
COM1 output is empty. ISSUE-201 remains the unrelated stale CLD test
expectation caveat.


### Stage 7 runner frontier after ISSUE-347

With exact `41 08 ED` admitted, firmware retires 9,064 instructions and stops
at RIP `0x2017d1`, bytes `0F 85 89 FE FF FF` (`JNZ rel32 -0x177`,
ISSUE-348), `Unsupported { opcode: 133 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
output is empty. ISSUE-201 remains the unrelated stale CLD expectation caveat.


### Stage 7 runner frontier after ISSUE-348

With exact `0F 85 89 FE FF FF` (`JNZ rel32 -0x177`) admitted, firmware retires
9,065 instructions and stops at RIP `0x2017d7`, bytes `45 8B 6C 04 FC`
(`MOV R13D,dword ptr [R12+RAX-4]`, ISSUE-349),
`Unsupported { opcode: 139 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
output is empty. ISSUE-201 remains the unrelated stale CLD test expectation
caveat. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-349

With exact `45 8B 6C 04 FC` (`MOV R13D,dword ptr [R12+RAX-4]`) admitted,
firmware retires 9,067 instructions and stops at RIP `0x2017e0`, bytes
`0F 95 44 24 07` (`SETNE byte ptr [RSP+7]`, ISSUE-350),
`Unsupported { opcode: 149 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
output is empty. ISSUE-201 remains the unrelated stale CLD test expectation
caveat. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-350

With exact `0F 95 44 24 07` (`SETNE byte ptr [RSP+7]`) admitted, firmware
retires 9,069 instructions and stops at RIP `0x2017e8`, bytes `40 0F 96 C5`
(`SETBE BPL`, ISSUE-351), `Unsupported { opcode: 150 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
output is empty. ISSUE-201 remains the unrelated stale CLD test expectation
caveat. Full od-isa suites pass (2,322/1,591/126/29/6/1,091/7/15; zero doc
tests), paged machine quantum passes (75/75), scoped cargo check passes with
one existing unused page-walk helper warning, and scoped rustfmt/diff-check
pass. Independent review approved with no findings.

### Stage 7 runner frontier after ISSUE-351

With exact `40 0F 96 C5` (`SETBE BPL`) admitted, firmware retires 9,070
instructions and stops at RIP `0x2017ec`, bytes `40 84 6C 24 07`
(`TEST byte ptr [RSP+7],BPL`, ISSUE-352), `Unsupported { opcode: 132 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
output is empty. ISSUE-201 remains the unrelated stale CLD test expectation
caveat. Full od-isa suites, paged machine quantum, scoped cargo check, rustfmt,
and diff-check pass; independent review approved with no findings.

### Stage 7 runner frontier after ISSUE-353

With exact `0F 85 9F FE FF FF` (`JNZ rel32 -0x161`) admitted, firmware retires
9,072 instructions and stops at RIP `0x2017f7`, bytes `41 83 3C 04 00`
(`CMP dword ptr [R12+RAX],0`, ISSUE-354), with `Unsupported { opcode: 131 }`.
Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
output is empty. ISSUE-201 remains the unrelated stale CLD test expectation
caveat. Focused tests, full od-isa (2,322/1,591/126/29/6/1,106/7/15; zero doc
tests), paged machine quantum (77/77), scoped cargo check, rustfmt and
diff-check pass. Cargo check reports only the existing unused page-walk helper
warning. Independent review approved with no remaining findings.


### Stage 7 runner frontier after ISSUE-352

With exact `40 84 6C 24 07` (`TEST byte ptr [RSP+7],BPL`) admitted, firmware
retires 9,071 instructions and stops at RIP `0x2017f1`, bytes
`0F 85 9F FE FF FF` (`JNZ rel32 -0x161`, ISSUE-353),
`Unsupported { opcode: 133 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin` has
SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`;
COM1 output is empty. ISSUE-201 remains the unrelated stale CLD test expectation
caveat. Full od-isa suites, paged machine quantum, scoped cargo check, rustfmt,
and diff-check pass; independent review approved with no findings.

### Stage 7 runner frontier after ISSUE-354

With exact `41 83 3C 04 00` (`CMP dword ptr [R12+RAX],0`) admitted, firmware
retires 9,073 instructions and stops at RIP `0x2017fc`, bytes
`0F 85 AB FE FF FF` (`JNZ rel32 -0x155`, ISSUE-355), with
`Unsupported { opcode: 133 }`. Image `/private/tmp/od-fw-s7-04-issue256.bin`
has SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`;
COM1 output is empty. ISSUE-201 remains the unrelated stale CLD test
expectation caveat. Full od-isa (2,322/1,591/126/29/6/1,111/7/15; zero doc
tests), paged machine quantum (79/79), scoped cargo check, rustfmt and
diff-check pass. Cargo check reports only the existing unused page-walk helper
warning. Independent review approved with no findings.

### Stage 7 runner frontier after ISSUE-355

After exact `0F 85 AB FE FF FF` (`JNZ rel32 -0x155`) is admitted, firmware
retires 9,074 instructions and stops at RIP `0x201802`, bytes `4D 39 F2`
(`CMP R10,R14`, ISSUE-356), with `Unsupported { opcode: 57 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 is
empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat. Full
od-isa (2,322/1,591/126/29/6/1,116/7/15; zero doc tests), paged machine quantum
(79/79), scoped cargo check, rustfmt and diff-check pass. Cargo check reports
only the existing unused page-walk helper warning. Independent review is
approved with no findings.

### Stage 7 runner frontier after ISSUE-356

With exact `4D 39 F2` (`CMP R10,R14`) admitted, firmware retires 9,075
instructions and stops at RIP `0x201805`, bytes `72 34` (`JB rel8 +0x34`,
ISSUE-357), with `Unsupported { opcode: 114 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 is
empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat. Full
od-isa (2,322/1,591/126/29/6/1,120/7/15; zero doc tests), paged machine quantum
(79/79), scoped cargo check, rustfmt and diff-check pass; cargo check reports
only the existing unused page-walk helper warning. Independent review approved
with no findings.

### Stage 7 runner frontier after ISSUE-357

After exact `72 34` (`JB rel8 +0x34`) is admitted, firmware retires 9,076
instructions and stops at RIP `0x201807`, bytes `48 83 C0 20` (`ADD RAX,0x20`,
ISSUE-358), with `Unsupported { opcode: 131 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 is
empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat. Full
od-isa (2,322/1,591/126/29/6/1,125/7/15; zero doc tests), paged machine quantum
(79/79), workspace all-targets check, scoped rustfmt and diff-check pass.
`cargo fmt --all -- --check` reports an unrelated pre-existing formatting diff
in `crates/od-host/src/storage_abi_v1.rs`; that file was not changed. Existing
unused-code warnings remain. Independent review approved with no remaining
findings.


### Stage 7 runner frontier after ISSUE-359

After exact `49 FF C3` (`INC R11`) is admitted, firmware retires 9,078
instructions and stops at RIP `0x20180e`, bytes `49 89 F6` (`MOV R14,RSI`,
ISSUE-360), with `Unsupported { opcode: 137 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 is
empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat. Full
od-isa (2,322/1,591/126/29/6/1,133/7/15; zero doc tests), paged machine quantum
(79/79), workspace all-targets check, scoped rustfmt and diff-check pass.
`cargo fmt --all -- --check` reports an unrelated pre-existing formatting diff
in `crates/od-host/src/storage_abi_v1.rs`; that file was not changed. Existing
unused-code warnings remain. Independent review approved with no remaining
findings.

### Stage 7 runner frontier after ISSUE-358

After exact `48 83 C0 20` (`ADD RAX,0x20`) is admitted, firmware retires 9,077
instructions and stops at RIP `0x20180b`, bytes `49 FF C3` (`INC R11`, ISSUE-359),
with `Unsupported { opcode: 255 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 is
empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat. Full
od-isa (2,322/1,591/126/29/6/1,129/7/15; zero doc tests), paged machine quantum
(79/79), workspace all-targets check, scoped rustfmt and diff-check pass.
`cargo fmt --all -- --check` reports an unrelated pre-existing formatting diff
in `crates/od-host/src/storage_abi_v1.rs`; that file was not changed. Existing
unused-code warnings remain. Independent review approved with no remaining
findings.

### Stage 7 runner frontier after ISSUE-360

After exact `49 89 F6` (`MOV R14,RSI`) is admitted, firmware retires 9,079
instructions and stops at RIP `0x201811`, bytes `49 39 C0` (`CMP R8,RAX`,
ISSUE-361), with `Unsupported { opcode: 57 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 is
empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat. Full
od-isa (2,322/1,591/126/29/6/1,137/7/15; zero doc tests), paged machine quantum
(79/79), workspace all-targets check, scoped rustfmt and diff-check pass.
`cargo fmt --all -- --check` reports an unrelated pre-existing formatting diff
in `crates/od-host/src/storage_abi_v1.rs`; that file was not changed.
Independent review approved with no remaining findings.

### Stage 7 runner frontier after ISSUE-361

After exact `49 39 C0` (`CMP R8,RAX`) is admitted, firmware retires 9,080
instructions and stops at RIP `0x201814`, bytes `0F 85 C5 FE FF FF` (`JNZ
rel32 -0x13b`, ISSUE-362), with `Unsupported { opcode: 133 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 is
empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.
Full od-isa suites pass (2,322/1,591/126/29/6/1,141/7/15; zero doc tests), paged machine quantum passes (79/79), workspace all-targets `cargo check --offline` passes, scoped rustfmt and diff-check pass. Workspace `cargo fmt --all -- --check` still reports pre-existing formatting differences in untouched `crates/od-host/src/storage_abi_v1.rs` and `tools/image-tool/tests/cli.rs`. Independent review approved with no findings.

### Stage 7 runner frontier after ISSUE-362

After exact `0F 85 C5 FE FF FF` (JNZ rel32 -0x13b) is admitted, firmware
retires 9,831 instructions and stops at RIP `0x20181a`, bytes `E9 9E FE FF FF`
(JMP rel32 -0x162, ISSUE-363), with `Unsupported { opcode: 233 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 is
empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.
Full od-isa suites pass (2,322/1,591/126/29/6/1,146/7/15; zero doc tests), paged machine quantum passes (79/79), workspace all-targets `cargo check --offline` passes, scoped rustfmt and diff-check pass. Workspace `cargo fmt --all -- --check` still reports pre-existing formatting differences in untouched `crates/od-host/src/storage_abi_v1.rs` and `tools/image-tool/tests/cli.rs`. Independent review approved with no findings.

### Stage 7 runner frontier after ISSUE-363

After exact `E9 9E FE FF FF` (JMP rel32 -0x162) is admitted, firmware retires
9,832 instructions and stops at RIP `0x2016bd`, bytes `66 C7 07 FF FF` (MOV
word ptr [RDI],0xffff, ISSUE-364), with `Unsupported { opcode: 199 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 is
empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.
Full od-isa suites pass (2,322/1,591/126/29/6/1,151/7/15; zero doc tests), paged machine quantum passes (79/79), workspace all-targets `cargo check --offline` passes, scoped rustfmt and diff-check pass. Workspace `cargo fmt --all -- --check` still reports pre-existing formatting differences in untouched `crates/od-host/src/storage_abi_v1.rs` and `tools/image-tool/tests/cli.rs`. Independent review approved with no findings.

### Stage 7 runner frontier after ISSUE-364

After exact `66 C7 07 FF FF` (MOV word ptr [RDI],0xffff) is admitted, firmware
retires 9,833 instructions and stops at RIP `0x2016c2`, bytes `E9 65 01 00 00`
(JMP rel32 +0x165, ISSUE-365), with `Unsupported { opcode: 233 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1 is
empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.
Full od-isa suites pass (2,322/1,591/126/29/6/1,156/7/15; zero doc tests), paged machine quantum passes (81/81), workspace all-targets `cargo check --offline` passes, scoped rustfmt and diff-check pass. Workspace `cargo fmt --all -- --check` still reports pre-existing formatting differences in untouched `crates/od-host/src/storage_abi_v1.rs` and `tools/image-tool/tests/cli.rs`. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-365

After exact `E9 65 01 00 00` (JMP rel32 +0x165) is admitted, firmware retires
9,834 instructions and stops at RIP `0x20182c`, bytes `48 83 C4 08`
(`ADD RSP,8`, ISSUE-366), with `Unsupported { opcode: 131 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

Full od-isa suites pass (2,322/1,591/126/29/6/1,161/7/15; zero doc tests), paged
machine quantum passes (81/81), workspace all-targets cargo check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review is
pending. ISSUE-201 remains the unrelated CLD test expectation caveat.


### Stage 7 runner frontier after ISSUE-366

After exact `48 83 C4 08` (ADD RSP,8) is admitted, firmware retires 9,835
instructions and stops at RIP `0x201830`, byte `5B` (`POP RBX`, ISSUE-367),
with `Unsupported { opcode: 91 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.
Full od-isa suites pass (2,322/1,591/126/29/6/1,165/7/15; zero doc tests), paged
machine quantum passes (81/81), workspace all-targets check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-367

After exact `5B` (POP RBX) is admitted, firmware retires 9,836 instructions and
stops at RIP `0x201831`, bytes `41 5C` (POP R12, ISSUE-368), with
`Unsupported { opcode: 92 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.
Full od-isa suites pass (2,322/1,591/126/29/6/1,171/7/15; zero doc tests), paged
machine quantum passes (84/84), workspace all-targets cargo check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings. ISSUE-201 remains the unrelated CLD test expectation caveat.


### Stage 7 runner frontier after ISSUE-368

After exact `41 5C` (POP R12) is admitted, firmware retires 9,837 instructions
and stops at RIP `0x201833`, bytes `41 5D` (POP R13, ISSUE-369), with
`Unsupported { opcode: 93 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.
Full od-isa suites pass (2,322/1,591/126/29/6/1,177/7/15; zero doc tests),
paged machine quantum passes (87/87), workspace all-targets cargo check passes
with existing warnings, and scoped rustfmt/diff-check pass. Independent review
is pending.


### Stage 7 runner frontier after ISSUE-370

After exact `41 5E` (POP R14) is admitted, firmware retires 9,839 instructions
and stops at RIP `0x201837`, bytes `41 5F` (POP R15, ISSUE-371), with
`Unsupported { opcode: 95 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.
Full od-isa suites pass (2,322/1,591/126/29/6/1,189/7/15; zero doc tests),
paged machine quantum passes (93/93), workspace all-targets cargo check passes
with existing warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-369

After exact `41 5D` (POP R13) is admitted, firmware retires 9,838 instructions
and stops at RIP `0x201835`, bytes `41 5E` (POP R14, ISSUE-370), with
`Unsupported { opcode: 94 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.
Full od-isa suites pass (2,322/1,591/126/29/6/1,183/7/15; zero doc tests),
paged machine quantum passes (90/90), workspace all-targets cargo check passes
with existing warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-371

After exact `41 5F` (POP R15) is admitted, firmware retires 9,840 instructions
and stops at RIP `0x201839`, bytes `5D C3` (POP RBP, ISSUE-372), with
`Unsupported { opcode: 93 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.
Full od-isa suites pass (2,322/1,591/126/29/6/1,195/7/15; zero doc tests),
paged machine quantum passes (96/96), workspace all-targets cargo check passes
with existing warnings, and scoped rustfmt/diff-check pass. Independent review
approved with no findings.


### Stage 7 runner frontier after ISSUE-372

After bare `5D` (POP RBP) is admitted, firmware retires 9,841 instructions and
stops at RIP `0x20183a`, byte `C3` (near RET, ISSUE-373), with
`Unsupported { opcode: 195 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.
Full od-isa suites pass (2,322/1,591/126/29/6/1,201/7/15; zero doc tests),
paged machine quantum passes (99/99), workspace all-targets cargo check passes
with existing warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-373

After bare `C3` (near RET) is admitted, firmware retires 9,842 instructions
and returns to RIP `0x200fe7`, bytes `66 83 7C 24 18 FF` (CMP word
[RSP+0x18],-1, ISSUE-374), where it stops with
`Unsupported { opcode: 131 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.
Full od-isa suites pass (2,322/1,591/126/29/6/1,208/7/15; zero doc tests),
paged machine quantum passes (102/102), workspace all-targets cargo check passes
with existing warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-374

After exact `66 83 7C 24 18 FF` (`CMP word ptr [RSP+0x18],-1`) is admitted,
the runner retires 9,843 instructions and stops at RIP `0x200fed`, bytes
`75 3C` (JNZ rel8 +0x3c, ISSUE-375), with `Unsupported { opcode: 117 }`.
Image `/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

This exact base-profile compare reads two bytes at RSP+0x18 through the tracked
GuestMemory path, applies shared 16-bit CMP flags, and changes no register or
memory state. Read and final-immediate fetch faults are atomic. Five focused
ISA tests and two four-level machine tests cover arithmetic flags and
definedness, A/no-D page-walk effects, neighbors, and CPL3/other-profile
isolation. Full od-isa suites (2,322/1,591/126/29/6/1,213/7/15; zero doc
tests), paged machine quantum (104/104), workspace all-targets offline check,
scoped rustfmt and diff-check pass. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-375

After exact `75 3C` (JNZ rel8 +0x3c) is admitted, firmware retires 9,847
instructions and stops at RIP `0x200ffe`, bytes `4C 89 E9` (MOV RCX,R13,
ISSUE-376), with `Unsupported { opcode: 137 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

This exact base-profile JNZ reads ZF, preserves RFLAGS and definedness, and
uses the signed rel8 from next RIP only when taken. Target canonicality is
checked only for the taken branch. Six focused branch tests plus the other-
profile rejection test cover state, definedness, boundary, fetch-fault and
neighbor behavior. Full od-isa suites (2,322/1,591/126/29/6/1,214/7/15; zero
doc tests), paged machine quantum (104/104), workspace all-targets offline
check, scoped rustfmt and diff-check pass. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-376

After exact `4C 89 E9` (MOV RCX,R13) is admitted, firmware retires 9,848
instructions and stops at RIP `0x201001`, bytes `4D 89 E0` (MOV R8,R12,
ISSUE-377), with `Unsupported { opcode: 137 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

The admitted exact base-profile instruction copies qword R13 to RCX, preserving
RFLAGS, definedness and all other state. Four focused tests and the shared
other-profile matrix cover the encoding, routing, fetch atomicity and profile
boundary. Full od-isa, paged machine quantum (104/104), workspace all-targets
offline check, scoped rustfmt and diff-check pass. Independent review approved
with no findings.


### Stage 7 runner frontier after ISSUE-377

After exact `4D 89 E0` (MOV R8,R12) is admitted, firmware retires 9,849
instructions and stops at RIP `0x201004`, bytes `41 89 D9` (MOV R9D,EBX,
ISSUE-378; REX.W is clear and the dword write zero-extends R9), with
`Unsupported { opcode: 137 }`. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

The admitted exact base-profile instruction copies qword R12 to R8, preserving
RFLAGS, definedness and all other state. Four focused tests cover the encoding,
routing, fetch atomicity and profile boundary. Full od-isa suites, paged machine
quantum (104/104), workspace all-targets offline check, scoped rustfmt and
diff-check pass. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-378

After exact `41 89 D9` (MOV R9D,EBX) is admitted, firmware retires 9,850
instructions and stops at RIP `0x201007`, bytes `E8 24 02 00 00` (CALL rel32
+0x224, ISSUE-379), with `Unsupported { opcode: 232 }`. REX.W is clear, so the
dword write zero-extends R9. Image `/private/tmp/od-fw-s7-04-issue256.bin` has
SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`;
COM1 is empty. ISSUE-201 remains the unrelated stale CLD test expectation
caveat.

The admitted exact base-profile instruction copies EBX's low dword to R9D,
zero-extends R9 and preserves RFLAGS, definedness and all other state. Four
focused tests cover the encoding, zero-extension, fetch atomicity and profile
boundary. Full od-isa suites, paged machine quantum (104/104), workspace
all-targets offline check, scoped rustfmt and diff-check pass. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-379

After exact `E8 24 02 00 00` (CALL rel32 +0x224) is admitted, firmware retires
9,857 instructions and stops at RIP `0x20123a`, bytes `48 83 EC 18` (SUB
RSP,0x18, ISSUE-380), with `Unsupported { opcode: 131 }`. The call targets next
RIP +0x224 (`0x201230`) and pushes next RIP through the tracked stack-write
path before committing RSP/RIP; flags are preserved. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

Four focused ISA tests and two machine tests cover target and return address,
tracked four-level page-walk A/D effects, stack #PF/#SS, fetch atomicity and
profile boundaries. Full od-isa suites pass (2,322/1,591/126/29/6/1,230/7/15;
zero doc tests), paged machine quantum passes (106/106), workspace all-targets
offline cargo check passes with existing warnings, and scoped rustfmt and
diff-check pass. Independent review approved with no findings.


### Stage 7 runner frontier after ISSUE-380

After exact `48 83 EC 18` (SUB RSP,0x18) is admitted, firmware retires 9,858
instructions and stops at RIP `0x20123e`, bytes `66 C7 44 24 10 00 00` (word
store, ISSUE-381), with `Unsupported { opcode: 199 }`. SUB uses qword shared
arithmetic semantics with sign-extended imm8 `0x18`; flags/definedness update,
and the resulting RSP is not canonicality-checked until later use. The
instruction itself does not access memory. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

Three focused ISA tests pass for arithmetic/flag edge cases and definedness,
noncanonical-result behavior, and immediate-fetch atomicity; neighboring,
CPL3 and other-profile rejection tests pass. Full od-isa suites pass
(2,322/1,591/126/29/6/1,233/7/15; zero doc tests), paged machine quantum passes
(106/106), workspace all-targets offline check passes with existing warnings,
and scoped rustfmt/diff-check pass. Independent review approved with no
findings.


### Stage 7 runner frontier after ISSUE-381

After exact `66 C7 44 24 10 00 00` (MOV word ptr [RSP+0x10],0) is admitted,
firmware retires 9,859 instructions and stops at RIP `0x201245`, bytes
`48 C7 44 24 08 00 00 00 00` (MOV qword ptr [RSP+8],0, ISSUE-382), with
`Unsupported { opcode: 199 }`. The word store writes two bytes through tracked
GuestMemory; state changes only RIP after success. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

Six focused ISA tests, the other-profile matrix, and two machine tests for the
tracked four-level store/WP atomicity pass. Full od-isa suites pass
(2,322/1,591/126/29/6/1,239/7/15; zero doc tests), paged machine quantum passes
(108/108), workspace all-targets offline check passes with existing warnings,
and scoped rustfmt/diff-check pass. Independent review approved with no
findings.

### Stage 7 runner frontier after ISSUE-382

After exact `48 C7 44 24 08 00 00 00 00` (MOV qword ptr [RSP+8],0) is admitted,
the runner retires 9,861 instructions and stops at RIP `0x201251`, bytes
`0F 84 17 02 00 00` (JZ rel32 +0x217, ISSUE-383), with
`Unsupported { opcode: 132 }`. The C7 imm32 is sign-extended to qword zero; the
store uses tracked memory and preserves registers/flags. The image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

Focused ISA tests pass (6/6), other-profile matrix 1/1, and machine tests 2/2.
Full od-isa suites pass (2,322/1,591/126/29/6/1,245/7/15; zero doc tests), paged machine quantum passes (110/110), workspace all-targets offline check passes with existing warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.

### Stage 7 runner frontier after ISSUE-383

After exact `0F 84 17 02 00 00` (JZ rel32 +0x217) is admitted, the firmware
runner retires 9,862 instructions and stops at RIP `0x201257`, bytes `48 01 CE`
(ADD RSI,RCX, ISSUE-384), with `Unsupported { opcode: 1 }`. The branch preserves
RFLAGS/definedness, uses ZF, and canonicalizes only a taken target. Image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD test expectation caveat.

Five focused ISA tests and the other-profile matrix pass. Full od-isa suites pass (2,322/1,591/126/29/6/1,250/7/15; zero doc tests), paged machine quantum passes (110/110), workspace all-targets offline check passes with existing warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.

### Stage 7 runner frontier after ISSUE-384

After exact `48 01 CE` (ADD RSI,RCX) is admitted, the firmware runner retires
9,863 instructions and stops at RIP `0x20125a`, bytes `49 C1 E0 04` (SHL R8,4,
ISSUE-385), with `Unsupported { opcode: 193 }`. The qword register ADD writes
RSI and arithmetic flags/definedness while preserving other state. The image
`/private/tmp/od-fw-s7-04-issue256.bin` has SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`; COM1
is empty. ISSUE-201 remains the unrelated stale CLD expectation caveat.

Focused ISA tests pass (4/4), other-profile matrix 1/1. Full od-isa suites pass
(2,322/1,591/126/29/6/1,254/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with
no findings.

### ISSUE-385 — bounded helper shift

The base paged firmware profile admits only exact `49 C1 E0 04` (qword
`SHL R8,4`). Count 4 updates CF/SF/ZF/PF and leaves OF/AF undefined; the shared
helper retains their prior stored values. The focused result, fetch-fault,
neighbor and CPL3 tests pass (4/4), and the other-profile matrix passes (1/1).
ISSUE-201 remains the unrelated CLD caveat.

On image `/private/tmp/od-fw-s7-04-issue256.bin` (SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`), the
runner advances to `4B 8D 1C 40` (LEA RBX,[R8+R8*2], ISSUE-386), RIP
`0x20125e`, after 9,864 retired instructions, `Unsupported { opcode: 141 }`;
COM1 is empty. Full od-isa suites pass (2,322/1,591/126/29/6/1,258/7/15; zero
doc tests), paged machine quantum passes (110/110), workspace all-targets
offline cargo check, scoped rustfmt and `git diff --check` pass. Independent
review approved with no findings.

### ISSUE-386 — bounded helper SIB LEA

The base paged firmware profile admits only exact `4B 8D 1C 40`
(`LEA RBX,[R8+R8*2]`). The SIB computes a qword 3*R8 using REX.X/B extended
index/base and scale 2. No memory read or canonicality check occurs; only RBX
and RIP change, while flags/definedness remain unchanged. Focused success,
fetch-fault, neighbor and CPL3 tests pass (4/4); the other-profile matrix passes
(1/1). ISSUE-201 remains the unrelated CLD caveat.

On image `/private/tmp/od-fw-s7-04-issue256.bin` (SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`), the
runner advances to `BD 01 00 00 00` (MOV EBP,1, ISSUE-387), RIP `0x201265`,
after 9,866 retired instructions, `Unsupported { opcode: 189 }`; COM1 is empty.
Full od-isa suites pass (2,322/1,591/126/29/6/1,262/7/15; zero doc tests),
paged machine quantum passes (110/110), workspace all-targets offline cargo
check, scoped rustfmt and `git diff --check` pass. Independent review approved
with no findings.

### ISSUE-387 — bounded helper immediate register initialization

This slice adds only exact no-prefix `BD 01 00 00 00` (`MOV EBP,1`) to the base
paged firmware profile; existing admissions do not change. The 32-bit write
zero-extends RBP and preserves flags. Four focused tests cover success,
final-immediate fetch fault, neighbors and CPL3; a compatibility test confirms
the pre-existing `66 BD 01 00` (`MOV BP,1`) still preserves upper RBP bits. The
qword `48 BD 01 00 00 00 00 00 00 00` form remains unsupported, and the
other-profile matrix passes (1/1). ISSUE-201 remains the unrelated CLD caveat.

On image `/private/tmp/od-fw-s7-04-issue256.bin` (SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`), the
runner advances to `49 BE 00 00 00 00 10 00 00 00` (MOV R14,0x1000000000,
ISSUE-388), RIP `0x20126a`, after 9,867 retired instructions,
`Unsupported { opcode: 190 }`; COM1 is empty. Full od-isa suites pass
(2,322/1,591/126/29/6/1,267/7/15; zero doc tests), paged machine quantum passes
(110/110), workspace all-targets offline cargo check, scoped rustfmt and
`git diff --check` pass. Independent review approved with no findings.

### ISSUE-388 — exact helper MOV R14,imm64

The base paged firmware profile admits only `49 BE 00 00 00 00 10 00 00 00`
(`MOV R14,0x1000000000`). It writes the full imm64, advances RIP, and preserves
all other state including flags/definedness. Final-immediate fetch faults are
atomic. Tests cover exact state, neighboring encodings, CPL3, and other-profile
isolation; the pre-existing exact MOV R15,imm64 form remains admitted.
ISSUE-201 remains the unrelated CLD caveat.

The firmware runner advances to `4A 8D 04 19` (LEA RAX,[RCX+R11], ISSUE-389),
RIP `0x201277`, after 9,869 retired instructions, `Unsupported { opcode: 141 }`;
COM1 is empty. The image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Full
od-isa suites pass (2,322/1,591/126/29/6/1,271/7/15; zero doc tests), paged
machine quantum passes (110/110), workspace all-targets offline cargo check
passes with existing warnings, and scoped rustfmt and `git diff --check` pass.
Independent review approved with no findings.

### ISSUE-390 — exact helper ADD RAX,4

The base paged firmware profile admits only `48 83 C0 04` (`ADD RAX,4`),
using qword ADD result, arithmetic flags and definedness. It changes RAX/RIP
and arithmetic RFLAGS state; unrelated CPU state is preserved. The exact
immediate fetch fault is atomic, and neighboring forms, CPL3 and other profiles
remain unsupported. ISSUE-201 remains the unrelated CLD caveat.

The runner on image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe` advances
to `48 39 D0` (CMP RAX,RDX, ISSUE-391), RIP `0x20127f`, after 9,871 retired
instructions, `Unsupported { opcode: 57 }`; COM1 is empty. Full od-isa suites
pass (2,322/1,591/126/29/6/1,279/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline cargo check passes with
existing warnings, and scoped rustfmt and `git diff --check` pass. Independent review approved with no findings.

### ISSUE-389 — exact helper LEA RAX,[RCX+R11]

The base paged firmware profile admits only `4A 8D 04 19` (`LEA RAX,[RCX+R11]`).
REX.W+X select qword width and R11 index; RCX is the SIB base, scale is 1,
and displacement is zero. This register-only address calculation does not
access memory or fault on a noncanonical result. It changes RAX/RIP and
preserves flags/definedness. Tests cover full state, wrap/noncanonical values,
fetch-fault atomicity, neighbors, CPL3 and other-profile isolation. ISSUE-201
remains the unrelated CLD caveat.

The firmware runner advances to `48 83 C0 04` (ADD RAX,4, ISSUE-390), RIP
`0x20127b`, after 9,870 retired instructions, `Unsupported { opcode: 131 }`;
COM1 is empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Full
od-isa suites pass (2,322/1,591/126/29/6/1,275/7/15; zero doc tests), paged
machine quantum passes (110/110), workspace all-targets offline cargo check
passes with existing warnings, and scoped rustfmt and `git diff --check` pass.
Independent review approved with no findings.

### ISSUE-391 — exact helper CMP RAX,RDX

The base paged firmware profile admits only `48 39 D0` (`CMP RAX,RDX`): qword
subtraction flags and definedness update while both operands and other GPRs are
preserved. Final-ModRM fetch faults are atomic; other encodings, CPL3 and other
profiles remain unsupported. ISSUE-201 remains the unrelated CLD caveat.

The runner on image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe` advances
to `0F 87 48 02 00 00` (JA rel32 +0x248, ISSUE-392), RIP `0x201282`, after
9,872 retired instructions, `Unsupported { opcode: 135 }`; COM1 is empty. Full
od-isa passes (2,322/1,591/126/29/6/1,283/7/15; 0 doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes, and
scoped rustfmt/diff-check pass. Independent review approved with no findings.

### ISSUE-392 — exact helper JA rel32 +0x248

Base `PagedCpl0ProbeV1` admits only `0F 87 48 02 00 00` (`JA rel32 +0x248`):
branch iff CF=0 && ZF=0, signed displacement relative to next RIP, with flags
and definedness preserved. Only a taken target is canonicality-checked. Other
displacements, conditions, prefixes, CPL3 and other profiles remain outside
the allowlist. ISSUE-201 remains the unrelated CLD caveat.

On image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`, the
runner advances to `4E 8D 04 19` (`LEA R8,[RCX+R11]`, ISSUE-393), RIP
`0x201288`, after 9,873 retired instructions, `Unsupported { opcode: 141 }`;
COM1 is empty. Full od-isa passes (2,322/1,591/126/29/6/1,288/7/15; 0 doc
tests), paged machine quantum passes (110/110), workspace all-targets offline
check passes, and scoped rustfmt/diff-check pass. Independent review approved
with no findings.

### ISSUE-393 — `4E 8D 04 19` (`LEA R8,[RCX+R11]`)

The base paged profile now admits only this exact qword register SIB form.
REX.R selects R8, REX.X selects R11 as the index, and RCX is the scale-one
base. It updates R8/RIP only; flags remain unchanged and the computed offset
does not trigger a memory access or canonicality check. Focused tests pass
(4/4), and the other-profile matrix passes (1/1). ISSUE-201 remains the
unrelated CLD caveat.

With image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`, the
runner advances to `49 83 C0 08` (ADD R8,8, ISSUE-394), RIP `0x20128c`, after
9,874 retired instructions, `Unsupported { opcode: 131 }`; COM1 is empty. Full
od-isa passes (2,322/1,591/126/29/6/1,292/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes, and
scoped rustfmt/diff-check pass. Independent review approved with no findings.

### ISSUE-394 — `49 83 C0 08` (`ADD R8,8`)

The base paged profile admits this exact unprefixed qword R8 ADD form. REX.W/B
select R8, and opcode 83 sign-extends imm8 +8. It updates R8 and arithmetic
flags/definedness while preserving all other state. Focused tests pass (4/4),
and the other-profile matrix passes (1/1). ISSUE-201 remains the unrelated CLD
caveat.

With image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`, the
runner advances to `49 39 D0` (CMP R8,RDX, ISSUE-395), RIP `0x201290`, after
9,875 retired instructions, `Unsupported { opcode: 57 }`; COM1 is empty. Full
od-isa passes (2,322/1,591/126/29/6/1,296/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review is
approved with no findings.

### ISSUE-395 — `49 39 D0` (`CMP R8,RDX`)

The base paged profile admits only this exact qword register CMP. REX.W/B select
R8 as the r/m operand and RDX as the reg operand. Shared subtraction updates
arithmetic flags/definedness without a GPR write; all other state is preserved.
Focused state/flags/fetch-fault/neighbor/CPL3 tests pass (4/4), and the
other-profile matrix passes (1/1). ISSUE-201 remains the unrelated CLD caveat.

With image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`, runner
advances to `0F 87 4C 02 00 00` (JA rel32 +0x24c, ISSUE-396), RIP `0x201293`,
after 9,876 retired instructions, `Unsupported { opcode: 135 }`; COM1 is empty.
Full od-isa passes (2,322/1,591/126/29/6/1,300/7/15; zero doc tests), paged
machine quantum passes (110/110), workspace all-targets offline check passes
with existing warnings, and scoped rustfmt/diff-check pass. Independent review
is pending.

### ISSUE-396 — `0F 87 4C 02 00 00` (`JA rel32 +0x24c`)

The base paged profile admits only this exact displacement. JA branches when
CF=0 && ZF=0; the signed rel32 is relative to next RIP. Flags/definedness are
preserved, with target canonicality checked only when taken. Focused tests pass
(5/5), and the other-profile matrix passes (1/1). ISSUE-201 remains the
unrelated CLD caveat.

With image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`, runner
advances to `48 83 C0 10` (ADD RAX,0x10, ISSUE-397), RIP `0x20129d`, after
9,878 retired instructions, `Unsupported { opcode: 131 }`; COM1 is empty. Full
od-isa passes (2,322/1,591/126/29/6/1,305/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review is
pending.

### ISSUE-397 — `48 83 C0 10` (`ADD RAX,0x10`)

The base paged profile admits only this exact qword RAX immediate ADD. Opcode
83 sign-extends imm8 +0x10; shared arithmetic updates RAX and arithmetic
flags/definedness. Focused result/flags/fetch-fault/neighbor/CPL3 tests pass
(4/4), and the other-profile matrix passes (1/1). ISSUE-201 remains the
unrelated CLD caveat.

With image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`, runner
advances to `0F 87 4D 02 00 00` (JA rel32 +0x24d, ISSUE-398), RIP `0x2012a4`,
after 9,880 retired instructions, `Unsupported { opcode: 135 }`; COM1 is empty.
Full od-isa passes (2,322/1,591/126/29/6/1,309/7/15; zero doc tests), paged
machine quantum passes (110/110), workspace all-targets offline check passes
with existing warnings, and scoped rustfmt/diff-check pass. Independent review
is pending.

### ISSUE-398 — `0F 87 4D 02 00 00` (`JA rel32 +0x24d`)

The base paged profile admits only this exact JA displacement. Condition is
CF=0 && ZF=0, target is signed rel32 from next RIP, flags/definedness are
preserved, and canonicality is checked only when taken. Focused tests pass
(5/5); other-profile matrix passes (1/1). ISSUE-201 remains the unrelated CLD
caveat.

With image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`, runner
advances to `49 83 C0 18` (ADD R8,0x18, ISSUE-399), RIP `0x2012ae`, after
9,882 retired instructions, `Unsupported { opcode: 131 }`; COM1 is empty. Full
od-isa passes (2,322/1,591/126/29/6/1,314/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review is
pending.

### ISSUE-399 — `49 83 C0 18` (`ADD R8,0x18`)

Firmware slice admits only this exact qword ADD immediate form in the base
paged profile. The immediate is sign-extended imm8; R8 and arithmetic flags /
definedness update through shared semantics. Focused tests pass (4/4), and the
other-profile matrix passes (1/1). ISSUE-201 remains the unrelated CLD caveat.

With image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`, runner
advances to `0F 87 4E 02 00 00` (JA rel32 +0x24e, ISSUE-400), RIP `0x2012b5`,
after 9,884 retired instructions, `Unsupported { opcode: 135 }`; COM1 is empty.
Full `cargo test --offline -p od-isa --quiet` passes (2,322/1,591/126/29/6/1,318/7/15; zero doc tests), paged machine quantum passes (110/110), `cargo check --workspace --all-targets --offline` passes with existing warnings, and scoped rustfmt/diff-check pass. Independent review is pending.

### ISSUE-400 — `0F 87 4E 02 00 00` (`JA rel32 +0x24e`)

The firmware profile admits only this exact JA displacement. CF=0 && ZF=0
selects the branch; rel32 is relative to next RIP, flags/definedness are
preserved, and target canonicality is checked only when taken. Focused tests
pass (5/5), and other-profile matrix passes (1/1). ISSUE-201 remains the
unrelated CLD caveat.

With image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`, runner
advances to `0F 87 4F 02 00 00` (JA rel32 +0x24f, ISSUE-401), RIP `0x2012c6`,
after 9,888 retired instructions, `Unsupported { opcode: 135}`; COM1 is empty.
Full `cargo test --offline -p od-isa --quiet` passes (2,322/1,591/126/29/6/1,323/7/15; zero doc tests), paged machine quantum passes (110/110), `cargo check --workspace --all-targets --offline` passes with existing warnings, and scoped rustfmt/diff-check pass. Independent review is pending.

### ISSUE-401 — `0F 87 4F 02 00 00` (`JA rel32 +0x24f`)

The firmware profile admits only this exact JA displacement. CF=0 && ZF=0
selects the branch, signed rel32 is relative to next RIP, flags/definedness are
preserved, and canonicality is checked only when taken. Focused tests pass
(5/5), prior adjacent JA regressions pass (1/1 each), and other-profile matrix
passes (1/1). ISSUE-201 remains the unrelated CLD caveat.

Image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe` runner
advances to `46 8B 04 1E` (MOV R8D,dword ptr [RSI+R11], ISSUE-402), RIP
`0x2012cc`, after 9,889 retired instructions, `Unsupported { opcode: 139}`;
COM1 is empty. Full od-isa passes (2,322/1,591/126/29/6/1,328/7/15; zero doc
tests), paged machine quantum passes (110/110), workspace check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.

### ISSUE-402 — `46 8B 04 1E` (`MOV R8D,dword ptr [RSI+R11]`)

The firmware profile admits only this exact indexed dword load. REX.R/X select
the destination/index; the SIB computes 64-bit RSI+R11 and the tracked read
zero-extends its dword into R8 while preserving flags. Focused tests pass (6/6)
and other-profile matrix passes (1/1). ISSUE-201 remains the unrelated CLD
caveat.

Image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe` runner
advances to `41 8D 40 FF` (LEA EAX,[R8-1], ISSUE-403), RIP `0x2012d0`, after
9,890 retired instructions, `Unsupported { opcode: 141}`; COM1 is empty. Full
od-isa suites pass (2,322/1,591/126/29/6/1,334/7/15; zero doc tests), paged
machine quantum passes (110/110), workspace all-targets offline check passes
with existing warnings, and scoped rustfmt/diff-check pass. Independent review
approved with no findings.

### ISSUE-403 — `41 8D 40 FF` (`LEA EAX,[R8-1]`)

The firmware profile admits only this exact dword LEA. REX.B selects R8 as the
64-bit address base; qword effective-address arithmetic applies signed disp8
-1, then EAX receives the low dword and zero-extends RAX. LEA makes no memory
access or canonicality check and preserves flags/definedness. Focused tests
pass (4/4), and other-profile matrix passes (1/1). ISSUE-201 remains the
unrelated CLD caveat.

Image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe` runner
advances to `83 F8 09` (CMP EAX,9, ISSUE-404), RIP `0x2012d4`, after 9,891
retired instructions, `Unsupported { opcode: 131}`; COM1 is empty. Full od-isa
suites pass (2,322/1,591/126/29/6/1,338/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review is
pending.

### ISSUE-404 — `83 F8 09` (`CMP EAX,9`)

The firmware profile admits only this exact dword accumulator compare. Opcode
83 sign-extends imm8 9 to dword width; arithmetic flags/definedness follow the
shared CMP operation, and EAX is not written. Focused tests pass (4/4), and the
other-profile matrix passes (1/1). ISSUE-201 remains the unrelated CLD caveat.

Image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe` runner
advances to `0F 83 B2 01 00 00` (JAE rel32 +0x1b2, ISSUE-405), RIP `0x2012d7`,
after 9,892 retired instructions, `Unsupported { opcode: 131}`; COM1 is empty.
Full od-isa suites pass (2,322/1,591/126/29/6/1,342/7/15; zero doc tests),
paged machine quantum passes (110/110), workspace all-targets offline check
passes with existing warnings, and scoped rustfmt/diff-check pass. Independent
review approved with no findings.


### ISSUE-405 — `0F 83 B2 01 00 00` (JAE rel32 +0x1b2)

The base paged firmware profile admits only this exact JAE displacement. CF=0
takes the branch regardless of ZF; rel32 is relative to next RIP, flags and
definedness are preserved, and canonicality is checked only on the taken path.
Focused tests pass (5/5) and other-profile matrix passes (1/1). ISSUE-201
remains the unrelated CLD caveat.

Image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe` runner
advances to `41 83 F8 09` (CMP R8D,9, ISSUE-406), RIP `0x2012df`, after 9,894
retired instructions, `Unsupported { opcode: 131}`, `com1_bytes=0` (expected
runner exit 5 for unsupported). Full od-isa suites pass
(2,322/1,591/126/29/6/1,347/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.


### ISSUE-406 — `41 83 F8 09` (CMP R8D,9)

The base paged firmware profile admits only this exact REX.B dword compare.
REX.B selects R8D, REX.W is clear, and imm8 9 is sign-extended to dword width.
The shared CMP operation updates arithmetic flags/definedness without writing
R8. Focused tests pass (4/4), the CMP EAX regression passes (4/4), and
other-profile matrix passes (1/1). ISSUE-201 remains the unrelated CLD caveat.

Image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe` runner
advances to `0F 94 C0` (SETE AL, ISSUE-407), RIP `0x2012e3`, after 9,895
retired instructions, `Unsupported { opcode: 148}`, `com1_bytes=0` (expected
runner exit 5 for unsupported). Full od-isa suites pass
(2,322/1,591/126/29/6/1,351/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.


### ISSUE-407 — `0F 94 C0` (SETE AL)

The base paged firmware profile admits only this exact unprefixed register
form. ZF controls the 0/1 value written to AL; upper RAX, flags and flag
definedness are preserved. The instruction has no data-memory access. Focused
tests pass (4/4), and the other-profile matrix passes (1/1). ISSUE-201 remains
the unrelated CLD caveat.

Image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe` runner
advances to `01 C0` (ADD EAX,EAX, ISSUE-408), RIP `0x2012e6`, after 9,896
retired instructions, `Unsupported { opcode: 1}`, `com1_bytes=0` (expected runner
exit 5 for unsupported). Full od-isa suites pass
(2,322/1,591/126/29/6/1,355/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.


### ISSUE-408 — `01 C0` (ADD EAX,EAX)

The base paged firmware profile admits only this exact unprefixed register
ADD. The dword sum is written to EAX, zero-extending RAX; shared arithmetic
semantics set flags/definedness. Focused tests pass (4/4), and the other-profile
matrix passes (1/1). ISSUE-201 remains the unrelated CLD caveat.

Image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe` runner
advances to `41 83 F8 08` (CMP R8D,8, ISSUE-409), RIP `0x2012e8`, after 9,897
retired instructions, `Unsupported { opcode: 131}`, `com1_bytes=0` (expected
runner exit 5 for unsupported). Full od-isa suites pass
(2,322/1,591/126/29/6/1,359/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.


### ISSUE-409 — exact `CMP R8D,8` (`41 83 F8 08`)

The exact REX.B dword compare uses sign-extended imm8 8. REX.B selects R8D;
the compare ignores the high half, writes no GPR, and uses shared arithmetic
flags/definedness. Focused tests pass (4/4), and the other-profile matrix passes
(1/1). Full od-isa passes (2,322/1,591/126/29/6/1,363/7/15; zero doc tests),
paged machine quantum passes (110/110), workspace all-targets offline check
passes with existing warnings, and scoped rustfmt/diff-check pass. Independent
review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

Image SHA-256 `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`
runner advances to `0F 44 C5` (CMOVE EAX,EBP, ISSUE-410), RIP `0x2012ec`, after
9,898 retired instructions, `Unsupported { opcode: 68}`, `com1_bytes=0`.

### ISSUE-410 — exact `CMOVE EAX,EBP` (`0F 44 C5`)

Only exact `0F 44 C5` is admitted in the base paged profile. ZF=1 copies EBP's
low dword into EAX; ZF=0 writes back old low EAX, zero-extending RAX on either
path. Flags and definedness remain unchanged. Focused tests pass (4/4), and
other-profile matrix passes (1/1). Full od-isa passes
(2,322/1,591/126/29/6/1,367/7/15; zero doc tests), paged machine quantum passes
(110/110), workspace all-targets offline check passes with existing warnings,
and scoped rustfmt/diff-check pass. Independent review approved with no
findings. ISSUE-201 remains the unrelated CLD caveat.

Runner advances to `66 41 39 C1` (CMP R9W,AX, ISSUE-411), RIP `0x2012ef`, after
9,899 retired instructions, `Unsupported { opcode: 57}`, COM1 empty.

### ISSUE-411 — exact `CMP R9W,AX` (`66 41 39 C1`)

Only exact `66 41 39 C1` is admitted. Operand-size override selects word width;
REX.B selects R9W as the r/m destination, compared with AX. CMP updates word
subtraction flags/definedness and writes neither register. Focused tests pass
(4/4), and the other-profile matrix passes (1/1). Full od-isa passes
(2,322/1,591/126/29/6/1,371/7/15; zero doc tests), paged machine quantum passes
(110/110), workspace all-targets offline check passes with existing warnings,
and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

Runner advances to `0F 82 9D 01 00 00` (JB rel32 +0x19d, ISSUE-412), RIP
`0x2012f3`, after 9,900 retired instructions, unsupported opcode 130, COM1 empty.

### ISSUE-412 — exact `JB rel32 +0x19d` (`0F 82 9D 01 00 00`)

The firmware bytes `0F 82 9D 01 00 00` at RIP `0x2012f3` are admitted only in
the exact base-profile form. JB is taken iff CF=1; the signed rel32 target is
relative to next RIP, flags/definedness remain unchanged, and canonicality is
checked only when taken. Focused tests pass (5/5), other-profile matrix passes
(1/1), full od-isa passes (2,322/1,591/126/29/6/1,376/7/15; zero doc tests),
paged machine quantum passes (110/110), workspace all-targets offline check
and scoped rustfmt/diff-check pass. Independent review approved with no findings. ISSUE-201
remains the unrelated CLD caveat.

Runner advances to `42 80 7C 04 08 01` (CMP byte ptr [RSP+R8+8],1; ISSUE-413),
RIP `0x2012f9`, after 9,901 retired instructions, unsupported opcode 128,
COM1 empty.

### ISSUE-413 — exact `CMP byte ptr [RSP+R8+8],1` (`42 80 7C 04 08 01`)

The exact base-profile instruction uses REX.X to select R8 as the SIB index,
with RSP base and disp8 +8. It reads one byte through tracked memory and
compares it with 1, updating arithmetic flags/definedness without register or
memory writes. Fetch and read faults are atomic. Focused tests pass (5/5),
other-profile matrix passes (1/1), full od-isa passes
(2,322/1,591/126/29/6/1,381/7/15; zero doc tests), paged machine quantum passes
(110/110), workspace all-targets offline check and scoped rustfmt/diff-check
pass. Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

Runner advances to `0F 84 9D 01 00 00` (JZ rel32 +0x19d; ISSUE-414), RIP
`0x2012ff`, after 9,902 retired instructions, unsupported opcode 132, COM1 empty.

### ISSUE-414 — exact `JZ rel32 +0x19d` (`0F 84 9D 01 00 00`)

The exact base-profile JZ form is admitted. It branches when ZF=1, computes its
signed rel32 target from next RIP, preserves flags/definedness, and checks
canonicality only on the taken path. Focused tests pass (5/5), other-profile
matrix passes (1/1), full od-isa passes (2,322/1,591/126/29/6/1,386/7/15; zero
doc tests), paged machine quantum passes (110/110), workspace all-targets offline
check and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

Runner advances to `46 8B 64 1E 04` (MOV R12D,dword ptr [RSI+R11+4]; ISSUE-415),
RIP `0x201305`, after 9,903 retired instructions, unsupported opcode 139,
COM1 empty.

### ISSUE-415 — exact `MOV R12D,dword ptr [RSI+R11+4]` (`46 8B 64 1E 04`)

Only this exact base-profile load is admitted. REX.R selects R12D; REX.X
selects the R11 SIB index; RSI is the base with disp8 +4. The tracked dword
read zero-extends R12 and leaves flags unchanged. Fetch, noncanonical-address
and data-read faults do not commit CPU state. Focused tests pass (6/6),
other-profile matrix passes (1/1), full od-isa passes
(2,322/1,591/126/29/6/1,392/7/15; zero doc tests), paged machine quantum passes
(110/110), workspace all-targets offline check and scoped rustfmt/diff-check
pass. Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

Runner advances to `4E 8B 7C 1E 08` (MOV R15,qword ptr [RSI+R11+8]; ISSUE-416),
RIP `0x20130a`, after 9,904 retired instructions, unsupported opcode 139,
COM1 empty.

### ISSUE-416 — exact `MOV R15,qword ptr [RSI+R11+8]`

The base paged firmware profile admits only `4E 8B 7C 1E 08`. REX.R selects
R15, REX.X selects R11 as the SIB index, RSI is the base and disp8 is +8. The
tracked qword read preserves flags; fetch, noncanonical-address and data-read
faults do not commit R15 or RIP. Focused tests pass (6/6), other-profile matrix
passes (1/1), full od-isa passes (2,322/1,591/126/29/6/1,398/7/15; zero doc
tests), paged machine quantum passes (110/110), workspace all-targets offline
check passes with existing warnings, and scoped rustfmt/diff-check pass.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

Runner advances to `4A 8B 44 1E 10` (MOV RAX,qword ptr [RSI+R11+0x10]; ISSUE-417),
RIP `0x20130f`, after 9,905 retired instructions, unsupported opcode 139,
COM1 empty.

### ISSUE-417 — exact `MOV RAX,qword ptr [RSI+R11+0x10]`

The base paged firmware profile admits only `4A 8B 44 1E 10`. REX.X selects
R11 as the SIB index, RSI is the base and disp8 is +0x10. The tracked qword
read preserves flags; fetch, noncanonical-address and data-read faults do not
commit RAX or RIP. Focused tests pass (6/6), other-profile matrix passes
(1/1), full od-isa passes (2,322/1,591/126/29/6/1,404/7/15; zero doc tests),
paged machine quantum passes (110/110), workspace all-targets offline check
passes with existing warnings, and scoped rustfmt/diff-check pass. Independent
review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

Runner advances to `46 8B 6C 1E 1C` (MOV R13D,dword ptr [RSI+R11+0x1c]; ISSUE-418),
RIP `0x201314`, after 9,906 retired instructions, unsupported opcode 139,
COM1 empty.

### ISSUE-418 — exact `MOV R13D,dword ptr [RSI+R11+0x1c]`

The base paged firmware profile admits only `46 8B 6C 1E 1C`. REX.R selects
R13D, REX.X selects R11 as the SIB index, RSI is the base and disp8 is +0x1c.
The tracked dword read zero-extends R13 and preserves flags; fetch,
noncanonical-address and data-read faults do not commit R13 or RIP. Focused
tests pass (6/6), other-profile matrix passes (1/1), full od-isa passes
(2,322/1,591/126/29/6/1,410/7/15; zero doc tests), paged machine quantum passes
(110/110), workspace all-targets offline check passes with existing warnings,
and scoped rustfmt/diff-check pass. Independent review approved with no findings. ISSUE-201
remains the unrelated CLD caveat.

Runner advances to `42 C6 44 04 08 01` (MOV byte ptr [RSP+R8+8],1; ISSUE-419),
RIP `0x201319`, after 9,907 retired instructions, unsupported opcode 198,
COM1 empty.

### ISSUE-419 — exact `MOV byte ptr [RSP+R8+8],1` (`42 C6 44 04 08 01`)

At RIP `0x201319`, admit only this exact immediate byte store in the base
paged profile. REX.X selects R8 as the SIB index; RSP is the base, scale is 1,
disp8 is +8 and the immediate is 1. The tracked store writes one byte and
preserves registers and RFLAGS. Fetch, noncanonical RSP-based address and data
write faults do not retire the instruction or commit RIP; the data fault is
reported without partial memory modification. Focused byte-store/state/flags/
write-fault/noncanonical/fetch-fault/neighbors/CPL3 tests pass (6/6), other-
profile matrix passes (1/1). Full od-isa passes
(2,322/1,591/126/29/6/1,416/7/15; zero doc tests), paged machine quantum passes
(110/110), workspace all-targets offline check passes with existing warnings,
and scoped rustfmt/diff-check pass. Independent review approved with no findings. ISSUE-201
remains the unrelated CLD caveat.

Runner advances to `41 83 FC 03` (CMP R12D,3; ISSUE-420) at RIP `0x20131f`,
after 9,908 retired instructions, unsupported opcode 131, COM1 empty.

### ISSUE-420 — exact `CMP R12D,3` (`41 83 FC 03`)

At RIP `0x20131f`, admit only exact `41 83 FC 03` in the base paged profile.
REX.B selects R12D, and opcode 83 sign-extends imm8 3 to dword width. The
compare reads the low 32-bit operand, ignores upper R12, updates subtraction
flags and their definedness, and leaves all GPRs unchanged. Final-immediate
fetch faults leave flags and RIP unchanged. Focused dword-CMP/flags/
definedness/register-preservation/fetch-fault/neighbors/CPL3 tests pass (4/4),
other-profile matrix passes (1/1). Full od-isa passes
(2,322/1,591/126/29/6/1,420/7/15; zero doc tests), paged machine quantum passes
(110/110), workspace all-targets offline check passes with existing warnings,
and scoped rustfmt/diff-check pass. Independent review approved with no findings. ISSUE-201
remains the unrelated CLD caveat.

Runner advances to `0F 87 5B 01 00 00` (JA rel32 +0x15b; ISSUE-421) at RIP
`0x201323`, after 9,909 retired instructions, unsupported opcode 135, COM1
empty.

### ISSUE-421 runner frontier

The runner confirms exact bytes `0F 87 5B 01 00 00` at RIP `0x201323` after
9,909 retired instructions (image SHA-256
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`). After
admission, it advances to `41 83 FD 04` (ISSUE-422) at RIP `0x201329` after
9,910 retired instructions; Unsupported opcode 131, COM1 empty. The admitted
JA uses CF=0 && ZF=0 and checks only a taken target's canonicality. Full od-isa
passes (2,322/1,591/126/29/6/1,425/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-422 runner frontier

At RIP `0x201329`, the runner encountered exact `41 83 FD 04` (CMP R13D,4).
After admission it advances to `0F 83 76 01 00 00` (JAE rel32 +0x176;
ISSUE-423) at RIP `0x20132d` after 9,911 retired instructions; Unsupported
opcode 131, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Full od-isa
passes (2,322/1,591/126/29/6/1,429/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-423 runner frontier

At RIP `0x20132d`, the runner encountered `0F 83 76 01 00 00` (JAE rel32
+0x176). After admission it advances to `41 F6 C4 02` (TEST R12B,2; ISSUE-424)
at RIP `0x201333` after 9,912 retired instructions; Unsupported opcode 246,
COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Full od-isa
passes (2,322/1,591/126/29/6/1,434/7/15; zero doc tests), paged
machine quantum passes (110/110), workspace all-targets offline check passes
with existing warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-424 runner frontier

At RIP `0x201333`, the runner encountered exact bytes `41 F6 C4 02` (TEST
R12B,2). After admission it advances to `45 89 C5` (MOV R13D,R8D, ISSUE-425)
at RIP `0x201339` after 9,914 retired instructions, Unsupported opcode 137,
COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Full
od-isa passes (2,322/1,591/126/29/6/1,438/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-425 runner frontier

At RIP `0x201339`, the runner encountered exact bytes `45 89 C5` (MOV
R13D,R8D). After admission it advances to `41 83 CD 08` (OR R13D,8, ISSUE-426)
at RIP `0x20133c` after 9,915 retired instructions, Unsupported opcode 131,
COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Full
od-isa passes (2,322/1,591/126/29/6/1,442/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-426 runner frontier

At RIP `0x20133c`, the runner encountered exact bytes `41 83 CD 08` (OR R13D,8).
After admission it advances to `41 83 FD 09` (CMP R13D,9, ISSUE-427) at RIP
`0x201340` after 9,916 retired instructions, Unsupported opcode 131, COM1
empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Full
od-isa passes (2,322/1,591/126/29/6/1,446/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-427 runner frontier

At RIP `0x201340`, the runner encountered exact bytes `41 83 FD 09` (CMP
R13D,9). After admission it advances to `0F 85 3A 01 00 00` (JNZ rel32 +0x13a,
ISSUE-428) at RIP `0x201344` after 9,917 retired instructions, Unsupported
opcode 133, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Full
od-isa passes (2,322/1,591/126/29/6/1,450/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review
approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-428 runner frontier

At RIP `0x201344`, the runner encountered exact bytes `0F 85 3A 01 00 00`
(JNZ rel32 +0x13a). After admission it advances to `41 F6 C4 01` (TEST R12B,1,
ISSUE-429) at RIP `0x20134a` after 9,918 retired instructions, Unsupported
opcode 246, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Full
od-isa passes (2,322/1,591/126/29/6/1,455/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review
approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-429 runner frontier

At RIP `0x20134a`, the runner encountered exact bytes `41 F6 C4 01`
(TEST R12B,1). After admission it advances to `41 83 C8 08` (OR R8D,8,
ISSUE-430) at RIP `0x201370` after 9,920 retired instructions, Unsupported
opcode 131, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Full
od-isa passes (2,322/1,591/126/29/6/1,459/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review
approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-430 runner frontier

At RIP `0x201370`, the runner encountered exact bytes `41 83 C8 08` (OR R8D,8).
After admission it advances to `75 14` (JNZ rel8 +0x14, ISSUE-431) at RIP
`0x201378` after 9,922 retired instructions, Unsupported opcode 117, COM1
empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Full
od-isa passes (2,322/1,591/126/29/6/1,463/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review
pending. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-431 runner frontier

At RIP `0x201378`, the runner encountered exact bytes `75 14` (JNZ rel8 +0x14).
After admission it advances to `0F 84 00 01 00 00` (JZ rel32 +0x100,
ISSUE-432) at RIP `0x20137e` after 9,924 retired instructions, Unsupported
opcode 132, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Full
od-isa passes (2,322/1,591/126/29/6/1,464/7/15; zero doc tests), paged machine
quantum passes (110/110), workspace all-targets offline check passes with
existing warnings, and scoped rustfmt/diff-check pass. Independent review
pending. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-432 runner frontier

At RIP `0x20137e`, the runner encountered exact bytes `0F 84 00 01 00 00`
(JZ rel32 +0x100). After admission it advances to `48 85 C0` (TEST RAX,RAX,
ISSUE-433) at RIP `0x201384` after 9,925 retired instructions, Unsupported
opcode 133, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Five
focused profile tests and the other-profile matrix pass. Full od-isa passes
(2,322/1,591/126/29/6/1,469/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review is pending.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-433 runner frontier

At RIP `0x201384`, the runner encountered exact bytes `48 85 C0`
(TEST RAX,RAX). After admission it advances to `75 37` (JNZ rel8 +0x37,
ISSUE-434) at RIP `0x201387` after 9,926 retired instructions, Unsupported
opcode 117, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Four
focused TEST profile tests and the other-profile matrix pass. Full od-isa
passes (2,322/1,591/126/29/6/1,473/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review is approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-434 runner frontier

At RIP `0x201387`, the runner encountered exact bytes `75 37` (JNZ rel8 +0x37).
Admission advances execution to `49 81 FF FF FF 00 00` (CMP R15,0xffff;
ISSUE-435) at RIP `0x2013c0` after 9,927 retired instructions, Unsupported
opcode 129, COM1 empty. The image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Five
focused cases and other-profile matrix 1/1 pass. Full od-isa passes
(2,322/1,591/126/29/6/1,478/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass; independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-435 runner frontier

At RIP `0x2013c0`, the runner encountered exact bytes `49 81 FF FF FF 00 00`
(CMP R15,0xffff). Admission advances execution to `0F 87 B0 00 00 00` (JA
rel32 +0xb0; ISSUE-436) at RIP `0x2013c7` after 9,928 retired instructions,
Unsupported opcode 135, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Four
focused tests and other-profile matrix 1/1 pass. Full od-isa passes
(2,322/1,591/126/29/6/1,482/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass; independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-436 runner frontier

At RIP `0x2013c7`, the runner encountered exact bytes `0F 87 B0 00 00 00`
(JA rel32 +0xb0). Admission advances to `4C 01 F8` (ADD RAX,R15; ISSUE-437)
at RIP `0x2013cd` after 9,929 retired instructions, Unsupported opcode 1,
COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Five focused tests and other-profile matrix 1/1 pass. Full od-isa passes
(2,322/1,591/126/29/6/1,487/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass; independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-437 runner frontier

The exact base-profile `4C 01 F8` (ADD RAX,R15) retires and updates qword RAX
plus arithmetic flags/definedness; all other state is preserved. Runner reaches
`41 0F 92 C0` (SETB R8B, ISSUE-438) at RIP `0x2013d0` after 9,930 retired
instructions, Unsupported opcode 146, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Four focused tests and the other-profile matrix (1/1) pass. Full od-isa passes
(2,322/1,591/126/29/6/1,491/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-438 runner frontier

Exact base-profile `41 0F 92 C0` (SETB R8B) retires, writes only the low R8
byte from CF and preserves RFLAGS/definedness. Runner reaches `48 3D 01 00 01
00` (CMP RAX,0x10001, ISSUE-439) at RIP `0x2013d4` after 9,931 retired
instructions, Unsupported opcode 61, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Four focused tests and the other-profile matrix (1/1) pass. Full od-isa passes
(2,322/1,591/126/29/6/1,495/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-439 runner frontier

Exact base-profile `48 3D 01 00 01 00` compares qword RAX against imm32
`0x10001`, updates arithmetic flags/definedness and writes no GPR. Runner
reaches `0F 93 C0` (SETAE AL, ISSUE-440) at RIP `0x2013da` after 9,932 retired
instructions, Unsupported opcode 147, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Four focused tests and the other-profile matrix (1/1) pass. Full od-isa passes
(2,322/1,591/126/29/6/1,499/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-440 runner frontier

Exact base-profile `0F 93 C0` (SETAE AL) retires, writing only AL to 1 when
CF=0 or 0 when CF=1; upper RAX, other GPRs, RFLAGS and definedness are
preserved. Runner reaches `44 08 C0` (OR AL,R8B, ISSUE-441) at RIP `0x2013dd`
after 9,933 retired instructions, Unsupported opcode 8, COM1 empty. Image
SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Four focused tests and the other-profile matrix (1/1) pass. Full od-isa passes
(2,322/1,591/126/29/6/1,503/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-441 runner frontier

Exact base-profile `44 08 C0` (OR AL,R8B) retires, using REX.R to select R8B
as source and writing only AL. CF/OF clear; SF/ZF/PF follow the byte result;
AF becomes undefined, with remaining GPRs preserved. Runner reaches
`0F 85 97 00 00 00` (JNZ rel32 +0x97, ISSUE-442) at RIP `0x2013e0` after
9,934 retired instructions, Unsupported opcode 133, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Four
focused tests and the other-profile matrix (1/1) pass. Full od-isa passes
(2,322/1,591/126/29/6/1,507/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-442 runner frontier

Exact base-profile `0F 85 97 00 00 00` (JNZ rel32 +0x97) retires, testing ZF
and preserving RFLAGS/definedness. A taken branch uses next RIP plus signed
rel32 and validates target canonicality; not-taken fall-through is deferred to
the next fetch. Runner reaches `49 83 C3 30` (ADD R11,0x30, ISSUE-443) at RIP
`0x2013e6` after 9,935 retired instructions, Unsupported opcode 131, COM1
empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Five
focused tests and the other-profile matrix (1/1) pass. Full od-isa passes
(2,322/1,591/126/29/6/1,512/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-443 runner frontier

Exact base-profile `49 83 C3 30` (ADD R11,0x30) retires with qword
sign-extended-immediate semantics and shared arithmetic flags/definedness.
Runner reaches `49 FF C2` (INC R10, ISSUE-444) at RIP `0x2013ea` after 9,936
retired instructions, Unsupported opcode 255, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Four
focused tests and the other-profile matrix (1/1) pass. Full od-isa passes
(2,322/1,591/126/29/6/1,516/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-444 runner frontier

Exact base-profile `49 FF C2` (INC R10) retires with qword semantics, updates
OF/SF/ZF/AF/PF and preserves CF. Runner reaches `4C 39 DB` (CMP RBX,R11,
ISSUE-445) at RIP `0x2013ed` after 9,937 retired instructions, Unsupported
opcode 57, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Four
focused tests and the other-profile matrix (1/1) pass. Full od-isa passes
(2,322/1,591/126/29/6/1,520/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-445 runner frontier

Exact base-profile `4C 39 DB` compares qword RBX with qword R11 and updates
subtraction flags without changing GPRs. Runner reaches `0F 85 81 FE FF FF`
(JNZ rel32 -0x17f, ISSUE-446) at RIP `0x2013f0` after 9,938 retired
instructions, Unsupported opcode 133, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Four
focused tests and the other-profile matrix (1/1) pass. Full od-isa passes
(2,322/1,591/126/29/6/1,524/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-446 runner frontier

Exact base-profile `0F 85 81 FE FF FF` is JNZ rel32 -0x17f. It branches when
ZF=0, derives the target from next RIP, preserves flags/definedness, and checks
canonicality only for a taken target. Runner reaches `0F 84 E6 00 00 00` (JZ
rel32 +0xe6, ISSUE-447) at RIP `0x201391` after 9,990 retired instructions,
Unsupported opcode 132, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Five
focused tests and the other-profile matrix (1/1) pass. Full od-isa passes
(2,322/1,591/126/29/6/1,529/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-447 runner frontier

Exact base-profile `0F 84 E6 00 00 00` is JZ rel32 +0xe6. It branches when
ZF=1, derives the target from next RIP, preserves flags/definedness, and checks
canonicality only for a taken target. Runner reaches `75 23` (JNZ rel8 +0x23, ISSUE-448) at RIP `0x20139b` after 9,992
retired instructions, Unsupported opcode 117, COM1 empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Five
focused tests and the other-profile matrix (1/1) pass. Full od-isa passes
(2,322/1,591/126/29/6/1,534/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-448 runner frontier

Exact base-profile `75 23` is JNZ rel8 +0x23. It branches when ZF=0, derives
the target from next RIP, preserves flags/definedness, and checks canonicality
only for a taken target. Runner reaches `4C 39 F0` (CMP RAX,R14, ISSUE-449) at
RIP `0x2013a4` after 9,995 retired instructions, Unsupported opcode 57, COM1
empty. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`. Five
focused tests and the other-profile matrix (1/1) pass. Full od-isa passes
(2,322/1,591/126/29/6/1,539/7/15; zero doc tests), paged machine quantum
passes (110/110), workspace all-targets offline check passes with existing
warnings, and scoped rustfmt/diff-check pass. Independent review approved with no findings.
ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-449 runner frontier

Exact base-profile `4C 39 F0` compares qword RAX and R14, updating arithmetic
flags and advancing RIP with both GPRs preserved. The runner reaches
`0F 97 C0` (SETA AL, ISSUE-450) at RIP `0x2013a7` after 9,996 retired
instructions. It reports Unsupported opcode 151 with empty COM1. Image
SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-450 runner frontier

Exact base-profile `0F 97 C0` (SETA AL) writes the predicate CF=0 and ZF=0
to AL. It advances RIP and preserves upper RAX, RFLAGS and flag definedness.
The runner reaches `0F 85 CA 00 00 00` (JNZ rel32 +0xca, ISSUE-451) at RIP
`0x2013ad` after 9,998 retired instructions. It reports Unsupported opcode 133
with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-451 runner frontier

Exact base-profile `0F 85 CA 00 00 00` (JNZ rel32 +0xca) reads ZF and checks
only a taken target for canonicality. This runner reaches `EB 31` (JMP rel8
+0x31, ISSUE-452) at RIP `0x2013b3` after 9,999 retired instructions. It
reports Unsupported opcode 235 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-452 runner frontier

Exact base-profile `EB 31` (JMP rel8 +0x31) at RIP `0x2013b3` targets
`0x2013e6`. With budget 10000 the runner stops there with 10,000 retired and
`BudgetExhausted`. With budget 20000 it reaches `41 83 F8 07` (CMP R8D,0x7,
ISSUE-453) at RIP `0x201350` with 10,181 retired and Unsupported opcode 131.
COM1 is empty in both runs. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-453 runner frontier

Exact base-profile `41 83 F8 07` (CMP R8D,7) updates dword comparison flags
and advances RIP with full R8 preserved. With budget 20000 the runner
reaches `0F 87 5A 01 00 00` (JA rel32 +0x15a, ISSUE-454) at RIP `0x201354`
after 10,182 retired instructions. It reports Unsupported opcode 135 with
empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-454 runner frontier

Exact base-profile `0F 87 5A 01 00 00` (JA rel32 +0x15a) uses CF and ZF and
checks a taken target for canonicality. With budget 20000 the runner
reaches `4C 09 F8` (OR RAX,R15, ISSUE-455) at RIP `0x20135a` after 10,183
retired instructions. It reports Unsupported opcode 9 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-455 runner frontier

Exact base-profile `4C 09 F8` (OR RAX,R15) writes a qword result to RAX,
advances RIP and updates logical flags. With budget 20000 the runner reaches
`0F 84 83 00 00 00` (JZ rel32 +0x83, ISSUE-456) at RIP `0x20135d` after
10,184 retired instructions. It reports Unsupported opcode 132 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-456 runner frontier

Exact base-profile `0F 84 83 00 00 00` (JZ rel32 +0x83) reads ZF and checks
a taken target for canonicality. With budget 20000 the runner reaches
`B8 01 00 00 00` (MOV EAX,1, ISSUE-457) at RIP `0x2013f6` after 10,299
retired instructions. It reports Unsupported opcode 184 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-457 runner frontier

Exact base-profile `B8 01 00 00 00` (MOV EAX,1) zero-extends into RAX and
advances RIP with flags and definedness preserved. With budget 20000 the
runner reaches `80 7C 24 09 00` (CMP byte ptr [RSP+0x9],0, ISSUE-458) at RIP
`0x2013fb` after 10,300 retired instructions. It reports Unsupported opcode
128 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-458 runner frontier

Exact base-profile `80 7C 24 09 00` (CMP byte ptr [RSP+9],0) reads one byte
and advances RIP after updating flags. With budget 20000 the runner
reaches `74 71` (JZ rel8 +0x71, ISSUE-459) at RIP `0x201400` after 10,301
retired instructions. It reports Unsupported opcode 116 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-459 runner frontier

Exact base-profile `74 71` (JZ rel8 +0x71) reads ZF and checks a taken
target for canonicality. With budget 20000 the runner reaches
`B8 02 00 00 00` (MOV EAX,2, ISSUE-460) at RIP `0x201402` after 10,302 retired
instructions. It reports Unsupported opcode 184 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-460 runner frontier

Exact base-profile `B8 02 00 00 00` (MOV EAX,2) zero-extends into RAX and
preserves flags and definedness. With budget 20000 the runner reaches
`80 7C 24 0A 01` (CMP byte ptr [RSP+0xa],1, ISSUE-461) at RIP `0x201407`
after 10,303 retired instructions. It reports Unsupported opcode 128 with
empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-461 runner frontier

Exact base-profile `80 7C 24 0A 01` (CMP byte ptr [RSP+0xa],1) reads one byte
and advances RIP after updating flags. With budget 20000 the runner reaches
`75 65` (JNZ rel8 +0x65, ISSUE-462) at RIP `0x20140c` after 10,304 retired
instructions. It reports Unsupported opcode 117 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-462 runner frontier

Exact base-profile `75 65` (JNZ rel8 +0x65) uses ZF and checks a taken
target for canonicality. With budget 20000 the runner reaches
`B8 03 00 00 00` (MOV EAX,3, ISSUE-463) at RIP `0x20140e` after 10,305 retired
instructions. It reports Unsupported opcode 184 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-463 runner frontier

Exact base-profile `B8 03 00 00 00` (MOV EAX,3) zero-extends into RAX and
advances RIP while preserving flags and definedness. With budget 20000 the
runner reaches `80 7C 24 0B 01` (CMP byte ptr [RSP+0xb],1, ISSUE-464) at RIP
`0x201413` after 10,306 retired instructions. It reports Unsupported opcode
128 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-464 runner frontier

Exact base-profile `80 7C 24 0B 01` (CMP byte ptr [RSP+0xb],1) reads one byte
and advances RIP after updating arithmetic flags. With budget 20000 the
runner reaches `75 59` (JNZ rel8 +0x59, ISSUE-465) at RIP `0x201418` after
10,307 retired instructions. It reports Unsupported opcode 117 with empty
COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-465 runner frontier

Exact base-profile `75 59` (JNZ rel8 +0x59) uses ZF and checks a taken
target for canonicality. With budget 20000 the runner reaches
`B8 04 00 00 00` (MOV EAX,4, ISSUE-466) at RIP `0x20141a` after 10,308
retired instructions. It reports Unsupported opcode 184 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-466 runner frontier

Exact base-profile `B8 04 00 00 00` (MOV EAX,4) zero-extends into RAX and
advances RIP while preserving flags and definedness. With budget 20000 the
runner reaches `80 7C 24 0C 01` (CMP byte ptr [RSP+0xc],1, ISSUE-467) at RIP
`0x20141f` after 10,309 retired instructions. It reports Unsupported opcode
128 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-467 runner frontier

Exact base-profile `80 7C 24 0C 01` (CMP byte ptr [RSP+0xc],1) reads one byte
and advances RIP after updating arithmetic flags. With budget 20000 the
runner reaches `75 4D` (JNZ rel8 +0x4d, ISSUE-468) at RIP `0x201424` after
10,310 retired instructions. It reports Unsupported opcode 117 with empty
COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-468 runner frontier

Exact base-profile `75 4D` (JNZ rel8 +0x4d) uses ZF and checks a taken
target for canonicality. With budget 20000 the runner reaches
`B8 05 00 00 00` (MOV EAX,5, ISSUE-469) at RIP `0x201426` after 10,311
retired instructions. It reports Unsupported opcode 184 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-469 runner frontier

Exact base-profile `B8 05 00 00 00` (MOV EAX,5) zero-extends into RAX and
advances RIP while preserving flags and definedness. With budget 20000 the
runner reaches `80 7C 24 0D 01` (CMP byte ptr [RSP+0xd],1, ISSUE-470) at RIP
`0x20142b` after 10,312 retired instructions. It reports Unsupported opcode
128 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-470 runner frontier

Exact base-profile `80 7C 24 0D 01` (CMP byte ptr [RSP+0xd],1) reads one byte
and advances RIP after updating arithmetic flags. With budget 20000 the
runner reaches `75 41` (JNZ rel8 +0x41, ISSUE-471) at RIP `0x201430` after
10,313 retired instructions. It reports Unsupported opcode 117 with empty
COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-471 runner frontier

Exact base-profile `75 41` (JNZ rel8 +0x41) uses ZF and checks a taken
target for canonicality. With budget 20000 the runner reaches
`B8 06 00 00 00` (MOV EAX,6, ISSUE-472) at RIP `0x201432` after 10,314
retired instructions. It reports Unsupported opcode 184 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-472 runner frontier

Exact base-profile `B8 06 00 00 00` (MOV EAX,6) zero-extends into RAX and
advances RIP while preserving flags and definedness. With budget 20000 the
runner reaches `80 7C 24 0E 01` (CMP byte ptr [RSP+0xe],1, ISSUE-473) at RIP
`0x201437` after 10,315 retired instructions. It reports Unsupported opcode
128 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-473 runner frontier

Exact base-profile `80 7C 24 0E 01` (CMP byte ptr [RSP+0xe],1) reads one byte
and advances RIP after updating arithmetic flags. With budget 20000 the
runner reaches `75 35` (JNZ rel8 +0x35, ISSUE-474) at RIP `0x20143c` after
10,316 retired instructions. It reports Unsupported opcode 117 with empty
COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-474 runner frontier

Exact base-profile `75 35` (JNZ rel8 +0x35) uses ZF and checks a taken
target for canonicality. With budget 20000 the runner reaches
`B8 07 00 00 00` (MOV EAX,7, ISSUE-475) at RIP `0x20143e` after 10,317
retired instructions. It reports Unsupported opcode 184 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-475 runner frontier

Exact base-profile `B8 07 00 00 00` (MOV EAX,7) zero-extends into RAX and
advances RIP while preserving flags and definedness. With budget 20000 the
runner reaches `80 7C 24 0F 00` (CMP byte ptr [RSP+0xf],0, ISSUE-476) at RIP
`0x201443` after 10,318 retired instructions. It reports Unsupported opcode
128 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-476 runner frontier

Exact base-profile `80 7C 24 0F 00` (CMP byte ptr [RSP+0xf],0) reads one byte
and advances RIP after updating arithmetic flags. With budget 20000 the
runner reaches `74 29` (JZ rel8 +0x29, ISSUE-477) at RIP `0x201448` after
10,319 retired instructions. It reports Unsupported opcode 116 with empty
COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-477 runner frontier

Exact base-profile `74 29` (JZ rel8 +0x29) uses ZF and checks a taken
target for canonicality. With budget 20000 the runner reaches
`66 41 83 F9 01` (CMP R9W,1, ISSUE-478) at RIP `0x20144a` after 10,320
retired instructions. It reports Unsupported opcode 131 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-478 runner frontier

Exact base-profile `66 41 83 F9 01` (CMP R9W,1) updates arithmetic flags
from R9[15:0] minus one and advances RIP. With budget 20000 the runner
reaches `0F 85 DD 00 00 00` (JNZ rel32 +0xdd, ISSUE-479) at RIP
`0x20144f` after 10,321 retired instructions. It reports Unsupported
opcode 133 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-479 runner frontier

Exact base-profile `0F 85 DD 00 00 00` (JNZ rel32 +0xdd) uses ZF and checks
a taken target for canonicality. With budget 20000 the runner takes the
branch and reaches `66 41 83 F9 02` (CMP R9W,2, ISSUE-480) at RIP
`0x201532` after 10,322 retired instructions. It reports Unsupported
opcode 131 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-480 runner frontier

Exact base-profile `66 41 83 F9 02` (CMP R9W,2) updates arithmetic flags
from R9[15:0] minus two and advances RIP. With budget 20000 the runner
reaches `75 18` (JNZ rel8 +0x18, ISSUE-481) at RIP `0x201537` after 10,323
retired instructions. It reports Unsupported opcode 117 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-481 runner frontier

Exact base-profile `75 18` (JNZ rel8 +0x18) uses ZF and checks a taken
target for canonicality. With budget 20000 the runner takes the branch to
`0x201551`, retires the existing word MOV there and reaches
`E9 66 FF FF FF` (JMP rel32 -0x9a, ISSUE-482) at RIP `0x201556` after
10,325 retired instructions. It reports Unsupported opcode 233 with empty
COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-482 runner frontier

Exact base-profile `E9 66 FF FF FF` (JMP rel32 -0x9a) adds the signed
displacement to next RIP and checks the target for canonicality. With
budget 20000 the runner jumps to `0x2014c1` and stops on `48 83 C4 18`
(ADD RSP,0x18, ISSUE-483) after 10,326 retired instructions. It reports
Unsupported opcode 131 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-483 runner frontier

Exact base-profile `48 83 C4 18` (ADD RSP,0x18) adjusts RSP and arithmetic
flags. With budget 20000 the runner proceeds through six POPs, RET and
the caller compare. It reaches `75 17` (JNZ rel8 +0x17, ISSUE-484) at RIP
`0x201012` after 10,335 retired instructions and reports Unsupported
opcode 117 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-484 runner frontier

Exact base-profile `75 17` (JNZ rel8 +0x17) uses ZF and checks a taken
target for canonicality. With budget 20000 the runner falls through to
`0x201014`, retires the existing LEA and MOV and reaches
`E8 AD 08 00 00` (CALL rel32 +0x8ad, ISSUE-485) at RIP `0x20101e` after
10,338 retired instructions. It reports Unsupported opcode 232 with empty
COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-485 runner frontier

Exact base-profile `E8 AD 08 00 00` (CALL rel32 +0x8ad) at `0x20101e`
pushes return RIP `0x201023` and branches to `0x2018d0`. With budget
20000 the runner stops at the target on `8B 46 1C` (MOV EAX,dword ptr
[RSI+0x1c], ISSUE-486) after 10,339 retired instructions. It reports
Unsupported opcode 139 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-486 runner frontier

Exact base-profile `8B 46 1C` (MOV EAX,dword ptr [RSI+0x1c]) reads four bytes,
zero-extends the value into RAX and advances RIP. With budget 20000 the
runner reaches `83 F8 01` (CMP EAX,1, ISSUE-487) at RIP `0x2018d3` after
10,340 retired instructions. It reports Unsupported opcode 131 with empty
COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-487 runner frontier

Exact base-profile `83 F8 01` (CMP EAX,1) updates arithmetic flags from
RAX[31:0] minus one and advances RIP. With budget 20000 the runner
reaches `75 1B` (JNZ rel8 +0x1b, ISSUE-488) at RIP `0x2018d6` after 10,341
retired instructions. It reports Unsupported opcode 117 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-488 runner frontier

Exact base-profile `75 1B` (JNZ rel8 +0x1b) uses ZF and checks a taken
target for canonicality. With budget 20000 the runner falls through to
`0x2018d8` and reaches `48 83 7E 20 00` (CMP qword ptr [RSI+0x20],0,
ISSUE-489) after 10,342 retired instructions. It reports Unsupported
opcode 131 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-489 runner frontier

Exact base-profile `48 83 7E 20 00` (CMP qword ptr [RSI+0x20],0) reads eight
bytes, updates arithmetic flags and advances RIP. With budget 20000 the
runner executes the CMP and falls through the existing JZ to `0x2018df`.
It stops on `0F B7 46 58` (MOVZX EAX,word ptr [RSI+0x58], ISSUE-490) after
10,344 retired instructions and reports Unsupported opcode 183 with empty
COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-490 runner frontier

Exact base-profile `0F B7 46 58` (MOVZX EAX,word ptr [RSI+0x58]) reads a
word, zero-extends it into RAX and advances RIP by four. With budget
20000 the runner reaches `48 83 F8 40` (CMP RAX,0x40, ISSUE-491) at RIP
`0x2018e3` after 10,345 retired instructions, reporting Unsupported
opcode 131 with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-491 runner frontier

Exact base-profile `48 83 F8 40` (CMP RAX,0x40) defines the arithmetic
flags at qword width and advances RIP by four. With budget 20000 the
runner reaches `76 21` (JBE rel8 +0x21, ISSUE-492) at RIP `0x2018e7`
after 10,346 retired instructions, reporting Unsupported opcode 118
with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-492 runner frontier

Exact base-profile `76 21` (JBE rel8 +0x21) branches when CF=1 or ZF=1.
With budget 20000 the runner takes the branch from `0x2018e7` and reaches
`66 85 C0` (TEST AX,AX, ISSUE-493) at RIP `0x20190a` after 10,347 retired
instructions. It reports Unsupported opcode 133 with empty COM1. Image
SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-493 runner frontier

Exact base-profile `66 85 C0` (TEST AX,AX) updates the logical flags at
word width and advances RIP by three. With budget 20000 the runner
reaches `74 26` (JZ rel8 +0x26, ISSUE-494) at RIP `0x20190d` after 10,348
retired instructions, reporting Unsupported opcode 116 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-494 runner frontier

Exact base-profile `74 26` (JZ rel8 +0x26) branches when ZF=1. With budget
20000 the runner takes the branch from `0x20190d` and reaches
`66 83 F8 40` (CMP AX,0x40, ISSUE-495) at RIP `0x201935` after 10,349
retired instructions. It reports Unsupported opcode 131 with empty COM1.
Image SHA-256 is `9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.

### ISSUE-495 runner frontier

Exact base-profile `66 83 F8 40` (CMP AX,0x40) defines the arithmetic
flags at word width and advances RIP by four. With budget 20000 the
runner reaches `74 15` (JZ rel8 +0x15, ISSUE-496) at RIP `0x201939`
after 10,350 retired instructions, reporting Unsupported opcode 116
with empty COM1. Image SHA-256 is
`9517c0603eb6a4c25ea813b42cff5f45a4a612264b7ff14a4c0b4b1c3348febe`.
Independent review approved with no findings. ISSUE-201 remains the unrelated CLD caveat.


## S7-32 M1a — Windows с несколькими vCPU

`boot-firmware --cpu-loop unified --guest windows --vcpus N` принимает N = 1..4. N = 3..4 доступны как экспериментальная диагностическая конфигурация раннера; продуктовая поддержка не объявлена до замеров S6-38 и проверки Windows. N > 1 использует `SmpScheduler` в чередовании либо один поток на vCPU с `--parallel`, квант 4096, по движку turbo на vCPU и handoff v1.17 (ROM capability gate ≥19); остальные варианты unified/firmware с N > 1 отвергаются. Каналы xHCI ввода и кадров, остановка хоста и realtime idle pacing доступны для 2..4 vCPU. AP не исполняется до INIT/SIPI; PM Shutdown/Reset останавливает scheduler после учёта выполненного префикса. Без доступного MAP_JIT работает общий шаг. N = 1 не получает новые ключи отчёта или снимка.

При N > 1 отчёт содержит `vcpus` и `quantum_instructions`, снимок — состояния каждого vCPU и peek через его CR3. `--turbo-stats` печатает статистику каждого движка и сумму. Доступные счётчики и их границы описаны в [WINDOWS](../testing/WINDOWS.md#s7-32-m1a--диагностика-чередования); marker/trace/system-table/histogram с N > 1 отвергаются. Важное ограничение legacy-журналов — [ISSUE-743](../KNOWN_ISSUES.md#issue-743). Синтетические тесты не означают успешную загрузку Windows с двумя CPU.


Журнал `--framebuffer-dir`/`--framebuffer-every` и `--phase-log` доступен unified-циклу: наблюдение после учёта виртуального времени на продолжающихся границах квантов и заключительный снимок используют тот же формат и лимиты, что firmware-loop. Порог периода проверяется на границе, а не посреди кванта. С журналом слитый turbo transition отключается; без журнала обычный путь не меняется.
