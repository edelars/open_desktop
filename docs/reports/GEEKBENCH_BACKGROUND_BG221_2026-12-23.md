# BG221. Отложенное восстановление FPSR для RCP и RSQRT

23 декабря 2026 года. В Turbo JIT изменены существующие шаблоны
RCPPS, RCPSS, RSQRTPS и RSQRTSS. Гостевых инструкций не добавлено.

На одном TurboEngine медиана изменений прогретого времени в циклах
с повторяющимися RCP и RSQRT составила −82,86% в Parallel TSO
и −77,63% в Interleaved Relaxed. В зависимых парах RCP или RSQRT
с той же операцией получено −85,34% и −84,49%. Размер кода
в арене уменьшился на 0,18–30,33% в этих двух группах.
В парах с ADD либо MUL размер кода не изменился. После прогрева
время таких пар изменилось в пределах −0,44…+0,41%, а на первом
проходе рост достиг 4,02%. Общий балл Geekbench не измерялся.

## Выбор реализации

База A — `1662768`. В [BG220](GEEKBENCH_BACKGROUND_BG220_2026-12-23.md)
каждая операция брала снимок FPCR и FPSR и записывала FPSR обратно,
даже когда за ней следовала ещё одна такая операция.

- [B](data/geekbench-bg221-B.patch) использует имеющийся слот отложенного
  FPSR при исходно сброшенном IXC. В прогретых циклах выиграны все
  1 152 пары, однако арена выросла местами на 7,04%, а медианы изменения
  времени первого прохода составили +0,95% в TSO и +1,32% в Relaxed.
- [C](data/geekbench-bg221-C.patch) проверяет слот до чтения FPSR.
  В последовательных операциях используется уже проверенный MXCSR.
  Наличие регистра XMM в рабочем наборе подтверждает допуск XMM.
  На повторениях RCP и RSQRT результат улучшился во всех 96 случаях
  после прогрева. Однако при чередовании с точным ADDPS или ADDSS
  со сброшенным PE время выросло во всех 24 случаях на 11,07–18,76%.
  У скалярной арифметики перед следующим шаблоном выполняется
  восстановление слота. У упакованной арифметики при PE = 0
  уже установленный IXC исключает быстрый путь. Отдельный вклад
  каждой из этих причин не измерялся.
- [D](data/geekbench-bg221-D.patch) применяет отложенное восстановление
  внутри серии RCP/RSQRT, в конце транслируемого префикса и перед
  завершающей инструкцией блока. Одиночная операция перед другой
  линейной инструкцией восстанавливает FPSR сразу. Выбор сделан
  при генерации кода. Отдельной проверки следующей команды
  во время исполнения нет. Однако пропуск повторного допуска XMM
  ещё затрагивал и одиночные операции перед ADD и MUL.
  В [смешанных циклах D](data/geekbench-bg221-D-mix.json)
  у `rsqrtps M4 mul` в Relaxed получено +1,89% прогретого времени,
  по сериям +1,31%, +1,48% и +2,33%. В `rsqrtps R4 add` в TSO
  получено +0,57%. [Повторяющиеся операции](data/geekbench-bg221-D.json)
  остались быстрее A после прогрева в 96 из 96 случаев.
- [E](data/geekbench-bg221-jit.patch) пропускает повторную проверку XMM
  только при отложенном восстановлении FPSR и наличии рабочего регистра XMM. В одиночных
  операциях перед другой линейной инструкцией сохранены обе
  проверки и немедленная запись FPSR.

### Состояние хоста и гостя

После подстановок BG220 в FDIV для RCP попадают только нормальные
числа с модулем меньше `2^126`. Результат остаётся нормальным.
Для RSQRT в FSQRT поступают положительные нормальные числа либо
положительная бесконечность. Последняя даёт точный ноль после деления.
При FPCR = 0 единственный возможный новый флаг FPSR — IXC.
RCP и RSQRT не изменяют гостевой MXCSR, в том числе PE.

Первый шаблон сохраняет FPSR в свободном слоте `deferred_fpsr`.
Если там уже есть снимок, он остаётся исходным. После потенциального
вызова обработчика памяти слот проверяется снова, так как обработчик
получает восстановленный FPSR и может его изменить. На соседней
регистровой операции обработчик отсутствует. Совпадение индекса
инструкции и RIP доказывает непосредственное соседство в блоке.
FPCR при необходимости восстанавливается сразу. Условия допуска
MXCSR и правила обработки особых значений сохранены.

