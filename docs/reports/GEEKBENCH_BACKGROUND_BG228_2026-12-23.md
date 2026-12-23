# BG228. Передача флагов PCMPxSTRx в Turbo JIT

23 декабря 2026 года. Принят вариант F. После BG227 медиана времени прогретого
блока на 14 программах PCMPxSTRx дополнительно снизилась на 2,10%
в Parallel TSO и на 2,26% в Interleaved Relaxed. На первом проходе
снижение составило 0,93% и 1,01%. В измеренных циклах на одно
сравнение генерируется на восемь байт меньше. На 12 кольцах без
PCMP первый проход стал дольше на 0,40% и 0,06%, после прогрева
изменения составили −0,09% и +0,03%. Влияние на общий результат
Debian Geekbench не измерялось.

## Передача результата в генератор

В [BG227](GEEKBENCH_BACKGROUND_BG227_2026-12-23.md) ускорен расчёт
самого сравнения. Здесь меняется вызов помощников PCMPISTRI, PCMPISTRM,
PCMPESTRI и PCMPESTRM из сгенерированного ARM64-кода. Расчёт результата
в `od-isa`, декодирование, доступ к памяти и набор гостевых команд прежние.

В A генератор сохраняет NZCV перед вызовом в `ctx.nzcv` и восстанавливает
его после вызова. Если помощник завершил сравнение, генератор сразу
же заменяет восстановленные флаги значением из `ctx.cmp_a`.
При выходе на общий шаг должны остаться прежние флаги.

- B пишет результат в `ctx.nzcv` только после успешного выполнения.
  В шаблоне остаётся одна пара LDR и MSR вместо двух.
- C сохраняет входное значение в контексте и возвращает итоговое NZCV
  в битах 31–28 регистра x0. Бит 0 сообщает об отказе. MSR NZCV читает
  только биты 31–28, TBNZ проверяет бит 0. Дальность условного перехода
  доходит до 32 КиБ. Если исправление смещения не помещается, генератор
  до публикации блока пробует более короткий префикс.
- D после сохранения закреплённых регистров передаёт входное NZCV
  последним аргументом. Для PCMPISTRI это x5, для остальных форм x7.
  При отказе помощник возвращает входное значение с установленным
  младшим битом. При успехе флаги сформированы из результата сравнения,
  с инверсией CF для ARM64. После MSR NZCV команда AND без записи флагов
  выделяет признак отказа для CBNZ. Это сохраняет дальность перехода
  до 1 МиБ. Сохранение флагов в контексте для этого вызова не требуется.
- E объединяет генерацию всех четырёх сравнений в `emit_pcmp`, как D.
  Как и C, использует сохранённые флаги из контекста и TBNZ.
- F использует тот же возврат в x0 и общий генератор, что E.
  Для проверки отказа применяет AND и CBNZ, как D. Эта пара сохраняет
  дальность перехода и не меняет NZCV.

При отказе чтения памяти или отсутствии состояния XMM общий шаг
получает входные флаги. PF и AF сбрасываются лишь после успешного
сравнения. Статус отказа не меняет смысл гостевых регистров и флагов.

## Проверка скорости

