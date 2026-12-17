# Влияние двух изменений MOVD на прогретый JIT, 17 декабря 2026

## BG133. Вывод

Вместе сохранение XMM и повторное использование проверки допуска
сократили медиану времени четырёх прогретых проходов на **17,07%
в Relaxed и 10,36% в TSO**. Все 16 сравнений A→B выиграны.
Это один короткий цикл SSE2 на одном потоке. Ускорение Debian
и Geekbench из замера не следует.

У A→M в Relaxed при обратном порядке два проигрыша из четырёх,
изменение медианы +1,58%. В сумме 6/8 побед при требовании 7/8.
В TSO этот вариант прошёл. У M→B в обоих режимах выигрыш менее 5%.
Таким образом, ни для одной правки в отдельности оснований для
переноса нет. В BG134 проверить как диагностику, виден ли хотя бы
суммарный эффект в гостевой Debian. Условия отбора
отдельных изменений остаются в силе.

## Измерения

В каждой строке A и B в названиях порядков означают соответственно
первый и второй варианты данной пары. Сравниваются соседние запуски
внутри группы. В скобках число побед кандидата. Нужно сокращение
медианы минимум на 5% при максимум одном проигрыше отдельно для
каждого порядка и для объединённых данных в обеих моделях памяти.

| Пара | Память | Две ABBA | Две BAAB | Вместе |
|---|---|---:|---:|---:|
| A→M | Relaxed | −10,57% (4/4) | +1,58% (2/4) | −10,55% (6/8) |
| A→M | TSO | −16,72% (4/4) | −6,94% (4/4) | −8,00% (8/8) |
| M→B | Relaxed | −3,42% (3/4) | −4,08% (4/4) | −3,47% (7/8) |
| M→B | TSO | −2,13% (4/4) | −3,03% (4/4) | −2,97% (8/8) |
| A→B | Relaxed | −15,70% (4/4) | −17,79% (4/4) | −17,07% (8/8) |
| A→B | TSO | −18,21% (4/4) | −10,02% (4/4) | −10,36% (8/8) |

Время в мс. Холодный проход показан отдельно, прогретые приведены
суммой на процесс. Медианы по восьми процессам для каждого варианта
внутри сравнения. Диапазон включает все результаты. Для одного
и того же варианта в разных сравнениях запуски разные.

| Пара | Память | Вариант | Холодный | Прогретые | Диапазон прогретых | Слов ARM64 | Проверок XMM |
|---|---|---|---:|---:|---:|---:|---:|
| A→M | Relaxed | A | 65,028 | 258,905 | 257,351–265,974 | 360 | 4 |
| A→M | Relaxed | M | 58,006 | 231,583 | 229,308–296,149 | 380 | 4 |
| A→M | TSO | A | 68,648 | 277,691 | 272,586–330,566 | 396 | 4 |
| A→M | TSO | M | 63,942 | 255,489 | 254,528–284,844 | 416 | 4 |
| M→B | Relaxed | M | 57,915 | 231,527 | 228,870–239,669 | 380 | 4 |
| M→B | Relaxed | B | 55,886 | 223,482 | 216,882–257,002 | 372 | 1 |
| M→B | TSO | M | 63,609 | 255,204 | 254,559–257,973 | 416 | 4 |
| M→B | TSO | B | 61,546 | 247,614 | 245,852–256,603 | 408 | 1 |
| A→B | Relaxed | A | 66,106 | 264,533 | 254,787–347,635 | 360 | 4 |
| A→B | Relaxed | B | 54,948 | 219,389 | 217,906–223,091 | 372 | 1 |
| A→B | TSO | A | 68,527 | 274,528 | 272,075–330,654 | 396 | 4 |
| A→B | TSO | B | 61,504 | 246,100 | 245,953–246,580 | 408 | 1 |

Итоговый блок B длиннее A на 12 слов ARM64 (48 байт).
Пиковое потребление памяти не измерялось. На старте fseventsd
занимал 185,2% одного ядра, в ходе серии наблюдалось 196,0%.
Причина разброса времени не установлена. Ничего не исключалось.
Замер 08:07:01–08:07:38 UTC, без одновременных сборок и других
наших тестов.

## Сборки и семантика

A — замороженное дерево D из [BG125](GEEKBENCH_BACKGROUND_BG125_2026-12-17.md)
с исправлениями BG117. В основу входит незакоммиченная работа
на момент подготовки снимка. Чистый HEAD не эквивалентен A.
M добавляет [патч BG85](data/geekbench-bg85-production.patch).
При попадании в TLB для legacy MOVD xmm,m32 остаются живы
регистры XMM. При промахе перед вызовом помощника записываются
изменённые XMM, после вызова восстанавливаются резидентные
регистры до обработки исхода. B добавляет к M
[патч BG87](data/geekbench-bg87-production.patch) с пропуском
повторной проверки допуска при уже живых XMM внутри блока.

