# ADR-0012 — Транспорт установочного носителя Windows

**Дата:** 2026-11-20

**Задача:** [S7-35](../plans/STAGE_7.md#s7-35-транспорт-установочного-носителя-windows)

**Статус:** S7-35 принята после архитектурного ревью, независимого ревью кода и проверки официального носителя.

Готовим установочный диск на host, с обычным GPT, FAT32 ESP и существующим
NVMe namespace с логическими секторами 512 байт. С S7-32 (срез V) раздел
носителя имеет тип Microsoft Basic Data, а не ESP
([дополнение](#дополнение-s7-32-срез-v-2026-11-28-раздел-носителя--microsoft-basic-data)). Разбор источника и запись
формата принадлежат `od-storage`. `od-image-tool` принимает пути, удерживает
lease источника и публикует новый raw-файл без замены существующего. Первый
срез принимает ограниченный ISO-9660 и проверяется собственным EFI-приложением
до его запуска с конвертированного ESP. Для официального Windows ISO
реализованы чтение UDF 1.02, длинные имена VFAT и разбиение большого
установочного WIM. [Карта проекта](../PROJECT_LAYOUT.md).

Первый срез принимает первичный том ISO-9660 Level 1 с дескриптором и
структурой файлов версии 1, логическими блоками 2048 байт и одним extent
на файл. Переносятся обычные файлы и каталоги с именами 8.3. Глубина
ограничена восемью уровнями, включая корень, а число записей данными
формата и лимитом импорта 65 536. Дополнительные деревья Rock Ridge и Joliet,
interleave и многотомность требуют отдельной поддержки.

Для профиля UDF 1.02 используются NSR02, блоки 2048 байт, одно физическое
разбиение и карта Type 1. Читаются записи File Entry стратегии 4
с короткими дескрипторами записанных участков. Файл может иметь несколько
участков и длину больше 4 ГиБ, которая проверяется при планировании FAT.
Парсер проверяет CRC, расположение дескрипторов, границы тома и участков,
связи каталогов и ограничения на объём метаданных. Поддержанный набор имён
ограничен ASCII в OSTA CS0. FAT32 сохраняет имя и регистр через VFAT и
создаёт уникальный короткий alias. Символические ссылки, разреженные файлы,
карты VAT и sparing, многотомные и другие редакции UDF требуют отдельной
поддержки.

Проверенный в S7-30 ISO занимает 9 047 330 816 байт. Его каталог El Torito
задаёт UEFI-запись с platform ID `0xEF`, image RBA 536 и sector count 1.
UEFI 2.11 в этом случае определяет раздел до конца носителя. FAT12-том
в `efisys.bin` занимает 1 474 560 байт и содержит 512-байтные блоки.
Путь CD-ROM в UEFI завершает работу при передаче управления ОС, где PCI
namespace по-прежнему распознаётся как NVMe. Microsoft документирует
поддержку 512- и 4096-байтных секторов для дисковых устройств Windows.
2048-байтный namespace выходит за эту границу. 4Kn с представлением
2048-байтных блоков на уровне firmware потребовал бы отдельной проверки
поиска UDF и источника установки после `ExitBootServices`. [Аудит носителя](../specs/WINDOWS_PLATFORM_REQUIREMENTS.md#1-носитель-и-цепочка-загрузки-наблюдения-в-iso), [UEFI 2.11 §13.3.2.1](https://uefi.org/specs/UEFI/2.11/13_Protocols_Media_Access.html#iso-9660-and-el-torito), [политика секторов Windows](https://learn.microsoft.com/en-us/troubleshoot/windows-server/backup-and-storage/support-policy-4k-sector-hard-drives).

`sources/install.wim` занимает 8 155 984 950 байт. Размер одного файла
в FAT32 ограничен 4 294 967 295 байтами. Конвертер проверяет совместимость
источника до создания выходного файла. Для большого `sources/install.wim`
планируются `sources/install.swm`, `sources/install2.swm` и следующие
части, каждая до 3 800 МиБ. Конвертер переносит целые ресурсы, сохраняет
сжатые байты и хеши оригинала и записывает локальную таблицу ресурсов
каждой части. Все метаданные образов остаются в первой части в порядке
исходной таблицы. XML и количество образов сохраняются в каждом
заголовке, а набор получает общий новый GUID. Части пишутся сразу в FAT32.
[Windows Imaging File Format v1.1](https://www.microsoft.com/en-us/download/details.aspx?id=13096), [инструкция Microsoft по размещению SWM для Setup](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/install-windows-from-a-usb-flash-drive#if-your-windows-image-is-larger-than-4gb).

Профиль разбиения принимает WIM версии `0x10d00` из одной части с
обычными ресурсами, несжатой таблицей и XML, с несжатыми данными или
XPRESS/LZX с размером блока 32 768 байт. Solid-ресурсы, boot metadata,
WIM с таблицей integrity и неподдерживаемые форматы отклоняются до
публикации. Проверка выходного диска сопоставляет записанные байты с
планом. Для выбранного официального ISO отдельно проверены хеши всех
файловых ресурсов SWM. [Результаты S7-35](../reports/STAGE_7_REPORT.md#s7-35--официальный-носитель-windows-и-swm).

```sh
od-image-tool import-install-media Windows.iso windows-install.raw
```

Выход `windows-install.raw` подключается отдельным raw-диском NVMe. Этот путь
использует загрузчик `EFI/BOOT/BOOTX64.EFI` из дерева ISO.

В будущей настройке VM установочный носитель отображается отдельным
диском. Импорт должен явно сообщать о неподдерживаемом источнике до
изменения конфигурации VM. Проверка установки Windows относится к
гостевому сценарию S7-32.

## Дополнение S7-32, срез V (2026-11-28): раздел носителя — Microsoft Basic Data

*Статус: решение D3 координатора среза V S7-32 (архитектор среза); код и
проверки — срез V, ревью и приёмка — координатор.*

**Наблюдение.** Прогон W-120 (`work/s7-32/c2a/w-120`, 1,2·10¹¹ инструкций)
кончается экраном Setup «A media driver your computer needs is missing».
После исправления MSI-X ([NVME_DEVICE.md](../specs/NVME_DEVICE.md#31-прерывания-pci),
[отчёт](../reports/STAGE_7_REPORT.md#срез-v-s7-32-setup-видит-носитель-2026-11-28))
опыт w4 (`work/s7-32/u-exp/w4`) с носителем S7-35 показал работу
`stornvme`: очереди ввода-вывода, чтения, журнал SMART. Setup снова сообщает
об отсутствии драйвера: Windows не назначает букву разделу ESP, и Setup не
находит `sources\install.swm`. Опыт w3 (`work/s7-32/u-exp/w3`) с тем же
носителем, у которого тип раздела переписан на Basic Data, и прошивкой,
монтирующей FAT на таком разделе, дошёл до экрана Setup «Select language
settings» за 768 с (1,2·10¹¹ инструкций).

**Первоисточник.** Microsoft Learn, [Windows and GPT FAQ](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-and-gpt-faq)
(обновлено 2022-03-18, доступ 2026-11-28): «Windows exposes only basic data
partitions… Only basic data partitions are assigned drive letters or mount
points»; «The ESP partition isn't hidden, but also doesn't have an assigned
drive letter». [PARTITION_INFORMATION_GPT](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-partition_information_gpt)
(обновлено 2024-02-22, доступ 2026-11-28): только разделы
`PARTITION_BASIC_DATA_GUID` получают буквы дисков и пути томов; биты атрибутов
60–63 (read-only, shadow copy, hidden, no drive letter) относятся к этому типу.

**Решение.** `import-install-media` пишет единственный раздел типа
Microsoft Basic Data (`EBD0A0A2-B9E5-4433-87C0-68B6B72699C7`, имя раздела
`OD Install Media`, атрибуты 0) с FAT32 и меткой `OD INSTALL`. Разбор ISO и
UDF, разбиение `install.wim` на `.swm` и раскладка FAT32 не меняются.
`add-install-file` принимает носитель с разделом Basic Data или ESP и
сохраняет тип входа, поэтому носители S7-35 остаются пригодны. Раздел
другого типа отклоняется с причиной `media_partition_type`. Прошивка монтирует
FAT и на разделах Basic Data, после всех ESP: на диске с ESP и Basic Data
загрузчик по-прежнему берётся с ESP ([профиль UEFI](../specs/UEFI_PROFILE.md#файловая-система)).
На носителе без ESP `\EFI\BOOT\BOOTX64.EFI` находит запасной путь boot
manager ([профиль UEFI](../specs/UEFI_PROFILE.md#boot-manager)).

**Последствия.** Новый носитель нужно сгенерировать заново той же командой
`od-image-tool import-install-media`. Тип раздела проверяют тесты
`od-storage` и `od-image-tool` и smoke `tests/system/firmware_install_media_smoke.py`:
EFI-приложение загружается с раздела Basic Data через NVMe (firmware-цикл).
Носитель из того же ISO сгенерирован
заново, `wimlib-imagex verify` набора SWM успешен; прогон Windows на нём
дошёл до экрана Setup «Select language settings»
([отчёт](../reports/STAGE_7_REPORT.md#срез-v-s7-32-setup-видит-носитель-2026-11-28)). Риск S8-22 п. 5
(буква диска у носителя) снят этим решением ([STAGE_8.md](../plans/STAGE_8.md)).

## Дополнение (2026-12-04): один проход с добавляемыми файлами и прогресс

*Статус: контракт для срезов 2–3 плана установки из ISO ([ADR-0034](ADR-0034-windows-install-from-iso-route.md)); не реализовано. Формат носителя этого ADR (GPT, один раздел Microsoft Basic Data, FAT32, SWM, UDF) не меняется.*

**Наблюдение.** Диагностический конвейер S8-24 получает носитель с ответ-файлом четырьмя записями девятигигабайтного образа: `import-install-media`, затем три `add-install-file` (`sources\Autounattend.xml`, `Autounattend.xml`, `sources\od8prep.cmd`; [WINDOWS.md §11](../testing/WINDOWS.md#11-добавление-ответ-файла-в-носитель-s8-22-п-4)). Для CLI это терпимо; для мастера приложения, где пользователь ждёт конвертацию, нет.

**Решение.**

1. `od-storage` получает конвертацию ISO в носитель **за один проход** с заданным списком добавляемых файлов (путь в носителе, содержимое). План раскладки FAT32 учитывает эти файлы заранее; результат побайтно совпадает с цепочкой `import-install-media` и трёх `add-install-file` с тем же порядком (проверяется тестом, пока существуют оба пути). Составной источник «ISO + добавленные файлы» переносится из `tools/image-tool/src/media.rs` в `od-storage`; `od-image-tool` использует его оттуда, а `add-install-file` остаётся диагностической командой.
2. Запись и сверка (`write_and_verify`) получают **наблюдателя**: вызов с накопленными байтами записи и сверки (единицы — байты, `total` — запланированный размер носителя) и признак отмены. Отмена не оставляет опубликованного файла; временный `<имя>.partial` удаляет только создавший его вызов, существующий результат не заменяется (правило публикации без замены сохраняется). Именно этот наблюдатель питает `PROGRESS` с `request_kind = 14` ([INSTALL_MESSAGES §4](../../protocols/control/INSTALL_MESSAGES.md#4-progress-при-request_kind--14)).
3. Источник можно открыть по **дескриптору** (ISO, переданный `ATTACH_RESOURCE`), не только по пути; удержание lease источника и проверка неизменности остаются прежними.
4. Разбор XML (UTF-16) внутри `install.wim` даёт пары «индекс — имя редакции» для автоматического выбора «Pro» (D5 ADR-0034); отчёт публикации сообщает отпечатки исходного ISO и результата (`iso.sha256`, `media.sha256` в `install/state.json`).

**Допустимое упрощение.** Если один проход не будет готов к первому прогону владельца, допускается оставить три прохода и добавить только наблюдателя прогресса; это не меняет контракт сообщений.

**Не проверено.** Хеши и `identity` при публикации результата одного прохода относительно трёхпроходного варианта; выигрыш по времени не измерялся.

## Описание форматов

- ISO-9660. [ECMA-119, 5-е издание, декабрь 2024](https://ecma-international.org/wp-content/uploads/ECMA-119_5th_edition_december_2024.pdf).
- UDF 1.02. [ECMA TR/112-7, декабрь 2023](https://ecma-international.org/wp-content/uploads/ECMA_TR-112-7_1st_edition_december_2023.pdf), [ECMA-167, 2-е издание, декабрь 1994, части 3 и 4](https://ecma-international.org/wp-content/uploads/ECMA-167_2nd_edition_december_1994.pdf).
- GPT. [UEFI 2.11, глава 5](https://uefi.org/specs/UEFI/2.11/05_GUID_Partition_Table_Format.html).
- FAT. [UEFI 2.11, §13.3](https://uefi.org/specs/UEFI/2.11/13_Protocols_Media_Access.html#file-system-format).
