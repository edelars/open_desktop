# BG227. Сравнение строк PCMPxSTRx в Turbo JIT

23 декабря 2026 года. Принят вариант G. На 14 программах PCMPxSTRx медиана времени
прогретого блока снизилась на 32,79% в Parallel TSO и 34,62%
в Interleaved Relaxed. G выиграл все 896 пар этих измерений.
На первом проходе снижение составило 4,69% и 6,17%.
На 12 кольцах без строковых сравнений первый проход стал дольше
на 0,43% и 0,26%. После прогрева изменения составили −0,01% и +0,04%.
Размер блоков в арене не изменился. Влияние на общий результат
Debian Geekbench не измерялось.

## Что изменено

В `f06a002` (A) `pcmp_string` перебирает 16 позиций для байтов и
8 для слов. На каждом сравнении он проверяет, действительны ли
элементы обеих строк. Этот же расчёт применяет Turbo через
`pcmpistri_helper`, `pcmpstrx_helper` и их варианты с операндом
в памяти. Выход на общий шаг для вычисления результата не требуется.

Вариант B задаёт границы циклов по фактическим длинам. Для Equal Any
сравниваются только действительные элементы. В Ranges используются
полные пары границ первой строки с учётом знака операндов. В Equal Each
совпадения ищутся в общей части, а хвост, где оба операнда уже
недействительны, сразу получает единицы. В Equal Ordered сравниваются
срезы. Пустая первая строка совпадает во всех позициях. Если вторая
строка заканчивается до края регистра, совпадение должно уместиться
целиком. На самом краю регистра разрешено сравнение общего префикса.

В C сохранены эти границы. В Equal Any элемент второй строки повторяется
по всему `u128` и сравнивается с первой строкой через XOR. Нулевой
элемент разности означает совпадение. При вычитании повторённых единиц
заём может отметить и более старший элемент. Для проверки существования
нуля это допустимо, потому что заём начинается с нулевого элемента,
а недействительные позиции находятся после действительных. В Equal
Ordered сдвигаются первая строка и маска её значащих битов. За пределами
регистра биты отбрасываются. При пустой первой строке сдвигов нет.

В C внутренний результат содержит индекс, биты сравнения и флаги.
Разворачивание битов в XMM вынесено в `PcmpString::mask`. Интерпретатор
вызывает его только для команд, возвращающих маску. Контракт
`pcmp_string_result` для Turbo сохранился. Обёртка допускает встраивание
в вызывающий код, где компилятор может исключить ненужный результат.

У C [анализ прямых вызовов](data/geekbench-bg227-calls.py.txt)
показал, что оба помощника PCMPISTRI всё ещё обращаются как к
`pcmp_string`, так и к `PcmpString::mask`. В D эта функция помечена
`#[inline]`. Компактная маска формируется расширением числа нулями,
а полная записывается за один проход по 16 байтам. Для слов один бит
управляет двумя байтами. Вычитание бита из нуля по модулю
256 даёт `00` либо `FF`.

Вариант E сдвигает накопленные шаблон и маску в Equal Ordered
на 8 или 16 бит после каждой позиции. В D оба значения вычислялись
заново с переменным сдвигом.

В C, D и E деление `u128::MAX` на число, зависящее от ширины элемента,
привело к вызову `__udivti3` при вычислении маски повторения в Equal Any.
В F для каждого размера задана отдельная константа. Остальной расчёт
совпадает с E.

G сохраняет те же алгоритмы F, но возвращает индекс, маску и флаги
сразу, как в A. Все изменения G сосредоточены в `pcmp_string`.
Этот вариант проверяет, насколько полезно отделять разворачивание
маски при такой реализации.

Гостевых команд не добавлено. Декодирование, чтение памяти, проверки
доступности XMM и генератор ARM64 остаются прежними.

## Нагрузка

Apple M3 Max, 36 ГиБ, macOS 26.7.4 arm64, rustc 1.99.0. Тестовая
сборка `od-machine` в режиме release с `turbo-frame-pointer`, без LTO,
с 32 блоками генерации кода. Один TurboEngine, один поток, CPL0.
В Parallel TSO указатель на флаг остановки ведёт на нулевой байт.
В Interleaved Relaxed этот указатель не передаётся.