Для тестирования B последовательно применить
[тесты BG85](data/geekbench-bg85-tests.patch),
[тесты BG87](data/geekbench-bg87-tests.patch) и
[дополнение](data/geekbench-bg133-extra.patch).
Прошли 39 отобранных тестов, без пропусков. В том числе промахи
и попадания, пересечение страниц, исключения, закрытый допуск,
повреждение временных регистров при вызове помощника и проверки
BG117. В дополнении FXSAVE видит изменённый XMM после MOVD
в обеих моделях при одном общем шаге. Также проверены успешный
и аварийный исходы атомарного XCHG после MOVD в TSO.
Sol проверил состав сборок, сценарий замера и усиленный тест.

Для стенда в три отдельные копии A, M, B применить только
[цикл BG62](data/geekbench-bg62-fixture.patch) поверх соответствующего
кода машины. Четыре цепочки из профиля Object Detection, 31 инструкция
за итерацию. В каждом проходе 16 млн итераций, 496 млн инструкций
JIT и один общий шаг. Во всех 480 проходах проверены результат
по полосам, MXCSR, объём работы, размер кода и число проверок.
Внутри процесса сверены отпечатки кода, компиляция есть только
в первом проходе. Форматирование проверено для всех вариантов.

## Воспроизведение

Apple M3 Max, 36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0.
Release с fat LTO и codegen-units=1. Из корня проекта в новом
каталоге Q подготовить check и lab-A, lab-M, lab-B как выше.
Сохранить [driver.py](data/geekbench-bg133-driver.py.txt) в Q.
Он использует [BG35](data/geekbench-bg35-driver.py.txt)
и [BG30](data/geekbench-bg30-series.py.txt). При исходном nice 0
выполнить в zsh, подставив для test-A, test-M, test-B соответствующие
исполняемые файлы od_machine из вывода Cargo.

```sh
set -eo pipefail
Q=/private/tmp/od-iret-1214/bg133-build
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 cargo test --manifest-path "$Q/check/Cargo.toml" --target-dir "$Q/check-target" --locked --offline -j2 -p od-machine --lib -- turbo::tests::sse turbo::tests::bg85_movd turbo::tests::bg87_movd turbo::tests::movd_ turbo::tests::dirty_xmm xmm_dirty_home_is_spilled_before_atomic_tlb_retry turbo::tests::every_budget_inside_a_block_with_sse_parts turbo::tests::accesses_to_a_non_ram_region turbo::tests::vex_movd turbo::tests::random_sequences_without_an_interrupt_hook turbo::tests::top_canonical_crossing_accesses --test-threads=2
for a in A M B; do
  cargo test --manifest-path "$Q/lab-$a/Cargo.toml" --target-dir "$Q/target-$a" --locked --offline --release -p od-machine --lib --no-run -j2 --message-format=json > "$Q/$a-build.jsonl"
  python3 - "$Q" "$a" <<'PY'
import sys, json, subprocess
from pathlib import Path
q = Path(sys.argv[1])
arm = sys.argv[2]
rows = map(json.loads, (q / f"{arm}-build.jsonl").open())
exe, = [x["executable"] for x in rows if x.get("executable") and x["target"]["name"] == "od_machine"]
subprocess.run(["cp", "-c", exe, q / f"test-{arm}"], check=True)
PY
done
for pair in AM MB AB; do
  a=$(sha256sum "$Q/test-${pair[1]}" | cut -d' ' -f1)
  b=$(sha256sum "$Q/test-${pair[2]}" | cut -d' ' -f1)
  sudo -n nice -n -5 su senya -c "env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya PYTHONDONTWRITEBYTECODE=1 /opt/homebrew/bin/python3 -B $Q/driver.py $pair --base-sha $a --candidate-sha $b"
  python3 -B "$Q/driver.py" "$pair" --base-sha "$a" --candidate-sha "$b" --audit
done
```

Сверены 96 разных PID, UID/EUID 501, nice −5, SHA-256 до и после
исполнения и совпадение бинарников между сравнениями.
[Временные границы](data/geekbench-bg133-order.txt) измерялись
по монотонным часам до запуска драйвера и после аудита каждой
пары. Отдельных отметок начала каждого процесса в архиве нет.
Проверенные данные [A→M](data/geekbench-bg133-am-audit.json),
[M→B](data/geekbench-bg133-mb-audit.json),
[A→B](data/geekbench-bg133-ab-audit.json).
