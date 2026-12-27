# План: AVX/AVX2 (VEX) в интерпретаторе и Turbo

- **Дата:** 2026-12-09
- **Компоненты:** `od-isa` (state, long_decode, execute, sse_fp/sse2_int/sse41, cpuid),
  `od-machine` (turbo), `od-jit` (NEON 256-битные формы при необходимости)
- **База:** SSE4.1/SSE4.2 + Turbo SSE S1–S5, S2b, S3 (регистровый файл XMM на блок),
  S4 (MMX/SSE2-int остаток) — см. [TURBO_SSE](TURBO_SSE.md).
- [Текущая проверка AVX2 и MOVBE](#a72e-20261226) дополняет исторические сведения A0–A6.
- **Статус на 27 декабря.** Исправлены ошибки [маски XSAVE](../KNOWN_ISSUES.md#issue-908)
  и [старта vCPU](../KNOWN_ISSUES.md#issue-910). Гостевой Geekbench на
  экспериментальной сборке J выбрал AVX-VNNI. В [проверке Jv](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#vex-vpdpbusds-register-prototype)
  команда VPDPBUSDS с источниками YMM прошла по прямому пути на всех
  четырёх vCPU. В профиле Windows AVX2 и AVX-VNNI [включены вместе
  для ручной проверки](#a74-windows). [Сбой Ray Tracer](../KNOWN_ISSUES.md#issue-914)
  и проверка на физическом x86 остаются открытыми.
- **Ранее реализовано.** A0–A5 (CPUID/XCR0/XSAVE/XSETBV,
  проверки XCR0.SSE/YMM) и A6 Turbo (VEX.128 + 256-битные FP arith/cmp/sqrt, а также moves,
  SSE2-int lane-local, VEX-сдвиги по imm8 и VPABS); в интерпретаторе также
  декодируются VMOVDQU и VEX-сдвиги по imm8. ISSUE-842 закрыта. Замеры A6: синтетический плотный VEX.256-цикл
  (Turbo против общего шага) — медиана ~401×, preliminary (без `nice −5`, нет sudo);
  на целевой нагрузке с VEX.256 эффекта не меряли — такой нагрузки в доступных
  образах нет (см. «Проверка A6»).

Коррекция A4b (2026-12-10): `66 0F38.W0 59` исполняется как VPBROADCASTQ для
VEX.128/256 с источником из регистра либо m64; младший qword повторяется в
каждом элементе, VEX.128 обнуляет верх YMM. Направленный тест `turbo_avx`
проверяет все четыре формы (24/24 в файле), а тест Turbo проверяет 256-битный
результат через общий шаг (`general_steps=1`, 1/1). Неверный негативный случай
VBROADCASTSS с картой `0F` заменён на кодировку `0F38` с недопустимым vvvv и
дополнен допустимым контролем. Проблемы и воспроизведение — ISSUE-849/850 в
[реестре](../KNOWN_ISSUES.md).

Коррекция A6 (VPBROADCASTQ в Turbo, 2026-12-10): VPBROADCASTQ теперь
коммитится в сгенерированном коде (`SseForm::VexBroadcastq`: младший qword
источника захватывается в GP-регистр — из home-регистра либо скалярной
загрузкой m64 — и кладётся парой в обе лейны назначения; при VEX.128 верх
обнуляется), а не через общий шаг. Направленные тесты
`vex256_pbroadcastq_commits_in_template_and_writes_all_lanes` и
`vex_pbroadcastq_directed_cases_match_the_general_step` проверяют все четыре
формы reg/mem, алиас `dst == src`, нечёткий и пересекающий страницу адрес
m64 — в допущенных формах `general_steps=0`; полный `turbo::` — 404 passed.
Гейты XCR0 в том же тесте: допущенные формы коммитятся в шаблоне,
отклонённые выходят из шаблона до инструкции и исполняются общим шагом
(`#UD`, `retired=0`) — ноль там не относится к отклонённым случаям.
Синтетический замер (регистровый источник, см. «Проверка A6») —
предварительный, без `nice −5`: медианы двух прогонов ~0,6 мс (Turbo)
против ~6,8 с (общий шаг) на 300 000 итераций. Остальные broadcast-формы
(BROADCASTSS/SD/F128/I128) по-прежнему идут через общий шаг.

Коррекция E6 (2026-12-19, [ISSUE-887](../KNOWN_ISSUES.md#issue-887)):
VEX `F3/F2/66 0F E6` (`VCVTDQ2PD`, `VCVTPD2DQ`, `VCVTTPD2DQ`) декодируются
и исполняются общим шагом интерпретатора (128-битные — существующим ядром
`sse_fp::misc` по лейну, 256-битные — асимметричным путём `step_vex_fp`);
`VEX.vvvv` обязан быть `1111b`, `W = 1` допускается (WIG). VEX.128 обнуляет
верхние 128 бит назначения; VEX.256 сужающие формы сохраняют оба набора
результатов в битах 127:0 и обнуляют биты 255:128. При unmasked IE IE подавляет
PE из другой лейны при фиксации MXCSR.
Turbo оставляет формы общему шагу. Проверки: `long_decode::tests::vex_e6_conversions_*`
и `crates/od-isa/tests/turbo_avx.rs` (`vex128_cvttpd2dq_*`, `vex128_cvtpd2dq_*`,
`vex256_e6_conversions_*`, `vex_e6_conversions_memory_*`); unit test
`execute::tests::vex256_double_to_int_unmasked_invalid_suppresses_precision_in_either_lane`
проверяет приоритет IE над PE в обеих перестановках лейн. В диагностическом
запуске Windows 11 от 2026-12-19 runner завершился по host `SIGTERM` после
77 225 503 764 инструкций и 10 848 857 квантов, без терминальных ошибок
(`page_fault=null`, `memory_error=null`); установка осталась в `installing`.
Полное завершение Windows и прохождение конкретного RIP не подтверждены.
Счётчики NVMe системного диска: 652 команды записи, 9792 записанных сектора.
ISSUE-888 исправлен: unmasked IE/DE подавляет
post-computation OE/UE/PE, тогда как post-only OE/UE не подавляет PE другой
лейны; направленная проверка описана в
[реестре проблем](../KNOWN_ISSUES.md#issue-888).

Коррекция `VROUNDSD` (2026-12-19, [ISSUE-889](../KNOWN_ISSUES.md#issue-889)):
добавлена VEX-форма `66 0F 3A 0B /r ib` с LIG/WIG и эффективной шириной 128 бит.
Исполнение использует существующее `sse_fp::round`: imm[2] выбирает MXCSR.RC,
imm[3] подавляет PE, старший qword XMM копируется из SRC1, а YMM-high обнуляется.
Unmasked IE по SNaN доставляет `#XM` без фиксации destination/RIP; double
subnormal не вызывает DE, DAZ учитывается. Проверки decoder, `step_vex_fp` и
интеграционные тесты пакета `od-isa` (`turbo_avx`, общий interpreter, не Turbo-путь)
перечислены в [ISSUE-889](../KNOWN_ISSUES.md#issue-889).
Полный `od-isa --lib` прошёл (2848 passed, 1 ignored), `turbo_avx` — 31 passed;
`cargo fmt --all -- --check` и workspace `cargo check --all-targets --offline`
также прошли.
Повторный GUI-запуск Windows после коррекции остановился на новой границе
`VMOVNTDQ` (`Unsupported opcode 231`; [ISSUE-890](../KNOWN_ISSUES.md#issue-890)).
Этот запуск не подтверждает достижение исходного RIP `VROUNDSD`.

Коррекция `VMOVNTDQ` (2026-12-19, [ISSUE-890](../KNOWN_ISSUES.md#issue-890)):
добавлены VEX.128/256 `66 0F E7 /r` memory-only формы. W игнорируется,
`vvvv=1111b` обязателен; выравнивание 16/32 байта проверяется до обращения к
операнду, а 256-битная aligned запись передаётся adapter одним 32-байтным
операндом. Adapter проверяет права/трансляцию и физический диапазон, затем
фиксирует запись с уведомлением dirty/code-page tracking; аппаратная
межпроцессорная 32-байтная атомарность не заявляется. В Turbo инструкция
использует существующий `SseForm::VexMove128` template. Проверки decoder,
interpreter и adapter перечислены в [ISSUE-890](../KNOWN_ISSUES.md#issue-890);
Turbo differential test проверяет VEX.128/256 template в Relaxed и TSO
(general_steps=0). GUI-запуск после реализации начат 2026-12-19 примерно в
10:19 local. Через более чем шесть минут Windows оставалась на экране
`Please wait` со статусом `installing`; runner оставался жив и использовал около
386% CPU. `Unsupported opcode 231` не повторился, но исполнение прежнего RIP не
прослежено и завершение установки не подтверждено. Это наблюдение не доказывает
зависание или остановку VM.

Коррекция non-temporal VEX stores (2026-12-20): `VMOVNTPS`/`VMOVNTPD`
`0F/66 0F.WIG 2B /r` принимают L=0/1, пишут только в память и требуют
выравнивание 16/32 байта. `VMOVNTDQ` `66 0F.WIG E7 /r` принимает L=0/1 и
также требует выравнивание 16/32 байта. У entry rev.090 есть противоречивая
фраза L=0-only; разрешение L=1 подтверждают таблица кодировок и явная VEX.256
форма. Все три формы требуют reserved `vvvv=1111b`; неверный pp,
register-r/m и reserved-field encodings отклоняются до доступа к операнду.
`step_vex_move` получает XCR0 width из декодированной операции до вычисления
адреса; тесты проверяют отсутствие записи при недостающем XCR0.YMM. Directed
`turbo_avx` tests также проверяют размеры GuestMemory writes, отсутствие read,
alignment #GP и fault-before-copy модель adapter. Cache/WC ordering не
моделируется, аппаратная атомарность записи не заявляется. См. подробную
матрицу и ограничения в [A7 report, Table 14-3](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#b14-3-movntdq).

Коррекция VMOVNTDQA load (2026-12-20): VEX.128/256 `66 0F38.WIG 2A /r`
загружает из memory-only источника при reserved `vvvv=1111b`; L=0 принадлежит
AVX, L=1 — AVX2. Выровненный m128/m256 выполняет чтения 16/32 байта, причём
интерпретатор фиксирует обе 128-битные лейны только после успешного чтения
обоих чанков. Направленный тест проверяет exact GuestMemory read spans,
невыравненный #GP без чтения, второй-лейнный #PF без записи назначения/RIP,
высокий YMM destination и XCR0 gate перед чтением. VMOVNTDQA — отдельная
загрузочная форма; non-temporal/WC ordering не моделируется.

## Что есть сейчас

- `SseState` хранит XMM и верхние 128 бит YMM (`ymm_hi`), а также MXCSR.
- Декодер и общий шаг VEX поддерживают перечисленные выше подмножества AVX;
  покрытие не является полной реализацией AVX/AVX2. Среди исправленных Windows-
  границ — `VROUNDSD`, VEX E6-конверсии и `VMOVNTDQ`.
- Turbo исполняет поддержанные VEX-формы через существующие шаблоны SSE; для
  `VMOVNTDQ` направленный differential test подтверждает шаблон
  `SseForm::VexMove128` (`general_steps=0`). Проверка полного AVX/AVX2 покрытия,
  профилей CPUID и guest OS остаётся вне этого среза.

## Архитектурные решения (предварительные, фиксируются по срезам)

1. **Состояние:** `SseState` расширяется до `ymm: [[u8;32];16]` как единственного
   хранилища, `xmm` становится свойством-аксессором младшей половины (совместимость
   существующих потребителей) — либо `xmm` остаётся полем, а `ymm_hi` добавляется
   рядом. Выбор — в A0: критерий — минимальная churn существующих мест
   (FXSAVE-образ, снапшоты, Turbo `ctx.xmm`) при корректной семантике
   «VEX.128 не трогает верх, legacy SSE не трогает верх, VEX.256 пишет всё».
2. **Zeroing:** VEX.128 и VEX.256 с `VEX.L=0` обнуляют верхние 128 бит назначения
   (главное отличие от legacy). VEX.256 операции читают/пишут оба лоу/хай 128-бит
   независимо (lane-wise), кроме кросс-лейновых форм (permute, unpack высоких,
   horizontal, broadcast), где две половины связаны.
3. **Гейты:** VEX-инструкция требует CR4.OSXSAVE=1 и XCR0.SSE|YMM разрешены ОС;
   при OSXSAVE=0 — `#UD` (как у настоящего железа: VEX при CR4.OSXSAVE=0 — #UD
   независимо от CR0.EM/TS). Legacy SSE-гейты (EM/OSFXSR/TS) остаются. Порядок
   проверок и векторы — по SDM Vol.2A для каждой формы; для срезов A2+ пиннится
   тестами против интерпретаторного оракула (общего шага) — сначала семантика,
   потом Turbo.
4. **Профили:** CPL0-set и bare-профили получают AVX-члены по мере готовности
   срезов; CPUID AVX/OSXSAVE/XSAVE объявляется только когда исполнитель умеет
   форму (иначе гость начнёт исполнять то, что модель отобьёт `Unsupported`).
   Это отдельное решение по профилям (A5), не часть A2.
5. **Turbo:** NEON на arm64 не имеет 256-битных векторных регистров; 256-битная
   операция = две 128-битные половины в v16..v31 + хай-параллельный набор
   v32..v47 не нужен: хай-половина гостя — второй набор домашних регистров
   (v16..v31 лоу, отдельный банк для хай при VEX.L=1 в том же блоке) либо
   scratch-пары. Решение — в A6 после замеров: сначала интерпретатор (A2–A4)
   как оракул, Turbo-шаблоны — по горячим формам из профилей.

## Срезы

| Срез | Содержание | Критерий приёмки |
|---|---|---|
| A0 | Расширение состояния до YMM (`ymm_hi` рядом с `xmm`, аксессоры `ymm/set_ymm/zero_upper`), миграция всех литералов `SseState` | выполнен: `c505401`; FXSAVE-образ не тронут (верх не пишется); C1/C2a baseline'ы переписаны под новое состояние |
| A1 | Декодер VEX (2- и 3-байтный) в `Fetch::decode` (первый байт + pending pushback, без лишних fetch); `Vex` в `Instruction`; EVEX по-прежнему отказ | выполнен в `8393203` (вместе с A2/A3) |
| A2 | Исполнение VEX FP-арифметики/сравнений/конверсий (128 и 256, lane-wise через legacy-ядра `sse_fp`), zeroing верха на 128, гейт OSXSAVE (#UD) до legacy-гейтов | выполнен в `8393203`; тесты `turbo_avx` (decode+execute, zeroing, OSXSAVE #UD, memory) |
| A3 | VEX moves (VMOVDQA/UPS/APS/APD/UPS load/store 128/256, VMOVSS/SD merge) и logic/permute (AND/ANDN/OR/XOR/SHUF/UNPCK lane-wise) | выполнен в `8393203` |
| A4 | VEX.256 целочисленные формы: lane-local SSE2-int через две 128-битные lane операции; PACK имеет явный полный source-order путь, эквивалентный двум 128-битным результатам; UNPCK остаётся lane-local | принятые формы выполняются общим шагом; полный AVX2 контракт не заявляется |
| A5 | Профили и CPUID: члены AVX в CPL0-set/bare (по готовности A2–A4), CR4.OSXSAVE допустим в политиках, CPUID leaf1 ECX AVX/XSAVE/OSXSAVE + leaf D/XCR0 при наличии XSAVE-исполнителя; XSAVE/XRSTOR-семейство — минимум XGETBV/XSAVE/XRSTOR для SSE+YMM областей, если гость их требует | тесты профилей/CPUID; golden-прогоны без регрессий (гость без AVX не меняется)  Выполнено: XSAVE/XRSTOR/XGETBV/XSETBV, XCR0 в состоянии, CPUID Windows-профиля (ECX 26/27/28, max leaf 0xD, leaf D subleaf0/1), гейт XCR0.SSE (все VEX-формы) и XCR0.YMM (256-битные) в интерпретаторе и Turbo; C1-baseline +1 кодировка (XSETBV) |
| A6 | Turbo: VEX.128 формы в домашних регистрах (тот же путь, что legacy, + сброс хая при записи home), VEX.256 — парами лоу/хай; замеры по правилам проекта (K3200/W120 до/после при наличии SSE-нагрузки; иначе — синтетика + честная фиксация отсутствия эффекта как в S3) | дифференциальные семейства в harness Turbo; замеры записаны в план/отчёт; при отсутствии эффекта — фиксация как в S3  Выполнено: VEX.128 FP-семейство и VEX.256 FP arith/cmp/sqrt (лоу в home, хай в scratch v0/v1 против ctx.ymm_hi, один preserve/finish на обе лейны; memory-формы грузят обе половины одним переводом до preserve/flags); дифференциал `sse_vex256` + направленные кейсы; синтетический замер Turbo против общего шага — см. «Проверка A6» |

Вне объёма: EVEX (AVX-512), маски, gather/scatter, FMA (отдельный срез после A4 при
потребности гостя), VZEROALL/VZEROUPPER как отдельные формы — внутри A2/A3
(VZEROUPPER нужен любому VEX-потребителю для избегания penalties; входит в A3 moves).

## Проверка A6

- Реализация: VEX.128 FP-формы идут существующим home-путём S3 (`fp_arith_src1`/
  `fp_cmp_src1`, скалярный результат в home) плюс `vex_zero_upper` в `ctx.ymm_hi` на
  коммите; VEX.256 FP arith/cmp/sqrt — лоу-лейн в home, хай-лейн в scratch v0/v1
  (register) или v6 (memory) против `ctx.ymm_hi`, один `fp_preserve_home` (снимок v7)
  и один `fp_finish256` на обе лейны: хвост судит накопленный host-статус один раз,
  bail восстанавливает лоу-home из v7 (хай восстанавливать не нужно — `ctx.ymm_hi[dst]`
  не тронут до коммита). Memory-формы грузят обе половины одним переводом host128
  (адрес +16 в том же x13) до preserve/flags: живого scratch через slow-path вызова
  нет (двухпереводная версия давала SIGILL в параллельных random-sequences).
  Гейты: OSXSAVE+SSE (общий `vex_gate`) и XCR0.YMM при моделируемом XCR0 (`vex256_gate`,
  permissive при `None` — как интерпретатор). Align32-гейт memory-операнда — до
  загрузки, exit в эпоху до `m128_source`.
- Дифференциально: семейства `sse_vex128` (56 вариантов) и `sse_vex256` (28 вариантов:
  ADD/SUB/MUL/MIN/MAX/SQRT/CMP × PS/PD × register/memory) в harness Turbo (CPL0
  Relaxed, 12 сидов на вариант; SQRT-memory варианты 22/23 — в `slow`-исключении
  семейства: случайная память почти всегда содержит отрицательный элемент, и
  host-invalid закономерно бейлит в общий шаг, как `sse_fp 7`), направленные кейсы
  (`vex256_directed_cases...`: reg/mem/sqrt-mem/cmp-mem/mulpd коммитятся, ассерты
  `stats.retired == 1`; `vex256_xcr0_yumm_gate...`), полный `turbo::` 377 passed.
- Замеры (Apple M3 Max, без sudo: `nice −5` недоступен, числа preliminary — как в
  «Проверка S3»): синтетический плотный VEX.256-цикл (`vex256_synthetic_bench`,
  ignored-тест: ADD/MUL/SUB/CMPPS ymm за итерацию, значения стабильны на 1.0, все
  формы коммитятся в шаблонах — проверено `general_steps ≤ 2` и финальным состоянием;
  300 000 итераций × 6 гостевых инструкций, прогрев + 5 чередующихся раундов,
  медианы): Turbo 41,0 мс (40,8–41,4; первый раунд 27,9 — выброс прогрева пула),
  общий шаг 16 432 мс (16 416–16 439) — отношение медиан ~401×. Нагрузка синтетическая:
  она измеряет цену шаблона против цены интерпретаторного шага на тех же формах, а не
  эффект на гостевых образах; K3200/W120 с VEX.256-нагрузкой в доступных образах нет,
  поэтому до/после на целевом сценарии не мерялось и ускорение на реальных гостях
  не заявляется.
- Turbo-покрытие после FP (moves/int/shift-imm/VPABS, отдельными семействами
  `sse_vexmove`/`sse_vexshift`/`sse_vexpabs`/`sse_vexint`): в исходной A6 VEX moves шли
  array-путём legacy Move128 (+`ctx.ymm_hi` половина, unaligned-256 с
  page-crossing уходит в общий шаг), scalar-merge — scratch-коммитом v0,
  SSE2-int — NEON `vec3` по лейнам; PACK-256 остаётся на общем шаге без Turbo-шаблона,
  shift-by-count — GP-цикл legacy ShiftCount, imm-сдвиги —
  NEON imm-сдвигами (byte-сдвиги — GP-пара по лейну), VPABS — NEON ABS.
  Отдельных замеров для этих семейств нет и ускорение не заявляется (тот же
  синтетический приём применим при необходимости); на общем шаге остаются
  VEX cross-permute, остальные broadcast-формы (кроме VPBROADCASTQ — см.
  коррекцию A6 выше и замер ниже), insert/extract/pmovmskb, PACK-256 и VEX
  logic/permute (ANDPS/SHUFPS/FP UNPCKPS/PD).
- Обновление [BG162 от 22 декабря](../reports/GEEKBENCH_BACKGROUND_BG162_2026-12-22.md).
  Проверки OSXSAVE и XCR0.SSE/YMM выполняются при первой VEX-операции в
  каждом линейном блоке. Загрузки VEX.256 передают младшую половину прямо
  в регистр хоста. При входе в загрузку с более чем тремя занятыми XMM
  генератор сохраняет изменения в контексте, ограничивая размер кода для
  промахов TLB. Записи, верхние половины и обработка пересечения страницы
  сохраняют прежний порядок доступа. Набор поддерживаемых форм не менялся.
- Замер VPBROADCASTQ (та же методика, что у A6; Apple M3 Max, dev-профиль,
  без sudo — `nice −5` недоступен, числа preliminary): синтетический плотный
  цикл `vpbroadcastq ymm0, xmm2` + `dec rcx` + `jnz` (300 000 итераций × 3
  гостевые инструкции, прогрев + 5 чередующихся раундов, медианы; в раундах
  Turbo проверено `general_steps ≤ 2` и финальное состояние всех лейн).
  Два полных прогона: Turbo 0,6 мс (медианы 0,57 и 0,58 мс; раунды
  0,478–0,588 мс), общий шаг 6838 и 6821 мс (раунды 6797–6862 мс) —
  отношение медиан ~1,2·10⁴× (~7,6 мкс на инструкцию у общего шага против
  ~2 нс на итерацию цикла у шаблона). Нагрузка синтетическая и только с
  регистровым источником: она измеряет цену шаблона против цены
  интерпретаторного шага на этой форме, а не эффект на гостевых образах;
  memory-форма отдельно не замерялась, ускорение на реальных гостях не
  заявляется.
- Вывод: на плотном VEX.256-коде шаблоны убирают интерпретаторный шаг целиком
  (общий шаг платит ~9 мкс/инструкцию на этом харнессе против ~23 нс у шаблона);
  на нагрузках без VEX.256 эффекта нет по построению. Дальнейшие Turbo-формы
  для оставшихся на общем шаге cross/broadcast-форм — только под новый замер
  с нагрузкой, где они реально горячи.

## Риски и открытые вопросы

- **FXSAVE/XSAVE-образ:** FXSAVE не пишет верх; XSAVE с XCR0.YMM — пишет в области
  за пределами 512 байт. Образ XSAVE в A5 должен совпадать с ядром состояния после A0.
- **Миграция `xmm`:** 16×16 байт размазано по коду (FXSAVE, Turbo ctx, снапшоты
  тестов `[[0x5a;16];16]`). A0 — механический рефакторинг с тестами как страховкой; делать
  отдельным коммитом до декодера.
- **Давление на регистры Turbo (A6):** VEX.256 в блоке при файле v16..v31 исчерпывает
  набор; вероятен выборочный путь (только лоу-резиденты + хай в scratch) — решается замером.
- **Профили:** объявление AVX в CPUID без исполнителя всех форм опасно (гость пойдёт в
  `Unsupported`). Порядок A5 — после A2–A4, по формам.

## Коррекция VPINSRD (2026-12-19, ISSUE-861)

Добавлена только VEX.128 `VPINSRD xmm, xmm, r/m32, imm8` в декодер и общий шаг
`od-isa`. Декодер проверяет `66 0F3A 22 /r ib`, `W=0`, `L=0`, учитывает VEX.R
для XMM назначения и VEX.B для GPR/базы; исполнитель копирует `vvvv`, заменяет
DWORD lane `imm8[1:0]`, а на commit обнуляет YMM-high. Для memory-формы проверки
адреса, alignment и чтение завершаются до изменения XMM/YMM/RIP. OSXSAVE/XCR0.SSE
и SSE execution gates выполняются до чтения источника. Turbo намеренно оставляет
форму общему шагу; JIT-шаблон и performance claim не добавлены.

Направленные проверки: `od-isa/tests/turbo_avx.rs` проверяет расширенные
регистры, merge из vvvv, lane selection, upper-zero, `[r13]`, memory-fault
atomicity, reserved W/L и XCR0 #UD; Turbo differential-тест подтверждает общий
шаг и отсутствие JIT-admission. Результаты и ограничения — в
[`TURBO_AVX_VPINSRD_2026-12-19`](../reports/TURBO_AVX_VPINSRD_2026-12-19.md).

## AVX-VNNI profile gate correction (2026-12-19, ISSUE-861)

The Windows profile no longer advertises CPUID.07H:1 EAX[4] (AVX-VNNI). Static
inspection of the local Geekbench ELF shows its `AVXVNNI_WeightsHandler` selection
tests `is_avxvnni_available()` and enters that handler when true; the predicate checks
XCR0 mask `0x6` and CPUID.07H:1 EAX[4], but does not check CPUID.07H:0 EBX[5]
(AVX2). The selected kernel contains AVX-VNNI `VPDPBUSDS` and AVX2 `VPBROADCASTD`;
it also contains VEX.128 `VPINSRD`, which requires AVX and is supported by the preceding
interpreter slice. Since this profile does not advertise AVX2, exposing
AVX-VNNI alone can select a kernel whose full instruction subset is not declared.

The profile keeps leaf 7.0 BMI1/BMI2/SHA and all other existing fields unchanged.
AVX2 remains clear; no interpreter or JIT AVX2 support is implied. The matching ELF
hash, relevant addresses, profile values, and test result are recorded in
[`TURBO_AVX_VPINSRD_2026-12-19`](../reports/TURBO_AVX_VPINSRD_2026-12-19.md).

## Geekbench AVX2 kernel subset prototype (2026-12-20)

The interpreter now decodes and executes the AVX2 forms observed in
`gemmNT_lowp_avxvnni`: VPMOVSXBD, VPMOVSXDQ, VPMULLD, VPMULDQ, VPSLLVD,
VPBROADCASTD, VPERM2I128, and VINSERTI128. The integer permute/insert forms share
the bit-selection implementation with their already-supported F128 equivalents.
Directed tests cover YMM lanes, source/destination extensions, memory reads and
fault-before-commit, reserved VEX fields, and invalid L/W forms. These operations
remain interpreter-only; Turbo's default fallback is retained pending a separate
differential gate.

Long-mode VEX decoding preserves a single leading address-size override (`67`)
only for the audited VPDPBUSD/VPDPBUSDS memory forms, so those operands use one
32-bit effective-address calculation before the full 32-byte linear read. Other
legacy-prefix-before-VEX combinations remain refused, and other VEX addr32 forms
remain `Unsupported`: existing split readers may add 16 to a 32-bit displacement
instead of the already-computed linear address. The focused real-byte test covers
both dot-product opcodes, SIB base/index plus displacement, the 4-GiB boundary,
second-half fault atomicity, and rejection of the VXORPS example from Sol review.

VEX AVX-VNNI `VPDPBUSDS` (opcode 51) is decoded as a distinct operation and uses
signed saturating dword accumulation; opcode 50 remains wrapping `VPDPBUSD`.
Directed tests cover positive and negative saturation in both YMM halves, XCR0
`#UD`, W rejection, and a second-lane memory fault before destination commit.
Turbo fallback differential coverage now runs all nine observed kernel forms
through the `od-machine` `Case` harness and verifies `general_steps == 9` with
`retired == 0`, showing that none entered a Turbo template. The focused test
`geekbench_avx2_vnni_kernel_forms_fall_back_to_general_step` passes. This is
semantic/fallback coverage only; no template or guest acceleration is claimed.

This is a kernel-specific semantic prototype, not AVX2 profile certification.
The Windows profile keeps AVX2 CPUID.07H:0 EBX[5] and AVX-VNNI CPUID.07H:1 EAX[4]
clear. Existing A4b cross-lane gaps and the rest of the profile's AVX2 contract
remain unaudited, so Geekbench does not dispatch this candidate and these changes
make no guest-section performance claim.

## A7 global AVX2 and AVX-VNNI contract (inventory and staged proposal, 2026-12-20)

The current Windows profile reports CPUID.07H:0 EBX=`0x20000108` (BMI1/BMI2/SHA;
AVX2 bit 5 clear) and CPUID.07H:1 EAX=`0`. Leaf 1 has AVX/OSXSAVE/XSAVE and the
existing state model exposes XCR0 SSE/YMM. Geekbench's static ELF dispatch checks
leaf 7.1 EAX[4] and XCR0 mask `0x6` for `AVXVNNI_WeightsHandler`, but omits leaf
7.0 EBX[5]; the selected `gemmNT_lowp_avxvnni` function includes AVX2 as well as
AVX-VNNI forms. The guest-visible profile therefore stays fail-closed until the
complete declared contract is both implemented and covered.

Current interpreter support is a collection of slices, not a global feature
contract:

- VEX.256 SSE2 integer kinds in `Sse2IntKind` use lane-local execution, with an
  explicit PACK result layout. A4b cross and lane-routing kinds include selected
  permutes, inserts/extracts, broadcasts, VPABS and VPMOVMSKB. This is partial
  family coverage.
- The Geekbench kernel subset adds VPMOVSXBD, VPMOVSXDQ, VPMULLD, VPMULDQ and
  VPSLLVD; the cross table also contains VPBROADCASTD, VPERM2I128 and VINSERTI128.
- VEX AVX-VNNI opcodes 50–53 share the AVX-VNNI feature owner but have separate
  byte/dword versus word/dword operation contracts. Opcodes 52/53 currently route
  to the existing `EvexKind` executor path; validate their VEX form and semantics
  against the pinned SDM before treating that path as coverage. Newer
  AVX-VNNI-INT8 and AVX-VNNI-INT16 forms have separate feature owners and must not
  be folded into the AVX-VNNI bit's contract.
- Not yet certified are the rest of AVX2's extended integer surface: all widening
  and narrowing sign/zero-extension forms, the remaining variable shifts and
  compares/min/max/blends, horizontal/byte-shuffle and cross-lane families,
  gather/masked memory forms and each form's restart/fault contract. This list is
  a family estimate; A7.1 must reconcile every CPUID-owned form against the Intel
  instruction table and the local decoder rather than treat examples as exhaustive.

The focused PACKSSWB and PUNPCKLBW probes accepted VEX.256 and matched the expected
128-bit lane behavior; PACK is explicitly assembled in full source order. Earlier
comments that called PACK/UNPCK cross-lane and unsupported were stale and are
corrected. No instruction semantics or profile bits changed in this audit.

Current A7.2e closure status: target `VPMULLD` and `VPMULDQ` now have direct
L0/L1 register and m128/m256 tests, including exact source reads, second-chunk
fault no-commit, WIG, aliases, extended R/X/B addressing, malformed pp and
XCR0 no-read coverage. Their L=0 forms are AVX-owned and L=1 forms AVX2-owned
per the Intel instruction tables. `VPDPBUSDS` opcode 51 now has direct XMM/YMM register and
m128/m256 memory coverage, including exact reads, signed saturation, source
roles, aliasing, extended registers, malformed map/pp/W no-read and second-chunk
fault atomicity. Runtime handler selection/retirement remains unobserved. VEX
opcodes 50–53
share the AVX-VNNI owner and need independent contracts; newer AVX-VNNI-INT8/
INT16 forms have distinct owners. Other static target
rows have direct evidence recorded in the report, but no target-specific
retirement or handler-selection trace. The full Table 14-18 AVX2-promoted and
Tables 14-19/14-20 AVX2-only surfaces remain incomplete, as does the existing
AVX-base CPUID.1 contract. The [remaining evidence triage](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#remaining-evidence-and-contract-closure-triage)
separates these implementation gaps from runtime proof. AVX2 and AVX-VNNI
feature bits remain clear.

Proposed gates:

1. **A7.1 inventory:** the in-progress
   [AVX_PROFILE_CONTRACT_A7_2026-12-20.md](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md)
   pins Intel SDM combined revision 090 plus the exact 319433-052/059
   extension-reference revisions, and records the AVX2 promoted/VEX-only and
   AVX-VNNI-family inventory against local decoder/executor/test ownership.
   It now includes exact-form worksheets for AVX-base Tables 14-1 through
   14-7 and a family-level #UD/fault/test gap ledger. A7.1 remains incomplete:
   some forms and feature-owned semantics still need per-entry encoding and
   test reconciliation. The unresolved cells are explicit and fail-closed;
   A7.2 must close each per-form encoding, prefix, fault and test cell before
   A7.3 can expose any new CPUID feature bit. AVX
   base, AVX2, AVX-VNNI, AVX-VNNI-INT8 and AVX-VNNI-INT16 are separate
   contracts; EVEX and
   AVX-512 remain outside these VEX feature gates.
   Sol completed bounded documentation reviews of the current Table 14-1/2,
   14-3/4/6, 14-5/7, AES/PCLMUL and gap-ledger sections. Those reviewed cells
   passed after the recorded corrections; A7.1's full-form completeness gate
   remains open.
2. **A7.2 interpreter completeness:** implement each required form family in
   the bounded slices and row-level evidence checklist in the A7.1 report's
   “Row-level reconciliation and remaining evidence” and “Proposed A7.2
   vertical slices” sections. Begin with VEX admission/state ordering, then
   close AVX FP, moves/logic/permutations, and VEX.128 integer promotions before
   the separate kernel-subset and remaining AVX2 work. Add per-form oracle
   cases for register aliases, upper-zero/merge behavior, W/L/vvvv/#UD
   constraints, XCR0/OSXSAVE ordering, memory effective addresses, alignment,
   fault atomicity and gather restart semantics. Require no `Unsupported` for
   any form advertised by the candidate profile.
   The first bounded A7.2a sub-slice now classifies the audited reserved-field
   and VEX map/W/L/ModRM violations as architectural #UD and checks OSXSAVE/
   XCR0 rejection before operand memory access across eight routed step
   families. VPINSRQ was still unsupported at this checkpoint and was
   added in [the 26 December update](#a72e-20261226).
   The targeted suite, fmt and `od-isa` all-target check pass. This sub-slice
   passed independent Sol review; remaining A7.2a matrix rows stay open, and
   CPUID bits are unchanged.
   A7.2b's first arithmetic/unary sub-slice adds exact-byte decode and execution
   coverage for packed ADD/SUB/MUL/DIV/SQRT/MIN/MAX plus scalar SS/SD merge,
   MXCSR rounding and sticky flags, exact memory widths, and second-half #PF
   no-commit. A public CPUID-profile path now admits only the canonical CR4
   base plus OSFXSR/OSXMMEXCPT/OSXSAVE when CPUID.1:ECX.XSAVE is declared.
   CPUID.1:ECX.OSXSAVE now follows CR4.OSXSAVE dynamically while XSAVE remains
   profile-owned; public tests cover XGETBV and VEX #UD/#XM priority without
   enabling new CPUID feature bits or CR4 writes. The bounded targeted harness
   passes. The packed and scalar VCMP slices also cover all 32 predicates,
   signaling/quiet NaN behavior, merge/upper-zero, EFLAGS preservation, exact
   memory widths and fault/OSXSAVE/XCR0 ordering. The scalar COMI/UCOMI slice
   covers all four SS/SD ordered/unordered forms, flags, QNaN/SNaN differences,
   DE/DAZ, reserved-vvvv #UD and unmasked IE delivery (#XM vs #UD); sticky
   MXCSR exception flags are retained while EFLAGS remains unchanged on the
   unmasked exception. VEX.vvvv misencoding was corrected from Unsupported to
   architectural Invalid/#UD. CPUID is unchanged and A7.1 remains open.
   Remaining A7.2b opcode groups and the rest of A7.2 are still open.
   A7.2c begins with direct floating-point VUNPCKL/HPS and VUNPCKL/HPD
   coverage through `VexLogicPermute`: exact NP/66 pp, WIG, VEX.128/256 lane
   semantics, aliases, unaligned m128/m256 reads, #PF no-commit, and
   OSXSAVE/XCR0 ordering. F2/F3 pp combinations decode Invalid/#UD before
   memory access under Intel SDM rev. 090 §2.3.7's illegal-opcode rule.
   The first A7.2c sub-slices now include direct FP VUNPCK, scalar/partial
   VMOV. The partial move slice covers exact-width LPS/LPD/HPS/HPD load/store,
   LHPS/HLPS register merges, scalar SS/SD widths, reserved-vvvv/L #UD rules,
   upper zeroing, aliasing and page-crossing load atomicity. The packed
   bitwise AND/ANDN/OR/XOR PS/PD slice is now directly covered for exact
   pp/W/L, Boolean results, aliases, unaligned m128/m256 reads and #PF
   no-commit. Immediate VBLENDPS/PD are now directly covered for all 256
   imm8 values, source order/aliases, both widths and W values, unaligned
   m128/m256 memory, #PF no-commit, invalid-pp and XCR0 ordering. Variable
   VBLENDVPS/PD now cover the SDM `66.0F3A.W0 4A/4B /is4` forms, all mask
   register selectors and ignored low-nibble values, per-lane sign-bit
   selection, aliases, memory faults and XCR0 ordering. VPTEST now has direct
   flags, alias, memory-fault and gate coverage; tracked `rflags_defined`
   propagation remains untested because no supported tracked AVX admission
   profile accepts VPTEST. VTESTPS/PD now have a direct sign-bit-only flags,
   alias, memory-fault and gate slice. VMASKMOVPS/PD loads and stores now have
   a dedicated sparse-lane slice for both element sizes and vector widths:
   only sign-active lanes access memory, inactive loads zero and inactive
   stores leave memory untouched. Tests cover all-zero masks over inaccessible
   addresses, inactive page-crossing lanes, active-lane #PF, load
   destination/RIP preservation, store off-lane preservation, unaligned
   access, invalid pp/W/register-r/m #UD and OSXSAVE/XCR0 ordering. This follows
   Intel SDM rev. 090 Vol. 2C `VMASKMOVPS/PD` (p. 2461); it does not constrain
   completion order or rollback between active store lanes after a fault.
   VEX VMASKMOVDQU now has a separate register-only 128-bit slice with R/B
   extensions, reserved-vvvv/L/pp/ModRM checks, WIG, RDI/EDI addressing,
   OSXSAVE/XCR0 gates and no alignment check. The interpreter retains the
   existing full-16-byte validation model: masked stores use a full-span
   read-as-page-walk probe and a merged write; an all-zero VEX mask probes but
   performs no data write. Fault suppression for masked-off bytes is
   implementation-dependent, so this is a documented model choice. GuestMemory
   does not model the non-temporal/WC hint or ordering. VEX segment overrides
   remain unsupported by the prefix parser and fail closed; FS/GS base semantics
   are not claimed. This follows Intel SDM rev. 090 Vol. 2B `MASKMOVDQU`
   (Vol. 2B 4-1; [combined manual pp. 1286–1287](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1286)).
   VLDDQU now has an unaligned memory-only load slice for both widths, WIG,
   reserved-vvvv/register #UD, page-fault atomicity and OSXSAVE/XCR0 order;
   its implementation-dependent wider physical loads are not constrained by
   the architectural operand test.
   Memory-source VBROADCASTSS (XMM/m32 and YMM/m32), VBROADCASTSD (YMM/m64),
   and VBROADCASTF128 (YMM/m128) now have direct lane-pattern, exact
   architectural read-width, aligned/unaligned, upper-zero, #PF no-commit,
   reserved-vvvv/W/L/register-form, and OSXSAVE/XCR0-before-access coverage.
   The tests constrain guest-visible architectural operand/read widths without
   making a physical bus-access claim. AVX2 register-source VBROADCASTSS/SD
   remain outside this AVX memory-form slice; CPUID is unchanged.
   Encoding/ownership is pinned to Intel SDM rev. 090, Vol. 2 entry VBROADCAST:
   [combined manual](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2056).
   VPERMILPS/PD register and immediate control forms now have all 256
   immediate values covered at both widths, low-bit variable selectors with
   ignored high bits and distinct lane choices, aliasing, exact m128/m256
   operand ranges (including the interpreter's two 16-byte reads for m256),
   unaligned access, #PF no-commit, and OSXSAVE/XCR0 gates. Variable PD control
   uses bit 1 of each control qword (bits 1/65/129/193); a regression uses
   values where bits 0 and 1 differ. The pinned SDM prose says bit 0, but its
   operation pseudocode and control diagram use bit 1; the implementation
   follows the explicit pseudocode ([descriptive paragraph, p.2556](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2556),
   [operation pseudocode, p.2559](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2559)).
   Wrong pp/W and immediate reserved-vvvv encodings decode Invalid/#UD before
   data access. The valid VPMADDUBSW and VBLENDPS/PD sibling opcodes under
   neighboring maps remain untouched. CPUID is unchanged.
   Encoding, selector bits and in-lane boundaries follow Intel SDM rev. 090:
   [VPERMILPD operation pseudocode](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2559),
   [VPERMILPS](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2564).
   VPERM2F128, VINSERTF128, and VEXTRACTF128 now have direct AVX interpreter
   coverage: only VEX.256.W0 forms are admitted; exhaustive immediate tests
   cover selector/zero bits and ignored bits. Tests exercise aliasing, R/B
   extended registers, unaligned m256/m128 operands with exact 16-byte guest
   reads/writes, page-fault no-commit for loads and store, and XCR0/OSXSAVE
   rejection before operand access. VEXTRACTF128 memory destination is
   write-only; its failed store leaves RIP unchanged. Encoding and behavior
   follow Intel SDM rev. 090 [VPERM2F128](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2538),
   [VINSERTF128](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2450), and
   [VEXTRACTF128](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=2215).
   The VPSHUFB slice now covers VEX.128 AVX and VEX.256 AVX2 (`66.0F38.WIG 00 /r`),
   with ModRM.reg destination, VEX.vvvv byte data and ModRM.r/m byte controls.
   Tests cover both widths and WIG values, all 16 selectors in both YMM lanes,
   bit-7 zeroing, ignored control bits 6:4, asymmetric data/control roles,
   destination aliases, extended R/B and SIB.X registers, unaligned exact m128/m256
   reads, second-chunk page-fault no-commit, and invalid pp/XCR0 no-read. Flags
   and MXCSR are unchanged. No CPUID/profile bits change. This is interpreter
   contract coverage and does not claim a Geekbench speedup. Encoding, AVX versus
   AVX2 ownership and lane semantics follow Intel SDM rev. 090 Vol. 2B `PSHUFB`
   (VPSHUFB entry and operation, combined manual
   [pp. 1707–1708](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1707)).
   The horizontal add/sub slice covers AVX VEX.128 and AVX2 VEX.256 `VPHADDW/D/SW`
   and `VPHSUBW/D/SW` (map 0F38, pp=66, WIG, opcodes 01/02/03 and 05/06/07).
   VEX.vvvv/SRC1 contributes adjacent-pair results to the first half of each
   128-bit lane; ModRM.r/m/SRC2 contributes results to the second half. The
   signed-word forms saturate, while word/dword add and subtract forms wrap at
   element width. VEX.128 and VEX.256 tests cover register and unaligned
   exact-width memory sources, aliases, extended R/X/B, W=0/1,
   lane/source-order-sensitive values, both saturation endpoints and wrapping
   boundaries, invalid pp and missing SSE/YMM state before access, and
   second-chunk #PF with no destination/RIP commit. CPUID is unchanged and
   these slices make no Geekbench acceleration claim. These encodings and operation
   order follow Intel SDM rev. 090 Vol. 2B entries `PHADDW/PHADDD`,
   `PHADDSW`, `PHSUBW/PHSUBD`, and `PHSUBSW` (combined manual
   [Vol. 2B entries, pp. 1577–1588](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1577); this range includes the separate PHADDSW entry before PHADDW/PHADDD and the PHSUB entries).
   `VPSIGNB/W/D` now supports VEX.128 and VEX.256 (map 0F38, pp=66, WIG,
   opcodes 08/09/0A): VEX.vvvv/SRC1 supplies values, ModRM.r/m/SRC2 supplies
   same-width signed controls, and ModRM.reg is the destination. A zero
   control clears the element, a positive control preserves it, and a negative
   control wraps its two's-complement negation (including INT_MIN). Tests
   cover each width and opcode, control sign classes, both aliases, extended
   registers, W=0/1, unaligned exact m128/m256 reads, second-half #PF without
   commit, invalid pp/map before access, XCR0 gating, and unchanged flags/MXCSR.
   L=0 is AVX and L=1 is AVX2; CPUID is unchanged. Encoding and operation
   roles follow Intel SDM rev. 090
   Vol. 2B [PSIGNB/PSIGNW/PSIGND, p. 1724](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1724).
   `VPABSB/W/D` now has directed VEX.128 AVX and VEX.256 AVX2 coverage for
   `66.0F38.WIG 1C/1D/1E /r`, with reserved vvvv, ModRM.reg destination and
   XMM/YMM or exact m128/m256 source. Each lane takes its signed absolute
   value; the minimum signed value keeps its bit pattern (no saturation).
   Tests cover every byte/word/dword lane at both widths with MIN, MIN+1, -1,
   0, +1 and MAX, both WIG values, source/destination aliases, extended
   registers, unaligned exact reads and second-chunk #PF no-commit. Wrong pp
   and non-reserved vvvv reject before a data read; missing SSE/YMM XCR0 state
   rejects before m256 access. Flags and MXCSR remain unchanged. CPUID is
   unchanged, and the target GEMM inventory contains no PABS claim. See Intel
   SDM rev. 090 Vol. 2B, PABSB/PABSW/PABSD entries in the SSSE3 chapter
   ([combined manual](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf)).
   `VPMADDUBSW` now supports AVX.128 and AVX2 VEX.256 (map 0F38, pp=66,
   WIG, opcode 04): VEX.vvvv/SRC1 provides unsigned bytes and ModRM.r/m/SRC2
   provides signed bytes. Adjacent products are summed and saturated to signed
   words, with pairs lane-local at 256-bit width. Tests include both saturation
   endpoints, mixed/non-saturating products, operand-role discriminators,
   W=0/1, aliases, extended R/B and SIB.X, unaligned exact m128/m256 reads,
   second-chunk #PF without destination/RIP commit, wrong pp/map and missing
   XCR0 no-read, and unchanged flags/MXCSR. L=0 is AVX and L=1 is AVX2;
   CPUID remains unchanged. This opcode is not present in the static Geekbench
   GEMM inventory and no workload/performance claim follows. Encoding and
   arithmetic follow Intel SDM rev. 090 Vol. 2B
   [VPMADDUBSW, p. 1596](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1596).
   The next VEX.128 SSSE3 slice adds `VPMULHRSW` (map 0F38, pp=66, WIG,
   L=0), with signed-word SRC1/SRC2 and modulo-i16 rounded-high products.
   Tests pin both signs around half-way boundaries, non-saturating products,
   INT16_MIN squared wrapping to 0x8000, W=0/1, aliases, extended registers,
   upper-zeroing, unaligned exact m128 reads and second-page #PF atomicity.
   Wrong pp faults before data access, while the valid L=1 AVX2 sibling stays
   Unsupported; flags and CPUID are unchanged. Encoding and arithmetic follow
   Intel SDM rev. 090 Vol. 2B
   [VPMULHRSW, p. 1660](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1660).
   VPALIGNR now covers VEX.128 AVX and VEX.256 AVX2 (map 0F3A, pp=66, WIG,
   op 0F /r ib). Each 128-bit lane independently concatenates SRC2 as low and
   SRC1 as high, then reads at `imm8 + lane`, zero-filling indices beyond 31.
   L0 and L1 tests exhaust all 256 immediates under both W values; L1 uses
   distinct bytes per source and half, and covers aliases, extended registers,
   unaligned exact m256 reads, second-chunk #PF no-commit, wrong-pp #UD and
   missing SSE/YMM XCR0 before read. Existing L0 tests retain upper-zeroing,
   aliases, exact m128, #PF and wrong-pp coverage. Flags and MXCSR are unchanged;
   CPUID is unchanged, and the target GEMM inventory has no VPALIGNR. Encoding
   and operation follow Intel SDM rev. 090 Vol. 2B
   [PALIGNR/VPALIGNR, p. 1503](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1503).
   The following A7.2d slice implements VEX.128 `VPMINSB`, `VPMINSD`,
   `VPMINUW`, `VPMINUD`, `VPMAXSB`, `VPMAXSD`, `VPMAXUW`, and `VPMAXUD`
   (map 0F38, pp=66, WIG, L=0). ModRM.reg is the destination, VEX.vvvv is
   SRC1, and ModRM.r/m is SRC2; each byte/word/dword lane selects its signed
   or unsigned minimum/maximum without saturation or flag effects. Tests cover
   all eight opcode mappings, signed/unsigned sign-bit contrasts, both W
   values, high R/B and vvvv extensions, upper-zeroing, unaligned exact m128
   reads and second-page #PF atomicity. `a7_2e_vex256_sse41_minmax_covers_l1_forms_memory_aliases_and_gates`
   adds all eight VEX.256 AVX2 forms, both W values, lane-distinct register and
   alias results, high registers, exact two-chunk m256 reads, second-chunk #PF
   no-commit, wrong-pp no-read, and missing-XCR0 no-read. CPUID is unchanged. Encoding
   and operation semantics follow Intel SDM rev. 090 Vol. 2B entries for
   [VPMAXSB/SD/UW/UD and VPMINSB/SD/UW/UD, Vol. 2B pp. 4-316–4-349](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1601).
   `VPMOVSXBW` and `VPMOVZXBW` now support VEX.128 AVX and VEX.256 AVX2
   (map 0F38, pp=66, WIG, opcodes 20/30). Both are unary: VEX.vvvv is reserved,
   ModRM.reg is the destination, and ModRM.r/m supplies an XMM register at
   either width, m64 for L=0 or m128 for L=1. L=0 consumes eight bytes and
   writes eight words, zeroing upper YMM; L=1 consumes 16 bytes and writes 16
   words across both YMM halves. Tests cover 00/7f/80/ff boundaries across
   both halves, poisoned unused L0 source bytes, aliases, extended R/B and
   SIB.X registers, W=0/1, unaligned exact m64/m128 reads, crossing-page #PF
   without destination/RIP commit, bad pp/vvvv and missing SSE/YMM XCR0 before
   data access, plus unchanged flags/MXCSR. A CPL3 L0 m64 test also verifies
   #AC before any data read when AC/AM are enabled, and successful exact m64
   access when AC is clear. CPUID is unchanged. Encoding and
   semantics follow Intel SDM rev. 090 Vol. 2B
   [PMOVSXBW/PMOVZXBW, pp. 4-352–4-371](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1637).
   The paired `VPMOVSXWD`/`VPMOVZXWD` slice uses opcodes 23/33 with the same
   VEX.128 unary contract and exact m64 source, widening four low words to
   four dwords. Signed and unsigned results are tested for 0000/7fff/8000/ffff,
   with poisoned unused XMM words, aliases, extended registers, WIG, upper
   zeroing, unaligned/page-edge exact reads and #PF atomicity. Bad pp/vvvv
   faults before memory access, L=1 remains Unsupported, and the existing
   VEX gate now explicitly tests missing SSE and YMM state before m64 access.
   No flags or CPUID change. Encoding and semantics use the same Intel SDM
   rev. 090 [PMOVSXBW/PMOVZXBW/PMOVSXWD/PMOVZXWD entries, pp. 4-352–4-371](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1637).
   The following paired `VPMOVSXWQ`/`VPMOVZXWQ` forms use opcodes 24/34 and
   the same unary VEX.128 contract, but consume only the low two words: the
   register source is XMM and the memory source is exactly m32. They produce
   two sign-extended or zero-extended qwords. Tests pin all four boundary
   words over separate vectors, ignore poisoned high source bytes, and cover
   aliases, extended registers, WIG, upper-zeroing, unaligned/guard-edge exact
   m32 reads and cross-page #PF atomicity. Wrong pp/vvvv #UD precedes memory,
   L=1 remains Unsupported, and the shared XCR0 gate is exercised for both
   missing SSE and missing YMM. No flags or CPUID change. Encoding and
   semantics follow Intel SDM rev. 090 Vol. 2B
   [PMOVSXWQ/PMOVZXWQ, pp. 4-352–4-371](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1637).
   The next pair `VPMOVSXBQ`/`VPMOVZXBQ` uses opcodes 22/32; its register
   source consumes only two low XMM bytes and memory is exactly m16. These
   two signed/unsigned bytes widen to qwords. Tests cover 00/7f/80/ff across
   both lanes, poisoned unused source bytes, aliases, high R/B, WIG,
   upper-zeroing, unaligned/guard-edge exact m16 reads and crossing-page #PF
   atomicity. Invalid pp/vvvv faults before access and L=1 stays Unsupported;
   no flags or CPUID change. Encoding and semantics follow Intel SDM rev. 090
   Vol. 2B [PMOVSXBQ/PMOVZXBQ, pp. 4-352–4-371](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1637).
   The next narrow slice adds `VPMOVZXBD` opcode 31, the unsigned counterpart
   to the existing VPMOVSXBD. It zero-extends the low four bytes from XMM or
   exact m32 into four dwords; the upper twelve XMM source bytes are ignored.
   Tests cover 00/7f/80/ff, aliases, extended registers, WIG, upper-zeroing,
   no flag changes, unaligned/guard-edge m32 and crossing-page #PF atomicity.
   Invalid pp/vvvv faults before memory and the valid VEX.256 AVX2 sibling is
   Unsupported. No CPUID change. Encoding and semantics follow Intel SDM rev.
   090 Vol. 2B [PMOVZXBD, pp. 4-362–4-371](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1647).
   The final widening gap adds `VPMOVZXDQ` opcode 35, zero-extending the low
   two dwords from XMM or exact m64 to qwords. Tests cover boundary bit
   patterns, poisoned high source bytes, aliases and extended registers, WIG,
   upper-zeroing, unaligned/guard-edge m64 and crossing-page #PF atomicity.
   Invalid pp/vvvv faults before memory; the valid VEX.256 AVX2 sibling stays
   Unsupported. No CPUID change. See Intel SDM rev. 090 Vol. 2B
   [PMOVZXDQ, pp. 4-362–4-371](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1647).
   A7.2d adds AVX.128 and AVX2 VEX.256 `VPCMPEQQ` and `VPCMPGTQ` (opcodes
   29 and 37). Both use `vvvv` as SRC1 and r/m as SRC2; equality produces an
   all-ones qword or zero, while signed greater-than uses signed qword
   comparison. Tests cover both widths, equality/inequality, signed boundary
   ordering, aliases, high R/X/B registers, WIG, exact unaligned m128/m256
   reads, second-chunk #PF atomicity, XCR0-before-read, and no flag or MXCSR
   changes. Wrong pp/map faults before access. L=0 is AVX; L=1 is AVX2. No
   CPUID change. See Intel SDM rev. 090, Vol. 2B,
   [PCMPEQQ and PCMPGTQ entries](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
   `VPACKUSDW` now supports both AVX.128 and AVX2 VEX.256, opcode 2B:
   `vvvv` supplies SRC1, ModRM.r/m supplies SRC2, and signed dword lanes clamp
   to unsigned words. In each 128-bit lane, four SRC1 results occupy the low
   half and four SRC2 results the high half. Tests cover both widths, both
   saturation bounds and in-range values, ordering, aliases, WIG, high R/X/B
   with SIB addressing, upper-zeroing, unaligned exact m128/m256 reads,
   second-chunk #PF atomicity, XCR0-before-read, and unchanged flags/MXCSR.
   L=0 is AVX; L=1 is AVX2. No CPUID change. See Intel SDM rev. 090, Vol. 2B,
   VPACKUSDW entry
   (https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
   `VPBLENDW` uses the immediate-control form `VEX.128/256.66.0F3A.WIG 0E /r ib`:
   each immediate bit selects the corresponding word from SRC2, otherwise
   SRC1. All 256 imm8 values are tested at both widths against distinct words
   in both 128-bit lanes, with WIG, aliases, high registers, upper-zeroing at
   L=0, unaligned exact m128/m256 reads, and second-chunk #PF no-commit
   coverage. Wrong pp and missing XCR0 state fault before memory access. L=0
   is AVX and L=1 is AVX2; CPUID is unchanged. No Geekbench acceleration claim
   follows. See Intel SDM
   rev. 090, Vol. 2B, [PBLENDW/VPBLENDW, pp. 4-235–4-237](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
   The following unary reduction `VPHMINPOSUW` uses VEX.128.66.0F38.WIG 41
   `/r`, with reserved `vvvv=1111` and L=0 only. It returns the unsigned word
   minimum and the lowest winning lane index, clearing the remaining result
   bits and YMM upper half. Tests sweep all eight winner positions, duplicate
   minima, unsigned high-bit ordering, aliases, high registers, WIG, exact
   unaligned m128 reads and #PF atomicity; invalid pp/vvvv/L #UD before access.
   No flags or CPUID change. See Intel SDM rev. 090, Vol. 2B VPHMINPOSUW entry
   (https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
   `VPBLENDVB` is `VEX.NDS.128/256.66.0F3A.W0 4C
   /r /is4`: ModRM.reg is the destination, VEX.vvvv is SRC1, ModRM.r/m is
   SRC2, and imm8[7:4] selects the mask XMM/YMM register while imm8[3:0] is
   ignored. Each mask byte's high bit selects SRC2; otherwise the result byte
   comes from SRC1. Both 128-bit lanes use their corresponding half of the
   selected mask YMM register. Tests cover all 16 selectors and ignored
   nibbles, distinct low/high masks, data/mask aliases, extended registers,
   exact unaligned m128/m256 and second-chunk #PF no-commit. W=1 faults #UD;
   L=0 is AVX and L=1 is AVX2. Flags/CPUID are unchanged. See Intel SDM
   rev. 090 Vol. 2B,
   [VPBLENDVB, pp. 4-233–4-234](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=1518).
   The next immediate-control form adds VEX.128 `VMPSADBW` (`VEX.NDS.128.66.0F3A.WIG
   42 /r ib`): VEX.vvvv supplies SRC1/block1, ModRM.r/m supplies SRC2/block2,
   and imm8[2] and imm8[1:0] select their respective four-byte bases. Each of
   eight output words sums four unsigned-byte absolute differences between a
   sliding SRC1 window and the fixed SRC2 block; imm8[7:3] is ignored in the
   128-bit form. Tests exhaust all imm8 values under both WIG values and cover
   source order, aliases, extended registers, unaligned exact m128, #PF
   no-commit and wrong-pp #UD. L=1 remains Unsupported as the valid AVX2
   sibling; flags and CPUID are unchanged. See Intel SDM rev. 090 Vol. 2B,
   [MPSADBW, pp. 4-133–4-140](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
   The following AVX.128 `VDPPD` slice uses `VEX.NDS.128.66.0F3A.WIG 41
   /r ib`: vvvv is SRC1 and ModRM.r/m is SRC2; imm8[4:5] select the two
   products, whose sum is written to imm8-selected output qwords [0:1], with
   disabled outputs zero. Bits [3:2] and [7:6] are ignored; L=1 is #UD. Tests
   exhaust imm8, exercise aliases and unaligned m128/#PF atomicity, and verify
   selected versus unselected SNaN invalid exceptions without depending on
   NaN payload forwarding. No flags or CPUID change. See Intel SDM rev. 090,
   Vol. 2A, [DPPD/VDPPD, pp. 3-335–3-336](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
   Aligned packed-move alignment faults and
   complete R/B memory-address cases also remain open.
   The packed FP-to-int conversion sub-slices cover VCVTPS2DQ/VCVTTPS2DQ and
   VCVTPD2DQ/VCVTTPD2DQ VEX.128/256 rounding or truncation, signed bounds,
   exception masks, source widths, XCR0 order and #PF atomicity. The paired
   double-to-dword tests pin L=0 m128 versus L=1 m256 while preserving the XMM
   result, and test masked indefinite and opposite-half IE/PE combinations.
   The next scalar integer-to-FP sub-slice covers VCVTSI2SS/VCVTSI2SD W0/W1
   register and memory source widths, MXCSR-directed precision ties around
   2^24/2^53, signed extrema, merge/alias and upper-zero behavior, masked and
   unmasked PE, exact-width memory reads/#PF atomicity and XCR0 ordering. VEX.L=1
   is rejected as Unsupported because Intel documents cross-generation
   unpredictable behavior; the implementation does not claim an architectural
   #UD for that encoding. No CPUID feature bits changed.
   The scalar float-to-GPR sub-slice covers the four VCVT[T]SS/SD2SI forms
   across W0/W1, MXCSR rounding versus truncation, signed bounds/indefinite,
   NaN/Inf IE and PE, zero-extension of W0 writes, exact m32/m64 reads, source
   #PF atomicity and XCR0/OSXSAVE gates. Reserved VEX.vvvv now decodes as
   architectural Invalid (#UD); VEX.L=1 remains Unsupported per Intel's
   unpredictable-encoding note. CPUID advertisement remains unchanged.
   The `-2^31` signed boundary is checked in isolation with IE clear for both
   rounding and truncation; mixed-half unmasked-IE/opposite-half-PE faults are
   currently verified for L=1 only.
   VCVTDQ2PS now has exact VEX.128/256 WIG and reserved-vvvv checks, all four
   MXCSR rounding modes around ±2^24 and signed dword extremes, sticky masked
   and unmasked PE coverage across both YMM halves, and unaligned memory reads
   with page-crossing fault no-commit. A known VEX.vvvv violation for this form
   is classified as architectural Invalid (#UD); other reserved-field decoder
   behavior is unchanged. The profile remains feature-off for AVX2/VNNI.
   VCVTPS2PD and VCVTPD2PS now have exact VEX.128/256 WIG, reserved-vvvv and
   asymmetric operand-width coverage. Widening checks exact values, signed zero,
   infinities, quiet/signaling NaNs, subnormal/DAZ/DE, and no spurious PE;
   narrowing checks all MXCSR rounding modes, ties, overflow/tiny outcomes,
   NaNs, and masked/unmasked IE/OE/UE/PE. Exact unaligned source reads and
   cross-page #PF no-commit are covered at 8/16/32-byte widths, along with the
   VEX.128/YMM upper-zero rule and VEX.256 destination layout. The matched
   forms classify reserved-vvvv encodings as Invalid/#UD. AVX/AVX2/VNNI CPUID
   claims remain unchanged; this is interpreter correctness coverage only.
   The scalar VCVTSS2SD/VCVTSD2SS pair now has WIG/LIG exact-form and
   VEX.NDS merge-source tests, register/m32/m64 access checks, all rounding
   modes for narrowing ties, signed zero/NaN/subnormal handling, and masked
   plus unmasked exception tests. L=1 remains fail-closed Unsupported because
   Intel warns it may be unpredictable across processor generations. Faults
   on each exact scalar memory source preserve destination/MXCSR. CPUID is
   unchanged; remaining scalar and packed AVX forms are not certified.
   The VROUNDPS/PD/SS/SD sub-slice now covers VEX.66.0F3A.WIG 08–0B, packed
   L=0/1, scalar LIG, reserved-versus-merge vvvv, W=0/1, and exact memory
   widths. All 256 imm8 values run under all four MXCSR.RC values for every
   form; dedicated cases cover signed zero, qNaN/sNaN, PE suppression without
   IE suppression, masked/unmasked PE, upper-zero/merge, #PF no-commit and
   OSXSAVE/XCR0 #UD ordering. Control fields follow the official Intel
   [319433-024 reference, pp. 1034–1036](https://www.intel.com/content/dam/develop/external/us/en/documents/319433-024-697869.pdf#page=1034):
   bits 1:0 explicit RC, bit 2 selects MXCSR.RC, bit 3 suppresses PE, and bits
   7:4 are ignored. CPUID remains unchanged; this does not certify the full AVX
   base contract or claim workload acceleration.
   Review also found that generic VEX.256 execution had accumulated
   post-computation precision flags alongside an unmasked pre-computation
   invalid in a different 128-bit half. The shared exception combiner now
   applies Intel SDM `FP::Prioritize_Exceptions` before raising the first SIMD
   fault. Symmetric low/high-half tests cover both VCVTPS2DQ and VADDPS, while
   the existing VCVTPD2DQ regression covers the other conversion route. CPUID
   remains unchanged; the broader AVX contract is still incomplete.
   Packed `VCMPPS`/`VCMPPD` now cover all 32 VEX predicates for PS/PD and
   VEX.128/256. The truth-mask and quiet-NaN signaling tables are checked
   against Intel SDM rev. 090. Nonzero imm8[7:5] is rejected as
   `Unsupported` without synthesizing #UD because the SDM reserves those bits
   but does not define that fault. Directed checks cover aliases, WIG, exact
   m128/m256 reads, page-crossing fault atomicity, mixed IE/DE aggregation,
   and OSXSAVE/XCR0 ordering. CPUID remains unchanged; this is not a profile
   completeness or performance claim.
   Scalar `VCMPSS`/`VCMPSD` now use the same full 32-predicate table with
   exact NDS src1 merge behavior, m32/m64 source widths and VEX.128 upper-zero.
   Directed coverage includes all relation classes, QNaN/SNaN exception rules,
   WIG, aliases, EFLAGS preservation, #PF atomicity, #XM no-commit, and
   OSXSAVE/XCR0 gate ordering. Reserved immediate high bits remain Unsupported;
   L=1 stays Unsupported because the SDM marks it unpredictable. CPUID and
   benchmark claims remain unchanged; the global AVX base audit is still open.
3. **A7.3 guest reachability and feature gate:** audit and record the completeness
   of the already-exposed CPUID.1 AVX/XSAVE/OSXSAVE and XCR0 SSE/YMM contract as
   part of the same candidate profile; do not assume the AVX base is complete just
   because its bits are currently set. Resolve gaps or de-advertise incomplete
   AVX-base bits before adding extensions. Add a controlled same-firmware
   CPUID/XGETBV probe plus static disassembly coverage for the selected ELF
   handler. The candidate profile exposes AVX2 leaf 7.0 EBX[5] and AVX-VNNI leaf
   7.1 EAX[4] together because Geekbench gates the handler on VNNI/XCR0 but then
   executes AVX2. Keep new extension bits clear until the full AVX base and
   extension contracts are implemented and covered. AVX-VNNI-INT8 leaf 7.1 EDX[4]
   is a separately gated family.
4. **A7.4 measured Turbo work:** profile a candidate-dispatched guest section,
   then add templates only for measured hot GEMM forms after interpreter parity.
   Compare candidate/baseline in alternating ABBA/BAAB windows through the exact
   Multi Asset markers, verify process `nice=-5`, and keep the metric labeled as
   whole-section latency. Acceptance remains Astra's gate: no single regression
   above 5%, at least 5% median improvement with paired wins outside the baseline
   range. No result counts until the guest selects the candidate and the workload
   completes the needed measurement window.

The original profile kept the AVX-VNNI dispatch bit clear until the
[Windows development change on 27 December](#a74-windows).
[Candidate J](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#single-core-dispatch-and-ray-tracer)
selected this handler in Single-Core. The earlier full workload replay reached
all 32 workload markers but ended with a failed Geekbench Browser upload and no
score lines; it is neither dynamic evidence for the handler nor a performance
sample. The two prior Asset Compression windows are section-level observations
only and do not establish GEMM as the hotspot.

A7.2d now has VEX.128 implicit- and explicit-length string-comparison slices:
`VPCMPISTRI/M` (opcodes `63`/`62`) and `VPCMPESTRI/M` (opcodes `61`/`60`).
They reuse the existing string core only after VEX OSXSAVE/XCR0 admission.
Explicit W=0 sign-extends low EAX/EDX; W=1 uses signed RAX/RDX; index results
zero-extend into RCX. The exact-byte suite exhausts all 256 imm8 values for
both opcode pairs and both explicit widths, including imm8[7] (ignored), and
checks length signs/saturation including `i64::MIN`, flags, output selection,
aliases, YMM upper-zero for mask output, unaligned exact m128 reads, #PF
no-commit, and invalid pp/vvvv/L no-access behavior. Intel SDM rev. 090 Vol. 2B
[PCMPISTRI/M (printed pp. 4-267–4-270) and PCMPESTRI/M
(printed pp. 4-254–4-260)](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf)
define the forms, control and flags; the control tables list bits 0–6, leaving
bit 7 without an architectural effect. No CPUID or performance claim changes.

A7.2e's first kernel-specific AVX2 operation now has a separate VEX
`VEXTRACTI128` decode kind (`VEX.256.66.0F3A.W0 39 /r ib`) while sharing the
validated extract/store execution semantics with `VEXTRACTF128`. The directed
test sweeps all 256 immediate values, checks the 128-bit source-half selection,
extended R/B registers, register alias and YMM-upper zeroing, and verifies an
unaligned exact-width write-only m128 destination plus no retirement on a
destination #PF. Invalid L/W/vvvv and missing XCR0 are rejected before the
destination write. CPUID remains unchanged; this does not prove dispatch or
retirement in Geekbench and is not a performance result.

The paired `VINSERTI128` path now has direct selector and memory evidence:
`VEX.256.66.0F3A.W0 38 /r ib`, L=1 only, uses ModRM.reg for the YMM
destination, `VEX.vvvv` for the YMM merge source, and ModRM.r/m for an XMM or
exact m128 inserted source. `imm8[0]` selects the half to replace; bits 7:1 are
ignored. `a7_2e_vinserti128_memory_selector_and_fault_contract` sweeps all
256 immediates, checks both destination/source aliases and extended R/B
registers, and verifies unaligned m128 exact-read/no-write plus second-half
#PF no-commit. Invalid L/W/pp and missing XCR0 fault before the memory read;
`vvvv` remains a live merge source. The decoder route already existed; its
map3/op38 wrong-pp path now returns architectural #UD instead of Unsupported.
Encoding and semantics follow the Intel SDM rev. 090 Vol. 2C `VINSERTI128`
entry in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
CPUID and Turbo templates remain unchanged, and direct interpreter coverage
does not show kernel retirement or performance.

`VPERM2I128` (`VEX.256.66.0F3A.W0 46 /r ib`) now has direct full-control and
memory evidence in `a7_2e_vperm2i128_exhausts_selectors_memory_width_and_faults_atomically`.
All 256 immediates cover low/high selectors, independent zero overrides, and
ignored bits; register cases cover live `vvvv`, destination aliases, and
extended R/B. An unaligned m256 source is read as two exact 16-byte chunks;
a fault in chunk two leaves the YMM destination and RIP unchanged. Wrong
pp/W/L and missing XCR0 fault before either chunk is read. The narrow decoder
guard also returns architectural #UD for wrong-pp map3/op46 encodings. The
form follows the Intel SDM rev. 090 Vol. 2C `VPERM2I128` entry in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
CPUID and Turbo templates remain unchanged; this does not establish target
retirement or a performance result.

The following A7.2e sub-slice closes the `VPBROADCASTD` scalar m32 source
form, using the existing `Broadcastd` decoder/executor route. The accepted
`VEX.128/256.66.0F38.W0 58 /r` forms keep VEX.vvvv reserved and read exactly
one unaligned m32 value before replicating it into four or eight dword lanes.
Directed tests cover both lengths, upper-YMM zeroing for L=0, exact four-byte
read traces, a source #PF with no destination/RIP commit, and pp/W/vvvv and
XCR0 rejection before memory access. The decoder now classifies wrong pp and
W as architectural #UD before operand access. CPUID remains unchanged; the
static ELF's runtime retirement path is still unobserved.

The next kernel-specific A7.2e slice adds `VPSRAVD` as a distinct AVX2
`VEX.128/256.66.0F38.W0 46 /r` operation, separate from `VPSLLVD` (`47 /r`).
`VEX.vvvv` supplies signed dword data and ModRM.r/m supplies the lane-local
count vector. Counts above 31 fill each result lane with the source sign bit;
VEX.128 clears destination YMM-high state. Directed evidence covers both
widths, count edges including 31/32/33 and `0xffffffff`, data/count destination
aliases, unaligned exact m128/m256 reads, fault atomicity, malformed pp/W
no-access, and XCR0 admission. The decoder and executor do not change CPUID;
this does not establish guest dispatch or performance.

The following A7.2e slice adds direct VEX.256 integer logical evidence for
`VPAND` (`66.0F.WIG DB /r`), `VPANDN` (`DF /r`) and `VPXOR` (`EF /r`). All
three use L=1, destination ModRM.reg, live `VEX.vvvv` src1 and YMM/m256
ModRM.r/m src2; `VPANDN` is `~src1 & src2`. The directed `od-isa` test covers
W=0/1, source aliases/order, high registers, unaligned exact m256 reads,
second-half #PF no-commit, wrong mandatory pp and missing XCR0 before data
access, with RFLAGS and MXCSR preserved. The forms and their AVX2 ownership
match the Intel SDM rev. 090 Vol. 2B `PAND`, `PANDN` and `PXOR` entries. No
CPUID bit or Turbo template changed; direct interpreter coverage does not
establish target-kernel dispatch or a performance result.

The next A7.2e slice adds a direct immediate-shift test for `VPSRLQ`:
`VEX.NDD.128/256.66.0F.WIG 73 /2 ib`. The destination is encoded in
`VEX.vvvv`; `ModRM.reg` is the fixed `/2` extension and `ModRM.r/m` must be a
register source. Both L widths are valid, W is ignored, and counts at least 64
produce zero. The test exercises L=1 AVX2 with W=0/1 at counts 0, 1, 63, 64,
65 and 255, plus L=0 AVX behavior, aliasing, high registers, flags/MXCSR and
XCR0. Invalid pp, a memory ModRM form and an invalid extension produce `#UD`
without reading guest data. The source form, width ownership and edge behavior
match the Intel SDM rev. 090 Vol. 2B `PSRLQ` entry. No CPUID or Turbo template
changed; these checks do not establish target dispatch or performance.

The paired A7.2e immediate dword shifts now have direct VEX evidence:
`VPSRLD` is `VEX.NDD.128/256.66.0F.WIG 72 /2 ib`, and `VPSRAD` uses `/4`.
For both, ModRM.mod must be `11b`; the destination is `VEX.vvvv`, ModRM.reg
is the opcode extension, and ModRM.r/m is a register source. The new directed
test covers both widths, W=0/1, counts 0/1/31/32/33/63/255, signed and unsigned
results, alias/high-register cases, and unchanged flags/MXCSR. It also exposed
and closes a decoder gap: opcode 72 had accepted memory ModRM forms; these now
raise `#UD` before data access. Source form and count behavior follow the Intel
SDM rev. 090 Vol. 2B `PSRLD` and `PSRAD` entries in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
CPUID and Turbo templates remain unchanged.

### ISSUE-898 VPEXTRD AVX-base interpreter closure (2026-12-22)

The captured `VEX.128.66.0F3A.W0 16 /r ib` form now decodes and executes as
`VexPextrd` / `step_vex_pextrd`. The direct test covers lane selectors 0–3,
zero-extension to a GPR, extended XMM/GPR encodings, exact unaligned m32
stores, write-fault no-commit, invalid pp/L/vvvv, and the XCR0-before-write
gate. The W=1 VPEXTRQ sibling was added in the [26 December element-transfer
work](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#avx-element-transfers).
The original verification covered only the observed VPEXTRD opcode failure.
Windows boot and full AVX-base certification remain separate checks.
See the [A7 ownership row](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#b14-7-extr-scalar)
and [ISSUE-898](../KNOWN_ISSUES.md#issue-898). CPUID/Turbo dispatch is unchanged.

### A7.2e fallback reachability diagnostic

The full VNNI-gated GEMM static path is unreachable while AVX2 and AVX-VNNI
remain clear. A diagnostic-only Geekbench wrapper now forwards the runner's
bounded `--rip-hit-spec`, uses the previously verified no-ASLR load bias, and
launches the supported `--cpu` mode inside an isolated network namespace and stops only at the exact
`Multi-Core` → `Running Object Detection` → `Running Background Blur` sequence;
Single-Core section markers are ignored. Network isolation prevents upload even
if the stop sequence is missed; namespace setup failure is fail-closed. The
wrapper's default retired-instruction budget is 1e12; the documented probe
command explicitly overrides it to 6e12 to allow the Multi-Core boundary more
time. That larger budget may extend beyond the end of the suite, but network
isolation still prevents upload. This mode is not a score run; it makes no claim that any static
candidate retired until the sidecar reports a runtime hit. Exact target ELF,
hash, 15 fallback candidate RVAs/bytes and commands are in the
[A7 report](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md) and
[Debian bench instructions](../testing/DEBIAN_BENCH.md). No CPUID or AVX-VNNI
feature bits were changed.

## Opt-in guest RIP hit diagnostic (2026-12-21)

The unified firmware runner now accepts `--rip-hit-spec <json>` only with the
parallel Turbo loop. The JSON names a hashed ELF, an explicit guest load bias,
an output sidecar, and at most 16 exact candidates (`elf_vaddr`, expected instruction
bytes, form tag, optional symbol). `elf_vaddr` is the instruction's ELF virtual
address in the executable `PT_LOAD.p_vaddr` coordinate; runtime guest RIP is
`load_bias + elf_vaddr`. The runner checks ELF64/x86-64 identity,
SHA-256, executable file-backed segment membership, candidate bytes, ET_EXEC
zero bias or ET_DYN explicit bias, canonical resulting RIPs, and output-path
aliasing before starting the guest. Candidate byte spans must stay within one
4 KiB page; crossing-page candidates are refused because translated crossing
blocks do not yet retain per-instruction hit metadata. The sidecar is
create-new and reset/reboot modes are refused until a per-boot sidecar contract
exists. A candidate hit also validates runtime bytes at the guest RIP before
reporting a count.

Per-vCPU reports separate native-retired occurrences from exact one-instruction
general-step retirements. Diagnostic mode ends each native generated-block
entry at a host boundary: both direct block links and the inline lookup probe
are disabled, and lookup dispatch returns to the host before another block is
entered. Native occurrences are counted from the contiguous retired prefix
returned by that block; the slow-step adapter records only when the interpreter
reports exactly one retired instruction with the exact decoded instruction
length and bytes. Reports
distinguish captured bytes, validated-but-not-retired, byte mismatch, and no
runtime candidate match. The sidecar uses an atomic create-new open and refuses
aliases with run inputs, outputs, or the framebuffer directory. This mode is
diagnostic-only: do not use its timings
as benchmark data and do not infer AVX-VNNI dispatch/reachability from an AVX
candidate. With the option absent, the engine keeps no diagnostic runtime or
candidate metadata and runs its normal path.

The build and runner also provide a no-score `geekbench-map` mode for one
actual process mapping: build a separate image with
`make_debian_bench.py --out work/debian-bench/out-geekbench-map`, then run:

```sh
python3 tools/bench/debian_bench.py \
  --artifacts-dir work/debian-bench/out-geekbench-map --vcpus 4 --mode geekbench-map
```

The guest starts the normal Geekbench CPU command,
prints its offset-zero `/proc/<pid>/maps` entry, then terminates the process.
The current PIE payload has an offset-zero executable `PT_LOAD` with
`p_vaddr=0`, so that mapping's start is its bias. User ASLR remains active;
the probe's bias must not be reused for a later process/run without verifying
that later mapping. This mode is not benchmark evidence.

Directed coverage includes bounded/spec/ELF validation, native prefix exits,
no-link diagnostic dispatch and truncated-byte rejection, and VMOVDDUP through
the existing `OdX8664V2Windows` CPUID member with
CR4.OSXSAVE and XCR0.SSE|YMM enabled. The configured interpreter retires that
candidate through the general-step adapter and reports one slow hit. No
benchmark or firmware workload was launched for this diagnostic slice.

The bounded A7.2c move slice adds AVX `VMOVSLDUP` and `VMOVSHDUP` using
`VEX.128/256.F3.0F.WIG 12/16 /r`. VEX.vvvv is reserved, the source is the
ModRM.r/m XMM/YMM or exact m128/m256, and dword duplication repeats
`[0,0,2,2]` or `[1,1,3,3]` independently in each 128-bit lane. Directed
`a7_2c_vmov_sldup_shdup_duplicate_dwords_by_128_bit_lane` tests both lengths
and W values, register and unaligned memory forms, exact chunk reads, aliases,
extended registers, upper-zero, invalid pp/vvvv no-read and XCR0-before-read.
Page-crossing faults, including a failure on L=1's second chunk, preserve the
destination and RIP. VMOVDDUP was deferred to a separate slice because its
L=0 memory source is m64. CPUID and Turbo templates are unchanged; the slice
does not establish target retirement or performance. Its XCR0 test uses the
bare `execute::step` path; the CPUID-profile runner is not a tracked AVX
instruction-admission profile. No broad pp guard is added for map1 opcode 12:
NP, 66, F3 and F2 select valid VMOVLPS, VMOVLPD, VMOVHLPS and VMOVSLDUP/
VMOVDDUP neighbors. No broad wrong-map guard is added because map2 and map3
opcode 16 have distinct valid VEX instructions. The complete 32-byte
range is checked before either lane read; a low canonical-hole #GP has no data
read. A range crossing the upper u64 boundary remains `MemoryOperand`'s
diagnostic `AddressOverflow` (no wrap or access), not a guest-fault claim.

The separate VMOVDDUP slice added `VEX.128/256.F2.0F.WIG 12 /r`. It duplicates
the low qword of each 128-bit lane; VEX.vvvv is reserved. L=0 memory reads
exactly m64, while L=1 reads m256; register sources are XMM/YMM by L. The
directed `a7_2c_vmovddup_uses_m64_for_l0_and_m256_for_l1` test covers WIG, both
lengths, extended registers, destination/source aliasing, exact unaligned
reads, L=0 m64 page-end no-overread, page-fault no-commit, reserved-vvvv and
XCR0-before-read, and unchanged MXCSR/RFLAGS. The L=0 Type 5 m64 path also
checks #AC(0) before reading or committing state at CPL3 with RFLAGS.AC set
and CR0.AM modeled enabled (CR0 is absent in this bare-step test); an AC-clear
control performs the exact 8-byte read. It makes no target-retirement or
performance claim; CPUID and Turbo templates are unchanged.

The following A7.2c contract test batch closes the direct shuffle coverage for
`VSHUFPS` (`VEX.NDS.128/256.0F.WIG C6 /r ib`) and `VSHUFPD`
(`VEX.NDS.128/256.66.0F.WIG C6 /r ib`). `vvvv` is live SRC1, ModRM.r/m is
SRC2 (XMM/YMM or exact m128/m256), and both register and memory forms are
legal. PS shuffles dwords within each 128-bit lane; PD uses imm[1:0] in the
low lane and imm[3:2] in the high lane. The directed test exhausts imm8 for
both instructions, widths, and WIG values, then checks aliases, high register
indices, exact unaligned memory reads, page-fault no-commit, malformed pp/map0
no-read, XCR0-before-read, and full m256 range validation before either chunk.
The boundary cases cover low-canonical-hole #GP and the upper-u64 diagnostic
`AddressOverflow`, both before data access. `vvvv` is not reserved for this family. The
executor route was already present; the only decoder change is a narrow
Invalid guard for F2/F3 on map1/opC6, with no broad wrong-map guard. CPUID and
Turbo templates remain unchanged, and this is not a target-retirement claim.

The next kernel-specific A7.2e slice adds direct memory coverage for
`VPMOVSXDQ ymm, m128` (`VEX.256.66.0F38.WIG 25 /r`). Both W values are accepted;
the decoder requires reserved `vvvv=1111b`, and L=1 selects the YMM result.
The interpreter reads one exact, unaligned 16-byte source and sign-extends its
four dwords to four qwords. `a7_2e_vpmovsxdq_ymm_m128_reads_exactly_and_faults_before_commit`
checks both W values, INT32 boundary lanes, register aliasing and extended
R/B indices, a fault in the second half of the m128 read with unchanged
destination/RIP, and reserved-vvvv or missing-XCR0 #UD before data access.
The four input dwords include `INT32_MIN` and `INT32_MAX`. Source form and
semantics follow the Intel SDM rev. 090 Vol. 2B `PMOVSX` entry in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
CPUID remains unchanged; this is interpreter coverage, not Geekbench dispatch
or performance evidence.

The preceding AVX2 widening evidence also closes `VPMOVSXBD` memory forms:
`VEX.128/256.66.0F38.WIG 21 /r` reads exactly m32/m64 and sign-extends four/eight
bytes into four/eight dword lanes. The existing direct test now records the
unaligned exact-width reads, checks both valid widths and W values, verifies
alias and extended R/B register forms, and injects a second-half m64 #PF with
no destination or RIP commit. Reserved `vvvv` and missing XCR0 each produce
`#UD` before data access. The encoding and source widths follow the Intel
SDM rev. 090 Vol. 2B `PMOVSX` entry in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
CPUID remains unchanged; this is direct interpreter coverage only.

The next A7.2e slice closes `VPSLLVD` count-vector memory coverage. The exact
forms are `VEX.128/256.66.0F38.W0 47 /r`: ModRM.reg is the destination,
`VEX.vvvv` is the data source, and ModRM.r/m is the XMM/m128 or YMM/m256 count
vector. Counts of 32 or greater zero the corresponding dword result. The
directed test checks both widths, unaligned exact 16/32-byte reads, lane-local
counts through 31/32/33, destination/source aliasing, extended registers, and
a fault in the second m256 read with no destination or RIP commit. W=1 selects
the AVX2 `VPSLLVQ` sibling. Its previous refusal was removed in
[A7.2e on 26 December](#a72e-20261226). Wrong pp is #UD before access.
Missing XCR0 also produces #UD before
the count read. Encoding and semantics follow the Intel SDM rev. 090 Vol. 2C
`VPSLLVW/VPSLLVD/VPSLLVQ` entry in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
CPUID remains unchanged; direct interpreter coverage is not Geekbench dispatch
or performance evidence.

The bounded A7.2c slice adds direct `VMOVMSKPS`/`VMOVMSKPD` VEX coverage
for the Table 14-3 move-mask rows: opcode `0F 50 /r`, pp=00 for PS and pp=66
for PD, both WIG and valid at L=0/1 under AVX. The vector source is
ModRM.r/m (register-only), ModRM.reg selects the 32-bit GPR destination, and
VEX.vvvv is reserved=1111b. Sign bits from four/eight dwords or two/four
qwords form the mask; the GPR result is zero-extended. Directed tests cover
both widths, both W values, lane signs in each 128-bit half, extended GPR and
vector registers, state preservation, invalid fields, and XCR0-before-commit.
The shared public OSXSAVE gate is covered by the existing A7.2b CPUID/CR4 VEX
test. Encoding follows Intel SDM rev. 090 Vol. 2B `MOVMSKPS`/`MOVMSKPD` in
the [official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
CPUID and Turbo templates remain unchanged; this is interpreter evidence, not
guest-retirement or performance evidence.

The next A7.2c slice adds direct AVX VEX.128/256 coverage for `VHADDPS/PD` and
`VHSUBPS/PD`. The exact forms are `VEX.NDS.128/256.F2.0F.WIG 7C/7D` for PS
and `VEX.NDS.128/256.66.0F.WIG 7C/7D` for PD; `ModRM.reg` is the destination,
`VEX.vvvv` is source 1, and `ModRM.r/m` is source 2 (`m128` or `m256`). Both
lengths are AVX-owned, and W is ignored. The existing deterministic
`sse_fp::arith` kernel implements the pair mapping: each 128-bit lane places
the adjacent-pair results from source 1 first and those from source 2 second
(two pairs per source for PS, one for PD). Directed tests cover all four mnemonics at both lengths and both W
values, source aliases and extended registers, exact unaligned memory widths,
second-half m256 #PF atomicity, invalid pp and XCR0-before-read gates, VEX.128
upper-zeroing, EFLAGS preservation, and masked/unmasked MXCSR exception
priority across YMM halves. The encoding and operation are pinned to the Intel
SDM rev. 090 Vol. 2A `HADDPS/HADDPD/HSUBPS/HSUBPD` entries, pp. 3-433–3-447, in
the [official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
CPUID and Turbo templates remain unchanged; this closes only direct
interpreter coverage for these four promoted forms.

The packed A7.2b reciprocal slice adds AVX `VRCPPS` and `VRSQRTPS`:
`VEX.128/256.0F.WIG 53 /r` and `52 /r`. ModRM.reg is the destination,
ModRM.r/m is a register or exact m128/m256 source, and VEX.vvvv is reserved.
Both widths are AVX-owned; the VEX.128 result clears the upper YMM half. The
decoder routes these packed forms through `VexFpMisc` to the existing
`sse_fp::reciprocal` kernel. Directed tests cover W=0/1, L=0/1, normal-value
error bound `1.5 * 2^-12`, signed zero/infinity, denormal and NaN behavior,
tiny reciprocal flush, unchanged MXCSR/RFLAGS, unaligned exact-width reads,
second-lane m256 #PF without commit, malformed pp/vvvv before reads, and
XCR0-before-read. The scalar slice covers L=0/1 LIG, WIG, live vvvv merge,
exact unaligned m32/fault behavior, aliases/high XMM registers, special-value
policy, and unchanged MXCSR/RFLAGS. It also rejects map=0F3A opcode 52/53 as
#UD before operand access; map=0F38 opcode 52/53 remains VNNI-owned. Both packed
and scalar forms reuse the deterministic helper; it is not a promise of bit
equality with Intel's approximation table. Source: Intel SDM rev. 090 Vol. 2B
`VRCPPS`, `RCPSS`, `RSQRTPS`, and `RSQRTSS` entries in the
[official combined SDM](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf).
CPUID and Turbo templates remain unchanged.

<a id="rcp-rsqrt-decoder-tests"></a>
#### RCP and RSQRT decoder tests

On 2026-12-23, [ISSUE-896](../KNOWN_ISSUES.md#issue-896) corrected
seven legacy test cases that rejected valid C4 and C5 byte sequences.
The new `vex_rcp_and_rsqrt_decode_separately_from_legacy_forms` test
checks 16 valid VEX.128 encodings across both opcodes, packed and scalar
shapes, two prefix lengths and register or `[rax]` sources. It also checks
12 invalid C5 encodings for bad pp and reserved packed vvvv. The full
`od-isa --lib` run passed 2,851 tests with one ignored. Decoder and
execution code are unchanged by this test fix.

<a id="a72e-20261226"></a>
## A7.2e. Проверка AVX2 и MOVBE с 26 декабря 2026

Рабочая база — `d6d50b5`. Наличие варианта в перечислении декодера,
его исполнение в общем шаге, прямой шаблон Turbo и выбор реализации
приложением проверяются отдельно. Ранее записанные отказы относятся
к состоянию кода на дату соответствующего среза.

1. Завершить формы AVX2 из таблиц 14-18–14-20 [инвентаризации A7](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#avx2-promoted-integer-vex256-forms).
   Отдельно проверить обе стороны MOVBE для 16, 32 и 64 бит и выбор
   между MOVBE и CRC32. MOVBE принадлежит отдельному биту CPUID.
2. Для расширения знака и нулевого расширения проверить фактический
   размер чтения. Для VMPSADBW проверить независимые части imm8
   в двух 128-битных половинах. Для VPMASKMOVD/Q проверить обращения
   только к активным элементам. Для gather проверить VSIB, состояние
   назначения и маски при исключении и повторное исполнение с того же RIP.
3. Сверить базовый AVX, доступ к состоянию SSE/YMM и полный состав AVX2
   по A7.3 перед изменением профиля. Проверить выбранные гостем ветви
   с помощью [диагностики гостевых адресов](#opt-in-guest-rip-hit-diagnostic-2026-12-21).
   Для выбранных горячих форм сравнить прямой путь Turbo с общим шагом
   в Relaxed и TSO. Оценивать скорость в отдельных запусках без диагностики.
4. Для AVX-VNNI проверить все четыре VEX-операции и фактический выбор
   ядра свёртки. Системные переходы требуют отдельных замеров.
   [VM4](../reports/TURBO_DEBIAN_SCALAR_LOADS_VM4_2026-12-26.md) уже
   содержит объединение проверок TLB для соседних MOV и скалярных загрузок SSE.
   [AVX-512](TURBO_EVEX.md#e3-за-пределами-среза) остаётся последним этапом.

В общем шаге реализованы VPERMQ, VPBLENDD, VPBROADCASTB/W, VPSLLVQ,
VPSRLVD/Q, VPMASKMOVD/Q, восемь операций gather, оставшиеся восемь
форм расширения VPMOVSX/ZX в YMM, VPMULHRSW и VMPSADBW в YMM.
При повторе gather после ошибки читаются только ещё не загруженные
активные элементы. Для MOVBE добавлен ECX[22] в существующем профиле
Windows. В отдельной [проверке загрузок](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#movbe-dispatch-in-a-debian-guest)
гость перешёл с MOV и BSWAP на MOVBE при изменении ECX[22]. В общей
ветви интерпретатора проявилось замедление [ISSUE-906](../KNOWN_ISSUES.md#issue-906).
После перехода на прямой шаблон Turbo медиана цикла из 536 870 912
загрузок [снизилась с 414,50 до 389,66 мс](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#longer-comparison-against-the-original-guest-path).
Объединение проверок TLB для соседних загрузок MOVBE дало ещё 11,35%
в сравнении при одинаковом CPUID. При [прямом сравнении с исходной версией](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#sharing-the-tlb-check-between-adjacent-loads)
цикл занял 348,70 мс вместо 418,46 мс, на 16,67% меньше. Выигрыш в приложениях не установлен.
В [контрольных циклах VM4](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#regression-checks-on-ordinary-scalar-loads)
без MOVBE медианы выросли на 1,18% для MOV и на 0,91% для SSE.
При восьмикратном увеличении числа итераций разница составила
+0,10% для MOV и +1,17% для SSE.
Причина расхождения проверяется в [ISSUE-907](../KNOWN_ISSUES.md#issue-907).

Прогон [гостевого init](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#firmware-guest-probe-and-xsave-size)
обнаружил расхождение размеров XSAVE в CPUID.0D:0. После исправления
Debian с четырьмя vCPU получил при XCR0=7 оба размера по 832 байта.
В том же запуске прошли шесть операций MOVBE. См. [ISSUE-903](../KNOWN_ISSUES.md#issue-903).
Условие A7.3 остаётся открытым. Изменения листа 1 и листа D не разрешают
объявить весь AVX2 или AVX-VNNI в листе 7.
Для [VexLogicPermute](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#address-size-override-for-vector-logic)
проверено чтение с префиксом 67 через границу 4 ГиБ и прямое
исполнение VXORPS в Turbo. В [гостевой проверке](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#guest-vector-check)
Debian подтвердил результат VXORPS и переноса YMM через границу страниц.
В [проверках адресации 67](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#address-size-override-for-transfers-and-masked-accesses)
добавлены переносы данных и выборочные загрузки и записи VMASKMOVPS/PD
и VPMASKMOVD/Q. Проверены обе длины вектора и адрес ошибки за границей 4 ГиБ.
Закрыта [ISSUE-865](../KNOWN_ISSUES.md#issue-865) по сегментам FS/GS для
VBROADCASTSS, VBROADCASTSD и VBROADCASTF128. По остальным группам
адресации продолжается проверка [ISSUE-904](../KNOWN_ISSUES.md#issue-904).

Дополнительно проверены [целочисленные операции SSE2 в VEX.256](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#promoted-integer-forms).
В базовом AVX добавлены [вставка и извлечение элементов](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#avx-element-transfers)
и [запись VMOVQ через 66 0F D6](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#avx-scalar-moves-between-xmm-gpr-and-memory).
В общем шаге доступны [VADDSUBPS/PD и VDPPS](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#packed-alternating-arithmetic-and-floating-point-dot-products)
для XMM и YMM. Проверен приоритет исключений VDPPS в обеих половинах YMM.
В [тестах AVX-VNNI](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#four-vex-dot-products)
использованы все четыре VEX-кодировки 50–53 и обе длины вектора.
Обнаружение этих инструкций в коде приложения и их исполнение
в тестовой машине ещё не доказывают выбор ядра свёртки гостем.

### A7.3. Проверка состояния и префиксов

Проверка стандартного XSAVE охватывает маски EDX:EAX, инициализацию
выбранных компонентов по XSTATE_BV, MXCSR, 64-байтовое выравнивание
и недопустимый заголовок XRSTOR. На старте профиля Windows задаётся
XCR0=1, при INIT и передаче состояния в Long64 сохраняется XCR0.
В [отчёте A7.3](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#a73-state-and-addressing)
собраны условия проверок, контрольные кодировки и изменения C1/C2a.
При загрузке Debian с тем же профилем [проверка масок XSAVE и XRSTOR](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#four-vcpu-guest-check-of-the-standard-xsave-area)
воспроизвела шесть ошибок на каждом из четырёх vCPU. С исправлением
все четыре проверки прошли. В обеих сборках XCR0=7 и размер области
сохранения равен 832 байтам.

Для префикса 67 добавлены преобразования, вставка и извлечение
элементов, межполосные операции и доступ к MXCSR. Проверены FS и GS
с ненулевой базой, недопустимые сочетания префиксов и
[приоритет #UD и #NM](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#vex-and-legacy-sse-exception-conditions).
Для десяти [форм сдвигов с непосредственным операндом](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#immediate-shifts-and-narrow-widening)
проверены все 256 значений, обе длины вектора и оба значения W.
Для [семи операций AVX](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#basic-avx-arithmetic)
проверены PS, PD, SS и SD, высокие регистры и перекрытие операндов.
MIN и MAX проверены также на NaN и знаковых нулях. Для VCVTDQ2PD
проверены узкие источники m64 и m128, включая ошибку последнего байта.
Изменения листа 7 по-прежнему зависят от сверки остальных строк
инвентаризации. В [отдельной конфигурации для AVX-VNNI](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#avx-vnni-dispatch-diagnostic)
сверены 16 адресов и байты команд. В контрольной загрузке без
Geekbench все 64 пары адреса и vCPU дали нулевые счётчики.

[Проверка пары AVX2 и AVX-VNNI](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#paired-avx2-and-avx-vnni-probe)
в госте Debian с четырьмя vCPU дала 4 SKIP на контрольной сборке I
и 4 PASS на изолированной сборке J. Из 52 исполнений 8 прошли
напрямую, 44 через общий шаг. В этой проверке источник команд —
собственная программа PID 1. На сборке J штатный загрузчик Geekbench
выбирает `geekbench_avx2`. Для него подготовлен
[отдельный набор адресов](../reports/data/avx-a73-rip-hit-avx2.json).

В [трёх ограниченных запусках](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#bounded-guest-observations)
проверены путь и адрес загрузки для обоих ELF. На сборке J
зафиксированы вход в программу, проверка XCR0 и запрос CPUID 7.1.
За 28 млрд инструкций в отдельном прогоне попаданий по 16 адресам
из списка для свёртки не было. До маркера Multi-Core тест не дошёл.

В [более длинной диагностике J](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#single-core-dispatch-and-ray-tracer)
гость выбрал обработчик AVX-VNNI 52 раза. На двух адресах VPDPBUSDS
всего 406 700 640 исполнений через общий шаг. Это первый кандидат
для проверки прямого пути Turbo. Далее по числу исполнений на выбранных
адресах идут VPMOVSXDQ, VPMULDQ, VPERM2I128, VINSERTI128 и VPSLLVD
по 91 574 480. До Multi-Core запуск прервался в Ray Tracer
([ISSUE-914](../KNOWN_ISSUES.md#issue-914)). Время разделов и выигрыш
от смены профиля остаются непроверенными. На этом этапе CPUID не менялся.

В [контрольной проверке RDRAND](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#rdrand-experiment-for-the-isa-check)
на четырёх vCPU маска возможностей составила `0x06007dff` для J и
`0x06007fff` для K. Все 12 исполнений RDRAND на K прошли через общий
шаг. Этот тест проверяет доступность инструкции. Выбор ветви внутри
Ray Tracer проверяется отдельно.


### A7.4. Подготовка измерений Multi Asset Compression

В [стенде измерений](../testing/DEBIAN_BENCH.md#чистое-окно-object-detection--background-blur)
сохраняются две длительности. Для проверки A7.4 нужна
`markers.multi_asset_elapsed_ns`, от Asset Compression до начала Object
Detection в группе Multi-Core. Следующее окно сохраняет прежнее имя
`markers.elapsed_ns`.

Для I и J выбирается ожидаемый ELF при запуске через один и тот же
`geekbench6 --cpu`. В каждой записи нужно проверить SHA-256 выбранного
файла, его путь и адрес загрузки. Исключать `legacy-unverified`,
неполную последовательность и запуски с диагностикой попаданий RIP.
Для сравнения времени по-прежнему нужны полные прогоны с проверкой
разброса A/A/A, затем ABBA и BAAB. Различие исполняемых файлов входит
в эффект смены профиля. Для оценки конкретного шаблона Turbo обе
стороны сравнения должны использовать один профиль и один ELF.

В [проверке регистровой VPDPBUSDS](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#measuring-the-vpdpbusds-loop)
сопоставлены J и Jv. Одинаковая программа в Debian исполняла
16 777 216 команд за проход. После трёх контрольных загрузок выполнены
восемь пар. Во всех парах результаты совпали, медиана времени прогретого
цикла снизилась с 6 976,27 до 63,90 мс. Замер относится к циклу
с зависимостью от предыдущего результата. Проверка приложения остаётся
открытой. Для следующего прототипа выбраны пять форм в диапазоне
`0x546c10`–`0x546c5c` по [счётчикам J](../reports/data/avx-a73-dispatch.json).

На [пяти формах AVX2](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#five-packed-avx2-forms-in-turbo)
подтверждены 36 прямых исполнений вместо 36 общих шагов. Это VPMOVSXDQ
с операндом m128 и регистровые VPMULDQ, VPERM2I128, VINSERTI128 и VPSLLVD
в кодировке VEX.256. Для чтения на границе страниц сохранён общий шаг.
За [19 загрузок Debian](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#measuring-the-packed-avx2-loop)
медиана прогретого цикла из 11,7 млн таких команд в восьми парах
снизилась с 5 239,01 до 17,87 мс. Все 288 байт результата совпали.
Окно Multi Asset Compression этим замером не проверялось.

Для трёх из пяти форм [сравнили два прямых варианта](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#neon-comparison-on-the-same-five-forms).
В прогретом цикле из 117 млн команд медиана снизилась со 170,60 до
97,10 мс. Во всех восьми парах выиграл вариант NEON с векторным
расширением знака, умножением и ограничением счётчиков сдвига.
Оба варианта прошли по одному и тому же прямому пути на девяти
контрольных адресах.

Оставшиеся четыре формы из выборки получили [прямой путь Turbo](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#avx2-products-and-byte-widening).
Это VPMULLD с регистром и m256, VPMOVSXBD с m64 и VPBROADCASTD
из регистра. Короткая проверка на 13 адресах показала переход
всех 50 исполнений с общего шага на прямой путь. В 19 отдельных
загрузках проверены по два вызова и все 416 байт результата.
На прогретом цикле из 12 млн команд и одной начальной рассылки
медиана в восьми парах снизилась с 5 780,69 до 12,41 мс.
Точность короткого интервала ограничена опросом COM1 через 0,5 мс.
Вклад отдельных команд и изменение времени приложения не измерены.

В [проверке точных кодировок](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#coverage-of-the-sampled-instruction-sites)
на двух моделях памяти воспроизведены байты всех 11 векторных
инструкций из выборки J. В [сборке Km](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#integrated-candidate-checks)
на четырёх vCPU проверены вместе экспериментальные биты RDRAND, AVX2
и AVX-VNNI и изменения Turbo. В собственной программе число прямых
исполнений на 13 адресах выросло с 8 до 36 из 52. [Проверка VSIB](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#vsib-loads-and-restart)
теперь различает знаковые индексы 32 и 64 бит с масштабами 2, 4 и 8.
[Условия допуска](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#admission-evidence-on-27-december)
в штатный профиль остаются открытыми.

<a id="a74-windows"></a>
### A7.4. Ручная проверка Windows

В соответствии с [дополнением к ADR-0013](../decisions/ADR-0013-windows-cpu-profile.md#a74-windows)
AVX2 и AVX-VNNI включены вместе в существующем профиле Windows.
Проверки CPUID и условий исполнения VEX отделены от проверки
стабильности Windows, которую проводит владелец проекта. Долгая
диагностика Kh остановлена по его просьбе в Single-Core Asset
Compression. Сведений о прохождении Ray Tracer на Kh нет. Полный
интервал Multi Asset не измерялся. Порог приёмки A7.4 не проверен.

[Подписанная сборка](../reports/AVX_PROFILE_CONTRACT_A7_2026-12-20.md#windows-development-build)
прошла короткий тест Long64 на четырёх vCPU под Linux с этим профилем.
Совпали 19 записей консоли и все 52 пары «адрес, vCPU».

<a id="a74-compat32"></a>
#### Загрузка Windows 11 в Compatibility32, 27 декабря 2026

При [остановке на VPXOR](../KNOWN_ISSUES.md#issue-916) число 197
в отчёте исполнителя обозначало первый байт префикса `C5`.
Для воспроизведения нужны режим и байты именно отказавшего vCPU.
В исходном отчёте с четырьмя vCPU счётчик выполненных инструкций
достиг 48 673 657 104. При входе в Windows на копии машины с двумя vCPU
прежняя сборка остановилась на экране Welcome после 43 593 671 405
инструкций. На этот раз отказал vCPU 0 по адресу 0x7577eb5a.
Режим и все 16 байт от EIP совпали с исходным снимком. При проверке
на четырёх vCPU часть запусков задерживалась на логотипе задолго
до ввода пароля ([ISSUE-894](../KNOWN_ISSUES.md#issue-894)).

Правила различения VEX и LES/LDS, доступных регистров и очистки
верхних половин взяты из [Intel SDM 325462-084US, том 2A, §2.3.5](https://www.scs.stanford.edu/~zyedidia/docs/x86/intel-manual.pdf#page=532)
и описания [VZEROUPPER](https://www.scs.stanford.edu/~zyedidia/docs/x86/intel-manual.pdf#page=2677).
В снимке читаются 16 байт. Они заканчиваются на `C5 F8` после
`TEST EAX,EAX`. В регрессионном тесте к ним добавлен байт `77` для
проверки VZEROUPPER. Последний байт не зафиксирован в снимке.

В Compatibility32 после `C4` или `C5` декодер проверяет старшие
два бита следующего байта. При `11` он использует общий декодер VEX.
При других значениях сохраняется отказ для пока не реализованных
LES/LDS. Доступные формы включают векторную логику, сравнения
целых байтов, слов и двойных слов, VPMOVMSKB и VZEROUPPER.
Обработчик VZEROUPPER сохраняет скрытые YMM8–15. Доступ через
32-битное смещение учитывает сегмент. Ограничение в 15 байт
учитывает и префиксы сегмента, удалённые перед общим разбором.
Профиль CPUID и генерация кода Turbo не менялись.

При проверке `compat32` выявлено расхождение в тесте доступа через CS.
С нулевой маской EDX:EAX инструкция XSAVE не записывала проверяемый
компонент. Прежний тест падал также на исходном `9d18f6d`.
С EAX=1 только в примере XSAVE исходный и исправленный декодеры
одинаково дали 485 форм чтения и 301 форму записи. Эти значения
закреплены в тесте.

В [тесте интерпретатора](../../crates/od-isa/tests/compat32.rs) два совпадения
по краям 32-байтового операнда дают маску `0xc0000003`. Проверены также
отсутствие фиксации результата при #UD из-за XCR0 и #GP при выходе
за лимит DS. В [тесте Turbo](../../crates/od-machine/src/turbo/tests.rs)
`cpl3_compatibility32_vex_sequence_matches_paged_turbo` все пять
инструкций завершились в Compatibility32 с TSO и постраничной
адресацией по исходному EDX=0x7ffe0040. При отсутствии совпадений
маска равна нулю, TEST устанавливает ZF.

После обоих исправлений в выбранных проверках `od-isa` пройдены
3322 теста, один пропущен. В `od-machine` пройдены 124 теста,
три пропущены. Форматирование,
проверка сборки всех целей workspace без сети и карта каталогов
прошли проверку. Команды для повторения

```sh
cargo test --offline -p od-isa --lib --test compat32 --test 'turbo_avx*' --test s2_57_cpuid_windows --test s2_58_cpuid_windows
cargo test --offline -p od-machine --lib -- compatibility32 compat32 windows_v2_ vex avx bnd_ret
```

<a id="windows-post-login-ret"></a>
#### Наблюдение за рабочим столом после исправления VEX

При продолжении проверки входа проявился отдельный отказ
[ISSUE-927](../KNOWN_ISSUES.md#issue-927) в 64-битном коде.
В обоих снимках последовательность от RIP начиналась одинаково
(`F2 C3 48 C1 C9 10 E9 DF 04 00 00 CC CC CC CC CC`).
Время отсчитывалось от первого кадра с рабочим столом, по часам хоста.

| vCPU | Остановившийся vCPU | RIP | Выполнено инструкций с запуска | После появления рабочего стола |
| ---: | ---: | --- | ---: | ---: |
| 4 | 3 | `0x00007fff35540e76` | 205 987 889 857 | около 6 мин 14 с |
| 2 | 0 | `0x00007ff9cba50e76` | 175 897 759 207 | около 8 мин 29 с |

Согласно [Intel SDM 325462-090, том 1, приложение E](https://cdrdv2-public.intel.com/874240/325462-090-sdm-vol-1-2abcd-3abcd-4.pdf#page=581)
префикс `F2` перед ближним RET имеет значение BND. Профиль Windows
не объявляет MPX. Для точной формы `F2 C3` достаточно прочитать
один 64-битный адрес возврата со стека, увеличить RSP на 8 и
передать управление без изменения флагов.

Декодер и общий шаг Long64 используют существующую операцию возврата.
Форма `F3 C3` сохранена, `F0 C3` даёт #UD. Набор инструкций быстрого
пути Turbo не менялся. В [регрессионном тесте](../../crates/od-machine/src/turbo/tests.rs)
`cpl3_windows_no_mpx_bnd_ret_pops_qword_from_paged_stack`
на прежнем коде ни одна инструкция не завершилась, RIP остался
неизменным с отказом `Unsupported { opcode: 195 }`. С исправлением
завершается один RET в CPL3 с включённой постраничной адресацией,
RIP равен адресу возврата из стека, RSP увеличен на 8.

Для повторной проверки использованы свежие копии одной Windows 11
и `od-runner` из подписанной release-сборки OpenDesktop с обеими
правками. Параметры `windows-install run` включали `--parallel`,
`--fast-storage`, `--memory-mib 8096` и `--vcpus 4` либо `--vcpus 2`.
После входа наблюдение отсчитывалось по часам хоста от первого
подтверждённого кадра с панелью задач до последнего проверенного кадра.

| vCPU | Наблюдение после входа | Выполнено инструкций с запуска до остановки | Виртуальное время с запуска |
| ---: | ---: | ---: | ---: |
| 4 | 17 мин 14 с | 441 666 495 448 | 497,584 с |
| 2 | 15 мин 16 с | 292 829 890 915 | 305,232 с |

На обеих копиях менялись часы Windows. На четырёх vCPU экран после
простоя снова показал рабочий стол по нажатию клавиши. Обе копии
остановлены с хоста по окончании проверки (`host_stop`, в журнале
фаз `exit=stopped`), без перезапусков и `run_error`. Это проверка
одного входа в каждой конфигурации. Она не исключает задержку на
логотипе до входа, описанную в [ISSUE-894](../KNOWN_ISSUES.md#issue-894).

### Что показывает профиль для оставшихся кандидатов

В [профиле P от VM3](../reports/data/vm3-profiles.json) четыре работника
выполняли [целочисленный цикл Debian](../reports/TURBO_DEBIAN_TLB_VM3_2026-12-26.md).
За загрузку и выполнение теста завершено 11 962 285 661 гостевых инструкций.
Измерения сделаны от UID 501 с nice −5. Таблица ниже извлечена из разделов
`forms by host time after the exit` журнала того же запуска с PID 94515.
Время указано на один выход. SHA-256 исходного stderr —
`11cf7cf5916513f991af445754b5c415044de14ece1afe062d55cf7ba3624d0e`.

| vCPU | IRETQ, выходов | нс/выход | VERW из памяти, выходов | нс/выход |
| --- | ---: | ---: | ---: | ---: |
| 0 | 151 710 | 1 037 | 16 606 | 1 144 |
| 1 | 11 523 | 1 702 | 10 796 | 1 076 |
| 2 | 11 488 | 1 869 | 11 863 | 1 145 |
| 3 | 11 441 | 1 696 | 19 828 | 995 |

У vCPU 0 на адрес `0xffffffff8104c628` пришлось 140 154 выхода IRETQ.
[Профилировщик](../../crates/od-machine/src/turbo/profile.rs) выводит
байт CF без REX. В ядре из EFI/BOOT/BOOTX64.EFI образа VM3-P по этому
адресу стоят `48 CF`. Файл совпал с `work/debian-bench/out/vmlinuz`
по всем 12 171 200 байтам. SHA-256 ядра —
`14159c607ad9762133db41e479dafecde1d6a5fe715a8d65d292a3262e4b6bed`.
Для проверки распаковать Zstandard с файлового смещения `0x52cc`
до `0xb63e80` исключительно. В ELF сегмент с адресом
`0xffffffff81000000` начинается с `0x200000`. По смещению `0x24c616`
последовательность `8c d0 50 54 48 83 04 24 08 9c 8c c8 50 68 2a c6 04 81`
сохраняет текущие SS, исходный RSP, RFLAGS и CS и задаёт адрес возврата
`0xffffffff8104c62a`. Это соответствует возврату на том же уровне CPL0.
Значения полей кадра во время выполнения отдельно не записывались.

В [двух профилях VM4-P](../reports/data/vm4-profiles.json)
[счётчики по vCPU](../reports/data/avx-a74-system-exits.json) дают
по 140 154 выхода на этом адресе в опубликованных строках. Список
адресов ограничен, отсутствие строки не означает ноль. Всего в GPR
зафиксировано 182 755 выходов IRETQ и 56 650 VERW с чтением из памяти,
в SSE — 182 985 и 55 166 соответственно. В [прошлом опыте](../reports/S7-32-IRETQ-CPL0.md)
помощник для `48 CF` не дал воспроизводимого выигрыша. Для нового
прототипа выделить загрузку Debian и отдельно проверить прогретый
цикл. Время после выхода включает чтение кадра и проверку дескрипторов.
Перенос в шаблон сам по себе не устраняет эту работу.

PDEP, PEXT и BZHI с операндом в памяти исполняются общим шагом.
В списках 40 наиболее затратных форм этого прогона они не встречаются.
Регистровая BZHI уже имеет [прямой путь и проверки флагов](../../crates/od-machine/src/turbo/tests_stage4.rs).
Следующий повод для реализации остальных шаблонов BMI2 — профиль
нагрузки, которая регулярно исполняет соответствующие формы.
