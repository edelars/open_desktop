# BG225. Проверки диапазона MULPS и повторное использование источника

23 декабря 2026 года. Принят вариант F. В развёрнутом цикле из восьми
`MOVAPS` и восьми `MULPS` с неизменным вторым регистром медиана
времени после прогрева снизилась на 4,97% в Parallel TSO
и 4,98% в Interleaved Relaxed. Для 32 таких блоков объём кода
в арене сократился на 2 032 и 2 016 байт соответственно.
По всем 55 случаям медиана изменения прогретого времени близка
к нулю. Изменение времени Debian и балла Geekbench не измерялось.

## Варианты

- A — `8d08767`. Для каждого элемента двух операндов Turbo вычисляет
  `y = bits << 1` и `-y` по модулю 2³². У обоих знаков нуля значения
  равны нулю. Для умножения требуются `max(y) < 0xbf000000` и
  `max(-y) ≤ 0xc0000000`. У ненулевых чисел допустимы смещённые
  показатели от 64 до 190. При выходе из диапазона используется
  полный путь с проверкой исключений.
- B объединяет две проверки знаком `x11 | !x13`. Здесь `x11` равен
  `0xc0000000 − max(-y)`, `x13` равен `max(y) − 0xbf000000`.
  Отрицательный результат означает, что хотя бы одна граница нарушена.
  Одна инструкция ORN заменяет одно условное ветвление.
- C сначала проверяет `max(y, -y) < 0xbf000000`. Если условие ложно,
  общий максимум должен быть не выше `0xc0000000`, а максимум `y`
  проверяется отдельно. Это сохраняет допустимость нижней границы.
- D сохраняет условия A. Между операциями с одним регистровым
  источником могут стоять копии XMM. Когда копии пишут в другие
  регистры, в v6 и v0 остаются `y` и `-y` источника. Это позволяет
  пропустить два векторных вычисления. Копия в сам источник или
  перемещение через память отменяет повторное использование.
  Состояние проверки всей пары через копии не передаётся.
- E объединяет B и D.
- F объединяет D с проверкой B для разных операндов. У квадрата
  верхнюю границу можно проверить, пока вычисляется нижняя. При
  совпадении регистров сохраняются две отдельные ветви A.
  В остальных случаях результат ORN записывается в x11. Решение
  принимается при генерации, без сравнения номеров в исполняемом коде.

## Методика

Apple M3 Max, 36 ГиБ, macOS 26.7.4 arm64, rustc 1.99.0. Сборка
`od-machine` в release с `turbo-frame-pointer`, без LTO, с 32 блоками
генерации кода. Один TurboEngine на одном потоке, в Parallel TSO передан
указатель на нулевой флаг остановки. В Interleaved Relaxed указателя нет.

Каждый вариант сравнивался с A в трёх сериях чередующихся пар.
В Parallel TSO собрано по 32 пары, в Interleaved Relaxed по 24,
на семи дополнительных нагрузках по 16. Внутри пары начальный
набор входов совпадает, между парами сдвигается. Победой считается
строго меньшее время в паре. Для каждого случая вычислено изменение
медианы времени относительно A, для группы взята медиана таких
изменений. У всех измеренных процессов проверены UID 501 и nice −5. В [данных](data/geekbench-bg225.json)
сохранены 31 920 наблюдений из 720 процессов, порядок вариантов,
SHA-256 исходников и тестовых сборок, времена в наносекундах и объём
занятой арены. Пробный запуск базы исключён.

### Циклы

В кольце 32 блока с шагом 256 байт. В каждом одна или восемь итераций
и прямой JMP. Первый проход включает трансляцию и исполнение, состояние
и отчёт сверяются с интерпретатором. После четырёх дополнительных
оборотов измерено 32 768 итераций. Проверены RIP, XMM и MXCSR,
число исполненных инструкций, отсутствие общих шагов, отложенного
FPSR, новых компиляций и роста арены. Полный отчёт прогретого
прохода с интерпретатором не сравнивался.

- `square` — копия XMM и умножение регистра на самого себя.
- `pair` — копия XMM и умножение на отдельный регистр с единицами.
- `memory` — копия XMM с единицами и умножение на данные из `[rax]`.
- `ssd` — две загрузки MOVUPS, SUBPS, квадрат разности и накопление
  ADDPS. Аккумулятор обнуляется в начале блока.

