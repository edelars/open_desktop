# Карта проекта Open Desktop

Это нормативная карта размещения файлов. Общие правила — в [AGENTS.md](../AGENTS.md), архитектура — в [ARCHITECTURE.md](ARCHITECTURE.md), текущий план — в [plans/STAGE_2.md](plans/STAGE_2.md).

**Статус:** структура создана заранее по прямому поручению пользователя. Реализованы ограниченный CPU/JIT вертикальный срез, C ABI и smoke launcher ↔ VMHost; остальные каталоги остаются целевыми местами, а не подтверждёнными возможностями. Наличие каталога не означает готовность компонента и не расширяет задачу текущего этапа.

В этапе 2 принят MOV/v2 interpreter срез S2-08 и физически проверен
положительный memory oracle S2-09 (три programs ×2 и legacy 1010 cases ×2
на одном Intel CPU); методика и точные
границы — в [INTERPRETER](testing/INTERPRETER.md), фактические результаты —
в [отчёте](reports/STAGE_2_REPORT.md). Собственные исполняемые программы
нового среза находятся в [tests/fixtures/x86/stage2/](../tests/fixtures/x86/stage2/).
В S2-10 дополнительно проверены пять transfer программ (всего восемь v2 cases ×2)
и legacy 1010 cases ×2; [источники и evidence](reports/STAGE_2_REPORT.md#s2-10--transfer-extensions).
Это не подтверждает полный CPU или остальные memory/privileged формы.
S2-11 добавил arithmetic/eager flags: 313 новых cases, всего 321 v2 case ×2
и legacy 1010×2 прошли на одном Intel; [результат](reports/STAGE_2_REPORT.md#s2-11--арифметика-и-eager-flags)
отделяет положительный physical профиль от injected local fault checks.
S2-12 logic/TEST/NOT и semantic flags masks проверены в 197 новых cases,
всего 518×2; [результат](reports/STAGE_2_REPORT.md#s2-12--logic-testnot-и-semantic-definedness)
не объявляет полный CPU или аппаратную доставку guest #PF.
S2-13 shifts/rotates добавил 144 physical fixture inputs (142 register,
2 memory RMW); S2-14 добавил 38 успешных multiply/divide cases. Итоговый
корпус S2-09…14 прошёл 700 v2 inputs ×2 на Intel, без interpreter/native
различий; faulting divide cases проверены локальными unit tests и не входят
в physical fixtures. [S2-14 report](reports/STAGE_2_REPORT.md#s2-14--умножение-и-деление)
и [evidence](reports/data/stage2/multiply-divide-2026-10-22.json) фиксируют
результат и границу claim: physical `#DE` delivery/signal mapping не проверены.

Последовательные локальные S2-37av/aw/ax добавили interpreter-only register
profiles DIVPD, DIVPS и DIVSD; S2-37ax изменяет только low64 destination и
сохраняет high64. Оракулы и ограничения перечислены в [Stage 2 report](reports/STAGE_2_REPORT.md#s2-37ax--divsd-register-pair-interpreter-profile);
это локальные schema/interpreter checks, а не физическая приемка или поддержка
memory forms. S2-37be добавил CVTSD2SS: обновляется только destination.low32, high96
сохраняются; MXCSR rounding/FTZ и атомарные SIMD исключения ограничены
отдельным schema-v2 профилем.

## Куда класть изменение

| Что добавляется | Единственное основное место |
|---|---|
| SwiftUI/AppKit, окна и библиотека VM | `apps/macos/Sources/` |
| Главное окно и вкладки | [Библиотека и команды](../apps/macos/Sources/App/LibraryView.swift), [боковая панель](../apps/macos/Sources/App/LibrarySidebar.swift), [стили и обзор](../apps/macos/Sources/App/HomeDesign.swift), [группы окон](../apps/macos/Sources/App/MachineTabWorkspace.swift), [превью Metal](../apps/macos/Sources/App/MachineDisplayPreview.swift), [владение сеансом дисплея](../apps/macos/Sources/App/MachineWindowController.swift). [Методика проверки](testing/DESKTOP_APP.md#desktop-window-checks) |
| Ресурсы и настройки подписи приложения | `apps/macos/Resources/`, `apps/macos/Configuration/` |
| Выбор языка и чтение строк интерфейса (цель `ODLocalization`) | `apps/macos/Sources/Localization/`, каталоги переводов в `apps/macos/Resources/` |
| Общая Swift-библиотека приложения и CLI (цель `ODShared`, без `libod_host.a`; решение [ADR-0006](decisions/ADR-0006-desktop-app-shell.md)) | `apps/macos/Sources/Shared/` |
| Манифест Swift Package приложения, VMHost и CLI | `apps/Package.swift` |
| C-цель атомных функций транспорта кадров (`ODAtomics`) | `apps/macos/Sources/ODAtomics/` |
| Vendored C leaf для Unicode 17 `GuestNameKeyV1` (`ODUtf8proc`, только потребитель `ODShared`) | `apps/macos/Sources/ODUtf8proc/` |
| C-цель объявлений C ABI движка для VMHost (`ODHostABI`) | `apps/vmhost/Sources/ODHostABI/` |
| CLI управления машинами (`odctl`) | `apps/cli/Sources/` (создаётся в S11-13) |
| Жизненный цикл VMHost, IPC transport, мост к Rust | `apps/vmhost/Sources/` |
| Настройки helper/подписи | `apps/vmhost/Configuration/` |
| CPU state, x86 decoder, interpreter | `crates/od-isa/src/` |
| IR, ARM64 emitter, dispatcher, JIT-кеш | `crates/od-jit/src/` |
| Гостевая RAM/MMU/TLB, vCPU и устройства | `crates/od-machine/src/` |
| Форматы и проверка Secure Boot без I/O, включая разбор PE32+ и Authenticode, общие для firmware и защищённой границы NVRAM ([ADR-0011](decisions/ADR-0011-secure-boot-keys.md)) | `crates/od-uefi-security/src/` |
| Процессор команд TPM 2.0 и его состояние: чистая логика без шины и устройств; CRB-устройство остаётся в `od-machine` (решение D8, [ADR-0009](decisions/ADR-0009-vtpm-placement-and-crypto.md)) | `crates/od-tpm/src/` (фаза A — S7-21: команды Startup/Capability/Random/PCR/Hash/Clock; фаза B, срез A — S7-23: модули `hierarchy.rs` (иерархии, seeds, auth, enables, Clear), `session.rs` (HMAC-сессии, StartAuthSession, FlushContext), `nv.rs` (база NV-индексов), `crypto.rs` (HMAC/KDFa на крейте `hmac`, RSA-2048 на `rsa` и ECC P-256 на `p256`); фаза B, срез B — S7-23: модули `object.rs` (объекты, шаблоны, вывод primary-ключей, защита `outPrivate`) и `object_cmd.rs` (`CreatePrimary`, `Create`, `Load`, `LoadExternal`, `ReadPublic`, `Unseal`, `EvictControl`, `Sign`, `VerifySignature`); фаза B, срез C1 — S7-23: модули `asym.rs` (`RSA_Encrypt`, `RSA_Decrypt`, `ECDH_ZGen`), `da.rs` (защита от подбора, `DictionaryAttackLockReset`, `DictionaryAttackParameters`) и `snapshot.rs` (кодек payload snapshot `ODTPMSTA`, v3 начиная со среза C3); фаза B, срез C2 — S7-23: модули `policy.rs` (policy-сессии, `Policy*`, проверка авторизации policy-сессией), `context.rs` (`ContextSave`, `ContextLoad`) и `attest.rs` (`TPM2_HMAC`, `Quote`, `Certify`); фаза B, срез C3 — S7-23: модуль `paramenc.rs` (шифрование параметров сессий, AES-128-CFB и XOR), NV counter/bits/extend (`nv.rs`), `GetTime` и NULL `signHandle` (`attest.rs`); legacy-шаблоны EK L-1/L-2 и NV-контракт — S7-23, производственный издатель и PTP 1.07 отслеживаются в VTPM) |
| Формат диска, метаданные и контейнер снимка | `crates/od-storage/src/` |
| Подготовка и проверка установки гостевой ОС из ISO (крейт существует, реализован частично; приводится к ADR-0034): ответ-файл, диск полезной нагрузки с nonce, NVRAM с Secure Boot по умолчанию, `install/state.json`, план запуска, признаки завершения ([ADR-0034](decisions/ADR-0034-windows-install-from-iso-route.md)) | `crates/od-install/src/` |
| Гостевые скрипты установки Windows (`od8prep.cmd`) — **планируется** (срез 3 плана установки); до создания каталога лежат `tools/build/od8prep.cmd` и `guest/windows/tests/firstlogon.ps1`. Продуктовый `firstlogon` — тот же скрипт с параметром `-NoBootTask` (E16 ADR-0034), отдельной копии нет | `guest/windows/setup/` |
| macOS host-примитивы, JIT memory, glue C ABI | `crates/od-host/src/` |
| Общие генераторы/сравнение/сокращение тестов | `crates/od-testkit/src/` |
| Общий публичный host C ABI header | `include/open_desktop/` |
| Нормативный UI/launcher ↔ VMHost wire format | `protocols/control/` |
| Нормативный host ↔ guest wire format | `protocols/guest/` |
| Собственные машинные схемы, если необходимы | `protocols/schemas/` |
| Собственная UEFI и предоставляемые firmware-таблицы | `firmware/uefi/src/` |
| Userspace agent Windows/Linux | `guest/<os>/agent/src/` |
| Первый запуск драйвера в тестовой Windows | [инструкция](testing/DISPLAY_FIRST_BOOT.md), [USB-образ для разработки](../tools/build/make_display_test_kit.py), [подготовка в госте](../tools/build/prepare_display_test.ps1), [сборка пакета](../tools/build/build_display_package_wdk.ps1) и [установка](../guest/windows/drivers/display/install-display.ps1) |
| Доставка пакета дисплея без запуска ОС | [приложение UEFI](../firmware/uefi/tests/apps/display-delivery/main.rs), [клиент C-ядра дисплея](../guest/windows/tests/odfb_efi.c), [приём двух каналов VMHost](../apps/vmhost/Tests/WindowsRunnerTests.swift), [проверка с двумя NVMe напрямую и через временный пакет VM](../tests/system/display_delivery_smoke.py), [тесты состава пакета и записей COM1](../tests/system/test_display_delivery_smoke.py) |
| Лабораторная часть Direct3D 11 | [DDI](../guest/windows/drivers/display/src/od3d11_ddi.c), [UMD](../guest/windows/drivers/display/src/od3d11.c), [пакеты UMD и KMD](../protocols/guest/GRAPHICS_PROTOCOL_V1.md#umd-kmd) и [кодирование](../guest/windows/drivers/display/src/odgx_packet.h), [KMD и MMIO](../guest/windows/drivers/display/src/odgx.c), [прямой клиент DDI](../guest/windows/tests/od3d11_ddi_test.c), [тест UMD](../guest/windows/tests/od3d11_test.c), [тест KMD](../guest/windows/tests/odgx_test.c) |
| Проверка от гостевого C-кода до Metal и framebuffer на macOS | [мост](../tests/system/odgx_bus.c), [сквозной тест](../crates/od-host/src/graphics_lab/display/tests/d3d11.rs) |
| PCI-функция ускорителя в стенде DDI | [карта лабораторной машины](specs/VIRTUAL_BOARD.md#s10b-pci), [PCI и BAR0](../crates/od-machine/src/graphics_lab/pci.rs), [подключение к шине](../crates/od-host/src/graphics_lab/display.rs) |
| Исполнение DDI в госте x86-64 без ОС | [программа](../guest/windows/tests/od3d11_guest.c), [сборка AMD64](../tools/build/build_windows_d3d11_guest.py), [исполнитель](../crates/od-host/src/graphics_lab/display/d3d11_guest.rs), [проверка через интерпретатор и Metal](../crates/od-host/src/graphics_lab/display/tests/d3d11_guest.rs), [замена входов DRAW](testing/DISPLAY.md#s10b-ddi-inputs), [проверка окна](../tests/system/graphics_lab_smoke.py) |
| Windows display-only KMDOD, его установочный INF и тесты протокола | [guest/windows/drivers/display/src/miniport.c](../guest/windows/drivers/display/src/miniport.c), [oddisplay.inf](../guest/windows/drivers/display/oddisplay.inf), [odfb_test.c](../guest/windows/tests/odfb_test.c) |
| Тестовая подпись KMDOD и доставка на дополнительном диске | [PE](../tools/build/build_display_package.py), [WDK](../tools/build/build_display_package_wdk.ps1), [проверка CAT](../tools/build/verify_display_package_wdk.ps1), [носитель](../tools/build/make_display_delivery_disk.py), [подключение](../tools/runner/src/firmware_boot.rs), [параметры запуска](../tools/runner/src/windows_install/run_cmd.rs), [установка](../guest/windows/drivers/display/install-display.ps1), [проверка Hardware ID](../guest/windows/tests/install_display_presence_test.ps1) |
| Кросс-сборка KMDOD и проверка C-ядра на реальном `MachineBus` | [build_windows_display.py](../tools/build/build_windows_display.py), [odfb_bus.rs](../tests/system/odfb_bus.rs), [odfb_bus.c](../tests/system/odfb_bus.c) |
| Динамическая смена разрешения в пользовательском сеансе Windows | [приложение](../guest/windows/agent/src/display_resize_main.cpp), [согласование режима](../guest/windows/agent/src/display_resize.hpp), [внутренний интерфейс минипорта](../guest/windows/drivers/display/src/resize.h), [тесты](../guest/windows/tests/display_resize_test.cpp) |
| Прочие Windows drivers | `guest/windows/drivers/devices/src/` |
| Необходимые Linux kernel drivers | `guest/linux/drivers/src/` |
| Host headless runner | `tools/runner/src/` |
| Физический x86 oracle runner | `tools/x86-runner/src/` |
| Host-side KVM-раннер (S4-34a, Linux, C) | `tools/kvm-runner/` |
| Работа с дисковыми образами как инструмент | `tools/image-tool/src/`; offline-команда доставки гостевых инструментов — [`tools/image-tool/README.md`](../tools/image-tool/README.md) |
| Сборочная orchestration и генерация | `tools/build/` |
| Запуск и обработка benchmarks | `tools/bench/`, включая [сравнение двух VMHost в сцене DDI](../tools/bench/graphics_ddi_present.py) |
| Межкомпонентные CPU/system/compat сценарии | `tests/cpu/`, `tests/system/`, `tests/compat/` |
| Небольшие собственные тестовые данные | `tests/fixtures/x86/`, `tests/fixtures/guest/` (в том числе `tests/fixtures/guest/stage10/` для дисплея этапа 10), `tests/fixtures/firmware/` (fixtures прошивки этапа 7; каталог создаёт S7-08) |
| Планы реализации | `docs/plans/` |
| Найденные недоделки и проблемы, не устранённые в ходе задачи | `docs/KNOWN_ISSUES.md` |
| Контракты CPU/платы/требований, обзоры ABI/протоколов | `docs/specs/`, включая draft [prepared tools media ABI v1](specs/TOOLS_MEDIA_HOST_ABI_V1.md) и [product CPU/board session ABI v1](specs/PRODUCT_SESSION_HOST_ABI_V1.md) |
| Постоянные политики проекта | `docs/policies/` |
| Брендбук: знак, иконка приложения, токены, голос, правила товарного знака | `docs/brand/` |
| Стенд и методики проверки | `docs/testing/` |
| ADR с обоснованием решений | `docs/decisions/` |
| Фактические результаты и необходимые сырые данные | `docs/reports/`, `docs/reports/data/`, в том числе [эффективность четырёх vCPU](reports/FOUR_VCPU_EFFICIENCY_2026-12-23.md), [повторный замер](reports/FOUR_VCPU_EFFICIENCY_2026-12-24.md) и [оптимизация обработки IRQ и масштабирования SMP](reports/FOUR_VCPU_IRQ_SMP_OPTIMIZATION_2026-12-24.md) |
| Временные прогоны этапа 0 | `work/stage-0/<run-id>/` |
| Логи, scratch и локальные VM; `work/stage4/` (ignored; S4-35 - Linux-артефакт, другие срезы этапа 4 - свои каталоги) | `work/logs/`, `work/tmp/`, `work/vms/`, `work/stage4/` |
| Готовые deliverables | `outputs/` |
| GitHub Actions CI workflow configuration | `.github/workflows/`; CI responsibilities and branch protection requirements are documented in [testing/CI.md](testing/CI.md) |

Ограниченный privileged LGDT oracle protocol S2-41a размещён в
[docs/testing/S2_41A_LGDT_ORACLE.md](testing/S2_41A_LGDT_ORACLE.md); это методика
будущей проверки, не реализованный harness и не physical evidence.

Предлагаемый privileged LIDT oracle protocol S2-41b размещён в
[docs/testing/S2_41B_LIDT_ORACLE.md](testing/S2_41B_LIDT_ORACLE.md); это
методика будущей проверки с открытыми harness/source-review prerequisites,
не исполняемый harness, fixture или physical evidence.

Ограниченный successful CPL3 FXSAVE64 oracle метод S2-39j и отдельный Linux
x86_64 harness S2-39k размещены в
[docs/testing/S2_39J_FXSAVE64_ORACLE.md](testing/S2_39J_FXSAVE64_ORACLE.md) и
[docs/testing/S2_39K_FXSAVE64_ORACLE.md](testing/S2_39K_FXSAVE64_ORACLE.md).
Отдельный результат Linux runtime/ptrace acceptance 2026-11-04 записан в
[docs/reports/S2_39K_LINUX_ACCEPTANCE.md](reports/S2_39K_LINUX_ACCEPTANCE.md);
raw evidence остаётся в ignored `work/stage2/s2-39k-acceptance-20261104-01/`.
Harness не меняет native fixture admission. Linux native A/B/A/B прошёл;
raw `execution_kind=unknown`, отдельная physical acceptance остаётся открытой.

Документы этапа 10 ([план](plans/STAGE_10.md)): контракт дисплейного устройства `specs/DISPLAY_DEVICE.md`, host ABI `specs/DISPLAY_HOST_ABI_V1.md`, транспорт кадров `../protocols/control/FRAME_TRANSPORT_V1.md`, протокол display-only драйвера `../protocols/guest/DISPLAY_DRIVER_V1.md`, host C ABI `../include/open_desktop/display_abi_v1.h`, транспорт ввода `../protocols/control/INPUT_TRANSPORT_V1.md`, методика `testing/DISPLAY.md`, отчёт `reports/STAGE_10_REPORT.md`. Файлы, которых ещё нет, создаёт соответствующая задача S10-NN; пока файла нет, его описание в плане не означает реализацию.

[План этапа 10B](plans/STAGE_10B.md) описывает будущие ступени 3–5. [Сценарии](specs/GRAPHICS_ACCELERATION_SCOPE.md), [перевод шейдеров](specs/SHADER_TRANSLATION.md) и [восстановление](specs/GRAPHICS_SYNC_AND_RECOVERY.md) находятся в спецификациях. Байты определяет [графический протокол v1](../protocols/guest/GRAPHICS_PROTOCOL_V1.md). По [предложению §8 архитектуры](ARCHITECTURE.md#8-гостевые-компоненты-и-графика) гостевые UMD и KMD принадлежат `guest/windows/drivers/display/src/`, регистры и снимок входа — `crates/od-machine/src/`, собственный транслятор и системный backend одной VM — `crates/od-host/src/` под управлением VMHost. Показ остаётся в UI. Новых зависимостей нижнего слоя от host нет.

[Лабораторная проверка S10B](testing/DISPLAY.md#s10b-lab) использует
`crates/od-machine/src/graphics_lab.rs` для отдельного устройства
с однокомандной очередью. Флаг `graphics-lab` не включает устройство
в штатную карту. Контроль адресов и жизненный цикл очереди остаются
в модели машины. `crates/od-machine/src/bus.rs` даёт программируемому
профилю доступ к копированию входа при эксклюзивной записи MMIO. Для
SUBMIT используется тот же контроль диапазона в одном регионе RAM,
что и для отдельной проверки `snapshot_input`. Задания для GPU не
содержат ссылок на регистры и RAM.

В лабораторной сборке `crates/od-host/src/graphics_lab.rs` связывает
инициатор на шине с Metal через локальный мост `graphics_lab_metal.h` и
`graphics_lab_metal.m` в том же каталоге. Мост собирает `crates/od-host/build.rs`
только для macOS при включённом флаге. Точка входа CLI —
`apps/vmhost/Sources/GraphicsLabCLI.swift`, закрытые объявления —
`apps/vmhost/Sources/ODHostABI/include/VMHostABI.h`. Управление сборкой
остаётся в `apps/Package.swift`. Подпись и проверку результатов выполняет
[системный сценарий](../tests/system/graphics_lab_smoke.py). Для сцен DDI
[отдельные проверки](../tests/system/test_graphics_lab_smoke.py) сверяют
эталоны кадров и правила разбора трасс. Перенос IMAGE через x86 на обычный дисплей
реализован в `crates/od-host/src/graphics_lab/display.rs`.
В том же каталоге `shader.rs` проверяет токены, строит IR и MSL,
а `triangle.rs` сопоставляет вывод с независимым эталоном. Выделенная для
этой проверки сессия Metal реализована в `crates/od-host/src/graphics_lab_triangle.m`
с локальным заголовком `graphics_lab_triangle.h`. Общие объявления
компилятора и кеша обеих проверок находятся в закрытом заголовке
`crates/od-host/src/graphics_lab_metal_internal.h`. Владение при RESET
и изоляция двух экземпляров проверяются в тестовом модуле
`crates/od-host/src/graphics_lab/display/tests/recovery.rs`.

В `crates/od-host/src/graphics_lab/owner.rs` находится закрытый интерфейс
для владения стендом в одном процессе VMHost. `apps/vmhost/Sources/FrameTransport.swift`
передаёт поколение дисплея через [ODFT](../protocols/control/FRAME_TRANSPORT_V1.md).
Получатель в `apps/macos/Sources/display_viewer_main.swift` запускает
внеэкранный показ 1:1 для лабораторных профилей. Для проверки окна
используются `DisplayWindow.swift` и `MetalPresenter.swift` в том же
каталоге. Проверка двух процессов
в `tests/system/graphics_lab_isolation_smoke.py` использует существующие
средства чтения ODFT из `display_failure_smoke.py` и `display_transport_smoke.py`.
Для согласования двух программ x86 класс `Host` из `display_transport_smoke.py`
передаёт каждому VMHost отдельный управляющий сокет. По нему проходит
только разрешение продолжить исполнение после TARGET.

Для S10B `tools/build/build_stage10_graphics_probe.py` собирает
[две программы x86 без ОС](../tests/fixtures/guest/stage10/README.md).
Они исполняются на стенде с отдельной картой памяти. Контроллер
`crates/od-host/src/graphics_lab/display/client.rs` запускает
`graphics_probe.bin` для сцен A и B. В тестах восстановления
`crates/od-host/src/graphics_lab/display/tests/recovery.rs` между двумя
запусками сцены исполняется `graphics_recovery.bin` для проверки ACK
и RESET. В обоих случаях инструкции исполняет интерпретатор `od-isa`,
владелец обращается к Metal после выхода из MMIO.

Документы и fixture этапа 5 ([план](plans/STAGE_5.md)): отчёт `reports/STAGE_5_REPORT.md`, Linux stand `testing/LINUX_STAND.md` (S5-01), детерминированная сборка rootfs/kernel/initramfs `tools/build/build_stage5_rootfs.py` и `tools/build/build_stage5_initramfs.py`, отдельные парные tests `tools/build/test_build_stage5_rootfs.py` и `tools/build/test_build_stage5_initramfs.py`, guest fixture provenance `../tests/fixtures/guest/stage5/README.md`, pinned package locks `tools/build/stage5_*_packages.json` и saved diagnostics/evidence в `reports/data/stage5/`. Артефакты сборки остаются в ignored `work/stage5/`; наличие fixture не означает загрузку Linux-гостя или принятие сценариев.

Документы этапа 6 ([план](plans/STAGE_6.md)): отчёт `reports/STAGE_6_REPORT.md`, методика `testing/SMP.md`, контракты `specs/SMP_CONTRACT.md` и `specs/MEMORY_MODEL.md`, разделы о старте AP, LAPIC и `LOCK` в `specs/CPU_CONTRACT.md` и `specs/MACHINE_CONTRACT.md`, раздел о кеше кода в `specs/JIT_CONTRACT.md`, результаты и данные `reports/data/stage6/`. Файлы, которых ещё нет, создаёт соответствующая задача S6-NN; пока файла нет, его описание в плане не означает реализацию SMP или модели памяти.

Документы этапа 7 ([план](plans/STAGE_7.md)): отчёт `reports/STAGE_7_REPORT.md`, контракт входа в прошивку `specs/FIRMWARE_BOOT.md`, сборка прошивки `../firmware/uefi/README.md`, поддержанный профиль UEFI `specs/UEFI_PROFILE.md`, NVRAM-устройство `specs/NVRAM_DEVICE.md`, таблицы ACPI и SMBIOS `specs/ACPI_SMBIOS_TABLES.md`, NVMe-контроллер `specs/NVME_DEVICE.md`, ADR vTPM `decisions/ADR-0009-vtpm-placement-and-crypto.md` (S7-20) и контракт `specs/VTPM.md` (раздел «Состояние и границы» — S7-20, остальное — S7-21…S7-23), ADR ключей Secure Boot `decisions/ADR-0011-secure-boot-keys.md`, ADR транспорта установочного носителя `decisions/ADR-0012-install-media-transport.md`, требования Windows boot path `specs/WINDOWS_PLATFORM_REQUIREMENTS.md`, методика `testing/FIRMWARE.md`. Файлы, которых ещё нет, создаёт соответствующая задача S7-NN (номера ADR назначаются при создании); пока файла нет, его описание в плане не означает реализацию. Каталог fixtures `tests/fixtures/firmware/` создаёт S7-08.

Документы этапа 8 ([план](plans/STAGE_8.md)): отчёт `reports/STAGE_8_REPORT.md`, методика проверки Windows-гостя `testing/WINDOWS.md` (создаётся задачей S8-02), матрица совместимости `../tests/compat/WINDOWS_MATRIX.md` (S8-02) с описанием каталога `../tests/compat/README.md`, ADR CPU-профиля Windows `decisions/ADR-0013-windows-cpu-profile.md` (создаётся S8-03), draft ADR подписи гостевых компонентов `decisions/ADR-0031-windows-guest-signing.md` (S8-70, S8-71; номер 0014 уже занят), профиль поддерживаемой конфигурации Windows `specs/WINDOWS_GUEST_PROFILE.md` (создаётся S8-05), контракт xHCI и USB HID `specs/XHCI_DEVICE.md` (создаётся S8-41), данные прогонов `reports/data/stage8/`. Файлы, которых ещё нет, создаёт соответствующая задача S8-NN; описание в плане или draft не означает реализацию установки или поддержки Windows. Артефакты прогонов остаются в ignored `work/stage8/`.

Документы этапа 11 ([план](plans/STAGE_11.md)): отчёт `reports/STAGE_11_REPORT.md`, решение об оболочке приложения `decisions/ADR-0006-desktop-app-shell.md`; далее по задачам — методика `testing/DESKTOP_APP.md`, контракт bundle `specs/VM_BUNDLE.md`, control v2 `../protocols/control/CONTROL_PROTOCOL_V2.md`, storage ABI `specs/STORAGE_HOST_ABI_V1.md` и `../include/open_desktop/storage_abi_v1.h`, каталог ошибок `specs/USER_FACING_ERRORS.md`, CLI `specs/CLI.md`, ADR транспорта агента `decisions/ADR-0007-agent-channel-transport.md` (создаётся в S11-20), ADR доставки гостевых агентов `decisions/ADR-0030-guest-agent-delivery.md` и протокол агента `../protocols/guest/AGENT_PROTOCOL_V1.md`, устройство и ABI агента `specs/AGENT_CHANNEL_DEVICE.md`, `specs/AGENT_HOST_ABI_V1.md`, `../include/open_desktop/agent_abi_v1.h`, общие папки `specs/SHARED_FOLDERS.md`, сеть `decisions/ADR-0008-network-backend.md` и `specs/NETWORK.md`, `specs/NIC_DEVICE.md`, `specs/AUDIO_DEVICE.md`, scope-документы `specs/GUEST_WINDOW_INTEGRATION_SCOPE.md`, `specs/USB_PRINT_SCOPE.md`. Каталоги `apps/cli/` и `tests/fixtures/guest/stage11/` создают S11-13 и S11-23 и тогда же добавляют их в машиночитаемый перечень ниже. Файлы, которых ещё нет, создаёт соответствующая задача S11-NN; пока файла нет, его описание в плане не означает реализацию.

Нормативный проект bundle-only product control S11-27 — [../protocols/control/CONTROL_PROTOCOL_V3.md](../protocols/control/CONTROL_PROTOCOL_V3.md): отдельные `--control-v3`/ODCP3/profile64, release-only PREPARE без FD, явные ABI/caps, поколения и fence первого quantum после последнего байта ACK START. Это не реализованный маршрут; wire format принадлежит `protocols/control/`, будущий codec — существующему `apps/macos/Sources/Shared/`, admission/session owner — `apps/vmhost/Sources/`. Текущий control v2 и его ABI не меняются.

Проект сессионного носителя гостевых инструментов S11-27 — [decisions/ADR-0032-tools-media-session.md](decisions/ADR-0032-tools-media-session.md). ADR остаётся непринятым: будущий admission/lifecycle относится к `apps/vmhost/Sources/`, owned snapshot и ABI glue — к `crates/od-host/src/`, NVMe/board — к `crates/od-machine/src/`, GPT/FAT verifier — к `crates/od-storage/src/`. Публичный product header размещён в `include/open_desktop/product_session_abi_v1.h`, C exports — в `crates/od-host/src/product_session_abi_v1.rs`, внутренние registry/worker — рядом; [контракт](specs/PRODUCT_SESSION_HOST_ABI_V1.md) задаёт bounded quantum, STOP/destroy и транзакционную передачу snapshot. Подготовительный tools-media ABI находится в `include/open_desktop/tools_media_abi_v1.h` и `crates/od-host/src/tools_media_abi_v1.rs`; C smoke — в `tools/build/product_session_abi_smoke.c` и `tools/build/test_tools_media_abi.py`. Независимое code review публичного product-среза ожидается. VMHost/control product route и production admission отсутствуют; текущие VM_BUNDLE/control v2/display ABI не изменены.

Не копировать одну реализацию в несколько этих мест. Например, disk parser — в `od-storage`, а `image-tool` лишь использует его; x86 interpreter — в `od-isa`, а `runner` управляет запуском.

### Неочевидные границы

- Прошивка: `firmware/uefi/` — отдельный Cargo-проект вне корневого workspace (корневой `Cargo.toml` перечисляет его в `exclude`, в `members` его нет). Он собирается для guest-target `x86_64-unknown-none` скриптом `tools/build/build_firmware.py`, а его host-side тесты запускаются `cargo test --manifest-path firmware/uefi/Cargo.toml --offline`; `cargo check --workspace` прошивку не проверяет. Команды, версии и карта модулей — в `firmware/uefi/README.md`.
- vTPM: процессор команд, состояние и кодек persistent state — `crates/od-tpm/`; CRB-регистры и выдача байтов state host-стороне — `od-machine`; клиент TCG2 и measured boot — `firmware/uefi/`; защита ключей и хранение — этап 9 (S9-27). Crate создан в S7-21 (фаза A), каталог `crates/od-tpm/src` внесён в машиночитаемый перечень ниже.
- Установка гостевой ОС из ISO: подготовка (разбор настроек, ответ-файл, диск полезной нагрузки, NVRAM, состояние, признаки завершения) — `crates/od-install`; запись и чтение образов и носителя — `od-storage`; исполнение на переходный период — дочерний `od-runner` (подкоманда `windows-install`) под VMHost, а не код в `od-machine`; управление и протокол — `apps/` и `protocols/control/INSTALL_MESSAGES.md`. Гостевые скрипты Setup принадлежат `guest/windows/setup/` (планируется), а не `tools/` и не `crates/`. Условия замены переходного исполнения — [ADR-0034](decisions/ADR-0034-windows-install-from-iso-route.md).
- Ручная установка и ввод в гостя (редакция 2026-12-05, контракты среза I-0; **стороны исполнителя реализованы**: подкоманда `windows-install` — `tools/runner/src/windows_install/` (`mod`, `lock`, `prepare`, `run_cmd`, `finish_cmd`), канал ввода — `tools/runner/src/input_channel.rs`, кадровый канал — `frame_channel.rs` и `published_epoch.rs`, остановка и живой журнал COM1 — `host_stop.rs` и `com1_live.rs`, обновление файлов состояния на месте — `state_files.rs`; сторона VMHost существует (`apps/vmhost/Sources/`, коммит `186beb1`) и проверяется сквозным смоуком против настоящего раннера `tests/system/vmhost_windows_install_real_runner_smoke.py`; на настоящей Windows — нет): режимы `manual` и `unattended` — [ADR-0034](decisions/ADR-0034-windows-install-from-iso-route.md); байты канала ввода (pipe с заголовком `ODEI` и записями `od_input_event_v1`) и кадрового канала (разделяемая память, два слота) между VMHost и дочерним `od-runner` — `protocols/control/EXECUTOR_CHANNELS_V1.md`; завершение ручной установки — `FINISH_INSTALL` в `protocols/control/INSTALL_MESSAGES.md`. Путь ввода: `INPUT_TRANSPORT_V2` → VMHost → канал исполнителя → адаптер `od-host` → xHCI. План — `work/iso-ui/PLAN-INPUT.md`. Общие эталоны `install/state.json` для тестов обеих реализаций (Rust `od-install` и Swift `InstallState`) — `protocols/control/fixtures/install_state/` (допустимые `valid-*.json` читаются, недопустимые `invalid-*.json` отвергаются, правило и имена — `README.md` каталога; тест Rust — `crates/od-install/tests/state_fixtures.rs`).
- Тестовая оснастка маршрута установки из ISO (срез 5 плана установки): `firmware/uefi/tests/apps/install-fixture` — тестовое UEFI-приложение, имитация установки для маршрута ISO; `tools/build/make_install_fixture_iso.py` — генератор синтетического установочного ISO; `tests/system/install_fixture_route_smoke.py` — смоук маршрута. Описание и команды — [testing/FIRMWARE.md](testing/FIRMWARE.md), раздел «Фикстур маршрута установки из ISO».
- Гостевое устройство: модель и guest-visible registers — в `od-machine`; системный backend — в host-слое; guest driver — в `guest/`; wire contract — в `protocols/guest/`.
- Снимок: остановка CPU/I/O и сбор согласованного состояния — в `od-machine`; запись контейнера/дисковых данных — в `od-storage`.
- [Снимки остановленной Windows VM](specs/VM_BUNDLE.md#23-снимки-остановленной-windows-vm): интерфейс и клиент — `apps/macos/Sources/App/SnapshotManager.swift`, запуск отдельного режима помощника — `apps/vmhost/Sources/VMHostMain.swift`, исключительное владение bundle и файловые операции — `tools/runner/src/windows_install/snapshot.rs`, формат метаданных — `crates/od-storage/src/cold_snapshot.rs`. Обычная сессия VM и control v2 в этой операции не участвуют.
- [Дополнительные диски NVMe](specs/VM_BUNDLE.md#24-дополнительные-nvme-в-windows) у остановленной Windows VM — панель и операции над файлами в `apps/macos/Sources/App/AdditionalDisks.swift`, ограничения конфигурации в `apps/macos/Sources/Shared/BundleConfig.swift`. За запуск отвечают `apps/vmhost/Sources/LifecycleWindows.swift` и `tools/runner/src/windows_install/run_cmd.rs`, за порядок дисков — `crates/od-install/src/plan.rs`, за открытие образа — `crates/od-host/src/storage_io.rs`.
- [Сеть Windows VM](specs/NETWORK.md#2-режимы) настраивается в библиотеке машин. Оборудование и обработка дескрипторов находятся в `crates/od-machine/src/nic_e1000.rs` и `nic_e1000/` (в том числе `tx_offload.rs`), интерфейс и очереди в `crates/od-machine/src/net_backend.rs`, поток обслуживания в `crates/od-host/src/nat/worker.rs`. Создание и остановка привязаны к запуску платы в `tools/runner/src/firmware_boot.rs`.
- [USB-накопители Windows](specs/USB_PRINT_SCOPE.md#8-как-подключить-накопитель-к-windows) настраиваются в `apps/macos/Sources/App/USBStorageSheet.swift`. Выбор и захват носителя обслуживает `USBPhysicalStorage.swift`, канал приложения — `USBStorageChannel.swift`. Владение файловым дескриптором и дисковый ввод-вывод исполнителя находятся в `tools/runner/src/usb_storage_channel.rs`. Модель устройства и BOT принадлежат `crates/od-machine/src/xhci/storage.rs`. Формат сообщений определён в [каналах исполнителя](../protocols/control/EXECUTOR_CHANNELS_V1.md#9-подключение-usb-накопителя).
- JIT: блоки и dispatcher — в `od-jit`; отображение исполняемой памяти через macOS — в `od-host`, предоставляемое через узкий интерфейс.
- Production memory/JIT boundary: `od-machine` owns RAM backing, guest mappings and MMU translation/permissions; `od-jit` owns fetch/decode-to-artifact policy, cache/dispatch and code-dependency tracking; `od-host` publishes and releases executable mappings. Writer notification is delivered to the JIT before the next lookup. This is the target dependency map, not a claim that production owner integration exists today; current borrowed memory dispatch is fixture-bounded. Кеш декодированных инструкций интерпретатора (PERF-10; удалён в [ADR-0022](decisions/ADR-0022-turbo-jit.md), остаётся `FetchTranslationCache`) — в `od-machine` рядом с `FetchTranslationCache`: он не создаёт артефакт и проверяется кешем трансляции выборки и поколениями страниц `od-machine`; кеш блоков JIT и его ключ остаются в `od-jit`.
- Турбо-движок unified-цикла ([ADR-0022](decisions/ADR-0022-turbo-jit.md), раздел «Размещение в слоях»): кодировщик AArch64 — `od_jit::arm64::a64` (`crates/od-jit/src/arm64/a64.rs`); исполняемая память — трейт `od_jit::exec_arena::ExecutableArena` (`crates/od-jit/src/exec_arena.rs`), реализация `od_host::JitArena` (`crates/od-host/src/jit_arena.rs`) под единственной арендой `MAP_JIT` процесса (ADR-0010); владелец — раннер (`tools/runner/src/firmware_boot.rs`), который создаёт `JitArena::new(od_machine::TURBO_ARENA_BYTES)` и передаёт её плате (`board.enable_turbo`). Транслятор и среда исполнения (TLB, инвалидация, помощники) пока остаются в `od_machine::turbo` (`crates/od-machine/src/turbo/`) — **записанное отступление от целевой карты выше**, где транслятор и отслеживание страниц кода принадлежат `od-jit`. Доработки: перенос транслятора (с ABI контекста, TLB и кодов выхода как контрактом `od-jit`) и отслеживания страниц кода в `od-jit`, объединение или удаление прежнего `Encoder`, разделение области по vCPU; запись — [ISSUE-682](KNOWN_ISSUES.md#issue-682).
- `docs/specs/HOST_ABI_V0.md` объясняет владение и поведение, а `include/open_desktop/` содержит общий C header. Документация не создаёт второй независимый набор объявлений.
- Opt-in session ABI v1: `docs/specs/HOST_SESSION_ABI_V1.md` задаёт отдельный контракт владения/вызовов, `include/open_desktop/session_abi_v1.h` — его C-объявления. Существующий `host_abi.h` сохраняет ABI v0.
- `docs/specs/CONTROL_PROTOCOL_V0.md` — обзор/границы; конкретные байты wire format нормативно описываются в `protocols/control/`. Связывать документы ссылками.
- Unit tests рядом с реализацией; общие сценарии — в `tests/`. Cargo сам не запускает произвольные файлы из корневого `tests/`: будущий harness подключается явно.

## Целевые зависимости

Стрелка означает «использует». Это разрешённая будущая схема, а не перечень уже подключённых dependencies.

```text
apps/macos --> control protocol --> apps/vmhost
apps/vmhost --> public C ABI --> od-host
od-host --> od-machine / od-jit / od-storage / od-isa
od-machine --> od-isa / od-jit / od-storage / od-tpm
od-tpm --> только общие криптобиблиотеки (ADR-0009); crate'ов проекта не использует
firmware/uefi --> od-uefi-security
od-machine --> od-uefi-security (защищённый путь NVRAM, S7-24)
od-uefi-security --> только общие криптобиблиотеки (ADR-0009 / ADR-0011)
od-jit --> od-isa
od-storage --> стандартные библиотеки / внедрённый storage I/O contract
od-install --> od-storage / общие библиотеки (ADR-0034); crate'ов CPU, JIT и host не использует
tools/runner (подкоманда windows-install) --> od-install
od-testkit --> od-isa; прочие компоненты только для проверок
tools --> необходимые библиотеки
```

Нижние библиотеки не импортируют `od-host` ради системных ресурсов. Они получают необходимые узкие интерфейсы/handles, а верхний host-слой предоставляет реализацию. Это предотвращает цикл между machine/JIT и macOS host.

Production runtime не зависит от `od-testkit`. Библиотеки общего назначения разрешены во всех слоях по [политике зависимостей](policies/DEPENDENCIES.md) с учётом target/runtime; готовые ключевые компоненты движка запрещены. Firmware и guest-компоненты собираются отдельно и не входят в host workspace.

Внутренние path dependencies добавляются вместе с кодом, которому они нужны. Срез S0-09 использует `od-jit → od-isa`, `od-host → od-isa / od-jit`, а headless `tools/runner` вызывает `od-host / od-isa`; runner также использует `od-jit` напрямую только для измерения перевода без публикации кода. `od-jit` не зависит от host: исполняемую память предоставляет верхний `od-host` через свою границу исполнения. Остальные crate остаются независимыми до появления реального кода.

## Правила расширения

1. Выбрать владельца по таблице, прочитать вложенные инструкции.
2. Добавлять модули в существующий компонент прежде, чем создавать новую библиотеку.
3. Новый top-level каталог/crate требует объяснения ответственности, обновления этой карты, соответствующих инструкций и manifest при необходимости. Дополнительное подтверждение пользователя для обычной обоснованной правки структуры не требуется.
4. Не создавать root `src/`, `common/`, `utils/`, `shared/` и дублирующие приложения.
5. Удалять `.gitkeep` после появления в каталоге реальных отслеживаемых файлов. Не создавать фальшивые manifests, headers, CLI success responses и фиктивные тесты для заполнения каталогов.
6. Имена исходников и интерфейсов — английские. Windows/firmware code не маскировать под host Rust crate.
7. Проверить карту инструментом `python3 tools/check_layout.py`. Он проверяет размещение и локальные ссылки, но не обеспечивает корректность CPU и не заменяет чтение инструкций.

## Машиночитаемый перечень обязательных каталогов

Этот блок — единственный перечень каталогов для `tools/check_layout.py`. Родительские каталоги подразумеваются. Их наличие поддерживается исходниками, инструкциями или `.gitkeep`.

<!-- required-directories:start -->
```text
apps/macos/Sources
apps/macos/Resources
apps/macos/Configuration
apps/macos/Tests
apps/macos/Sources/Shared
apps/macos/Sources/ODAtomics/include
apps/macos/Sources/ODUtf8proc/include
apps/cli/Sources/odctl
apps/vmhost/Sources
apps/vmhost/Sources/ODHostABI/include
apps/vmhost/Configuration
apps/vmhost/Tests
crates/od-isa/src
crates/od-jit/src
crates/od-machine/src
crates/od-storage/src
crates/od-install/src
crates/od-tpm/src
crates/od-uefi-security/src
crates/od-host/src
crates/od-testkit/src
include/open_desktop
protocols/control
protocols/guest
protocols/schemas
firmware/uefi/src
firmware/uefi/include
firmware/uefi/tests
guest/windows/agent/src
guest/windows/drivers/display/src
guest/windows/drivers/devices/src
guest/windows/tests
guest/windows/tests/fake_win32
guest/linux/agent/src
guest/linux/drivers/src
guest/linux/tests
tools/runner/src
tools/x86-runner/src
tools/kvm-runner
tools/image-tool/src
tools/build
tools/bench
tests/cpu
tests/system
tests/compat
tests/fixtures/x86
tests/fixtures/guest
tests/fixtures/guest/stage11
docs/plans
docs/specs
docs/policies
docs/testing
docs/decisions
docs/reports/data
work/stage-0
work/logs
work/tmp
work/vms
outputs
```
<!-- required-directories:end -->

## Разрешённые необязательные каталоги в корне

Эти каталоги могут присутствовать локально и не входят в обязательную структуру проекта. `iso/` содержит локальные образы и не версионируется. `.claude/`, `.codex/` и `.opencode/` содержат локальную конфигурацию инструментов. `graphify-out/` содержит производный граф проекта. `.github/` содержит версионируемую конфигурацию GitHub Actions и не является каталогом исходного компонента продукта.

<!-- allowed-root-directories:start -->
```text
.claude
.codex
.github
.opencode
graphify-out
iso
```
<!-- allowed-root-directories:end -->

## Разрешённые исходные файлы в корне

При добавлении нового корневого файла обновить этот список. `.DS_Store` — системный файл Finder и не считается компонентом проекта. `Cargo.lock` версионируется. Git metadata и генерируемые `.build/`, `target/`, `build/`, `dist/` не являются исходными компонентами.

<!-- root-files:start -->
```text
AGENTS.md
CLA.md
CLAUDE.md
CONTRIBUTING.md
LICENSE
README.md
Cargo.toml
Cargo.lock
.gitignore
.gitattributes
.editorconfig
```
<!-- root-files:end -->

## Проверки и статус

```sh
python3 tools/check_layout.py
cargo fmt --all -- --check
cargo check --workspace --all-targets --offline
```

Эти проверки подтверждают размещение файлов, форматирование и сборку существующих Rust-компонентов. Полный CPU, запуск гостевых ОС и готовность этапа 2 требуют отдельных критериев из [плана S2](plans/STAGE_2.md); незакрытые условия этапа 0 сохраняются в [плане S0](plans/STAGE_0.md).

Корневой `AGENTS.md` содержит общие правила проекта; `CLAUDE.md` направляет Claude к ним и уточняет выбор ролей для Claude. Дополнительные инструкции находятся в каждом верхнеуровневом компоненте и отдельно в `guest/windows/` и `guest/linux/`. Пустые каталоги инструментов и приложений сохранены через `.gitkeep`.

Исходники, инструкции и небольшие доказательства версионируются. `work/`, `outputs/` и build outputs игнорируются, кроме их инструкций/маркеров. Временные и пользовательские файлы нельзя удалять только потому, что они игнорируются Git.

`guest/windows/tests/clipboard_pipe_endpoint_test.cpp` использует test-only заголовки `guest/windows/tests/fake_win32/` для native fault injection публичных clipboard endpoint; production Win32 API не подменяется в гостевой сборке.