Те же [кольца, входные данные и контрольные программы](GEEKBENCH_BACKGROUND_BG227_2026-12-23.md#нагрузка).
База A соответствует `5981098`. Для неё повторно использован бинарный
файл G из BG227. Проверены контрольные суммы сборки, генератора,
исполнителя ISA, тестового модуля и сценария запуска. Все времена A
измерены заново рядом с каждым вариантом.

Apple M3 Max, 36 ГиБ, macOS 26.7.4 arm64, rustc 1.99.0. Тестовая
сборка release с `turbo-frame-pointer`, без LTO, с 32 блоками генерации
кода. Один поток и один TurboEngine, CPL0. В Parallel TSO передан
указатель на нулевой байт остановки. В Interleaved Relaxed его нет.

Первый проход включает декодирование, генерацию, связывание и
исполнение 256 блоков с четырьмя операциями и JMP. Проверяются
состояние и отчёт относительно интерпретатора. Время прогретого блока
получено на 16 384 исполнениях. Повторяющееся состояние проверяется
на границе кольца, дополнительно проверены 81 920 выполненных инструкций,
отсутствие новых компиляций, общих шагов и роста арены.

В каждом режиме на сценарий собраны три серии по 8, 8 и 16 соседних
пар A и варианта. Для F добавлена четвёртая серия из 32 пар
в каждом режиме для проверки колебаний на отдельных кольцах.
Сводка F для колец включает все 64 пары на сценарий.
На семи контрольных программах по 4, 4 и 8 пар.
Каждое изменение времени равно отношению медиан минус единица.
Для группы берётся медиана изменений. Победа в паре означает строго
меньшее время. У всех 928 измеренных процессов проверены UID 501 и
nice −5. В [данных](data/geekbench-bg228.json) 21 856 наблюдений.

## Результаты

В сводке PCMP означает 14 специальных сценариев. Исходный `pcmp` вынесен в отдельную строку. Группа «прочие» объединяет 12 колец без сравнения строк.

| Вариант | Режим | Группа | Первый проход | Победы | Прогретый блок | Победы |
|---|---|---|---:|---:|---:|---:|
| B | TSO | PCMP | −1,65% | 354/448 | −0,91% | 294/448 |
| B | TSO | pcmp | −1,40% | 21/32 | −1,06% | 21/32 |
| B | TSO | прочие | +0,20% | 174/384 | +0,03% | 220/384 |
| B | Relaxed | PCMP | −1,62% | 354/448 | −0,97% | 285/448 |
| B | Relaxed | pcmp | −2,24% | 25/32 | −1,05% | 20/32 |
| B | Relaxed | прочие | −0,25% | 215/384 | −0,09% | 229/384 |
| C | TSO | PCMP | −1,26% | 323/448 | −1,91% | 377/448 |
| C | TSO | pcmp | −1,22% | 25/32 | −5,51% | 32/32 |
| C | TSO | прочие | +0,39% | 145/384 | −0,08% | 243/384 |
| C | Relaxed | PCMP | −1,53% | 357/448 | −2,92% | 401/448 |
| C | Relaxed | pcmp | −1,58% | 28/32 | −5,63% | 31/32 |
| C | Relaxed | прочие | −0,26% | 209/384 | −0,04% | 201/384 |
| D | TSO | PCMP | −0,51% | 278/448 | −0,39% | 279/448 |
| D | TSO | pcmp | −1,69% | 25/32 | −4,39% | 32/32 |
| D | TSO | прочие | +0,04% | 179/384 | −0,04% | 190/384 |
| D | Relaxed | PCMP | −0,70% | 276/448 | −1,39% | 302/448 |
| D | Relaxed | pcmp | −1,67% | 28/32 | −3,88% | 31/32 |
| D | Relaxed | прочие | +0,55% | 187/384 | +0,19% | 140/384 |
| E | TSO | PCMP | −0,54% | 269/448 | −2,44% | 382/448 |
| E | TSO | pcmp | −1,01% | 27/32 | −6,82% | 32/32 |
| E | TSO | прочие | +0,84% | 120/384 | −0,01% | 189/384 |
| E | Relaxed | PCMP | −0,23% | 237/448 | −2,85% | 391/448 |
| E | Relaxed | pcmp | −1,33% | 24/32 | −6,55% | 31/32 |
| E | Relaxed | прочие | +0,55% | 130/384 | +0,02% | 184/384 |
| F | TSO | PCMP | −0,93% | 513/896 | −2,10% | 721/896 |
| F | TSO | pcmp | −1,40% | 36/64 | −5,63% | 63/64 |
| F | TSO | прочие | +0,40% | 357/768 | −0,09% | 398/768 |
| F | Relaxed | PCMP | −1,01% | 568/896 | −2,26% | 703/896 |
| F | Relaxed | pcmp | −1,47% | 38/64 | −5,25% | 63/64 |
| F | Relaxed | прочие | +0,06% | 358/768 | +0,03% | 385/768 |

### Parallel TSO

| Сценарий | Первый проход, мкс | Изменение | Прогретый блок, нс | Изменение | Победы после прогрева |
|---|---:|---:|---:|---:|---:|
| any_empty | 580,146 → 571,500 | −1,49% | 260,921 → 253,986 | −2,66% | 59/64 |
| any_full | 597,792 → 593,958 | −0,64% | 340,401 → 333,739 | −1,96% | 51/64 |
| any_short | 581,896 → 574,000 | −1,36% | 277,849 → 271,037 | −2,45% | 48/64 |
| any_words | 592,792 → 593,209 | +0,07% | 308,048 → 303,176 | −1,58% | 49/64 |
| each_full | 586,125 → 574,062 | −2,06% | 291,815 → 283,937 | −2,70% | 56/64 |
| each_short | 573,334 → 566,812 | −1,14% | 263,135 → 253,793 | −3,55% | 55/64 |
| each_words | 579,917 → 579,917 | ≈0,00% | 266,350 → 260,966 | −2,02% | 54/64 |
| explicit_bytes | 592,771 → 597,396 | +0,78% | 318,011 → 316,289 | −0,54% | 42/64 |
| ordered_full | 596,000 → 584,500 | −1,93% | 330,788 → 323,582 | −2,18% | 52/64 |
| ordered_short | 578,271 → 571,875 | −1,11% | 267,732 → 260,324 | −2,77% | 59/64 |
| ordered_words | 583,375 → 579,500 | −0,66% | 278,632 → 274,432 | −1,51% | 51/64 |
| range_full | 652,063 → 644,938 | −1,09% | 553,580 → 546,810 | −1,22% | 42/64 |
| range_short | 584,667 → 580,937 | −0,64% | 303,906 → 296,904 | −2,30% | 53/64 |
| range_words | 600,166 → 595,521 | −0,77% | 325,678 → 320,758 | −1,51% | 50/64 |
| pcmp | 555,479 → 547,688 | −1,40% | 154,011 → 145,332 | −5,63% | 63/64 |
| alu | 327,875 → 328,875 | +0,30% | 0,519 → 0,514 | −0,99% | 43/64 |
| approx | 440,084 → 442,333 | +0,51% | 6,181 → 6,195 | +0,23% | 27/64 |
| comi | 586,583 → 590,104 | +0,60% | 78,913 → 78,711 | −0,26% | 33/64 |
| load | 471,750 → 477,000 | +1,11% | 2,716 → 2,720 | +0,14% | 21/64 |
| mixed | 436,980 → 437,458 | +0,11% | 9,323 → 9,331 | +0,08% | 28/64 |
| packed | 521,250 → 523,854 | +0,50% | 9,758 → 9,767 | +0,09% | 36/64 |
| ptest | 438,500 → 437,708 | −0,18% | 3,586 → 3,581 | −0,14% | 34/64 |
| rax | 593,062 → 596,417 | +0,57% | 14,225 → 14,112 | −0,80% | 36/64 |
| rbx | 607,583 → 614,375 | +1,12% | 14,497 → 14,492 | −0,04% | 29/64 |
| scalar | 523,480 → 523,646 | +0,03% | 21,243 → 21,056 | −0,88% | 35/64 |
| sse2 | 396,479 → 395,771 | −0,18% | 1,663 → 1,668 | +0,30% | 42/64 |
| vex | 514,542 → 510,063 | −0,87% | 51,852 → 51,585 | −0,51% | 34/64 |

### Interleaved Relaxed

| Сценарий | Первый проход, мкс | Изменение | Прогретый блок, нс | Изменение | Победы после прогрева |
|---|---:|---:|---:|---:|---:|
| any_empty | 562,438 → 561,917 | −0,09% | 233,774 → 231,117 | −1,14% | 45/64 |
| any_full | 587,896 → 582,375 | −0,94% | 316,132 → 311,301 | −1,53% | 48/64 |
| any_short | 568,583 → 562,480 | −1,07% | 253,478 → 246,014 | −2,94% | 53/64 |
| any_words | 578,938 → 576,833 | −0,36% | 284,590 → 278,137 | −2,27% | 54/64 |
| each_full | 570,375 → 558,250 | −2,13% | 266,970 → 260,949 | −2,26% | 53/64 |
| each_short | 560,188 → 551,667 | −1,52% | 237,120 → 230,675 | −2,72% | 52/64 |
| each_words | 563,917 → 561,562 | −0,42% | 245,485 → 237,316 | −3,33% | 57/64 |
| explicit_bytes | 582,021 → 575,104 | −1,19% | 295,886 → 292,454 | −1,16% | 49/64 |
| ordered_full | 583,667 → 573,125 | −1,81% | 307,124 → 302,745 | −1,43% | 47/64 |
| ordered_short | 565,562 → 556,979 | −1,52% | 244,255 → 238,143 | −2,50% | 59/64 |
| ordered_words | 567,750 → 565,875 | −0,33% | 255,639 → 247,812 | −3,06% | 59/64 |
| range_full | 638,375 → 630,479 | −1,24% | 527,799 → 530,722 | +0,55% | 30/64 |
| range_short | 570,875 → 566,958 | −0,69% | 278,342 → 274,713 | −1,30% | 42/64 |
| range_words | 582,854 → 579,563 | −0,56% | 303,946 → 296,565 | −2,43% | 55/64 |
| pcmp | 547,875 → 539,812 | −1,47% | 140,214 → 132,857 | −5,25% | 63/64 |
| alu | 330,583 → 331,500 | +0,28% | 0,415 → 0,413 | −0,32% | 35/64 |
| approx | 440,417 → 442,667 | +0,51% | 6,143 → 6,144 | +0,02% | 31/64 |
| comi | 582,312 → 579,125 | −0,55% | 78,428 → 78,452 | +0,03% | 35/64 |
| load | 455,854 → 459,333 | +0,76% | 2,200 → 2,205 | +0,23% | 30/64 |
| mixed | 437,625 → 436,938 | −0,16% | 9,192 → 9,197 | +0,06% | 29/64 |
| packed | 523,458 → 521,021 | −0,47% | 9,710 → 9,726 | +0,17% | 29/64 |
| ptest | 433,396 → 433,188 | −0,05% | 3,428 → 3,426 | −0,07% | 32/64 |
| rax | 587,021 → 590,333 | +0,56% | 9,879 → 9,890 | +0,12% | 35/64 |
| rbx | 603,875 → 605,958 | +0,35% | 10,554 → 10,551 | −0,02% | 28/64 |
| scalar | 517,208 → 518,083 | +0,17% | 20,903 → 20,878 | −0,12% | 39/64 |
| sse2 | 391,521 → 390,771 | −0,19% | 1,486 → 1,483 | −0,26% | 35/64 |
| vex | 513,708 → 511,562 | −0,42% | 51,136 → 51,188 | +0,10% | 27/64 |

### Контрольные программы

По 16 пар. Время всего цикла указано в миллисекундах.

| Нагрузка | Холодный | Изменение | Прогретый | Изменение | Победы после прогрева |
|---|---:|---:|---:|---:|---:|
| cvtsi_lerp_fallback_range | 10,960 → 10,914 | −0,42% | 10,950 → 10,938 | −0,10% | 9/16 |
| cvtsi_lerp_normal | 5,787 → 5,780 | −0,12% | 5,716 → 5,744 | +0,50% | 4/16 |
| hdr_scalar_daz_ftz | 2,672 → 2,674 | +0,10% | 2,583 → 2,583 | −0,03% | 10/16 |
| legacy_sse_background_row | 22,240 → 22,267 | +0,12% | 21,995 → 21,973 | −0,10% | 9/16 |
| legacy_sse_background_row_subnormal | 18,379 → 18,390 | +0,06% | 18,225 → 18,223 | −0,01% | 9/16 |
| object_remover_sse_fpsr | 12,627 → 12,657 | +0,24% | 12,594 → 12,551 | −0,34% | 7/16 |
| vex256_background_26_instruction | 26,809 → 26,893 | +0,31% | 26,795 → 26,767 | −0,11% | 10/16 |

### Размер кода

В таблице приведены байты кода хоста для тестовой сборки release.
Для четырёх помощников сравнения и для `turbo::jit` суммируются интервалы
символов. На размеры влияют компоновка и выравнивание. В последнем
столбце показано изменение занятой арены Turbo в расчёте на одну
команду PCMPxSTRx на измеренных кольцах.

| Вариант | `__TEXT,__text` | Помощники | `turbo::jit` | Арена на команду, Δ |
|---|---:|---:|---:|---:|
| A | 25 008 444 | 916 | 502 480 | 0 |
| B | 25 007 996 | 916 | 502 032 | −8 |
| C | 25 007 228 | 900 | 501 968 | −12 |
| D | 25 006 908 | 908 | 501 136 | −12 |
| E | 25 006 396 | 900 | 501 136 | −12 |
| F | 25 006 460 | 900 | 501 200 | −8 |

В F на каждом кольце из 256 блоков с четырьмя сравнениями
освободилось 8 192 байта. Например, `any_full` в TSO занял
229 296 байт вместо 237 488, в Relaxed — 225 328 вместо 233 520.
На 12 кольцах без PCMP размеры совпали во всех сериях.
В тестовом бинарном файле сумма интервалов четырёх помощников
уменьшилась на 16 байт, а символов `turbo::jit` — на 1 280 байт.

## Выбор варианта

B даёт такой же размер генерируемого кода, как F, но меньший выигрыш
после прогрева. В первой серии B в Relaxed медиана времени 14 программ
даже выросла на 1,16%. У C и E получился более компактный код. В E
он дополнительно сокращает время на коротких кольцах, но требует
дробить блок из проверочного примера ниже. В D сохранена дальность
перехода, добавлен ещё один аргумент помощников и получен меньший
выигрыш по медиане. Каждый вариант сравнивался со своей серией A.
Прямого парного сравнения других вариантов между собой не было.

F сохраняет исходную дальность перехода. В четырёх сериях медиана времени
прогретых сравнений изменилась на −1,51%, −2,13%, −1,92% и −2,34%
в TSO, на −1,10%, −1,61%, −2,26% и −2,14% в Relaxed. В TSO уменьшилась
медиана всех 14 сценариев, в Relaxed у 13 из 14. На исходном `pcmp`
из BG226 снижение составило 5,63% и 5,25%, выиграны по 63 из 64 пар.

## Ограничения

В первых 32 парах F увеличил прогретое время `approx` и `mixed` в TSO
на 2,10% и 1,41%. На дополнительных 32 парах изменения близки к нулю
и −0,08%. Для `range_full` в Relaxed рост на 1,03% в первых 32 парах
сменился снижением на 0,28% в следующих. По всем 64 парам остался рост
на 0,55%, с выигрышем в 30 парах. В семи контрольных программах медиана
изменений составила +0,10% на холодном исполнении и −0,10% на прогретом.
У прогретого `cvtsi_lerp_normal` рост на 0,50% при четырёх победах
из 16. Время первого прохода колец без PCMP выросло по медиане
на 0,40% в TSO и 0,06% в Relaxed. Причина колебаний не установлена.

В опыте один движок и синтетические программы. Вклад сравнений строк
в реальные приложения не оценивался. Для оценки общего эффекта нужны
трассы полной сборки раннера. [Прогон Debian на четырёх vCPU](GEEKBENCH_BACKGROUND_BG222_2026-12-23.md#debian-4vcpu)
относится к более ранней версии `d97a693`.

## Проверка реализации

Добавлены две проверки в `od-machine`. Первая задаёт флаги через CMP,
выполняет каждую из четырёх команд сравнения и проверяет SETB и SETE.
Отдельный путь вызывает #PF при чтении второго операнда следующей
команды. Проверяются адрес сбоя, RIP, флаги на стеке обработчика
и число выполненных команд. Вторая проверка ставит PCMPISTRI перед
31 MPSADBW и 32 MOVUPS с чтением из памяти. Код обработки промахов
MOVUPS расположен после выхода по бюджету и перед выходом по отказу
PCMP. До первого выхода хватает дальности TBNZ, до второго уже нет.
В E обе модели памяти
выполнили все 64 команды в Turbo, но скомпилировали по два блока.
В принятом варианте проверяется также выполнение в одном блоке.

В `cargo test --locked --offline -p od-machine --lib` с фильтрами
`turbo::`, `page_walk::` и `physical_memory::` и
`CARGO_PROFILE_TEST_DEBUG=0` прошли по 847 тестов с
`--features turbo-frame-pointer` и `--no-default-features`.
В обоих запусках по 18 тестов помечены `ignored`. На измеренной
сборке F в release прошли восемь существующих тестов с фильтрами
`pcmp`, `sse4`, `sse_forms_match_the_general` и
`template_variant_is_admitted`. Новые тесты в измеряемый стенд
не добавлялись.

Прошли `cargo fmt --all -- --check` и `cargo check --workspace
--locked --offline --all-targets` со стандартными функциями и
с `--no-default-features`. Проверены структура проекта, ссылки,
синтаксис команд, данные 928 процессов по журналам, патчи B–F
в обе стороны и восстановление по 68 обратным патчам с проверкой
контрольных сумм.

## Воспроизведение

Из корня BG228 сохраните [стенд](data/geekbench-bg227-probe.rs.txt),
[сценарий](data/geekbench-bg227-control.py.txt), [скрипт подсчёта](data/geekbench-bg218-sites.py.txt)
и [скрипт проверки вызовов](data/geekbench-bg227-calls.py.txt).

- B — [генератор](data/geekbench-bg228-b-jit.patch) и [помощники](data/geekbench-bg228-b-mod.patch).
- C — [генератор](data/geekbench-bg228-c-jit.patch) и [помощники](data/geekbench-bg228-c-mod.patch).
- D — [генератор](data/geekbench-bg228-d-jit.patch) и [помощники](data/geekbench-bg228-d-mod.patch).
- E — [генератор](data/geekbench-bg228-e-jit.patch) и [помощники](data/geekbench-bg228-e-mod.patch).
- F — [генератор](data/geekbench-bg228-jit.patch) и [помощники](data/geekbench-bg228-mod.patch).

```sh
set -eu
lab=$(mktemp -d /tmp/bg228.XXXXXXXX)
export lab
data=docs/reports/data
cp "$data/geekbench-bg227-probe.rs.txt" "$lab/probe.rs"
cp "$data/geekbench-bg227-control.py.txt" "$lab/control.py"
cp "$data/geekbench-bg218-sites.py.txt" "$lab/sites.py"
cp "$data/geekbench-bg227-calls.py.txt" "$lab/calls.py"
cp "$data/geekbench-bg228-b-jit.patch" "$lab/b-jit.patch"
cp "$data/geekbench-bg228-b-mod.patch" "$lab/b-mod.patch"
cp "$data/geekbench-bg228-c-jit.patch" "$lab/c-jit.patch"
cp "$data/geekbench-bg228-c-mod.patch" "$lab/c-mod.patch"
cp "$data/geekbench-bg228-d-jit.patch" "$lab/d-jit.patch"
cp "$data/geekbench-bg228-d-mod.patch" "$lab/d-mod.patch"
cp "$data/geekbench-bg228-e-jit.patch" "$lab/e-jit.patch"
cp "$data/geekbench-bg228-e-mod.patch" "$lab/e-mod.patch"
cp "$data/geekbench-bg228-jit.patch" "$lab/jit.patch"
cp "$data/geekbench-bg228-mod.patch" "$lab/mod.patch"
echo "$lab"
```

В отдельной чистой копии `5981098` из корня выполните сборку с тем
же `lab`. Все варианты используют один и тот же стенд.

```sh
set -eu
src=crates/od-machine/src/turbo
cp "$src/tests.rs" "$lab/tests-main.rs"
printf '\n' >> "$src/tests.rs"
cat "$lab/probe.rs" >> "$src/tests.rs"
cp "$src/jit.rs" "$lab/jit-A.rs"
cp "$src/mod.rs" "$lab/mod-A.rs"
for arm in A B C D E F; do
    cp "$lab/jit-A.rs" "$src/jit.rs"
    cp "$lab/mod-A.rs" "$src/mod.rs"
    case "$arm" in
        B) git apply "$lab/b-jit.patch" "$lab/b-mod.patch" ;;
        C) git apply "$lab/c-jit.patch" "$lab/c-mod.patch" ;;
        D) git apply "$lab/d-jit.patch" "$lab/d-mod.patch" ;;
        E) git apply "$lab/e-jit.patch" "$lab/e-mod.patch" ;;
        F) git apply "$lab/jit.patch" "$lab/mod.patch" ;;
    esac
    CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=32 \
        cargo test --release --locked --offline -p od-machine \
        --features turbo-frame-pointer --lib --no-run > "$lab/build-$arm.log" 2>&1
    cp "$(sed -n 's/.*Executable unittests .* (\(.*\))/\1/p' "$lab/build-$arm.log")" "$lab/test-$arm"
    python3 -B "$lab/sites.py" "$lab/test-$arm" > "$lab/sites-$arm.json"
    python3 -B "$lab/calls.py" "$lab/test-$arm" > "$lab/calls-$arm.json"
done
cp "$lab/jit-A.rs" "$src/jit.rs"
cp "$lab/mod-A.rs" "$src/mod.rs"
cp "$lab/tests-main.rs" "$src/tests.rs"
```

Серия `p` означает Parallel TSO, `r` — Interleaved Relaxed,
`c` — семь дополнительных программ. В [данных](data/geekbench-bg228.json)
порядок элементов массивов задаёт `order`. Значения, одинаковые
для всех процессов в серии, записаны один раз.

```sh
set -eu
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ABBABAABBAABABBA p1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ABBABAABBAABABBA r1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ABBABAAB c1B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel BAABABBAABBABAAB p2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed BAABABBAABBABAAB r2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls BAABABBA c2B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ABBABAABBAABABBABAABABBAABBABAAB p3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ABBABAABBAABABBABAABABBAABBABAAB r3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ABBABAABBAABABBA c3B"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ACCACAACCAACACCA p1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ACCACAACCAACACCA r1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ACCACAAC c1C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel CAACACCAACCACAAC p2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed CAACACCAACCACAAC r2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls CAACACCA c2C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ACCACAACCAACACCACAACACCAACCACAAC p3C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ACCACAACCAACACCACAACACCAACCACAAC r3C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ACCACAACCAACACCA c3C"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ADDADAADDAADADDA p1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ADDADAADDAADADDA r1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ADDADAAD c1D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel DAADADDAADDADAAD p2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed DAADADDAADDADAAD r2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls DAADADDA c2D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel ADDADAADDAADADDADAADADDAADDADAAD p3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed ADDADAADDAADADDADAADADDAADDADAAD r3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls ADDADAADDAADADDA c3D"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AEEAEAAEEAAEAEEA p1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AEEAEAAEEAAEAEEA r1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls AEEAEAAE c1E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel EAAEAEEAAEEAEAAE p2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed EAAEAEEAAEEAEAAE r2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls EAAEAEEA c2E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AEEAEAAEEAAEAEEAEAAEAEEAAEEAEAAE p3E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AEEAEAAEEAAEAEEAEAAEAEEAAEEAEAAE r3E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls AEEAEAAEEAAEAEEA c3E"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AFFAFAAFFAAFAFFA p1F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AFFAFAAFFAAFAFFA r1F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls AFFAFAAF c1F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel FAAFAFFAAFFAFAAF p2F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed FAAFAFFAAFFAFAAF r2F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls FAAFAFFA c2F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AFFAFAAFFAAFAFFAFAAFAFFAAFFAFAAF p3F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AFFAFAAFFAAFAFFAFAAFAFFAAFFAFAAF r3F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls AFFAFAAFFAAFAFFA c3F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AFFAFAAFFAAFAFFAFAAFAFFAAFFAFAAFAFFAFAAFFAAFAFFAFAAFAFFAAFFAFAAF p4F"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AFFAFAAFFAAFAFFAFAAFAFFAAFFAFAAFAFFAFAAFFAAFAFFAFAAFAFFAAFFAFAAF r4F"
```
