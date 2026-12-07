# REG-PIN этап 8: шаблон `MOV m16, Sreg` (2026-12-06)

Ветка `perf/iretq-template`, worktree `.claude/worktrees/perf-iretq`, база — коммит
`039b902` (REG-PIN этап 7, 16-байтные обращения через границу). Взят пункт профиля
медленных выходов W20: `MOV m16, Sreg` — 1,6 % времени после медленных выходов
этапа 4 ([ISSUE-817](../KNOWN_ISSUES.md#issue-817)). Замер **не выполнен** — см.
раздел «Замер». Ревью не выполнялось: владелец проекта исключил его для этой
подзадачи (2026-12-06).

## Что сделано

Форма `[REX] 8C /r` с операндом в памяти (`MovSregStore { dst: Memory, sreg }`,
16 бит через плоский DS) получила шаблон (`crates/od-machine/src/turbo/jit.rs`).
Регистровая форма (`8C /r` с `mod == 11`) шаблон уже имела.

- `plan`: `Straight`, `reads: 0`, `writes: 0`, `can_exit: true` — селектор из
  контекста может быть не смоделирован (ворота), обращение к памяти может
  отказать; флаги не меняются. План допускает только `dst.size == Word`,
  `sreg <= 5`, `mem_ok` (плоский DS, 64-битный адрес) и `segment: None`: форма с
  префиксом FS/GS (адрес через базу сегмента) остаётся общему шагу, как и
  остальные FS/GS-операнды (правило плана `mem_ok`).
- Шаблон: видимый селектор из контекста (`ctx.selectors`, копия на старте прогона;
  бит 16 — «смоделирован»), ворота `tbz` бита 16 на выход до инструкции, маска
  16 бит, адрес плоского DS (`address`) и 16-битная запись (`store_mem(2, …)`) —
  тот же путь, что у остальных скалярных записей шаблонов (включая обращение
  через границу страницы и отказ на наблюдаемой странице).
- Порядок эффектов общий шаг и шаблон совпадают: сначала адрес и ворота (ничего
  не изменено), затем запись. Селектор — `visible_selector` общего шага: значение
  из состояния, без маскирования RPL/TI.

## Границы

- Только CPL0/CPL3 формы, которые допускает общий шаг (`set_cpl`): обе ветки
  режима (`Supervisor` и `User`) получают шаблон, как и регистровая форма.
- Префикс FS/GS на форме с памятью (`8C /r` с `64`/`65`) остаётся общему шагу:
  шаблон адресует через плоский DS.
- `66 8C /r` (профильный декодер) даёт ту же операцию `MovSregStore` с `Word` и
  тем же шаблоном.
- Регистровая форма и `MOV RAX, FS/GS` не менялись.
- `#AC` шаблон не проверяет, и это не пропуск: при CR0.AM = 1 и RFLAGS.AC = 1
  режим прогона — `UserNoCode` (`CodeMode::of`, ADR-0023 решение 7), сгенерированного
  кода нет вовсе, и инструкцию исполняет общий шаг со своим `alignment_check`
  (`crates/od-isa/src/execute.rs`); на CPL0 `#AC` не возникает (`alignment_check_fault`
  требует Ring3). Покрыто тестами `alignment_check_of_an_sse_part_at_cpl3_runs_no_generated_code`
  и `alignment_check_of_a_lock_form_at_cpl3_runs_no_generated_code`.

## Тесты

| Тест | Что покрывает |
|---|---|
| `turbo::tests::moves_and_extensions_match_the_general_step` (дополнен) | Семейство `sreg`: 18 вариантов регистровой формы и 12 вариантов формы с памятью (6 сегментов × 2 базы; иногда последние байты страницы), 4 зерна, оба порядка памяти, полное сравнение состояния |
| `turbo::tests::cpl3::moves_and_extensions_match_the_general_step_at_cpl3` (дополнен) | То же на CPL3 |
| `turbo::tests::mov_sreg_memory_edges_match_the_general_step` | Все 6 сегментов: запись в последнем байте страницы (через границу, `general_steps == 1` — инструкцию сделал сгенерированный код), в непредставленную страницу, из страницы только для чтения, в ROM и в окно таблицы страниц (общий шаг ругает #PF, шаблон отказывает до записи) |
| `turbo::tests::every_template_variant_is_admitted_as_declared` | Декларация `jit: yes` семейства `sreg` |

Проверки: `cargo test -p od-machine --lib -- mov_sreg` — 2 passed (второй —
`linux_direct::tests::mov_sreg_store_reads_loaded_selectors_and_writes_two_bytes_at_the_gs_base`,
существовал); `cargo test -p od-machine --lib -- moves_and_extensions` — 2 passed;
`cargo test -p od-machine --lib --offline` — см. раздел «Проверки» ниже;
`cargo fmt --all -- --check` — чисто; `cargo check -p od-machine --offline` —
собирается; `python3 tools/check_layout.py` — 14 `ERROR` (все — ссылки на `work/`,
каталог вне Git; те же, что на базе).

## Проверки

| Команда | Результат |
|---|---|
| `cargo test -p od-machine --lib -- mov_sreg` | 2 passed |
| `cargo test -p od-machine --lib -- moves_and_extensions` | 2 passed |
| `cargo test -p od-machine --lib --offline` | 3403 passed, 1 failed — `turbo::tests::j2d_d2_reserved_mxcsr_bits_fault_without_fp_commit`, падает и на базе ([ISSUE-827](../KNOWN_ISSUES.md#issue-827)) |
| `cargo fmt --all -- --check` | чисто |
| `cargo check -p od-machine --offline` | собирается |
| `python3 tools/check_layout.py` | 14 `ERROR` — те же, что на базе |

## Замер

Не выполнен. W20 требует носителей Windows из `work/` (не входят в Git, в worktree
их нет). Число профиля (1,6 % времени после медленных выходов этапа 4) —
**верхняя граница гипотезы**, не заявленное ускорение. Следующий шаг — W20, три
прогона, медиана, сравнение артефактов по правилу K4
([BENCHMARKS.md](../testing/BENCHMARKS.md)).

## Ревью

Независимое ревью не выполнялось по указанию владельца проекта (2026-12-06).
Независимый ревьюер не запускался. Владелец передал два замечания внешнего ревью
(неблокирующие), оба учтены:

1. «Пропуск `#AC` (2-байтовая запись при CR0.AM + RFLAGS.AC в CPL3) — стоит завести
   в KNOWN_ISSUES одной записью на весь класс» — **замечание снято**: пропуска нет.
   При CR0.AM = 1 и RFLAGS.AC = 1 режим прогона — `UserNoCode` (`CodeMode::of`,
   ADR-0023 решение 7): сгенерированного кода нет вовсе, и инструкцию исполняет
   общий шаг со своим `alignment_check`; на CPL0 `#AC` не возникает
   (`alignment_check_fault` требует Ring3). Покрыто тестами
   `turbo::tests::cpl3::alignment_check_of_an_sse_part_at_cpl3_runs_no_generated_code`
   и `turbo::tests::cpl3::alignment_check_of_a_lock_form_at_cpl3_runs_no_generated_code`.
   Утверждение первого варианта отчёта («шаблоны скалярных записей `#AC` не
   проверяют») было неверным и убрано из «Что осталось»; запись в KNOWN_ISSUES не
   заводилась, чтобы не выдавать предположение за подтверждённый дефект.
2. «Замер не выполнен и не заявлен (1,6 % — верхняя граница)» — учтено, раздел
   «Замер» оставлен как есть.

До приёмки — полное ревью затронутой части (план `MovSregStore` с памятью,
шаблон) по правилам [AGENTS.md](../../AGENTS.md), затем замер.

## Что осталось

- `IRETQ` ([ISSUE-819](../KNOWN_ISSUES.md#issue-819)) — по-прежнему главный
  пункт профиля (5,2 % W20 и 35 % K3200); порты (11,3 % W20 и 54 % K3200),
  записи CR3 (7,7 %) и CR4 (9,7 %), отказы на наблюдаемых страницах (25,8 %),
  быстрый путь по TLB для повторов 16-байтных обращений через границу
  ([ISSUE-829](../KNOWN_ISSUES.md#issue-829)).

