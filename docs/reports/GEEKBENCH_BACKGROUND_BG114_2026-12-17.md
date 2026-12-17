# Ожидания после сохранения пустого состояния PIT, 17 декабря 2026

## BG114. Вывод

При запросе срока число отсчётов ожидания на входе в источник PIT
уменьшилось **с 564 до 6**, при выборе вектора с 39 до 2.
Сокращение наблюдается в каждой паре. В P на дополнительных
vCPU доля ожиданий сократилась с 27,56% до 23,36%, а на CPU0
выросла с 34,17% до 39,09%. Направление этих двух изменений
также одинаково во всех парах. Суммарная доля снизилась
с 29,21% до 27,29%, в средней паре выросла.

A — [BG99 B](GEEKBENCH_BACKGROUND_BG99_2026-12-17.md),
B — [BG110 B](GEEKBENCH_BACKGROUND_BG110_2026-12-17.md).
Это те же бинарники, которые в серии BG110 обозначены B и C.
Там время P в INT сократилось на 9,58% между этими вариантами.
Здесь длинное окно и профилирование. Отсчёты показывают, где
потоки ждали, но не измеряют число захватов, долю успешных CAS
или величину ускорения. Перенос в проект описан в
[BG113](GEEKBENCH_BACKGROUND_BG113_2026-12-17.md).

## Данные

В режиме P на каждом vCPU работает по одному процессу.
Доля собственных отсчётов ожидания мьютекса среди всех отсчётов
соответствующих потоков.

| Точка | Все A | Все B | CPU0 A | CPU0 B | CPU1–3 A | CPU1–3 B |
|---|---:|---:|---:|---:|---:|---:|
| P6701 | 29,25% | 28,92% | 34,04% | 39,84% | 27,66% | 25,29% |
| P6702 | 29,16% | 29,58% | 33,25% | 41,42% | 27,79% | 25,64% |
| P6705 | 29,22% | 23,34% | 35,22% | 35,99% | 27,22% | 19,12% |
| Вместе | 29,21% | 27,29% | 34,17% | 39,09% | 27,56% | 23,36% |

В P всего 2664/9120 и 2477/9076, на CPU0 779/2280 и 887/2269.
В S работает один процесс на CPU0, там 29/2169 и 30/2172.
В таблице ниже — отсчёты ожидания по ближайшему кадру машины
в порядке трёх точек P, смещения адреса возврата в байтах.

| Место | A | Отсчёты A | B | Отсчёты B |
|---|---:|---|---:|---|
| Публикация, IRQ платы | +176 | 0, 0, 0 | +176 | 0, 0, 0 |
| Публикация, LAPIC | +380 | 37, 34, 36 | +380 | 48, 53, 32 |
| Срок PIT, вход в очередь | +164 | 180, 186, 198 | +60 | 2, 1, 3 |
| Срок PIT, часы под блокировкой | +244 | 0, 0, 1 | +148 | 0, 0, 0 |
| Вектор PIT, вход в очередь | +36 | 13, 13, 13 | +40 | 1, 1, 0 |
| Вектор ScopedBoardSource | +36 | 9, 1, 6 | +36 | 3, 8, 13 |
| Worker::call, владелец часов при расчёте бюджета AP | +360 | 55, 37, 31 | +360 | 70, 61, 54 |
| Worker::call, владелец часов после исполнения | +2488 | 150, 167, 151 | +2488 | 173, 177, 161 |

В A проверка часов в методе срока PIT (+72) дала 11, 2 и 4
отсчёта ожидания. В B проверка вынесена в try_advance_empty.
Его +68 даёт 5, 2 и 2 отсчёта для всех вызывающих методов.
В стеке под next_deadline_ns +32 видны 1, 2 и 2 вложенных
ожидания, под pending_vector +76 видны 4, 0 и 0. Эти числа
нельзя суммировать с девятью отсчётами самого метода.

## Оставшиеся затраты

На CPU1–3 наибольшая группа ожиданий в B — Worker::call,
628 из 1590 против 540 из 1885 у A. В pump_uart_transmit
получено 302 против 300, в timer_register_writes 165 против 88.
На CPU0 у B в LocalApicHandle::eligible получено 257 против
209, в timer_register_writes 192 против 169. Для обеих сборок
основные точки следует проверять раздельно по vCPU.