В таблицах R обозначает регистры, M — цикл с памятью, цифра означает
число итераций в блоке. Входы включают обычные значения, округление,
установленный PE, знаковые нули, границы диапазона, выход за нижнюю
границу и субнормальные числа. MXCSR равен `0x1f80`, в варианте
`sticky` — `0x1fa0`. Для `square` и `ssd` исключены два случая
возможного переполнения вниз при возведении в квадрат, для `ssd M8`
также исключена верхняя граница из-за переполнения суммы. Осталось
55 случаев на режим.

## Сравнение с A

Каждый столбец содержит медиану изменений времени по вариантам входа. В последних двух столбцах указано изменение времени после прогрева.

| Вариант | Режим | Первый проход, 55 случаев | Прогретые, 55 случаев | pair R8 | ssd M8 |
|---|---|---:|---:|---:|---:|
| B | TSO | −0,55% | −0,03% | −2,51% | −0,63% |
| B | Relaxed | −0,21% | −0,07% | −2,49% | −0,51% |
| C | TSO | +1,08% | −0,40% | −4,97% | −4,85% |
| C | Relaxed | +1,41% | −0,40% | −2,56% | −0,85% |
| D | TSO | +0,41% | ≈0,00% | −2,51% | +0,06% |
| D | Relaxed | +0,26% | −0,01% | −2,39% | ≈0,00% |
| E | TSO | −0,67% | −0,05% | −4,97% | −0,50% |
| E | Relaxed | −0,55% | −0,02% | −4,95% | −0,51% |
| F | TSO | −0,64% | ≈0,00% | −4,97% | +0,12% |
| F | Relaxed | −0,21% | ≈0,00% | −4,98% | −0,27% |

### Семь дополнительных нагрузок

Изменение времени после прогрева относительно A в своей серии.

| Тест | B | C | D | E | F |
|---|---:|---:|---:|---:|---:|
| cvtsi_lerp_fallback_range | −0,06% | +0,11% | −0,22% | +0,31% | +0,16% |
| cvtsi_lerp_normal | +1,54% | −0,62% | −0,57% | −1,50% | −1,21% |
| hdr_scalar_daz_ftz | −0,01% | +0,17% | −0,22% | ≈0,00% | −0,10% |
| legacy_sse_background_row | −0,75% | −2,53% | −0,04% | −0,68% | −0,70% |
| legacy_sse_background_row_subnormal | +0,25% | −0,05% | +0,06% | +0,26% | +0,35% |
| object_remover_sse_fpsr | +0,86% | −1,11% | +0,44% | +1,08% | −0,24% |
| vex256_background_26_instruction | +0,03% | +0,11% | −2,34% | +0,11% | +0,02% |

### Вариант F по группам

Победы посчитаны по всем парам отдельных входов каждой группы.

| Режим и набор | Первый проход | Победы | После прогрева | Победы |
|---|---:|---:|---:|---:|
| TSO все | −0,64% | 1096/1760 | ≈0,00% | 966/1760 |
| TSO square R1 | −0,60% | 96/192 | ≈0,00% | 92/192 |
| TSO square R8 | −0,39% | 109/192 | ≈0,00% | 100/192 |
| TSO pair R1 | −1,59% | 192/256 | ≈0,00% | 130/256 |
| TSO pair R8 | −0,52% | 166/256 | −4,97% | 223/256 |
| TSO memory M1 | −1,32% | 182/256 | ≈0,00% | 120/256 |
| TSO memory M8 | −1,24% | 197/256 | −0,03% | 151/256 |
| TSO ssd M1 | +0,14% | 83/192 | ≈0,00% | 74/192 |
| TSO ssd M8 | +0,39% | 71/160 | +0,12% | 76/160 |
| Relaxed все | −0,21% | 681/1320 | ≈0,00% | 744/1320 |
| Relaxed square R1 | −0,04% | 63/144 | ≈0,00% | 56/144 |
| Relaxed square R8 | −0,31% | 71/144 | +0,09% | 54/144 |
| Relaxed pair R1 | +0,50% | 89/192 | −0,01% | 97/192 |
| Relaxed pair R8 | −0,05% | 100/192 | −4,98% | 141/192 |
| Relaxed memory M1 | −0,58% | 119/192 | ≈0,00% | 104/192 |
| Relaxed memory M8 | −0,79% | 132/192 | −0,07% | 152/192 |
| Relaxed ssd M1 | +0,60% | 47/144 | −0,01% | 72/144 |
| Relaxed ssd M8 | −0,10% | 60/120 | −0,27% | 68/120 |
| Контроль все | +0,01% | 53/112 | −0,10% | 59/112 |

### Повторная подготовка источника

Время на одну прогретую итерацию `pair R8`, включая долю перехода, в нс.

