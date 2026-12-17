# Конкуренция при запросе срока PIT, 16 декабря 2026

## BG92. Вывод

Внешняя блокировка платы перестала быть главным местом ожидания,
но значительно выросла доля ожиданий на входе в источник PIT.
В [BG91](GEEKBENCH_BACKGROUND_BG91_2026-12-16.md) эти же сборки
без профилировщика дали +0,50% времени на четырёх vCPU, с разным
знаком в двух порядках. Переносить разделение блокировок оснований
нет. Дальше стоит проверить необходимость двух последовательных
запросов к PIT при публикации срока, включая перепрограммирование
и ход виртуальных часов между ними.

## Наблюдения

A — исходная сборка, B — разделённый опрос. S — один активный
процесс на CPU0, P — по одному на каждом из четырёх vCPU.
В таблице доли собственных отсчётов mutexwait среди всех отсчётов
выбранных потоков vCPU, в процентах. Для итога суммируются
числители и знаменатели. Один отсчёт не равен одному захвату.

| Точка | P, A | P, B | CPU0, A | CPU0, B | CPU1–3, A | CPU1–3, B |
|---|---:|---:|---:|---:|---:|---:|
| P6701 | 34,99 | 32,41 | 40,60 | 39,13 | 33,11 | 30,17 |
| P6702 | 37,94 | 32,27 | 42,89 | 37,61 | 36,29 | 30,49 |
| P6705 | 33,98 | 29,90 | 43,25 | 35,29 | 30,89 | 28,10 |
| Вместе | 35,64 | 31,53 | 42,25 | 37,34 | 33,44 | 29,59 |

В P получено 3266/9164 и 2884/9148, из них на CPU0
968/2291 и 854/2287. В S на CPU0 всего 29/2175 и 16/2165.
По ближайшему кадру на CPU0 в P у ScopedBoardSource число
ожиданий в stable_between_device_accesses снизилось с 273 до 53,
в pending_vector с 66 до 11. У PitIoapicIrqSource в pending_vector
оно выросло с 29 до 179, у LocalApicHandle в eligible со 181 до 234.
Это выборка мест ожидания, поток-владелец замка из неё не известен.

Для всех четырёх потоков в P разобраны адреса возврата из
pthread_mutex_lock. В каждой строке ближайший кадр машины
соответствует указанному методу. Смещения в байтах от входа.
Прочерк означает отсутствие отсчётов по этому пути.

| Метод и место | A, смещение | A, три P | B, смещение | B, три P |
|---|---:|---:|---:|---:|
| publish_parallel_deadline, IRQ платы | +60 | 353, 420, 350 | — | — |
| publish_parallel_deadline, APIC | +340 | 40, 39, 20 | +380 | 44, 44, 40 |
| PIT next_deadline_ns, вход | +40 | 37, 34, 36 | +40 | 280, 290, 290 |
| PIT next_deadline_ns, snapshot часов | +124 | 2, 5, 8 | +124 | 2, 0, 0 |

Итого на входе в PIT 107 и 860 отсчётов. В B при просмотре
стека от publish_parallel_deadline под первым вызовом PIT (+64)
видно 242, 245, 252 ожидания с более близким кадром машины,
под вторым (+92) всего 7, 9, 9. Они могут входить в строки PIT
выше, прибавлять их к таблице нельзя. В A вызовы расположены
на +100 и +152. Сравнение не устанавливает, сколько времени
можно сэкономить устранением одного опроса. Во время sample
скорость не оценивалась.

## Проверка и воспроизведение

Apple M3 Max, 36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0,
release fat LTO, codegen-units=1, s8-20-nvme-fixture. Debian,
unified, 2 ГиБ, четыре vCPU, квант 65 536, интервал 4096.
Те же 16 проходов SSE2 INT и бюджет 50 млрд, что в
[BG67](GEEKBENCH_BACKGROUND_BG67_2026-12-16.md). Оба гостевых
init и scale.py сверены побайтно с BG67. Сохранены имена точек
BG67, для каждой своя пара загрузок, порядок AB BA AB BA AB BA.
17 декабря 02:38:04–02:39:15 UTC, перед началом fseventsd занимал
84,4% одного ядра. Все 12 запусков прошли проверки, включая
PID, UID 501, nice −5, порог 8 321 499 136 инструкций CPL3 на
занятых vCPU, результаты гостя и четыре потока sample. Запас
секундного профиля по COM1 от warm-start и до первой D
превысил 111 мс слева и 321 мс справа.

Подготовить bg64-lab и bg91-lab по соответствующим отчётам.
Рядом создать bg92a-prep и bg92b-prep. В обе папки положить
prepare.py, profile.py, verify.py и analyze.py из BG67. В B
во всех четырёх файлах заменить bg64-lab на bg91-lab и SHA-256
runner из [входов A](data/geekbench-bg92-a-input-manifest.json)
на SHA-256 runner из [входов B](data/geekbench-bg92-b-input-manifest.json).
В B ключ source_bg64_manifest_sha256 относится к манифесту bg91-lab.
Сохранить [порядок запусков](data/geekbench-bg92-interleave.sh.txt)
в bg92a-prep/interleave.sh. Из корня проекта с исходным nice 0

```sh
set -e
L=/private/tmp/od-iret-1214
for arm in a b
do
  python3 -B "$L/bg92$arm-prep/prepare.py"
done
sudo -n nice -n -5 su senya -c "env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya PYTHONDONTWRITEBYTECODE=1 /bin/sh $L/bg92a-prep/interleave.sh"
for arm in a b
do
  python3 -B "$L/bg92$arm-prep/analyze.py"
done
sh docs/reports/data/geekbench-bg92-offsets.sh.txt
```

| Сборка | Входные хеши | Профили | Публикация | PIT |
|---|---|---|---|---|
| A | [setup](data/geekbench-bg92-a-setup.sha256) | [summary](data/geekbench-bg92-a-summary.json) | [offsets](data/geekbench-bg92-a-offsets.txt) | [pit](data/geekbench-bg92-a-pit.txt) |
| B | [setup](data/geekbench-bg92-b-setup.sha256) | [summary](data/geekbench-bg92-b-summary.json) | [offsets](data/geekbench-bg92-b-offsets.txt) | [pit](data/geekbench-bg92-b-pit.txt) |

Для подсчёта использовать total и categories в points[].threads.
[Разбор смещений](data/geekbench-bg92-offsets.sh.txt) требует
исходных логов. В каждом repeat/runner-B по nm -n выбрать
6Worker25publish_parallel_deadline и pit_ioapic_irq_source с
16next_deadline_ns. Проверить вызовы через
`xcrun llvm-objdump --disassemble-symbols="$sym" "$file"`
и `xcrun otool -Iv "$file"`. Адреса входа в публикацию, метод PIT
и заглушку pthread_mutex_lock для A равны 0x1005e0b3c, 0x1005e1468,
0x100e3a9cc, для B — 0x1005e0bbc, 0x1005e1510, 0x100e3afcc.
В другой сборке адреса нужно определить заново.
