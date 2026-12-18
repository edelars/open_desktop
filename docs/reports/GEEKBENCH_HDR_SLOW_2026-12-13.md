# HDR: ограниченный SlowProfile +55…65 с

Run `20261213-101910-firmware-geekbench-1vcpu` достиг HDR и остановился по `report_ready`: runner SIGTERM −15, wrapper exit 143, `completed=false`. Единственный проход; полный HDR и Geekbench не выполнялись. Итоговый COM1-live содержит завершённые строки Object Detection → Background Blur → Horizon Detection → Object Remover → HDR, следующих `Running` или Multi-Core нет. При SIGTERM stdout и `console.txt` пусты; они не заменяют живой COM1.

На завершённом HDR LF offset `31459`, retired `1530685101090`. Fresh SlowProfile включён на границе set quantum через 55,281830959 с при retired `1538193640463`, отсоединён через 65,589143792 с при retired `1538253543377`; длительность 10,307312833 с. Watcher проверил порядок, LF, PID, границы, готовый отчёт и финальный COM1 после остановки; Object Remover→HDR наблюдалось 1302,168445500 с по опросу с интервалом 100 мс, при фоновой нагрузке и без сравнения скорости.

Учтённые 16 999 651 general steps и 16 999 651 slow exits относятся к этому окну. Профиль оценивает 10,31 с host времени: 1,53 с внутри runs и 8,78 с после slow exits; последняя величина включает general step и обработку до следующего run, а не изолированную стоимость инструкции. Топ форм по этому интервалу:

| Причина и декодированная форма | Количество | Доля general steps |
|---|---:|---:|
| `refused:check` cpl3, SUBSS memory | 2 847 495 | 16,8% |
| `refused:check` cpl3, ADDSS memory | 2 847 495 | 16,8% |
| `refused:check` cpl3, MULSS register | 3 007 239 | 17,7% |
| `refused:check` cpl3, MULSD register | 2 396 160 | 14,1% |
| `refused:check` cpl3, ADDSD memory | 958 464 | 5,6% |
| `refused:check` cpl3, ADDSS register | 949 165 | 5,6% |

Вывод классификатора для обобщённого `SseFpArith mem 8` использует свою ширину классификации; в decoded записи трёх ведущих SUBSS/ADDSS memory RIP указан `shape=Scalar32` и источник `size=Dword`. Memory helper refusals во всех категориях равны нулю; это счётчик именно helper отказов, не доказательство отсутствия других выходов или гостевых ошибок.

HDR-only учёт сопутствующего состояния сохранил 26 site/control строк и **15 881 410** случаев известных SSE FP arithmetic `refused:check` — 93,42% от всех general steps окна. Из 26 sites 25 относятся к scalar Add/Mul/Sub (13 single и 12 double): 15 721 666 случаев, или 92,4823% всех general steps; оставшийся site — DIVSS, 159 744 случая. Во всех 26 случаях `MXCSR & !0x3f = 0x00009fc0`: FTZ и DAZ включены, все шесть exception masks установлены, rounding nearest; sticky status исключён. Эти значения зафиксированы перед general step и согласуются с закрытым MXCSR gate для форм, использующих его, но `refused:check` также объединяет другие проверки и сам счётчик состояния не доказывает точную причину каждого выхода. Остальные формы и выходы учётом MXCSR не охвачены; отсутствие других значений не характеризует всю секцию или весь процесс.

Стенд Apple M3 Max, macOS 26.7.1 ARM64, Debian, 1 vCPU, 4096 MiB, NVMe write cache; runner `/private/tmp/od_runner_hdr_slow` SHA до/после `d1cfa3b5b0ee404f26e32cd383dd118bcaa46fa433901d98ba5523179bcfb7d7`, PID 80607, UID/eUID 501/nice −5. [942-source manifest](data/geekbench-hdr-slow-101910-sources.sha256) SHA `018a53d41e6ec9b1e04d70e75a8be898a344b2d588e78b2c59cd2e92b74436ab` проверен до/после release-сборки; production JIT остался `ef3ae8de9f3965d4e9a917c95fea94a6692d3aeb9c6e2a4d277336c867406a4d`. Watcher SHA `5c9b50895a30f3c148e5042b06b68e5f67da8ef59e7fc9c5710873738cce2de1`, четыре [guest input SHA](data/geekbench-horizon-phase-guest-sha.txt) проверены перед стартом, свободно 156 GiB, конкурирующих VM/сборок не было. fseventsd занимал около 100% одного ядра, температура не контролировалась. `summary.runner.profile=debug` указывает на wrapper; исполняемый runner собран в release.

