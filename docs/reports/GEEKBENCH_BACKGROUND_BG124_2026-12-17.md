# Ожидания при пустой передаче COM1, 17 декабря 2026

## BG124. Вывод

На длинной целочисленной SSE2 с четырьмя процессами **число
отсчётов ожидания журнала COM1 сократилось с 422 до нуля**.
У мьютекса линии COM1 в IOAPIC оно выросло со 138 до 184.
В целом доля ожиданий снизилась с 18,02% до 15,57%.
На CPU1–3 направление совпало во всех парах. Для CPU0 и суммы
всех vCPU оно менялось, снижение заметно в первой паре.

A и B — те же бинарники, что в [BG123](GEEKBENCH_BACKGROUND_BG123_2026-12-17.md).
Секундные профили не заменяют замеры скорости или критерии
переноса. Отсутствие отсчётов ожидания не означает отсутствия
захватов. Число вызовов и частоту перехода на полный путь
в этом опыте не измеряли.

## Данные

P — по одному процессу на всех четырёх vCPU.
Доля отсчётов ожидания мьютекса среди всех отсчётов
соответствующих потоков. Итог рассчитан по суммам.

| Точка | Все A | Все B | CPU0 A | CPU0 B | CPU1–3 A | CPU1–3 B |
|---|---:|---:|---:|---:|---:|---:|
| P6701 | 23,34% | 14,20% | 34,35% | 15,98% | 19,66% | 13,61% |
| P6702 | 13,91% | 14,75% | 16,30% | 22,41% | 13,11% | 12,20% |
| P6705 | 16,97% | 17,69% | 21,42% | 25,77% | 15,48% | 14,99% |
| Вместе | 18,02% | 15,57% | 23,92% | 21,43% | 16,05% | 13,61% |

В P получено 1657 из 9196 отсчётов у A и 1424 из 9148 у B.
На CPU0 это 550 из 2299 и 490 из 2287. На CPU1–3 получено
1107 из 6897 и 934 из 6861. В S с одним процессом на CPU0
обе сборки дали 25 из 2167 (1,15%).

Собственные отсчёты ожидания по ближайшему методу VM в P.
В каждой строке порядок точек P6701, P6702, P6705.

| Метод | A | B | Сумма A | Сумма B |
|---|---|---|---:|---:|
| pump_uart_transmit | 138, 114, 170 | 0, 0, 0 | 422 | 0 |
| UartIoapicIrqSource::sample | 67, 29, 42 | 71, 61, 52 | 138 | 184 |
| Worker::call | 145, 102, 136 | 144, 165, 221 | 383 | 530 |
| timer_register_writes | 80, 30, 17 | 37, 49, 27 | 127 | 113 |
| LocalApicHandle::tpr | 55, 44, 28 | 63, 28, 40 | 127 | 131 |
| LocalApicHandle::eligible | 63, 9, 5 | 6, 6, 13 | 77 | 25 |

Самая большая группа у B — Worker::call. Для CPU0 там
63 → 107, для CPU1–3 320 → 423. Это несколько участков,
их вклад нужно разделять. Рост в UartIoapicIrqSource::sample
в основном приходится на CPU1–3 (64 → 107, CPU0 74 → 77).
Сначала проверить сочетание обхода журнала с контролем
поколения уровня из [BG84](GEEKBENCH_BACKGROUND_BG84_2026-12-16.md).
Измерить каждое изменение отдельно на той же базе.

## Смещения в двух сборках

