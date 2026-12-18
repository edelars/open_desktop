# Background SSE Packed32: протокол проверки FPSR, 2026-12-12

В legacy SSE Packed32 Add/Mul первая очистка host FPSR перед прямолинейным учётом операндов удалена: до обязательной второй очистки статус не читается и выходов нет. Изменение ограничено `fp_arith` для Add/Mul; сохранение и восстановление host FPCR/FPSR, вторая очистка, другие формы и VEX остаются прежними. Изменение принято по заранее установленным проверкам для измеренного равного по retired префикса Background. Обоснование выбора участка и ограничения выборки — [detail run](GEEKBENCH_BACKGROUND_PC_WALL180_2026-12-12.md#runtime-detail-первого-блока): 84 sampled позиции первой очистки не предсказывают величину выигрыша.

До измерений объявлен критерий остановки: после directed tests и независимого ревью выполнить репрезентативный SSE row-loop micro-screen, cold/warm, в порядке A/B/B/A, один обычный пользователь, nice −5, одинаковая гостевая работа и итоговое состояние. Если медианный warm выигрыш менее 5% либо не превышает разброс внутри вариантов — остановить проверку без VM. Порог 5% — практическое требование к выигрышу, не статистическая значимость.

Если micro-screen проходит, выполнить ограниченный VM A1/B1, бюджет `1174802168280`, профиль/PC-map/sample выключены, Object cap 600 с, Background cap 600 с, global 2400 с, nice −5. Первый baseline определяет фактический F; все проходы обязаны совпасть по F, LF Background, retired delta, всем LF, COM1 и нормализованному stdout. Если B1 быстрее менее чем на 5% или медленнее, остановить как неподтверждённый или недостаточный эффект. Иначе выполнить ровно B2/A2 и остановить без дополнительных повторов. Принять prototype можно лишь при положительном эффекте в обеих прямых парах, медианном выигрыше не менее 5%, разнице групповых медиан в секундах больше максимального внутреннего размаха, непересекающихся диапазонах и полной идентичности работы; иначе снять prototype и сохранить все данные. Измеряется только префикс Background LF → F, не весь раздел или Geekbench score.

## Synthetic screening

Release test fixture с собственным encoder и проверкой декодированных форм повторяет 16 групп по четыре MOVUPS, четыре MULPS, четыре ADDPS (один memory source) и одному MOVAPS store, затем два ADD, CMP и JNE — 212 гостевых инструкций на итерацию. Четыре входных массива не пересекаются с 16 выходными slots, коэффициенты и входы равны 1; каждый output проверяется независимо как `1 + 4*N`, сбрасывается перед warm. Это синтетический cache-warm row loop, а не полный Background.

При N=300000 все четыре запуска завершились успешно, UID 501/nice −5, `turbo_retired=63600003`, `instructions_executed=63600004`, cold compiled 8, warm compiled 0, один general step (HLT) в каждом и MXCSR `0x1f80`; cold/warm FP state, guest state и ожидаемые outputs проверены тестом. `fseventsd` до серии занимал около 90% ядра, тепловое состояние не контролировалось. Профилирование было выключено.

| Порядок | Вариант | Cold, мс | Warm, мс |
|---:|---|---:|---:|
| 1 | A baseline | 624,758084 | 600,327791 |
| 2 | B candidate | 514,812583 | 484,416791 |
| 3 | B candidate | 486,800041 | 484,915583 |
| 4 | A baseline | 602,527792 | 602,575667 |

Медианы cold 613,642938 → 500,806312 мс (−18,388%); warm 601,451729 → 484,666187 мс (−19,417%), внутренние warm размахи 2,247876 и 0,498792 мс. Предварительный micro gate пройден; VM выигрыш этими данными не установлен.

Test binary A `/private/tmp/od_sse_micro_baseline` SHA `c2a73e3e7769696fb2eaa6794d7ddf46db7016b03ec1b96db6cb01f404c9f3ee`; B `/private/tmp/od_sse_micro_candidate` SHA `a0bcfd9a6033e159b6c2c6814d0c2a4801ca372dc1519b23531ecd6c20ceed96`. Две последовательные release test build выполнены с одной фикстурой; [942-source manifests A](data/geekbench-background-sse-fpsr-micro-baseline-sources.sha256) SHA `4cf1e4e256d7e753e289cbe62a881905c818f69c888c9cad7dccf0bdc5b60c53` и [B](data/geekbench-background-sse-fpsr-micro-candidate-sources.sha256) SHA `d07ed8040bcde57d9a8dc2e2d4b0ff1e414147082aca0e5a458842a7ee4320a0` отличаются только `jit.rs`. Candidate JIT после временного baseline build восстановлен побайтно SHA `6e415abf2ae71761513b607b6c66b8e8a2a3af9cd2896f9fc76ff95957129801`.

Фактический запуск каждой позиции последовательно: `sudo -n nice -n -5 su senya -c 'unset OD_FPSR_MICRO_DIAG OD_TURBO_PC_MAP_OUT OD_TURBO_PC_DETAIL_RIP OD_BACKGROUND_PC_WALL_OFFSET; ps -o pid=,uid=,nice= -p $$; exec env OD_FPSR_MICRO_ITERS=300000 /private/tmp/od_sse_micro_VARIANT --exact turbo::tests::legacy_sse_background_row_microbench --ignored --nocapture'`, где `VARIANT` по порядку `baseline`, `candidate`, `candidate`, `baseline`. Перед `exec` сохранены PID/UID/nice. [Сводка](data/geekbench-background-sse-fpsr-micro-abba-summary.txt), raw [A1](data/geekbench-background-sse-fpsr-micro-a1.txt), [B1](data/geekbench-background-sse-fpsr-micro-b1.txt), [B2](data/geekbench-background-sse-fpsr-micro-b2.txt), [A2](data/geekbench-background-sse-fpsr-micro-a2.txt); независимый аудит Sol — PASS.

## Ограниченный Background LF → budget A/B/B/A

Четыре прохода завершились естественным `budget_exhausted`, runner exit 5; cap/next marker не сработал. Все четыре: completed Background LF offset 31389, retired 1162022968322, фактический F 1174802167105, delta 12779198783, одинаковые 465 пар LF offset/retired, COM1/live/console/stderr и нормализованный stdout. Это проверяет зафиксированные наблюдения, не всё содержимое гостевой памяти.

| Вариант/run | PID | LF → F, с | Wrapper wall, с | max RSS, байт |
|---|---:|---:|---:|---:|
| A1 `145441` | 91756 | 183,466370459 | 1339,005 | 4744216576 |
| B1 `151748` | 4354 | 168,619466584 | 1304,216 | 4743331840 |
| B2 `154030` | 17113 | 177,752766541 | 1306,182 | 4743905280 |
| A2 `160335` | 28682 | 184,306012209 | 1347,136 | 4744462336 |

Медианы A 183,886191334 с и B 173,186116563 с, изменение −5,818857%; прямые пары A1→B1 и A2→B2 дают −8,092439% и −3,555633%. Внутренние размахи A 0,839642 с и B 9,133300 с; разница медиан 10,700075 с больше обоих, диапазоны не пересекаются. Заранее установленные условия выполнены; независимый аудит четырёх проходов Sol — PASS. Ограничение — два значения на вариант, разброс B около 5,4% от меньшего значения, host `fseventsd` примерно 84–100% ядра и неконтролируемая температура; до B1 кратко наблюдался `corespotlightd` ~59%, при старте уже ниже 30%. Нельзя переносить результат на полную длительность Background, другие секции, SMP или Geekbench score.

Baseline release runner `/private/tmp/od_runner_background_pc_wall180` SHA `ae25a23e65d39ad7d110ef13ba21689aca154c48f00c9fb482503f85ff6ede78`; candidate `/private/tmp/od_runner_sse_fpsr_candidate` SHA `e88f5edd02e14430cdd3bb14bd88b0d945d93a63d305730734ef0c63ce86750f`. [Source manifest baseline](data/geekbench-background-sse-fpsr-vm-baseline-sources.sha256) SHA `751c7c70a32cbe653af8ade895e059cfbb7efadeed9f8e39df434e64c035c162`, [candidate](data/geekbench-background-sse-fpsr-vm-candidate-sources.sha256) SHA `d07ed8040bcde57d9a8dc2e2d4b0ff1e414147082aca0e5a458842a7ee4320a0`; отличаются `jit.rs` и `#[cfg(test)]` `tests.rs`, производственный diff — только FPSR hunk. Сборка candidate и проверка 942 записей до/после завершены до A1. Watcher SHA `3d5829edcff344fe2f13f359fcff02c6585523f10baf7d5f8967bfe9fc79345b`.

Каждый run запускался обычным `senya`, nice −5, с идентичными guest inputs и следующей командой, где `RUNNER` — указанный выше путь по порядку A/B/B/A:

```sh
sudo -n nice -n -5 su senya -c 'unset OD_FPSR_MICRO_DIAG OD_TURBO_PC_MAP_OUT OD_TURBO_PC_DETAIL_RIP OD_BACKGROUND_PC_TRIGGER OD_BACKGROUND_PC_DETAIL_TARGET OD_BACKGROUND_PC_WALL_OFFSET; OD_BACKGROUND_LF_CAP=600 OD_SECTION_RUNNER=RUNNER python3 tools/bench/debian_bench.py --runner tools/bench/background_lf_runner.py --vcpus 1 --mode geekbench --budget 1174802168280 --com1-live'
python3 tools/bench/com1_lf_interval.py RUN_DIR --runner-sha256 RUNNER_SHA --budget 1174802168280 --final-retired 1174802167105 --marker '  Running Background Blur'
```

Sealed LF, runner proof, observation и stdout сохранены для [A1](data/geekbench-background-sse-fpsr-vm-a1-com1-lf-manifest.json), [B1](data/geekbench-background-sse-fpsr-vm-b1-com1-lf-manifest.json), [B2](data/geekbench-background-sse-fpsr-vm-b2-com1-lf-manifest.json), [A2](data/geekbench-background-sse-fpsr-vm-a2-com1-lf-manifest.json); полные исходные runs остаются в `work/debian-bench/runs/`.

Проверки после измерений: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline`, Turbo lib suite (457 passed, 11 ignored), `tools/check_layout.py`, `git diff --check`, `graphify update .` — PASS. Directed host FP state, exception/fault, alias и emission tests прошли до измерений; независимое ревью production/test и аудит четырёх проходов Sol — PASS.
