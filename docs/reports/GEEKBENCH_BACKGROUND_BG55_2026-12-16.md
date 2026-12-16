# Повторный захват блокировки источника IRQ, 16 декабря 2026

## BG55. Решение

Ограниченные повторные попытки захвата **не переносим**.
В [профиле BG54](GEEKBENCH_BACKGROUND_BG54_2026-12-16.md)
выделялось ожидание внешней блокировки при публикации ближайшего
срока. Эксперимент меняет поведение до блокирующего захвата
в двух местах. Его результат не исключает издержек самой обработки
сроков или конкуренции за внутренние блокировки.

| Порядок | S, A → B, мс | Δ S | P, A → B, мс | Δ P | S/P, A → B |
|---|---:|---:|---:|---:|---:|
| ABBA | 764,334 → 769,970 | +0,74% | 937,580 → 915,753 | −2,33% | 81,52% → 84,08% |
| BAAB | 770,549 → 765,242 | −0,69% | 919,696 → 927,942 | +0,90% | 83,78% → 82,47% |
| Вместе | 767,904 → 765,242 | −0,35% | 925,847 → 915,753 | −1,09% | 82,94% → 83,56% |

Время от warm-start до последней D в COM1, медиана двух точек
на ячейку в каждом порядке. В S занят один vCPU, в P четыре
с одинаковым объёмом работы на каждый. Диапазоны времени P
пересеклись, у A 915,584–947,274 мс, у B 909,943–945,941 мс.
В соседних парах P разность B−A составила −9,677, −33,977,
−5,641 и +22,132 мс. Ни порог сокращения времени P на 5%,
ни рост S/P на 3 п. п. не достигнуты. В обоих порядках изменение
S по модулю меньше 1%. Для [ISSUE-876](../KNOWN_ISSUES.md#issue-876)
следующий шаг — оценка затрат чтения времени под блокировками
платы и таймера.

| Показатель, общие медианы в мс | S, A → B | P, A → B |
|---|---:|---:|
| warm-start до первой D | 767,904 → 765,242 | 880,019 → 875,285 |
| start до PASS | 904,834 → 916,013 | 1 569,863 → 1 548,496 |
| CPU за всю загрузку | 4 157,258 → 4 167,009 | 8 287,780 → 8 231,289 |

Счётчик CPU — разность user + system из RUSAGE_CHILDREN, включая
проверку ps. Он включает загрузку ОС и не позволяет установить
расход CPU непосредственно на повторные попытки. По порядкам в P
изменение CPU составило −1,57% и +0,53%. Во всех P последним
завершился процесс на CPU 0. Серия из 16 запусков с 20:53:05
до 20:54:03 UTC. Перед ней fseventsd занимал 84,8% ядра.

## Сборки и воспроизведение

Вариант A — runner B из BG50, SHA-256
`030f566f0a81b2c98d607c28cb9a729ab947aa240db13d7a8eeb34d02cd93eca`.
В B в изолированной копии исходников этого runner
[изменён только parallel_run.rs](data/geekbench-bg55-candidate.patch).
SHA-256 B
`9d22fefe3a503dd4211f1d77bba063c1b8c33a6c0c704fa230adc394886a43da`.
В Worker::publish_parallel_deadline перед чтением срока платы
и в ScopedBoardSource::stable_between_device_accesses выполняются
одна попытка try_lock и при занятости ещё до восьми попыток
с spin_loop перед каждой. Затем обычный блокирующий захват.
Сохранены восстановление при отравленном мьютексе, все вызовы
и области владения. Независимое ревью подтвердило применимость
варианта для эксперимента. Проверка rustfmt и 72 теста
parallel_run прошли, 8 пропущены. Это проверка на исходниках
изолированной рабочей версии, в ней есть изменения вне HEAD.

Apple M3 Max, 36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0,
release с fat LTO и codegen-units=1. Стенд [BG52](GEEKBENCH_BACKGROUND_BG52_2026-12-16.md),
repeat с 8 петлями на процесс, Debian с тестовым initramfs,
4 vCPU, 2 ГиБ, unified, профиль runner `--guest windows`,
квант 65 536, бюджет 20 млрд. Настройки по умолчанию,
без профиля и снимков потоков. Порядок пар SP, PS, SP, PS,
PS, SP, PS, SP. В каждой паре один вариант из ABBA BAAB.
Все PID проверены на UID 501 и nice −5. Сверены входы,
объём работы по CPL3 и проверкам гостя, COM1, PASS и Shutdown.

Из корня проекта использовать bg50 и bg52-lab от BG52.
В новом bg55-build создать B из исходников bg48-build/B
и применить патч внутри B. В новом Q сохранить
[prepare.py](data/geekbench-bg55-prepare.py.txt) и
[analyze.py](data/geekbench-bg55-analyze.py.txt). При исходном
nice 0 выполнить команды.

```sh
set -e
L=/private/tmp/od-iret-1214
B="$L/bg55-build"
Q="$L/bg55-lab"
cargo build --manifest-path "$B/B/Cargo.toml" --target-dir "$B/target" --locked --offline --release -p od-runner --features s8-20-nvme-fixture -j2
cargo test --manifest-path "$B/B/Cargo.toml" --target-dir "$L/bg46-lab/target-C" --locked --offline -p od-machine --lib -j2 parallel_run:: -- --test-threads=2
cp -c "$B/target/release/od-runner" "$B/runner-B"
python3 -B "$Q/prepare.py" "$(sha256sum "$B/runner-B" | cut -d' ' -f1)"
sudo -n nice -n -5 su senya -c "env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya PYTHONDONTWRITEBYTECODE=1 /bin/sh $Q/series.sh"
python3 -B "$Q/analyze.py" "$Q" --out "$L/bg55-snapshots.json"
```

Для пересчёта передать analyze.py [архив](data/geekbench-bg55-snapshots.json)
вместо каталога, без --out. Полный аудит исходных журналов
выполняется при извлечении. Сохранены
[хеши скриптов](data/geekbench-bg55-setup.sha256) и
[манифест](data/geekbench-bg55-input-manifest.json).
