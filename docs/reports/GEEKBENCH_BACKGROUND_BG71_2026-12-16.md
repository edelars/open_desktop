# Частота входов Turbo в общей фазе SSE2, 16 декабря 2026

## BG71 и BG71b

В подтверждающей серии INT на CPU0 при загрузке четырёх vCPU
число публикаций сроков на единицу гостевой работы выросло на 58%.
Число входов в Turbo в режиме Supervisor увеличилось с 7,00 до
25,41 на миллион инструкций CPL3. Входы в других режимах изменились
с 15,84 до 16,37. При этом сверх миллиона CPL3 исполнено всего
1 091 и 4 574 инструкции соответственно. Стоимость коротких входов,
работы с общими очередями и ожиданий блокировок пока не разделена.

Медианы BG71b на миллион фактических инструкций CPL3 каждого
активного потока. S0 и P0 по четыре точки. P1–3 объединяет
12 наблюдений из тех же четырёх загрузок P. Они зависимы.

| Петля | CPU | Кванты | Публикации | Turbo | Из них вне Supervisor | Входы в нативный код | Точные опросы | Сокращения бюджета по сроку |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| INT | S0 | 17,35 | 34,70 | 22,84 | 15,84 | 275,55 | 243,69 | 0,77 |
| INT | P0 | 27,36 | 54,72 | 41,78 | 16,37 | 281,71 | 242,89 | 0,40 |
| INT | P1–3 | 21,03 | 42,05 | 23,87 | 15,90 | 24,17 | 0 | 0,39 |
| FP | S0 | 17,34 | 34,67 | 22,99 | 15,83 | 268,10 | 243,68 | 0,75 |
| FP | P0 | 23,45 | 46,89 | 32,90 | 16,08 | 274,97 | 242,97 | 0,13 |
| FP | P1–3 | 22,24 | 44,49 | 25,63 | 16,73 | 25,57 | 0 | 0,50 |

В этих окнах число попыток Worker::call совпало с числом
начисленных квантов. На каждый пришлось две публикации. Это входы
в функцию, включая запросы сроков, без проверки смены значения.
Turbo учитывает режим на входе в run_with_boundary. Для Supervisor
взята медиана разностей runs и runs_cpl3 по отдельным точкам.
Нативные входы подсчитаны по возвратам из обеих точек вызова
одного входного трамплина.
Число точных опросов на CPU0 почти не меняется, у остальных
они отсутствуют. Частота сокращений бюджета по сроку на CPU0
снизилась. Эти данные не исключают роста времени отдельного опроса.
Следующие проверки касаются очередей LAPIC на границе кванта
из [профиля BG67](GEEKBENCH_BACKGROUND_BG67_2026-12-16.md).

## Границы и проверка

В каждой серии 16 загрузок Debian. Порядок INT SPPS, FP PSSP,
FP SPPS, INT PSSP. В S работает CPU0, в P каждый из четырёх
vCPU выполняет одинаковую задачу. Снимки по каждому потоку
на границе кванта с шагом 2²⁴ CPL3 и допуском 65 536 инструкций.
Для каждой загрузки коридор начинается с последней из первых
отметок активных потоков и заканчивается на самой ранней
предпоследней. Внутри него у каждого потока своё окно прогресса.
Временные интервалы не обязаны совпадать.

Первый анализ INT 8→72 остановился на P7101. Во всех четырёх P
к правой границе CPU0 достиг лишь 69 порогов, остальные 119–123
из 124. Сохранены [границы](data/geekbench-bg71-bounds.json).
Для сверки пересчитаны все точки с INT 8→48. Публикации S0 и P0
составили 34,72 и 54,19 на миллион. В новой серии BG71b окно
8→48 задано до запуска. В обеих сериях FP 4→24. Номинальные
объёмы составляют 671 088 640 и 335 544 320 инструкций CPL3.
Для нормировки использованы фактические разности. Все 32 запуска
прошли проверку гостя и повторный анализ с этими границами.
Сверены квант, прогресс, суммы причин выхода, конечные CPL3,
retired и кванты каждого потока с JSON runner. Время с диагностикой
не используется для вывода об ускорении.

