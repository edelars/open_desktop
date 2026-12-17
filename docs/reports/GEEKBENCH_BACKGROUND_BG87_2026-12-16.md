# Повторная проверка XMM при загрузке MOVD, 16 декабря 2026

## BG87. Решение

На четырёх цепочках SSE2 удаление трёх проверок XMM сократило
прогретое время на **4,27% в Relaxed и 3,43% в TSO** относительно
BG85. Выиграны 16 из 16 соседних пар. Диапазоны разделены в каждом
режиме. Ни одно из шести сравнений не достигло заданного порога 5%.
Вариант остаётся в лаборатории. Объединённого сравнения с машиной
до BG85, загрузок Debian и замеров Geekbench для BG87 не проводили.

| Память | Вариант | Холодный, мс | Прогретые, мс | Диапазон прогретых, мс | Слов ARM64 | Проверок |
|---|---|---:|---:|---:|---:|---:|
| Relaxed | A | 57,944 | 230,479 | 229,229–297,088 | 380 | 4 |
| Relaxed | B | 55,525 | 220,638 | 219,162–223,081 | 372 | 1 |
| TSO | A | 63,998 | 256,220 | 255,819–285,913 | 416 | 4 |
| TSO | B | 61,809 | 247,424 | 247,139–248,883 | 408 | 1 |

В [аудите](data/geekbench-bg87-audit.json) 32 процесса, 160 проходов.
В таблице медиана первого прохода и медиана суммы четырёх прогретых
по восьми процессам на вариант и режим. Длинные запуски A включены.
По двум ABBA и двум BAAB прогретое время изменилось на −4,82%
и −4,21% в Relaxed, на −3,47% и −3,46% в TSO соответственно.
Общие холодные медианы снизились на 4,17% и 3,42%. Размер кода
обоих режимов уменьшился на восемь слов ARM64, или 32 байта.

## Что проверяли

В обеих сборках применён [BG85](GEEKBENCH_BACKGROUND_BG85_2026-12-16.md).
Отличие B ограничено [эмиссией MOVD xmm,m32](data/geekbench-bg87-production.patch).
На прямом участке при наличии живого XMM уже пройдена проверка
доступа к регистрам. Ветка загрузки не использует переданный
проверкой указатель x16. На первом обращении проверка сохраняется.
Новый вход начинает с пустого набора живых регистров. Обработка
промаха TLB и исключения остаётся прежней.

Набор проверок BG85 дополнен [двумя тестами](data/geekbench-bg87-tests.patch).
Первый считает пары LDR и CBZ при разных формах инструкции. Для
MOVD из памяти после регистровой операции остаётся одна проверка
на блок. Для MOVQ из памяти и MOVD из регистра сохраняются две.
Второй тест сравнивает закрытый вход при CR0.TS с общим шагом
в обоих режимах памяти. Вместе прошли 36 тестов без пропусков,
включая порчу временных регистров помощником и пересечение
страницы. Sol проверил границы изменения, тесты и драйвер до серии.

## Воспроизведение

Apple M3 Max, 36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0, release,
fat LTO, codegen-units=1. Серия и аудит 17 декабря 02:00:19–02:00:32
UTC. Перед запуском fseventsd занимал 98,2% одного ядра.
Проверены PID, UID и EUID 501, nice −5 и SHA-256 в каждом запуске.

Взять test-candidate BG85 как test-base. Для измерения B применить
патч генератора BG87 к копии bg85-build/B с неизменным тестом
[BG62](GEEKBENCH_BACKGROUND_BG62_2026-12-16.md). Для проверки
в каталоге check к копии bg59-build/B применить оба патча генератора
в порядке BG85, BG87 и затем оба тестовых патча в том же порядке.
Архивные патчи проверены сравнением деревьев. Из корня проекта при исходном nice 0,
с [драйвером](data/geekbench-bg87-driver87.py.txt) как driver87.py в Q
выполнить

```sh
set -e
Q=/private/tmp/od-iret-1214/bg87-build
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 cargo test --manifest-path "$Q/check/Cargo.toml" --target-dir "$Q/check-target" --locked --offline -j2 -p od-machine --lib -- turbo::tests::sse turbo::tests::bg85_movd turbo::tests::bg87_movd turbo::tests::dirty_xmm turbo::tests::every_budget_inside_a_block_with_sse_parts turbo::tests::accesses_to_a_non_ram_region turbo::tests::vex_movd turbo::tests::random_sequences_without_an_interrupt_hook turbo::tests::top_canonical_crossing_accesses --test-threads=2
cargo test --manifest-path "$Q/B/Cargo.toml" --target-dir "$Q/target-B" --locked --offline --release -p od-machine --lib --no-run -j2 --message-format=json > "$Q/B-build.jsonl"
```

Сохранить исполняемый файл od_machine из B-build.jsonl как
test-candidate, измерительный BG85 B как test-base. Затем выполнить

```sh
A=$(sha256sum "$Q/test-base" | cut -d' ' -f1)
B=$(sha256sum "$Q/test-candidate" | cut -d' ' -f1)
sudo -n nice -n -5 su senya -c "env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya python3 -B $Q/driver87.py --base-sha $A --candidate-sha $B"
python3 -B "$Q/driver87.py" --base-sha "$A" --candidate-sha "$B" --audit
```

Драйвер сверяет независимые результаты для 16 полос, 496 млн
нативных инструкций на проход, один общий шаг HLT, MXCSR 0x1f80,
отсутствие повторных компиляций и одинаковый код после прогрева.
Объём генерируемого кода в каждом режиме отражён в таблице.
Пиковое потребление памяти процесса не измерялось.