Первый проход включает декодирование, компиляцию, связывание и
выполнение 256 блоков на четырёх страницах. Адреса идут с шагом 64 байта.
В каждом блоке четыре операции и прямой JMP. После полного оборота
состояние и отчёт сравниваются с интерпретатором. В прогретой части
измеряются 16 384 блока (81 920 инструкций). Входы подобраны так,
чтобы состояние повторялось после полного оборота. Проверяются
состояние на границе кольца, число инструкций, отсутствие новых
компиляций, переходов на общий шаг и роста арены. Полный отчёт
прогретой части отдельно с интерпретатором не сравнивался.

В 14 новых кольцах четыре раза выполняется одна форма PCMPxSTRx.
Первый операнд всегда XMM1. Второй попеременно берётся из XMM2
и памяти по RBX, данные совпадают. Длины явных форм заданы через
EAX = −5 и EDX = 14. Входные байты приведены в [стенде](data/geekbench-bg227-probe.rs.txt).

| Сценарий | Команда | imm8, hex | Длины первой и второй строки |
|---|---|---|---|
| any_empty | PCMPISTRI | 00 | 0 и 0 байт |
| any_short | PCMPISTRI | 10 | 3 и 6 байт |
| any_full | PCMPISTRI | 40 | 16 и 16 байт |
| any_words | PCMPISTRM | 71 | 8 и 8 слов |
| range_short | PCMPISTRI | 04 | 3 и 6 байт |
| range_full | PCMPISTRI | 46 | 16 и 16 байт |
| range_words | PCMPESTRM | 77 | 5 и 8 слов |
| each_short | PCMPISTRI | 18 | 3 и 6 байт |
| each_full | PCMPISTRI | 48 | 16 и 16 байт |
| each_words | PCMPESTRI | 39 | 5 и 8 слов |
| ordered_short | PCMPISTRI | 0C | 3 и 6 байт |
| ordered_full | PCMPISTRI | 4C | 16 и 16 байт |
| ordered_words | PCMPESTRM | 0D | 5 и 8 слов |
| explicit_bytes | PCMPESTRI | 50 | 5 и 14 байт |

Повторены также 13 программ [BG226](GEEKBENCH_BACKGROUND_BG226_2026-12-23.md).
В `pcmp` значения 4,0 и 8,0 в формате f32 начинаются с нулевого байта.
Для четырёх PCMPISTRI это две пустые строки. Память читается один
раз за блок. Ещё семь контрольных программ измерены отдельно.

В каждой соседней паре запусков присутствуют A и один вариант. На кольцо
приходится 8, 8 и 16 пар в трёх сериях каждого режима, на контрольную
программу 4, 4 и 8 пар. Начало списка колец меняется между парами.
Для каждого случая рассчитано отношение медиан времени варианта и A
минус единица, затем медиана изменений по случаям группы. Победа
означает строго меньшее время внутри пары. В [данных](data/geekbench-bg227.json)
сохранены времена в наносекундах и параметры запусков.
Для G в сценарии запуска расширен только список разрешённых меток
с `ABCDEF` до `ABCDEFG`. Контрольные суммы обеих версий сохранены.

В основной и дополнительной сериях проверены UID 501 и nice −5
для всех 1 024 измеренных процессов. Собрано 22 528 наблюдений.
Подробные таблицы для режимов и контрольных программ сравнивают A и G.

## Результаты

В сводке PCMP означает 14 новых сценариев. Исходный `pcmp` вынесен в отдельную строку. Группа «прочие» объединяет 12 колец без сравнения строк.