| Вход | TSO | Изменение | Победы | Relaxed | Изменение | Победы |
|---|---:|---:|---:|---:|---:|---:|
| exact | 1,3313 → 1,2652 | −4,97% | 32/32 | 1,3288 → 1,2627 | −4,98% | 23/24 |
| lower | 1,3313 → 1,2652 | −4,97% | 31/32 | 1,3294 → 1,2627 | −5,02% | 23/24 |
| outside | 10,4001 → 10,3938 | −0,06% | 31/32 | 10,3811 → 10,3544 | −0,26% | 21/24 |
| rounded | 1,3313 → 1,2652 | −4,97% | 32/32 | 1,3288 → 1,2627 | −4,98% | 24/24 |
| small | 6,6401 → 6,6605 | +0,31% | 1/32 | 6,5994 → 6,6223 | +0,35% | 1/24 |
| sticky | 0,8259 → 0,7909 | −4,23% | 32/32 | 0,7801 → 0,7947 | +1,88% | 1/24 |
| upper | 1,3313 → 1,2639 | −5,06% | 32/32 | 1,3288 → 1,2627 | −4,98% | 24/24 |
| zero | 1,3313 → 1,2639 | −5,06% | 32/32 | 1,3288 → 1,2627 | −4,98% | 24/24 |

## Выбор

В TSO B и D по отдельности дали по −2,51% на `pair R8`. В C
при первом обходе выросло время в обоих режимах. В `memory M8`
при PE=1 после прогрева рост достиг 23,20% в TSO и 15,10%
в Relaxed. Поэтому C исключён, несмотря на выигрыш в обычной
строке SSE и в Object Remover.

E одновременно сократил время `pair R8` примерно на 5% и увеличил
время в Object Remover на 1,08% (1 победа из 16). В этой нагрузке
MULPS возводит в квадрат результат SUBPS. В F для квадрата возвращён
исходный код A. В Object Remover получено −0,24% при 8 победах из 16,
знак менялся между сериями. На обычной строке SSE выиграно 14 пар
из 16 (21,933 → 21,780 мс). Выигрыш на `pair R8` повторился
во всех трёх сериях. В TSO получено от −4,99% до −4,72%,
в Relaxed от −5,02% до −4,78%.

В `pair R8` при семи повторных использованиях второго регистра
экономятся 14 слов ARM64 на блок до учёта выравнивания. В TSO
расход арены уменьшился с 61 872 до 59 840 байт, в Relaxed
с 60 960 до 58 944. В остальных случаях кольцевого теста размеры
совпали. В тестовой сборке хоста по [интервалам символов](data/geekbench-bg218-sites.py.txt)
сумма длин 267 символов генератора изменилась с 501 916 до
502 236 байт, `__TEXT,__text` с 24 994 940 до 24 995 260 байт.
На эти величины влияет выравнивание.

## Ограничения

- При PE=1 в `pair R8` в Relaxed время выросло на 1,88%
  (1 победа из 24). В TSO оно снизилось на 4,23% (32 из 32).
  На субнормальных данных в этом цикле получено +0,31% и +0,35%
  в TSO и Relaxed. В Relaxed на `square R8` с округлением
  наблюдалось +0,83% при неизменном шаблоне квадрата.
- Строка SSE с субнормальными входами замедлилась на 0,35%
  (18,019 → 18,082 мс, 0 побед из 16). Знак повторился во всех
  трёх сериях. Причина не установлена.
- Время первого прохода включает декодирование, генерацию и
  исполнение. В Relaxed наибольший рост у `square R1` на верхней
  границе составил 2,12% (7 побед из 24). Стенд не измеряет частоту
  этих последовательностей в Debian и конкуренцию четырёх vCPU.

## Проверка корректности

Два теста сравнивают Turbo и интерпретатор в обоих порядках памяти.
После точного восстановления FPCR и FPSR хоста сверяются отчёт,
состояние гостя, MXCSR, число инструкций Turbo и повторов в общем
шаге. Первый тест проверяет неизменный источник после двух копий,
его перезапись копией и замену через MOVUPS. Перед ними ADDPS
исполняется на быстром или полном пути. Второй тест проверяет
точные границы допуска MULPS, выход за каждую из них и оба выхода
в разных элементах вектора с сохранением PE предыдущего умножения.

Прошли `cargo fmt --all -- --check`, `python3 tools/check_layout.py`
и `cargo check --workspace --locked --offline --all-targets`
со стандартными параметрами и с `--no-default-features`.
В `od-machine` с `CARGO_PROFILE_TEST_DEBUG=0` по фильтрам
`turbo::`, `page_walk::` и `physical_memory::` прошли по 844 теста
с `--features turbo-frame-pointer` и `--no-default-features`, по 18
пропущены. Все 31 920 наблюдений сверены с исходными журналами.
Проверено наложение патчей B–F на A и восстановление генератора
по 64 обратным патчам с контрольными суммами.