До run прошли пять направленных machine HDR tests, CLI conflict test, parser test, Python watcher tests, fmt, workspace check all-targets offline, layout и diff check; Graphify обновлён. Независимое статическое Sol review реализации — PASS; независимый raw audit этого run Sol — PASS. Для диагностики включается fresh profile только в этом окне, без обычного `--turbo-profile`, без PC-map и LF trace; прочие наблюдения guest MXCSR не собираются.

```sh
cargo build --release -p od-runner --features s8-20-nvme-fixture --offline
sudo -n nice -n -5 su senya -c 'env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin OD_BACKGROUND_SLOW_SECTION=hdr OD_SECTION_RUNNER=/private/tmp/od_runner_hdr_slow python3 tools/bench/debian_bench.py --runner tools/bench/background_slow_window_runner.py --vcpus 1 --mode geekbench --budget 3000000000000 --com1-live'
```

[Полный компактный профиль](data/geekbench-hdr-slow-101910-profile.txt) SHA `cb571d0b921dbed6210d4deb394d24370c12d39d77eb218ed56a4270ff9a1107`, [observation](data/geekbench-hdr-slow-101910-observation.txt) SHA `f3d1093412368f2aaf2c9b949332fc39d80e63c0238bed46cb1bfd18143a5d85`; COM1-live SHA `651dc4ae9cdce7d0f82b8de2fc7bccff148ef9608541417232ba9cdcd38966e3`, stderr пуст. Полный COM1 и образы остаются локально. Профиль и сбор данных добавляют накладные расходы; вывод не является измерением ускорения или доли времени всей секции.

## HDR scalar prototype: synthetic screening

До VM выполнены две release A/B/B/A synthetic серии фиксированной работы: 50 000 итераций, по 48 scalar32/64 Add/Mul/Sub, `MXCSR=0x9fc0` (dual) и отдельно `0x1f80` (normal). Обе smoke проверки прошли. Каждый из восьми измерительных процессов записал UID 501/nice −5, 2 550 003 исполненных инструкций и PASS oracle состояния/памяти: в dual A — 2 400 001 general steps, B — 1; в normal у обоих 1. Сырые числа и PID — в [компактном raw](data/geekbench-hdr-dual-micro-raw.txt), SHA-256 `4b70ff7dbe18ede0585f9660aed39489f1668e209dfab058343233c934e7bf2e`.

| Режим | A cold мс (A1/A2) | B cold мс (B1/B2) | A warm мс (A1/A2) | B warm мс (B1/B2) |
|---|---:|---:|---:|---:|
| dual | 1135,479833 / 1135,033458 | 41,866083 / 40,927000 | 1133,501916 / 1132,403541 | 41,619459 / 40,768833 |
| normal | 40,334375 / 38,050041 | 39,931959 / 38,818750 | 39,431125 / 38,977084 | 38,276792 / 40,404333 |

Warm dual медиана 1132,9527285 → 41,194146 мс (−96,3640%), обе пары положительны, интервалы раздельны; normal warm 39,2041045 → 39,3405625 мс (+0,3481% времени), интервалы перекрываются. Cold отдельно: dual 1135,2566455 → 41,3965415 мс; normal 39,192208 → 39,3753545 мс. Synthetic dual проходит заранее установленный screening ≥10%, normal не достигает STOP-регрессии >5%; это не измерение полной HDR секции или VM. На фоне работал `115322` в Object Remover; в начале также могла идти сборка Navigation tests, тепловое состояние не контролировалось. Sol raw audit — PASS с ограничением: привязка SHA к каждому PID отдельно не записана.

Архивированный после запуска launcher находится локально `/private/tmp/od-smp-20261213-115322/micro-launcher.txt`: он задаёт `OD_HDR_SCALAR_MODE`, `OD_HDR_EXPECT_NATIVE`, UID/nice и точный fixture. SHA binaries до и после серии совпали: A `13be9c590bf95ce556d06d781545aceecaf2d1eef6de6f69cd04b67d14273375`, HDR `b61b6b34ad948c55b7eeab27b33cee20017c6369ed12e13316160538afa77da6`; отдельная привязка SHA к каждому PID в raw не записана. Локальный HDR source manifest на 942 записи SHA `c518f1636da54947f4ace7afb0301603dcc487a66244c2baee607e48e1f24992`; release сборка была обычной, подтверждение nice относится к измерительным процессам. Дальнейший VM контроль требует отдельного разрешения и не является следствием одного synthetic результата.