| Вариант | Режим | Группа | Первый проход | Победы | Прогретый блок | Победы |
|---|---|---|---:|---:|---:|---:|
| B | TSO | PCMP | −4,46% | 351/448 | −28,47% | 383/448 |
| B | TSO | pcmp | −2,02% | 26/32 | −20,25% | 32/32 |
| B | TSO | прочие | +0,12% | 181/384 | ≈0,00% | 187/384 |
| B | Relaxed | PCMP | −4,94% | 368/448 | −30,32% | 383/448 |
| B | Relaxed | pcmp | −1,38% | 24/32 | −21,16% | 32/32 |
| B | Relaxed | прочие | −0,04% | 192/384 | +0,05% | 182/384 |
| C | TSO | PCMP | −4,80% | 400/448 | −30,69% | 433/448 |
| C | TSO | pcmp | −2,39% | 27/32 | −21,54% | 32/32 |
| C | TSO | прочие | +0,31% | 178/384 | −0,06% | 214/384 |
| C | Relaxed | PCMP | −5,21% | 395/448 | −33,55% | 431/448 |
| C | Relaxed | pcmp | −1,27% | 26/32 | −21,87% | 32/32 |
| C | Relaxed | прочие | +0,52% | 154/384 | +0,08% | 153/384 |
| D | TSO | PCMP | −4,58% | 408/448 | −32,82% | 442/448 |
| D | TSO | pcmp | −1,88% | 25/32 | −30,59% | 32/32 |
| D | TSO | прочие | +1,42% | 94/384 | −0,06% | 216/384 |
| D | Relaxed | PCMP | −5,70% | 427/448 | −36,24% | 445/448 |
| D | Relaxed | pcmp | −2,13% | 28/32 | −31,15% | 32/32 |
| D | Relaxed | прочие | +0,48% | 147/384 | −0,02% | 192/384 |
| E | TSO | PCMP | −5,45% | 420/448 | −32,20% | 448/448 |
| E | TSO | pcmp | −2,31% | 28/32 | −31,00% | 32/32 |
| E | TSO | прочие | +0,84% | 121/384 | −0,04% | 197/384 |
| E | Relaxed | PCMP | −6,25% | 422/448 | −36,01% | 447/448 |
| E | Relaxed | pcmp | −0,88% | 28/32 | −31,54% | 32/32 |
| E | Relaxed | прочие | +0,75% | 125/384 | −0,06% | 194/384 |
| F | TSO | PCMP | −5,17% | 414/448 | −32,64% | 448/448 |
| F | TSO | pcmp | −1,42% | 23/32 | −29,89% | 32/32 |
| F | TSO | прочие | +1,12% | 115/384 | +0,02% | 193/384 |
| F | Relaxed | PCMP | −5,34% | 418/448 | −35,89% | 447/448 |
| F | Relaxed | pcmp | −1,57% | 29/32 | −31,98% | 32/32 |
| F | Relaxed | прочие | +0,64% | 143/384 | −0,04% | 189/384 |
| G | TSO | PCMP | −4,69% | 402/448 | −32,79% | 448/448 |
| G | TSO | pcmp | −2,25% | 28/32 | −27,10% | 32/32 |
| G | TSO | прочие | +0,43% | 160/384 | −0,01% | 175/384 |
| G | Relaxed | PCMP | −6,17% | 426/448 | −34,62% | 448/448 |
| G | Relaxed | pcmp | −2,89% | 28/32 | −26,97% | 32/32 |
| G | Relaxed | прочие | +0,26% | 206/384 | +0,04% | 166/384 |

### Parallel TSO

| Сценарий | Первый проход, мкс | Изменение | Прогретый блок, нс | Изменение | Победы после прогрева |
|---|---:|---:|---:|---:|---:|
| any_empty | 578,833 → 573,417 | −0,94% | 289,079 → 260,084 | −10,03% | 32/32 |
| any_full | 742,000 → 591,375 | −20,30% | 909,941 → 337,620 | −62,90% | 32/32 |
| any_short | 605,042 → 576,375 | −4,74% | 411,601 → 277,387 | −32,61% | 32/32 |
| any_words | 651,042 → 587,458 | −9,77% | 554,521 → 308,074 | −44,44% | 32/32 |
| each_full | 608,042 → 581,896 | −4,30% | 425,439 → 294,738 | −30,72% | 32/32 |
| each_short | 601,938 → 574,000 | −4,64% | 395,758 → 265,285 | −32,97% | 32/32 |
| each_words | 596,375 → 578,417 | −3,01% | 342,522 → 268,967 | −21,47% | 32/32 |
| explicit_bytes | 728,104 → 592,354 | −18,64% | 864,553 → 320,202 | −62,96% | 32/32 |
| ordered_full | 601,375 → 593,292 | −1,34% | 375,237 → 333,207 | −11,20% | 32/32 |
| ordered_short | 589,250 → 577,083 | −2,06% | 347,762 → 271,598 | −21,90% | 32/32 |
| ordered_words | 587,958 → 581,855 | −1,04% | 309,606 → 281,317 | −9,14% | 32/32 |
| range_full | 927,208 → 647,292 | −30,19% | 1644,344 → 554,181 | −66,30% | 32/32 |
| range_short | 713,083 → 582,563 | −18,30% | 809,392 → 305,049 | −62,31% | 32/32 |
| range_words | 672,875 → 596,020 | −11,42% | 647,811 → 328,490 | −49,29% | 32/32 |
| pcmp | 559,562 → 546,958 | −2,25% | 207,745 → 151,440 | −27,10% | 32/32 |
| alu | 328,188 → 324,833 | −1,02% | 0,521 → 0,520 | −0,25% | 15/32 |
| approx | 437,605 → 440,583 | +0,68% | 6,177 → 6,176 | −0,02% | 16/32 |
| comi | 578,646 → 581,271 | +0,45% | 77,716 → 77,590 | −0,16% | 18/32 |
| load | 468,042 → 468,042 | ≈0,00% | 2,714 → 2,714 | ≈0,00% | 16/32 |
| mixed | 432,042 → 433,728 | +0,39% | 9,319 → 9,319 | ≈0,00% | 11/32 |
| packed | 515,688 → 519,271 | +0,69% | 9,752 → 9,768 | +0,17% | 9/32 |
| ptest | 432,333 → 432,084 | −0,06% | 3,586 → 3,583 | −0,07% | 16/32 |
| rax | 587,355 → 591,333 | +0,68% | 13,968 → 13,980 | +0,08% | 14/32 |
| rbx | 599,167 → 603,937 | +0,80% | 14,488 → 14,477 | −0,08% | 17/32 |
| scalar | 515,979 → 518,083 | +0,41% | 21,024 → 21,025 | +0,01% | 16/32 |
| sse2 | 389,062 → 390,812 | +0,45% | 1,664 → 1,666 | +0,08% | 15/32 |
| vex | 505,604 → 506,291 | +0,14% | 51,019 → 51,010 | −0,02% | 12/32 |

