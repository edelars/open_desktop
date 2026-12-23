# BG219. Переходы фиксированной длины при обращении к памяти в TSO

23 декабря 2026 года. Принят C. При генерации многобайтного
скалярного чтения и записи на попадании в TLB исключены две метки
и две отложенные привязки на обращение. Маски проверки выравнивания
передаются кодировщику как константы. Гостевой набор инструкций,
слова ARM64 и размеры сгенерированных блоков сохранены.

На первом проходе с компиляцией время уменьшилось в 148 из 150
циклов TSO. На 512 и 1024 позициях выиграли все 72 случая с шириной
2, 4 и 8 байт. Медиана изменений времени составила −1,51% в Parallel
TSO и −0,94% в Interleaved TSO. Медиана экономии времени за оборот
составила 27,85 и 15,64 мкс соответственно. В Interleaved Relaxed
на тех же ширинах и длинах получено +0,20%. Замедление короткого
чтения слова в Interleaved в обоих режимах повторилось
([ограничения](#ограничения)).

Измерен один TurboEngine на синтетических циклах. Ускорение после
прогрева не установлено. Debian Geekbench с четырьмя vCPU не запускался.
Базовый вариант A — `7803417` после
[BG218](GEEKBENCH_BACKGROUND_BG218_2026-12-23.md).

## Что проверяли

При попадании в TLB адрес хоста для TSO формируется в x13.
Обе многобайтные ветви генератора создавали по две метки, записывали
два перехода и откладывали их разрешение до `Asm::finish`.
Длина обеих последовательностей известна при генерации.

| Индекс после ADD | Чтение | Запись |
|---:|---|---|
| 0 | AND x13 с маской (размер − 1), результат в регистре тега | Та же проверка выравнивания |
| 1 | CBNZ на 4 | CBNZ на 4 |
| 2 | LDAPR | STLR |
| 3 | B на 6 | B на 6 |
| 4 | LDR | DMB ISHST |
| 5 | DMB ISHLD | STR |
| 6 | Продолжение блока | Продолжение блока |

[A → B](data/geekbench-bg219-B.patch) заменяет обе пары меток
одним общим шаблоном из шести слов. Смещения CBNZ и B считаются
от текущего слова и равны +3. Состав и порядок команд, флаги
NZCV, проверка попадания в TLB и обработка промаха сохраняются.
Байтовые обращения не требуют проверки выравнивания. У Relaxed
и `turbo-weak-order` остаётся обычный LDR или STR. В другом месте
генератора выровненные обращения при инкременте и декременте в памяти
используют те же одиночные команды.

[A → C](data/geekbench-bg219-jit.patch) использует тот же шаблон.
Три вызова кодировщика с константами 1, 3 и 7 в разных ветвях
дают компилятору возможность вычислить поля маски при сборке.
В B кодировщику передаётся выражение `size - 1`.

[Сверка слов](data/geekbench-bg219-words.py.txt) извлекает методы
`load_mem_hit` и `store_mem_hit` из A и каждого кандидата и компилирует
их с используемым в проекте `Asm`. Вокруг обращения размещены
прямой и обратный переходы. Перебраны четыре ширины, два режима
памяти, 32 номера регистра, запись и чтение с парами x14/x15
и x10/x11, шесть длин префикса от 0 до 256 слов. Проверка относится
к генерации слов, включая комбинации регистров, которые при
исполнении не используются. В каждой паре после `finish` совпали 4608 буферов
в обычной сборке и 4608 в `turbo-weak-order`. На сами обращения
приходится 15 552 и 4608 слов соответственно.

## Методика

Apple M3 Max, 36 ГБ, macOS 26.7.4 arm64, rustc 1.99.0. Сборка
release с `turbo-frame-pointer`, без LTO, 32 единицы кодогенерации.
[Сценарии](data/geekbench-bg219-probe.rs.txt) и
[контроллер](data/geekbench-bg219-control.py.txt) основаны на
[BG213](GEEKBENCH_BACKGROUND_BG213_2026-12-23.md#методика).
У каждого замеряемого процесса проверены UID 501 и nice −5.

На каждой позиции ADD увеличивает RAX на 1, MOV читает из памяти
в RDX или записывает ноль, TEST AL,1 выбирает исход JNZ. Если
переход не взят, выполняется JMP. За оборот на N позициях исполняется
9N/2 гостевых инструкций в 3N/2 блоках. У `byte`, `word`, `dword`
и `one` ширина соответственно 1, 2, 4 и 8 байт. `odd` сдвигает
восьмибайтовый доступ на один байт. Префикс `r` обозначает чтение.
Начало кода `0x10000` (LO) или `0xffffff8000010000` (HI).
В Parallel TSO передан указатель на байт остановки. В этом режиме
на 1024 позициях LO порядок четырёх начальных смещений 0, 16,
32 и 48 байт сдвигается циклически после каждой пары процессов.

Первый проход включает компиляцию и связывание. Результат сверяется
с интерпретатором. После прогрева измерены восемь запусков по 16 384
позиции, включая восстановление состояния и проверку бюджета,
RIP и RAX. Проверяются результат чтения, байты данных, число
исполненных инструкций, отсутствие новой компиляции и роста арены.
Для циклов прогретое время делится на `repeat × laps × blocks`.
На семи контрольных программах сравниваются полные проходы.

Для каждой комбинации режима, формы, длины, адреса и смещения
изменение времени вычислено как `100 × (медиана B / медиана A − 1)`.
Отрицательное значение означает меньшее время. В сводке у каждого
случая одинаковый вес. Победа означает, что B быстрее в паре
соседних запусков. Несколько случаев измеряются в одном процессе,
поэтому наблюдения зависимы.

## Объём кода

[Статическая проверка](data/geekbench-bg218-sites.py.txt)
по [методике BG217](GEEKBENCH_BACKGROUND_BG217_2026-12-23.md#объём-хостового-кода)
подсчитывает интервалы символов `od_machine5turbo3jit` по `nm -n`
и прямые B и BL в них. Все три сборки содержат 266 таких символов.

| Показатель | A | B | C |
|---|---:|---:|---:|
| Прямые переходы к `Asm::label` | 178 | 174 | 174 |
| К `Asm::cbnz_to` | 75 | 73 | 73 |
| К `Asm::b_to` | 64 | 62 | 62 |
| Интервалы Turbo JIT, байт | 502548 | 502164 | 502036 |
| Секция `__TEXT,__text`, байт | 24945532 | 24945148 | 24945020 |

Оценка размера хостового кода Turbo JIT уменьшилась на 384 байта
(0,076%) в B и на 512 байт (0,102%) в C относительно A. Границы интервалов могут включать выравнивание.
Число мест вызова не определяет динамическую частоту.

## Результаты

В каждом сравнении три серии с отдельными процессами, всего 208
процессов и 11 744 наблюдения. Первые две серии используют
противоположный порядок запуска. В каждой по восемь пар на режим TSO
и по четыре на Relaxed и контрольные программы. В третьей серии
по 16 пар на каждый режим памяти и восемь на контрольные программы.
Один пробный запуск A на 110 случаях при подготовке стенда в эти
результаты не включён.

Столбцы серий показывают изменения на первом проходе с компиляцией.
Последние три столбца получены после объединения серий для каждого
случая. В таблицах циклы на 512 и 1024 позициях и семь контрольных
программ. Чтение и запись в отдельных строках относятся к обращениям
на 2, 4 и 8 байт. Байтовые обращения обоих направлений объединены.
Relaxed использует Interleaved. В исходных данных дополнительно
приведены 16 и 128 позиций. Поле `arms` сопоставляет метки A и B
контроллера с фактическими сборками. Время и номера процессов
расположены в порядке `order`.

### [A → B](data/geekbench-bg219.json)

| Нагрузка | Случаев | Серия 1 | Серия 2 | Серия 3 | Первый | Прогретый | Победы, первый |
|---|---:|---:|---:|---:|---:|---:|---:|
| Parallel TSO, чтение | 28 | +0,34% | −0,66% | −0,18% | −0,11% | +0,01% | 460/896 |
| Parallel TSO, запись | 28 | +0,45% | −0,33% | +0,33% | +0,12% | −0,06% | 395/896 |
| Parallel TSO, байт | 14 | +1,20% | +0,12% | +0,74% | +0,63% | −0,16% | 152/448 |
| Interleaved TSO, чтение | 8 | +0,04% | −1,60% | −0,74% | −0,71% | −0,07% | 164/256 |
| Interleaved TSO, запись | 8 | +0,01% | −0,55% | −0,47% | −0,39% | −0,15% | 153/256 |
| Interleaved TSO, байт | 4 | +1,00% | −0,09% | +0,06% | +0,17% | +0,10% | 56/128 |
| Relaxed, 2–8 байт | 16 | −0,34% | +0,67% | +0,23% | +0,17% | −0,24% | 160/384 |
| Relaxed, байт | 4 | +0,17% | +0,75% | +0,13% | +0,11% | −0,53% | 41/96 |
| 7 программ, контроль | 7 | +4,21% | −0,16% | +0,10% | +0,10% | +0,02% | 51/112 |

### [A → C](data/geekbench-bg219-ac.json)

| Нагрузка | Случаев | Серия 1 | Серия 2 | Серия 3 | Первый | Прогретый | Победы, первый |
|---|---:|---:|---:|---:|---:|---:|---:|
| Parallel TSO, чтение | 28 | −1,86% | −1,45% | −1,29% | −1,60% | −0,21% | 711/896 |
| Parallel TSO, запись | 28 | −1,05% | −1,47% | −1,37% | −1,42% | +0,10% | 690/896 |
| Parallel TSO, байт | 14 | −1,11% | −0,75% | −1,14% | −1,23% | −0,12% | 321/448 |
| Interleaved TSO, чтение | 8 | −1,32% | −1,71% | −0,75% | −0,96% | −0,02% | 194/256 |
| Interleaved TSO, запись | 8 | −0,56% | −1,25% | −0,60% | −0,87% | +0,03% | 165/256 |
| Interleaved TSO, байт | 4 | 0,00% | −0,50% | −0,36% | −0,35% | +0,35% | 73/128 |
| Relaxed, 2–8 байт | 16 | −0,25% | +0,45% | +0,26% | +0,20% | +0,08% | 178/384 |
| Relaxed, байт | 4 | −0,21% | +1,22% | +0,24% | +0,37% | −0,46% | 39/96 |
| 7 программ, контроль | 7 | −0,01% | −0,10% | +0,04% | −0,03% | −0,04% | 57/112 |

### Выбор варианта

У B на 56 длинных многобайтных циклах Parallel TSO общая медиана
изменений первого прохода округляется до 0,00%, побед 855 из 1792.
Во всех 14 длинных байтовых случаях этого режима время выросло.
В Interleaved TSO для 16 длинных многобайтных циклов результат
лучше (−0,56%), но в Parallel устойчивой пользы нет.

У C медианы первого прохода по длинным многобайтным циклам Parallel
TSO в трёх сериях составили −1,54%, −1,45% и −1,33%, в Interleaved
TSO −1,08%, −1,49% и −0,64%. После объединения серий в этих группах
1401 победа из 1792 и 359 из 512. С учётом всех длин и ширин время
снизилось в 109 из 110 случаев Parallel TSO и в 39 из 40 Interleaved
TSO. У `LO rbyte 16+0` в Parallel TSO рост на 0,55%, у `LO rword 16+0`
в Interleaved TSO на 3,22%. Решение принято по устойчивому выигрышу
на первом проходе в TSO при меньшем объёме хостового кода.

Объём арены на одинаковых входах сохранился для всех 190 циклов
обоих сравнений. В C по всем длинам и ширинам медианы изменений
после прогрева составили −0,05%, −0,01% и −0,01% в Parallel TSO,
Interleaved TSO и Interleaved Relaxed. На семи контрольных программах
первый проход изменился в пределах −0,61…+0,09%, прогретый в пределах
−0,11…+0,07%.

### Ограничения

В Interleaved Relaxed генератор не использует новый шаблон. На всех
длинах в основной серии A → C здесь стало быстрее в 7 из 40 случаев,
медиана изменений времени первого прохода +0,24%. Для проверки
повторены по 16 пар Interleaved TSO и Interleaved Relaxed с порядком
третьей серии и столько же с одной и той же сборкой A под двумя
именами. Дополнительные 128 процессов и 5120 наблюдений не включены
в основные таблицы.

| Первый проход, LO, 16 позиций | A → C | [Повтор A → C](data/geekbench-bg219-repeat.json) | [Контроль A → A](data/geekbench-bg219-aa.json) |
|---|---:|---:|---:|
| TSO, rbyte | −0,64% | +1,52% | −0,77% |
| TSO, rword | +3,22% | +3,73% | −0,10% |
| Relaxed, rbyte | +2,28% | +2,16% | −1,13% |
| Relaxed, rword | +5,48% | +4,45% | −0,69% |

На коротком чтении слова при повторе в TSO время выросло с 40,25
до 41,75 мкс, в Relaxed с 39,29 до 41,04 мкс. На длинных
многобайтных циклах Relaxed при повторе получено −0,44% против
+0,20% в основном сравнении. У TSO в Interleaved при повторе −0,31%
при −0,28% в A/A. Повтор в этом режиме сам по себе недостаточен
для оценки величины ускорения.

Байтовая ветвь TSO и обычные обращения Relaxed обходят шаблон,
но время их компиляции меняется. В частности, `rbyte` идёт первым
в процессе, а `rword` первым среди многобайтных операций. Вклад
расположения хостового кода и порядка запуска не отделён от
изменений генератора. Необходима проверка этих форм по отдельности
([ISSUE-877](../KNOWN_ISSUES.md#issue-877)).

## Проверки

В регрессионном тесте `tso_scalar_sse_and_fence_templates_emit_expected_barriers`
ожидаемая последовательность для загрузки и записи RAX собирается
с метками. Она сверяется с машинным кодом движка вместе с проверкой
выравнивания, обеими целями переходов, доступами и барьерами.
Изменение теста внесено после измерений. Код генератора совпадает с C.

Прошли `cargo fmt --all -- --check`, `python3 tools/check_layout.py`
и `cargo check --workspace --locked --offline --all-targets`
со стандартными параметрами и с `--no-default-features`.
У `od-machine` с `CARGO_PROFILE_TEST_DEBUG=0` и фильтрами `turbo::`,
`page_walk::` и `physical_memory::` прошли по 833 теста с
`--features turbo-frame-pointer` и `--no-default-features`,
по 18 проигнорированы. В `turbo-weak-order` прошли три целевых теста
на запись нуля разной ширины, переход к продолжению после записи
и невыровненные обращения с живыми флагами.

## Воспроизведение

В корне BG219 сохраните данные вне рабочей копии. Используйте
отдельную чистую копию `7803417` для трёх сборок. В ней скрипт
меняет файлы генератора и тестов и после успешной сборки
восстанавливает исходники.

```sh
set -eu
lab=$(mktemp -d /tmp/bg219.XXXXXXXX)
export lab
data=docs/reports/data
for name in words.py control.py probe.rs; do
    cp "$data/geekbench-bg219-$name.txt" "$lab/$name"
done
cp "$data/geekbench-bg218-sites.py.txt" "$lab/sites.py"
cp "$data/geekbench-bg219-B.patch" "$lab/B.patch"
cp "$data/geekbench-bg219-jit.patch" "$lab/C.patch"
echo "$lab"
```

В копии `7803417` с тем же значением `lab` выполните сборку.

```sh
set -eu
src=crates/od-machine/src/turbo
cp "$src/jit.rs" "$lab/jit-A.rs"
cp "$src/tests.rs" "$lab/tests-main.rs"
printf '\n' >> "$src/tests.rs"
cat "$lab/probe.rs" >> "$src/tests.rs"
for arm in A B C; do
    if [ "$arm" != A ]; then
        git apply "$lab/$arm.patch"
        cp "$src/jit.rs" "$lab/jit-$arm.rs"
    fi
    CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=32 \
        cargo test --release --locked --offline -p od-machine \
        --features turbo-frame-pointer --lib --no-run > "$lab/build-$arm.log" 2>&1
    cp "$(sed -n 's/.*Executable unittests .* (\(.*\))/\1/p' "$lab/build-$arm.log")" "$lab/test-$arm"
    python3 -B "$lab/sites.py" "$lab/test-$arm" > "$lab/sites-$arm.json"
    if [ "$arm" != A ]; then git apply -R "$lab/$arm.patch"; fi
done
cp "$lab/tests-main.rs" "$src/tests.rs"
cmp "$src/jit.rs" "$lab/jit-A.rs"
python3 -B "$lab/words.py" B
python3 -B "$lab/words.py" C
```

Контроллер сохраняет журнал и JSON на каждый процесс.

```sh
set -eu
for group in ac repeat aa; do
    mkdir "$lab/$group"
    cp "$lab/control.py" "$lab/$group/control.py"
    ln "$lab/test-A" "$lab/$group/test-A"
done
ln "$lab/test-C" "$lab/ac/test-B"
ln "$lab/test-C" "$lab/repeat/test-B"
ln "$lab/test-A" "$lab/aa/test-B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ABBABAABBAABABBA p1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py null ABBABAABBAABABBA n1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ABBABAAB r1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ABBABAAB c1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel BAABABBAABBABAAB p2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py null BAABABBAABBABAAB n2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed BAABABBA r2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls BAABABBA c2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py null ABBABAABBAABABBABAABABBAABBABAAB n3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ABBABAABBAABABBABAABABBAABBABAAB p3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ABBABAABBAABABBABAABABBAABBABAAB r3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ABBABAABBAABABBA c3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/ac/control.py parallel ABBABAABBAABABBA p1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/ac/control.py null ABBABAABBAABABBA n1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/ac/control.py relaxed ABBABAAB r1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/ac/control.py controls ABBABAAB c1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/ac/control.py parallel BAABABBAABBABAAB p2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/ac/control.py null BAABABBAABBABAAB n2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/ac/control.py relaxed BAABABBA r2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/ac/control.py controls BAABABBA c2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/ac/control.py null ABBABAABBAABABBABAABABBAABBABAAB n3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/ac/control.py parallel ABBABAABBAABABBABAABABBAABBABAAB p3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/ac/control.py relaxed ABBABAABBAABABBABAABABBAABBABAAB r3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/ac/control.py controls ABBABAABBAABABBA c3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/repeat/control.py relaxed ABBABAABBAABABBABAABABBAABBABAAB r3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/repeat/control.py null ABBABAABBAABABBABAABABBAABBABAAB n3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/aa/control.py relaxed ABBABAABBAABABBABAABABBAABBABAAB r3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/aa/control.py null ABBABAABBAABABBABAABABBAABBABAAB n3B"
```
