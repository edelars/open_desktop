# Устранение повторного допуска XMM в Debian, 16 декабря 2026

## BG63. Результат

На Object Detection медиана времени уменьшилась с **156,09 до
137,01 с** (−12,22%), на Photo Library с 78,32 до 69,47 с
(−11,30%). Весь измеренный участок от File Compression до
заданного бюджета занял 822,54 вместо 851,83 с (−3,44%).
Наблюдаемая экономия составила 29,29 с. Решение по критериям BG63
положительное. Это один порядок ABBA, по два наблюдения на вариант.
Полный Geekbench, итоговые баллы и многопоточный режим здесь
не измерялись.

Время на Object Detection уменьшилось в обеих парах на 12,32%
и 12,13%. Диапазоны разделены, разность медиан превосходит размах
каждого варианта. На Photo Library обе пары также быстрее. Рост
медианы времени в неполном интервале Background Blur на 0,37%
не превышает допуск. В остальных интервалах не наблюдалось роста
более 5% в обеих парах одного интервала.

## Сравнение

A — runner B из [BG50](GEEKBENCH_BACKGROUND_BG50_2026-12-16.md).
B собран из дерева BG59 B. В исполняемом коде разница ограничена
[условием BG58](data/geekbench-bg58-candidate.patch).
Различия в tests.rs в runner не попадают. Измерительных
переключателей BG61 нет. В обоих вариантах JIT использует
одни и те же правила для всех программ.

Секунды между LF строк Running в COM1. Последний этап ограничен
бюджетом, последняя строка охватывает все интервалы. Данные
[всех четырёх запусков](data/geekbench-bg63-vm.json) и трассы
[A1](data/geekbench-bg63-a1-com1-lf-trace.txt),
[B1](data/geekbench-bg63-b1-com1-lf-trace.txt),
[B2](data/geekbench-bg63-b2-com1-lf-trace.txt),
[A2](data/geekbench-bg63-a2-com1-lf-trace.txt).

| Интервал | A1 | B1 | B2 | A2 | Медиана A | Медиана B | Изменение |
|---|---:|---:|---:|---:|---:|---:|---:|
| File Compression | 46,428 | 47,079 | 47,153 | 47,078 | 46,753 | 47,116 | +0,78% |
| Navigation | 38,407 | 38,796 | 38,535 | 38,641 | 38,524 | 38,666 | +0,37% |
| HTML5 Browser | 7,460 | 7,472 | 7,512 | 7,460 | 7,460 | 7,492 | +0,43% |
| PDF Renderer | 23,245 | 23,214 | 23,282 | 23,263 | 23,254 | 23,248 | −0,03% |
| Photo Library | 77,295 | 69,685 | 69,263 | 79,345 | 78,320 | 69,474 | −11,30% |
| Clang | 35,578 | 35,776 | 35,615 | 35,516 | 35,547 | 35,696 | +0,42% |
| Text Processing | 42,262 | 42,135 | 42,250 | 42,372 | 42,317 | 42,192 | −0,29% |
| Asset Compression | 371,660 | 368,580 | 367,469 | 368,609 | 370,135 | 368,024 | −0,57% |
| Object Detection | 156,067 | 136,846 | 137,179 | 156,119 | 156,093 | 137,012 | −12,22% |
| Background Blur | 53,235 | 53,581 | 53,665 | 53,616 | 53,426 | 53,623 | +0,37% |
| File to budget | 851,637 | 823,163 | 821,923 | 852,020 | 851,829 | 822,543 | −3,44% |

Во всех запусках совпали COM1, смещения и число инструкций на
465 границах LF, нормализованный результат и итоговый retired
1 174 802 167 103. На Object Detection выполнены 368 933 082 822
инструкции. Остановка BudgetExhausted после начала Background Blur.
Maxrss от 4 724 883 456 до 4 744 429 568 байт.

## Стенд и воспроизведение

Apple M3 Max, 36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0, release
fat LTO, codegen-units=1. Debian, Geekbench 6.3.0 Single-Core,
1 vCPU, 4 ГиБ, unified. UID 501 и nice −5 проверены у каждого
runner. Замеры с 21:51:37 до 22:48:53 UTC, перед запусками
fseventsd занимал 99,4–100% одного ядра. Не запускались параллельные
сборки и бенчмарки. В фоне шла работа с исходниками и отчётами,
в том числе повторное чтение двух бинарников для сверки SHA-256
во время A1. Малые разности не доказывают изменения скорости.

Стенд и входы BG50. Создать Q=/private/tmp/od-iret-1214/bg63
и в нём seals. Для B из [BG59](GEEKBENCH_BACKGROUND_BG59_2026-12-16.md)
выполнить сборку с отдельным target-dir и сохранить бинарник
как runner-B рядом с runner-A.
В Q разместить [inputs.sha256](data/geekbench-bg63-inputs.sha256),
[vm-series.sh](data/geekbench-bg63-vm-series.sh.txt),
[audit.py](data/geekbench-bg63-audit.py.txt),
[export.py](data/geekbench-bg63-export.py.txt) и
[check63.py](data/geekbench-bg63-check63.py.txt).
При других хешах после сверки исходников заменить хеши в
inputs.sha256 и audit.py. Из корня проекта с исходным nice 0

```sh
set -e
L=/private/tmp/od-iret-1214
Q=$L/bg63
cargo build --manifest-path "$L/bg59-build/B/Cargo.toml" --target-dir "$Q/target" --locked --offline --release -p od-runner --features s8-20-nvme-fixture -j2
cp -c "$L/bg50/runner-B" "$Q/runner-A"
cp -c "$Q/target/release/od-runner" "$Q/runner-B"
/bin/sh "$Q/vm-series.sh"
mkdir "$Q/export"
python3 "$Q/export.py" "$Q/export"
python3 "$Q/check63.py" "$Q/export/geekbench-bg63-vm.json"
```

Предварительное решение audit.py относится только к Background Blur
и общему времени. Последний скрипт проверяет также Object Detection,
Photo Library и оба соседних сравнения для остальных интервалов.
Для пересчёта по архиву передать ему geekbench-bg63-vm.json.
В проверенной серии получен PASS по всем 11 строкам.
