# Ожидания при продвижении времени пустого PIT, 17 декабря 2026

## BG109. Вывод

В [BG108](GEEKBENCH_BACKGROUND_BG108_2026-12-17.md) попытка
продвигать время пустого PIT без блокировки ухудшила медиану
времени P на 4,40% относительно BG99. Здесь A — сборка
[BG99 B](GEEKBENCH_BACKGROUND_BG99_2026-12-17.md), B — BG108 B.
У B при выборе вектора число отсчётов ожидания на входе в PIT
**выросло с 50 до 73**. Рост есть во всех трёх парах.
При запросе срока PIT вход в ту же очередь по-прежнему даёт
694 и 708 отсчётов соответственно. Изменение разнонаправленное.

Общая доля ожиданий в P при этом ниже у B в двух парах из трёх.
Условия выборки отличаются от замера времени без профилировщика.
По отсчётам нельзя установить частоту закрытия быстрого пути,
число захватов или причину замедления. Проверяемая гипотеза
для следующего опыта — при опросе вектора и пробуждении можно
сохранить подтверждённую пустоту PIT. Требуется удерживать мьютекс
источника во время выбора вектора и сохранять последнее время
перед перепрограммированием канала.

## Данные

В режиме P на каждом vCPU работает по одному процессу.
Приведена доля собственных отсчётов ожидания мьютекса
среди всех отсчётов соответствующих потоков.

| Точка | Все A | Все B | CPU0 A | CPU0 B | CPU1–3 A | CPU1–3 B |
|---|---:|---:|---:|---:|---:|---:|
| P6701 | 29,24% | 30,07% | 35,13% | 38,15% | 27,28% | 27,37% |
| P6702 | 28,77% | 27,78% | 34,04% | 32,41% | 27,02% | 26,23% |
| P6705 | 31,00% | 26,57% | 35,26% | 30,28% | 29,58% | 25,34% |
| Вместе | 29,68% | 28,13% | 34,81% | 33,60% | 27,96% | 26,31% |

В P всего 2704/9112 и 2559/9096, на CPU0 793/2278 и 764/2274.
В S работает один процесс на CPU0, на этом vCPU получено 27/2167
и 36/2175. В P на дополнительных ядрах запрос срока PIT дал
751 из 765 и 708 из 721 отсчёта ожидания в этом методе.
На CPU0 в LocalApicHandle::eligible получено 227 и 181,
в timer_register_writes 164 и 172.

Ближайший кадр машины, смещение адреса возврата в байтах,
отсчёты ожидания по порядку трёх точек P.

| Место | A | Отсчёты A | B | Отсчёты B |
|---|---:|---|---:|---|
| Публикация, IRQ платы | +176 | 0, 0, 0 | +176 | 0, 0, 0 |
| Публикация, LAPIC | +380 | 31, 23, 43 | +380 | 41, 35, 23 |
| Срок PIT, проверка часов | +72 | 8, 37, 26 | +72 | 0, 11, 1 |
| Срок PIT, вход в очередь | +164 | 215, 256, 223 | +200 | 243, 233, 232 |
| Срок PIT, часы под блокировкой | +244 | 0, 0, 0 | +284 | 0, 1, 0 |
| Вектор PIT, вход в очередь | +36 | 12, 20, 18 | +36 | 25, 24, 24 |
| Вектор ScopedBoardSource, блокировка | +36 | 8, 6, 5 | +36 | 3, 6, 7 |
| Worker::call, владелец часов при расчёте бюджета AP | +360 | 40, 38, 45 | +360 | 47, 37, 27 |
| Worker::call, владелец часов после исполнения | +2488 | 155, 144, 160 | +2488 | 144, 120, 130 |

Вложенные ожидания с более близким кадром машины не суммировались
со строками таблицы. Ожидания при повторном получении срока
и выборке вектора могут попадать в одни и те же категории замков
в разных методах. Методы вектора различены по конкретному типу
источника.