### Interleaved Relaxed

| Сценарий | Первый проход, мкс | Изменение | Прогретый блок, нс | Изменение | Победы после прогрева |
|---|---:|---:|---:|---:|---:|
| any_empty | 569,542 → 558,229 | −1,99% | 261,233 → 233,045 | −10,79% | 32/32 |
| any_full | 733,938 → 575,771 | −21,55% | 879,810 → 316,655 | −64,01% | 32/32 |
| any_short | 596,333 → 559,875 | −6,11% | 382,549 → 253,156 | −33,82% | 32/32 |
| any_words | 637,771 → 571,417 | −10,40% | 529,901 → 285,515 | −46,12% | 32/32 |
| each_full | 597,084 → 564,417 | −5,47% | 402,702 → 268,505 | −33,32% | 32/32 |
| each_short | 590,125 → 553,438 | −6,22% | 370,169 → 239,073 | −35,42% | 32/32 |
| each_words | 579,896 → 559,188 | −3,57% | 319,177 → 247,243 | −22,54% | 32/32 |
| explicit_bytes | 713,708 → 573,354 | −19,67% | 836,964 → 296,655 | −64,56% | 32/32 |
| ordered_full | 587,625 → 574,104 | −2,30% | 346,748 → 308,484 | −11,04% | 32/32 |
| ordered_short | 577,833 → 557,958 | −3,44% | 322,206 → 245,509 | −23,80% | 32/32 |
| ordered_words | 571,333 → 557,792 | −2,37% | 286,344 → 256,585 | −10,39% | 32/32 |
| range_full | 916,042 → 632,645 | −30,94% | 1622,205 → 528,018 | −67,45% | 32/32 |
| range_short | 696,292 → 565,312 | −18,81% | 781,492 → 278,620 | −64,35% | 32/32 |
| range_words | 656,792 → 573,854 | −12,63% | 627,391 → 306,389 | −51,16% | 32/32 |
| pcmp | 555,542 → 539,479 | −2,89% | 191,349 → 139,750 | −26,97% | 32/32 |
| alu | 329,000 → 330,438 | +0,44% | 0,417 → 0,416 | −0,30% | 15/32 |
| approx | 444,458 → 440,979 | −0,78% | 6,135 → 6,134 | −0,02% | 15/32 |
| comi | 578,396 → 579,812 | +0,24% | 77,323 → 77,325 | ≈0,00% | 18/32 |
| load | 454,438 → 453,021 | −0,31% | 2,204 → 2,207 | +0,17% | 13/32 |
| mixed | 433,708 → 431,458 | −0,52% | 9,191 → 9,195 | +0,04% | 13/32 |
| packed | 515,375 → 517,354 | +0,38% | 9,707 → 9,708 | +0,01% | 12/32 |
| ptest | 432,438 → 430,562 | −0,43% | 3,429 → 3,427 | −0,07% | 17/32 |
| rax | 584,271 → 585,896 | +0,28% | 9,858 → 9,884 | +0,26% | 12/32 |
| rbx | 602,042 → 604,125 | +0,35% | 10,596 → 10,743 | +1,39% | 12/32 |
| scalar | 509,646 → 511,083 | +0,28% | 20,744 → 20,765 | +0,10% | 11/32 |
| sse2 | 387,354 → 390,104 | +0,71% | 1,485 → 1,486 | +0,09% | 16/32 |
| vex | 509,438 → 509,563 | +0,02% | 50,555 → 50,577 | +0,04% | 12/32 |