## Воспроизведение

Из корня BG225 сохраните [стенд](data/geekbench-bg225-probe.rs.txt),
[сценарий](data/geekbench-bg225-control.py.txt), [скрипт подсчёта](data/geekbench-bg218-sites.py.txt)
и патчи к базе `8d08767` для вариантов [B](data/geekbench-bg225-b.patch), [C](data/geekbench-bg225-c.patch), [D](data/geekbench-bg225-d.patch), [E](data/geekbench-bg225-e.patch), [F](data/geekbench-bg225-jit.patch).

```sh
set -eu
lab=$(mktemp -d /tmp/bg225.XXXXXXXX)
export lab
data=docs/reports/data
cp "$data/geekbench-bg225-probe.rs.txt" "$lab/probe.rs"
cp "$data/geekbench-bg225-control.py.txt" "$lab/control.py"
cp "$data/geekbench-bg218-sites.py.txt" "$lab/sites.py"
cp "$data/geekbench-bg225-b.patch" "$lab/b.patch"
cp "$data/geekbench-bg225-c.patch" "$lab/c.patch"
cp "$data/geekbench-bg225-d.patch" "$lab/d.patch"
cp "$data/geekbench-bg225-e.patch" "$lab/e.patch"
cp "$data/geekbench-bg225-jit.patch" "$lab/jit.patch"
echo "$lab"
```

В отдельной чистой копии `8d08767` из корня выполните сборку с тем
же `lab`. Все варианты используют один и тот же стенд.

```sh
set -eu
src=crates/od-machine/src/turbo
cp "$src/tests.rs" "$lab/tests-main.rs"
printf '\n' >> "$src/tests.rs"
cat "$lab/probe.rs" >> "$src/tests.rs"
cp "$src/jit.rs" "$lab/jit-A.rs"
for arm in A B C D E F; do
    cp "$lab/jit-A.rs" "$src/jit.rs"
    case "$arm" in
        B) git apply "$lab/b.patch" ;;
        C) git apply "$lab/c.patch" ;;
        D) git apply "$lab/d.patch" ;;
        E) git apply "$lab/e.patch" ;;
        F) git apply "$lab/jit.patch" ;;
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
`c` — семь дополнительных программ. В [данных](data/geekbench-bg225.json)
порядок элементов массивов задаёт `order`. Значения, одинаковые
для всех процессов в серии, записаны один раз.

```sh
set -eu
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ABBABAABBAABABBA p1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ABBABAAB r1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ABBABAAB c1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel BAABABBAABBABAAB p2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed BAABABBA r2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls BAABABBA c2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ABBABAABBAABABBABAABABBAABBABAAB p3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ABBABAABBAABABBABAABABBAABBABAAB r3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ABBABAABBAABABBA c3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ACCACAACCAACACCA p1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ACCACAAC r1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ACCACAAC c1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel CAACACCAACCACAAC p2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed CAACACCA r2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls CAACACCA c2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ACCACAACCAACACCACAACACCAACCACAAC p3C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ACCACAACCAACACCACAACACCAACCACAAC r3C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ACCACAACCAACACCA c3C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ADDADAADDAADADDA p1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ADDADAAD r1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ADDADAAD c1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel DAADADDAADDADAAD p2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed DAADADDA r2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls DAADADDA c2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ADDADAADDAADADDADAADADDAADDADAAD p3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ADDADAADDAADADDADAADADDAADDADAAD r3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ADDADAADDAADADDA c3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AEEAEAAEEAAEAEEA p1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AEEAEAAE r1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls AEEAEAAE c1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel EAAEAEEAAEEAEAAE p2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed EAAEAEEA r2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls EAAEAEEA c2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AEEAEAAEEAAEAEEAEAAEAEEAAEEAEAAE p3E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AEEAEAAEEAAEAEEAEAAEAEEAAEEAEAAE r3E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls AEEAEAAEEAAEAEEA c3E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AFFAFAAFFAAFAFFA p1F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AFFAFAAF r1F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls AFFAFAAF c1F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel FAAFAFFAAFFAFAAF p2F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed FAAFAFFA r2F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls FAAFAFFA c2F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AFFAFAAFFAAFAFFAFAAFAFFAAFFAFAAF p3F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AFFAFAAFFAAFAFFAFAAFAFFAAFFAFAAF r3F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls AFFAFAAFFAAFAFFA c3F"
```