Проверка входов и серия 05:13:54–05:15:17 UTC. Перед запуском
fseventsd занимал 163,1% одного ядра. Порядок запусков BG107.
Использованы те же ELF и scale.py, что в BG92. Все 12 точек
прошли проверку результата, PID, UID 501 и nice −5, четырёх потоков
и порога 8 321 499 136 инструкций CPL3 на рабочих vCPU.
Запас секундного профиля от warm-start превысил 114 мс,
до первой D более 348 мс.

## Воспроизведение

[Стенд BG92](GEEKBENCH_BACKGROUND_BG92_2026-12-16.md).
Apple M3 Max, 36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0,
release fat LTO, codegen-units=1, s8-20-nvme-fixture. Debian
unified, 2 ГиБ, четыре vCPU, квант 65 536, интервал 4096,
бюджет 50 млрд. Для A взят bg99-lab B, для B — bg108-build/runner-B
и входы bg108-lab C. В копии сценария запуска C имя runner-C
заменено на runner-B. В bg109a-prep и bg109b-prep поместить
[prepare для A](data/geekbench-bg109-a-prepare.py.txt) и
[prepare для B](data/geekbench-bg109-b-prepare.py.txt) соответственно
под именем prepare.py. Взять profile.py, analyze.py и verify.py из
[BG67](GEEKBENCH_BACKGROUND_BG67_2026-12-16.md), заменить в них
хеш исходного runner на соответствующий хеш этой серии.
Поле source_bg64_manifest_sha256 содержит хеш манифеста фактически
использованного источника. В папку A положить
[interleave.sh](data/geekbench-bg109-interleave.sh.txt).
Из корня проекта при исходном nice 0

```sh
set -e
L=/private/tmp/od-iret-1214
for arm in a b
do
  python3 -B "$L/bg109$arm-prep/prepare.py"
done
sudo -n nice -n -5 su senya -c "env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya PYTHONDONTWRITEBYTECODE=1 /bin/sh $L/bg109a-prep/interleave.sh"
for arm in a b
do
  python3 -B "$L/bg109$arm-prep/analyze.py"
done
sh docs/reports/data/geekbench-bg109-offsets.sh.txt
sh docs/reports/data/geekbench-bg109-recount.sh.txt
```

| Сборка | Входы | Хеши | Сводка | Публикация | PIT | Worker::call |
|---|---|---|---|---|---|---|
| A | [manifest](data/geekbench-bg109-a-input-manifest.json) | [setup](data/geekbench-bg109-a-setup.sha256) | [summary](data/geekbench-bg109-a-summary.json) | [offsets](data/geekbench-bg109-a-offsets.txt) | [pit](data/geekbench-bg109-a-pit.txt) | [call](data/geekbench-bg109-a-call.txt) |
| B | [manifest](data/geekbench-bg109-b-input-manifest.json) | [setup](data/geekbench-bg109-b-setup.sha256) | [summary](data/geekbench-bg109-b-summary.json) | [offsets](data/geekbench-bg109-b-offsets.txt) | [pit](data/geekbench-bg109-b-pit.txt) | [call](data/geekbench-bg109-b-call.txt) |

Для выбора вектора сохранены отдельно [PIT A](data/geekbench-bg109-a-pit-vectors.txt),
[PIT B](data/geekbench-bg109-b-pit-vectors.txt),
[IRQ A](data/geekbench-bg109-a-irq.txt) и [IRQ B](data/geekbench-bg109-b-irq.txt).

Доли рассчитаны по points[].threads[].total и categories с
category=mutexwait. Для [разбора публикации и PIT](data/geekbench-bg109-offsets.sh.txt)
и [разбора Worker::call](data/geekbench-bg109-recount.sh.txt)
нужны исходные профили. Для последнего сохранены строки с номером
точки и owner=call kind=mutexwait. Адреса возврата проверены
через nm и xcrun llvm-objdump по каждому бинарнику.
Для других сборок проверить заново.