Повторная полная серия с покомандным provenance проведена без сборок, на фоне только `115322` в Object Remover; первая серия выше сохранена. Локальный `/private/tmp/od-smp-20261213-115322/micro-hdr-verified.json` SHA-256 `e1727a8af9cb0f3ce772ef7487663d34e7aa6d8b3a49367933c66ca22c1795c8` сохраняет команду, до/после SHA и stdout для каждого PID. Все восемь A/B/B/A в двух режимах UID 501/nice −5 и PASS, SHA A и HDR до/после совпадают с указанными выше, 2 550 003 инструкций на тест; general steps в dual A 2 400 001, во всех остальных 1. [Компактная производная таблица](data/geekbench-hdr-dual-micro-verified.json), SHA `0a1e6014eba32d1c6d5e7474a4f6cda2cd6d882677384566f262c4a9a0169a03`, содержит PID, режим, вариант, hash и counts без локальных команд. Исходный файл с командами остаётся локальным.

| Режим | A cold мс (A1/A2) | B cold мс (B1/B2) | A warm мс (A1/A2) | B warm мс (B1/B2) |
|---|---:|---:|---:|---:|
| dual | 1130,605542 / 1139,289458 | 40,365667 / 40,926416 | 1126,917583 / 1147,155416 | 38,367833 / 40,658958 |
| normal | 40,521250 / 38,887250 | 40,657666 / 39,982208 | 39,217916 / 39,026833 | 38,104333 / 40,201125 |

Warm dual медианы 1137,0364995 → 39,5133955 мс (−96,5249%); обе прямые пары положительны, диапазоны не пересекаются, разность больше обоих размахов. Normal warm 39,1223745 → 39,152729 мс (+0,0776% времени); диапазоны перекрываются, STOP >5% не срабатывает. Cold dual 1134,947500 → 40,6460415 мс; normal 39,704250 → 40,319937 мс. Это всё ещё synthetic, не VM измерение и не проверка полной HDR секции; тепловое состояние не контролировалось. Независимый Sol audit повторной серии и компактных данных — PASS.

### Приостановка прототипа при смене приоритета

Baseline A1 run `20261213-142141-firmware-geekbench-1vcpu` остановлен оператором во время Single-Core Text Processing при переносе приоритета на SMP. HDR не достигнут, результата VM-сравнения по HDR нет; остановка не является отрицательным или положительным результатом gate. Scalar DAZ/FTZ prototype **отложен, не отклонён**. [Воспроизводимый patch](data/geekbench-hdr-scalar-daz-ftz-deferred.patch) SHA `aa590d5012264e1955aadc0c7f28c8355482953e3d6239f07b8f301b34e04eb5` сохраняет изменения JIT и связанных тестов относительно HDR baseline. Перед сохранением оба candidate-файла побайтно совпадали с соответствующими записями указанного выше micro-HDR manifest; patch прошёл reverse-check на candidate и apply-check на восстановленном baseline. В рабочем дереве восстановлены только `jit.rs` (SHA `ef3ae8de9f3965d4e9a917c95fea94a6692d3aeb9c6e2a4d277336c867406a4d`) и `tests.rs` (SHA `9240b0f543a83bb966b329316765e7f191e23db16ab470e0c6be1105f387cddc`); отдельные SMP-изменения, включая `tests_stage4.rs`, не затронуты. Сборки и повторные VM в рамках этой остановки не запускались.

<a id="sse14-micro"></a>

## Скалярная арифметика на базе BM14, 14 декабря

На профиле выше 92,48% общих шагов приходились на ADD, MUL и SUB
с включёнными DAZ и FTZ. [Кандидат SSE14](data/geekbench-hdr-sse14.patch)
обрабатывает эти **legacy** формы SS и SD в JIT при одновременной
установке обоих битов, маскированных исключениях и чистых зарезервированных
битах. Режим округления берётся из MXCSR. Нет проверок приложения, адреса
или значений конкретной задачи. При NaN или поднормальном операнде,
нулевом или единичном поле экспоненты результата либо неподдерживаемом
исключении JIT восстанавливает исходное значение XMM и передаёт операцию
общему шагу. Действующий путь с обоими битами 0 сохранён. Область
допуска для VEX, packed, деления и раздельных DAZ и FTZ не расширена.

