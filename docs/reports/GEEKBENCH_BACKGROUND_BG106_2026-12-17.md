# Ожидания при повторном запросе срока PIT, 17 декабря 2026

## BG106. Вывод

В трёх профилях с четырьмя занятыми vCPU число отсчётов ожидания
на входе в очередь PIT уменьшилось с 87 до 9. При дополнительной
проверке часов появилось 7 отсчётов. Основное ожидание при
публикации срока по-прежнему связано с блокировкой источника
прерываний платы, **936 из 3012** отсчётов ожидания в варианте B.
На входе в учёт времени кванта у владельца часов число отсчётов
выросло во всех трёх парах. В сумме доля ожиданий снизилась
с 34,61% до 33,01%, но во второй паре выросла. Далее полезно
проверить распределение ожиданий при отдельном запросе срока
платы из [BG99](GEEKBENCH_BACKGROUND_BG99_2026-12-17.md).

## Данные

A — исходная BG63 B, B — [BG97 B](GEEKBENCH_BACKGROUND_BG97_2026-12-17.md).
S — один процесс на CPU0, P — по процессу на каждом vCPU.
Здесь показана доля собственных отсчётов ожидания мьютекса
среди всех отсчётов соответствующих потоков в P.

| Точка | Все A | Все B | CPU0 A | CPU0 B | CPU1–3 A | CPU1–3 B |
|---|---:|---:|---:|---:|---:|---:|
| P6701 | 34,85% | 33,05% | 43,30% | 38,94% | 32,03% | 31,08% |
| P6702 | 31,62% | 34,35% | 39,19% | 41,57% | 29,10% | 31,94% |
| P6705 | 37,32% | 31,64% | 45,01% | 37,71% | 34,76% | 29,61% |
| Вместе | 34,61% | 33,01% | 42,51% | 39,41% | 31,97% | 30,88% |

В P всего 3188/9212 и 3012/9124, на CPU0 979/2303 и 899/2281.
В S на CPU0 31/2168 и 31/2167. При суммировании сначала
складываются числители и знаменатели. Ближайший кадр
publish_parallel_deadline в P дал на CPU1–3 1115 и 1008
ожиданий. На CPU0 в stable_between_device_accesses зарегистрировано
230 и 187, в LocalApicHandle::eligible 182 и 216.

Ниже собственные отсчёты ожидания по ближайшему кадру машины
и смещению адреса возврата в байтах, в порядке трёх точек P.
Прочерк означает отсутствие соответствующего места вызова.

| Место | A | Отсчёты A | B | Отсчёты B |
|---|---:|---|---:|---|
| Публикация, IRQ платы | +60 | 357, 349, 342 | +60 | 314, 313, 309 |
| Публикация, LAPIC | +340 | 33, 35, 45 | +340 | 43, 34, 33 |
| PIT, проверка часов | — | — | +72 | 3, 2, 2 |
| PIT, вход в очередь | +40 | 20, 38, 29 | +164 | 2, 3, 4 |
| PIT, снимок часов под блокировкой | +124 | 0, 3, 1 | +244 | 0, 0, 0 |
| Worker::call, владелец часов при расчёте бюджета AP | +360 | 38, 32, 54 | +360 | 37, 52, 20 |
| Worker::call, владелец часов после исполнения | +2488 | 118, 108, 155 | +2488 | 162, 142, 158 |

У двух запросов в publish_parallel_deadline адреса возврата +100
и +152 в обеих версиях. Ожидания ниже них с более близким
кадром машины могут входить в строки PIT. Добавлять их к таблице
нельзя. Отсчёт не равен одному захвату и не показывает владельца
блокировки. Ускорение по профилю не оценивалось.

Проверка входов и серия 04:50:41–04:52:07 UTC. Перед началом
fseventsd занимал 80,5% одного ядра. Чередование AB BA AB BA AB BA
на S6700 P6701 P6702 S6703 S6704 P6705. Обе версии использовали
те же ELF и scale.py, что в BG92. Все 12 точек прошли проверки
результатов, PID, UID 501 и nice −5, четырёх потоков и порога
8 321 499 136 инструкций CPL3 на рабочих vCPU. От warm-start
до начала секундного профиля запас превысил 111 мс, после него
до первой D более 354 мс.

## Воспроизведение

[Стенд BG92](GEEKBENCH_BACKGROUND_BG92_2026-12-16.md).
Apple M3 Max, 36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0,
release fat LTO, codegen-units=1, s8-20-nvme-fixture. Debian
unified, 2 ГиБ, четыре vCPU, квант 65 536, интервал 4096,
бюджет 50 млрд. В A источник bg64-lab, в B bg97-lab.
В каждую папку bg106a-prep и bg106b-prep поместить prepare.py,
profile.py, analyze.py и verify.py из
[BG67](GEEKBENCH_BACKGROUND_BG67_2026-12-16.md). В B заменить
bg64-lab на bg97-lab и хеш runner A на хеш runner B.
Имя поля source_bg64_manifest_sha256 историческое, в B хранится
хеш манифеста bg97-lab. В папку A положить
[interleave.sh](data/geekbench-bg106-interleave.sh.txt).
Из корня проекта при исходном nice 0

```sh
set -e
L=/private/tmp/od-iret-1214
for arm in a b
do
  python3 -B "$L/bg106$arm-prep/prepare.py"
done
sudo -n nice -n -5 su senya -c "env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya PYTHONDONTWRITEBYTECODE=1 /bin/sh $L/bg106a-prep/interleave.sh"
for arm in a b
do
  python3 -B "$L/bg106$arm-prep/analyze.py"
done
sh docs/reports/data/geekbench-bg106-offsets.sh.txt
sh docs/reports/data/geekbench-bg106-recount.sh.txt
```

| Сборка | Входы | Хеши | Сводка | Публикация | PIT | Worker::call |
|---|---|---|---|---|---|---|
| A | [manifest](data/geekbench-bg106-a-input-manifest.json) | [setup](data/geekbench-bg106-a-setup.sha256) | [summary](data/geekbench-bg106-a-summary.json) | [offsets](data/geekbench-bg106-a-offsets.txt) | [pit](data/geekbench-bg106-a-pit.txt) | [call](data/geekbench-bg106-a-call.txt) |
| B | [manifest](data/geekbench-bg106-b-input-manifest.json) | [setup](data/geekbench-bg106-b-setup.sha256) | [summary](data/geekbench-bg106-b-summary.json) | [offsets](data/geekbench-bg106-b-offsets.txt) | [pit](data/geekbench-bg106-b-pit.txt) | [call](data/geekbench-bg106-b-call.txt) |

Доли рассчитаны по points[].threads[].total и categories с
category=mutexwait. Для [разбора публикации и PIT](data/geekbench-bg106-offsets.sh.txt)
и [разбора Worker::call](data/geekbench-bg106-recount.sh.txt)
нужны исходные профили. Для последнего сохранены строки с номером
точки и owner=call kind=mutexwait. Адреса возврата проверены
через nm, xcrun otool -Iv и xcrun llvm-objdump по каждому бинарнику.
Для других сборок проверить заново.