После серии уже выставленный IXC хоста при PE = 0 переводит
следующую ограниченную арифметику на полный путь с очисткой FPSR.
Это исключает ложную установку PE. На вызове кода хоста, общем
выходе и перед несовместимыми шаблонами используется прежнее
восстановление слота. Разметка контекста не менялась
([уточнение комментария](data/geekbench-bg221-mod.patch)).

## Методика

Apple M3 Max, 36 ГБ, macOS 26.7.4 arm64, rustc 1.99.0.
Профиль release с `turbo-frame-pointer`, без LTO, 32 единицы
кодогенерации. Каждый процесс запускался с UID 501 и nice −5
с проверкой обоих значений. Один TurboEngine, Parallel TSO
с байтом остановки и Interleaved Relaxed. Виртуальная машина
Debian и полный Geekbench не запускались.

- [Стенд BG220](data/geekbench-bg220-probe.rs.txt)
  и [контроллер](data/geekbench-bg220-control.py.txt) воспроизводят
  [методику BG220](GEEKBENCH_BACKGROUND_BG220_2026-12-23.md#стенд-и-методика).
  В 32 блоках по одной или восемь операций с источником XMM1
  либо по восемь с одним выровненным адресом памяти. После первого
  оборота и четырёх оборотов прогрева измеряются 65 536 операций
  с сопутствующими переходами. Три из четырёх наборов содержат
  особые входы, `normal` состоит из обычных положительных чисел.
- [Смешанный стенд](data/geekbench-bg221-mix.rs.txt)
  и [контроллер](data/geekbench-bg221-mix-control.py.txt) измеряют
  32 768 пар. В блоке одна или четыре пары с регистровым источником
  либо четыре с чтением из памяти. Первая инструкция пары читает
  вектор 3, 10, 7, 2 либо первый элемент 3. Вторая потребляет её
  результат. В `add` и `sticky` ADDPS или ADDSS удваивает результат,
  в `mul` MULPS или MULSS умножает его на 1,25, в `chain` повторяется
  та же RCP либо RSQRT с источником и назначением XMM0. Исходный
  MXCSR равен `0x1f80`, в `sticky` — `0x1fa0`. Флаги сохраняются
  между итерациями. В `mul` PE может установиться до замера.
- В обоих стендах для каждого случая первый оборот сравнивается
  с интерпретатором. Требуются 32 блока и отсутствие общих шагов.
  После прогрева проверяются бюджет, RIP, регистры, MXCSR,
  отсутствие повторной компиляции и неизменность занятой арены.
  Семь контрольных программ измеряются целиком.

В каждой паре процессов совпадает порядок наборов входов, после
пары он циклически сдвигается. Для каждого случая изменение равно
`100 × (медиана варианта / медиана A − 1)`. Сводная строка показывает
медиану таких изменений с одинаковым весом случаев. Отрицательная
величина означает сокращение времени. Победа означает меньшее
время в паре запусков. Наблюдения одного процесса могут зависеть
друг от друга. Прогретое время в примерах включает долю JMP.

[Предварительные данные B и C](data/geekbench-bg221.json)
содержат 208 процессов. В A использован бинарный файл D из BG220,
у которого только комментарии отличаются от `1662768`.
`measured_A_sha256` относится к файлу генератора при этой сборке,
`jit_sha256.A` — к версии в Git. Для [проверки C в смешанных циклах](data/geekbench-bg221-mix.json)
использованы 48 процессов и один бинарный файл
с [переключателем A/C](data/geekbench-bg221-mix.patch) во время
трансляции. По нему оценивалось только прогретое исполнение.
В рабочей версии переключателя нет.

[Финальные одиночные циклы и контроль](data/geekbench-bg221-final.json)
и [смешанные циклы](data/geekbench-bg221-final-mix.json)
используют две отдельные сборки A и E с одинаковыми тестовыми
модулями. Для каждого случая выполнены три серии, суммарно 32 пары
в TSO и 24 в Relaxed. Для каждой из семи контрольных программ
выполнено 16 пар.

## Результаты E

### Повторяющиеся RCP и RSQRT

| Форма | Случаев | Первый | Прогретый | Победы, первый | Победы, прогретый |
|---|---:|---:|---:|---:|---:|
| E · TSO | 48 | −8,99% | −82,86% | 1344/1536 | 1536/1536 |
| normal · TSO | 12 | −9,65% | −92,02% | 335/384 | 384/384 |
| mixed · TSO | 12 | −8,18% | −84,30% | 339/384 | 384/384 |
| edge · TSO | 12 | −8,58% | −75,96% | 336/384 | 384/384 |
| snan · TSO | 12 | −7,24% | −74,62% | 334/384 | 384/384 |
| R1 · TSO | 16 | −1,99% | −74,62% | 360/512 | 512/512 |
| R8 · TSO | 16 | −16,80% | −79,32% | 510/512 | 512/512 |
| M8 · TSO | 16 | −7,72% | −83,38% | 474/512 | 512/512 |
| E · Relaxed | 48 | −7,27% | −77,63% | 966/1152 | 1152/1152 |
| normal · Relaxed | 12 | −7,11% | −92,00% | 231/288 | 288/288 |
| mixed · Relaxed | 12 | −6,54% | −81,31% | 246/288 | 288/288 |
| edge · Relaxed | 12 | −6,59% | −74,08% | 246/288 | 288/288 |
| snan · Relaxed | 12 | −7,27% | −74,06% | 243/288 | 288/288 |
| R1 · Relaxed | 16 | −1,63% | −74,11% | 233/384 | 384/384 |
| R8 · Relaxed | 16 | −15,58% | −79,01% | 382/384 | 384/384 |
| M8 · Relaxed | 16 | −6,48% | −75,22% | 351/384 | 384/384 |

### Пары с зависимостью по результату

| Форма | Случаев | Первый | Прогретый | Победы, первый | Победы, прогретый |
|---|---:|---:|---:|---:|---:|
| E · TSO | 48 | +0,20% | −0,06% | 779/1536 | 957/1536 |
| add · TSO | 12 | +0,96% | −0,05% | 109/384 | 203/384 |
| sticky · TSO | 12 | +0,61% | 0,00% | 140/384 | 195/384 |
| mul · TSO | 12 | +0,12% | +0,08% | 163/384 | 175/384 |
| chain · TSO | 12 | −11,94% | −85,34% | 367/384 | 384/384 |
| E · Relaxed | 48 | +0,17% | −0,01% | 562/1152 | 686/1152 |
| add · Relaxed | 12 | +1,31% | 0,00% | 80/288 | 153/288 |
| sticky · Relaxed | 12 | +0,66% | 0,00% | 118/288 | 119/288 |
| mul · Relaxed | 12 | +0,12% | +0,04% | 110/288 | 126/288 |
| chain · Relaxed | 12 | −10,62% | −84,49% | 254/288 | 288/288 |

У E после прогрева выиграны все 2 688 пар запусков повторяющихся
операций и все 672 пары зависимых цепочек. На первом проходе
улучшились 92 из 96 повторяющихся циклов и 24 из 24 зависимых.
Пример из BG220, `rsqrtss M8 normal` в TSO, дал 26,222 → 3,244 нс
на операцию после прогрева (−87,63%, 32 победы из 32), первый проход
сократился на 10,90%, объём арены с 92 128 до 80 896 байт.
В сравнениях с разными сборками меняется и время A.

В `rsqrtps M4 mul` в Relaxed после прогрева у E получено +0,14%
вместо +1,89% у D. В `rsqrtps R4 add` в TSO −0,05% вместо +0,57%.
Время семи контрольных программ на первом проходе изменилось
в пределах −0,17…+0,14%, после прогрева −0,18…+0,07%
с 56 победами в 112 парах. Ускорение контрольных программ
не подтверждено.

## Ограничения

Для 36 пар с ADD или MUL в каждом режиме памяти медиана изменений
первого прохода составила +0,59% в TSO и +0,78% в Relaxed,
после прогрева −0,02% и 0,00% с округлением до сотых.
Наибольший рост первого прохода в каждой группе повторился
во всех сериях при том же объёме кода в арене.

| Случай | Первый проход A → E, мкс | Изменение | По сериям | Побед |
|---|---:|---:|---:|---:|
| TSO, `rcpss R1 add` | 54,021 → 56,104 | +3,85% | +1,89%, +5,01%, +4,20% | 4/32 |
| Relaxed, `rcpps M4 add` | 141,959 → 147,667 | +4,02% | +3,46%, +6,88%, +3,17% | 3/24 |

Среди повторяющихся циклов наибольший рост первого прохода
у `rcpps R1 edge`, +1,35% в TSO и +2,44% в Relaxed.
Вклад дополнительного просмотра следующей инструкции в стоимость
компиляции не выделен ([ISSUE-877](../KNOWN_ISSUES.md#issue-877)).
Разные адреса на каждой итерации, длинные программы с вытеснением
блоков, многопроцессорная гостевая нагрузка и вклад в общее время
работы приложений здесь не проверялись.

## Объём хостового кода

[Скрипт подсчёта](data/geekbench-bg218-sites.py.txt)
по [методике BG217](GEEKBENCH_BACKGROUND_BG217_2026-12-23.md#объём-хостового-кода)
нашёл по 266 интервалов символов генератора. Их суммарная длина
в финальных сборках A и E составила 501 764 и 498 976 байт,
размер секции `__TEXT,__text` — 24 948 988 и 24 942 012 байт.
На интервал влияет выравнивание. Размер занятой арены в измерениях
выше учитывает сгенерированный код без начальных заглушек.

## Проверка корректности

Тест `deferred_fpsr_approx_does_not_set_packed_precision` сравнивает
с интерпретатором цепочку из трёх приближённых операций, отдельный
RCPSS и последующие точные и неточные ADDPS при двух исходных
значениях PE и четырёх бюджетах. Обработчик холодного чтения
проверяет исходный FPSR, меняет его и принудительно портит рабочие
регистры XMM. После выхода проверяются изменённый FPSR, пустой слот,
архитектурное состояние и отсутствие общих шагов.

Прошли `cargo fmt --all -- --check`, `python3 tools/check_layout.py`
и `cargo check --workspace --locked --offline --all-targets`
со стандартными параметрами и с `--no-default-features`.
В `od-machine` с `CARGO_PROFILE_TEST_DEBUG=0` и фильтрами `turbo::`,
`page_walk::`, `physical_memory::` прошли по 835 тестов с
`--features turbo-frame-pointer` и `--no-default-features`,
по 18 тестов проигнорированы. С журналами сверены 32 272 наблюдения
из 768 процессов по всем вариантам. Проверены патчи кандидатов
и восстановление прежних версий по 58 обратным патчам.

## Воспроизведение

Из корня BG221 сохраните стенд и патчи вне рабочей копии.

```sh
set -eu
lab=$(mktemp -d /tmp/bg221.XXXXXXXX)
export lab
data=docs/reports/data
mkdir "$lab/mix" "$lab/final" "$lab/final/mix" "$lab/selected" "$lab/selected/mix"
cp "$data/geekbench-bg220-probe.rs.txt" "$lab/probe.rs"
cp "$data/geekbench-bg220-control.py.txt" "$lab/control.py"
cp "$data/geekbench-bg221-mix.rs.txt" "$lab/mix/mix.rs"
cp "$data/geekbench-bg221-mix-control.py.txt" "$lab/mix/control.py"
cp "$lab/control.py" "$lab/final/control.py"
cp "$lab/mix/control.py" "$lab/final/mix/control.py"
cp "$data/geekbench-bg218-sites.py.txt" "$lab/sites.py"
sed 's/ABCD/ABCDE/g' "$lab/control.py" > "$lab/selected/control.py"
sed 's/ABCD/ABCDE/g' "$lab/mix/control.py" > "$lab/selected/mix/control.py"
for name in B C D jit mix; do
    cp "$data/geekbench-bg221-$name.patch" "$lab/$name.patch"
done
echo "$lab"
```

В отдельной чистой копии `1662768` из корня выполните сборку
с тем же `lab`. Команды временно меняют два файла. В первом
сравнении A использован готовый бинарный файл BG220 D.
Для его повторной сборки ниже восстановлен тот же генератор
с исходными комментариями. В B и C использован старый тестовый
модуль с тем же стендом. В финальном сравнении A, D и E содержат тесты BG220 и оба стенда.

```sh
set -eu
src=crates/od-machine/src/turbo
cp "$src/jit.rs" "$lab/jit-A.rs"
cp "$src/tests.rs" "$lab/tests-main.rs"
build_bg221() {
    CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=32 \
        cargo test --release --locked --offline -p od-machine \
        --features turbo-frame-pointer --lib --no-run > "$1/build-$2.log" 2>&1
    cp "$(sed -n 's/.*Executable unittests .* (\(.*\))/\1/p' "$1/build-$2.log")" "$1/test-$2"
    python3 -B "$lab/sites.py" "$1/test-$2" > "$1/sites-$2.json"
}
append_bg221() {
    printf '\n' >> "$src/tests.rs"
    cat "$1" >> "$src/tests.rs"
}
git show "90b36a6:$src/tests.rs" > "$src/tests.rs"
append_bg221 "$lab/probe.rs"
git apply -R docs/reports/data/geekbench-bg220-jit.patch
git apply docs/reports/data/geekbench-bg220-D.patch
build_bg221 "$lab" A
cp "$lab/jit-A.rs" "$src/jit.rs"
for arm in B C; do
    git apply "$lab/$arm.patch"
    build_bg221 "$lab" "$arm"
    git apply -R "$lab/$arm.patch"
done
cp "$lab/tests-main.rs" "$src/tests.rs"
append_bg221 "$lab/mix/mix.rs"
git apply "$lab/C.patch"
git apply "$lab/mix.patch"
build_bg221 "$lab/mix" X
cp "$lab/mix/test-X" "$lab/mix/test-A"
cp "$lab/mix/test-X" "$lab/mix/test-C"
git apply -R "$lab/mix.patch"
git apply -R "$lab/C.patch"
cp "$lab/tests-main.rs" "$src/tests.rs"
append_bg221 "$lab/probe.rs"
append_bg221 "$lab/mix/mix.rs"
build_bg221 "$lab/final" A
git apply "$lab/D.patch"
build_bg221 "$lab/final" D
git apply -R "$lab/D.patch"
git apply "$lab/jit.patch"
build_bg221 "$lab/selected" E
git apply -R "$lab/jit.patch"
cp "$lab/final/test-A" "$lab/selected/test-A"
for arm in A E; do
    cp "$lab/selected/test-$arm" "$lab/selected/mix/test-$arm"
done
for arm in A D; do
    cp "$lab/final/test-$arm" "$lab/final/mix/test-$arm"
done
cp "$lab/tests-main.rs" "$src/tests.rs"
cmp "$src/jit.rs" "$lab/jit-A.rs"
```

Запуски идут от обычного пользователя с проверкой nice −5.
Для повторных измерений нужен новый каталог для выходных файлов.

```sh
set -eu
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ABBABAABBAABABBA p1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ABBABAAB r1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ABBABAAB c1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel BAABABBAABBABAAB p2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed BAABABBA r2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls BAABABBA c2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ACCACAACCAACACCA p1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ACCACAAC r1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ACCACAAC c1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel CAACACCAACCACAAC p2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed CAACACCA r2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls CAACACCA c2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ACCACAACCAACACCACAACACCAACCACAAC p3C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ACCACAACCAACACCACAACACCAACCACAAC r3C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ACCACAACCAACACCA c3C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/mix/control.py parallel ACCACAACCAACACCA p1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/mix/control.py relaxed ACCACAAC r1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/mix/control.py parallel CAACACCAACCACAAC p2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/mix/control.py relaxed CAACACCA r2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/control.py parallel ADDADAADDAADADDA p1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/control.py relaxed ADDADAAD r1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/control.py controls ADDADAAD c1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/control.py parallel DAADADDAADDADAAD p2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/control.py relaxed DAADADDA r2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/control.py controls DAADADDA c2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/mix/control.py parallel ADDADAADDAADADDA p1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/mix/control.py relaxed ADDADAAD r1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/mix/control.py parallel DAADADDAADDADAAD p2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/mix/control.py relaxed DAADADDA r2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/mix/control.py parallel ADDADAADDAADADDADAADADDAADDADAAD p3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/mix/control.py relaxed ADDADAADDAADADDADAADADDAADDADAAD r3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/control.py parallel ADDADAADDAADADDADAADADDAADDADAAD p3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/control.py relaxed ADDADAADDAADADDADAADADDAADDADAAD r3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/final/control.py controls ADDADAADDAADADDA c3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/control.py parallel AEEAEAAEEAAEAEEA p1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/control.py relaxed AEEAEAAE r1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/control.py controls AEEAEAAE c1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/control.py parallel EAAEAEEAAEEAEAAE p2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/control.py relaxed EAAEAEEA r2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/control.py controls EAAEAEEA c2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/mix/control.py parallel AEEAEAAEEAAEAEEA p1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/mix/control.py relaxed AEEAEAAE r1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/mix/control.py parallel EAAEAEEAAEEAEAAE p2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/mix/control.py relaxed EAAEAEEA r2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/mix/control.py parallel AEEAEAAEEAAEAEEAEAAEAEEAAEEAEAAE p3E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/mix/control.py relaxed AEEAEAAEEAAEAEEAEAAEAEEAAEEAEAAE r3E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/control.py parallel AEEAEAAEEAAEAEEAEAAEAEEAAEEAEAAE p3E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/control.py relaxed AEEAEAAEEAAEAEEAEAAEAEEAAEEAEAAE r3E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/selected/control.py controls AEEAEAAEEAAEAEEA c3E"
```