Для двух независимых копий [базы BM14](GEEKBENCH_SMP_SINGLE_2026-12-13.md#bm14-long)
применить к A только [общий тест](data/geekbench-hdr-sse14-base.patch),
к B весь патч SSE14. Тесты B сопоставляют с общим шагом округление,
алиасы, особые числа и границы экспоненты, флаги, защиту памяти,
состояние FPCR/FPSR, сохранение XMM при вызове атомарного помощника
и повтор инструкции после попадания в кеш трансляций. В отдельной
копии Turbo прошли 499 тестов, 16 пропущено. Для измерения обе копии
собраны через `cargo test --release --offline -p od-machine --lib --no-run`.
Полученные исполняемые файлы сохранены как test-ssebase и test-sse14.

Apple M3 Max, macOS 26.7.1, 36 ГиБ. Во всех запусках ниже
`sudo -n nice -n -5 su senya -c '...'`, UID и eUID 501, nice −5
с проверкой PID до exec и SHA бинарника до и после. Параллельных
замеров и сборок не запускали, температура не контролировалась.
[Измеритель](data/geekbench-hdr-sse14-micro.py.txt) принимает
`--base-sha` и `--candidate-sha`, пути заданы в LAB.
[Все 16 результатов](data/geekbench-hdr-sse14-micro.json), включая
первую холодную точку B 57,21 мс. Медианы в мс, два ABBA на режим.

| MXCSR | Холодный A → B | Прогретый A → B | Прогретый, по сериям | Вместе |
|---|---:|---:|---:|---:|
| 0x9fc0 | 1 135,161 → 37,474 | 1 131,080 → 37,275 | −96,33% и −96,73% | −96,70% |
| 0x1f80 | 36,899 → 37,116 | 36,622 → 36,847 | +0,59% и +1,50% | +0,61% |

CPL0, 50 000 × 48 операций, 2 550 003 гостевые инструкции на точку.
При 0x9fc0 число общих шагов снизилось с 2 400 001 до одного HLT.
При 0x1f80 у обоих вариантов только HLT. Обе серии и объединение
прошли [заранее заданные критерии](../plans/TURBO_GEEKBENCH.md#возврат-к-скалярным-sse-после-bm14).
Независимая проверка Sol всех 16 журналов прошла.

<a id="sse14-cpl3"></a>

### Короткая проверка CPL3 в Linux

На том же хосте и с той же очередностью A/B/B/A сравнили рабочий
runner BM14 (BMW) и SSE14. Оба собраны через
`cargo build --release --offline -j3 -p od-runner --features s8-20-nvme-fixture`.
Свой initrd с [программой](data/geekbench-hdr-sse14-vm-init.c.txt)
для ядра Debian. 1 vCPU, 2 048 МиБ, unified, бюджет 20 млрд,
целочисленные и векторные регистры, арифметические флаги, MXCSR и
контрольная сумма проверяются в госте и [на хосте](data/geekbench-hdr-sse14-vm-check.py.txt).
Время между полными строками start и end включает настройку регистров,
400 000 × 48 операций, сохранение состояния и восстановление MXCSR.
Опрос COM1 с паузой 2 мс, границы в одном чтении отклоняются.
Возможна задержка наблюдения. CPU учитывает весь дочерний процесс,
включая запуск и загрузку системы.

| MXCSR | Первая серия A → B, мс | Вторая серия A → B, мс | Все A → B, мс | Изменение времени |
|---|---:|---:|---:|---:|
| 0x9fc0 | 8 925,81 → 530,40 | 8 925,23 → 511,20 | 8 925,23 → 511,20 | −94,27% |
| 0x1f80 | 505,08 → 507,41 | 503,18 → 504,61 | 503,21 → 506,65 | +0,68% |

[16 запусков и входные SHA](data/geekbench-hdr-sse14-vm.json).
Все завершились через Shutdown. При DAZ и FTZ диапазоны
8 874,20–8 977,42 и 505,64–555,15 мс. Медиана CPU 10,554 → 2,167 с.
В обычном режиме диапазоны пересекаются, CPU 2,130 → 2,138 с.
Ускорение 17,46× относится к циклу точной арифметики в CPL3.
Для оценки эффекта в Geekbench требуется отдельный замер HDR.

Sol независимо подтвердил журналы 16 загрузок, идентичность 16 GPR,
всех 256 байт XMM и флагов 0x246. Во всех точках retired 2 798 322 726,
в том числе CPL3 20 411 086. Образы дисков в независимом аудите
не перечитывались.

Для воспроизведения под каталогом с runner-BMW и runner-SSE14
создать ssevm с файлами [run.py](data/geekbench-hdr-sse14-vm-run.py.txt),
[audit.py](data/geekbench-hdr-sse14-vm-audit.py.txt) и
[check.py](data/geekbench-hdr-sse14-vm-check.py.txt). В подкаталогах
guest-dual и guest-normal разместить [prepare.py](data/geekbench-hdr-sse14-vm-prepare.py.txt)
и init.c из ссылки выше, только во втором заменить
`#define MODE_MXCSR 0x9fc0U` на `#define MODE_MXCSR 0x1f80U`.
Из корня проекта выполнить оба prepare.py. Из того же каталога
запустить через nice −5 run.py с аргументами `--bmw-sha` и
`--sse14-sha` по хешам сборок, затем audit.py. Повтор требует чистого
каталога результатов. Время отсчитывается по наблюдениям хоста,
отдельно от диагностического профиля.

<a id="sse14-hdr"></a>

### Проверка интервала HDR в Debian Geekbench 6.3.0

**Медиана 86,016 → 13,438 с, ускорение 6,40×** при одинаковых
7 723 000 988 гостевых инструкциях. На всём измеренном пути от начала
File Compression до остановки внутри HDR время сократилось на 4,75%.
Итоговый балл и длительность полной секции не измерялись.

На том же M3 Max сравнили release BMW с SSE14. Firmware, Debian,
4 096 МиБ, один vCPU, NVMe write cache, Turbo unified. Никаких изменений
гостевого теста, профилирования и параллельных сборок. Фоновый
fseventsd перед запусками занимал от 82,3 до 87,1% одного ядра.
Температура не контролировалась. Для каждого запуска сверены SHA
[четырёх гостевых входов](data/geekbench-horizon-phase-guest-sha.txt),
скриптов и обоих runner. Перед стартом проверены отсутствие конкурирующих
runner и сборок, место на диске. Все процессы runner с UID 501 и nice −5.
Пиковый RSS в порядке ABBA 4 704,1 / 4 745,1 / 4 747,0 / 4 744,3 МБ.
По четырём точкам нельзя надёжно выделить вклад патча в память.

| Точка | ID UTC 20261214 | Вариант | От LF HDR до бюджета, с |
|---|---|---|---:|
| [A1](data/geekbench-hdr-sse14-a1-trace.txt) | 113239 | BMW | 85,775719208 |
| [B1](data/geekbench-hdr-sse14-b1-trace.txt) | 130244 | SSE14 | 13,475319625 |
| [B2](data/geekbench-hdr-sse14-b2-trace.txt) | 142717 | SSE14 | 13,401394917 |
| [A2](data/geekbench-hdr-sse14-a2-trace.txt) | 155325 | BMW | 86,256964125 |

В первом сравнении −84,29% времени, в обратном −84,46%. Диапазоны
не пересекаются, разность медиан 72,578 с больше обоих размахов
0,481 и 0,074 с. Старт LF offset 31459, retired 1 530 530 540 858,
естественная остановка BudgetExhausted с кодом 5 на 1 538 253 541 846.
Бюджет 1 538 253 543 377 зафиксирован до A1. Все 468 пар offset и
retired совпали, все три копии COM1 побайтно равны между запусками,
stderr пуст. При сравнении stdout заменены только префиксы путей
com1.bin, esp.raw и working.raw конкретного запуска. Совпадение
охватывает состояние в отчёте runner, не дамп всей памяти.

[Манифесты, границы, входы и результат проверки](data/geekbench-hdr-sse14-abba.json).
Поле sealed=false обозначает итоговое повторное чтение уже созданных
файлов без их перезаписи. Полные локальные журналы и диски в Git
не входят. Для воспроизведения подставить один из двух путей runner
в том же порядке, из корня проекта. Флаг profile=debug в summary
характеризует обёртку. При сборке использован release из раздела CPL3.

```sh
sudo -n nice -n -5 su senya -c 'env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya OD_BACKGROUND_LF_SECTION=hdr OD_SECTION_RUNNER=/private/tmp/od-iret-1214/runner-BMW python3 tools/bench/debian_bench.py --runner tools/bench/background_lf_runner.py --vcpus 1 --mode geekbench --budget 1538253543377 --com1-live'
python3 tools/bench/com1_lf_interval.py "$RUN" --seal --runner-sha256 "$SHA" --budget 1538253543377 --final-retired "$F" --marker '  Running HDR'
python3 "$L/hdr14-audit.py" --seal 113239 130244 142717 155325
python3 "$L/hdr14-audit.py" 113239 130244 142717 155325
```

[Аудитор](data/geekbench-hdr-sse14-audit.py.txt) принимает накопленный
список запусков после каждой точки. F из A1 используется для всех четырёх.
Предварительная сверка rootfs выполняется отдельно, до каждого старта.

#### Наблюдения на пути к HDR

Медианы секунд между полными строками COM1 без перезапуска VM между
секциями. Заранее заданный критерий принятия относится к HDR.
Результаты остальных секций помогают выбрать следующий профиль.

| Интервал | BMW | SSE14 | Изменение времени |
|---|---:|---:|---:|
| File Compression | 47,412 | 47,181 | −0,49% |
| Navigation | 38,481 | 38,748 | +0,69% |
| HTML5 Browser | 7,605 | 7,603 | −0,02% |
| PDF Renderer | 28,366 | 28,336 | −0,11% |
| Photo Library | 78,404 | 78,393 | −0,01% |
| Clang | 35,643 | 34,813 | −2,33% |
| Text Processing | 42,334 | 42,221 | −0,27% |
| Asset Compression | 589,482 | 592,671 | +0,54% |
| Object Detection | 236,442 | 156,400 | −33,85% |
| Background Blur | 2 427,064 | 2 424,744 | −0,10% |
| Horizon Detection | 433,969 | 359,177 | −17,23% |
| Object Remover | 1 299,293 | 1 272,691 | −2,05% |
| HDR до бюджета | 86,016 | 13,438 | −84,38% |
| **File → бюджет** | **5 350,510** | **5 096,416** | **−4,75%** |

В Object Detection и Horizon Detection обе пары быстрее, диапазоны
раздельны, разность медиан больше обоих размахов. У Background Blur
в одной паре выигрыш 66,19 с, в другой проигрыш 61,55 с.
Она занимает около 48% измеренного пути SSE14. Суммарная экономия
254,09 с относится к данному отрезку Single-Core на одном vCPU.

Независимый аудит Sol исходных журналов всех четырёх загрузок подтвердил
расчёт, порог HDR и паритет. Для rootfs проверены записи SHA перед
запуском, повторного чтения дисков ревьюером не было. Sol отдельно
проверил рабочие jit.rs и tests.rs относительно патча и копии SSE14,
замечаний, блокирующих перенос, нет. У обычного режима остались
дополнительные чтение MXCSR и ветвление. Исключение MMIO из пути чтения
проверено по коду, отдельный счётчик обращений к устройству в новых
тестах не применялся.

<a id="sse14-transfer"></a>

### Перенос в рабочую сборку

Изменены только `crates/od-machine/src/turbo/jit.rs` и `tests.rs` в том же
каталоге. Файлы до и после применения патча побайтно совпали с BM14
и SSE14 соответственно. Проверены также 9 327 файлов лабораторной
копии SSE14 за исключением AGENTS.md и README.md, все найдены в
рабочем дереве без различий. Форматирование, workspace all-targets
offline, release od-runner с s8-20-nvme-fixture и Graphify update
выполнены. Тесты Turbo по 499 успешных, 16 пропущенных в каждом запуске

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --offline -j4
cargo test --offline -p od-machine -j4 --lib turbo:: -- --test-threads=2
cargo test --offline -p od-machine -j4 --lib --features s8-20-nvme-fixture turbo:: -- --test-threads=2
cargo build --release --offline -j3 -p od-runner --features s8-20-nvme-fixture
```

У сборки непосредственно из проекта (SSEW) SHA-256
`d6aef8e11e4d581f72b7ac149be6d7a306883d0bc79067485b956ccdc4b43632`.
Бинарники из разных каталогов сборки различаются. В таблице HDR
измерена сборка SSE14, в диагностике четырёх vCPU используется SSEW.
