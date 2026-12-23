# BG222. Арифметика SSE с операндом [rax] в Turbo JIT

23 декабря 2026 года. Вариант B принят для 24 уже декодируемых форм.
В прогретых циклах с операндом `[rax]` медиана изменения времени
составила −97,48% в Parallel TSO и −97,58% в Interleaved Relaxed.
Вариант с `[rbx]` уже исполнялся в Turbo. Размер сгенерированного кода
у `[rax]` вырос до размера соответствующего цикла с `[rbx]`.
Изменение общего времени Debian или балла Geekbench не измерено.

## Почему появлялся общий шаг

У `0f 59 00` (`MULPS xmm0,[rax]`) декодер возвращает
`MulpsMemoryRax`. У `0f 59 03` с тем же адресом в RBX получается
общая операция `SseFpArith`. В базе A (`d97a693`) Turbo обрабатывал
второй вариант, а в первом разрывал блок и передавал арифметику
интерпретатору. На 32 гостевых блоках с `[rax]` наблюдались
64 скомпилированных блока и 32 общих шага. После прогрева на
4 096 итерациях оставалось 4 096 общих шагов.

В B [исполнитель ISA](data/geekbench-bg222-isa.patch)
и [генератор Turbo](data/geekbench-bg222-jit.patch) используют одну
функцию `sse_fp_arith_from_narrow`. Из генератора убрана отдельная
таблица соответствия регистровых форм. Интерпретатор по-прежнему
сам проверяет профиль. Turbo пропускает в прежние шаблоны ADD, SUB,
MUL, MIN, MAX и SQRT четырёх видов PS, SS, PD и SD. Проверки сегмента,
размера адреса, доступности SSE, режима MXCSR и исключений памяти
сохранены. Для DIV остались только прежние `DivpsRegister` и
`DivssRegister`. Гостевые инструкции и шаблоны ARM64 не добавлялись.

Ревью первого прототипа выявило ошибочный допуск ADDSUB, HADD и HSUB
к генератору без шаблона. В B восстановлен явный список допустимых
операций. Измерения отбракованного прототипа исключены.

## Сравнение на одном движке

Apple M3 Max, 36 ГиБ, macOS 26.7.4 arm64, rustc 1.99.0. Для стенда
использована сборка release с `turbo-frame-pointer`, без LTO,
с 32 блоками генерации кода. В [данных](data/geekbench-bg222.json)
сохранены версии исходников и исполняемых файлов по SHA-256, параметры
процессов и времена в наносекундах. У всех 144 измеренных процессов
проверены UID 501 и nice −5. В трёх сериях собрано 5 600 наблюдений.

Один TurboEngine обходит кольцо из 32 блоков с шагом 64 байта.
В блоке `MOVAPS xmm0,xmm2`, арифметика с `[rax]` или `[rbx]` и JMP.
В XMM2 лежит 8, в памяти 4, MXCSR равен `0x1f80`.
Время первого обхода включает трансляцию и выполнение. После четырёх
дополнительных обходов измерены ещё 4 096 итераций, без новых
компиляций. В Parallel TSO передан указатель на нулевой флаг остановки.
В Interleaved Relaxed указателя нет. В обоих режимах работают
по одному движку и одному потоку исполнения гостя.

Каждая пара соседних запусков содержит A и B. Между парами меняются
порядок операций и первый базовый регистр. Для каждого случая вычислено
отношение медиан B/A минус единица, затем медиана этих изменений по
24 случаям. В столбцах побед учитывается строго меньшее время B.

| Режим и адрес | Первый проход | Победы | После прогрева | Победы |
|---|---:|---:|---:|---:|
| TSO `[rax]` | −37,93% | 768/768 | −97,48% | 768/768 |
| Relaxed `[rax]` | −37,42% | 575/576 | −97,58% | 576/576 |
| TSO `[rbx]` | −0,75% | 468/768 | +0,01% | 331/768 |
| Relaxed `[rbx]` | −0,77% | 368/576 | ≈0,00% | 287/576 |

У всех 24 форм с `[rax]` в B компилируются 32 блока, общих шагов нет
в обоих проходах. Все 12 288 гостевых инструкций прогретого прохода
выполняются в Turbo. Снижение прогретого времени по отдельным формам
составило 96,46–98,23% в TSO и 97,07–98,53% в Relaxed.

