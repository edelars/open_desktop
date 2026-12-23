# BG226. Выбор шаблонов SSE при компиляции блока

23 декабря 2026 года. Вариант B сохраняет выбранный шаблон SSE в плане инструкции до
конца компиляции. На 13 коротких программах медиана изменения
времени первого прохода составила −0,84% в Parallel TSO и −0,92%
в Interleaved Relaxed. В циклах с регистровой арифметикой `packed`
и `scalar` выигрыш повторился во всех трёх сериях обоих режимов.
На прогретых блоках общего ускорения не обнаружено. Размер кода
в арене совпал с A. Буфер на 64 декодированные инструкции вырос
на 2 КиБ. Влияние на время Debian и баллы Geekbench не измерено.

## Варианты

В базе A (`6a07216`) после проверок MXCSR и сегмента планировщик
подбирает форму SSE. Генератор повторяет поиск, в том числе при
просмотре следующих инструкций и выборе регистров цикла.

- B хранит выбранную `Option<SseForm>` в `Plan`. Отрицательный результат
  тоже используется повторно. При сокращении блока остаются планы
  исходного префикса.
- C хранит только признак допуска SSE. Для положительного ответа генератор
  снова определяет форму. Просмотр следующих инструкций также повторяет поиск.
- D пропускает поиск для основной карты опкодов `Primary`. MMX и SSE
  используют карты с префиксом 0F, VEX и EVEX после декодирования
  тоже получают соответствующие расширенные карты. В отладочных
  сборках условие проверяется полным поиском шаблона.
- E совмещает B и D.

| Вариант | Размер `Plan`, байт | Адрес, инструкция и план, байт | 64 записи, байт |
|---|---:|---:|---:|
| A, D | 4 | 96 | 6 144 |
| B, E | 40 | 128 | 8 192 |
| C | 5 | 96 | 6 144 |

Последний столбец показывает объём элементов временного буфера
`pending_decodes` при 64 записях. Движок использует буфер повторно.
В кеше инструкций для общего пути планы не остаются.

## Методика

Apple M3 Max, 36 ГиБ, macOS 26.7.4 arm64, rustc 1.99.0.
Использована сборка тестов `od-machine` в release с
`turbo-frame-pointer`, без LTO и с 32 блоками генерации кода.
В обоих режимах запускается один TurboEngine на одном потоке, CPL0.
В Parallel TSO передан указатель на нулевой флаг остановки, в
Interleaved Relaxed указателя нет.

- Время `plan_of` измерено на 65 536 вызовах с уже декодированными
  инструкциями тела блока, вход передаётся через `black_box`.
  Потребитель использует только признак допуска. Это диагностика
  стоимости классификации, она не охватывает весь процесс компиляции.
- Первый проход включает декодирование, трансляцию, связывание и
  исполнение кольца из 256 разных адресов с шагом 64 байта. В каждом
  блоке четыре инструкции и прямой JMP. Время относится ко всему
  кольцу. Результат и отчёт сравниваются с интерпретатором.
- Затем измеряются 16 384 исполнения блока, включая JMP. Во всех
  случаях проверяются возврат в начало кольца, 81 920 выполненных
  инструкций, отсутствие общих шагов, новой компиляции и роста
  арены. Входы подобраны так, что состояние на границе полного
  оборота повторяется. Итоговое состояние сравнивается с состоянием
  интерпретатора после первого оборота. Полный отчёт прогретого
  прохода с интерпретатором не сравнивался.

В каждой паре запусков представлены обе сборки, начальная позиция
в списке сценариев сдвигается между парами. Изменения вычислены
как отношение медиан варианта и A минус единица, затем взята медиана
изменений по сценариям. Меньшее время означает выигрыш.