Следующий вопрос — сколько времени уходит на получение блокировки
владельца часов перед account_retired и сколько на удержание.
В +2488 у B 511 отсчётов против 468 у A по всем четырём ядрам.
Отдельно важна цена доступа к LAPIC на CPU0. Изменение частоты
синхронизации без проверки виртуального времени из этого профиля
не следует.

Проверка входов и серия 05:46:02–05:47:25 UTC. Перед запуском
fseventsd занимал 162,8% одного ядра. Порядок запусков BG109.
Использованы те же ELF и scale.py, что в BG92. Все 12 точек
прошли проверку результата, PID, UID 501 и nice −5, четырёх потоков
и порога 8 321 499 136 инструкций CPL3 на рабочих vCPU.
Запас секундного профиля от warm-start превысил 112 мс,
до первой D более 377 мс.

## Воспроизведение

[Стенд BG92](GEEKBENCH_BACKGROUND_BG92_2026-12-16.md).
Apple M3 Max, 36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0,
release fat LTO, codegen-units=1, s8-20-nvme-fixture. Debian
unified, 2 ГиБ, четыре vCPU, квант 65 536, интервал 4096,
бюджет 50 млрд. Для A взят bg99-lab B, для B — bg110-build/runner-B
и входы bg110-lab C. В копии сценария запуска C имя runner-C
заменено на runner-B. В bg114a-prep и bg114b-prep поместить
[prepare для A](data/geekbench-bg114-a-prepare.py.txt) и
[prepare для B](data/geekbench-bg114-b-prepare.py.txt) соответственно
под именем prepare.py. Взять profile.py, analyze.py и verify.py из
[BG67](GEEKBENCH_BACKGROUND_BG67_2026-12-16.md), заменить в них
хеш исходного runner на соответствующий хеш этой серии.
Поле source_bg64_manifest_sha256 содержит хеш манифеста фактически
использованного источника. В папку A положить
[interleave.sh](data/geekbench-bg114-interleave.sh.txt).
Из корня проекта при исходном nice 0

```sh
set -e
L=/private/tmp/od-iret-1214
for arm in a b
do
  python3 -B "$L/bg114$arm-prep/prepare.py"
done
sudo -n nice -n -5 su senya -c "env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya PYTHONDONTWRITEBYTECODE=1 /bin/sh $L/bg114a-prep/interleave.sh"
for arm in a b
do
  python3 -B "$L/bg114$arm-prep/analyze.py"
done
sh docs/reports/data/geekbench-bg114-offsets.sh.txt
sh docs/reports/data/geekbench-bg114-recount.sh.txt
```

| Сборка | Входы | Хеши | Сводка | Публикация | PIT | Worker::call |
|---|---|---|---|---|---|---|
| A | [manifest](data/geekbench-bg114-a-input-manifest.json) | [setup](data/geekbench-bg114-a-setup.sha256) | [summary](data/geekbench-bg114-a-summary.json) | [offsets](data/geekbench-bg114-a-offsets.txt) | [pit](data/geekbench-bg114-a-pit.txt) | [call](data/geekbench-bg114-a-call.txt) |
| B | [manifest](data/geekbench-bg114-b-input-manifest.json) | [setup](data/geekbench-bg114-b-setup.sha256) | [summary](data/geekbench-bg114-b-summary.json) | [offsets](data/geekbench-bg114-b-offsets.txt) | [pit](data/geekbench-bg114-b-pit.txt) | [call](data/geekbench-bg114-b-call.txt) |

Для выбора вектора сохранены отдельно [PIT A](data/geekbench-bg114-a-pit-vectors.txt),
[PIT B](data/geekbench-bg114-b-pit-vectors.txt),
[IRQ A](data/geekbench-bg114-a-irq.txt) и [IRQ B](data/geekbench-bg114-b-irq.txt).

Для B также сохранены [ожидания в try_advance_empty](data/geekbench-bg114-b-empty.txt).
Доли рассчитаны по points[].threads[].total и categories с
category=mutexwait. Для [разбора публикации и PIT](data/geekbench-bg114-offsets.sh.txt)
и [разбора Worker::call](data/geekbench-bg114-recount.sh.txt)
нужны исходные профили. Для последнего сохранены строки с номером
точки и owner=call kind=mutexwait. Адреса возврата проверены
через nm и xcrun llvm-objdump по каждому бинарнику.
Для других сборок проверить заново.