### Контрольные программы

По 16 пар. Время всего цикла указано в миллисекундах.

| Нагрузка | Холодный | Изменение | Прогретый | Изменение | Победы после прогрева |
|---|---:|---:|---:|---:|---:|
| cvtsi_lerp_fallback_range | 10,017 → 9,990 | −0,27% | 9,957 → 9,979 | +0,22% | 8/16 |
| cvtsi_lerp_normal | 5,261 → 5,258 | −0,04% | 5,502 → 5,434 | −1,24% | 10/16 |
| hdr_scalar_daz_ftz | 2,559 → 2,560 | +0,04% | 2,535 → 2,537 | +0,10% | 8/16 |
| legacy_sse_background_row | 21,968 → 21,973 | +0,02% | 21,775 → 21,777 | +0,01% | 7/16 |
| legacy_sse_background_row_subnormal | 18,219 → 18,217 | −0,01% | 18,069 → 18,077 | +0,04% | 7/16 |
| object_remover_sse_fpsr | 12,443 → 12,457 | +0,12% | 12,433 → 12,442 | +0,07% | 7/16 |
| vex256_background_26_instruction | 24,873 → 25,221 | +1,40% | 25,675 → 26,509 | +3,25% | 5/16 |

### Размер кода и вызовы

Размеры указаны в байтах для тестовых сборок хоста. Столбец PCMP суммирует интервалы символов общего расчёта, его вспомогательных функций и соответствующих помощников Turbo. В столбце JIT приведены интервалы символов `turbo::jit`. На интервалы влияют компоновка и выравнивание.

| Вариант | `__TEXT,__text` | PCMP | JIT | Прямые вызовы `mask` из двух помощников PCMPISTRI | Вызовы `__udivti3` из `pcmp_string` |
|---|---:|---:|---:|---:|---:|
| A | 25 006 780 | 4 408 | 502 480 | 0 | 0 |
| B | 25 008 764 | 6 396 | 502 480 | 0 | 0 |
| C | 25 008 636 | 6 172 | 502 480 | 2 | 1 |
| D | 24 998 780 | 6 232 | 503 640 | 0 | 1 |
| E | 24 998 140 | 5 592 | 503 640 | 0 | 1 |
| F | 24 998 076 | 5 500 | 503 640 | 0 | 0 |
| G | 25 008 444 | 6 084 | 502 480 | 0 | 0 |

Учтены прямые B и BL к началам символов. Отсутствие прямого вызова само по себе не исключает встраивания. У A, B и G построение маски находилось внутри общего расчёта. У каждого из 27 колец размеры занятой арены Turbo совпали с A во всех сериях.

## Выбор варианта

В B медиана времени после прогрева снизилась на 28,47% в TSO и
30,32% в Relaxed. Однако `ordered_full` занял на 31,15% и 33,25%
больше времени, `ordered_words` на 18,24% и 19,42%. В этих четырёх
сравнениях B проиграл все 128 пар. Сравнение по сдвинутой маске
в C устранило этот проигрыш. Для `ordered_full` изменения составили
−0,94% и −2,34%, для `ordered_words` −1,36% и −1,60%.

В D из обоих помощников PCMPISTRI исчез прямой вызов построения маски.
Время `pcmp` снизилось на 30,59% и 31,15% к A. На 12 кольцах без
строковых операций в TSO медиана времени первого обхода выросла на
1,42%, победы в 94 из 384 пар. В E и F в той же группе сохранился
рост на 0,84% и 1,12%. Исходники генератора одинаковы, но суммарный
размер интервалов его символов в D–F вырос на 1 160 байт.