`alu` и `load` проверяют целочисленные операции с регистрами и
с памятью. `packed` и `scalar` выполняют MOVAPS, умножение, сложение
и вычитание. `rax` и `rbx` используют вариант packed с тремя чтениями
из одного адреса. В `approx` чередуются RCP и RSQRT, в `sse2`
использованы целочисленные операции XMM, в `vex` — арифметика и XOR
над YMM. `comi`, `ptest` и `pcmp` проверяют операции с записью флагов.
В `mixed` команды MOVAPS и MULPS чередуются с MOV и XOR над
целочисленными регистрами.

Для каждого варианта собраны три серии с 8, 8 и 16 парами в каждом
режиме. Семь контрольных программ запущены отдельно по 4, 4 и 8 пар.
У всех 640 измеренных процессов проверены UID 501 и nice −5.
[Данные](data/geekbench-bg226.json) содержат времена в наносекундах,
размеры, порядок запусков, PID и контрольные суммы исходников и сборок.

## Результаты

Для каждого варианта приводится сравнение с A, запущенным в тех же парах. Изменения рассчитаны по медианам времени 13 сценариев.

| Вариант | Режим | Допуск | Первый проход | Победы | Прогретый блок | Победы |
|---|---|---:|---:|---:|---:|---:|
| B | TSO | −0,05% | −0,84% | 218/416 | −0,02% | 203/416 |
| B | Relaxed | ≈0,00% | −0,92% | 273/416 | −0,07% | 210/416 |
| C | TSO | +0,01% | +0,12% | 206/416 | ≈0,00% | 213/416 |
| C | Relaxed | −0,01% | +0,01% | 231/416 | ≈0,00% | 204/416 |
| D | TSO | −2,12% | −0,23% | 228/416 | ≈0,00% | 182/416 |
| D | Relaxed | −1,36% | −0,66% | 258/416 | +0,05% | 190/416 |
| E | TSO | +6,70% | −0,64% | 268/416 | +0,17% | 195/416 |
| E | Relaxed | +7,05% | −1,63% | 279/416 | −0,25% | 206/416 |

### Parallel TSO

| Сценарий | Допуск, нс/инстр. | Первый проход, мкс | Изменение | Победы | Прогретый блок, нс | Изменение |
|---|---:|---:|---:|---:|---:|---:|
| alu | 8,416 → 8,625 | 338,208 → 335,334 | −0,85% | 17/32 | 0,521 → 0,521 | ≈0,00% |
| approx | 9,371 → 9,518 | 452,334 → 447,334 | −1,11% | 18/32 | 6,177 → 6,177 | ≈0,00% |
| comi | 8,733 → 9,039 | 596,396 → 590,792 | −0,94% | 22/32 | 77,881 → 77,591 | −0,37% |
| load | 8,494 → 8,872 | 484,959 → 485,250 | +0,06% | 9/32 | 2,721 → 2,725 | +0,14% |
| mixed | 8,032 → 8,093 | 446,896 → 442,979 | −0,88% | 17/32 | 9,323 → 9,318 | −0,05% |
| packed | 7,716 → 7,413 | 537,167 → 526,646 | −1,96% | 19/32 | 9,772 → 9,767 | −0,05% |
| pcmp | 4,817 → 4,749 | 574,375 → 576,417 | +0,36% | 11/32 | 205,971 → 208,070 | +1,02% |
| ptest | 6,316 → 6,653 | 444,271 → 440,542 | −0,84% | 17/32 | 3,591 → 3,583 | −0,21% |
| rax | 7,517 → 7,488 | 601,333 → 598,917 | −0,40% | 23/32 | 13,978 → 13,969 | −0,06% |
| rbx | 5,920 → 5,912 | 616,167 → 619,021 | +0,46% | 13/32 | 14,479 → 14,454 | −0,18% |
| scalar | 7,715 → 7,406 | 530,271 → 524,604 | −1,07% | 25/32 | 21,018 → 21,032 | +0,07% |
| sse2 | 5,494 → 5,491 | 399,188 → 398,938 | −0,06% | 13/32 | 1,692 → 1,729 | +2,18% |
| vex | 5,878 → 5,249 | 513,750 → 517,542 | +0,74% | 14/32 | 51,108 → 51,097 | −0,02% |