Для [A](data/geekbench-bg124-a-pump.txt) захват журнала находится
по адресу возврата +48 в pump_uart_transmit (начало 0x1009b5eb8),
для [B](data/geekbench-bg124-b-pump.txt) по +108 (начало 0x1009b5ed4).
В B по +72 видны вложенные ожидания первого внешнего опроса IOAPIC
(59, 39, 20). Вызов второго внешнего опроса переходит в sample
после восстановления стека, кадра pump_uart_transmit может не быть.
Поэтому для [линии A](data/geekbench-bg124-a-sample.txt)
и [линии B](data/geekbench-bg124-b-sample.txt) взяты все стеки sample,
независимо от присутствия pump_uart_transmit. В обеих сборках
все собственные ожидания sample пришлись на +40, мьютекс линии.
Сумма включает опросы и из других мест. Вложенные отсчёты
не добавлены к ней повторно. Смещения сверены по nm и дизассемблеру
для каждой сборки. После пересборки проверить их заново.

## Воспроизведение

[Стенд BG114](GEEKBENCH_BACKGROUND_BG114_2026-12-17.md), Apple M3 Max,
36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0, release fat LTO,
codegen-units=1, s8-20-nvme-fixture. Debian unified, 2 ГиБ,
четыре vCPU, квант 65 536, интервал 4096, бюджет 50 млрд.
A использует bg116-lab B, B использует bg123-lab B. Оба гостевых ELF и scale.py совпали
с BG92. Поле source_bg64_manifest_sha256 указывает на манифест
исходной серии каждого варианта.

Серия с проверкой входов 06:51:13–06:52:31 UTC. Перед стартом
fseventsd занимал 167,0% одного ядра. Порядок пар AB для S6700,
BA для P6701, AB для P6702, BA для S6703, AB для S6704, BA для
P6705. Во всех 12 загрузках проверены результат, PID, UID 501,
nice −5, четыре потока и порог 8 321 499 136 инструкций CPL3
на рабочих vCPU. Секундный профиль начинался более чем через
112 мс после прогрева и завершался более чем за 436 мс до первой D.

В отдельных новых каталогах bg124a-prep и bg124b-prep сохранить
следующие файлы под именами prepare.py, verify.py, analyze.py.
Использовать общий [profile.py](data/geekbench-bg124-profile.py.txt),
в первом каталоге сохранить также [interleave.sh](data/geekbench-bg124-interleave.sh.txt).

| Вариант | Подготовка | Проверка | Анализ | Входы | Хеши | Результат |
|---|---|---|---|---|---|---|
| A | [prepare](data/geekbench-bg124-a-prepare.py.txt) | [verify](data/geekbench-bg124-a-verify.py.txt) | [analyze](data/geekbench-bg124-a-analyze.py.txt) | [input-manifest](data/geekbench-bg124-a-input-manifest.json) | [setup](data/geekbench-bg124-a-setup.sha256) | [summary](data/geekbench-bg124-a-summary.json) |
| B | [prepare](data/geekbench-bg124-b-prepare.py.txt) | [verify](data/geekbench-bg124-b-verify.py.txt) | [analyze](data/geekbench-bg124-b-analyze.py.txt) | [input-manifest](data/geekbench-bg124-b-input-manifest.json) | [setup](data/geekbench-bg124-b-setup.sha256) | [summary](data/geekbench-bg124-b-summary.json) |

Из корня проекта с исходным nice 0

```sh
set -e
L=/private/tmp/od-iret-1214
for arm in a b
do
  python3 -B "$L/bg124$arm-prep/prepare.py"
done
sudo -n nice -n -5 su senya -c "env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya PYTHONDONTWRITEBYTECODE=1 /bin/sh $L/bg124a-prep/interleave.sh"
for arm in a b
do
  python3 -B "$L/bg124$arm-prep/analyze.py"
done
```

В сводках для каждого потока взять points[].threads[].total и сумму
hits по categories с category=mutexwait, группируя по owner и vcpu.
Для повторного разбора смещений нужны исходные профили.
Из корня проекта запустить `sh docs/reports/data/geekbench-bg124-recount.sh.txt`.
[Сценарий](data/geekbench-bg124-recount.sh.txt) использует
[анализатор BG67](data/geekbench-bg67-offsets.py.txt).