В E `ordered_full` относительно A занял на 13,14% и 14,71% меньше
времени. В F после исключения 128-битного деления `any_full`
занял на 63,92% и 65,78% меньше времени. Ускорение в этих процентах
относится ко всему набору изменений варианта. Каждый вариант
измерялся в паре с собственной серией A. Прямого парного сравнения
отдельных изменений между собой не было.

В G медианы времени 14 прогретых циклов уменьшились в каждой серии.
Для TSO изменения составили −32,59%, −33,38% и −32,84%, для Relaxed
−34,38%, −34,51% и −34,99%. Худший результат среди этих циклов у
`ordered_words`, выигрыш всё равно составил 9,14% и 10,39%.
У `range_full` время уменьшилось на 66,30% и 67,45%, у `any_full`
на 62,90% и 64,01%.

F дал большее снижение времени на исходном `pcmp` и по медиане
новых колец в Relaxed. Выбран G за более простую реализацию, выигрыш
во всех прогретых парах новых сценариев и меньшее замедление при
первом проходе программ без PCMP. Для G интервалы символов
`turbo::jit` заняли те же 502 480 байт, что в A. Сумма интервалов
PCMP выросла на 1 676 байт, вся секция кода тестовой сборки
увеличилась на 1 664 байта.

## Ограничения

На остальных 12 кольцах в G после прогрева у `rbx` в Relaxed наблюдался
рост на 1,39%, 12 побед из 32. По сериям изменения составили +0,71%,
+3,38% и +1,42%. Для `packed` в TSO рост 0,17%, 9 побед из 32.
Медиана изменений первого прохода на этих 12 кольцах выросла в обоих
режимах. В TSO у `rbx` рост 0,80%, 11 побед из 32. Эти программы
не выполняют изменённые команды. Повторные серии использовали те же
бинарные файлы. Влияние размещения кода не установлено.

У семи контрольных программ по 16 парам медиана изменений прогретого
времени составила +0,07%. У VEX256 время выросло на 3,25%, 5 побед из 16.
По сериям результат менял знак (+1,63%, +6,11%, −2,53%). Для проверки
отдельно собрана серия `c4G` из 32 пар всех семи программ. Её данные
не входят в таблицу выше. У VEX256 повтор дал +0,01% на первом
проходе и −0,06% после прогрева, 18 побед из 32 после прогрева.
По всем семи программам в этой серии медиана составила +0,01%
и −0,02%. Устойчивое замедление VEX256 не подтверждено.

Время короткого цикла с четырьмя сравнениями зависит от распределения
значений и длин. На этих данных нельзя установить частоту команд
в Debian или долю времени, которую они занимают в Geekbench.

## Проверки

В [отдельной проверке](data/geekbench-bg227-equiv.py.txt)
сравнены индекс, все байты маски и флаги новой и исходной реализации.
Использованы все 256 значений imm8, все пары допустимых длин, восемь
шаблонов данных и два способа задания длины. С включёнными проверками
переполнения совпали 757 760 случаев на каждый вариант. Это проверка
на сохранение поведения A.

Независимую проверку даёт [набор ISA](../../crates/od-isa/tests/s2_56_pcmpstr.rs).
Он сверяет модель с отдельным расчётом по таблицам SDM и 224 векторами
с физического процессора. К известным ответам добавлены три примера.
Поиск `ab` после пятнадцати байтов `x` и одной `a` даёт индекс 15.
При сдвиге `a` на одну позицию влево и нуле в конце результат равен 16.
Поиск слова, встречающегося только за пределами явно заданной длины,
даёт индекс 8.

Прошли `cargo fmt --all -- --check` и `cargo check --workspace
--locked --offline --all-targets` со стандартным набором функций
и с `--no-default-features`. Тестовые сборки использовали
`CARGO_PROFILE_TEST_DEBUG=0`. В `cargo test --locked --offline
-p od-isa --test s2_56_pcmpstr` прошли все 15 тестов.
В `cargo test --locked --offline -p od-machine --lib` с фильтрами
`pcmp`, `sse4`, `sse_forms_match_the_general` и
`template_variant_is_admitted` прошли по восемь тестов
с `--features turbo-frame-pointer` и `--no-default-features`.
Включены доступ через память, переход между страницами, исключения,
сверка с интерпретатором и допуск шаблонов.
Те же восемь тестов прошли и на измеренной сборке G в release.
Пройдена проверка структуры проекта. Данные 1 024 процессов сверены
с журналами, патчи B–G проверены в обе стороны, восстановление
по 66 обратным патчам проверено по контрольным суммам.