### Interleaved Relaxed

| Сценарий | Допуск, нс/инстр. | Первый проход, мкс | Изменение | Победы | Прогретый блок, нс | Изменение |
|---|---:|---:|---:|---:|---:|---:|
| alu | 8,517 → 8,700 | 337,312 → 334,520 | −0,83% | 16/32 | 0,421 → 0,417 | −0,89% |
| approx | 9,350 → 9,342 | 449,938 → 443,208 | −1,50% | 19/32 | 6,135 → 6,139 | +0,06% |
| comi | 8,734 → 9,051 | 585,980 → 580,542 | −0,93% | 21/32 | 77,451 → 77,326 | −0,16% |
| load | 8,440 → 8,931 | 468,563 → 464,522 | −0,86% | 22/32 | 2,213 → 2,210 | −0,11% |
| mixed | 8,027 → 8,125 | 442,584 → 439,437 | −0,71% | 17/32 | 9,202 → 9,196 | −0,07% |
| packed | 7,735 → 7,415 | 532,355 → 523,208 | −1,72% | 26/32 | 9,722 → 9,715 | −0,08% |
| pcmp | 4,800 → 4,700 | 560,333 → 562,792 | +0,44% | 19/32 | 192,070 → 190,844 | −0,64% |
| ptest | 6,320 → 6,680 | 435,312 → 431,312 | −0,92% | 23/32 | 3,423 → 3,423 | ≈0,00% |
| rax | 7,488 → 7,481 | 599,667 → 591,250 | −1,40% | 25/32 | 9,892 → 9,893 | +0,01% |
| rbx | 5,921 → 5,942 | 610,542 → 607,125 | −0,56% | 18/32 | 10,557 → 10,549 | −0,07% |
| scalar | 7,685 → 7,412 | 524,375 → 515,000 | −1,79% | 26/32 | 20,782 → 20,763 | −0,09% |
| sse2 | 5,493 → 5,493 | 395,333 → 391,312 | −1,02% | 26/32 | 1,484 → 1,485 | +0,08% |
| vex | 5,776 → 5,256 | 511,042 → 510,958 | −0,02% | 15/32 | 50,513 → 50,554 | +0,08% |

### Контрольные программы

По 16 пар. Время всего цикла указано в миллисекундах.

| Нагрузка | Холодный | Изменение | Прогретый | Изменение | Победы после прогрева |
|---|---:|---:|---:|---:|---:|
| cvtsi_lerp_fallback_range | 10,202 → 10,123 | −0,77% | 10,000 → 9,952 | −0,48% | 8/16 |
| cvtsi_lerp_normal | 5,393 → 5,261 | −2,45% | 5,253 → 5,239 | −0,27% | 8/16 |
| hdr_scalar_daz_ftz | 2,528 → 2,520 | −0,31% | 2,541 → 2,536 | −0,19% | 10/16 |
| legacy_sse_background_row | 21,895 → 21,898 | +0,01% | 21,800 → 21,769 | −0,14% | 10/16 |
| legacy_sse_background_row_subnormal | 17,935 → 17,810 | −0,69% | 18,069 → 18,090 | +0,12% | 6/16 |
| object_remover_sse_fpsr | 12,276 → 12,318 | +0,34% | 12,501 → 12,443 | −0,46% | 7/16 |
| vex256_background_26_instruction | 24,802 → 25,111 | +1,25% | 24,785 → 24,902 | +0,47% | 10/16 |

## Выбор

Подробные таблицы выше сравнивают A и B. У B медианы изменений
первого прохода по сериям в TSO составили −0,21%, −0,80% и −0,78%,
в Relaxed −0,76%, −1,52% и −0,97%. У `packed` изменение по 32 парам
составило −1,96% и −1,72%, у `scalar` −1,07% и −1,79% соответственно.
Для `mixed` медиана уменьшилась в обоих режимах, но в каждом выиграны
лишь 17 пар из 32. У семи контрольных программ медиана изменений
после прогрева составила −0,19%, выиграны 59 из 112 пар.

