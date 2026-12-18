# Background Blur: первая очистка FPSR в VEX.256 ADDPS/MULPS (2026-12-12)

[Диагностика](GEEKBENCH_BACKGROUND_PC_CAUSAL_2026-12-12.md#detail-по-retired-окну) указала 204 из 3065 sample positions на первую очистку host FPSR в регионах VEX.256 FP. Проверенный prototype пропускал эту очистку только для Packed32 Add/Mul: до неё сохранён исходный FPSR, между ней и обязательной второй очисткой нет чтения FPSR или выхода из шаблона, а общий tail восстанавливает host FPCR/FPSR до возможного replay. Вторая очистка остаётся: [Arm FCMEQ (register)](https://support.arm.com/documentation/ddi0487/mb/-Part-C-The-AArch64-Instruction-Set/-Chapter-C7-A64-Advanced-SIMD-and-Floating-point-Instruction-Descriptions/-C7-2-Alphabetical-list-of-A64-Advanced-SIMD-and-floating-point-instructions/-C7-2-60-FCMEQ--register-?lang=en) допускает FP exception и изменение FPSR либо синхронное исключение в зависимости от FPCR. Независимый архитектурный и code review Sol/high — PASS; ускорение целевой нагрузки не подтверждено A/B, поэтому prototype снят.

Synthetic screening: 4 baseline и 4 candidate в порядке A/B/B/A/A/B/B/A, ordinary UID501/nice −5, без profiler/map, Apple M3 Max; fseventsd до прогона ~86% ядра, тепловой режим не контролировался. По 3 млн итераций: loop имеет четыре m32 broadcast, две aligned m256 load, восемь VMULPS и восемь VADDPS, две NOP, DEC/JNE; память постоянна, данные 1.0. Финальные accumulators равны 3000001, MXCSR `0x1f80`, Turbo retired `78000001`, полные instructions executed `78000002`, единственный general step — HLT; cold собирает два блока, warm — ноль. Это синтетическая модель, а не полный SGEMM или Background.

| Фаза | Baseline, мс | Candidate, мс | Медианы, мс |
|---|---|---|---|
| Cold | 793.194, 765.321, 767.188, 762.806 | 644.142, 623.837, 619.200, 681.611 | 766.255 → 633.989 (−17.26%) |
| Warm | 767.884, 763.124, 761.524, 761.439 | 622.544, 623.754, 617.814, 682.184 | 762.324 → 623.149 (−18.26%) |

[Raw данные](data/geekbench-background-fpsr-micro-20261212.txt), [baseline manifest](data/geekbench-background-fpsr-micro-baseline-sources.sha256) и [candidate manifest](data/geekbench-background-fpsr-micro-candidate-sources.sha256): 942 одинаковых исходных пути, отличается только `turbo/jit.rs`. Test-binary SHA-256 baseline `1a7f697c31f4a31cd98db66db893ab3b34caa0d1b691aaaa150bc5955b119ac4`, candidate `590b674be8afd996d1e32e2a6134b11454f3b2b4eef11b26083ac0ce73635ef9`. Исходники candidate после временного снятия единственного hunk восстановлены побайтно; вывод относится только к fixture. Имеется также короткий 30k pilot, который из-за шума не использовался для оценки.

Проверки candidate: VEX256 filter 13 passed, 1 ignored, включая четыре guest rounding mode, special values, alias, host FPCR/FPSR с seeded sticky/QC на commit и replay, MXCSR gates, memory faults, TSO, dirty homes и счётчик генерируемых clear. Последующий A/B ограниченного Background LF → fixed budget описан ниже.

До дополнительной пары A3→B3 заранее задано правило остановки: после неё VM-повторы этого эксперимента прекращаются независимо от знака результата. Планировалось сохранить все шесть наблюдений, включая B2; сравниваются парные изменения и медианы/диапазоны групп. Если разброс сопоставим с эффектом или знаки парных эффектов неодинаковы, ускорение ограниченного Background-интервала не заявляется. Пределы, binary SHA, LF marker и fixed budget остаются прежними; никакие profile/map/sample не включаются. Это правило записано до старта A3.

A3 уже стартовал до пересмотра этого решения: затем Sol рекомендовал прекратить повторы, B3 отменён, A3 доведён до bounded выхода и сохранён как незапаренный дополнительный baseline. Итого получено A/B/B/A + A3; ни один run не отброшен.

Все пять run завершились natural runner exit 5 при budget `1183300000000`; BG LF offset `31389`, marker retired `1162022968322`, final retired `1183299998825`, delta `21277030503`. Все 465 LF `(offset, retired)`, COM1 live/bin и нормализованные guest stdout совпали, stderr пуст. Сравниваем только время от завершённого LF Background до финального budget stop, а не всю секцию.

| Run | Время, с | Peak RSS, байты | Wrapper wall, с |
|---|---:|---:|---:|
| A1 baseline | 312.499705708 | 4743446528 | 1473.847 |
| B1 candidate | 313.360869291 | 4744314880 | 1468.352 |
| B2 candidate | 302.234720209 | 4745068544 | 1460.882 |
| A2 baseline | 313.297389916 | 4744052736 | 1497.681 |
| A3 baseline, незапаренный | 315.947745959 | 4744019968 | 1464.206 |

A/B и B/A дали соответственно +0.276% и −3.531%; медианы двух исходных A/B/B/A групп 312.898547812 → 307.797794750 с (−1.63%), но разброс candidate 11.126 с и знаки парных изменений различаются. Дополнительный A3 не образует пару. На фоне `fseventsd` примерно 82–100% одного ядра и неконтролируемого теплового состояния результат **не подтверждает ускорение** этого интервала. Микромодель остаётся положительным screening, но переносить её выигрыш на VM нельзя; FPSR prototype снят, диагностическая инфраструктура и проверки сохранены.

[Raw интервалы и runner proofs](data/geekbench-background-fpsr-vm-20261212.txt), [VM baseline source manifest](data/geekbench-background-fpsr-vm-baseline-sources.sha256), [VM candidate source manifest](data/geekbench-background-fpsr-vm-candidate-sources.sha256). Actual baseline runner SHA-256 `5481d675314a841e04ae14cef869fd57b01cb9d6b9d5d636edda217911aa924e`, candidate `cc165c5160ef305c9f81a934af7cbb0f173677e4ac72025e929084953b0b19b3`, watcher `574ab0dce3764e724a7c723fc13ed345bba46efe93347437a006b593d9d92da9`. Два VM-манифеста различаются `jit.rs` и `turbo/tests.rs`; последняя разница — тестовый код под `cfg(test)`, не включённый в release runner. Оба runner собраны с `s8-20-nvme-fixture`. Независимый аудит A1, B1, B2, A2 и A3 — PASS; итоговое ревью отчёта выполняется.
