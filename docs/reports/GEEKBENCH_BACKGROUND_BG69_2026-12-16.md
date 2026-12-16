# Повторные запросы стабильности источника IRQ, 16 декабря 2026

## BG69. Решение

Вариант отклонён. В трёх из четырёх пар P последний процесс
завершился позже. В обоих порядках медиана P выросла, вместе
на 3,03%. Эффективность по отношению S/P изменилась на +0,14
и −0,92 п. п. по порядкам, вместе на −0,39 п. п. Цели снизить
время P минимум на 5% и повысить S/P на 3 п. п. не достигнуты.
Серия остановлена до FP-контроля и повторного профиля. Изменение
осталось в изолированной сборке.

Медианы в мс от warm-start до последней D. S — один процесс
на CPU0, P — по процессу на каждом из четырёх vCPU.

| Порядок | S A | S B | Δ S | P A | P B | Δ P | S/P A | S/P B |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| ABBA | 405,363 | 414,014 | +2,13% | 1084,778 | 1103,845 | +1,76% | 37,37% | 37,51% |
| BAAB | 406,586 | 416,340 | +2,40% | 1052,788 | 1104,255 | +4,89% | 38,62% | 37,70% |
| Вместе | 406,084 | 414,014 | +1,95% | 1071,831 | 1104,255 | +3,03% | 37,89% | 37,49% |

В S диапазоны 401,962–409,767 и 400,505–432,176 мс, в P
1038,088–1093,382 и 1068,999–1138,692 мс. В соседних парах P
разности B−A составили −7,175, +45,310, +29,614 и +73,320 мс.
Медиана до первой D в P выросла с 883,240 до 921,768 мс.
Причину различия по этим временам установить нельзя.

## Гипотеза и ограничения

В [профиле BG67](GEEKBENCH_BACKGROUND_BG67_2026-12-16.md)
329 отсчётов на CPU0 относятся к мьютексам с ближайшим кадром
ScopedBoardSource::stable_between_device_accesses.
В [прототипе](data/geekbench-bg69-production.patch) адаптер
в пределах одного вызова dispatch запоминал только первый ответ
false. Положительный ответ каждый раз проверялся заново.
Если источник становился стабильным после false, опрос продолжался
до конца этого вызова. Опрос вектора, подтверждение доставки,
публикация срока и работа с таймерами остались прежними.
Данные не показывают, сколько захватов удалось устранить.
Основной источник ожиданий при публикации срока остаётся
предметом [ISSUE-876](../KNOWN_ISSUES.md#issue-876).

## Воспроизведение

Стенд [BG64](GEEKBENCH_BACKGROUND_BG64_2026-12-16.md),
Apple M3 Max, 36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0,
release fat LTO, codegen-units=1. A — runner B из BG64,
B — копия его рабочего исходного дерева bg59-build/B с
production.patch. Для отдельной проверки добавить поверх
него [tests.patch](data/geekbench-bg69-tests.patch). Применять
через git apply. Архивные патчи проверены по конечным файлам.
Обе дельты прошли независимое ревью. Проверено форматирование
parallel_run.rs. В отдельной копии с CARGO_INCREMENTAL=0 и
CARGO_PROFILE_TEST_DEBUG=0 прошли 73 теста parallel_run, 8
пропущены. Направленный тест проверяет переходы true → false → true,
обновление запроса при следующем вызове и актуальность вектора и срока.

```sh
set -e
L=/private/tmp/od-iret-1214
B="$L/bg69-build"
cargo test --manifest-path "$B/check/Cargo.toml" --target-dir "$B/check-target" --locked --offline -j2 -p od-machine --lib parallel_run:: -- --test-threads=2
cargo build --manifest-path "$B/B/Cargo.toml" --target-dir "$B/target" --locked --offline --release -p od-runner --features s8-20-nvme-fixture -j2
cp -c "$B/target/release/od-runner" "$B/runner-B"
```

В bg69-lab взять из BG64 scale-template.py и в longpages
и longonepage только init.c и prepare.py. На верхнем уровне
использовать [prepare.py](data/geekbench-bg69-prepare.py.txt)
и [analyze.py](data/geekbench-bg69-analyze.py.txt) с проверенными
SHA-256 сборок. При пересборке указать фактические хеши в обоих
скриптах. Из корня проекта с исходным nice 0 выполнить

```sh
set -e
Q=/private/tmp/od-iret-1214/bg69-lab
PYTHONDONTWRITEBYTECODE=1 python3 "$Q/prepare.py"
sudo -n nice -n -5 su senya -c "env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya PYTHONDONTWRITEBYTECODE=1 /bin/sh $Q/series.sh"
python3 -B "$Q/analyze.py" "$Q" --out "$Q/../bg69-snapshots.json"
```

16 загрузок Debian с аудитом 23:21:56–23:23:01 UTC. Перед запуском
fseventsd занимал 85,8% одного ядра. Везде проверены UID 501,
nice −5, гостевые результаты и пороги CPL3. Оба гостевых ELF
совпали с BG64. Unified, 4 vCPU, 2 ГиБ, квант 65 536,
бюджет 20 млрд. Сохранены [хеши](data/geekbench-bg69-setup.sha256),
[входы](data/geekbench-bg69-input-manifest.json) и
[16 точек](data/geekbench-bg69-snapshots.json). Для пересчёта
таблицы передать анализатору файл точек вместо каталога.