Признак C сохранил размер записи, но не дал устойчивого выигрыша
при первом проходе. Вариант D уменьшил время первого прохода `alu`
на 1,71% и 2,61%, при этом прогретый `pcmp` замедлился на 5,83% и
6,21% (0 и 1 победа из 32). E выиграл больше отдельных пар первого
прохода, чем B, особенно в TSO. В TSO результат E менял знак по
сериям (−2,47%, +0,10%, −1,19%). В Relaxed E быстрее своей базы
во всех сериях (−2,46%, −1,13%, −2,20%). При этом время отдельной
проверки допуска выросло на 6,70% и 7,05%. Выбран B за устойчивое
снижение времени первого прохода в обоих режимах без дополнительного
условия по карте опкодов. Прямого сравнения B и E в одной паре нет.

[Подсчёт](data/geekbench-bg218-sites.py.txt) по 268 интервалам символов
`turbo::jit` в тестовом бинарном файле дал 502 236 байт у A и 502 480
у B. Секция `__TEXT,__text` выросла с 25 002 620 до 25 002 876 байт.
На длину интервалов влияет выравнивание. Во всех вариантах размеры
кода в арене совпали для соответствующих колец.

## Ограничения

В B после прогрева в TSO время `sse2` выросло на 2,18%
(13 побед из 32), `pcmp` на 1,02% (9 из 32). По сериям изменения
составили +2,19%, +1,72%, +2,18% и +1,93%, +0,88%, +0,27%.
В Relaxed у них +0,08% и −0,64%. На первом проходе в TSO `rbx`
и `vex` замедлились на 0,46% и 0,74%, знак совпал в трёх сериях.
Повторные запуски использовали одни и те же исполняемые файлы.
Влияние размещения кода и вызовов помощников остаётся открытым.
Совпадение размеров блоков не доказывает побайтовое совпадение.

## Проверки

Тест `sse_plans_keep_flag_dependencies_in_mixed_blocks` проверяет
один блок из семи инструкций. SETZ читает флаг XOR через MOVAPS,
SETB читает результат UCOMISS через MOV. Три набора операндов дают
три исхода сравнения. Оба порядка памяти проверяются по интерпретатору
с требованием одного нативного блока и без общих шагов.

В тесте HLT отмечает границу блока сразу за семью инструкциями.
Без этого ограничителя декодер продолжал читать память и при
бюджете 7 счётчик показывал семь скомпилированных блоков.
После уточнения программы тест также проверяет значения RCX и RDX.

Прошли `cargo fmt --all -- --check`, `python3 tools/check_layout.py`
и `cargo check --workspace --locked --offline --all-targets` со
стандартными параметрами и с `--no-default-features`.
В `od-machine` с `CARGO_PROFILE_TEST_DEBUG=0` по фильтрам
`turbo::`, `page_walk::` и `physical_memory::` прошли по 845 тестов
с `--features turbo-frame-pointer` и `--no-default-features`, по 18
пропущены. Все 7 552 наблюдения сверены с исходными журналами.
Проверено наложение патчей B–E на A и восстановление генератора
по 65 обратным патчам с контрольными суммами.

## Воспроизведение

Из корня BG226 сохраните [стенд](data/geekbench-bg226-probe.rs.txt),
[сценарий](data/geekbench-bg226-control.py.txt), [скрипт подсчёта](data/geekbench-bg218-sites.py.txt)
и патчи к базе `6a07216` для вариантов [B](data/geekbench-bg226-jit.patch), [C](data/geekbench-bg226-c.patch), [D](data/geekbench-bg226-d.patch), [E](data/geekbench-bg226-e.patch).

