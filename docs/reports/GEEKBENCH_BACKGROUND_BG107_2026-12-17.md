# Ожидания при прямом запросе срока платы, 17 декабря 2026

## BG107. Вывод

При отдельном запросе срока платы **ожидание переместилось на вход
в очередь PIT**. На четырёх занятых vCPU зарегистрировано 653
таких отсчёта вместо 9. Рост есть во всех трёх парах. При проверке
времени для пустой очереди получено всего 15 отсчётов ожидания
вместо 21. Основной следующий вопрос — можно ли учесть продвижение
часов при пустой очереди без захвата её блокировки. Нужно сохранять
границу last_sync_ns для случая, когда запись PIT приходит с ранее
прочитанным временем. Условие пустоты само по себе недостаточно.

Сборка A — [BG97 B](GEEKBENCH_BACKGROUND_BG97_2026-12-17.md),
сборка B — [BG99 B](GEEKBENCH_BACKGROUND_BG99_2026-12-17.md).
Сравнение скорости без sample в
[BG100](GEEKBENCH_BACKGROUND_BG100_2026-12-17.md) не подтвердило
устойчивого выигрыша B над A. В [BG106](GEEKBENCH_BACKGROUND_BG106_2026-12-17.md)
другая пара сборок. Общий для двух серий бинарник BG97 дал
в P 33,01% ожиданий в BG106 и 30,18% здесь. Сравнения ниже
относятся только к запускам внутри одной серии.

## Данные

S — один процесс на CPU0, P — по одному на каждом vCPU.
Доля собственных отсчётов ожидания мьютекса среди всех отсчётов
соответствующих потоков в P.

| Точка | Все A | Все B | CPU0 A | CPU0 B | CPU1–3 A | CPU1–3 B |
|---|---:|---:|---:|---:|---:|---:|
| P6701 | 29,19% | 29,00% | 39,10% | 34,35% | 25,89% | 27,21% |
| P6702 | 29,44% | 29,76% | 35,63% | 36,06% | 27,37% | 27,65% |
| P6705 | 31,89% | 28,14% | 38,39% | 34,69% | 29,73% | 25,96% |
| Вместе | 30,18% | 28,96% | 37,71% | 35,03% | 27,67% | 26,94% |

В P всего 2740/9080 и 2639/9112, на CPU0 856/2270 и 798/2278.
В S на CPU0 31/2175 и 32/2172. Из 672 отсчётов ожидания
в запросе срока PIT у B на дополнительные vCPU пришлось 667.
В P на CPU0 в stable_between_device_accesses число ожиданий
изменилось с 242 до 82, в LocalApicHandle::eligible с 174 до 234.
Доля ожиданий в P во второй паре выросла.

По ближайшему кадру машины получены следующие отсчёты ожидания
в порядке трёх точек P. Смещения адреса возврата указаны в байтах.

| Место | A | Отсчёты A | B | Отсчёты B |
|---|---:|---|---:|---|
| Публикация, IRQ платы | +60 | 319, 327, 311 | +176 | 0, 0, 0 |
| Публикация, LAPIC | +340 | 18, 27, 32 | +380 | 39, 33, 32 |
| PIT, проверка часов | +72 | 5, 5, 11 | +72 | 8, 6, 1 |
| PIT, вход в очередь | +164 | 4, 5, 0 | +164 | 214, 238, 201 |
| PIT, снимок часов под блокировкой | +244 | 0, 0, 0 | +244 | 0, 2, 2 |
| Worker::call, владелец часов при расчёте бюджета AP | +360 | 32, 38, 41 | +360 | 44, 40, 42 |
| Worker::call, владелец часов после исполнения | +2488 | 112, 91, 134 | +2488 | 170, 121, 149 |

В B в стеке под прямым запросом платы (+64) с более близким
кадром машины зарегистрировано 208, 234 и 199 ожиданий.
Под вторым запросом PIT (+92) их 6, 5 и 3. На пути с внешней
блокировкой (+176, +212, +244 в publish_parallel_deadline)
ожиданий не обнаружено. Это не доказывает отсутствие вызовов.
Нельзя прибавлять вложенные ожидания к строкам PIT в таблице.
Отсчёты не показывают число захватов или ускорение.

Проверка входов и серия 04:54:39–04:56:02 UTC. Перед запуском
fseventsd занимал 88,0% одного ядра. Порядок запусков BG106.
Использованы те же ELF и scale.py, что в BG92. Все 12 точек
прошли проверку результата, PID, UID 501 и nice −5, четырёх потоков
и порога 8 321 499 136 инструкций CPL3 на рабочих vCPU.
Запас секундного профиля от warm-start превысил 112 мс,
до первой D более 333 мс.

## Воспроизведение

[Стенд BG92](GEEKBENCH_BACKGROUND_BG92_2026-12-16.md).
Apple M3 Max, 36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0,
release fat LTO, codegen-units=1, s8-20-nvme-fixture. Debian
unified, 2 ГиБ, четыре vCPU, квант 65 536, интервал 4096,
бюджет 50 млрд. В A источник bg97-lab, в B bg99-lab.
В каждую папку bg107a-prep и bg107b-prep поместить prepare.py,
profile.py, analyze.py и verify.py из
[BG67](GEEKBENCH_BACKGROUND_BG67_2026-12-16.md). В обеих папках заменить
bg64-lab на имя соответствующего источника, хеш исходного runner
из BG67 на соответствующий хеш runner из манифеста этой серии.
Поле source_bg64_manifest_sha256 содержит хеш манифеста фактически
использованного источника. В папку A положить
[interleave.sh](data/geekbench-bg107-interleave.sh.txt).
Из корня проекта при исходном nice 0

```sh
set -e
L=/private/tmp/od-iret-1214
for arm in a b
do
  python3 -B "$L/bg107$arm-prep/prepare.py"
done
sudo -n nice -n -5 su senya -c "env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya PYTHONDONTWRITEBYTECODE=1 /bin/sh $L/bg107a-prep/interleave.sh"
for arm in a b
do
  python3 -B "$L/bg107$arm-prep/analyze.py"
done
sh docs/reports/data/geekbench-bg107-offsets.sh.txt
sh docs/reports/data/geekbench-bg107-recount.sh.txt
```

| Сборка | Входы | Хеши | Сводка | Публикация | PIT | Worker::call |
|---|---|---|---|---|---|---|
| A | [manifest](data/geekbench-bg107-a-input-manifest.json) | [setup](data/geekbench-bg107-a-setup.sha256) | [summary](data/geekbench-bg107-a-summary.json) | [offsets](data/geekbench-bg107-a-offsets.txt) | [pit](data/geekbench-bg107-a-pit.txt) | [call](data/geekbench-bg107-a-call.txt) |
| B | [manifest](data/geekbench-bg107-b-input-manifest.json) | [setup](data/geekbench-bg107-b-setup.sha256) | [summary](data/geekbench-bg107-b-summary.json) | [offsets](data/geekbench-bg107-b-offsets.txt) | [pit](data/geekbench-bg107-b-pit.txt) | [call](data/geekbench-bg107-b-call.txt) |

Доли рассчитаны по points[].threads[].total и categories с
category=mutexwait. Для [разбора публикации и PIT](data/geekbench-bg107-offsets.sh.txt)
и [разбора Worker::call](data/geekbench-bg107-recount.sh.txt)
нужны исходные профили. Для последнего сохранены строки с номером
точки и owner=call kind=mutexwait. Адреса возврата проверены
через nm, xcrun otool -Iv и xcrun llvm-objdump по каждому бинарнику.
Для других сборок проверить заново.
