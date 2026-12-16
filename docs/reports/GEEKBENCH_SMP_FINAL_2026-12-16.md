# Debian Geekbench 6.3.0 на четырёх vCPU, 16 декабря 2026

[Диагностика 022419](data/geekbench-smp-msfm-022419.json) охватывает
все 16 Single и 16 Multi после поэтапных проходов с остановкой перед
следующей секцией. В COM1 после последней секции зафиксированы попытка
отправки результата, ошибка разрешения имени browser.geekbench.com
и единственный ODBENCH-END с seconds=6323 и status=255. Баллов нет.
В этом проходе нет видимых признаков segfault или panic. Причина прежних
падений в Navigation и Asset Compression остаётся открытой.

На хосте прошло 12 738,060 с, исполнено 6 112 110 486 714 гостевых
инструкций при бюджете 12 000 000 000 000. VM штатно выключилась,
runner вернул 0, обёртка 1, completed=false, final_valid=false.
Строгий аудит отклонил результат с ошибкой `invalid stop`.
Отдельный диагностический разбор сохраняет benchmark_valid=false.
Один проход не подтверждает ускорение или правильность всех вычислений.

## Интервалы на хосте

От наблюдения полной строки Running в COM1 до следующей такой строки.
Для последней Single граница проходит по заголовку Multi-Core, для
последней Multi по первому наблюдению END. Последний интервал включает
попытку отправки и ошибку DNS. От END до stop прошло ещё 0,442 с.
Секции Single и Multi различаются объёмом работы, поэтому отношение
этих времён не измеряет эффективность отдельного ядра.

| Секция | Single, с | Multi, с |
|---|---:|---:|
| File Compression | 68,058 | 49,672 |
| Navigation | 44,287 | 19,053 |
| HTML5 Browser | 9,775 | 22,860 |
| PDF Renderer | 37,424 | 79,695 |
| Photo Library | 97,657 | 157,824 |
| Clang | 46,147 | 206,592 |
| Text Processing | 61,151 | 57,668 |
| Asset Compression | 548,432 | 161,708 |
| Object Detection | 178,500 | 400,267 |
| Background Blur | 2 407,261 | 653,916 |
| Horizon Detection | 388,422 | 137,011 |
| Object Remover | 1 172,553 | 469,919 |
| HDR | 1 090,821 | 448,182 |
| Photo Filter | 759,465 | 256,453 |
| Ray Tracer | 456,370 | 235,643 |
| Structure from Motion | 1 557,139 | 449,467 |

## Профили

Снимки sample по 3 с через 5 с после обнаружения каждой секции и через
30 и 90 с для последних шести Multi. Sol независимо сверил 44 профиля,
88 снимков ps, 176 деревьев vCPU и префиксы COM1. Интервал смещения часов
15,097333 мс. При обоих пределах все окна внутри своих границ с запасом
минимум 4,959 с в начале и 1,586 с в конце после округления.
В таблице доли наблюдений в процентах в порядке semaphore_wait,
mutexwait, анонимное окончание стека. Вложенные кадры не суммируются.
Это короткие выборки со спящими потоками. Из них нельзя получить
суммарные затраты CPU или назвать конкретную гостевую инструкцию.

| Multi | +5 с | +30 с | +90 с |
|---|---:|---:|---:|
| Horizon Detection | 7,73 / 23,59 / 8,32 | 1,27 / 25,96 / 10,19 | 49,15 / 0,84 / 6,85 |
| Object Remover | 54,54 / 0,46 / 27,20 | 3,39 / 0,79 / 92,65 | 2,07 / 0,88 / 94,44 |
| HDR | 0,08 / 24,38 / 25,88 | 0,08 / 23,38 / 26,57 | 15,88 / 9,45 / 52,07 |
| Photo Filter | 1,41 / 0,72 / 95,56 | 0,59 / 0,37 / 97,88 | 68,30 / 0,00 / 30,09 |
| Ray Tracer | 72,53 / 0,08 / 15,22 | 0,00 / 29,53 / 3,96 | 0,02 / 29,77 / 3,94 |
| Structure from Motion | 2,34 / 0,98 / 93,76 | 0,57 / 0,44 / 97,93 | 31,43 / 0,57 / 60,14 |

<a id="locks"></a>

### Что ждут потоки Ray Tracer

На +5 с активен преимущественно vCPU 3. В обеих поздних точках ps
перед sample показывает четыре активных потока примерно по 87–90%.
На +30 с в 2 510 из 2 516 наблюдений mutexwait ближайший кадр VM
находится в замыкании quantum_loop. В бинарном файле ORW начало
`quantum_loops1_0B7_` по nm равно 0x10083d690. По otool -tvV -p
и порядку опроса в firmware_board/vcpu_quantum.rs возвраты из
pthread_mutex_lock и unlock на +76/+124 относятся к UART, +228/+308
к ACPI PM, +360/+416 к PIT. Учитывались только однозначные смещения.