## Воспроизведение

Из корня BG227 сохраните [стенд](data/geekbench-bg227-probe.rs.txt),
[сценарий](data/geekbench-bg227-control.py.txt), [скрипт подсчёта](data/geekbench-bg218-sites.py.txt)
и патчи к базе `f06a002` для вариантов [B](data/geekbench-bg227-b.patch), [C](data/geekbench-bg227-c.patch), [D](data/geekbench-bg227-d.patch), [E](data/geekbench-bg227-e.patch), [F](data/geekbench-bg227-f.patch), [G](data/geekbench-bg227-isa.patch).

```sh
set -eu
lab=$(mktemp -d /tmp/bg227.XXXXXXXX)
export lab
data=docs/reports/data
cp "$data/geekbench-bg227-probe.rs.txt" "$lab/probe.rs"
cp "$data/geekbench-bg227-control.py.txt" "$lab/control.py"
cp "$data/geekbench-bg218-sites.py.txt" "$lab/sites.py"
cp "$data/geekbench-bg227-b.patch" "$lab/b.patch"
cp "$data/geekbench-bg227-c.patch" "$lab/c.patch"
cp "$data/geekbench-bg227-d.patch" "$lab/d.patch"
cp "$data/geekbench-bg227-e.patch" "$lab/e.patch"
cp "$data/geekbench-bg227-f.patch" "$lab/f.patch"
cp "$data/geekbench-bg227-isa.patch" "$lab/isa.patch"
cp "$data/geekbench-bg227-equiv.py.txt" "$lab/equiv.py"
cp "$data/geekbench-bg227-calls.py.txt" "$lab/calls.py"
echo "$lab"
```

В отдельной чистой копии `f06a002` из корня выполните сборку с тем
же `lab`. Все варианты используют один и тот же стенд.

```sh
set -eu
src=crates/od-machine/src/turbo
isa=crates/od-isa/src/execute.rs
cp "$src/tests.rs" "$lab/tests-main.rs"
printf '\n' >> "$src/tests.rs"
cat "$lab/probe.rs" >> "$src/tests.rs"
cp "$isa" "$lab/isa-A.rs"
for arm in A B C D E F G; do
    cp "$lab/isa-A.rs" "$isa"
    case "$arm" in
        B) git apply "$lab/b.patch" ;;
        C) git apply "$lab/c.patch" ;;
        D) git apply "$lab/d.patch" ;;
        E) git apply "$lab/e.patch" ;;
        F) git apply "$lab/f.patch" ;;
        G) git apply "$lab/isa.patch" ;;
    esac
    if [ "$arm" != A ]; then cp "$isa" "$lab/isa-$arm.rs"; fi
    CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=32 \
        cargo test --release --locked --offline -p od-machine \
        --features turbo-frame-pointer --lib --no-run > "$lab/build-$arm.log" 2>&1
    cp "$(sed -n 's/.*Executable unittests .* (\(.*\))/\1/p' "$lab/build-$arm.log")" "$lab/test-$arm"
    python3 -B "$lab/sites.py" "$lab/test-$arm" > "$lab/sites-$arm.json"
    python3 -B "$lab/calls.py" "$lab/test-$arm" > "$lab/calls-$arm.json"
done
cp "$lab/isa-A.rs" "$isa"
cp "$lab/tests-main.rs" "$src/tests.rs"
python3 -B "$lab/equiv.py" B C D E F G
```

Серия `p` означает Parallel TSO, `r` — Interleaved Relaxed,
`c` — семь дополнительных программ. В [данных](data/geekbench-bg227.json)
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
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AGGAGAAGGAAGAGGA p1G"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AGGAGAAGGAAGAGGA r1G"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls AGGAGAAG c1G"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel GAAGAGGAAGGAGAAG p2G"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed GAAGAGGAAGGAGAAG r2G"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls GAAGAGGA c2G"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py parallel AGGAGAAGGAAGAGGAGAAGAGGAAGGAGAAG p3G"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py relaxed AGGAGAAGGAAGAGGAGAAGAGGAAGGAGAAG r3G"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls AGGAGAAGGAAGAGGA c3G"
sudo -n nice -n -5 su "$(id -un)" -c "python3 -B $lab/control.py controls GAAGAGGAAGGAGAAGAGGAGAAGGAAGAGGAGAAGAGGAAGGAGAAGAGGAGAAGGAAGAGGA c4G"
```
