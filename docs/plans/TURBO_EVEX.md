# План: EVEX-декодер и EVEX-формы (TURBO_EVEX)

Отдельный план для N8 из `TURBO_NEON_DIRECT.md`: формы VPOPCNTDQ/VPCLMULQDQ/
VPDPBUSDS/VPDPWSSD существуют только в EVEX-кодировке (у VPDPBUSD есть и VEX-, и
EVEX-формы; VEX-форма реализована срезом N7). EVEX-декодера в проекте нет
(`0x62` — первый байт префикса; в 64-битном режиме предшествует ModRM так же, как
VEX `0xC4`, в compatibility-32 это BOUND и EVEX не распознаётся).

## Границы (E1)

- Только четыре семейства: VPOPCNTQ (`EVEX.66.0F38.W1 55`), VPDPBUSD
  (`EVEX.66.0F38.W0 50`), VPDPBUSDS (`51`), VPDPWSSD (`52`), VPCLMULQDQ
  (`EVEX.66.0F3A 44 /r ib`). Кодировки и псевдокоды сверены с Intel SDM
  (felixcloutier) и дизассемблером (capstone) там, где доступен.
- Векторная длина только 128/256 (`L'L` = 00/01). 512-битные формы (`L'L` = 10)
  и регистры 16–31 — `Unsupported` (нет zmm-состояния; это E3).
- Маскирование: `aaa` — writemask из opmask-регистров k0–k7 (k0 при `aaa` = 0
  означает «без маски»); `z` — zeroing, иначе merge с dst. Гранулярность маски —
  элемент результата (dword у VNNI-форм, qword у VPOPCNTQ/VPCLMULQDQ).
  `DEST[MAX_VL-1:VL] := 0` — для VL=128 зануляется ymm_hi[dst].
- Broadcast (`EVEX.b`): mem-форма унарного/двухоперандных форм по SDM
  (VPOPCNTQ — m64, VNNI — m32; VPCLMULQDQ broadcast не поддерживает — `b` = 1 это
  `#UD`). Register-источник с `b` = 1 — `#UD`.
- Состояние opmask: поле `LongModeState::opmask: [u16; 8]` (не в `SseState` —
  его литералов ~1400 в тестах; перенос в FP-блок контекста Turbo — срез E2).
  XSAVE-область не меняется (бит opmask в leaf 0xD подлист 0 EAX не объявлен).
- Память: при активном writemask читаются только включённые элементы
  (fault suppression по SDM; у VPCLMULQDQ SDM suppression не объявляет — там
  читается полный операндом всегда); без маски — полное чтение операнда как у VEX.
  `disp8*N` реализован для EVEX (масштаб по длине вектора / broadcast-элементу).
  Тот же `disp8*N` у VEX-форм не реализован (наследие общего `rm_operand`) —
  известное ограничение вне этого плана.
- Turbo: E1 без шаблонов (общий шаг); E2 добавляет шаблоны (сначала без масок/
  broadcast — bail в общий шаг, затем masked).
- CPUID-биты (AVX512F/VL/VNNI/VPOPCNTDQ/VPCLMULQDQ, лист 7) не поднимаются в E1:
  объявление AVX512 меняет контракт глубже (zmm, opmask в XCR0, leaf 0xD) и
  требует отдельного решения владельца (E3), как N9 для Windows-профиля.

## Срезы

| ID | Содержание | Приёмка |
|---|---|---|
| E1 | EVEX-префикс (0x62, P0/P1/P2, mm/W/vvvv/L'L/b/V'/aaa/z), декодер пяти форм (128/256, регистры 0–15), `Operation::Evex`, состояние opmask, интерпретатор `step_evex` (маски+zeroing+merge, broadcast), directed-тесты декодера и исполнения | семейство `evex_*` в directed нет (Turbo нет); unit-векторы на форму + маскированные/memory/broadcast кейсы |
| E2 | Turbo-шаблоны `SseForm::Evex` (UDOT-цепочки N7, PMULL для CLMUL, CNT/UADDLP для POPCNTQ; маскированные и broadcast формы сначала bail в общий шаг) | семейство `evex` в Turbo-тестах. **Выполнен 2026-12-11**: шаблоны 128/256 для всех пяти форм (VPDPBUSDS — dot в scratch + SQADD); masked/broadcast — общий шаг. Попутно: PMULL-шаблоны и legacy `step_pclmulqdq` зануляют DEST[127:64] по SDM (PMULL.1Q оставляет старшую половину произведения) |
| E3 | 512-бит (zmm-состояние + ymm_hi расширение), регистры 16–31, CPUID-биты AVX512 — только решением владельца по ADR-0013 | отдельный дизайн |

## Негативные кодировки (E1)

`mm` = 00, биты P0[3:2] ≠ 0, P1[2] = 0, `L'L` = 11, `L'L` = 10 (пока),
регистр ≥ 16 (включая R'/V'-расширения), `vvvv` ≠ 1111b у VPOPCNTQ,
`b` = 1 при register-источнике и у VPCLMULQDQ, imm8[7:4] ≠ 0 у VPCLMULQDQ
(как у legacy-декодера: imm > 3 — `Invalid`), прочие опкоды карт — `Unsupported`.
