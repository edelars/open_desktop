# REG-PIN этап 11: `IRETQ` CPL0 через помощник (2026-12-07)

Ветка `perf/iretq-template`, worktree `.claude/worktrees/perf-iretq`, база — `190a96b`
(байтовые порты). Прототип CPL0: шаблон `IRETQ` (`48 CF`) в наборе CPL0 делает всю
инструкцию в Rust, общий шаг при этом не используется. Решение о том, оставлять ли
шаблон, — по замеру ниже; замер предварительный.

## Что сделано

- `od_isa::execute::iretq_cpl0_set(state, memory, context)` — `IRETQ` набора CPL0 через
  `iretq_cpl0` с `commit_user = false` и `allow_compatibility32 = false`: `true` только
  для retired same-level возврата, `false` — форма, которую набор не моделирует
  (возврат в user mode, compat-режим, нет `SS`-кеша, непустые RF/TF/VM/VIF/VIP), `Err` —
  гостевой фолт или ошибка памяти. В обоих последних случаях ничего не изменено.
- `turbo/mod.rs`: `CTX_IRETQ_HELPER = 328`, `TurboCtx.iretq_helper`, `RunEnv.iretq`,
  `EXIT_IRETQ_BOUNDARY = 10`, `TurboExit::IretqBoundary`, помощник `iretq_helper` и
  RAM-view `SetStepRamMemory` (`GuestMemory` поверх `page_walk::access_long64_2m_ram`,
  committed writes — `|_| {}`, как у MMIO-шаблона). Помощник переписывает NZCV/PF/AF в
  `ctx` из нового RFLAGS и возвращает 0 только после retired-коммита.
- `paged_memory_adapter.rs`: замыкание `iretq` (RAM-view + `iretq_cpl0_set`) в
  turbo-ветке и `TurboExit::IretqBoundary` в объединённом цикле — опрос `stop()` и
  `parallel_boundary`, иначе `continue` (как после инструкции общего шага).
- `jit.rs`: `plan` (`Straight`, `reads 0`, `writes F_ALL`, `can_exit`) и emit: вызов
  помощника; статус 1 — медленный выход перед инструкцией (общий шаг отчитывается);
  статус 0 — PF/AF/NZCV из `ctx`, `EXIT_RIP` из нового `state.rip`, выход на границе
  после инструкции (`EXIT_IRETQ_BOUNDARY`).
- `profile.rs`: код 9; `turbo/tests_cpl3.rs`: `IRETQ` теперь имеет шаблон в
  `Supervisor` и не имеет в `User`.

### Ошибки стенда, найденные по пути

1. Сначала emit-арм стоял в `emit_terminator` (между `Sti` и `Return`): `plan` форму
   допускал, эмиттер возвращал `false`, и `compile_limited` выбрасывал блок.
2. В стенде не писался код по `CODE` (поле `.program(…)` — только для сообщения):
   `prepare` должен сам звать `machine.code(CODE, &program)`.
3. Кадр надо писать по адресу `state.rsp` (`DATA + 0x1000`), иначе обход читал нули.
4. На успешном выходе `EXIT_RIP` (x16) затирался загрузкой NZCV в x16 — RIP уходил в
   NZCV (`0x20000000`); NZCV грузится в `T0`, а `EXIT_RIP` — после.

## Эквивалентность