| Точка | ACPI mutexwait | mutexlock | mutexdrop | Всего ACPI / все наблюдения |
|---|---:|---:|---:|---:|
| +30 с | 2 365 | 209 | 814 | 3 388 / 8 520 (39,77%) |
| +90 с | 2 347 | 173 | 792 | 3 312 / 8 528 (38,84%) |

В Horizon Detection на +30 с по той же методике получено 2 985/8 536,
в HDR 2 730/8 524, в Object Remover 19/8 596. Первый кандидат для
проверки — чтение двух признаков в AcpiPmHandle::quantum_boundary_pending.
Сохранить проверку при каждом опросе, публикацию чужим vCPU, снятие
отложенного времени, Shutdown и Reset. Выигрыш требует отдельного A/B.

## Стенд и воспроизведение

Apple M3 Max, 36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0.
Debian, 4 vCPU, 4096 МиБ, unified, квант 65 536, NVMe write cache.
PID 83581, UID 501, nice −5. До запуска fseventsd занимал 85,2% ядра.
Сборка рабочего дерева ORW командой
`cargo build --release -p od-runner --features s8-20-nvme-fixture -j3 --offline`.
Поле debug в summary относится к обёртке. В дереве были изменения сверх
0e949b0, включая поддержку page-fault-signature. Одного checkout этого
коммита недостаточно для повторения. SHA-256 перед запуском приведены ниже.
Для runner выполнена также проверка после остановки.

```text
469b44769163461aa5a13864910dd17de72a933159af0ca5ecec6a3578eae35d runner-ORW
fa2d54b3bba87704daa26fc1ef43a322ba2cd3ee9fe4b9e38d14baa4dfe35b4e tools/bench/debian_bench.py
3e5c0db8bd22ff41da28ee4cc5aa5b639da4e34f43c92431b520b7826c9e7887 firmware.bin
a012fe776c4889069061d895f49ec1203655778513c60930bf0b87e01fa4c86d rootfs.raw
14159c607ad9762133db41e479dafecde1d6a5fe715a8d65d292a3262e4b6bed vmlinuz
18050198f6ac9df563c293df475a70fe1e704f6e6a8f42717e456789189bc2a6 initrd.img
```

Историческая команда завершала поэтапную диагностику на стенде без сети.
В сетевом окружении эта версия Geekbench автоматически отправляет результат.
В каталоге /private/tmp/od-iret-1214 разместить runner-ORW и копии
[обёртки](data/geekbench-smp-msfm-runner.py.txt), [наблюдателя](data/geekbench-smp-msfm-watch.py.txt),
[поздних проб](data/geekbench-smp-msfm-late.py.txt), [аудита](data/geekbench-smp-msfm-audit.py.txt),
[позднего аудита](data/geekbench-smp-msfm-late-audit.py.txt) и
[диагностики](data/geekbench-smp-msfm-diagnostic.py.txt) без префикса
geekbench-smp- и суффикса .txt, дать обёртке право исполнения.
В копии msfm-watch.py удалены 16 пробелов на пустой строке 97.
[Парсер](data/geekbench-smp-analyze-vcpu-sample.py.txt) остаётся в проекте.

Перед запуском из корня проекта запустить в отдельном терминале
[сопоставление часов](data/geekbench-smp-sse14-clock.py.txt) через
/opt/homebrew/bin/python3 с аргументами SHA runner и именем последнего
каталога запуска 4 vCPU. Затем выполнить команду стенда.

```sh
sudo -n nice -n -5 su senya -c 'env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya OD_SECTION_RUNNER=/private/tmp/od-iret-1214/runner-ORW python3 tools/bench/debian_bench.py --runner /private/tmp/od-iret-1214/msfm-runner.py --vcpus 4 --mode geekbench --budget 12000000000000 --com1-live --page-fault-signature 410fb64610a8010f85f9feffff'
```

По выведенным каталогу и PID сразу запустить msfm-watch.py, после создания
fullwatch-events.jsonl параллельно msfm-late.py. Для обоих использовать
/opt/homebrew/bin/python3 и аргументы
`RUN_DIR --pid PID --runner /private/tmp/od-iret-1214/runner-ORW --runner-sha256 SHA`.
После завершения для каждого строгого аудитора указать `RUN_DIR SHA --out FILE`
с новым файлом в лабораторном каталоге.

Только для исходного запуска 20261216-022419-firmware-geekbench-4vcpu
применён msfm-diagnostic.py с аргументами `SHA --out FILE`. Он проверяет
отказ строгого аудита и последовательность ошибки, затем повторяет
проверки окон с адаптацией условий отказа в памяти по закреплённым SHA
аудиторов. Sol отдельно проверил этот разбор. В приложенном JSON вместо
raw_events оставлены два последних события, из slices удалён текст.
Исходные COM1, sample, ps и образы остаются локально.