| MULPS `xmm0,[rax]` | Первый обход, мкс | Прогретая итерация, нс | Арена, байт |
|---|---:|---:|---:|
| TSO | 86,959 → 58,667 | 597,936 → 11,159 | 6 624 → 26 624 |
| Relaxed | 88,562 → 58,938 | 599,691 → 9,043 | 4 592 → 25 600 |

## Ограничения

Арене теперь требуется место для арифметики и проверок памяти.
Для 32 блоков с `[rax]` в TSO вместо 6 624 байт занято
20 960–27 136 байт. В Relaxed вместо 4 592 байт занято
19 952–26 112 байт. Размеры циклов с `[rbx]` не изменились.
По [методике подсчёта символов](data/geekbench-bg218-sites.py.txt)
сумма длин 266 интервалов генератора в тестовой сборке хоста
изменилась с 498 976 до 499 168 байт, секция `__TEXT,__text`
с 24 939 452 до 24 956 732 байт. На длину влияют расположение
символов и выравнивание.

В контроле `[rbx]` максимальный рост прогретого времени у SUBPD
в TSO составил 1,26% (20,162 → 20,416 нс, выиграны 12 из 32 пар).
В первом проходе MINPS в Relaxed прибавил 3,44% (56,291 → 58,229 мкс,
12 из 24 пар). В обоих случаях знак повторился во всех трёх сериях.
Причина не установлена. Влияние на вытеснение блоков в большой
программе с разными адресами остаётся открытым
([ISSUE-877](../KNOWN_ISSUES.md#issue-877)).

На семи контрольных программах (две строки Background с SSE,
VEX256, два варианта CVTSI, HDR и Object Remover) изменение медиан
составило −0,43…+0,10% в первом проходе и −0,11…+0,29% после
прогрева. Выиграны 53 и 47 из 112 пар соответственно. Измеримого
общего ускорения этих программ не установлено. Каждый контроль
запускается отдельно, без предварительного заполнения арены кольцом.

<a id="debian-4vcpu"></a>
## Debian с четырьмя vCPU

23 декабря 2026 года на исходной версии A (`d97a693`) выполнен один
прогон Geekbench 6.3.0 CPU. В [журнале маркеров](data/geekbench-bg222-debian.json)
есть все 16 секций Single-Core и 16 секций Multi-Core, затем попытка
отправки результата. DNS в госте не разрешил имя `browser.geekbench.com`.
Geekbench вернул 255, обёртка вернула 1, в сводке `benchmark_completed=false`.
Баллов и ссылки на результат нет. ВМ штатно выключилась,
`od-runner` вернул 0 после 5 809 091 687 956 гостевых инструкций.
Сбой завершения из [ISSUE-887](../KNOWN_ISSUES.md#issue-887-geekbench)
в этом запуске не повторился.

Время на хосте от запуска раннера до завершения составило 5 448,141 с.
От первого маркера Single-Core до Multi-Core прошло 3 588,187 с,
от Multi-Core до выгрузки 1 847,472 с. Маркеры COM1 наблюдались
с шагом около 0,5 с. Интервалы от `Running` до следующего маркера
включают паузы между тестами. Наибольшие суммарные интервалы
по двум частям приведены в секундах.

| Нагрузка | Single-Core | Multi-Core | Сумма |
|---|---:|---:|---:|
| Object Remover | 519,052 | 292,656 | 811,708 |
| Structure from Motion | 604,034 | 178,042 | 782,076 |
| HDR | 574,485 | 169,535 | 744,020 |

Раннер собран с `--release --features s8-20-nvme-fixture`,
с включённым по умолчанию `turbo-frame-pointer`, LTO fat и одним блоком генерации кода.
ВМ стартовала через firmware,
с 4096 МиБ RAM, Parallel TSO, квантом 65 536 и лимитом 12 трлн
гостевых инструкций. Фактический nice процесса раннера −5.
Для повтора с подготовленными локальными образами из корня
`d97a693` задайте новый пустой каталог вывода.

```sh
cargo build --release --locked --offline -p od-runner --features s8-20-nvme-fixture
out=$(mktemp -d work/debian-bench/runs/bg221-repeat.XXXXXXXX)
sudo -n nice -n -5 su "$(id -un)" -c "OD_WINDOWS_2P_QUANTUM=65536 python3 -B -u tools/bench/debian_bench.py --runner $PWD/target/release/od-runner --artifacts-dir work/debian-bench/out-geekbench-pc-snapshot --mode geekbench --path firmware --vcpus 4 --ram-mib 4096 --budget 12000000000000 --com1-live --out-dir $PWD/$out"
```

В отдельном терминале проверьте UID и nice раннера через
`ps -p PID -o pid=,uid=,nice=,command=`. Для записи интервалов
фиксируйте монотонное время новых строк `com1-live.txt` каждые 0,5 с.
Этот запуск предшествовал исправлению BG222. Трассировки гостевых
адресов не было. Частота именно этих кодировок в Debian неизвестна.

## Проверка корректности

В `od-machine` добавлены три теста. Первый сравнивает с общим шагом
24 кодировки и четыре формы DIV с `[rax]` при MXCSR `0x1f80`
и `0x9f80` в обоих порядках памяти. Проверяются результат, состояние
XMM, флаги и счётчики исполнения. Второй проверяет точные счётчики
#GP и #PF при невыровненном и отсутствующем операнде MULPS.
Третий проверяет отказ от генерации ADDSUB, HADD, HSUB и DIVPD/SD
на регистрах и в памяти.

Прошли `cargo fmt --all -- --check`, `python3 tools/check_layout.py`
и `cargo check --workspace --locked --offline --all-targets`
со стандартными параметрами и с `--no-default-features`.
В `od-machine` с `CARGO_PROFILE_TEST_DEBUG=0` и фильтрами `turbo::`,
`page_walk::` и `physical_memory::` прошли по 838 тестов с
`--features turbo-frame-pointer` и `--no-default-features`,
по 18 тестов пропущены. Сверены все 5 600 наблюдений с журналами,
обе версии кода с патчами и 60 обратных патчей с контрольными суммами.

В полном `od-isa --lib` до отдельной правки тестов воспроизведены
семь известных падений [ISSUE-896](../KNOWN_ISSUES.md#issue-896)
при декодировании VEX RCP/RSQRT. Прошли 2 843 теста, один пропущен.
Правка касается ожиданий тестов и не меняет измеряемые сборки.

## Воспроизведение стенда

Из корня BG222 сохраните [стенд](data/geekbench-bg222-probe.rs.txt)
и [сценарий измерений](data/geekbench-bg222-control.py.txt).

```sh
set -eu
lab=$(mktemp -d /tmp/bg222.XXXXXXXX)
export lab
data=docs/reports/data
cp "$data/geekbench-bg222-probe.rs.txt" "$lab/probe.rs"
cp "$data/geekbench-bg222-control.py.txt" "$lab/control.py"
cp "$data/geekbench-bg218-sites.py.txt" "$lab/sites.py"
for name in jit isa; do
    cp "$data/geekbench-bg222-$name.patch" "$lab/$name.patch"
done
echo "$lab"
```

Из корня отдельной чистой копии `d97a693` с тем же `lab` соберите
варианты. Обоим добавляется один и тот же тест для измерений.

```sh
set -eu
src=crates/od-machine/src/turbo
cp "$src/tests.rs" "$lab/tests-main.rs"
cp "$src/jit.rs" "$lab/jit-A.rs"
cp crates/od-isa/src/execute.rs "$lab/isa-A.rs"
printf '\n' >> "$src/tests.rs"
cat "$lab/probe.rs" >> "$src/tests.rs"
for arm in A B; do
    if [ "$arm" = B ]; then
        git apply "$lab/jit.patch" "$lab/isa.patch"
    fi
    CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=32 \
        cargo test --release --locked --offline -p od-machine \
        --features turbo-frame-pointer --lib --no-run > "$lab/build-$arm.log" 2>&1
    cp "$(sed -n 's/.*Executable unittests .* (\(.*\))/\1/p' "$lab/build-$arm.log")" "$lab/test-$arm"
    python3 -B "$lab/sites.py" "$lab/test-$arm" > "$lab/sites-$arm.json"
done
git apply -R "$lab/jit.patch" "$lab/isa.patch"
cp "$lab/tests-main.rs" "$src/tests.rs"
```

В следующих командах `p` обозначает Parallel TSO, `r` — Interleaved
Relaxed, `c` — семь контрольных тестов. В каждом разделе JSON
`order` задаёт порядок вариантов для массивов времени и счётчиков.
Одинаковое во всех процессах значение сохранено один раз.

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
```