```sh
set -eu
lab=$(mktemp -d /tmp/bg226.XXXXXXXX)
export lab
data=docs/reports/data
cp "$data/geekbench-bg226-probe.rs.txt" "$lab/probe.rs"
cp "$data/geekbench-bg226-control.py.txt" "$lab/control.py"
cp "$data/geekbench-bg218-sites.py.txt" "$lab/sites.py"
cp "$data/geekbench-bg226-jit.patch" "$lab/jit.patch"
cp "$data/geekbench-bg226-c.patch" "$lab/c.patch"
cp "$data/geekbench-bg226-d.patch" "$lab/d.patch"
cp "$data/geekbench-bg226-e.patch" "$lab/e.patch"
echo "$lab"
```

В отдельной чистой копии `6a07216` из корня выполните сборку с тем
же `lab`. Все варианты используют один и тот же стенд.

```sh
set -eu
src=crates/od-machine/src/turbo
cp "$src/tests.rs" "$lab/tests-main.rs"
printf '\n' >> "$src/tests.rs"
cat "$lab/probe.rs" >> "$src/tests.rs"
cp "$src/jit.rs" "$lab/jit-A.rs"
for arm in A B C D E; do
    cp "$lab/jit-A.rs" "$src/jit.rs"
    case "$arm" in
        B) git apply "$lab/jit.patch" ;;
        C) git apply "$lab/c.patch" ;;
        D) git apply "$lab/d.patch" ;;
        E) git apply "$lab/e.patch" ;;
    esac
    CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=32 \
        cargo test --release --locked --offline -p od-machine \
        --features turbo-frame-pointer --lib --no-run > "$lab/build-$arm.log" 2>&1
    cp "$(sed -n 's/.*Executable unittests .* (\(.*\))/\1/p' "$lab/build-$arm.log")" "$lab/test-$arm"
    python3 -B "$lab/sites.py" "$lab/test-$arm" > "$lab/sites-$arm.json"
done
cp "$lab/jit-A.rs" "$src/jit.rs"
cp "$lab/tests-main.rs" "$src/tests.rs"
```

Серия `p` означает Parallel TSO, `r` — Interleaved Relaxed,
`c` — семь дополнительных программ. В [данных](data/geekbench-bg226.json)
порядок элементов массивов задаёт `order`. Значения, одинаковые
для всех процессов в серии, записаны один раз.

```sh
set -eu
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ABBABAABBAABABBA p1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ABBABAABBAABABBA r1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ABBABAAB c1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel BAABABBAABBABAAB p2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed BAABABBAABBABAAB r2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls BAABABBA c2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ABBABAABBAABABBABAABABBAABBABAAB p3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ABBABAABBAABABBABAABABBAABBABAAB r3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ABBABAABBAABABBA c3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ACCACAACCAACACCA p1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ACCACAACCAACACCA r1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ACCACAAC c1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel CAACACCAACCACAAC p2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed CAACACCAACCACAAC r2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls CAACACCA c2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ACCACAACCAACACCACAACACCAACCACAAC p3C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ACCACAACCAACACCACAACACCAACCACAAC r3C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ACCACAACCAACACCA c3C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ADDADAADDAADADDA p1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ADDADAADDAADADDA r1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ADDADAAD c1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel DAADADDAADDADAAD p2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed DAADADDAADDADAAD r2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls DAADADDA c2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ADDADAADDAADADDADAADADDAADDADAAD p3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ADDADAADDAADADDADAADADDAADDADAAD r3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ADDADAADDAADADDA c3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AEEAEAAEEAAEAEEA p1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AEEAEAAEEAAEAEEA r1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls AEEAEAAE c1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel EAAEAEEAAEEAEAAE p2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed EAAEAEEAAEEAEAAE r2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls EAAEAEEA c2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AEEAEAAEEAAEAEEAEAAEAEEAAEEAEAAE p3E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AEEAEAAEEAAEAEEAEAAEAEEAAEEAEAAE r3E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls AEEAEAAEEAAEAEEA c3E"
```
