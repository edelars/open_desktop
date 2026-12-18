# SSE Packed32: гипотеза быстрого учёта денормалов, 2026-12-12

Prototype ограничен legacy SSE Packed32 Add/Mul: integer masks денормальных lane обоих операндов объединяются до условной проверки NaN. Если денормалов нет, DE равен нулю; иначе NaN любой стороны подавляет DE только в той же lane. Общие gates, вторая очистка FPSR, host FP state, commit/replay и остальные операции сохраняют прежний контракт. Это гипотеза; [диагностика +450 с](GEEKBENCH_BACKGROUND_PC_WALL450_2026-12-12.md) не является замером выигрыша.

До любых измерений объявлен порядок: после directed tests и независимого Sol code review собрать A/B из одинакового test source, A — принятый JIT SHA `6e415abf2ae71761513b607b6c66b8e8a2a3af9cd2896f9fc76ff95957129801`, B — candidate, с побайтовой проверкой восстановления и source manifests. Нормальная row fixture измеряется warm в порядке A/B/B/A, N=300000, cold фиксируется отдельно; допускается дальнейшее исследование только при полном parity, выигрыше warm медианы не менее 5%, положительном эффекте обеих пар, разнице медиан больше размаха каждой группы и непересекающихся диапазонах. Иначе остановиться и не заявлять ускорение. Два значения на вариант и 5% — практический фильтр, не статистическая значимость.

Отдельно такой же row loop с subnormal input/output bits 1, коэффициентами 1.0 и N=30000 выполняется A/B/B/A; каждый output должен иметь bits `1+4*N`, MXCSR `0x1f82`, итоговые состояние и retired одинаковы, допущен только HLT general step. Warm регрессия медианы более 5% или нарушение parity останавливает prototype. В обоих измерениях обычный пользователь, nice −5, профиль и PC-map выключены; условия и raw фиксируются. Без отдельного решения эти synthetic результаты не разрешают VM benchmark и не доказывают ускорение Background.

## Результат synthetic screening

Обе серии A/B/B/A завершились с предусмотренным parity: UID 501/nice −5 проверены перед `exec`, cold compiled 8, warm compiled 0, единственный general step — HLT; выходные данные, guest FP state и счётчики проверены тестом. До серии `fseventsd` занимал около 87% ядра, температура не контролировалась. Normal N=300000: turbo retired 63600003, instructions executed 63600004, MXCSR `0x1f80`. Subnormal N=30000: 6360003/6360004, MXCSR `0x1f82`, каждый output bits 120001.

| Серия | Порядок | Cold, мс | Warm, мс |
|---|---|---:|---:|
| Normal | A1 | 514,934542 | 484,384500 |
| Normal | B1 | 513,812875 | 486,781625 |
| Normal | B2 | 485,975500 | 484,311416 |
| Normal | A2 | 484,892834 | 485,584167 |
| Subnormal | A1 | 54,981416 | 54,279042 |
| Subnormal | B1 | 55,059917 | 54,463083 |
| Subnormal | B2 | 55,112125 | 54,434375 |
| Subnormal | A2 | 57,557500 | 54,260083 |

Normal warm медианы A 484,984334 → B 485,546521 мс (+0,116% времени); пары разнонаправлены: +0,495% и −0,262%; внутренние warm размахи A/B 1,199667/2,470209 мс. Cold медианы 499,913688 → 499,894188 мс. Критерий warm выигрыша ≥5% не выполнен, VM-прогон не выполняется, prototype снят. Subnormal warm медианы 54,269563 → 54,448729 мс (+0,330%), cold 56,269458 → 55,086021 мс; warm регрессия меньше 5%, но два значения на вариант не доказывают отсутствия меньшего замедления. Положительный знак означает увеличение времени.

Release test binary A `/private/tmp/od_denorm_micro_baseline` SHA `0458ef11a51b4590fe9b40390fb7161c66ddd7ed7981e8e79f7ba47adecd22c5`; B `/private/tmp/od_denorm_micro_candidate` SHA `808b8d62acaca6f6eb62a1b371883db613ce768eadad6de492e78da189293042`. [Source manifest A](data/geekbench-sse-denorm-baseline-sources.sha256) SHA `a8ee4236765294c550b678373a5a49466dfa03b0c20d8ae117f91db40e0af064`, [B](data/geekbench-sse-denorm-candidate-sources.sha256) SHA `240916f120ff6a529c9f9c069e129252c3e398b11227e62d145d04684dfaf991`: одинаковые 942 пути и test source, отличается только `jit.rs`. После проверки B был снят, принятый A JIT восстановлен побайтно SHA `6e415abf2ae71761513b607b6c66b8e8a2a3af9cd2896f9fc76ff95957129801`; [patch A→B](data/geekbench-sse-denorm-prototype.patch) SHA `0134e42c26e348517a34e06bf5ed254a98252b3702c8f3e4f6366e10b638dd8b` сохраняет исследованный вариант. Directed differential tests и subnormal fixture оставлены.

Стенд: Apple M3 Max, macOS 26.7.1 (25G241), rustc 1.99.0 (`b940084d7`, 2026-09-28), host aarch64. Каждая сборка после выбора соответствующего JIT и сверки source manifest выполнялась командой `cargo test --release -p od-machine --lib --no-run --offline`; найденный test executable копировался до следующей сборки. Patch позволяет восстановить B из A при совпадающем test source и manifest.

Каждый запуск последовательно выполнялся как `sudo -n nice -n -5 su senya -c 'unset OD_FPSR_MICRO_DIAG OD_TURBO_PC_MAP_OUT OD_TURBO_PC_DETAIL_RIP OD_BACKGROUND_PC_WALL_OFFSET; ps -o pid=,uid=,nice= -p $$; exec env OD_FPSR_MICRO_ITERS=N /private/tmp/od_denorm_micro_VARIANT --exact turbo::tests::TEST --ignored --nocapture'`: в каждой серии `VARIANT` по порядку baseline/candidate/candidate/baseline; normal `N=300000`, `TEST=legacy_sse_background_row_microbench`; subnormal `N=30000`, `TEST=legacy_sse_background_row_subnormal_microbench` (тест фиксирует N сам). [Сводка с PID и всеми числами](data/geekbench-sse-denorm-abba-summary.txt); восемь raw логов рядом имеют префикс `geekbench-sse-denorm-{normal,subnormal}-`. Независимый аудит данных и patch Sol — PASS.

После возврата: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline`, Turbo lib suite (459 passed, 12 ignored), `tools/check_layout.py`, `git diff --check`, `graphify update .` — PASS.