## Воспроизведение

Стенды [INT](GEEKBENCH_BACKGROUND_BG64_2026-12-16.md)
и [FP](GEEKBENCH_BACKGROUND_BG65_2026-12-16.md), M3 Max,
36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0, fat LTO, codegen-units=1.
Debian, профиль --guest windows, unified, 4 vCPU, 2 ГиБ, бюджет
20 млрд, UID 501 и nice −5 проверены у каждого процесса.
Первая серия 23:50:27–23:51:25 UTC, вторая 23:53:36–23:54:33 UTC
по отметкам сценария после проверки входов. До старта fseventsd
занимал 86,2% и 83,8% одного ядра.

В копии bg59-build/B с рабочими изменениями применён только
[диагностический патч](data/geekbench-bg71-diagnostic.patch).
В основную сборку он не включён. Независимое ревью пройдено.
Форматирование прошло, 112 тестов прошли при 10 пропущенных.
Дополнительно прошли 6 тестов границ и опросов. Из корня проекта
при наличии локальных входов BG64 и BG65 и исходном nice 0

```sh
set -e
L=/private/tmp/od-iret-1214
B="$L/bg71-build"
cargo fmt --manifest-path "$B/B/Cargo.toml" --all -- --check
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 cargo test --manifest-path "$B/B/Cargo.toml" --target-dir "$B/test-target" --locked --offline -j2 -p od-machine --lib -- parallel_run:: firmware_board::windows_quantum:: turbo::tests::exact_poll turbo::tests::short_quantum --test-threads=2
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 cargo test --manifest-path "$B/B/Cargo.toml" --target-dir "$B/test-target" --locked --offline -j2 -p od-machine --lib -- exact_polling the_short_quantum_ends segments_poll_where exact_boundary_batch a_vector_polled --test-threads=2
cargo build --manifest-path "$B/B/Cargo.toml" --target-dir "$B/target" --locked --offline --release -p od-runner --features s8-20-nvme-fixture -j2
cp -c "$B/target/release/od-runner" "$B/runner-B"
Q="$L/bg71-lab"
R="$L/bg71b-lab"
mkdir "$Q" "$R"
cp docs/reports/data/geekbench-bg71-prepare.py.txt "$Q/prepare.py"
cp docs/reports/data/geekbench-bg71-analyze.py.txt "$Q/analyze.py"
sed 's/(8, 72)/(8, 48)/g' "$Q/analyze.py" > "$Q/central.py"
sed 's/bg71-lab/bg71b-lab/g' "$Q/prepare.py" > "$R/prepare.py"
sed -e 's/bg71-lab/bg71b-lab/g' -e 's/bg71-snapshots.json/bg71b-snapshots.json/g' "$Q/central.py" > "$R/analyze.py"
for dir in "$Q" "$R"
do
  python3 -B "$dir/prepare.py" "$(sha256sum "$B/runner-B" | cut -d' ' -f1)"
  sudo -n nice -n -5 su senya -c "env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya PYTHONDONTWRITEBYTECODE=1 /bin/sh $dir/series.sh"
done
python3 -B "$Q/central.py"
python3 -B "$R/analyze.py"
```

Исходный отказ проверяется запуском analyze.py первой серии до
central.py. В [подготовке](data/geekbench-bg71-prepare.py.txt)
используется SHA-256 фактической сборки. Для повторной сводки без VM
передать [анализатору](data/geekbench-bg71-analyze.py.txt) JSON точек.
Он выводит показатели по отдельным CPU. Для P1–3 объединить
per_million_cpl3 трёх CPU всех P соответствующей петли до расчёта медианы.

| Серия | Входы | Хеши | Точки |
|---|---|---|---|
| BG71 | [Манифест](data/geekbench-bg71-input-manifest.json) | [SHA](data/geekbench-bg71-setup.sha256) | [Сверка](data/geekbench-bg71-snapshots.json) |
| BG71b | [Манифест](data/geekbench-bg71b-input-manifest.json) | [SHA](data/geekbench-bg71b-setup.sha256) | [Основные](data/geekbench-bg71b-snapshots.json) |