`turbo::tests::iretq_same_level_matches_the_general_step`: кадр `[CODE + 2, 0x08, 2,
DATA + 0x2000, 0x10]` в `DATA + 0x1000`, программа `48 CF F4`. Оба прогона дают один
отчёт (выход `Halted`, `instructions_executed` 2), одно состояние (`rip` `CODE + 3`,
RSP `DATA + 0x2000`, RFLAGS 2) и один COM1. Полный набор `od-machine`: 3408 прошло, 1
упал — `turbo::tests::j2d_d2_reserved_mxcsr_bits_fault_without_fp_commit`
([ISSUE-827](../KNOWN_ISSUES.md#issue-827)), к этапу не относится. Платные тесты
`firmware_board::tests::the_unified_run_with_turbo_equals_the_run_of_the_general_step`
и `turbo::tests::byte_port*` проходят.

## Замер

K3200, `tools/bench/linux_boot_perf.py record --budget 3200000000`, release-runner,
стороны чередовались в одной сессии, входы `work/cpu-core-perf/inputs`. Приоритет −5
недоступен (`sudo` требует пароль), нагрузка не контролировалась: числа
**предварительные**.

| Сторона | Прогоны, с | Медиана, с |
|---|---|---:|
| база `190a96b` (без шаблона) | 2,784 (первый, холодный) / 2,313 / 2,261 / 2,252 / 2,347 / 2,259 / 2,251 | **2,261** |
| прототип IRETQ | 2,768 (первый) / 2,209 / 2,240 / 2,241 / 2,189 / 2,154 / 2,167 | **2,209** |

Медиана упала на 2,3 % (2,261 → 2,209 с); крайние значения сторон почти не
пересекаются (2,251–2,347 против 2,154–2,241). Работа прогонов обеих сторон побитно
одинакова: `quanta` 21 477 374, `irqs_delivered` 24 523, `cpl3_retired` 190, COM1 и
NVRAM совпадают (`com1_sha256` `22a7e82a…`, `nvram_sha256` `74e0ae4a…`), то есть
разница — только время. Шаблон срабатывает только на CPL0 same-level возвратах: возврат
в user mode набор не коммитит (`commit_user` false) и он уходит в общий шаг, поэтому
2,3 % — это доля тех CPL0-возвратов, которые остались same-level.

Повторить:

```sh
python3 tools/bench/linux_boot_perf.py build --runner-only
python3 tools/bench/linux_boot_perf.py record --budget 3200000000 --label iretq
```

Сырые записи — `work/cpu-core-perf/{iretq-base,iretq}-*-3200000000.json`, в Git не
входят.

## Проверки

- `cargo test -p od-machine --lib --offline turbo` — 369 прошло, 1 упал (ISSUE-827).
- `turbo::tests::iretq_same_level_matches_the_general_step` и
  `firmware_board::tests::the_unified_run_with_turbo_equals_the_run_of_the_general_step` — зелёные.
- `cargo fmt --all -- --check` — чисто; `cargo check --workspace --all-targets --locked --offline` — без ошибок.
- `python3 tools/check_layout.py` — 14 прежних ошибок (ссылки на `work/`).

## Ограничения и открытые вопросы

- Числа предварительные: приоритет −5 не выставлен, нагрузка не контролировалась;
  для окончательного решения нужен повторный замер на спокойной машине с nice −5.
- Польза 2,3 % меньше, чем у байтовых портов (4,6 %), а объём (RAM-view, помощник,
  plan/emit, три файла тестов) сравним: по правилу «предпочитать более простое» шаблон
  стоит оставить только при подтверждении замера.
- `IRETQ` в user mode (возврат в CPL3, `SYSRET`-подобные пути) шаблона не имеет: набор
  CPL0 не коммитит смену CPL. Возвраты в user mode остаются общему шагу; `IRETQ` в
  самом наборе CPL3 (`iretq_same_level_cpl3`) в этом этапе не шаблонируется.
- `SetStepRamMemory::read/write` режут диапазон по 8 байт, но не по страницам: элемент
  кадра, пересекающий границу страницы, идёт одним 8-байтным отслеживаемым доступом, а
  обход такие доступы отказывает (`TrackedAccessError::CrossesPage`, `page_walk.rs`), как
  и qword через границу (это закреплено тестом `page_walk`). Отказ отдаётся как
  `MemoryError::Backend` → помощник возвращает 1 → инструкцию исполняет общий шаг, у
  которого свой адаптер: кадр на границе страницы работает через общий шаг, шаблон его не
  ускоряет. Оба исхода отказобезопасны, граница записана здесь.
- Независимого ревью не было (правило владельца): проверки выше — собственные.
