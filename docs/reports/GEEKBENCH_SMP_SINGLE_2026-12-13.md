# Debian Geekbench: контроль Single-Core при 1 и 4 vCPU, 2026-12-13

**14 декабря, рабочая сборка BM14.** Увеличен кеш трансляций,
добавлена выборочная очистка по карте блоков. В [повторе на рабочей
сборке](#bm14-workspace) первые пять Single-Core секций на четырёх
vCPU заняли 248,19 с вместо 276,72 с (−10,31% к I4).
В [цикле на 8 192 страницах](#bm14-long) время прогретой фазы
на четырёх процессах снизилось на 92,93%. Эффективность одного ядра
относительно одного процесса в той же VM упала до 35,66%.

**Ранее 14 декабря, сборка I4.** [Ожидание при запросе дескрипторов](#pf3-smp)
сократило медиану первого заполнения страниц в четырёх процессах
с 894,70 до 693,02 мс (−22,54% к I2). Относительно одного vCPU
производительность на процесс выросла с 8,26% до 10,47%, на прогретых
страницах осталась около 70%. На смешанной нагрузке до PASS −17,96%.
В Single-Core File Compression −4,64%, устойчивое ускорение интервала не подтверждено.

**Ранее, база I2.** [Согласованное чтение CS/SS при IRETQ](#gate-owner-smp)
поверх L в [рабочей сборке](#iret-local) сократило время первого заполнения
страниц четырьмя процессами с 1 126,59 до 900,10 мс (−20,10%).
Затраты CPU хоста за всю VM снизились на 6,66%. При массовых #PF четыре
процесса всё ещё уступают одному по
суммарной пропускной способности. Single-Core File Compression −0,75%,
устойчивый выигрыш в Geekbench не подтверждён.

**Ранее, база L.** [Сохранение наблюдения за
листовой таблицей](#leaf-watch-smp) сократило время первого заполнения
страниц в четырёх процессах с 1415,70 до 1087,47 мс (−23,18%) и CPU
за всё время работы VM на 15,83%. Прогретый проход +0,34%. Устойчивое ускорение
Single-Core File Compression и улучшение относительной эффективности
четырёх ядер по сравнению с одним процессом пока не подтверждены.

На одном release runner A интервал от наблюдения завершённой COM1-строки `Running File Compression` до `Running Navigation` в двух прямых/обратных контрольных сериях составил 65,367–66,902 с для 1 vCPU default, 79,437–80,941 с для 1 vCPU TSO и 138,039–140,015 с для 4 vCPU parallel. Это ограниченный начальный интервал, не Geekbench score и не полный Single-Core. Следующий шаг и условия принятия кандидата — в [плане](../plans/TURBO_GEEKBENCH.md#smp-накладные-расходы-exclusive-gate--план-до-измерений).

Хост Apple M3 Max, 10 P-ядер / 14 ядер, 36 GiB, macOS 26.7.1 arm64. На протяжении этих первых шести контролей шла одна длительная фоновая диагностика `20261213-115322-firmware-geekbench-4vcpu`, в Single-Core Background Blur; тепловое состояние не контролировалось. Это не изолированный A/B и не исключает систематический drift. Все контрольные native runner — UID 501, nice −5; сборка isolated release с `s8-20-nvme-fixture`, runner SHA-256 `b8d7162cc11944853dd46d17ac7d16d791526276db6c59ed9e45c8c93eb9c132` до и после каждого run. Исходный 942-entry manifest `/private/tmp/od-smp-20261213-115322/A-sources.sha256`, SHA-256 `018a53d41e6ec9b1e04d70e75a8be898a344b2d588e78b2c59cd2e92b74436ab`. `summary.runner` указывает на wrapper, SHA-256 `69765c076dd6405d3b99f1cb5b442d153b8cf24fefd6021da0cafb66e7acfc07`, а не на native release. Все summary указывают одинаковые kernel `14159c607ad9762133db41e479dafecde1d6a5fe715a8d65d292a3262e4b6bed` и initrd `18050198f6ac9df563c293df475a70fe1e704f6e6a8f42717e456789189bc2a6`; requested budget 1,2·10¹².

| Порядок | Run ID (20261213-) | Режим | File → Navigation, с | PID |
|---:|---|---|---:|---:|
| 1 | 122247 | 1 default | 66,902458292 | 71619 |
| 2 | 122405 | 1 TSO | 80,940572333 | 73028 |
| 3 | 122537 | 4 parallel | 140,014517042 | 73903 |
| 4 | 122818 | 4 parallel | 138,039080208 | 75267 |
| 5 | 123055 | 1 TSO | 79,436730291 | 76551 |
| 6 | 123227 | 1 default | 65,366929375 | 77424 |

Медианы двух точек соответственно 66,1346938335 / 80,188651312 / 139,026798625 с; размахи 1,535529 / 1,503842 / 1,975437 с. Относительно default медиана TSO больше на 21,25%, parallel — на 110,22%; parallel относительно TSO — на 73,37%. Это описательные отношения при указанных условиях: разные режимы и vCPU не доказывают одинаковость всей выполненной работы и не приписывают разницу TSO, scheduler, gate либо отдельным инструкциям.

Все шесть остановлены служебно после Navigation: native SIGTERM −15, wrapper exit 143, `completed=false`, natural exit отсутствует. Порядок заголовка Single-Core и маркеров File → Navigation подтверждён завершёнными LF-префиксами; каждый SHA префикса в events проверен по итоговому `com1-live.txt`, итоговые events и COM1 совпали с proof, native runner до/после совпал. В 1-vCPU runs итоговый COM1 SHA `615cc837242b047c6566799832eca423d27fe2630c212bd7c2d328ebac281e20`; в 4-vCPU runs соответственно `5535ffce0c3c48c8710943caad7f06b0b90736785ac11e29087a5661eb70d955` и `2a20c809cc397b240a8d0c8d90835de8c5295f83340f516dcc21ffdc8e4cdeec`. `console.txt` и stdout пусты; stderr 1-vCPU пуст, в 4-vCPU только предупреждение об экспериментальной диагностической конфигурации. Raw находится локально в `work/debian-bench/runs/20261213-<ID>-firmware-geekbench-{1,4}vcpu/`; гостевые console и образы в Git не включены.

SHA-256 связанных файлов для проверки provenance:

| ID | events | summary |
|---|---|---|
| 122247 | `bcb4bf8a52eaa6baaea96ffdac663257fd62f680cfeb7d0a0a61b8b9486c6cfa` | `8aa42e5c0ab49f516d85d0e5e8f718a4d560ea3d87b7255dc4f6d37892a28426` |
| 122405 | `cf1451cec43e17352b6cf51add205ca9d45915a020deaeeb6405ce1a77a18364` | `59c0827ea7850fbde2c94272ac2770d28949bc18ade5414005ff5550b1da9fb8` |
| 122537 | `4f82f5b7a3c50e2a2da0da4175d57ea299c73fdb366c535c47fc9dbcca3a1b95` | `9982cea1de7c2938775ee8cae904ba3cec471cc4490ca0be8da2c368716ab967` |
| 122818 | `525b8b64a01d0bee87f89ddc653119ea3b10e887810742eed3af0c8001943f8e` | `e69a3f9709470adbfe072daba1a23a2a6f74201309e3940e9964684d996b272e` |
| 123055 | `e06c1e469a463a37a4019c2bfc0e61458850c5be2fa72713255146fcbd713ab4` | `5e8c2941ef585145187566e4a08b3d861343ac086467558e40f9f6b23b261c8b` |
| 123227 | `2858821f5644406532e5e2be35480f88e1b27031cd65cfb0f2c1974045b79e6a` | `e53526ff7a9f622aaad91e925cd915c2cc9f0f40800b3bbc930758f5647957ac` |

## Отдельные host samples

Run `123355` собран отдельно от временного контроля; при нём дополнительно шла однопоточная сборка, поэтому выборки нельзя смешивать с измеренными интервалами. В File Compression активен vCPU 3; для каждого `od-vcpu` проверена сумма exclusive остатков узлов относительно корня и отсутствие отрицательных остатков. Категории таблицы присваиваются по всему пути стека с фиксированным приоритетом, поэтому, например, `mutexwait` обозначает путь с ожиданием mutex, а не обязательно самую нижнюю функцию `mutexwait`. Во временной памяти анализатора `(in od_runner` заменён на `(in runner-A` для классификации владельца; сам локальный анализатор и raw не менялись. Это отсчёты host стека, не точное время гостевых инструкций.

| sample | SHA-256 | vCPU 3: anonymous / всего | mutexwait / mutexlock / mutexdrop / signal |
|---|---|---:|---:|
| early | `fc16336a39196550e4939e64916961984d801ecbcbd74104eaae49a40d1caca6` | 1630 / 2963 | 40 / 128 / 147 / 17 |
| mid | `dd32b6dac3601ffd1a172f49d4ddb4b5f19be504b8ec11b4006d5061620b89cc` | 1219 / 3004 | 18 / 60 / 86 / 10 |
| late | `cad6ea4f6db86b7a78eef38e8aab128ff801e8edae7f86d5b6434d88c080adb1` | 1428 / 2907 | 60 / 245 / 237 / 17 |

В mid среди именованных exclusive видны `TurboEngine::watch_tables` 249, `ram_only_page_host_ptr` 191 и `note_leaf_ref` 134; у vCPU 0–2 semaphore wait составляет 2605–2879 из 2907–3004 отсчётов на поток в этих трёх samples. В отдельном Photo sample длительного `115322` активен vCPU 1: anonymous 1484/3172, semaphore signal 95/3172, из которых 84 имеют ближайшим VM-владельцем release WorkerGate; у idle потоков семафорное ожидание 2284/3172, 2356/3172 и 2338/3172. Ни один sample не измеряет вклад gate в разницу режимов; очереди, стеки и анонимный JIT не следует суммировать как независимые inclusive counts.

В late для vCPU 3 категория mutexwait 60 состоит из 59 exclusive отсчётов `__psynch_mutexwait` и одного `_pthread_mutex_firstfit_lock_wait` (raw строка 1421). Из первых 39 находятся под `publish_parallel_deadline` в пути стека; ближайший VM-владелец указанной категории может быть вложенной функцией, поэтому эти 39 не равны счётчику только ближайшего владельца.

Независимый raw audit шести контрольных прогонов и повторное ревью уточнений отчёта Sol — PASS. Открытая проблема отслеживается в [реестре](../KNOWN_ISSUES.md#issue-868).

## Exclusive gate: synthetic и ограниченный VM A/B/B/A

Кандидат после owner CAS пинал только nonquiet peers, а при release после `NO_OWNER` будил через `unpark` только busy+quiet; IRQ, STOP и timeout оставались прежними. Независимый static review Sol — PASS. После нижеописанного VM gate кандидат отклонён и production возвращён к A; независимые contention test и ignored microfixture сохранены. Сохранённый [production patch](data/geekbench-smp-gate-candidate.patch) SHA-256 `f9aa0b797efcd2ae43c043002e196d6e4974431f433c31b854f6be355c435ed6`: из корня отдельной копии с совпадающими контекстами `patch -p1 --dry-run < docs/reports/data/geekbench-smp-gate-candidate.patch`, затем `patch -p1 < docs/reports/data/geekbench-smp-gate-candidate.patch`. Он воспроизводит только production изменение, а не удалённый зависящий от B тест. После отката production до `cfg(test)` побайтово совпадает с baseline; текущие независимые тесты сохранены.

Synthetic: один host gate caller, три HLT vCPU, по 200 000 пар acquire/release в каждом из двух проходов одного процесса; затем три IRQ и STOP. Это gate-only fixture, не guest/JIT throughput; cold и warm — последовательные проходы, а не независимые процессы. Release `cargo test --lib --no-run` был обычной сборкой; запись `nice: setpriority: Operation not permitted` в build log не является подтверждением приоритета сборки. Только измерительные процессы проверены UID 501/nice −5. Никакие выбросы не удалялись; все четыре теста прошли, HLT peers после IRQ имеют по три calls и одному wake, calls активного vCPU различаются из-за планирования.

| Порядок | PID | cold, мс | warm, мс |
|---|---:|---:|---:|
| A1 | 87641 | 43,124208 | 37,015417 |
| B1 | 87865 | 4,394667 | 4,440917 |
| B2 | 88022 | 4,361000 | 4,417791 |
| A2 | 88119 | 35,315834 | 37,899709 |

Warm медианы 37,457563 → 4,429354 мс (−88,1750%); cold 39,220021 → 4,3778335 мс (−88,8378%), при большом cold-размахе A 7,808374 мс. Этот synthetic результат не предсказывает выигрыш VM. [Полный компактный raw](data/geekbench-smp-gate-micro-raw.txt), SHA-256 `7761d81106d66832edebebb3ff50e43f1823f725ba4880d9e00b3fb7c0998c73`; независимый Sol audit micro и manifests — PASS. Debug directed log до отката: 14 passed, 2 ignored, включая оба gate tests и HDR tests; это проверка прежнего B, после отката повторных тестов пока нет.

Четыре source manifests по 942 записи хранятся локально в `/private/tmp/od-smp-20261213-115322/`: `A-sources.sha256` SHA `018a53d41e6ec9b1e04d70e75a8be898a344b2d588e78b2c59cd2e92b74436ab`, `B-sources.sha256` и `micro-B-sources.sha256` SHA `f4c9dc86631d830b2794881c83f4c1b1b3f50a0cb9521e9012c5b8f1321845d6`, `micro-A-sources.sha256` SHA `36ff60e99b0b41c15ba09a1db70c09f3a9a40e3b41778e07a1e9a92a5d8a68ab`. A baseline `parallel_run.rs` SHA `c12c9977d4f045be0139ca3211aaca13c4f6ef84a9c3f9b0ad6ee541f06e6f24`, исторический B с тестами `05ee15e8a44f88f0c0f4e785065d1c1c630b45ac17da6055c6527a1bb66930d0`; micro-A включает идентичный fixture для сравнения.

VM контроль: 4 vCPU, firmware quantum 4096, тот же хост; длительный `115322` оставался в Single Background. Полный Geekbench не запускался. Время измерено между наблюдениями завершённых LF; SIGTERM на Clang, native exit −15 / wrapper 143, `completed=false`, без natural exit и без final retired. Хеши runner A `b8d7162cc11944853dd46d17ac7d16d791526276db6c59ed9e45c8c93eb9c132`, B `b7a524993fbbade64a3d7b69bcbc142a89b2f979251f2eb5203aed1e7d2cd314` до/после подтверждены, каждый процесс UID 501/nice −5. Wrapper SHA `7c43c8d7abc34d06d0950ea06302744815a86b768930ec703a9cbda6a4976b4a`; guest kernel и initrd те же, что в начальном контроле. stdout пуст, stderr содержит диагностическое предупреждение 4 vCPU.

| Порядок | Run ID (20261213-) | PID | File → Clang, с | Photo → Clang, с |
|---|---|---:|---:|---:|
| A1 | 124424 | 88291 | 404,649899541 | 146,459256208 |
| B1 | 125127 | 92270 | 388,760771917 | 139,901963959 |
| B2 | 125811 | 96007 | 398,445535042 | 141,418582083 |
| A2 | 130504 | 99488 | 409,488870667 | 148,069579375 |

Основные медианы 407,069385104 → 393,6031534795 с (−3,3081%); прямые пары −3,9266% и −2,6969%. Разность медиан 13,4662 с больше размахов A 4,8390 и B 9,6848 с, диапазоны раздельны, но заранее заданные ≥5% не достигнуты: **STOP, кандидат не принят**. Photo → Clang отдельно: 147,2644177915 → 140,660273021 с (−4,4845%). Интервалы ограничены маркерами, не скорингом всей секции; final retired отсутствует, полное равенство работы не доказано. В каждом run одинаковый порядок File → Navigation → HTML5 → PDF → Photo → Clang, suffix Single-Core 154 bytes одинаков; все LF prefix hashes, events и COM1 совпали с proof, полного boot COM1 равенства нет. Нет следующего маркера, crash или Multi-Core. Независимый Sol raw audit VM ABBA — PASS.

| ID | events SHA-256 | summary SHA-256 | COM1 SHA-256 |
|---|---|---|---|
| 124424 | `129b076e13f2d0a9780f5c3efa7c72f151b4c8b138be2cae437e4c2700a752a0` | `53d6084e78c8dc8458c2b5d292817c975f255aa471fcf5e0f7598752836ae81e` | `a865c7add265ab3d357c729b8addcbe4ace08915fd834afa9500a282d6f72214` |
| 125127 | `09b9ef8f1318357ac8aed36fd0afd458d2f81d542d86c117e7814522d5731b72` | `4abede02d1b43f186a64e7e49f20e30179eb172718b30b94d78b6472c1470763` | `0c083da22106aa7c21a67ebf376ab521e22dd5e81d01bc599edbfda1c1dca91e` |
| 125811 | `ed9b2563ee3b1073bbd928b5cba55b01b867c69270281dbe5a49b830ab51e91a` | `0702c7f8e014251d992cb7dcdeda62d22198aad455fe6e868be2931179b08bcf` | `ea392ea97bd8b6eb0d84f05285b44a450c3056991a622abbd4019adb52920122` |
| 130504 | `f1e4f7936b630a4238b5954cb5131de330d9861ae9f2bcb7432f178eaddc931b` | `36bef0409538dd2fc4fb0e22e23a87e4c4e4de9dc8268d5e9264632b60371546` | `75e395967e9d51fe95df72f984347b907f54482771fd2a0500745029cb07165c` |

## Quantum-only File → Navigation и прерванный переход до Clang

На том же runner A, 4 vCPU, на фоне длительного `115322`, проведена отдельная A/B/B/A серия: A — firmware default quantum 4096, B — opt-in 65536. Измерен только File Compression → Navigation; это не score и не проверка выбора default. Процессы UID 501/nice −5, SHA runner до и после одинаков `b8d7162cc11944853dd46d17ac7d16d791526276db6c59ed9e45c8c93eb9c132`; четыре контрольных запуска остановлены watcher по Navigation (native −15, wrapper 143, `completed=false`). Hash каждого завершённого LF prefix, events и COM1 совпал с proof. Проверки происходят при служебной остановке, final retired не получен и равенство полной работы не доказано. Независимый Sol raw audit — PASS.

| Порядок | ID (20261213-) | PID | Quantum | File → Navigation, с |
|---|---|---:|---:|---:|
| A1 | 131220 | 4796 | 4096 | 129,370398667 |
| B1 | 131447 | 7503 | 65536 | 101,482653167 |
| B2 | 131645 | 8737 | 65536 | 95,476688167 |
| A2 | 131836 | 9650 | 4096 | 127,023550666 |

Медианы 128,1969746665 → 98,479670667 с (−23,1810%); прямые пары −21,5565% и −24,8354%, размахи 2,346848001 и 6,005965 с, диапазоны раздельны. Это ограниченное диагностическое наблюдение на данном фоне, не подтверждение целого Single-Core или корректности latency. Default не менялся.

| ID | events SHA-256 | summary SHA-256 | COM1 SHA-256 |
|---|---|---|---|
| 131220 | `f926be1c339de995e6976498cbf0502279731a6d05310d755d7602cd63389f36` | `e3548741828413d4c25655b9b58f5ec3ae1a876b3d6aff268ffa272c07924385` | `9533b434293cc5a164044f10b6b5aa1e9bef26541f56db53275cdfda2eb25f06` |
| 131447 | `bcc8759c00892febce649d1eef61a9ae694c7da2984c93459eab14c2c5735b64` | `f67474f6f1ef1e814b9dab35c6ee006373069280af38f70662aadf9797055b72` | `2fa448c689695661ebb4d358c96e5bdb2e9c3303a5c93af96afb92f2dfffdf12` |
| 131645 | `691997ba54cd7e83b67a6ba337741ffc8d3cdb11a51a8abf39a7a3c4ea943ddd` | `ba106b899aa75158d8452d2edaa45d4c2eb549c37649fe2138eedea6ccced16c` | `1fec1e8a1e0c5a1398793344ccd0f9d43c3b25364f5f9b969b37caece4405c45` |
| 131836 | `e8f9e951e6c3fa842e8fd8fdf63d56ec2a68558093f291ae653f32e299c898f3` | `ed4476d413a316bbbb752202bcdd2bdf2bf60dc35e2c3402ff78dde25212d5c3` | `999aae19be0e8915c17a07704221a59689b17d9f0c74d5a5d7d0476705d0ed57` |

Расширенный контроль до Clang остановился на первом A `132111`, quantum 4096: после File → Navigation 129,085476750 с в Single-Core Navigation гостевой процесс получил SIGSEGV, guest error 4, ELF offset `0x223a96b`; до Clang не дошёл. Watcher записал `runner_exit`, native 0 и `valid=false`; summary `exit=1`, `completed=false`, `Shutdown`, retired 170 886 791 664. Proof для успешного endpoint отсутствует; LF prefix до Navigation проверен по COM1. Events SHA `9b4db76f7aadd97b2284b3086c8ab81294cac6e67a4ed651f3e48a75f22e4470`, summary `b49319488ba6fd677cfc44f1e27697d6ee28770f7ea7d6c42b72ce725c830e8e`, COM1 `9fac52cf6f1a72af6879fa53cda35940c24eae25163b1b126545a66d5e0b5e43`. Это сбой baseline 4096, его нельзя приписать 65536; расширенная ABBA не состоялась. Наблюдение добавлено в [ISSUE-861](../KNOWN_ISSUES.md#issue-861), связь с прежним Multi-Core падением не установлена.

При статическом сопоставлении offset с `external_waiter` участвует обращение через RDI+0xa8 вместо RBX, далее RAX+0x40 и R14+0x10. Это локализация соседних форм в файле, а не подтверждённое runtime происхождение указателя или доказательство дефекта эмулятора. Для latency существующий directed timer fixture проверяет один занятый RDTSC/JMP BSP и спящий AP: `post ≥ deadline`, максимальная виртуальная просрочка `Q + ceil(Q/2)·1000 нс` — 2 052 096 нс при Q4096 и 32 833 536 нс при Q65536; `AP host-run ≥ post`. Пятисекундный host watchdog не является bound доставки. Такой fixture не доказывает latency четырёх активных vCPU, периодические IRQ или отсутствие потерь и не заменяет проверки guest correctness.

Собственный CPL0 differential fixture проверяет цепочку RDI+0xa8 → RAX+0x40 → R14+0x10, JZ +13 и JNE −264, обе ветви и null R14, высокий alias, ограничения budget и сохранение регистров/RIP/CR2 при трёх faults. `cargo test -j 1 -p od-machine --offline --lib navigation_waiter_chain` — 2 passed; локальный лог SHA-256 `e98c71687a70b07fb475f5cdb5adb5c8b76695d57e6fd36fd34d97107f7d0a38`. Это направленная проверка, не воспроизведение гостевого сбоя и не доказательство корректности полного CPL3 SMP-пути.

Девять направленных проверок прошли до этого дополнения; Sol static review четырёх новых 4-vCPU tests не нашёл явного дефекта. RDTSC и NVMe tests имеют общий budget 64 и проверяют семантику, но не длинное окно quantum; IPI/HLT/STOP и timer test используют длинное окно. Добавлен отдельный тест с проверкой более 4096 retired за один вызов. Первые три теста используют CPL0 fixture, а не полный unified runner. Принятие default также требует проверки четырёх активных vCPU, latency и периодических IRQ без потерь, а также выяснения сбоя `132111`.

Повторный directed run на текущих исходниках: 7 passed, включая отдельный тест более 4096 retired за один вызов; оба timer fixture наблюдали virtual deadline 1 000 000 нс, post и AP host-run 1 000 997 нс. Локальный `q-current.log` SHA-256 `abc689e7ae909c68872089ed9e8ce2063f6b7b6cab1cd03566652c38fdca6cfc`. Cargo fmt, workspace check offline и layout — PASS. Это не проверка latency четырёх активных vCPU; пределы timer fixture описаны выше.

### Ограниченные повторы Navigation и следующий протокол

Пять отдельных диагностических повторов 4 vCPU default 4096 с сигнатурным фильтром `f8` после неуспешного `132111` дошли от Single-Core Navigation до завершённой строки `Running HTML5 Browser` без наблюдаемого crash. Watcher остановил каждый на следующем Running: native SIGTERM −15, wrapper 143, `final_valid=true`; это не natural exit, не проход до Clang и не доказательство исправления. Все launch PID UID 501/nice −5; native runner до/после тот же A `b8d7162cc11944853dd46d17ac7d16d791526276db6c59ed9e45c8c93eb9c132`. Во всех пяти проверены SHA завершённых LF prefix и итогового COM1 по events, порядок Single-Core → File → Navigation → HTML5; опубликованный snapshot в каталогах не появился. При SIGTERM это не доказывает отсутствие внутренних совпадений фильтра или demand page faults: публикация зависит от успешного join и возврата результата. Первый watcher имел SHA `8efa2b80597ce4faa6e839df0dec28ae89f08424e9919286f286e058ff27427e`, четыре следующих — `a3e9c15bda67007f642a2e71b087ebae3e0921debde06b710ee50c2001eca854`; `summary.runner.profile=debug` описывает wrapper. Различие wrapper не следует скрывать при сравнении.

| ID (20261213-) | PID | Navigation → HTML5, с | events SHA-256 |
|---|---:|---:|---|
| 132737 | 17443 | 63,924720 | `64cdbe36c0399f762f17207bfc040da10b069b7d9dd1c3ac48b87fc571f384e6` |
| 133229 | 22588 | 64,797264 | `bc52d5e23b37def58aa3841ce3eca25eff30ea88262450d00cb9af72b8da5c51` |
| 133610 | 25378 | 62,360224 | `f99a8365ae53c522c69bccfed633c5e4881d427536060e18be22895d8f28f2e3` |
| 133948 | 28635 | 59,602600 | `839cc94e7008b2764d4d5591d4e554d65b7d5d399aabf38ef7a49a92608e3664` |
| 134315 | 31342 | 60,888082 | `73760a64684bf48554648dc3043514c9ce1410cf7121fe8b9b372fd2224b56b2` |

Прежний `132111` остаётся частью свидетельств о сбое, не исключается. На тот момент длительный `115322` продолжал ограниченный проход к Asset snapshot; позднее он завершился segfault, полного Geekbench нет. Для отдельной повторной проверки до Clang заранее задано 4096/65536/65536/4096; при первом падении либо несопоставимости STOP. Главный File → Clang критерий прежний: ≥5% медианы, обе прямые пары положительные, непересекающиеся диапазоны, разность медиан больше каждого размаха; Photo и другие интервалы отдельно. Даже успешные четыре повтора не доказывают исправление ранее наблюдавшегося сбоя.

### Повтор quantum A/B/B/A до Clang

Отдельный заранее заданный повтор 4096/65536/65536/4096 дошёл до Clang во всех четырёх случаях. Фон `115322` во время серии проходил конец Object Remover и переходил в HDR; температура не контролировалась. Запуски используют прежний native A, UID 501/nice −5, wrapper и параметры времени как в ограниченном gate контроле. Каждый остановлен при первом наблюдении строки Clang (SIGTERM −15, wrapper 143, `completed=false`), без natural exit и final retired. Проверены порядок LF, все завершённые prefix hashes, итоговые events/COM1 SHA с proof и native SHA до/после; равенство boot COM1 или точного retired не доказано. Предшествующий crash `132111` сохраняется в evidence и не считается исправленным из-за четырёх успешных повторов.

| Порядок | ID (20261213-) | PID | Q | File → Clang, с | Photo → Clang, с |
|---|---|---:|---:|---:|---:|
| A1 | 135224 | 40250 | 4096 | 408,584292042 | 146,012961125 |
| B1 | 135931 | 45579 | 65536 | 308,912310250 | 104,309240791 |
| B2 | 140455 | 48427 | 65536 | 306,638115291 | 104,670293583 |
| A2 | 141017 | 52048 | 4096 | 404,419336625 | 146,552416583 |

File → Clang: медианы 406,5018143335 → 307,7752127705 с (−24,2869%), обе прямые пары −24,3945% и −24,1782%; разница 98,7266 с больше размахов 4,1650 и 2,2742 с, диапазоны раздельны. Заданный временной порог выполнен в этих ограниченных условиях, но корректность, latency и прежний crash не закрыты; на тот момент default не менялся. Photo → Clang отдельно: 146,282688854 → 104,489767187 с (−28,5700%).

| Отдельный интервал | A median, с | B median, с | B к A |
|---|---:|---:|---:|
| File → Navigation | 127,909147042 | 94,903351584 | −25,80% |
| Navigation → HTML5 | 61,302721271 | 51,351079354 | −16,23% |
| HTML5 → PDF | 13,989137355 | 11,132229313 | −20,42% |
| PDF → Photo | 57,018119813 | 45,898785334 | −19,50% |
| Photo → Clang | 146,282688854 | 104,489767187 | −28,57% |

| ID | events SHA-256 | summary SHA-256 | COM1 SHA-256 |
|---|---|---|---|
| 135224 | `9e10cf984dad1eec17c3a623873d7f3dba4da40ff82f34acdaf44796fe429230` | `8b32f7910d7efe80818f4debbc5eedbecc3314efd610b6304fac2ce0a4325dee` | `282a1de6921a4109c2ce24cc41af04458b22e7b20d3ed762fc44d4c4cd058c73` |
| 135931 | `06dec4b1eca18108082ca53a1b60259d4749215636f12e6a78a80f67418dc0d2` | `2cd338466bb8fb6c83f0104697137ca2d3a0dd3535b29de65312373be37a4eb2` | `954146f12b7b6131431367dc70174bb8a88e1e89a652d8064c23a4936c8930b0` |
| 140455 | `74dca4a1169610b1ec3b3dc6d5bbbb7c2abf59138cf270da2c87bcec74a6113b` | `0b58fad2f832c68394cc1575744565f4ba298ea61c576f866f4128355a0bda4a` | `c48a5f25ec174cdce6861d1c6c768c8d88e4cd46d7a6c4c85abf8b5b35af42ce` |
| 141017 | `aab17b58ae81cd9427412ac75497071ebb40ae2cefbfa500892221763eb2fe4e` | `c3ca7a6f9037352d755b1e2e936433fd41fb4cf2979f3f85898409864e8f1938` | `89978fcbbc0cab9a00b0fac3ed707d1cc3d5f9b21c7dd9951ec9c51546c3e933` |

**Исторический opt-in на сборке этой серии:** в среде host runner передать `OD_WINDOWS_2P_QUANTUM=65536` к обычной команде 4-vCPU parallel; guest и benchmark менять не нужно. Историческое название `2P` относится к общему parallel Windows executor, который используется этим Debian firmware benchmark через `--cpu-loop unified --guest windows --parallel`; поддерживаются только `4096` и `65536`, отсутствие переменной на той сборке оставляло 4096; новый default описан ниже. Например, к неизменённой команде `python3 tools/bench/debian_bench.py --vcpus 4 --mode geekbench ...` добавить в её окружение `OD_WINDOWS_2P_QUANTUM=65536`, обеспечив передачу переменной до native runner. `--quantum` benchmark относится к другой настройке и не заменяет эту переменную. Диагностический wrapper эксперимента принимает собственный `OD_SMP_QUANTUM=65536` и сам передаёт нужную переменную runner; это интерфейс wrapper, не общий параметр runner. Этот opt-in экспериментален, 3–4 vCPU диагностические, TSO не ослабляется; четыре коротких прогона и CPL0 tests не гарантируют отсутствие гостевых ошибок, своевременность IRQ или корректность Windows/других нагрузок.

### Fixed-work контроль quantum и границы нового default

Для каждого из трёх сценариев выполнены две серии 4096/65536/65536/4096: один активный vCPU и три HLT, четыре активных vCPU, а также latency на четырёх занятых vCPU. В fixed-work — 10 млн на активный поток, проверены конечное состояние и retired; в latency — по 96 IPI+EOI и STOP каждого типа на запуск, проверки IRQ/ack прошли. Все 24 запуска завершили тест успешно с UID 501/nice −5. Native test binary SHA-256 `8933fed91d453dcbac1bb310598dd6d64088ab6a5f474fc4135a657ca4994f9b`; [компактные данные](data/geekbench-smp-busy-final.json) SHA-256 `e2f93ddd6c2e56fe5c7a5ffa4c3d984bd9a85106afd081fd8b537d9c5ddd8162`, [манифест исходников](data/geekbench-smp-busy-final-sources.sha256) SHA-256 `8022fd1d7586318d544ab4fc7d944ede3f37e14a4469ab2f8ea7908199b72f41`. Полные локальные результаты и бинарь не публикуются.

| Метрика | 4096 | 65536 |
|---|---:|---:|
| Один активный, медиана | 25,009521 мс | 20,025604 мс |
| Четыре активных, медиана | 107,340709 мс | 21,216459 мс |
| Per-core efficiency `t1/t4` | 0,2330 | 0,9439 |
| Aggregate `4*t1/t4` | 0,9320 | 3,7755 |
| IPI+EOI P99 / max | 172,625 / 292,708 мкс | 120,958 / 146,791 мкс |
| STOP P99 / max | 40,958 / 85,083 мкс | 36,084 / 60,209 мкс |

Fixed-work — CPL0 synthetic с фиксированными горячими страницами по 4 KiB, по одной на активный vCPU; setup исключён из wall timer, но запуск потоков, cold JIT, исполнение и join включены. Это не warm-only: фоновый `115322` продолжался, тепловое состояние не контролировалось.

P99 — nearest-rank по 384 объединённым наблюдениям каждого размера и типа; STOP включает polling API `stop_all` 200 мкс, IPI включает host lock и count+EOI, не IRET. Предварительно заданные fixed-work и latency гейты, а также прежний пятиэтапный временной порог пройдены. Эти цифры относятся к fixture, не к Geekbench score или продуктовым SLA; точное полное состояние остановленных VM в ограниченной серии до Clang не сверялось.

Принято изменение default на 65536 строго для четырёх vCPU в parallel unified executor; для двух и трёх остаётся 4096, явные `OD_WINDOWS_2P_QUANTUM=4096` и `65536` сохраняются. TSO и `poll_segment` не меняются. Для нового native default нужна соответствующая сборка; старые бинарники сохраняют свою семантику. Это не закрывает [ISSUE-861](../KNOWN_ISSUES.md#issue-861) или [ISSUE-755](../KNOWN_ISSUES.md#issue-755).

Три отдельных коротких запуска новой сборки `runner-Q4` (release offline `-p od-runner --features s8-20-nvme-fixture -j2`, SHA-256 `c0b08936d62d7640491bb730b0b47d45faf69e590e029239e220cc067d881d36`) с `env -i`, budget 19 млрд и UID 501/nice −5 проверили native JSON: 4 vCPU без override — 65536 (`145426`), 2 vCPU без override — 4096 (`145448`), 4 vCPU с явным 4096 — 4096 (`145508`). [Компактные данные](data/geekbench-smp-native-q4.json). Все завершились `budget_exhausted` на File Compression; это проверка выбора значения, а не сравнение скорости или полный benchmark.

Отдельный пятиэтапный smoke новой сборки `145547` без quantum override достиг Clang за 308,659301542 с от File Compression. Интервалы File → Navigation, Navigation → HTML5, HTML5 → PDF, PDF → Photo и Photo → Clang соответственно 96,800543375; 50,600902334; 11,070027458; 46,128433000; 104,059395375 с. Native UID 501/nice −5, wrapper фиксирует `native_default` и `quantum=null` без предположения о native значении; выбор 65536 подтверждён отдельным native JSON выше. Остановка на Clang по endpoint: native SIGTERM −15, итогового retired нет. Events SHA-256 `59ffbde06deb33cd92a5df41f406f22c2acc8899fdfc9c54e3b9ecf5c2e769c7`, COM1 SHA-256 `ba4d52a701d47a12d3806a405c8c56b0252298ee13817ee1a6c0c90bf9dbecb0`, proof SHA-256 `aa8e331c69d0c0f4065b0225317c6fd6cd8946f2013552170f0d30a4cbd6a11b`. Это smoke, не новый A/B и не полный Geekbench; длительный `115322` оставался фоновым.

### Отдельный контроль watch_all_hit

При Q65536 выполнена заранее заданная серия A/B/B/A File → Navigation, где B включает `watch_all_hit`: `150118` 96,013912625 с; `150310` 98,424729000 с; `150507` 94,046259833 с; `150656` 96,050708125 с. Медианы A 96,032310375 с и B 96,2354944165 с; первая прямая пара ухудшилась, диапазоны перекрываются. Порог ≥5% и обе положительные пары не выполнены: эффект не подтверждён, `watch_all_hit` не включается.

Все четыре используют прежний runner A SHA-256 `b8d7162cc11944853dd46d17ac7d16d791526276db6c59ed9e45c8c93eb9c132`, замороженный wrapper SHA-256 `b75711ad1b325339423efd6d347a29817c46ae2b0e3365628c948e1e7b2bf289`, UID 501/nice −5 и явный Q65536. Проверены prefix и полные COM1/events SHA, конечный порядок и endpoint SIGTERM −15; final retired отсутствует. [Компактные данные с SHA всех proof, events, COM1 и summary](data/geekbench-smp-watch-all-hit.json), SHA-256 `bf4301e3ceaa4f3e3654e2ef0cda116a99c2c1401fd5d8b4e1e7cea0480ab592`. Длительный `115322` оставался фоновым; полный benchmark не запускался.

### TLB13: ограниченные gate-проверки

Прототип в отдельной копии меняет только `TLB_BITS` 12 → 13 относительно 942-файлового манифеста Q4; A runner SHA-256 `c0b08936d62d7640491bb730b0b47d45faf69e590e029239e220cc067d881d36`, B `6baa90faf1cfe8067f0ece24f71cce61242bb1a8d3f7001a8f6328e9f18b5b5a`. Все запуски 4 vCPU, явный Q65536, UID 501/nice −5, остановлены на endpoint SIGTERM −15. Завершённый retired и полное равенство работы не получены. [Компактные данные и SHA](data/geekbench-smp-tlb13.json) — `78dbab3947a84e437f5aaf35911fffe683f8e107a209374aa430745497184a3e`.

Первый File → Navigation A/B/B/A (`151957`, `152156`, `152334`, `152504`) дал 102,479872791; 81,836518542; 74,613018375; 95,983030959 с: медианы 99,231451875 → 78,2247684585 с (−21,1694%), порог пройден. На фоне `115322` перешёл HDR → Photo Filter, температура не контролировалась.

Заранее заданный File → Clang A/B/B/A (`152739`, `153310`, `153809`, `154330`) дал 315,896211292; 283,285355084; 303,639634375; 308,301727750 с: медианы 312,098969521 → 293,4624947295 с (−5,9713%). Разница медиан 18,6364747915 с меньше размаха B 20,354279291 с, поэтому gate не пройден. Вариант не переводится в production; 1-vCPU и дальнейшие нагрузки TLB в этом эксперименте не выполняются. Частичные результаты не являются полным Geekbench или доказательством корректности.

### ISSUE-861: ограниченный повтор 115322

Повтор `20261213-115322`, 4 vCPU parallel Q4096, runner SHA-256 `d1cfa3b5b0ee404f26e32cd383dd118bcaa46fa433901d98ba5523179bcfb7d7`, UID 501/nice −5, прошёл все 16 Single-Core секций и дошёл до Multi-Core Asset Compression. Гостевые потоки 265–267 получили SIGSEGV error 4 по `0x764fc8c10`, ELF offset `0x222cd9a`; `ODBENCH-END` status 255 и штатный guest shutdown сохранены. Watcher наблюдал segfault через 0,627049 с после маркера Asset и дал процессу завершиться естественно: native exit 0, `final_valid=true`, summary `completed=false`, 3 665 140 775 562 retired, host wall 18 101,767 с; wrapper exit 1. Следующий Running не наблюдался. Полный Geekbench не завершён. [Компактные markers, snapshot и SHA](data/geekbench-smp-issue861-115322.json); полный COM1 и capture остаются в `work/`.

Три native #PF snapshot на vCPU 1, 2 и 3 имеют `CR2=0x764fc8c10`, `R14=0x764fc8c00`, одинаковые instruction bytes `410fb64610a8010f85f9feffff` и `CR3=0x1039f7000`; PML4 entry равен нулю (NotPresent). Три разных dispatcher адреса в RAX (`0x55f081776700`, `0x55f081776680`, `0x55f081776600`) содержат по смещению `+0x40` одинаковый ненулевой qword `0x764fc8c00`. Он не выровнен по странице; снимки подтверждают цепочку чтения, но не происхождение значения, момент его записи или причину сбоя. Сходство с прежним Asset fault не доказывает общий механизм. ISSUE-861 остаётся открытой.

Наблюдённые интервалы между завершёнными LF-маркерами Multi-Core, секунды: File → Navigation 162,177726; Navigation → HTML5 47,793676; HTML5 → PDF 62,112179; PDF → Photo 236,416439; Photo → Clang 855,492699; Clang → Text 374,374854; Text → Asset 106,050575. Это host-наблюдения при сопутствующих измерениях, не чистый benchmark и не скорость гостя.

`analyze_vcpu_sample.py` разобрал все 11 host samples: пять Single и шесть Multi, включая отдельный PDF `extra` и Photo/Clang/Text `catch`; на каждом vCPU сумма exclusive равна total. [Компактный анализ](data/geekbench-smp-issue861-samples.json) содержит top named и категории, полный анализ и samples остаются в `work/`. Например, ранний Multi File sample показывает anonymous exclusive vCPU 0–3: 3/2434, 4/2434, 1/2434, 1470/2434; второй File sample: 573/2380, 671/2380, 628/2380, 534/2380. PDF: 402/2395, 886/2395, 335/2395, 1235/2395; Photo: 358/2208, 351/2208, 377/2208, 385/2208; Clang: 959/2326, 893/2326, 949/2326, 923/2326; Text: 355/2206, 352/2206, 360/2206, 287/2206. Это host stack samples, не retired или измерение throughput; категории exclusive, вложенные inclusive нельзя складывать.

У обоих исходных Multi наблюдателей пригодны два File sample; остальные стадии они пропустили из-за опережения COM1 относительно events. PDF `extra` имеет одинаковый LF prefix до/после, `catch` имеет такие же устойчивые границы для Photo, Clang и Text; на Asset usable sample нет из-за почти немедленного crash. Выборки не задают точную границу исполнения инструкции; интервалы и activity другого процесса не сопоставляются по разным monotonic шкалам.

### Fixed-work: опрос двух тихих NVMe

На замороженном снимке до исправлений JIT выполнены по две серии A/B/B/A Q4096/65536 для каждого из режимов 1 active + 3 HLT и 4 active, N=10 млн на активный поток, parallel unified TSO; два NVMe без внешней нагрузки и payload DMA. Во всех 16 запусках проверены UID 501/nice −5, одинаковый SHA binary до/после, точный retired и успешный oracle, `source_free=true`, `refresh_device_lines=true`, `service_nvme=true`. Исходные 942 файла `src-nv` совпали с [манифестом](data/geekbench-smp-nvme-polling-sources.sha256), SHA-256 `7ff47e3721392ac20f4696342669845ce57e71a7eb3bbf679258343327d0aea8`; binary SHA-256 `b016dda73c2a2824a7d44d177a424285c7d41693cbdb54718175dc212c8353d1`. [Компактные данные](data/geekbench-smp-nvme-polling.json), SHA-256 `9282b568cbe484d64478450c41b53aa54c2bf8e4f742097486c8eea1aacb0d9b`.

| Активных | Q4096 pooled median | Q65536 pooled median | Улучшение pooled | Серии 1 / 2 |
|---|---:|---:|---:|---:|
| 1 | 26,267771 мс | 20,681063 мс | 21,2683% | 35,0708% / 21,9336% |
| 4 | 138,881271 мс | 25,115396 мс | 81,9159% | 81,5149% / 82,0083% |

Заранее заданные критерии улучшения обеих серий и объединённого пула, непересечения диапазонов и отсутствия регресса пройдены. Первый baseline 1 active 38,153334 мс заметно выше трёх других (26,003–26,356 мс), поэтому показаны обе серии и весь разброс в данных. На этот раз фон `115322` уже завершился; thermal состояние не контролировалось. Timer включает запуск потоков, cold JIT, исполнение и join, исключает setup. Это fixed-work с опросом тихих устройств, не реальный I/O или Geekbench; latency отдельно не измерялась, прежние IRQ/STOP latency нельзя выдавать за результат этой серии.

### Ограниченный контроль Fix 171659

`20261213-171659` прошёл все 16 Single-Core секций, все восемь Multi-Core до завершённой строки `Running Object Detection`. На этой границе watcher остановил native runner SIGTERM −15: `next_running`, `final_valid=true`, wrapper 143, `completed=false`, final retired отсутствует. Наблюдаемых segfault и ODBENCH-END до остановки нет; результат не является полным Geekbench или score. Это один интеграционный проход после обоих XMM исправлений и изменения Q4096 → Q65536; отсутствие падения на данном проходе не выделяет причину и не гарантирует последующие Asset или Navigation. Release runner SHA-256 `59db3dc9064d90d56f407c474268c09ebfcd5227effb62a3d1dfa2a3e81ba499`, 4 vCPU, UID 501/nice −5. Финальные prefix hashes, граница и все интервалы — в [компактных данных](data/geekbench-smp-fix-171659-intervals.json), SHA-256 `e38411c0a55786b4d05efc560a883e0ed55fd107225c177cbbab4e2af75f4b74`.

Семь Multi-Core интервалов LF-to-LF, секунды:

| Секция → следующая | Старый 115322 Q4096 | Новый 171659 Q65536/Fix |
|---|---:|---:|
| File Compression → Navigation | 162,177726 | 64,380102 |
| Navigation → HTML5 | 47,793676 | 21,960773 |
| HTML5 → PDF | 62,112179 | 28,103583 |
| PDF → Photo | 236,416439 | 108,933190 |
| Photo → Clang | 855,492699 | 184,246135 |
| Clang → Text | 374,374854 | 220,399932 |
| Text → Asset | 106,050575 | 64,091960 |

Новый File → Asset 692,115675 с, старый 1844,418148 с. Новый Asset → Object Detection 209,682903 с; старый Asset завершился segfault через 0,627049 с, поэтому эти два Asset исхода не сравнивают одинаковую работу. Каждая колонка — один диагностический проход с отличающимися фоном, измерительной нагрузкой, quantum и runner; по ним нельзя приписать разницу отдельному изменению или заявить повторяемое ускорение.

Все 24 снимка — по одному на секцию — имеют совпадающие LF prefix до/после, проверенные SHA samples и ps, 4 vCPU и exclusive суммы. [Компактный анализ](data/geekbench-smp-fix-171659-samples.json), SHA-256 `3a65b00b0b2b82a8c1bb7566ccf3f1fd8f0b20cf7c2d48b1460be3cef761b45d`; полные samples, ps, guest COM1 и полный анализ остаются в `work/`. Например, в Multi File Compression сумма четырёх vCPU stack observations: mutex wait 7,3%, semaphore wait 17,1%; это разбиение host samples, а не CPU time, throughput или доказательство guest hotspot. Вся таблица и top-5 exclusive buckets сохранены для каждой из 24 выборок; категории не суммируют вложенные inclusive frames.

Наблюдатель [fullwatch](data/geekbench-smp-fullwatch.py.txt), SHA-256 `559e982d96ee41340a7dbb56959caf7c7a24488bc28da139a9928706abb163c9`, прикрепляется после появления COM1: `python3 docs/reports/data/geekbench-smp-fullwatch.py.txt RUN_DIR --pid PID --runner RUNNER --runner-sha256 SHA256`. Выборка назначается через 5 с от локального наблюдения маркера, поэтому это не точное гостевое instruction time. Для анализа использован [analyze_vcpu_sample.py](data/geekbench-smp-analyze-vcpu-sample.py.txt), SHA-256 `8d4ed6ecb12a1b8beb2b9d2dd9cc2cfc935289cbff3e8f5b3f130490efd8b5ed`: исходные байты не менялись, только в памяти имя image `(in runner-Fix` заменено на `(in od_runner-Fix`, чтобы штатная классификация VM parent распознала release binary. Воспроизвести разбор можно через `runpy.run_path` этого файла и вызов `parse(sample.read_text().replace('(in runner-Fix', '(in od_runner-Fix'))`; SHA относится к исходному sample.

Контрольные проверки сборки Fix: Turbo suite 479 passed / 17 ignored, включая обе XMM регрессии; отдельно `turbo-frame-pointer` — 3 passed, `windows_smp_cli_reports_two_cpus_and_validates_parallel` — 1 passed. Короткий smoke `171250` с budget 19 млрд подтвердил Q65536 и COM1 parity; отдельная локальная запись процесса подтвердила UID 501/nice −5 и путь runner; SHA-256 этой записи `af2f80accd88555c4d677cf1449a7dd2ad6037c9174d87549d4695be5cd6c129`. Это тесты выбранных контрактов, не доказательство полной корректности всех режимов.

<a id="verification-smp"></a>
### Чтение одного дескриптора VERR/VERW на четырёх vCPU

В профиле Multi PDF Renderer 171659 из 9132 наблюдений потоков vCPU
2621 пришлись на barrier, 691 на acquire_exclusive, из них 304 внутри
descriptor_query. В HTML5 соответствующие числа 9016, 2142, 533 и 227.
[Все восемь секций и SHA-256](data/geekbench-smp-verification-stacks.json).
В [парсере](data/geekbench-smp-analyze-vcpu-sample.py.txt) классифицируем
каждое exclusive наблюдение по наличию в стеке `17acquire_exclusive`
(внутри разделяем по `16descriptor_query`), затем `11SharedState7barrier`.
Инициатор ожидания barrier неизвестен, наблюдения не определяют выигрыш
или точный вид инструкции.

Apple M3 Max, macOS arm64, rustc 1.99.0, release fat LTO, codegen-units=1,
`cargo build --release --offline -p od-runner --features s8-20-nvme-fixture`.
Новая VM на каждую точку, холодный JIT, 2048 МиБ, unified, 4 parallel vCPU,
обычный Q65536, два NVMe, один firmware и ядро Debian с SHA-256
`14159c607ad9762133db41e479dafecde1d6a5fe715a8d65d292a3262e4b6bed`.
UID 501, nice −5 проверен для каждого native PID. Температура и фоновая
нагрузка ОС не контролировались. В отдельном initrd четыре закреплённых
за разными vCPU процесса заполняют каждый свои 32 МиБ по одному u64 на
4096 байт, после общего барьера обновляют слова и проверяют сумму.

Пробный init с невыровненным стеком вызвал #GP на movdqa, исправлен ELF
entry, запуск исключён. В отдельной диагностике за всё время работы VM
считали входы в `descriptor_query` по типу и остатку линейного адреса
по модулю 8. Это не число успешных обращений к RAM или остановок. Для
обычного mmap все 6968 вызовов — выровненные VERW, доставлено всего 104
исключения. Для проверки частых page faults в основном варианте запрошен
MADV_NOHUGEPAGE только для этих четырёх отображений. Контрольное mmap
без подсказки отличается также числом повторных проходов (512 вместо 64).
Сравнение только внутри каждого режима.

Для воспроизведения скопировать [init.c](data/geekbench-smp-verification-init.c.txt)
и [prepare.py](data/geekbench-smp-verification-prepare.py.txt) под этими именами
в новый каталог `$L/pages`. Из корня проекта с готовым Debian bench выполнить
`python3 "$L/pages/prepare.py"`. Для `$L/finalguest` использовать тот же
prepare и init с ROUNDS=512 без двух строк про madvise (комментарий и SC(28)).
В каталог `$L` положить release runner-A и runner-B, [measure.py](data/geekbench-smp-verification-measure.py.txt).
Из корня проекта под UID 501, nice −5 в чистом окружении выполнить
`python3 "$L/measure.py" pages A-p0 B-p1 B-p2 A-p3 A-p4 B-p5 B-p6 A-p7`,
аналогично для finalguest с префиксом g вместо p. Граница 360 с и 20 млрд
инструкций на загрузку. Времена host monotonic по полным строкам COM1
с опросом раз в 2 мс. Короткие этапы чувствительны к задержке вывода.

В диагностической VM с 4 КиБ было 32809 исключений и 90236 входов в
VERW, все выровнены, VERR/LAR/LSL отсутствовали. Счётчик исключений
агрегирован по типам за всю VM. Часть VERW могла приходиться на
sched_yield при ожидании других процессов. Ни один диагностический
запуск не использовался для замера времени.

A — прежний шлюз, SHA-256 `59db3dc9064d90d56f407c474268c09ebfcd5227effb62a3d1dfa2a3e81ba499`.
B — [одиночное чтение](../specs/MEMORY_MODEL.md#побочные-записи-дескрипторов-s6-26),
SHA-256 `455035d8d3b7e175ce55e6464001e2fba7eb2b67fa5708af3c11142eb07e3a81`.
Сверены 942 записи манифеста каждой сборки, отличаются только
`od-isa/src/{execute,memory}.rs` и `od-machine/src/paged_memory_adapter.rs`
в crates. Предварительная сборка при параллельном изменении тестов исключена.
Сборка B заново собрана и проверена по окончательному манифесту.

Медианы двух серий ABBA в миллисекундах. Первая фаза от start до
последнего F, повторная от warm-start до последнего D (включая сумму),
весь тест от start до PASS. У всех 16 VM совпали четыре результата, есть
все маркеры, штатный Shutdown, ошибок не обнаружено.

| Вариант | Метрика | A | B | Изменение времени |
|---|---|---:|---:|---:|
| [4 КиБ](data/geekbench-smp-verification-p.json) | Первое заполнение | 2606,291 | 1738,479 | −33,30% |
| 4 КиБ | Повторные проходы | 108,078 | 105,407 | −2,47% |
| 4 КиБ | Весь тест | 2728,891 | 1856,294 | −31,98% |
| [Обычное mmap](data/geekbench-smp-verification-g.json) | Первое заполнение | 58,055 | 21,623 | −62,75% |
| Обычное mmap | Повторные проходы | 748,761 | 734,493 | −1,91% |
| Обычное mmap | Весь тест | 811,777 | 764,057 | −5,88% |

При 4 КиБ время первого заполнения снизилось на 35,47% и 30,12% по
отдельным сериям, диапазоны 2396–2757 и 1709–1774 мс. Получено 32808–32809
исключений. Время всей VM с загрузкой и остановкой 5,999 → 5,314 с,
user+sys дочерних процессов (включая ps) 14,806 → 13,119 с по медиане.
При обычном mmap первая фаза очень короткая и шумная, диапазоны всего теста
пересекаются. На повторных проходах стабильного выигрыша не установлено.
Эффект включает устранение журнала и повторного определения физического
адреса для проверки будущих записей. Вклад ожидания шлюза отдельно не измерен.

#### Проверка File Compression в Debian

[Журнал и подтверждения границ](data/geekbench-smp-verification-file.json),
[наблюдатель](data/geekbench-smp-verification-control.py.txt). Для повтора
сохранить наблюдатель в `work/debian-bench/smp_order_control_runner.py`
с правом исполнения. В том же порядке ABBA, в чистом окружении от UID 501
с проверкой nice −5 использовать `OD_SECTION_RUNNER=$L/runner-A` или
`$L/runner-B`, `OD_SMP_CONTROL=parallel OD_SMP_ENDPOINT=navigation`
и `python3 tools/bench/debian_bench.py --runner work/debian-bench/smp_order_control_runner.py --vcpus 4 --mode geekbench --budget 1200000000000 --com1-live`.
Поле debug в summary относится к обёртке, SHA native release подтверждены
отдельно. Четыре интервала от LF File Compression до LF Navigation
в Single-Core, четыре vCPU, секунды по часам хоста.

| Запуск | Версия | Секунды |
|---|---|---:|
| 223657 | A | 94,182927 |
| 223846 | B | 90,530465 |
| 224031 | B | 92,821326 |
| 224218 | A | 94,485265 |

Все остановлены на заданной границе (SIGTERM −15, обёртка 143, completed=false,
без итогового retired). Медиана 94,334096 → 91,675895 с, −2,82%, пары
−3,88% и −1,76%. Регрессии не выявлено. Порог 5% для заявления об ускорении
этой секции не достигнут. Это не измерение Multi-Core и не итоговый score.

Узкий путь принят по повторяемому эффекту на первой записи страниц и двум
контролям без регрессии. Он не зависит от гостя, нагрузки и числа vCPU,
действует также на Parallel с 2 и 3 vCPU, где производительность отдельно
не проверена. Долгие Multi и повторное воспроизведение ISSUE-861 в этот
контроль не входили. Sol проверил код и 16 VM. При превышении 360 с
наблюдатель запрашивает остановку, время ожидания выхода после сигнала
не ограничено. Во всех 16 точках гостевая ОС выключилась самостоятельно.

Проверки: cargo fmt --all -- --check, cargo check --workspace --all-targets
--offline, cargo test --offline -p od-isa -p od-machine --lib (2804 + 3613
прошли, 1 + 47 пропущены), tools/check_layout.py. Успешны, в сборке есть
предупреждения. Покрыты supervisor fault, совпадение A/D и уведомлений с
общим путём, MMIO, width, interleaved и переход между страницами.

<a id="gate-wait-smp"></a>
### Задержки у шлюза после VERR/VERW

База B — принятая выше сборка. Хост, параметры release, ядро, образы,
4 vCPU Q65536, проверки и границы фаз те же. Во всех запусках отдельный
процесс с UID 501 и nice −5. Сборки и нагрузки не совмещались. Диагностика
и подбор параметров не входят в подтверждающие серии.

В течение секунды после маркера start с 4 КиБ на B наблюдались 3112
стеков vCPU. У 1057 конечный кадр ожидания семафора находился под
`barrier`, у 328 — под `begin_descriptor_scope → acquire_exclusive`.
[Разбиение стеков](data/geekbench-smp-stall-stacks.json) сделано тем же
парсером по полному пути от корня, сначала захват, затем barrier, затем
остальные descriptor и прочие. Выборка закончилась до первого F.

Для разделения затрат собрана [отдельная диагностика](data/geekbench-smp-stall.patch).
[Счётчики четырёх запусков](data/geekbench-smp-stall-times.json) охватывают
всю VM. Начало ожидания после успешного CAS, в ожидание входит kick_all.
Единая отметка готовности отделяет ожидание от удержания.
Освобождение от момента перед публикацией NO_OWNER до возврата kick_all.
Проигравшие CAS и ожидающие у barrier учитывались отдельно. Время потоков
перекрывается, счётчики, часы и редкие снимки сами влияют на исполнение.
На этих VM нет split LOCK, все запросы дескрипторного шлюза завершились.
Вариант 4 КиБ дал 213986 и 213754 захвата, обычный mmap — 147896 и 147884.
Большинство захватов приходится на загрузочный CPU. Для остальных трёх
vCPU вместе при 4 КиБ средние на один захват по двум запускам составили
8,76 и 9,18 мкс на сбор, 1,51 и 1,49 мкс на удержание, 1,76 и 1,75 мкс
на освобождение. Это не изолированное время обработки одного #PF.

Для диагностик применить каждый патч по отдельности к B и собрать как B.
[Наблюдатель](data/geekbench-smp-stall-watch.py.txt) запускается как measure.py
выше, имя runner берётся из части перед первым дефисом. В этой версии после
360 с отправляется SIGTERM, затем через 2 с при необходимости SIGKILL,
ожидание после сигнала ограничено ещё 5 с. Все принятые точки завершились
штатно. Счётчики относятся к runner-T, точки T-p0, T-p1 (pages), T-g0 и
T-g1 (finalguest). Первую версию счётчиков с пересекающимися границами
интервалов исключили до запусков.

[Проверка сна](data/geekbench-smp-probe.patch) на одном временном runner-P
в двух порядках, отдельные процессы. Передавать через окружение
OD_GATE_OWNER_US, OD_GATE_PEER_US и OD_GATE_LAST_PEER из полей owner, peer,
last [первого отбора](data/geekbench-smp-stall-spin.json). Единица времени
в полях first, warm и total — микросекунда. Изменение уведомления владельца
только последним соседом дало 1767,79 против 1676,03 мс первого заполнения.
Активное ожидание соседями по 5 и 20 мкс дало 2020,70 и 2336,15 мс с ростом
затрат CPU хоста. При 5 мкс только у владельца сначала получили 1570,27 мс,
но в [повторной проверке](data/geekbench-smp-stall-owner.json) на четырёх
точках каждого варианта 0/2/5/10 мкс медианы 1655,58/1711,16/1634,97/1651,88 мс.
Ни один из этих вариантов не принят.

[Второй прототип](data/geekbench-smp-admit.patch) проверял возможность
не начинать лишний квант при уже видимом запросе другого владельца.
[Точки](data/geekbench-smp-stall-admit.json) на одной сборке runner-U,
по четыре загрузки на режим. Поле owner в этом файле — код OD_GATE_ADMIT,
поля peer и last не используются. При значении 0 (контроль) первое
заполнение 1674,27 мс, при 1 (проверка после обработки INIT/SIPI/NMI)
1658,03 мс, при 2 (перед сбросом kick) 1658,07 мс, при 4 (только при
освобождении, полный kick владельцу, unpark ожидающим активным соседям)
1694,34 мс. Диапазоны пересекаются, изменения отклонены.

[Третий прототип](data/geekbench-smp-tail.patch) проверял раннюю публикацию
quiet после dispatch и до учёта времени. Для этого эксперимента проверена
фиксированная цепочка PIT/UART/PCI NVMe без других устройств и без наблюдения
кадров. Передача данных закончена в dispatch, а оставшийся опрос MSI-X/INTx
меняет состояние APIC и устройств, без обращения к гостевой RAM. Для общего
динамического BoardIrqSource такой гарантии нет. [Точки](data/geekbench-smp-stall-tail.json)
с runner-V, поле owner содержит OD_GATE_TAIL. Режим 0 (контроль) 1631,59 мс,
1 (только если есть другой владелец) 1672,62 мс, 2 (всегда на этой границе)
1652,45 мс. Отказались от изменения. Не переносить этот эксперимент
на другие цепочки устройств. Кодовые обозначения runner-P/U/V и переменные
окружения относятся только к отдельным временным сборкам.

#### Повторная проверка прежнего патча на четырёх активных vCPU

[Патч](data/geekbench-smp-gate-candidate.patch) наложен без изменений на B,
других отличий в манифесте нет. Runner-K SHA-256
`c1a04d35cdf426ed62e626c726d5ee26c92da9d898ff8497cd47ca44488c76aa`.
Две BKKB на каждый режим, [4 КиБ](data/geekbench-smp-stall-pk.json) и
[обычный mmap](data/geekbench-smp-stall-gk.json). Первое заполнение 4 КиБ
1670,70 → 1397,60 мс, −16,35% в пуле, −16,44% и −17,89% по сериям.
Весь тест 1790,35 → 1518,47 мс, повторные проходы 107,09 → 107,38 мс.
Для всей загрузки CPU user+sys 12,573 → 8,776 с (−30,2%).
Обычный mmap, весь тест 757,43 → 791,80 мс, повторные проходы
724,99 → 765,79 мс (+5,63%). При пересечении диапазонов это не доказанная
регрессия, но заданный порог 5% нарушен. K не принят.

У K подтвердился и дефект порядка событий. Тест
`source_free_pending_nmi_unblocked_by_iret_precedes_next_guest_store`
ставит ожидающий NMI до запуска потока, когда новый kick не может скрыть
ошибку. После IRETQ на K гостевая запись оказалась видна обработчику NMI
(1 вместо 0). Этот же тест на B и на C проходит. Дефект относится к K.

#### Выборочное пробуждение с сохранением проверки NMI

[Изменение исполняемого кода B → C](data/geekbench-smp-stall-production.patch)
затрагивает только `crates/od-machine/src/parallel_run.rs`. Владелец шлюза
требует выхода к границе инструкции только у соседей, ещё не объявивших
`quiet`. При освобождении он будит ожидающих активных соседей без запроса
ещё одного выхода из гостя. Квант владельца продолжается, кроме путей
доставки NMI, обслуживания отложенной работы NVMe и вызова после
`NmiBoundary::Held`. Используется результат уже выполненного опроса.
[Порядок публикации флагов](../specs/MACHINE_CONTRACT.md#s6-34--потоки-vcpu-kick-и-остановка)
сохранён. Реальные запросы прерываний и остановки независимы.
Изменилась в том числе частота возврата из кванта и связанного с ним
учёта. Не выделяем вклад одной только парковки потока.

Для повтора на B применить патч и собрать той же командой, сохранить
как runner-C. SHA-256 измеренного C
`4231100e5c3608ebe06a8e49370a7b47d1c46f66203abe6ec0216a3a7ca890f7`.
Из 942 файлов манифеста B изменился один. Между снимком для измерения
и финальной проверкой уточнили только тесты в этом файле. SHA-256 до
`#[cfg(test)] mod tests` в обеих версиях C
`eccbd5afcd10cf8170428803dc91685553942f60f2fd81bf56ac63e965eb26a2`.
Сохранить наблюдатель как watch.py рядом с runner-B и runner-C. При
тех же условиях запуска через nice под UID 501, конечный nice −5,
выполнить из корня проекта по очереди

```sh
python3 "$L/watch.py" pages B-pc0 C-pc1 C-pc2 B-pc3 B-pc4 C-pc5 C-pc6 B-pc7
python3 "$L/watch.py" finalguest B-gc0 C-gc1 C-gc2 B-gc3 B-gc4 C-gc5 C-gc6 B-gc7
```

Медианы всех четырёх точек каждой версии, по две серии BCCB. У всех 16
загрузок проверены UID, приоритет, версия runner до и после, полный
порядок групп маркеров, успешный статус каждого из четырёх процессов
с проверкой суммы, PASS и Shutdown. На [страницах 4 КиБ](data/geekbench-smp-stall-pc.json)
за всю VM доставлено 32798–32800 страничных исключений, на
[обычном mmap](data/geekbench-smp-stall-gc.json) 94–95. Медианы в мс,
кроме двух последних строк в секундах. CPU — сумма user+sys дочерних
процессов наблюдателя за всю загрузку, включая проверку ps.

| Интервал | 4 КиБ B | 4 КиБ C | Изменение | mmap B | mmap C | Изменение |
|---|---:|---:|---:|---:|---:|---:|
| Первое заполнение | 1793,41 | 1482,61 | −17,33% | 27,16 | 23,30 | −14,22% |
| Повторные проходы | 117,65 | 117,80 | +0,13% | 865,53 | 788,03 | −8,95% |
| start → PASS | 1922,07 | 1611,84 | −16,14% | 898,99 | 817,52 | −9,06% |
| CPU всей VM, с | 13,208 | 9,079 | −31,27% | 11,932 | 8,251 | −30,85% |
| От запуска до выхода, с | 5,185 | 4,157 | −19,82% | 4,314 | 3,387 | −21,49% |

Первое заполнение 4 КиБ по сериям −19,17% и −20,21%. Диапазоны B
1674–2033 мс и C 1380–1512 мс разделены. Медиана объединённых точек
рассчитана заново, без усреднения процентов. В повторной фазе 4 КиБ
различий практически нет. Короткая первая фаза обычного mmap особенно
чувствительна к опросу COM1. Различие между K и C в повторной фазе
обычного mmap нельзя приписать проверке NMI по результатам разных серий.
Температуру и фон ОС не фиксировали. Рост расхода памяти не измеряли.

Три новых теста проверяют порядок NMI после IRETQ, отсутствие лишних
флагов у владельца и спящего соседа, а также сохранность реального IRQ
у проигравшего запрос на шлюз при отпускании владельцем. Последний
проверяет флаги и ожидающий вектор в IRR при IF=0. Доставка маскируемого
прерывания при IF=0 не ожидается. Отдельного доказательства конкретного
порядка смены нескольких владельцев эти тесты не дают.

#### Ограниченный File Compression после изменения пробуждений

Повторить предыдущий контроль Single-Core с тем же наблюдателем и runner-B
и runner-C, по четыре vCPU, без переопределения кванта. Время в секундах.
ID по UTC, первые пять запусков 13 декабря, остальные 14 декабря.

| Серия | Запуск | Вариант | File Compression → Navigation |
|---|---|---|---:|
| [BCCB](data/geekbench-smp-stall-file.json) | 235042 | B | 98,846621 |
| | 235238 | C | 101,324440 |
| | 235432 | C | 97,837765 |
| | 235622 | B | 92,792906 |
| [CBBC](data/geekbench-smp-stall-file-reverse.json) | 235839 | C | 91,560444 |
| | 000025 | B | 96,794927 |
| | 000216 | B | 94,825032 |
| | 000405 | C | 90,466831 |

Первая серия 95,819764 → 99,581103 с (+3,93%), обе пары медленнее
(+2,51% и +5,44%). Из-за близости к порогу 5% добавлена вторая серия
с обратным порядком. В ней 95,809980 → 91,013637 с (−5,01%), обе пары
быстрее (−5,41% и −4,60%). По всем точкам 95,809980 → 94,699105 с
(−1,16%). Диапазоны перекрываются. Влияние на Single File не установлено.
Проверены полные строки LF, SHA префиксов, конечного COM1 и событий, один
и тот же kernel, initrd и бюджет, native runner до и после, UID 501,
nice −5. Восемь остановок на Navigation по SIGTERM, код native −15,
обёртки 143, completed=false, итогового retired нет.

C принят по двум сериям с четырьмя активными процессами на 4 КиБ после
проверок обычного mmap, порядка событий и ограниченного File. Результаты
K в сравнение B и C не входят. Производительность на 2 и 3 vCPU,
многоядерные секции Geekbench и повторное воспроизведение ISSUE-861
на этой версии не проверялись.

<a id="scale-after-wakeup"></a>
#### Эффективность на ядро после изменения пробуждений

Отдельная [серия из 16 загрузок C](data/geekbench-smp-stall-scale.json)
измеряет масштабирование при одинаковом объёме работы на процесс.
Гостевое ядро Debian, тестовый initrd и границы те же, что для 4 КиБ выше.
D — 1 vCPU с настройками по умолчанию, T — 1 vCPU с явным TSO, S — 4 vCPU
с одним рабочим процессом на CPU0, P — 4 vCPU с четырьмя рабочими процессами,
по одному на vCPU. В S ОС вправе использовать остальные vCPU. В P вчетверо
больше данных и проверок, стартовая и конечная синхронизация входят в
измерение соответствующих фаз. Один процесс обрабатывает 32 МиБ с шагом
4096 байт. В повторной фазе он 64 раза обновляет те же слова и сверяет сумму.

Для D/T/S в новом каталоге `$L/onepage` повторить подготовку pages, заменив
в init.c `#define N 4` на `#define N 1` и оставив только `sh->result[0]==0`
из четырёх проверок массива в конце. [Наблюдатель](data/geekbench-smp-stall-scale.py.txt)
проверяет, что это единственные различия исходников. Сохранить его рядом
с runner-C как scale.py. Вызов после `python3 "$L/onepage/prepare.py"`
с прежним окружением из корня через nice от обычного пользователя

```sh
python3 "$L/scale.py" D0 T0 S0 P0 P1 S1 T1 D1 S2 P2 D2 T2 T3 D3 P3 S3
```

Проверены UID 501, nice −5, конфигурация по serial и отчёту VM, запрошенная
нагрузка, порядок полных строк, статусы рабочих процессов, PASS и Shutdown.
У D и T доставлено по 8207 страничных исключений, у S 8208, у P 32798.
Медианы в мс, в скобках минимум и максимум четырёх запусков.

| Режим | Первое заполнение | Повторные проходы | start → PASS |
|---|---:|---:|---:|
| D | 72,56 (72,54–75,21) | 76,90 (75,60–78,63) | 157,04 (156,07–157,29) |
| T | 80,10 (78,57–84,65) | 87,69 (84,68–87,83) | 175,46 (175,36–178,41) |
| S | 322,40 (275,17–354,30) | 94,64 (92,14–97,96) | 425,51 (376,65–463,38) |
| P | 1389,18 (1374,70–1444,66) | 108,27 (103,49–111,29) | 1506,32 (1490,12–1572,34) |

Относительная производительность на процесс равна отношению медиан D/P,
общая пропускная способность — 4 × D/P. При первом заполнении получены
5,22% на процесс и 0,209× суммарно, при повторных проходах 71,02% и 2,841×.
При сравнении внутри одной конфигурации с четырьмя vCPU (S/P) значения
составили 23,21% и 0,928× при заполнении, 87,42% и 3,497× при повторах.
Время до последнего F включает запуск процессов после общего сигнала,
планирование ОС и вывод COM1. Точка P из этой серии характеризует
масштабирование C, в подтверждающие серии BCCB она не входит.

Уже с одним рабочим процессом переход T → S увеличивает время первого
заполнения в 4,02 раза, повторов в 1,08 раза. Переход S → P увеличивает
время в 4,31 и 1,14 раза соответственно. Следующий шаг — в одинаковых
окнах между start и F на S и P раздельно измерить ожидание шлюза при
доставке #PF и возврате из обработчика, работу на других vCPU и обращения
к таблицам страниц. По этим временам нельзя приписать всю потерю шлюзу
или распространить отношения на произвольный код и Geekbench Multi-Core.

#### Проверки изменения пробуждений

В `od-machine` прошли 124 теста из `parallel_run::tests`,
`firmware_board::windows_quantum::tests` и `clock_owner::tests`, 10 пропущены.
Отдельно прошли 28 тестов `turbo::tests::smp` и повтор трёх новых тестов
из parallel_run, один длинный тест пропущен. Всего 152 различных успешных
теста, 11 игнорируемых. Запуск через
`cargo test --offline -p od-machine --lib -- --test-threads=3` с фильтрами
указанных модулей. Проверены конкуренция за split LOCK и повторный захват,
STOP и таймаут, IPI, NVMe, дедлайн таймера AP с большим квантом, TSO и
отзыв трансляций. Полный набор тестов workspace не запускался.
Прошли `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline`,
`git diff --check` и `python3 tools/check_layout.py`. Есть предупреждения
компилятора. Sol проверил код, направленные тесты, контракт, методику и
соответствие исходным журналам обеих нагрузок на память.

#### Контроль рабочей сборки

После проверок заново выполнена сборка из корня
`cargo build --release --offline -p od-runner --features s8-20-nvme-fixture -j5`.
У полученного `target/release/od-runner` (W) SHA-256
`bae1f6a2bf5acb8ddd080df63152cd425e4195fc33de62ca8c472973f30eb7af`.
Бинарник отличается от замороженного C. Различается и размер секции
`__text`. Причина бинарного расхождения не установлена. По 942 записям
манифеста B обе версии отличаются от B только в parallel_run.rs, а друг
от друга по исходникам в этом файле только внутри тестов.

На W повторили отдельно обе серии на [4 КиБ](data/geekbench-smp-stall-pw.json)
и [обычном mmap](data/geekbench-smp-stall-gw.json). Для повтора использовать
watch.py с runner-W, заменить C на W, pc на pw и gc на gw в командах выше.
Проверки UID 501, nice −5, целостности, гостевых результатов и Shutdown
успешны для всех 16 точек. Медианы по двум сериям BWWB на каждый вариант

| Метрика | 4 КиБ B → W | Обычный mmap B → W |
|---|---:|---:|
| Первое заполнение, мс | 1733,54 → 1464,76 (−15,50%) | 21,81 → 21,41 (−1,85%) |
| Повторные проходы, мс | 109,34 → 107,94 (−1,28%) | 767,53 → 748,47 (−2,48%) |
| start → PASS, мс | 1854,95 → 1585,78 (−14,51%) | 796,36 → 775,16 (−2,66%) |
| CPU всей VM, с | 13,068 → 9,076 (−30,55%) | 10,960 → 7,903 (−27,90%) |

Для первого заполнения 4 КиБ по сериям −15,50% и −17,98%, все точки
W быстрее всех точек B. На обычном mmap диапазоны start → PASS
пересекаются, устойчивый выигрыш более 5% по этому интервалу повторно
не подтверждён. Замеры File и масштабирования относятся к C. На W их
отдельно не запускали. Sol сверил исходные журналы File и масштабирования
с компактными данными и проверил итоговые выводы.

<a id="pf-window"></a>
### Первое заполнение на 4 vCPU, окно start → последний F

Отдельный этап 13 декабря по времени хоста, 14 декабря UTC. Конфигурация
хоста, версия Rust, параметры release и загрузка те же, что в
[контроле масштабирования](#scale-after-wakeup). S — один закреплённый
рабочий процесс на CPU0, P — четыре, каждый на своём vCPU. На процесс
8192 первые записи с шагом 4 КиБ в 32 МиБ анонимного отображения, затем
64 прохода и проверка суммы. Подготовка каталогов onepage и pages как выше.
Задача выполняется в Debian на четырёх parallel vCPU с Q65536, 2 ГиБ RAM
и двумя NVMe. Отдельная VM с холодным JIT для каждой точки. Отметка F
означает конец заполнения, не конец жизни VM. Все проверки после F остаются.

[Контроль W без счётчиков](data/geekbench-smp-pf-base.json). Использован
`target/release/od-runner` SHA-256
`bae1f6a2bf5acb8ddd080df63152cd425e4195fc33de62ca8c472973f30eb7af`.
В [scale.py](data/geekbench-smp-stall-scale.py.txt) заменить имя runner-C
на runner-W и сохранить как scale-W.py. Из корня с тем же окружением
через nice, UID 501 и конечный nice −5, выполнить
`python3 "$L/scale-W.py" S10 P10 P11 S11 P12 S12 S13 P13`.
Проверены все восемь загрузок, строки COM1, четыре online vCPU, успешная
проверка рабочих процессов и Shutdown.

| W, время в мс | S, медиана (мин–макс) | P, медиана (мин–макс) |
|---|---:|---:|
| Первое заполнение | 336,85 (327,52–353,35) | 1461,05 (1421,38–1541,78) |
| Повторные проходы | 96,83 (95,65–97,86) | 113,89 (107,51–130,81) |

На заполнении 4 × S/P = 0,922, при повторах 3,401. Здесь обе машины имеют
четыре vCPU. Время отсчитывается с наблюдения полных строк COM1 на хосте.

#### Как разделены интервалы

[Лабораторный патч](data/geekbench-smp-pf-probe.patch) применяется к
копии текущих исходников W. В рабочую VM фазовые маркеры и счётчики
не добавлялись. Хеш списка 942 файлов до патча
`c417ecff09ef238ced95141c6c0766b690abfeca0daae0f4056d2be336ab57a7`.
В изолированном дереве собрать runner-I тем же
`cargo build --release --offline -j5 -p od-runner --features s8-20-nvme-fixture`.
Фаза открывается при передаче в журнал COM1 строки `OD-SMP start` с LF.
На F последнего уникального рабочего процесса фаза закрывается. Интервал
измеряют монотонные часы хоста внутри VM. Внешний наблюдатель отдельно
проверяет полные строки, число и результаты рабочих процессов.

* Вход в #PF охватывает доставку исходного исключения 14 с возможной
  вложенной доставкой. Поиск исходного операнда до исключения и исполнение
  гостевого обработчика в этот интервал не входят. IRETQ охватывает тело
  инструкции в ISA, включая возвраты от других событий. Завершение транзакции
  после выхода из ISA учитывается отдельно в статистике шлюза.
* Категория шлюза фиксируется при входе в acquire. Интервал запроса уже
  включает ожидание после неудачного CAS и сбор остальных vCPU победителем.
  В последний входит также диагностическое чтение флагов quiet. Удержание
  начинается с обнаружения готовности остальных и заканчивается перед
  публикацией NO_OWNER. Освобождение включает пробуждение соседей.
* Время программных обходов вложено в соответствующие интервалы. Полный
  walker включает обновления A/D и уведомления, fast_translate заканчивается
  до отдельного применения A/D и заполнения TLB. Счётчики включают попытки,
  не дают общей стоимости MMU и не измеряют попадания в TLB.
* Для шлюза, барьера, sleep и выполненной работы учитываются только интервалы
  с обеими границами внутри окна. Сон через всё окно может дать ноль
  зарегистрированных снов. Нельзя вычислять простой вычитанием. Для входа
  в #PF, IRETQ и обходов начало должно попасть в окно, конец обрезается
  по последнему F. Длительности разных vCPU перекрываются.

#### Результат профиля

SHA-256 runner-I
`d3e254df14c31d78a6e7e73b21d8189aa2e9e7471f29d6780a413b3d874ec7b8`.
Для запуска взять scale.py с именем runner-I, сохранить как scale-I.py.
Запустить последовательно с тем же приоритетом и флагами. Для подсчёта
сохранить [observe.py](data/geekbench-smp-pf-observe.py.txt) и
[stats.py](data/geekbench-smp-pf-stats.py.txt) в каталоге с результатами.

```sh
OD_PHASE_WORKERS=1 python3 "$L/scale-I.py" S20
OD_PHASE_WORKERS=4 python3 "$L/scale-I.py" P20 P21
OD_PHASE_WORKERS=1 python3 "$L/scale-I.py" S21
OD_PHASE_WORKERS=4 python3 "$L/scale-I.py" P22
OD_PHASE_WORKERS=1 python3 "$L/scale-I.py" S22 S23
OD_PHASE_WORKERS=4 python3 "$L/scale-I.py" P23
python3 "$L/observe.py" W S10 P10 P11 S11 P12 S12 S13 P13
python3 "$L/observe.py" I S20 P20 P21 S21 P22 S22 S23 P23
python3 "$L/stats.py"
```

[Счётчики по потокам](data/geekbench-smp-pf-counters.json). Для каждой из
восьми точек прошла проверка полного протокола S/F/D, суммы, PASS,
UID 501 и nice −5, всех четырёх vCPU, Shutdown и SHA runner. Внешний
интервал у I составил 306,37 мс для S и 1484,00 мс для P. Разброс и влияние
измерительных вставок не позволяют использовать это сравнение с W как
оценку скорости. В таблице указана медиана четырёх запусков. В каждой
точке время потоков суммируется до расчёта медианы, кроме длительности окна.

| Событие | S | P |
|---|---:|---:|
| Длительность окна, мс | 306,35 | 1483,46 |
| Входы в доставку #PF | 8196 | 32777,5 |
| Попытки IRETQ | 8296 | 33138,5 |
| Доставка #PF, мс | 84,80 | 374,23 |
| Запрос шлюза при #PF, мс | 49,58 | 242,61 |
| Удержание при #PF, мс | 21,92 | 82,22 |
| Обходы внутри доставки #PF, мс | 9,44 | 34,57 |
| Тело IRETQ, мс | 22,79 | 458,31 |
| Запрос шлюза при IRETQ, мс | 12,13 | 402,98 |
| Удержание при IRETQ, мс | 5,74 | 34,57 |
| Обходы внутри IRETQ, мс | 5,36 | 28,09 |
| Прочие измеренные обходы, мс | 12,12 | 87,86 |
| Барьер соседей, мс | 210,26 | 2035,32 |
| Входы в сон | 42228,5 | 38,5 |

При P запросы шлюза и барьер вместе занимают 45,79% (43,63–46,60%)
от четырёх длительностей окна. Внутри доставки #PF на запрос приходится
64,60%, внутри IRETQ 87,93%. В среднем по захватам при IRETQ обнаружено
2,83 соседа без quiet, при #PF 1,25 (медианы средних по VM).
Стоимость ожидания здесь больше стоимости самих обходов. Частота входов
в сон в S требует отдельной проверки источников уведомлений. В S20 у
соседей всего 349739 учтённых инструкций и 44754 входа в сон, в S22
одно соседнее ядро выполнило 130549711 инструкций без входа в сон.
Считать всех соседей в S постоянно спящими нельзя.

#### Источники пробуждений

[Второй диагностический патч](data/geekbench-smp-pf-kicks.patch) поверх I
даёт сборку J. SHA-256
`f39d9ee663952f0b21fd697d62c00e4925ad82fcd68d4df94f8e783d3720caad`.
В [данных J](data/geekbench-smp-pf-kicks.json) sent содержит матрицы
в порядке Turbo watch, захват шлюза у соседей, срок таймера, IRQ, прочее.
Строки — вызывающий vCPU 0–3 либо внешний поток, столбцы — адресат 0–3.
В watch матрицы означают число попыток, наблюдение !busy, чётную эпоху,
оба наблюдения и пропущенные уведомления. Признаки снимаются последовательно.
Счётчики показывают вызовы, один такой вызов не обязательно будит поток.
Проверки открытого окна при попытке и при отправке выполняются раздельно.
На границе возможна разница между числом попыток и суммой отправленных и
пропущенных. В этих восьми точках она равна нулю.

Скопировать scale.py с именем runner-J вместо runner-C в scale-J.py.
Для каждой строки таблицы по порядку вызвать из того же окружения
`OD_PHASE_WORKERS=N OD_PF_SKIP_IDLE_WATCH=K python3 "$L/scale-J.py" ID`.
N равен 1 для S и 4 для P. K=1 пропускает только уведомление Turbo при
чётной эпохе адресата. Обработка таймеров, устройства, APIC и шлюз прежние.
Итоговая сверка `python3 "$L/observe.py" J S30 S31 P30 P31 P32 P33 S32 S33`.

| ID | K | Запрошено Turbo | Чётная эпоха | Отправлено Turbo | Входы в сон | Окно, мс |
|---|---:|---:|---:|---:|---:|---:|
| S30 | 0 | 50334 | 50150 | 50334 | 27769 | 325,78 |
| S31 | 1 | 51213 | 50740 | 473 | 73 | 119,43 |
| P30 | 1 | 912898 | 429746 | 483152 | 3 | 1459,95 |
| P31 | 0 | 868084 | 515286 | 868084 | 0 | 1572,25 |
| P32 | 0 | 1028796 | 587505 | 1028796 | 4 | 1442,84 |
| P33 | 1 | 903371 | 439191 | 464180 | 0 | 1553,94 |
| S32 | 1 | 51063 | 50780 | 283 | 99 | 134,07 |
| S33 | 0 | 50299 | 50168 | 50299 | 31360 | 331,31 |

В S30 и S33 больше 99% запросов Turbo были адресованы движкам вне
активного кванта. Движок без гостевой работы возвращался в сон, но
уведомление само по себе не опустошает журнал. Следующий запрос мог
разбудить тот же поток ещё раз. В J с фильтром также упало число
запросов шлюза на остановку ещё не тихих соседей (19335 и 19478 без
фильтра, 283 и 1403 с ним). Лабораторные данные показывают механизм.
Величина эффекта проверялась отдельно на бинарниках без счётчиков.

В той же диагностике доля суммы запросов шлюза и ожиданий на барьере
в четырёх длительностях окна у S упала с 28,00% и 30,92% до 1,24% и
4,07%. У P она осталась высокой. С выключенным фильтром это 43,75%
и 46,91%, с включённым 46,42% и 43,97%. В P30 и P33 на запрос шлюза
пришлось 88,22% и 87,69% времени в теле IRETQ, 65,27% и 65,68% во
входе в #PF. Это отношение сумм по vCPU, не доля всей VM. Вход и возврат
из обработчика остаются разными задачами.

#### Сравнение W с чистым кандидатом X

X, SHA-256 `e9e0c8620f313628d793bea4e34cc8f735658dfd6d5db17648e6a1118578d957`,
изменяет критерий вызова `kick_peer` в `TurboEngine::kick_pending_peers`.
Когда у соседа есть отложенная работа, проверяется тот же признак активности
эпохи, что и при ожидании отзыва трансляций. Пропуск внешнего сигнала
не подтверждает отзыв. Журнал и байт остановки остаются доступны движку.
Код не проверяет имя гостя, бенчмарк, его фазу или число рабочих процессов.

[Первые записи и повторные проходы](data/geekbench-smp-pf-watch.json).
Прежний scale.py с именами runner-W и runner-X. Запуски попарно S40 P40,
S41 P41 и далее до S47 P47 включительно. Порядок версий WXXWWXXW.
[Обычный mmap](data/geekbench-smp-pf-mmap.json) через watch.py, аргументы
`finalguest W-gx0 X-gx1 X-gx2 W-gx3 W-gx4 X-gx5 X-gx6 W-gx7`.
Все 24 проверки завершились штатно, UID 501, nice −5. Ни сборки, ни
другие тесты не запускали параллельно замерам. Медианы по четырём точкам
каждой версии, в мс кроме CPU (user+sys всей загрузки и ps), в секундах.

| Фаза | S, W → X | P, W → X | Обычный mmap, W → X |
|---|---:|---:|---:|
| Первое заполнение | 323,87 → 191,51 (−40,87%) | 1451,79 → 1401,96 (−3,43%) | 21,31 → 21,64 (+1,56%) |
| Повторные проходы | 95,11 → 91,00 (−4,32%) | 105,99 → 98,75 (−6,83%) | 737,01 → 709,70 (−3,71%) |
| start → PASS | 429,25 → 286,85 (−33,17%) | 1568,87 → 1514,14 (−3,49%) | 763,08 → 735,81 (−3,57%) |
| CPU, с | 5,838 → 3,588 (−38,54%) | 8,904 → 7,232 (−18,78%) | 7,786 → 6,164 (−20,84%) |

Первое заполнение S по сериям −27,82% и −60,57%. Большой разброс,
но все четыре X (105,87–237,12 мс) быстрее всех W (296,76–378,71 мс).
Для P первая серия −1,33%, вторая −5,78%, суммарные диапазоны пересекаются.
Устойчивый выигрыш более 5% на заполнении P не доказан. У P сохраняется
проблема сериализации входов в исключение и возвратов, несмотря на
заметное сокращение суммарного процессорного времени хоста.

#### Контроль Single File Compression и решение

[Данные четырёх интервалов](data/geekbench-smp-pf-file.json) на том же стенде
и с тем же наблюдателем до LF Navigation. По одному новому процессу на
точку, без переопределения Q65536, четыре parallel vCPU, 14 декабря UTC.
Подтверждены одинаковые ядро, initrd, бюджет, обёртка, UID 501,
nice −5, SHA бинарников до и после, порядок и хеши завершённых строк.

| ID | Версия | Секунды |
|---|---|---:|
| 004430 | W | 88,278164 |
| 004611 | X | 84,661170 |
| 004750 | X | 90,641951 |
| 004932 | W | 87,030706 |

Медианы 87,654435 → 87,651561 с, разница −0,0033%. Пары −4,10% и
+4,15%. В этой секции эффект не установлен. Во всех четырёх случаях
остановка на Navigation по SIGTERM (native −15, обёртка 143, completed=false).
Полный запуск, повтор поздних стадий и оценка Multi-Core не проводились.

Принято изменение для уведомлений Turbo. Критерий ускорения в S выполнен,
контроли P, обычного mmap и File пройдены. Удержание шлюза при #PF и IRETQ
сохранено. Остальные режимы, включая две и три vCPU, отдельно по времени
не проверялись. Новые параметры производственной VM отсутствуют.

Для воспроизведения W из итогового снимка применить
[изменение W → итоговая версия](data/geekbench-smp-pf-candidate.patch)
в обратном направлении в отдельной копии. Инструментирование I и J
применять к W. В release-снимке X относительно W изменены только
`physical_memory.rs` и `turbo/mod.rs`. После замера в рабочем дереве
добавлены пояснение и тест
`inactive_pending_peer_is_not_kicked_and_drains_on_next_run`.
Он проверяет отсутствие сигнала вне кванта, наличие сигнала внутри,
сохранение журнала и ожидающего отзыва, обновлённый код при следующем
реальном входе в Turbo и отсутствие повторной обработки того же отзыва.
Это проверка состояния эпохи, без имитации настоящего HLT.

В первом прогоне тестов изолированной копии кандидата один раз нарушено
требование нулевого числа slow exits в тесте передачи указателя после
MOVUPS. Проверка данных перед этим прошла. В тесте не задан `kick_peer`.
По 16 отдельных повторов в каждой версии и повторный набор (198 прошли,
12 пропущены) не воспроизвели отказ. Причина остаётся открытой в
[ISSUE-869](../KNOWN_ISSUES.md#issue-869).

#### Повтор на локальной сборке после интеграции

После переноса в рабочее дерево собран `target/release/od-runner` (Y)
теми же параметрами, SHA-256
`64fb5520e03f014a94ba077c6308ff421cd63b9720de76521ce7808e75563967`.
Хеш отличается от отдельной сборки X. [Две серии WYYW](data/geekbench-smp-pf-workspace.json)
повторяют порядок проверки выше, по очереди S50 P50 до S57 P57. Для Y
использовать runner-Y в scale.py. Для всех 16 VM проверены nice −5 и
UID 501, четыре vCPU, Q65536, все маркеры и суммы, выключение и SHA.
Файлы W и Y сравнивались в одних сериях. Данные X учитываются отдельно.

| Медиана | Один процесс W → Y | Четыре процесса W → Y |
|---|---:|---:|
| Первое заполнение, мс | 351,18 → 156,27 (−55,50%) | 1445,87 → 1438,91 (−0,48%) |
| Повторные проходы, мс | 93,27 → 90,32 (−3,16%) | 103,81 → 103,41 (−0,38%) |
| start → PASS, мс | 452,07 → 255,67 (−43,44%) | 1566,08 → 1551,92 (−0,90%) |
| CPU за всю VM, с | 6,248 → 3,549 (−43,20%) | 8,869 → 7,263 (−18,11%) |

У S первое заполнение по сериям −69,89% и −36,58%, диапазон W
323,80–366,62 мс, Y 103,33–233,42 мс. Размер выигрыша существенно
меняется от запуска к запуску. У P −2,99% и +5,17%, диапазоны пересекаются.
Порог регрессии задан по общей медиане. Устойчивого выигрыша по времени
P нет, при этом диапазоны CPU за всю VM с четырьмя процессами раздельны
(8,73–9,02 с и 7,10–7,69 с). Эти затраты включают и загрузку гостя.
File Compression и дополнительный режим обычного mmap измерялись на X.

Финальный запуск в рабочем дереве
`cargo test --offline -p od-machine --lib -j3 -- --test-threads=3 turbo::tests::smp physical_memory::tests parallel_run::tests firmware_board::windows_quantum::tests clock_owner::tests`
дал 198 успешных, 12 пропущенных, 0 отказов. Включены проверки TSO MOVUPS,
обработки уведомлений до повторного входа, IPI, STOP, таймера, NVMe и NMI.
Пройдены `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline`,
release-сборка, `git diff --check` и `python3 tools/check_layout.py`.
Компилятор выдаёт предупреждения. Sol проверил финальный код, контракт,
профили и исходные журналы. Исправлена проверка расхождения количества
попыток и отправок на границе окна в observe.py, повторное ревью прошло.

<a id="iret-smp"></a>
### Сокращение ожидания на IRETQ

14 декабря UTC, 13 декабря на хосте. Apple M3 Max, 14 физических ядер,
36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0 (b940084d7). Сборка из корня
`cargo build --release --offline -j5 -p od-runner --features s8-20-nvme-fixture`,
fat LTO, один codegen unit. База Y скопирована до изменений из
`target/release/od-runner`. Сумма SHA-256 прежнего списка 942 файлов
с обновлёнными хешами
`d4f6d4f28342a001e618660ad995ab5c4313410ef2f010f86d965b703ced4249`.
Содержимое всех 942 файлов сверено с копией. Точный переход от Y к R
сохранён [отдельно](data/geekbench-smp-iret-candidate.patch).
Для восстановления Y применить его в обратном направлении в копии.

Использованы [прежние S и P](#pf-window), без изменения кода гостя.
Четыре parallel vCPU, 2 ГиБ RAM, Q65536, два NVMe. На каждую точку новая
загрузка Debian, холодный JIT. Для каждой версии v заменить runner-C на
runner-v в [scale.py](data/geekbench-smp-stall-scale.py.txt), сохранить
как scale-v.py рядом с runner-v. Вызывать из корня проекта последовательно
`python3 "$L/scale-v.py" S<n> P<n>` с указанными ниже номерами и версиями.
Каждая VM под UID 501 через nice с проверкой −5. Для каждого ряда
проверяются SHA runner, образы, четыре online CPU, полные строки COM1,
результаты всех процессов, число доставок #PF ≥ 8192 на рабочий процесс
в пересчёте на всю загрузку и штатный Shutdown. Время на хосте от start
до последнего F, от warm-start до последнего D и от start до PASS.
CPU user+sys включает загрузку и завершение VM. Критерии заданы
[перед измерением](../plans/TURBO_GEEKBENCH.md#проверка-ожидания-при-возврате-из-обработчика).

#### Передача шлюза между претендентами

[Прототип Z](data/geekbench-smp-iret-handoff.patch) применялся только к Y.
SHA-256 Z `aeb8bf73f65408f512edead69d6bf52ebb9444f99555029274d27bfceb1eb0fa`.
Проигравший CAS сохранял quiet до захвата, а барьер удерживал соседей,
пока другой поток претендовал на владение шлюзом. [Серии YZZY, YZZY](data/geekbench-smp-iret-handoff.json),
номера 60–67. Первое заполнение P по сериям −4,22% и +2,15%,
совместная медиана 1417,98 → 1420,22 мс (+0,16%). Диапазоны пересекаются.
В S 176,76 → 184,30 мс. Вариант отклонён, в R изменений Z нет.

#### Чтение двух дескрипторов без записи в гостевую память

R — локальный `target/release/od-runner`, SHA-256
`22e95edecd95b7c65c7327e36d7e73fc114ee44a905f0cdddf4cdcd96ec70cb9`.
После чтения кадра разрешена одна попытка получить согласованные CS/SS
с уже установленными Accessed. Исходный контракт приведён в
[модели памяти](../specs/MEMORY_MODEL.md#побочные-записи-дескрипторов-s6-26).
Поддерживается только пара выровненных qword на одной обычной странице
RAM. Один свежий обход проверяет права и отсутствие необходимых изменений
A/D. На ARM64 пара принимается только при сохранённой резервации CS
на время чтения SS. Остальные случаи возвращаются на старый путь.
Обновления дескрипторов, обработка Held NMI и доставка #PF не менялись.

Для диагностики M в отдельной копии R применить
[патч счётчиков](data/geekbench-smp-iret-probe.patch), собрать как R,
SHA-256 измеренного M
`2039a81718ba9c5245369b51c536df96c59617f97901f2eebd0368fd3b5c9247`.
Кроме диагностики копия отличается комментариями и более ранней редакцией
машинных тестов, отсутствующих в release. Окно от start до последнего F
открывается в COM1, как в [предыдущем профиле](#pf-window).
Для каждой точки отдельно запускать scale-M.py с `OD_PHASE_WORKERS=1`
для S и `OD_PHASE_WORKERS=4` для P. Порядок S80 P80 P81 S81 P82 S82 S83 P83.
Для проверки сохранить [наблюдатель](data/geekbench-smp-iret-observe.py.txt)
рядом с точками как audit-m.py и вызвать
`python3 "$L/audit-m.py" M S80 P80 P81 S81 P82 S82 S83 P83`.
Для расчёта времени по потокам в [stats.py](data/geekbench-smp-pf-stats.py.txt)
заменить I-observed на M-observed.

В M отдельно считаются входы в метод адаптера, вызовы метода физической
памяти, полученные снимки и пары, принятые после проверки Accessed.
Отказ физической памяти включает проверку региона и выравнивания.
По разности счётчиков нельзя установить число отказов `STLXR`.
Каждая точка учёта независимо проверяет, открыто ли окно. На краях
окна часть одной операции может учитываться в соседней фазе.
Счётчики влияют на планирование. Для оценки скорости используются Y и R.

[Профиль M](data/geekbench-smp-iret-profile.json). В S принято 33 071
пар на 33 473 вызова IRETQ, в P 132 049 на 132 818 (99,42%).
Во всех восьми окнах число входов в метод адаптера совпало с числом
успешных пар. В P медиана суммы запросов шлюза при IRETQ составила
2,14 мс, в прежних P30 и P33 с активным фильтром 420,58 и 401,07 мс.
При #PF показатель вырос с 231,69 и 254,63 до 380,02 мс, ожидание
на барьере упало с 2056,55 и 2074,05 до 1352,18 мс. Суммарное ожидание
составило 31,78% от четырёх длительностей окна против 46,42% и 43,97%.
Это сравнение диагностик разных серий. В P80–83 за окно исполнено
286–319 млн гостевых инструкций против 139 и 243 млн в P30 и P33.
Число первых записей фиксировано, сопутствующая работа различается.

[Сравнение без счётчиков YRRY, YRRY](data/geekbench-smp-iret-compare.json),
номера 70–77. Медианы по четырём точкам каждой версии.

| Показатель | S, Y → R | P, Y → R |
|---|---:|---:|
| Первое заполнение, мс | 203,05 → 196,85 | 1374,76 → 1338,91 |
| Повторные проходы, мс | 93,23 → 87,55 | 103,46 → 100,17 |
| start → PASS, мс | 306,96 → 289,00 | 1486,49 → 1447,88 |
| CPU за загрузку, с | 3,698 → 3,564 | 7,075 → 7,409 |

В P все точки R быстрее всех Y на заполнении, однако разница медиан
−2,61% (−2,92% и −2,46% по сериям) ниже заданных 5%. CPU вырос на 4,72%.
S нестабилен (−40,65% и +28,12%). R отклонён. Его изменения сохранены
в патче. В рабочем дереве обычная транзакция IRETQ сохранена.
На R прошли 1696 тестов cpl0_profile_set и 324 теста od-machine,
12 пропущены. Конкурентный тест проверяет каждую успешную пару, но не
гарантирует успех при одновременной записи. Sol проверил изменения и
сырые данные, включая усиленные тесты приоритета ошибок и alias.

#### Условия эксперимента R для воспроизведения

В лабораторном R для `IRETQ` на AArch64 в parallel разрешена одна
попытка прочитать CS и ненулевой SS из обычной RAM без шлюза.
Условие — оба дескриптора уже имеют Accessed=1. Сначала ISA один раз
читает пять слов кадра. Предварительная проверка адресов не выдаёт
исключений. Порядок проверок CS, цели, флагов и SS задаёт прежний код ISA.
При блокировке NMI, обязательном kick владельца после Held, открытом
журнале эффектов или сборе трассы отказа действует прежний путь.

Оба выровненных qword находятся на одной линейной странице 4 КиБ.
Используется один свежий supervisor-обход с origin `DescriptorTable`.
Принимается только успешный перевод с уже установленным A в каждой
прочитанной записи. Кадр данных не может совпадать с кадром таблицы
этого обхода. Перевод локален одной инструкции по
[S6-17](../specs/MEMORY_MODEL.md#согласование-адресных-пространств-s6-17). Конкурентная смена PTE
сама по себе не инвалидирует перевод на этом vCPU. Он не сохраняется
для следующей инструкции. Счётчик чтений обхода включает пробный обход,
даже если дальше понадобится обычный путь.

Два независимых чтения не гарантируют существования пары в один момент.
В `RamStorage` между `LDAXR` и `STLXR` по CS выполняется `LDAR` по SS.
При успехе `STLXR` значение CS оставалось неизменным в момент чтения SS,
даже если конкурент мог бы записать и затем восстановить старое значение.
Основание — [Arm 110478, версия 1.0, §3](https://documentation-service.arm.com/static/68c223238a337a2bc6645c0a#page=17).
Внутри последовательности перед `STLXR` и снаружи стоят `DMB ISH`.
Прогресс такой последовательности не требуется. При потере резервации
повтора нет. Как и остальные обращения к RAM, этот код опирается на
ограничения S6-30a для хостовых атомарных доступов.

Хост действительно может записать прежние биты CS, в том числе перед
отказом из-за A=0. Возможны трафик когерентности и сброс чужой резервации.
Для гостя это чтение. Оно не меняет байты, D, поколения или журнал записей,
не вызывает callback и не обращается к устройствам. При отказе, включая
необходимость обновить A, старый путь под шлюзом заново читает дескрипторы
с обычным порядком ошибок, без повтора чтения кадра. Записи Accessed,
проверка связанных образов и доставка событий остаются под шлюзом.

#### Ожидание до захвата шлюза

[Лабораторный H](data/geekbench-smp-iret-gather.patch) на основе R
проверял, успеют ли за несколько микросекунд другие потоки дойти до
собственной границы или начать захват шлюза. До CAS не менялись quiet
и kick. Дополнительное ожидание применялось только при запросе
дескрипторов без обязательного уведомления владельца. Ожидание
прекращалось при STOP, завершении, появлении владельца или готовности
всех соседей. SHA-256 H
`1bf40d75844c1bd9d5d6157e70f86e25396bc5411b1d5f5d0a43435a3ddcb688`.
Для [точек P90–P109](data/geekbench-smp-iret-gather.json) использовать
scale-H.py с переменной OD_GATE_GATHER_US из поля gather_us.
Это метка порядка запуска, в data.json и логе процесса окружение не записано.
Фактическое значение у каждого PID отдельно из этих файлов не проверить.
В каждой строке медиана четырёх точек одной сборки.

| Лимит, мкс | Заполнение P, мс | CPU за VM, с |
|---:|---:|---:|
| 0 | 1375,51 | 7,456 |
| 1 | 1421,44 | 7,681 |
| 3 | 1468,87 | 7,807 |
| 6 | 1357,48 | 7,614 |
| 12 | 1370,50 | 7,519 |

Максимальное снижение медианы 1,31%, диапазоны пересекаются.
Вариант отклонён, дополнительной задержки в рабочей VM нет.
Для Z, R и H после непрохождения отбора обычный mmap и Geekbench
не запускались. У этих прототипов нет подтверждённого эффекта на File.

<a id="leaf-watch-smp"></a>
### Повторные отзывы кешей записи на четырёх vCPU

По штатным счётчикам P70 у исходного Y было 50 472 отправленных отзыва
кеша записи против 24 336 в S70. Разница 26 136 близка к числу
дополнительных первых записей (24 576). Счётчики включают всю VM.
Они не устанавливают причину каждого отзыва и его длительность.
На этой конфигурации revocation_wait_ns имеет статус not_measured.
Проверяемое предположение — снятие наблюдения за последним уровнем
таблицы и его немедленная повторная установка приводят к лишним
межъядерным запросам. L сравнивается с Y на исходной
реализации IRETQ, без изменений Z, R и H.

[Изменение L относительно Y](data/geekbench-smp-leaf-candidate.patch)
затрагивает только `crates/od-machine/src/turbo/mod.rs` из 942 проверенных
файлов. В `Parallel` после каждого изменения листовой таблицы
`table_written` по-прежнему проходит по списку ссылок и удаляет
зависимые записи TLB и поиска кода. Если список был непустым,
движок продолжает наблюдать за физической страницей. Такой дополнительный
слот один на движок. Первоначальная регистрация наблюдения и подтверждение
сброса кешей записи остаются обязательными. Повторно их можно пропустить
только пока наблюдение не прерывалось. Новый обход заново читает таблицы.
При заполнении кеша прямой записи по-прежнему запрещена запись через
него в наблюдаемый кадр.

Если приходит запись без новых ссылок, наблюдение снимается.
При вытеснении снимается только наблюдение за страницей, оставшейся
листовой и без новых ссылок. После использования той же страницы
верхним уровнем либо появления новых ссылок оно по-прежнему нужно.
Полный сброс переводов очищает слот. Частичная очистка кеша записей или
поиска его не меняет. Режим Interleaved сохраняет прежнее поведение.
Возможная дополнительная цена — обработка записи при повторном
использовании физической страницы под данные.

Сборка L обычная локальная release, с теми же параметрами, что Y.
До окончания сборки после компиляции библиотеки добавлен пятый
тест, отличия от исходного снимка проверены в разделе cfg(test).
Новых параметров VM нет. Проверены начальная запись до появления ссылок,
отказ от прямой записи в наблюдаемый кадр через другую трансляцию,
удаление ссылок и повторное чтение без нового отзыва, вытеснение,
смена роли страницы и полный сброс. В том же наборе прошли TSO MOVUPS,
публикация кода, IPI, STOP и NMI. В od-machine 203 прошли и 12 пропущены.

SHA-256 L `345d1fb7525bbefdc2d700f7416e9b868f844bf16326766fe41e5a58a166f47d`.
[Две серии YLLY на 4 КиБ](data/geekbench-smp-leaf-scale.json) выполнялись
на тех же настройках, что Y и R, номера 110–117. Повторить с
`scale-Y.py` и `scale-L.py`. Сначала S110 P110 на Y, S111 P111 на L
и далее в порядке YLLYYLLY. Данные получены
[проверкой журналов](data/geekbench-smp-leaf-observe.py.txt).
Вызвать её с аргументами `Y S110 P110 S113 P113 S114 P114 S117 P117`,
затем `L S111 P111 S112 P112 S115 P115 S116 P116`. В общей таблице
добавлена метка variant и строки упорядочены по point. Диапазоны
P по #PF за загрузку составляют 32 798–32 800 на Y и 32 798–32 799 на L.

| Медиана | Один процесс S, Y → L | Четыре процесса P, Y → L | Изменение P |
|---|---:|---:|---:|
| Первое заполнение, мс | 184,14 → 164,04 | 1414,84 → 1079,71 | −23,69% |
| Повторные проходы, мс | 91,53 → 88,93 | 98,95 → 102,74 | +3,83% |
| start → PASS, мс | 283,18 → 263,37 | 1530,35 → 1192,09 | −22,10% |
| CPU всей загрузки, с | 3,576 → 3,558 | 7,189 → 6,124 | −14,81% |
| Время от запуска до выхода, с | 2,528 → 2,551 | 3,787 → 3,450 | −8,91% |
| Отправлено отзывов | 24 547,5 → 14 977,5 | 49 517,5 → 15 564,5 | −68,57% |
| Обработано отзывов | 7 843 → 1 769,5 | 100 118 → 2 708 | −97,30% |

Счётчики в двух последних строках суммируются по четырём движкам до
расчёта медианы. Один запрос может затронуть несколько ядер, а несколько
запросов могут обрабатываться за один раз. Это не баланс сообщений.
На P время первого заполнения уменьшилось на 24,33% и 21,18% по сериям,
диапазоны 1372,90–1462,27 и 1068,69–1148,00 мс. CPU за всю загрузку
тоже разделяется (6,97–7,34 и 5,99–6,21 с). Нельзя приписать весь
выигрыш только ожиданию отзывов. По прогретому P серии расходятся
(−4,73% и +5,92%), диапазоны перекрываются. Для первого заполнения S
по сериям +11,56% и −14,25%. Стабильный выигрыш S не установлен.

На P вчетверо больше работы. Оценка суммарной пропускной способности
4 × S/P по медианам равна 0,52 → 0,61 при заполнении и 3,70 → 3,46
при повторных проходах. Устранить падение эффективности на первом
доступе полностью не удалось. S здесь с тремя другими online vCPU,
а в состав времени входят запуск рабочих процессов и ожидание на барьере.
Отношение чувствительно к разбросу S и не является скоростью одного
физического ядра.

[Контроль обычного mmap](data/geekbench-smp-leaf-mmap.json) с
[watch.py](data/geekbench-smp-stall-watch.py.txt) и прежним finalguest
без запрета больших страниц, 512 повторных проходов.
Аргументы `finalguest Y-gl0 L-gl1 L-gl2 Y-gl3 Y-gl4 L-gl5 L-gl6 Y-gl7`.
94–96 доставок #PF за VM. От start до PASS 717,27 → 733,22 мс
(+2,22%, по сериям +2,03% и +1,79%), повторные проходы 694,67 →
710,60 мс (+2,29%), CPU 5,930 → 6,028 с (+1,66%). Диапазоны start →
PASS 702,29–736,60 и 698,11–763,70 мс пересекаются. Медиана стала хуже
в обеих сериях в пределах порога 5%. Отдельно первое заполнение на
обычном mmap заняло 19,46 → 20,65 мс, сопоставимо по разнице с шагом
опроса COM1. Проверены все 24 VM с S, P и обычным mmap, гостевые суммы,
маркеры и завершение Shutdown.

#### Проверка Single-Core File Compression

[Порядок YLLY и доказательства остановки](data/geekbench-smp-leaf-file.json).
Условия прежнего контроля File. Для каждой версии через nice −5 от UID
501 задать OD_SECTION_RUNNER на соответствующий бинарник,
OD_SMP_CONTROL=parallel, OD_SMP_ENDPOINT=navigation. Из корня запустить
`python3 tools/bench/debian_bench.py --runner work/debian-bench/smp_order_control_runner.py --vcpus 4 --mode geekbench --budget 1200000000000 --com1-live`.
Бюджет задаёт только верхнюю границу. Все четыре запуска остановлены
наблюдателем после завершённой строки Running Navigation (native −15,
обёртка 143, completed=false). SHA событий, префиксов COM1 и всего
вывода, бинарников до и после, одинаковые входы, UID/nice и штатный
источник quantum сверены. Идентификаторы 14 декабря UTC.

| Запуск | Версия | File → Navigation, с |
|---|---|---:|
| 020654 | Y | 92,012476 |
| 020838 | L | 85,912472 |
| 021015 | L | 85,474659 |
| 021151 | Y | 85,755553 |

Медиана 88,884015 → 85,693566 с (−3,59%). Отдельные пары −6,63%
и −0,33%, диапазоны пересекаются. Порог регрессии пройден.
Данных недостаточно, чтобы считать ускорение File устойчивым.
Это интервал Single-Core в VM с четырьмя vCPU. Баллы Geekbench,
выполнение Navigation и Multi-Core не проверялись. Причина падения
[ISSUE-861](../KNOWN_ISSUES.md#issue-861)
этой проверкой не устанавливается.

#### Повтор с обратным порядком и итог по L

Причина повтора — +3,83% на прогретом P и +2,22% в обычном mmap
при границе 5%. Две [серии LYYL](data/geekbench-smp-leaf-scale-reverse.json)
выполнены на тех же бинарниках, S120 P120 до S127 P127 по порядку
LYYLLYYL. [Обычный mmap](data/geekbench-smp-leaf-mmap-reverse.json)
с аргументами `finalguest L-lg0 Y-lg1 Y-lg2 L-lg3 L-lg4 Y-lg5 Y-lg6 L-lg7`.
Первое заполнение P в этих двух сериях −17,85% и −24,66%. Прогретый
P в повторе −3,82% и обычный mmap до PASS −2,10%. Знак изменения
обоих контрольных интервалов сменился относительно первого сравнения.

Все четыре серии вместе, восемь измерений на версию в каждом режиме.
Медианы рассчитаны по точкам без исключения выбросов. Ни сборки, ни
другие тестовые VM одновременно с замерами не запускались.

| Показатель | Y | L | Изменение времени или числа событий |
|---|---:|---:|---:|
| S, первое заполнение, мс | 222,35 | 158,44 | −28,74% |
| S, повторные проходы, мс | 90,05 | 89,98 | −0,08% |
| P, первое заполнение, мс | 1415,70 | 1087,47 | −23,18% |
| P, повторные проходы, мс | 100,77 | 101,12 | +0,34% |
| P, start → PASS, мс | 1529,65 | 1196,88 | −21,75% |
| P, CPU за VM, с | 7,291 | 6,137 | −15,83% |
| P, от запуска до выхода, с | 3,813 | 3,450 | −9,52% |
| P, отправлено отзывов за VM | 49 603 | 15 542 | −68,67% |
| P, обработано отзывов за VM | 100 392,5 | 2 649,5 | −97,36% |
| Обычный mmap, start → PASS, мс | 727,17 | 717,28 | −1,36% |
| Обычный mmap, CPU за VM, с | 5,978 | 6,062 | +1,40% |

На первом заполнении P все восемь L (1063,27–1198,37 мс) быстрее
всех восьми Y (1372,90–1462,27 мс). При одинаковом количестве работы
на каждом из четырёх процессов это соответствует росту пропускной
способности в 1,30 раза. У S диапазоны пересекаются (107,50–243,51 мс
и 138,39–205,27 мс). По всем сериям отношение 4 × S/P составляет
0,63 → 0,58 на заполнении и 3,57 → 3,56 на повторах. Рост относительной
эффективности масштабирования не доказан. На повторах у L получается
около 89% производительности одного процесса на каждое активное ядро.
Первый доступ с массовыми #PF остаётся гораздо хуже.

Принят только L. Он снижает время на четырёх занятых vCPU при частом
изменении таблиц страниц. Изменений по названию программы, RIP или
профилю гостя нет. Ускорения прогретой нагрузки, обычного mmap или
Geekbench в целом не установлено. Остаётся [ISSUE-868](../KNOWN_ISSUES.md#issue-868).

<a id="leaf-profile"></a>
#### Отзывы и ожидание во время первого заполнения страниц

Для отделения отзывов при первом заполнении от загрузки Debian собраны
две диагностические версии. D соответствует Y, E соответствует L.
В копиях исходников перед той же release-сборкой применить по порядку
[счётчики шлюза и фаз](data/geekbench-smp-pf-probe.patch) и
[счётчики отзывов](data/geekbench-smp-leaf-profile.patch).
Границы окна и вложенность интервалов те же, что в [профиле #PF](#pf-window).
Счётчики каждого потока vCPU работают от полной строки `OD-SMP start`
до последней строки F. В рабочей сборке L этих вставок нет.

* `table` и `code` различают постановку наблюдения за таблицей и кодом.
  Считаются только переходы от нулевой общей маски наблюдения, при
  которых нужно отправить запрос другим vCPU.
* `drained` считает случаи, когда соседний движок обнаружил запрос
  и приступил к сбросу кеша записи. Несколько запросов могут объединиться.
  Один запрос может потребовать действий нескольких соседей. Запрос
  и обработка могут попасть по разные стороны границы окна.

Для повтора скопировать [scale.py](data/geekbench-smp-stall-scale.py.txt)
в scale-D.py и scale-E.py, заменить в них runner-C на runner-D и runner-E
соответственно. В каталоге с результатами сохранить
[audit-rev.py](data/geekbench-smp-leaf-profile-read.py.txt) и
[revstats.py](data/geekbench-smp-leaf-profile-stats.py.txt).
Запускать из корня проекта от обычного пользователя с nice −5, как выше.
Для каждого номера в порядке 130–137 выбрать версию по строке DEEDDEED.
Для D выполнить S и затем P, для E сначала P, потом S. Например, для
первого номера и для итоговой проверки всех точек команды следующие.

```sh
OD_PHASE_WORKERS=1 python3 "$L/scale-D.py" S130
OD_PHASE_WORKERS=4 python3 "$L/scale-D.py" P130
# После выполнения остальных пар
python3 "$L/audit-rev.py" D S130 P130 S133 P133 S134 P134 S137 P137
python3 "$L/audit-rev.py" E P131 S131 P132 S132 P135 S135 P136 S136
python3 "$L/revstats.py"
```

[Счётчики всех 16 запусков](data/geekbench-smp-leaf-profile.json).
Проверены SHA-256 образов в пределах каждого режима, UID 501 и nice −5,
четыре vCPU, строки S/F/D всех процессов, PASS и завершение Shutdown.
SHA-256 диагностических сборок

* D — `28666ff5e8bb625ae76983665cd9f763453e6ae1fea29a3479c73f2e79f71316`
* E — `e39c76c079bd397c173eed3313a41632282f50b1b3a1a8c4379d777bd503a07f`

Медианы четырёх запусков на ячейку. В каждой точке счётчики и время
суммируются по четырём vCPU. Доля запросов и барьера рассчитывается
для каждой точки относительно четырёх длительностей окна. Интервалы
обработки #PF и IRETQ уже включают соответствующие запросы шлюза.

| Показатель | S до (D) | S после (E) | P до (D) | P после (E) |
|---|---:|---:|---:|---:|
| Отзывы из-за таблиц | 8 249,5 | 74 | 33 278,5 | 572 |
| Отзывы из-за кода | 0 | 0 | 0 | 0 |
| Обработки у соседей | 7 541 | 31,5 | 97 159,5 | 773 |
| Входы в #PF | 8 196 | 8 196 | 32 776 | 32 776,5 |
| Возвраты IRETQ | 8 362,5 | 8 368,5 | 33 143 | 33 214 |
| Запросы шлюза на входе в #PF, мс | 10,82 | 2,33 | 248,48 | 151,45 |
| Из них ожидание готовности соседей владельцем, мс | 10,17 | 1,76 | 233,03 | 122,94 |
| Из них ожидание после проигранного CAS, мс | 0,02 | 0,01 | 12,53 | 24,63 |
| Запросы шлюза на IRETQ, мс | 32,82 | 15,17 | 395,37 | 427,31 |
| Из них ожидание готовности соседей владельцем, мс | 31,45 | 14,21 | 319,19 | 298,35 |
| Из них ожидание после проигранного CAS, мс | 0,25 | 0,21 | 70,60 | 123,26 |
| Барьер, мс | 87,37 | 41,00 | 2 043,56 | 1 846,07 |
| Запросы шлюза всех видов и барьер | 14,19% | 9,00% | 45,92% | 52,44% |

В самом окне P число отзывов из-за таблиц снизилось на 98,28%,
а обработок у соседей на 99,20%. Количество входов в #PF почти
не изменилось. Результат по скорости выше получен на Y и L без
диагностики. По счётчикам нельзя определить цену одного отзыва.

На P суммарное время на барьере уменьшилось, но окно стало короче.
В E запросы шлюза и барьер занимают вместе 50,26–53,35% времени
четырёх vCPU. Это доля интервалов потоков, включая ожидание, а не
загрузка CPU хоста. В медиане 88,32% времени самой инструкции IRETQ
приходится на запрос шлюза. При IRETQ владелец стал меньше ждать
готовности соседей, но суммарное ожидание проигравших захват выросло
с 70,60 до 123,26 мс. Счётчики не связывают остановку соседа с конкретной
инструкцией владельца. Следующий шаг — разделить время соседей на
барьере по причине владения шлюзом и установить, в каких участках
исполнения vCPU задерживают подтверждение готовности при #PF и IRETQ.

<a id="gate-owner-smp"></a>
### Ожидание соседей после сокращения числа отзывов, 14 декабря

База — тот же runner-L. Сверены все 942 файла из списка исходников
с рабочей копией до опытов. SHA-256 обновлённого списка
`55cdefc3c1e10e5f496d737598c34a56a9b72a6f5ffbb1982a9c31abe6f26fe8`.
Конфигурация и методика [как для Y и L](#iret-smp), M3 Max, macOS 26.7.1,
Rust 1.99.0, fat LTO, один codegen unit. В отдельных копиях собрать
`cargo build --release --offline -j5 -p od-runner --features s8-20-nvme-fixture`.
До первого замера зафиксированы [условия отбора](../plans/TURBO_GEEKBENCH.md#ожидание-соседей-после-оптимизации-листовых-таблиц).

#### Как определялся владелец

F получается из диагностической [E](#leaf-profile) применением
[патча учёта ожиданий](data/geekbench-smp-gate-owner.patch).
Рабочий поток до попытки захвата публикует номер попытки, категорию
и время. При захвате и перед освобождением увеличивается общий счётчик.
В момент начала ожидания у барьера и на выходе сверяются владелец,
номер попытки и счётчик. Категорию присваиваем только при одном
наблюдаемом переходе к свободному шлюзу без смены номера попытки.
В остальных случаях время записывается отдельно (`mixed` или `unknown`).
Интервал включает задержку планирования после пробуждения. Нельзя
считать его временем удержания шлюза. Сигнал STOP во время заполнения
не подаётся, его наложение этот счётчик отдельно не определяет.

Для каждого наблюдаемого подтверждения `quiet` у барьера дополнительно
учитывается время от отметки перед успешным CAS до замера сразу после
публикации `quiet`. Учитываются и повторные подтверждения. Интервалы
соседей могут пересекаться. Они не включают ожидание проигравших CAS
внутри `acquire_exclusive`. Категории определяются по совпадению номера
попытки с наблюдением в `call_must_end` (poll), затем с наблюдением
при возврате из dispatch. Если совпадений нет, точка помечается
`no_observed`. Метка `TurboExit::Kick` относится к последнему dispatch.
Она не позволяет установить источник сигнала и не проверяет все условия G.
Счётчики и дополнительные чтения часов влияют на расписание.

Запуски последовательны, каждый раз новый Debian с четырьмя vCPU.
Для каждой версии заменить runner-C в [scale.py](data/geekbench-smp-stall-scale.py.txt)
на нужное имя и сохранить как `scale-<версия>.py`. Для каждой точки
отдельно запустить соответствующий скрипт с именем точки, с
`OD_PHASE_WORKERS=1` для S или `OD_PHASE_WORKERS=4` для P. Выполнять
от обычного пользователя через nice с проверкой −5. В каталоге с
результатами сохранить [audit.py](data/geekbench-smp-leaf-observe.py.txt),
[owner-stats.py](data/geekbench-smp-gate-owner-stats.py.txt) и
[compare-gate.py](data/geekbench-smp-gate-compare-gate.py.txt).
Порядок F совпадает с порядком аргументов проверки ниже.

```sh
python3 "$L/audit.py" F S140 P140 P141 S141 P142 S142 S143 P143
python3 "$L/owner-stats.py"
```

SHA-256 F `63aa0e670ac5ecca834111a843d51b454bc08801f0e966d8357fa9ea0de13481`.
[Восемь запусков F](data/geekbench-smp-gate-owner.json), медианы по
четырём VM в каждом режиме. Сначала суммируются отсчёты всех vCPU
одного запуска. Доли вычисляются внутри каждого запуска. Знаменатель
для доли барьера — сумма пяти категорий внутри диагностического
интервала. Внешний счётчик E охватывает тот же барьер с чуть более
широкими границами, его время прибавлять нельзя.

| Занятое ожиданием время | S, мс | P, мс | Доля барьера P |
|---|---:|---:|---:|
| Доставка #PF | 4,29 | 357,12 | 19,85% |
| IRETQ | 5,43 | 223,57 | 12,43% |
| Другой запрос | 2,47 | 11,64 | 0,65% |
| Смешанные интервалы | 30,20 | 1 204,47 | 66,95% |
| Неизвестно | 0 | 0 | 0% |

Большую часть времени нельзя надёжно отнести к одному владельцу.
Доля смешанных интервалов в P от 66,79% до 67,78%. Она может включать
повторные захваты и потерю однозначной категории уже после освобождения.
Время от запроса до подтверждения готовности соседями — другой показатель.
В P его распределение по наблюдениям следующее.

| Где замечен владелец | #PF, мс | Из них с Kick, мс | IRETQ, мс | Из них с Kick, мс |
|---|---:|---:|---:|---:|
| В опросе условий завершения | 73,83 | 1,20 | 201,50 | 5,65 |
| При возврате из dispatch без такого опроса | 39,94 | 38,19 | 196,30 | 189,01 |
| Ни в одной из этих точек | 2,79 | 1,42 | 30,14 | 27,74 |

При IRETQ во второй строке медиана числа подтверждений с Kick равна
36 991,5. Интервал начинается до CAS и включает всё время до достижения
этой границы, так что 189 мс нельзя считать потенциальной экономией.
В первой строке возможны и сервисные вызовы, например повторный опрос
линий устройств. Нужна прямая проверка на обычной сборке.

#### Сравнение с L без профилирования

* [G](data/geekbench-smp-gate-early.patch) в копии L после возврата
  Turbo с Kick и освобождения адаптера I/O временно публикует `quiet`
  при наличии другого владельца. Проверяются признаки I/O, отсутствие
  удерживаемой общей блокировки IRQ и отсутствие пути Held NMI.
  Перед продолжением поток снимает `quiet` и повторно читает владельца.
  При смене владельца ожидание продолжается. 200 мкс — период проверки,
  общей границы для цепочки владельцев нет. Подтверждение STOP остаётся
  за обычным барьером. SHA-256 G
  `145511bac5c7b00cd9c427c5b579a90e6eb9e30de3810972035a5ecd28b60907`.
* N — отдельная копия L с [патчем R](data/geekbench-smp-iret-candidate.patch)
  без G, с теми же условиями согласованного чтения CS/SS и отказа от
  быстрого пути. SHA-256 N
  `39b5e3c772579a70135ae123ced3a1efccfdc50d8759bbd288c96884c6b8dd75`.

[150–157, LGGLLGGL](data/geekbench-smp-gate-early.json),
[160–167, LNNLLNNL](data/geekbench-smp-gate-iret.json),
[170–177, NLLNNLLN](data/geekbench-smp-gate-iret-reverse.json).
В каждой четвёрке сначала S и P для первого номера, затем P и S
для второго и третьего, затем S и P для четвёртого. Для проверки
использовать следующие команды. Аргументы audit.py сгруппированы
по исполняемому файлу, сохраняя порядок запусков для него.

```sh
python3 "$L/audit.py" L S150 P150 S153 P153 S154 P154 S157 P157
python3 "$L/audit.py" G P151 S151 P152 S152 P155 S155 P156 S156
python3 "$L/compare-gate.py" G 150
python3 "$L/audit.py" L S160 P160 S163 P163 S164 P164 S167 P167
python3 "$L/audit.py" N P161 S161 P162 S162 P165 S165 P166 S166
python3 "$L/compare-gate.py" N 160
python3 "$L/audit.py" N S170 P170 S173 P173 S174 P174 S177 P177
python3 "$L/audit.py" L P171 S171 P172 S172 P175 S175 P176 S176
python3 "$L/compare-gate.py" N 170 reverse
```

У G первая запись P заняла 1 088,08 против 1 122,10 мс на L.
Изменение −3,03%, по сериям −6,35% и −0,61%, диапазоны пересекаются.
Прогретый P −5,38%, CPU за VM +0,66%, первое заполнение S +0,82%.
Критерий основного интервала не выполнен. G отклонён, его дополнительного
ожидания в рабочем исполнителе нет.

У N в первых двух сериях время первого заполнения P снизилось на 16,68%
и 18,88%, вместе на 16,80%. На S наблюдалось +26,05%, поэтому выполнены
две обратные серии. В них P показал −31,75% и −25,82%, S вместе −5,69%.
В повторе на L одна точка P занимает 1 415,72 мс. Она сохранена.
Даже в самой медленной точке N (921,48 мс) время меньше, чем в самой
быстрой точке L (1 074,83 мс). Объединённые медианы четырёх серий,
по восемь точек каждой версии на режим, без дополнительных повторов S.

| Показатель | L | N | Изменение |
|---|---:|---:|---:|
| S, первое заполнение, мс | 157,05 | 169,75 | +8,09% |
| S, повторные проходы, мс | 90,20 | 90,05 | −0,17% |
| S, start → PASS, мс | 253,02 | 268,82 | +6,24% |
| S, CPU за VM, с | 3,537 | 3,529 | −0,24% |
| P, первое заполнение, мс | 1 116,21 | 894,18 | −19,89% |
| P, повторные проходы, мс | 104,98 | 98,50 | −6,17% |
| P, start → PASS, мс | 1 229,64 | 1 004,85 | −18,28% |
| P, CPU за VM, с | 6,207 | 5,692 | −8,29% |
| P, от запуска до выхода, с | 3,473 | 3,247 | −6,51% |

Пропускная способность на первом заполнении P выросла на 24,83%.
Суммарно за VM в P доставлено от 32 798 до 32 800 #PF на обеих версиях.
На прогретом P диапазоны 96,14–110,33 и 96,66–108,98 мс перекрываются.
Оценивать прогретую нагрузку по одной этой разнице медиан нельзя.

#### Контроль обычного mmap

[Восемь запусков](data/geekbench-smp-gate-iret-mmap.json) с
[watch.py](data/geekbench-smp-stall-watch.py.txt) и 512 повторами
без запрета больших страниц. Через nice −5 передать аргументы
`finalguest L-gn0 N-gn1 N-gn2 L-gn3 L-gn4 N-gn5 N-gn6 L-gn7`.
Для [проверки](data/geekbench-smp-gate-mmap.py.txt) передать `gn`.
Скрипт выводит процент экономии, в отчёте знак соответствует изменению
времени. Восемь штатных Shutdown, 94–96 #PF за VM. Медиана start → PASS
731,62 → 722,48 мс (−1,25%), по сериям +2,12% и −1,82%. Затраты CPU
хоста 5,946 → 5,994 с (+0,79%). Диапазоны пересекаются, порог регрессии
не превышен.

#### Дополнительная проверка одного рабочего процесса

[Ещё 16 загрузок S](data/geekbench-smp-gate-iret-solo.json), S180–195
по порядку `LNNLNLLNNLLNLNNL`. Вызвать audit.py с аргументами
`L S180 S183 S185 S186 S189 S190 S192 S195`, затем с
`N S181 S182 S184 S187 S188 S191 S193 S194`. Рядом с результатами
предыдущих серий LN-160.json и LN-170.json запустить
[check-s.py](data/geekbench-smp-gate-solo.py.txt). В новых сериях время
первого заполнения менялось на −16,27%, −11,17%, −7,86% и +33,40%.
Вместе они дали −5,68%. Все 32 точки S, по 16 на каждую версию,
без исключения быстрых либо медленных запусков, дают следующие медианы.

| Показатель S | L | N | Изменение |
|---|---:|---:|---:|
| Первое заполнение, мс | 152,49 | 157,99 | +3,60% |
| Повторные проходы, мс | 89,87 | 90,32 | +0,51% |
| start → PASS, мс | 247,73 | 256,88 | +3,70% |
| CPU за VM, с | 3,506 | 3,524 | +0,53% |

Диапазоны первого заполнения 101,68–197,35 и 97,93–195,40 мс.
Устойчивого ухудшения S не установлено. С учётом всех S отношение
4 × S/P при первом заполнении меняется с 0,55 до 0,71, на повторных
проходах с 3,42 до 3,67. Это сравнение суммарной пропускной способности
на четырёх online vCPU с одним и четырьмя процессами. Из-за разброса
S оценки приблизительные. При массовых #PF четыре процесса по-прежнему
обрабатывают меньше страниц за секунду, чем один.

#### Контроль File Compression на четырёх vCPU

[Данные LNNL](data/geekbench-smp-gate-iret-file.json).
Тот же ограниченный запуск, что у L, до полной строки
`Running Navigation`. Передать [проверке](data/geekbench-smp-gate-file.py.txt)
аргументы `033307 033446 033624 033800` из корня проекта. Запуски 14 декабря
UTC. Сверены SHA-256 раннера до и после, ядра, initrd, префиксов COM1,
всего вывода и событий, UID 501, nice −5 и штатный выбор кванта.
Во всех четырёх точках наблюдатель остановил native процесс на границе
этапа (−15, обёртка 143, completed=false).

| Запуск | Версия | File → Navigation, с |
|---|---|---:|
| 033307 | L | 88,576208 |
| 033446 | N | 87,112809 |
| 033624 | N | 85,852166 |
| 033800 | L | 85,694291 |

Медиана 87,135 → 86,482 с (−0,75%). Прямая пара −1,65%, обратная
+0,18%. Порог регрессии пройден. Ускорение File не подтверждено.
Ни один последующий этап или балл Geekbench этими замерами не проверялся.

<a id="iret-local"></a>
#### Перенос в рабочую сборку и проверка результата

Принят N. Восемь затронутых файлов до переноса сверены с L, после
переноса с N и [двумя дополнительными тестами](data/geekbench-smp-gate-iret-tests.patch).
В рабочее дерево не переносились ожидание G или диагностические вставки.
Новых параметров VM нет. Условия выбора пути зависят от режима исполнения,
состояния CPU и доступа к памяти, без привязки к программе или адресам
гостя. [Контракт чтения дескрипторов](../specs/MEMORY_MODEL.md#побочные-записи-дескрипторов-s6-26).

У локального `target/release/od-runner` SHA-256
`7ae73ff4ab4f8029cf5bc9f9085875f157f8331f91c3bc65bc7a6874fc9093a4`,
отличный от лабораторного бинарника. [Проверка после переноса](data/geekbench-smp-gate-iret-local.json)
проведена отдельно на его побайтной копии I2, P210–217 в порядке
L, I2, I2, L дважды. Проверка через audit.py с аргументами
`L P210 P213 P214 P217` и `I2 P211 P212 P215 P216`, затем
[actual.py](data/geekbench-smp-gate-local.py.txt). По четыре точки
на каждую сборку. Остальные контроли S, обычный mmap и File выше
относятся к N. Измерения не смешивались с лабораторными.

| Медиана P | L | Рабочая сборка | Изменение |
|---|---:|---:|---:|
| Первое заполнение, мс | 1 126,59 | 900,10 | −20,10% |
| Повторные проходы, мс | 101,02 | 100,88 | −0,13% |
| start → PASS, мс | 1 237,82 | 1 010,36 | −18,38% |
| CPU хоста за VM, с | 6,156 | 5,746 | −6,66% |
| От запуска до выхода, с | 3,465 | 3,253 | −6,11% |

Первое заполнение по сериям −14,46% и −23,46%. Диапазоны
1 063,76–1 232,85 и 869,73–1 010,36 мс не пересекаются. При одинаковой
работе это +25,16% к пропускной способности. Прогретый P по сериям
+2,59% и −3,09%. Устойчивого ускорения прогретой работы нет.
В P211 время всей VM достигло 4,034 с, по сериям оно менялось на
+5,24% и −8,09%. Оценка всей VM менее устойчива, чем основного окна.

#### Куда переместилось ожидание

В отдельной копии N применить [диагностический патч Q](data/geekbench-smp-gate-iret-probe.patch).
SHA-256 Q `41289aafcfb35d7b0d2dd209224cb24df8c091fe71593d54c4673ca490a0b2ac`.
Сравнивается с E из [профиля L](#leaf-profile) на новых запусках.
После локального сравнения выполнены P200–207 в порядке EQQEEQQE.
Для проверки [результатов](data/geekbench-smp-gate-iret-profile.json)
вызвать [audit-q.py](data/geekbench-smp-gate-iret-read.py.txt) с
аргументами `E P200 P203 P204 P207`, затем `Q P201 P202 P205 P206`
и запустить [q-stats.py](data/geekbench-smp-gate-iret-stats.py.txt).

В четырёх окнах Q на 132 710 входов в IRETQ зарегистрировано
131 930 принятых пар (99,41%). Суммы входов в адаптер, вызовов метода
RAM, успешных снимков и принятых пар совпали. Стадии проверяют границы
окна независимо. Вызов метода RAM сам по себе не гарантирует выполнение
эксклюзивной операции. Остальные возвраты могут не подходить для
быстрого пути. Это не статистика отказов одной инструкции ARM.

| В окне первого заполнения P | E | Q |
|---|---:|---:|
| Захваты шлюза на IRETQ | 33 238,5 | 210,5 |
| Запросы шлюза на IRETQ, мс | 421,95 | 2,42 |
| Запросы шлюза на входе в #PF, мс | 131,18 | 380,23 |
| Из них ожидание соседей владельцем, мс | 110,49 | 299,94 |
| Из них ожидание после проигранного CAS, мс | 18,41 | 76,11 |
| Удержание шлюза при #PF, мс | 79,77 | 79,61 |
| Барьер соседей, мс | 1 795,81 | 1 290,57 |
| Запросы всех видов и барьер / четыре длительности окна | 46,92% | 46,24% |

Медианы сумм по четырём vCPU, доля считается внутри каждого запуска.
Сравнивать следует E и Q этой серии, а не вычитать показатели разных
профилей. Время потоков перекрывается и включает сон. Затраты при IRETQ
сократились, но при захвате шлюза на входе в #PF теперь в среднем
наблюдается 2,79 ещё активных соседа против 0,82 (медианы средних по VM).
Удержание шлюза при доставке почти не изменилось. Следующий приоритет —
сокращение задержки от запроса до готовности соседей именно на входе
в #PF с сохранением порядка чтения IDT, записей кадра и коммита CPU.
Открыта [ISSUE-868](../KNOWN_ISSUES.md#issue-868).

#### Корректность

На macOS arm64 прошли форматирование, проверка workspace, release-сборка
и следующие выборочные проверки. В ISA прошли 13 и 1 696 тестов.
В od-machine 386 прошли и 13 пропущены штатным запуском. Один из этих
13 выполнен отдельно и прошёл. Всего 2 096 успешных, 12 остались
пропущены. Это не полный набор workspace.

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --offline -j3
cargo test --offline -j3 -p od-isa --test cpl0_profile_set --test c1_iretq_cpl3 -- --test-threads=3
cargo test --offline -j3 -p od-machine --lib --features s8-20-nvme-fixture -- --test-threads=3 iretq descriptor parallel_run::tests physical_memory::tests ram_storage::tests paged_memory_adapter::tests turbo::tests::smp turbo::tests::watch turbo::leaf_retention_tests turbo::tests::tests_tlb turbo::tests::table_written firmware_board::windows_quantum::tests clock_owner::tests
cargo test --offline -j3 -p od-machine --lib --features s8-20-nvme-fixture -- iretq_pair_arm64_host_success_smoke --ignored --test-threads=1
```

Проверены приоритет исключений, Accessed и отказ на обычный путь,
удерживаемый NMI и его доставка перед следующей записью, STOP, TSO,
совпадение кадра с таблицами и изменение отображения. Конкурентный
тест проверяет согласованность успешных пар. Отдельный тест без
конкурирующего писателя требует хотя бы один успех за 4 096 попыток,
проверяет значения, отсутствие уведомлений и неизменность поколений.
В рабочем пути ровно одна попытка. Независимое ревью Sol подтвердило
контракт и соответствие перенесённых файлов проверенному прототипу.

<a id="pf2-smp"></a>
### Готовность соседних vCPU на входе в #PF после ускорения IRETQ

14 декабря. База [I2](#iret-local) совпала по SHA-256 с рабочим
`target/release/od-runner` перед сравнением. Сверены 942 файла
с копией исходников, SHA-256 их списка с хешами
`86c6583143271fef9963be5fbf0284a30b493e6b6059fa3f3631669d1b833e97`.
Хост Apple M3 Max, 36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0.
В независимых копиях собрать
`cargo build --release --offline -j5 -p od-runner --features s8-20-nvme-fixture`
(fat LTO, один codegen unit). [Критерии отбора](../plans/TURBO_GEEKBENCH.md#задержка-готовности-соседей-при-доставке-исключения).

Стенд [S и P](#pf-window), новая загрузка Debian с холодным JIT на
каждую точку. Два NVMe, 2 ГиБ RAM, четыре parallel vCPU, Q65536,
TSO. Один либо четыре процесса заполняют по 8 192 страницы 4 КиБ,
после чего отдельно выполняют 64 повторных прохода. Серии выполняются
последовательно, UID 501 через nice с проверкой −5 на самом процессе.
В [scale.py](data/geekbench-smp-stall-scale.py.txt) для каждой версии
заменить runner-C на соответствующее имя, сохранить как
`scale-<версия>.py` в каталоге с бинарниками. Вызывать из корня проекта
с одним номером точки и `OD_PHASE_WORKERS=1` для S или 4 для P.
Проверка — [audit.py](data/geekbench-smp-leaf-observe.py.txt).

#### Наблюдение последнего ответа

W2 — [патч](data/geekbench-smp-pf2-wait.patch) поверх Q. Измеряется
окно от полной строки start до последнего F. Сразу после успешного
CAS при доставке #PF владелец отмечает время и опрашивает флаги
`quiet` других потоков. После публикации `quiet` сосед отмечает
время и сохраняет причину в свой слот с номером попытки захвата.
Владелец при обнаружении готовности проверяет версию слота,
номер попытки и границы времени. Он никогда не ждёт данных диагностики.

* В `missed` попадают захваты без согласованной записи хотя бы одного
  из соседей, замеченных активными при опросе. В `empty_postscan`
  не было таких соседей и нет ни одной подходящей записи. Границы
  окна учитываются отдельно.
* Среди подходящих записей для `complete` выбирается самая поздняя.
  Опрос не атомарен, метка ставится после записи флага, слот может
  обновиться. Это последний видимый ответ. Нельзя утверждать, что именно
  этот vCPU задержал владельца. Время до обнаружения всех ответов
  включает задержку пробуждения и накладные расходы самой диагностики,
  в том числе заполнение слота до вызова unpark.
* Прямые отметки ставятся при проигрыше CAS и переходе в сон. Для барьера
  сначала проверяется `TurboExit::Kick` последнего dispatch, затем
  наблюдение владельца через `call_must_end` (stop), затем возврат из
  dispatch или прочий случай. Stop здесь не означает команду STOP.
  Kick мог быть вызван другим событием и даже предшествовать CAS.
  Задержка от метки до публикации может выходить за начало интервала CAS.

Порядок S220 P220 P221 S221 S222 P222 P223 S223. Передать эти точки
в том же порядке после W2 скрипту audit.py. Затем запустить
[qwait-read.py](data/geekbench-smp-pf2-wait.py.txt) рядом с результатами.

[Результаты W2](data/geekbench-smp-pf2-wait.json). SHA-256 W2
`83a576df58c4c26434b869eb30f7f22c9417c28621f718dd191d01a30ece6217`.
Медианы четырёх VM. Внутри каждой VM сначала суммируется время потоков.
Времена в таблице могут перекрываться, доли вычисляются по отдельным
запускам до медианы.

| Показатель на входе в #PF | S | P |
|---|---:|---:|
| Успешные захваты | 8 195 | 32 776,5 |
| Сопоставленные захваты | 2 610 | 32 436,5 |
| Нет наблюдаемого ответа при пустой маске | 5 584,5 | 2 |
| Неполные данные | 0,5 | 338 |
| Вызовы park_timeout владельцем | 2 640 | 55 747 |
| От CAS до готовности по всем захватам, мс | 11,29 | 320,83 |
| От CAS до последней видимой отметки в сопоставленных, мс | 4,38 | 245,41 |
| От отметки до обнаружения готовности в сопоставленных, мс | 6,69 | 72,80 |

В P сопоставлено 99,14% времени владельца между CAS и готовностью.
Из этого времени 22,85% приходится на интервал после последней видимой
отметки. В S разброс намного больше. В S220 без наблюдаемого ответа
осталось 8 116 захватов из 8 195, в S223 только 3 206 из 8 194.
Время владельца в этих точках 0,78 и 20,69 мс. Эти различия не позволяют
считать остальные online vCPU постоянно спящими.

| Последняя отметка P | Число | От CAS до отметки, мс | От сигнала до отметки, мс |
|---|---:|---:|---:|
| Проигранный CAS | 210,5 | 1,28 | — |
| Опрос условия завершения | 15 695 | 122,98 | 75,95 |
| Выход Turbo по Kick | 15 967 | 118,73 | 109,37 |
| Возврат dispatch либо другое | 499,5 | 3,20 | 1,44 |
| Сон | 0 | 0 | — |

В последнем столбце для dispatch есть отметка только у части случаев
(медиана 431). Этот столбец нельзя прибавлять к предыдущему. Два наиболее
частых пути заканчиваются у барьера после выхода из кванта. Проверяем,
можно ли реже прерывать соседей, когда они сами запрашивают шлюз.

#### Первичный отбор C2

[Патч к I2](data/geekbench-smp-pf2-gather.patch), SHA-256 бинарника
`43e64c56f921465ca48b57122efde3797e2140a64e111da0da4aae3ae1ba5681`.
Перед CAS претендент на чтение дескрипторов публикует `quiet` и может
кратко подождать готовности соседей. Когда появляется владелец, поток
будит его и переходит к обычной попытке захвата. При проигрыше до
парковки дополнительно допускается 1 мкс активного ожидания.
Претендент остаётся в `quiet` между попытками до победы или отказа.
Освобождение шлюза не менялось. В отличие от H, о готовности можно
узнать ещё до CAS. Дополнительный флаг `cohort_pending` никто не читает.
Ограничения — режим `source_free`, без split LOCK и обязательного
уведомления владельца при Held NMI.

Скриптом [config-scale.py](data/geekbench-smp-pf2-setting.py.txt)
с аргументами `C2 OD_COHORT_US` добавить в scale-C2.py запись значения
параметра окружения в данные точки. Для [P230–253](data/geekbench-smp-pf2-gather.json)
использовать по порядку значения из плана. После audit.py с аргументом
C2 и списком точек передать [sweep.py](data/geekbench-smp-pf2-sweep.py.txt)
аргументы `C2 230 OD_COHORT_US` и те же 24 значения через пробел.
Для [S260–267](data/geekbench-smp-pf2-gather-s.json) повторить с 0, 20,
20, 0 дважды. Ноль оставляет исходный алгоритм в том же бинарнике,
включая стоимость проверки настройки.

| Лимит, мкс | P, первое заполнение, мс | Изменение | CPU за VM, с |
|---:|---:|---:|---:|
| 0 | 965,09 | — | 6,010 |
| 2 | 867,32 | −10,13% | 5,706 |
| 5 | 805,42 | −16,54% | 5,642 |
| 10 | 769,78 | −20,24% | 5,549 |
| 20 | 740,01 | −23,32% | 5,540 |
| 40 | 743,31 | −22,98% | 5,593 |

Выбрано 20 мкс для проверки без лабораторных флагов. При 40 мкс
улучшения относительно 20 не видно. При 20 мкс на S 163,31 → 156,53 мс,
диапазоны пересекаются. На P CPU за VM снизился на 7,83%.
Одна серия настроек не устанавливает вклад отдельных изменений C2.

#### Проверка V2 без настроек и счётчиков

[Изменение к I2](data/geekbench-smp-pf2-v2.patch) ограничивает паузу
в 20 мкс случаями, когда предыдущий подходящий запрос был от другого
vCPU, владельца ещё нет и кто-то из соседей активен. Возраст предыдущего
запроса не проверяется. Пауза прерывается при появлении владельца,
готовности соседей, STOP, завершении VM или наступлении общего срока
захвата. Убраны дополнительное ожидание после проигрыша и флаг заявки.
SHA-256 V2 `0f7156b5e4d7d48e2d304c7976e455d9628daba8bf9a6c56449b9b0e81bc25eb`.

[16 запусков](data/geekbench-smp-pf2-v2.json) по порядку
`S270 P270 P271 S271 P272 S272 S273 P273 S274 P274 P275 S275 P276 S276 S277 P277`.
Для каждого номера одна версия, последовательность I2 V2 V2 I2 дважды.
После запуска scale для каждой точки сохранить [vcompare.py](data/geekbench-smp-pf2-compare.py.txt)
рядом с audit.py и выполнить

```sh
python3 "$L/audit.py" I2 S270 P270 S273 P273 S274 P274 S277 P277
python3 "$L/audit.py" V2 P271 S271 P272 S272 P275 S275 P276 S276
python3 "$L/vcompare.py" V2 270 SP
```

| Интервал | I2, медиана | V2, медиана | Изменение |
|---|---:|---:|---:|
| P, первое заполнение, мс | 968,49 | 759,00 | −21,63% |
| P, повторные проходы, мс | 102,68 | 101,76 | −0,90% |
| P, start → PASS, мс | 1 078,21 | 871,35 | −19,19% |
| P, CPU хоста за VM, с | 5,932 | 5,496 | −7,35% |
| S, первое заполнение, мс | 175,34 | 177,87 | +1,44% |
| S, повторные проходы, мс | 87,72 | 88,68 | +1,09% |

На P изменение первого заполнения −22,54% и −21,44% по сериям.
Диапазоны 940,61–1 007,95 и 739,31–773,66 мс. #PF за загрузку
32 798–32 800. На S диапазоны 100,60–188,31 и 99,15–186,53 мс,
знак разницы меняется. Вывода об ускорении S нет.

#### Контроль с вычислениями между первыми записями

Для нового каталога sparse к [init.c](data/geekbench-smp-verification-init.c.txt)
применить [патч](data/geekbench-smp-pf2-sparse.patch). Каждая первая запись
сопровождается 6 144, 6 912, 7 680 или 8 448 итерациями по номеру процесса.
В итерации IMUL, ADD, DEC и JNZ. Перед F процесс проверяет результат
по константе, полученной [возведением аффинного преобразования в степень](data/geekbench-smp-pf2-oracle.py.txt).
Сохраняются 64 повтора с проверкой памяти. Сборка прежним
[prepare.py](data/geekbench-smp-verification-prepare.py.txt), Apple clang 21.0.0.
Порядок записи и цикла проверен в полученном ELF, SHA-256
`da26784efb2ad67e7e2026609f8dc74184afc2ff0a43d13cfae8915d54d39147`.
При другой сборке перепроверить дизассемблирование, поскольку встроенный
ассемблер не указывает `memory` в списке clobber. SHA-256 initrd
`a47639213a8850d371dd2015fe80ac3bff6e7b8b58974732f184acd339722797`.

Для [обычного mmap](data/geekbench-smp-pf2-mmap.json) использовать
finalguest с 512 повторами без madvise, для [смешанной нагрузки](data/geekbench-smp-pf2-sparse.json)
использовать sparse. Сохранить [watch.py](data/geekbench-smp-stall-watch.py.txt)
и [vwatch.py](data/geekbench-smp-pf2-watch.py.txt) рядом с vcompare.py.
Запуск watch через nice как выше, затем проверка данных

```sh
python3 "$L/watch.py" finalguest I2-vm20 V2-vm21 V2-vm22 I2-vm23 I2-vm24 V2-vm25 V2-vm26 I2-vm27
python3 "$L/vwatch.py" finalguest vm2 I2-vm20 V2-vm21 V2-vm22 I2-vm23 I2-vm24 V2-vm25 V2-vm26 I2-vm27
python3 "$L/watch.py" sparse I2-vs20 V2-vs21 V2-vs22 I2-vs23 I2-vs24 V2-vs25 V2-vs26 I2-vs27
python3 "$L/vwatch.py" sparse vs2 I2-vs20 V2-vs21 V2-vs22 I2-vs23 I2-vs24 V2-vs25 V2-vs26 I2-vs27
```

На обычном mmap медиана start → PASS 731,12 → 719,11 мс (−1,64%),
диапазоны пересекаются, CPU за VM +0,37%. На смешанной нагрузке
1 309,03 → 1 143,40 мс (−12,65%, отдельно −16,21% и −8,67%),
диапазоны 1 259,56–1 362,34 и 1 109,54–1 187,03 мс. CPU за VM
6,752 → 6,489 с (−3,89%). Все 32 загрузки S, P, finalguest и sparse
завершились с PASS и Shutdown. В sparse каждый процесс по-прежнему
генерирует тысячи #PF. Издержки единичных разнесённых запросов этим
контролем не ограничены.

#### Контроль Single-Core File Compression для V2

[Данные остановок](data/geekbench-smp-pf2-file.json) из четырёх запусков
[наблюдателя](data/geekbench-smp-verification-control.py.txt) с прежними
параметрами параллельного контроля File на четырёх vCPU.
`OD_SECTION_RUNNER` указывает на соответствующий runner-I2 или runner-V2,
`OD_SMP_ENDPOINT=navigation`. Для каждого сверены SHA-256 native runner до
и после, UID 501, nice −5, штатный quantum, хеши завершённых строк и
последовательность событий. [Проверка](data/geekbench-smp-pf2-file.py.txt)
с аргументами `064504 064641 064819 065003` из корня проекта, дата
20261214 UTC. Интервалы по полным строкам File → Navigation, с

| I2 | V2 | V2 | I2 |
|---:|---:|---:|---:|
| 85,919 | 85,869 | 85,282 | 84,985 |

Медианы 85,452 → 85,576 с (+0,14%). Порог регрессии 5% не превышен,
ускорение Geekbench не установлено. Во всех четырёх запусках наблюдатель
остановил процесс при первой полной строке Running Navigation
(native −15, код обёртки 143, completed=false). Multi-Core и итоговый
балл не измерялись.

<a id="pf2-local"></a>
#### Проверка в рабочем дереве и масштабирование

Между I2 и рабочей сборкой I3 в списке из 942 файлов изменился
только `crates/od-machine/src/parallel_run.rs`. SHA-256 обновлённого
списка `af2814beff85d78c4f03f10f89bf0f0472a9d07c836db1924da0833efee65a4c`.
Поверх V2 добавлены [три теста и точки синхронизации под cfg(test)](data/geekbench-smp-pf2-v2tests.patch).
Один тест удерживает поток до CAS, вынуждает проиграть другому vCPU,
затем проверяет передачу владения при IRQ и STOP. Другой проверяет
обновление подсказки и обход для Held NMI и split LOCK. Третий удерживает
соседа активным и сверяет число входов в ожидание при повторе запроса
с того же vCPU и со сменой vCPU. Обе попытки завершаются по таймауту
владельца, проверяется очистка флагов. Предыдущее значение подсказки для
заданного чередования устанавливает тестовый контроллер. Отдельный
таймаут проигравшего при раннем `quiet` в этих тестах не воспроизводился.

[Режимы D, T, S, P](#scale-after-wakeup). Порядок каждого блока ниже
совпадает с порядком запуска scale, в котором внутри группы используется
один runner. Номера 290–297 последовательно, группы I2 I3 I3 I2 дважды.
Один рабочий процесс для D, T и S, четыре для P. Для обработки сохранить
[core-compare.py](data/geekbench-smp-pf2-core.py.txt) рядом с vcompare.py.

```sh
python3 "$L/audit.py" I2 D290 T290 S290 P290 S293 P293 D293 T293 P294 S294 T294 D294 T297 D297 P297 S297
python3 "$L/audit.py" I3 P291 S291 T291 D291 T292 D292 P292 S292 D295 T295 S295 P295 S296 P296 D296 T296
python3 "$L/core-compare.py" I3 290
```

SHA-256 I3 `8c20c255396b7c3d7eecd7f260c657a0a97c6d95c973aa8467b7ea4b1f0125b7`
отличается от лабораторной V2. На I3 прошли форматирование, проверка
всего workspace с all-targets, 396 выбранных тестов od-machine и отдельно
`iretq_pair_arm64_host_success_smoke`. В первом запуске 14 тестов
пропущены, включая этот smoke. Независимое ревью Sol подтвердило
соответствие исходников, контрактов и данных предыдущих контролей.

[Серии 290–297](data/geekbench-smp-pf2-i3.json), медианы в мс

| Режим | I2, заполнение | I3, заполнение | I2, повторы | I3, повторы |
|---|---:|---:|---:|---:|
| D | 73,40 | 72,57 | 71,08 | 71,10 |
| T | 78,59 | 78,60 | 80,16 | 81,65 |
| S | 131,47 | 167,56 | 89,06 | 90,56 |
| P | 921,42 | 796,51 | 100,59 | 95,50 |

На P в отдельных сериях −14,38% и −14,85%, диапазоны внутри каждой
разделены. При объединении критерий не пройден. Самый медленный I3
(885,11 мс) медленнее самого быстрого I2 (876,52 мс). D/P при первом
заполнении изменилось с 7,97% до 9,11%. Диапазоны по крайним
наблюдениям 7,04–8,63% и 8,20–10,48% пересекаются. На повторах
70,66% и 74,45%, диапазоны 66,92–73,39% и 70,69–77,83% тоже
пересекаются. Производительность на процесс включает работу всей
виртуальной машины и разницу в режиме порядка памяти.

Из-за роста S [добавлены обратные серии](data/geekbench-smp-pf2-reverse.json)
I3 I2 I2 I3 дважды, с порядком SP PS PS SP для каждой четвёрки.
Обработка данных

```sh
python3 "$L/audit.py" I3 S300 P300 S303 P303 S304 P304 S307 P307
python3 "$L/audit.py" I2 P301 S301 P302 S302 P305 S305 P306 S306
python3 "$L/vcompare.py" I3 300 SP reverse
```

На P обе обратные серии дали непересечение внутри и между собой,
изменение первого заполнения −19,95% и −16,64%. Все четыре серии
вместе дали 885,24 → 737,97 мс (−16,64%), диапазоны 834,66–1 027,49 и
678,94–885,11 мс пересекаются. У S медиана 152,72 → 166,83 мс
(+9,24%), диапазоны 101,17–215,31 и 129,49–201,98 мс. На прогретом P
−2,56%, CPU хоста за VM −4,00%. I3 не проходит отбор. Все запуски
сохранены, в том числе P292 и P297.

<a id="pf3-smp"></a>
### Однократная проверка готовности до парковки владельца

[Изменение V3](data/geekbench-smp-pf2-v3.patch) относительно I3 даёт
владельцу после захвата и оповещения активных соседей до 2 мкс на
проверку готовности без парковки. Только на подходящих дескрипторных
запросах при наличии ещё не готовых соседей. Ожидание выходит при STOP
или завершении VM и не продлевает исходный срок. Обычный цикл повторно
проверяет готовность. Порядок CAS и доступа к RAM не изменился.

Сборка I4 в рабочем каталоге, те же параметры и нагрузка, SHA-256
`cfc2cdcd7acda9391f8a7e989ce3db2318e7f9e5e0d899593bb7715b4448dfe9`.
Порядок запуска как у [I3](#pf2-local) с заменой I3 на I4 и номеров
290–297 на 310–317. Для обработки использовать те же замены в трёх
командах audit.py и core-compare.py. В отдельном сравнении P320–327
использовать I3 I4 I4 I3 дважды, обработать audit.py с аргументами
`I3 P320 P323 P324 P327` и `I4 P321 P322 P325 P326`. В копии
vcompare.py заменить I2 на I3 и передать аргументы `I4 320 P`.
Для объединения однотипных серий предназначен [series-stats.py](data/geekbench-smp-pf2-series.py.txt),
его аргументы — имена файлов JSON из соответствующих сравнений.

[Масштабирование 310–317](data/geekbench-smp-pf2-i4.json).
Медианы по четырём запускам каждой комбинации, мс

| Режим | I2, заполнение | I4, заполнение | I2, повторы | I4, повторы |
|---|---:|---:|---:|---:|
| D, один vCPU | 73,86 | 72,56 | 69,59 | 69,57 |
| T, один vCPU с TSO | 81,55 | 78,62 | 81,64 | 81,64 |
| S, один процесс на 4 vCPU | 176,42 | 123,20 | 88,71 | 87,47 |
| P, четыре процесса на 4 vCPU | 894,70 | 693,02 | 100,19 | 99,58 |

* Первое заполнение P −22,54%, отдельно −22,63% и −20,16%.
  Диапазоны 851,41–958,39 и 659,24–781,84 мс не пересекаются. При
  одинаковом объёме работы пропускная способность выросла на 29,10%.
  Время от start до PASS 1 004,43 → 804,90 мс (−19,87%).
  На повторных проходах −0,61%, разброс перекрывает разницу.
  CPU хоста за VM 5,813 → 5,398 с (−7,14%), диапазоны пересекаются.
  Время от запуска до выхода уменьшилось по медиане с 3,265 до 3,029 с,
  но в первой серии выросло на 1,36%, в P311 достигло 3,757 с.
* Первое заполнение S −30,17%, диапазоны 143,77–184,69 и
  101,27–139,78 мс. По предыдущим сравнениям S сильно зависит от запуска,
  поэтому величину эффекта вне этих восьми наблюдений не прогнозируем.
* [Счётчики за всю VM](data/geekbench-smp-pf2-calls.json) извлечены
  [скриптом](data/geekbench-smp-pf2-calls.py.txt) с аргументом I4-310.json
  после проверки SHA-256 лога. Медиана суммарного числа квантов в P
  снизилась с 283 475 до 241 681 (−14,74%), в S с 181 590 до 176 350,5
  (−2,89%). В P число отправленных отзывов изменилось с 15 558 до 15 648.
  Число квантов включает загрузку ОС, из него нельзя вывести число
  сэкономленных прерываний при #PF.

Эффективность процесса — отношение медиан для одинакового объёма
работы на процесс. В скобках разброс по крайним комбинациям исходных
наблюдений. Это описательные границы, без оценки доверительной вероятности.

| База и интервал | I2 | I4 | Суммарно у I4 |
|---|---:|---:|---:|
| D/P, заполнение | 8,26% (7,57–8,88) | 10,47% (9,28–11,01) | 0,419× |
| D/P, повторы | 69,46% (67,50–75,80) | 69,86% (68,71–74,42) | 2,795× |
| S/P, заполнение | 19,72% (15,00–21,69) | 17,78% (12,95–21,20) | 0,711× |
| S/P, повторы | 88,55% (84,67–98,58) | 87,84% (85,72–92,95) | 3,514× |

Для D/P при заполнении улучшение подтверждается по заданному критерию.
Один vCPU в D и четыре в P отличаются также режимом порядка памяти.
Внутри одной 4-vCPU VM улучшение отношения S/P не подтверждается.
Даже в сравнении с S суммарная производительность четырёх процессов
при массовом первом доступе к страницам ещё ниже производительности одного.
Для повторов отношение D/P практически не изменилось.

[Прямое сравнение I3 с I4](data/geekbench-smp-pf2-cross.json) дало
750,21 → 732,42 мс на заполнении P (−2,37%). Разброс 681,39–777,66 и
682,01–791,08 мс, разница по сериям +0,96% и −2,37%. CPU за VM +2,20%.
Самостоятельная польза 2 мкс ожидания владельца не установлена.
Эффект в сравнении с I2 относится к изменению целиком.

[Обычный mmap](data/geekbench-smp-pf2-i4-mmap.json) и
[смешанная нагрузка](data/geekbench-smp-pf2-i4-sparse.json) повторены
командами watch и vwatch из раздела V2 с заменой V2 на I4, vm2 на im4,
vs2 на is4. В первом случае медиана start → PASS 705,58 → 711,86 мс
(+0,89%), CPU −1,50%. Во втором 1 277,17 → 1 047,85 мс (−17,96%,
−20,27% и −14,53% по сериям), диапазоны 1 231,71–1 316,52 и
1 035,26–1 080,00 мс. CPU 6,731 → 6,431 с (−4,45%).
Все 56 загрузок 310–317, 320–327, im4 и is4 завершились PASS и Shutdown.

#### Проверка File и решение

[Подтверждения границ File](data/geekbench-smp-pf2-i4-file.json).
Для повтора взять команды и [скрипт проверки](data/geekbench-smp-pf2-file.py.txt)
из раздела V2, заменить V2 на I4. Запуски 14 декабря UTC
`070952 071135 071312 071448` в порядке I2 I4 I4 I2. Секунды между полными строками
File Compression и Navigation

| I2 | I4 | I4 | I2 |
|---:|---:|---:|---:|
| 91,588 | 84,158 | 85,651 | 91,218 |

В прямой серии 91,403 → 84,904 с (−7,11%). Из-за величины разницы
добавлена [обратная серия](data/geekbench-smp-pf2-i4-reverse.json)
`071642 071820 072005 072142`. В скрипте проверки поменять список в zip
на `['I4','I2','I2','I4']` и сохранить результат под другим именем.

| I4 | I2 | I2 | I4 |
|---:|---:|---:|---:|
| 88,248 | 91,151 | 85,016 | 91,576 |

В обратной серии 88,083 → 89,912 с (+2,08%).
По всем восьми запускам медиана 91,184 → 86,950 с (−4,64%).
Диапазоны 85,016–91,588 и 84,158–91,576 с.
Порог регрессии пройден, устойчивое ускорение интервала не подтверждено. Для каждой точки сверены те же входы,
события, хеши, UID 501 и nice −5, остановка на Navigation с −15,
143 и completed=false. Прогонов до Multi-Core не было.

Принят I4 целиком относительно I2. В коде нет условий по имени
программы, адресу или тесту. Выбранный предел до захвата относится
к чередованию запросов дескрипторов. Сведения о последнем vCPU
не имеют срока давности, поэтому при редком чередовании возможна лишняя пауза
до 20 мкс при активных соседях. После захвата может добавиться
до 2 мкс активного опроса вместо сна. Эти пределы относятся к циклам
опроса и не ограничивают задержку планирования хоста. Отдельный
эффект второго лимита и задержка изолированного запроса не установлены.

Форматирование и проверка рабочей области прошли, release собран.
Для I4 повторены 396 тестов и один отдельно включённый ARM64 smoke,
ошибок нет. Команды проверки из корня

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --offline -j3
cargo test --offline -j3 -p od-machine --lib --features s8-20-nvme-fixture -- --test-threads=3 iretq descriptor parallel_run::tests parallel_snapshot_tests physical_memory::tests ram_storage::tests paged_memory_adapter::tests turbo::tests::smp turbo::tests::watch turbo::leaf_retention_tests turbo::tests::tests_tlb turbo::tests::table_written firmware_board::windows_quantum::tests clock_owner::tests
cargo test --offline -j3 -p od-machine --lib --features s8-20-nvme-fixture -- iretq_pair_arm64_host_success_smoke --ignored --test-threads=1
```

Независимое ревью Sol — PASS. Сверены исходник с лабораторной V3,
рабочий release с runner-I4, контракты синхронизации, данные четырёх
режимов, смешанного и обычного mmap, а также обе серии File по исходным
журналам. Блокирующих замечаний нет. Оставшиеся ограничения и следующий
шаг записаны в [ISSUE-868](../KNOWN_ISSUES.md#issue-868).

<a id="pf4-smp"></a>
### Соперничество при доставке #PF после I4

14 декабря. Условия и границы из [сравнения I4](#pf3-smp).
Перед началом сверены 942 файла дерева с лабораторным снимком,
SHA-256 списка хешей
`ae16bae831de0d9959ee2828f1ba1b8cb82032e071c8dc1ba89e704fabf21ea0`.
Контрольный I4 совпал с рабочим release побайтно. Хост Apple M3 Max,
36 ГиБ, macOS 26.7.1 arm64, rustc 1.99.0, release с fat LTO в один
codegen unit. В копии исходников отдельно собрать через
`cargo build --release --offline -j5 -p od-runner --features s8-20-nvme-fixture`.
Каждая точка — новая загрузка Debian, холодный JIT, 2 ГиБ RAM, два NVMe,
Q65536 для 4 параллельных vCPU, TSO. Команды VM выполняются последовательно
от обычного пользователя через nice с подтверждением UID 501 и nice −5
на процессе native runner. [План измерений](../plans/TURBO_GEEKBENCH.md#повторные-захваты-дескрипторного-шлюза-на-i4).

#### Профиль окна от start до последнего F

Q — прежняя [диагностика I2](#iret-local). Q4 — [патч к I4](data/geekbench-smp-pf4-profile.patch),
SHA-256 бинарника `ee75ebd2e69d52dd9df963491a0b5fa33d88d5bcab4b3f80b7cd3badfe87b70b`.
Во время сборки в лабораторный исходник добавили семь строк таймера
парковок. В собранных rlib и runner обнаружена строка OD-PF-GATHER,
строки OD-PF-PARK нет, в журналах то же самое. В приложенном патче
восстановлен первый вариант удалением ровно этих семи строк. Размеры
исходника и патча совпали с записанными до изменения, хеш первой
версии до сборки отсутствует. Длительность отдельной парковки не измерена.

Для повтора взять [стенд S/P](#pf2-smp), положить рядом с runner-Q и
runner-Q4 их scale-Q.py и scale-Q4.py, [q4-series.py](data/geekbench-smp-pf4-series.py.txt),
[audit4.py](data/geekbench-smp-pf4-audit.py.txt) и [profile4.py](data/geekbench-smp-pf4-profile.py.txt).
Вызвать q4-series.py через nice из корня проекта, затем выполнить

```sh
python3 "$L/audit4.py" Q S330 P330 S333 P333 S334 P334 S337 P337
python3 "$L/audit4.py" Q4 P331 S331 P332 S332 P335 S335 P336 S336
python3 "$L/profile4.py"
```

[16 загрузок](data/geekbench-smp-pf4-profile.json), четыре наблюдения
на столбец. S — один рабочий процесс, P — четыре. В каждом по 8 192 первых
записи в разные страницы по 4 КиБ. В таблице медианы. Кроме длительности
окна приведены суммы по vCPU, если не указан другой знаменатель.

| Счётчик во время заполнения | S, Q | S, Q4 | P, Q | P, Q4 |
|---|---:|---:|---:|---:|
| Окно, мс | 158,87 | 143,26 | 996,33 | 751,02 |
| Захваты при #PF | 8 195 | 8 196 | 32 778 | 32 778 |
| Запрос шлюза при #PF, мс | 15,64 | 7,97 | 406,08 | 777,00 |
| Ожидание до первого CAS после публикации quiet, мс | — | 0,65 | — | 255,56 |
| От победы до готовности, мс | 14,88 | 6,61 | 327,79 | 152,68 |
| Ожидание после проигрыша CAS, мс | 0,03 | 0,14 | 72,02 | 361,50 |
| Удержание после готовности, мс | 15,01 | 12,97 | 81,26 | 73,58 |
| Освобождение, мс | 1,92 | 3,05 | 51,90 | 65,43 |
| Активные соседи в среднем при победе | 0,45 | 0,53 | 2,82 | 1,55 |
| Проигрыши CAS | 3,5 | 16 | 4 332 | 23 201 |
| Вызовы park_timeout у владельца | 3 685 | 236,5 | 57 679,5 | 26 462,5 |
| Вызовы park_timeout у проигравших | 7 | 31,5 | 8 755 | 40 166 |
| Барьеры соседей, мс | 43,87 | 33,28 | 1 321,03 | 687,27 |
| Запросы всех видов и барьеры / 4 длительности окна | 9,60% | 7,98% | 43,54% | 49,20% |

Ожидания до первого CAS, после победы и после проигрыша входят в запрос.
Периоды разных потоков пересекаются, wall time включает планирование
хоста. Опрос после победы измеряет состояние соседей в разные моменты,
по нему нельзя посчитать одновременно ожидающих. При P в Q4 медиана
входов в предварительное ожидание при #PF равна 24 670,5. Медианы
причин выхода — 21 025 по обнаружению владельца, 4 по готовности всех
соседей и 3 582,5 по лимиту. Сумма причин сверена внутри каждого запуска.
Использована первая выполнившаяся проверка. STOP и завершения внутри
этих пауз не зарегистрированы. Таймеры и счётчики влияют на очередность.
Диагностика определяет гипотезу для следующего эксперимента, её время
не используется для приёмки изменения.

#### Более редкие запросы

К стенду sparse из [контроля V2](#pf2-smp) применить
[патч к init.c](data/geekbench-smp-pf4-rare.patch), проверить
[расчёт контрольных сумм](data/geekbench-smp-pf4-rare-oracle.py.txt).
Собрать тем же prepare.py в новом каталоге rare. SHA-256 ELF
`587bb5b9bdb0d9296d25e22ee11447f510a75b15f31885d49fbbf14aedfb8cd7`,
initrd `e668501af897d756fbd470d56c0a0c922be2a8ded06f30d1ff2b0ca4097dbd5a`.
На процесс 512 страниц по 4 КиБ, от 393 216 до 540 672 инструкций
арифметического цикла между записями, всего столько же итераций,
сколько в sparse. За 1 024 прогретых прохода выполнены те же 524 288
обновлений каждым процессом, но рабочий набор уменьшился в 16 раз.

Выполнить [watch.py](data/geekbench-smp-stall-watch.py.txt) через nice
с аргументами `rare I2-ir40 I4-ir41 I4-ir42 I2-ir43 I2-ir44 I4-ir45 I4-ir46 I2-ir47`.
Для [rwatch.py](data/geekbench-smp-pf4-rwatch.py.txt) добавить после rare
аргумент ir4. Рядом положить vcompare.py из раздела V2.
[Результаты](data/geekbench-smp-pf4-rare.json) — медиана start → PASS
353,49 → 348,76 мс (−1,34%), по сериям +5,43% и −2,37%, CPU за VM
4,395 → 4,471 с (+1,73%). Прогретый интервал 3,09 → 4,55 мс сравним
с периодом опроса COM1 в 2 мс. Устойчивого эффекта по этому стенду нет.
Тест показывает совокупную стоимость работы, верхняя граница задержки
одного запроса не установлена.

#### Первичный отбор ожидания после проигранного CAS

При 23 201 проигрыше захвата в P и 40 166 вызовах park_timeout
проверили гипотезу, что часть ожиданий можно завершить до первой
парковки. [SP4](data/geekbench-smp-pf4-spin.patch) собран в отдельной
копии I4. SHA-256 `fccfc4de556f491cea5b8a0a94770729c3fe424b860dcaf3b641d03032fec001`.
Активное ожидание возможно один раз за запрос и только если поток уже
объявил quiet до первого CAS. Порядок освобождения шлюза и оповещения
соседей прежний. При нуле пропускается цикл, остаётся чтение настройки.

Для воспроизведения в копии scale-SP4.py с нужным runner через
[config-scale.py](data/geekbench-smp-pf2-setting.py.txt) с аргументами
`SP4 OD_GATHER_LOSER_US` добавить запись лимита в данные точки.
[sp4-series.py](data/geekbench-smp-pf4-spin.py.txt) запускать через nice
с прежними условиями. Затем запустить [audit.py](data/geekbench-smp-leaf-observe.py.txt)
с аргументами SP4 и всеми точками от P370 до P393 включительно.
Передать [sweep.py](data/geekbench-smp-pf2-sweep.py.txt) аргументы
`SP4 370 OD_GATHER_LOSER_US` и 24 значения из плана через пробел.

Первая попытка с нумерацией от 340 остановлена на девятой точке.
[В P348](data/geekbench-smp-pf4-invalid.json) сообщение clocksource ядра
Linux разделило строку D процесса с индексом 2 между `s` и
`tatus=0`. Входной поток и журнал COM1 идентичны, есть PASS и Shutdown,
но требуемой полной строки нет. [Восемь точек до прерывания](data/geekbench-smp-pf4-partial.json)
хранятся отдельно. Для отбора запущена полная новая серия в том же порядке
без изменения гостя или валидатора.

[24 точки P370–393](data/geekbench-smp-pf4-spin.json), по четыре на лимит

| Лимит, мкс | Заполнение, мс | Изменение | CPU за VM, с | Изменение CPU |
|---:|---:|---:|---:|---:|
| 0 | 682,77 | — | 5,424 | — |
| 2 | 648,29 | −5,05% | 5,363 | −1,12% |
| 4 | 714,27 | +4,61% | 5,545 | +2,24% |
| 8 | 729,02 | +6,77% | 5,666 | +4,47% |
| 12 | 698,53 | +2,31% | 5,556 | +2,43% |
| 20 | 716,99 | +5,01% | 5,651 | +4,18% |

Только 2 мкс проходят первичный отбор. Диапазоны от 660,11 до 787,64 мс
для нуля и от 628,22 до 702,64 мс для 2 мкс перекрываются.
На этом этапе ускорение не подтверждено.

#### Проверка фиксированного варианта

[SL4 относительно I4](data/geekbench-smp-pf4-fixed.patch) использует
предел 2 мкс без переменной окружения. Повторяется порядок D, T, S и P
из [серии 310–317](#pf3-smp). Запустить [sl4-series.py](data/geekbench-smp-pf4-fixed.py.txt)
через nice из корня проекта, затем обработать с помощью audit.py,
[core-i4.py](data/geekbench-smp-pf4-core.py.txt) и [icomp.py](data/geekbench-smp-pf4-icomp.py.txt).

```sh
python3 "$L/audit.py" I4 D400 T400 S400 P400 S403 P403 D403 T403 P404 S404 T404 D404 T407 D407 P407 S407
python3 "$L/audit.py" SL4 P401 S401 T401 D401 T402 D402 P402 S402 D405 T405 S405 P405 S406 P406 D406 T406
python3 "$L/core-i4.py" SL4 400
```

[32 запуска SL4 и I4](data/geekbench-smp-pf4-fixed.json), SHA-256 SL4
`4be126f38b564682eb5db0a34a3944a4c8ac02bb15db63209e429fe9ac01e481`

| Интервал | I4, мс | SL4, мс |
|---|---:|---:|
| Первое заполнение D | 72,59 | 74,06 |
| Первое заполнение T | 80,11 | 79,39 |
| Первое заполнение S | 140,09 | 125,56 |
| Первое заполнение P | 704,76 | 716,65 |
| Повторы P | 101,96 | 102,35 |
| Всё окно до PASS, P | 816,94 | 827,68 |

Заполнение P +1,69% (+4,63% и +0,43%), интервалы 675,97–721,95 и
665,95–778,65 мс. CPU хоста за VM 5,523 → 5,598 с (+1,36%).
Фиксированная версия не воспроизвела эффект первичного отбора.
SL4 отклонён до запуска остальных контролей.

<a id="pf4-timeout"></a>
#### Таймаут претендента после проигрыша

[Тест](data/geekbench-smp-pf4-timeout.patch)
`gathered_loser_timeout_clears_quiet_without_releasing_owner` использует
существующие точки синхронизации. CPU0 публикует quiet до CAS, CPU1
получает шлюз и продолжает им владеть. CPU0 проигрывает CAS, получает
ошибку ожидания с настроенным таймаутом 50 мс. До освобождения CPU1
проверены владелец, quiet=false, safe=false и busy=true у CPU0, отсутствие
завершения VM. Оба потока затем штатно завершены. Проверяется состояние
и результат отказа, точное время ответа хоста не измеряется.
В рабочем дереве прошли форматирование и проверки

```sh
cargo check --offline --all-targets -p od-machine -j3 --features s8-20-nvme-fixture
cargo test --offline -j3 -p od-machine --lib --features s8-20-nvme-fixture -- --test-threads=3 parallel_run::tests parallel_snapshot_tests
```

76 тестов прошли, ещё 9 штатно пропущены. Сам тест также прошёл отдельно
в копии дерева и затем 10 раз подряд в рабочем дереве с фильтром
`gathered_loser_timeout_clears_quiet_without_releasing_owner` и одним
тестовым потоком. Ревью Sol подтвердило воспроизведение проигрыша CAS и
сохранение чужого владения.

#### Одно выборочное пробуждение между общими

Лабораторный [HD4](data/geekbench-smp-pf4-handoff.patch) основан на I4
без SL4. Подходящий запрос дескрипторов публикует намерение получить
шлюз до CAS. Освобождающий владелец может выбрать одного активного
претендента с этим признаком и quiet. До публикации NO_OWNER он отмечает,
что следующее освобождение должно разбудить всех ожидающих. После
публикации повторно проверяет намерение и вызывает unpark выбранного
потока либо всех. Если претендент вышел с ошибкой, он сам после снятия
признака вызывает общее пробуждение. Выбранный поток по-прежнему
конкурирует за CAS и в случае победы дожидается готовности всех соседей.
Намерение и признак отложенного пробуждения имеют порядок SeqCst.

Выполнить [hd4-series.py](data/geekbench-smp-pf4-handoff.py.txt)
через nice. Для проверки данных повторить команды SL4 с заменой SL4
на HD4 и номеров 400–407 на 410–417. Стенд и критерии прежние.

[32 запуска HD4 и I4](data/geekbench-smp-pf4-handoff.json), SHA-256 HD4
`46c9ab854cc95cdee3bd0a64309cf0aa6661a96d4b3ac0d5d15951a664827e1e`.
В копии HD4 прошли 75 тестов parallel_run и parallel_snapshot_tests,
9 пропущены. В отдельной копии с тестом таймаута прошли он и три
теста cohort. Эти тесты не проверяют порядок выбора всех претендентов.

| Интервал | I4, мс | HD4, мс |
|---|---:|---:|
| Первое заполнение S | 126,83 | 132,44 |
| Первое заполнение P | 671,95 | 610,63 |
| Повторы P | 97,52 | 99,62 |
| Всё окно до PASS, P | 784,81 | 725,14 |

Изменение первого заполнения P −9,13%, отдельно −6,49% и −7,32%.
В первой серии интервалы не пересекаются, во второй 676,22–768,72 и
616,93–722,20 мс. По всем точкам диапазоны 612,81–768,72 и
593,06–722,20 мс. Порог по медианам пройден, по разбросу нет.
Прогретый P +2,15%, CPU хоста за VM 5,371 → 5,220 с (−2,81%).
HD4 отклонён. Выбор с минимального номера vCPU может давать
преимущество одним и тем же претендентам. При вытеснении выбранного
потока хостом остальные рискуют дольше ждать. Из этого опыта нельзя
установить, объясняют ли эти факторы разброс.

#### Круговой выбор претендента

В [HR4](data/geekbench-smp-pf4-rotate.patch) поиск начинается со
следующего за владельцем номера vCPU и продолжается по кругу. При
четырёх vCPU после трёх выборочных вызовов подряд следующее освобождение
обязательно будит всех ожидающих. Для меньшей машины предел равен числу
остальных vCPU. Счётчик изменяет только владелец до публикации NO_OWNER.
При отказе претендента или неудачной повторной проверке общее пробуждение
оставляет счётчик без изменения, чтобы не затереть состояние нового
владельца. Это может привести к более раннему общему пробуждению.
Циклический порядок обхода не гарантирует равномерного распределения
владения, поскольку все потоки по-прежнему конкурируют за CAS.

Запуск [hr4-series.py](data/geekbench-smp-pf4-rotate.py.txt)
через nice по тем же правилам, обработка командами для SL4
с заменой на HR4 и номерами 420–427.

[32 запуска HR4 и I4](data/geekbench-smp-pf4-rotate.json).
SHA-256 HR4 `09677d6f594ac9badec119d181e1eb0af9dc90b7022f808eb040bdde973b5526`.
Для проверки в отдельной копии с добавленным тестом таймаута
запущены те же наборы parallel_run и parallel_snapshot_tests.
76 тестов прошли, 9 штатно пропущены. Направленный тест полного цикла
выбора и исчезновения выбранного претендента не проводился.

| Интервал | I4, мс | HR4, мс |
|---|---:|---:|
| Первое заполнение S | 155,13 | 127,81 |
| Первое заполнение P | 666,99 | 664,11 |
| Повторы P | 98,57 | 103,59 |
| Всё окно до PASS, P | 778,92 | 777,79 |

Первое заполнение P −0,43%, по сериям −7,99% и −4,00%.
Диапазоны 664,70–774,90 и 582,65–694,05 мс. На прогретом P +5,09%,
что выше порога 5%, с пересечением диапазонов. CPU хоста за VM
5,419 → 5,317 с (−1,89%). HR4 отклонён. Для HD4 и HR4 изменялись
и порядок выбора, и число последовательных выборочных пробуждений.
Отделить вклад этих двух факторов по данным двух независимых
сравнений с I4 нельзя.

Из трёх вариантов SL4, HD4 и HR4 ни один не прошёл первичный контроль
рабочей нагрузки без экспериментальных настроек. Контроли обычного mmap,
sparse и File для них не начинались. Код выполнения VM остался на I4,
изменение Rust в рабочем дереве относительно I4 ограничено тестом
таймаута. Нельзя переносить результаты стенда на баллы Geekbench
или делать вывод о падении Multi-Core. [ISSUE-868](../KNOWN_ISSUES.md#issue-868)
и [ISSUE-861](../KNOWN_ISSUES.md#issue-861) остаются открытыми.

Независимое ревью Sol подтвердило профиль Q4, контроль rare,
первичный отбор SP4, отклонение SL4 и тест таймаута. Для HD4 и HR4
статическое ревью не выявило блокирующих замечаний к экспериментам.
Sol сверил все 64 исходных журнала с архивами, хешами бинарников
и COM1, UID, nice и завершением VM. Повторный расчёт подтвердил
итоговые таблицы и решение отклонить оба варианта.

<a id="pf5-smp"></a>

### Время одного запроса при #PF и повторные уведомления

14 декабря, тот же M3 Max и [стенд S/P](#pf2-smp), UID 501, nice −5,
Q65536. [Профиль Q5](data/geekbench-smp-pf5-profile.patch) применяется
поверх [исходника Q4](data/geekbench-smp-pf4-profile.patch) с указанным
выше ограничением по восстановлению Q4. Из 943 файлов двух лабораторных
копий отличается только `parallel_run.rs`. SHA-256 этого файла Q5
до и после release-сборки совпал, `2164d77237d26734b341732ddc2a413439904bed9034b7cb6d202cb574441fda`.
SHA-256 runner-Q5 `e8b18980cf40fd707c4f83bcc76f012499d8d8ad38a85a191663c34d13f9b577`.
Рабочий runner I4 не содержит этих счётчиков.

Использовать прежний runner-Q4 и новый runner-Q5 со своими scale-скриптами.
Вызвать [q5-series.py](data/geekbench-smp-pf5-series.py.txt) через nice
как в Q4. Для [проверки](data/geekbench-smp-pf5-audit.py.txt),
[агрегации](data/geekbench-smp-pf5-profile.py.txt) и
[контроля гистограмм](data/geekbench-smp-pf5-hist.py.txt) выполнить

```sh
python3 "$L/audit5-host.py" Q4 S430 P430 S433 P433 S434 P434 S437 P437
python3 "$L/audit5-host.py" Q5 P431 S431 P432 S432 P435 S435 P436 S436
python3 "$L/profile5-host.py"
python3 "$L/audit-q5.py" "$L"/scale-{P,S}{431,432,435,436}/log
```

В [16 новых загрузках](data/geekbench-smp-pf5-profile.json) прошли
проверки контрольных сумм, COM1 и Shutdown. Медианы по четырём точкам
каждой конфигурации. Везде окно от start до последнего F.

| Показатель | S, Q4 | S, Q5 | P, Q4 | P, Q5 |
|---|---:|---:|---:|---:|
| Окно, мс | 152,86 | 159,77 | 708,68 | 742,40 |
| Сумма времени запросов #PF, мс | 9,22 | 10,31 | 768,47 | 765,95 |
| Из неё ожидание владельца, мс | 7,82 | 8,84 | 146,01 | 152,54 |
| Из неё ожидание проигравших CAS, мс | 0,15 | 0,12 | 360,94 | 349,54 |
| Удержание после готовности соседей, мс | 13,42 | 13,57 | 72,90 | 75,21 |
| Сумма времени на барьере, мс | 43,45 | 44,21 | 652,01 | 682,31 |

В Q5 медиана окна P выше на 4,76%, диапазон 692,62–902,62 мс
против 682,66–752,08 мс в Q4. Новые счётчики обращаются к разделяемой
памяти. Разницу нельзя отделить от разброса и изменения планирования.
Одновременное время потоков складывается и может превышать время окна.

[Гистограммы](data/geekbench-smp-pf5-hist.json) суммируются по четырём
запускам Q5 для каждой нагрузки. У каждой строки свой знаменатель.
Границы слева включены, справа исключены. Мкс.

| Интервал | <1 | 1–5 | 5–20 | 20–100 | 100–500 | ≥500 |
|---|---:|---:|---:|---:|---:|---:|
| S, запрос | 16 388 | 15 697 | 596 | 96 | 0 | 0 |
| P, запрос | 20 640 | 156 | 35 666 | 74 602 | 40 | 0 |
| P, ожидание владельца | 26 236 | 48 290 | 55 432 | 1 146 | 0 | 0 |
| P, эпизод ожидания после проигрыша | 4 | 7 353 | 55 975 | 26 004 | 4 | 0 |
| P, удержание | 0 | 130 644 | 450 | 10 | 0 | 0 |
| P, от отпускания до следующего запроса #PF на том же vCPU | 0 | 0 | 9 006 | 112 500 | 9 485 | 106 |

Четыре первых вида счётчиков #PF проверены на каждом vCPU против
завершённых интервалов, пересечений границы не было. Для последней
строки отсчёт начинается непосредственно перед отпусканием предыдущего
дескрипторного шлюза на том же vCPU, включая иные причины захвата.
Это не время очереди. В P 56,90% запросов попали в 20–100 мкс при
99,65% удержаний короче 5 мкс. Максимум запроса 353,542 мкс в этой
выборке не задаёт верхнюю границу задержки машины.

В P на 133 639 соседних пар захватов для дескрипторов всех типов
пришлось 97 503 повторных kick одному и тому же соседу. Пара может
дать несколько уведомлений. В 86 704 случаях между опросами вырос
опубликованный retired, в 10 422 вырос только calls, в 377 не вырос
ни один счётчик. В 237 случаях при втором kick наблюдался флаг
запроса дескриптора. Последняя категория пересекается с остальными.
Уже тихие претенденты не получают kick. Опрос сразу после уведомления
может застать ещё не завершённый первый квант. Поэтому по этим числам
нельзя различить продолжение старого кванта и повторный вход в гостя.
Для этого нужна пара снимков после подтверждения тишины и отдельная
проверка ожидающих перед освобождением шлюза.

<a id="pf6-smp"></a>

### Работа между подтверждениями остановки

В [Q6 поверх Q5](data/geekbench-smp-pf6-profile.patch) владелец читает
счётчики calls и retired соседей после подтверждения quiet. Перед
освобождением он сохраняет маску уже начатых запросов. Следующий
владелец проверяет, был ли он в маске. Промежуточные split LOCK
не входят в последовательность захватов для дескрипторов. Проверка
перехода требует предыдущего запроса в окне до освобождения и
текущего в окне до подтверждения quiet. Для повторных kick достаточно
двух наблюдений quiet в окне. Поэтому число пар может различаться.

Стенд как в Q5. SHA-256 runner-Q6
`7e37b87dfb2b3f4f23366a101fead651d8d54a9f25d3bff184cba1590dbc8a63`.
Хеши патча и обоих изменённых файлов сверены до и после сборки.
Запустить [q6-series.py](data/geekbench-smp-pf6-series.py.txt) через nice.
Дополнительное диагностическое окно File при этом отключено.
Для [проверки](data/geekbench-smp-pf6-audit.py.txt),
[сводки](data/geekbench-smp-pf6-profile.py.txt) и
[переходов](data/geekbench-smp-pf6-hist.py.txt) выполнить

```sh
python3 "$L/audit6-host.py" Q5 S440 P440 S443 P443 S444 P444 S447 P447
python3 "$L/audit6-host.py" Q6 P441 S441 P442 S442 P445 S445 P446 S446
python3 "$L/profile6-host.py"
python3 "$L/audit-q6.py" "$L"/scale-{P,S}{441,442,445,446}/log
```

[Все 16 запусков](data/geekbench-smp-pf6-profile.json) закончились
штатно. Медиана окна P 780,04 мс у Q5 и 777,90 мс у Q6. Разброс
681,91–853,30 мс и 741,15–849,96 мс соответственно. В S 142,56
и 133,24 мс. Это отдельная диагностическая серия. В P на Q6
медиана суммы запросов #PF составила 798,53 мс, ожидания на барьере
708,09 мс. Пять запросов #PF из 131 105 заняли не менее 2 мс.

[Переходы Q6](data/geekbench-smp-pf6-hist.json), суммы по четырём
загрузкам на столбец. Три строки под каждой из двух групп разбивают
её итог без пересечений.

| Событие | S | P |
|---|---:|---:|
| **Пары соседних захватов** | **33 683** | **133 267** |
| Совпадает владелец | 32 897 | 14 522 |
| Новый владелец уже запрашивал шлюз на момент опроса | 350 | 88 469 |
| Новый владелец не отмечен на момент опроса | 436 | 30 276 |
| **Повторные kick одному и тому же соседу** | **10 981** | **95 131** |
| Вырос retired | 10 873 | 53 900 |
| Вырос только calls | 102 | 39 876 |
| Оба счётчика без роста | 6 | 1 355 |

В P в 66,38% переходов следующий владелец уже запрашивал шлюз
при опросе перед отпусканием предыдущим. Данные об остальных новых
владельцах не позволяют отделить начало между опросом и публикацией
`NO_OWNER` от более позднего начала. В 41,92% повторных kick у
соседа вырос только calls. Увеличение calls возможно и при обслуживании
устройства без гостевых инструкций. Оба счётчика отражают законченные
вызовы. Даже после quiet прирост retired может относиться к инструкциям
до первой остановки, если их квант был опубликован позже.
В S доля роста одного calls всего 0,93%. Это основание проверять
частые выходы из барьера при конкуренции, но не основание пропускать
нужные гостю вызовы или ослаблять синхронизацию. Sol независимо
сверил 32 исходных журнала Q5 и Q6 и 16 сводок гистограмм.

<a id="i4-modes"></a>

### Single-Core File Compression на I4 с одним и четырьмя vCPU

14 декабря на M3 Max без второй тестовой VM. Один и тот же release I4
`cfc2cdcd7acda9391f8a7e989ce3db2318e7f9e5e0d899593bb7715b4448dfe9`
на всех шести точках. Свежая VM каждый раз, Turbo без профиля,
порядок default → tso → parallel → parallel → tso → default.
Между пятым и шестым запуском была пауза. Нагрузка других процессов
и температура не фиксировались. Сравнивать напрямую с ранним
контролем 13 декабря на фоне длительной диагностики нельзя.

| Режим | Прямой порядок, с | Обратный порядок, с | Медиана, с |
|---|---:|---:|---:|
| 1 vCPU, default | 63,011809 | 62,217316 | 62,614563 |
| 1 vCPU, TSO | 74,484108 | 74,373632 | 74,428870 |
| 4 vCPU, parallel с TSO | 85,814500 | 85,714629 | 85,764565 |

Для одного vCPU время с TSO выше на 18,87% относительно default.
Для четырёх vCPU оно выше на 15,23% относительно одного с TSO
и на 36,97% относительно одного с default. Разница между последними
двумя строками 11,34 с. Помимо числа vCPU меняются режим выполнения,
работа ядра гостя и планирование. Эти 11,34 с нельзя отнести целиком
к шлюзу или считать характеристикой Multi-Core. TSO в parallel сохранён.

[Данные](data/geekbench-smp-i4-modes-data.json) содержат хеши runner
до и после, статус и метки наблюдения LF. [Обёртка](data/geekbench-smp-i4-modes-runner.py.txt)
записала UID 501 и nice −5 дочернего процесса. Поле profile=debug
в summary относится к пути скрипта. Для parallel явно не передавали
quantum, использовался default I4. Во всех случаях от первой полной
строки Running File Compression до первой Running Navigation, затем
SIGTERM −15, wrapper 143. Итоговый retired и score отсутствуют.

Для повтора из корня проекта сохранить скрипт как исполняемый
`work/debian-bench/smp_order_control_runner.py`. Через nice −5 от
обычного пользователя запускать с очищенным окружением и заданными
`OD_SECTION_RUNNER=$L/runner-I4`, `OD_SMP_ENDPOINT=navigation` и
`OD_SMP_CONTROL` в порядке выше. Аргумент N равен 4 для parallel и
1 для остальных. Для [проверки](data/geekbench-smp-i4-modes-audit.py.txt)
после серии использовать её собственные дату и идентификаторы.

```sh
python3 tools/bench/debian_bench.py --runner work/debian-bench/smp_order_control_runner.py \
    --vcpus "$N" --mode geekbench --budget 1200000000000 --com1-live
python3 "$L/audit-i4-modes.py" 084710 084827 084958 085138 085318 090118
```

<a id="atomic-xmm"></a>

### XMM при первом обращении атомарной инструкции к странице

В рабочем JIT `begin_rmw` сохраняет изменённые значения XMM
и снимает привязки до метки повторного исполнения. Только в движке направленного теста
после вызова помощника памяти для атомарной операции принудительно
обнуляется регистр v16. Это разрешённое поведение вызываемой функции
моделируется только при `cfg(test)`. В release такой инструкции нет.

```sh
cargo test --offline -p od-machine --lib -- sse_dirty_home_cold_rmw_tso_runtime
```

После XORPS идёт одна из пяти форм с операндом в памяти —
LOCK ADD, LOCK BTS, LOCK CMPXCHG, LOCK XADD, XCHG. Бюджет 2
позволяет проверить обращение к помощнику записи и заполнение TLB
до последующих доступов. Полный путь включает запись XMM0, чтение
указателя, зависимую загрузку и HLT. Ожидаются пять инструкций Turbo
и только HLT общим шагом. Отдельно проверяется отказ записи после
одной инструкции на странице только для чтения. Сверка с интерпретатором
включает отчёт, регистры, FP и память.

[Контроль чувствительности](data/geekbench-smp-atomic-xmm.json).
В лабораторной копии rmw-negative исключён один вызов
`self.xmm_flush_invalidate()` в `begin_rmw`. Отреагировала только
проверка сгенерированных слов. С тестовым обнулением v16 при том же
пропуске в rmw-clobber-bad сработал и прежний тест с двумя LOCK ADD.
Первая версия нового теста без HLT с бюджетами 2 и 5 продолжала
проходить. В rmw-clobber-good сохранение восстановлено, прошли все три.

В окончательном варианте с HLT и бюджетами 2 и 6 при отключении
сохранения (rmw-check2) уже на первом сценарии ADD вместо остановки
после шести инструкций получен #PF при чтении адреса 0 после четырёх
завершённых инструкций. С сохранением (rmw-check2-good) тест прошёл
на всех пяти формах. Sol подтвердил границу `cfg(test)` и сверку с
общим шагом. Проверен выровненный qword на CPL0 в одном движке TSO.
Тест не воспроизводит публикацию указателя между потоками и не
устанавливает причину [ISSUE-861](../KNOWN_ISSUES.md#issue-861).


Изначально имитация обнуления действовала во всей тестовой сборке.
Изменился хеш слов шаблона locked, что обнаружил
`relaxed_turbo_words_match_two_way_baselines`. Теперь флаг тестового
движка выключен по умолчанию. Эталоны оставлены прежними. Без
сохранения регистра в отдельной копии rmw-scoped-negative повторился
тот же #PF. С сохранением в рабочем дереве прошли `cargo fmt --all -- --check`,
`cargo check -p od-machine --all-targets --offline -j3` и
`cargo test --offline -j3 -p od-machine --lib turbo:: -- --test-threads=3`
(483 успешно, 15 пропущены). Повторное ревью Sol прошло.

<a id="q6-file"></a>

### Сколько времени File Compression тратит на синхронизацию

Тот же [Q6](#pf6-smp), Debian, четыре vCPU, параллельный режим с TSO,
квант по умолчанию 65 536. При включённом `OD_PHASE_GB_FILE=1` границы
диагностики определяет сам движок по LF после File Compression и Navigation.
Бюджет 180 млрд инструкций включает загрузку и небольшой хвост за концом
окна. При исчерпании бюджета процесс штатно для этого сценария возвращает
5 и публикует счётчики. Лимит наблюдателя 300 с. Оба запуска от UID 501
с проверенным nice −5, без параллельной VM.

| Запуск | Ведущий vCPU | Окно, с | retired этого vCPU | Запросы шлюза, мс | Барьер, мс | walk_count[0] | walk_ns[0], с |
|---|---:|---:|---:|---:|---:|---:|---:|
| 090238, valid=false | 1 | 92,870 | 159 857 005 199 | 51,713 | 37,578 | 270 167 499 | 10,631 |
| 091406, valid=true | 3 | 94,731 | 159 858 247 716 | 45,933 | 41,005 | 271 739 650 | 10,519 |

[Первый наблюдатель](data/geekbench-smp-q6-file.py.txt) ожидал выход
0. Этот запуск оставлен для разбора ошибки и исключён из сравнения.
[Повтор](data/geekbench-smp-q6-file-v2.py.txt) с проверкой кода 5,
причины, бюджета, UART и четырёх vCPU прошёл. На ведущем по retired
vCPU запросы вместе с барьером заняли 0,092% окна, включая 0,984 мс
запросов при #PF. Это не объясняет разрыв в [контроле режимов](#i4-modes).
У счётчиков есть собственная цена. Время обходов включает её, и один
профиль не определяет выигрыш при увеличении кеша трансляций.
Категория 0 учитывает входы в наблюдаемые пути
`walk_long64_4k_with_writer` и `fast_translate` вне #PF и IRET.
Включены отказы и повторы. Из этого числа нельзя получить число
уникальных промахов TLB. Sol независимо сверил оба исходных журнала,
результаты и границы окна.

[Данные](data/geekbench-smp-q6-file-data.json) и
[проверка](data/geekbench-smp-audit-q6-file.py.txt). Для повтора
сохранить обёртки под именами q6-file.py и q6-file-v2.py рядом с
runner-Q6, сделать исполняемыми. Сохранить также [audit-q6.py](data/geekbench-smp-pf6-hist.py.txt).
Из корня под nice −5 выполнить для каждой обёртки с её именем в W,
затем проверить идентификаторы своей серии.

```sh
python3 tools/bench/debian_bench.py --runner "$L/$W" --vcpus 4 \
    --mode geekbench --budget 180000000000 --com1-live
python3 "$L/audit-q6-file.py" 090238 091406
```

<a id="b6-barrier"></a>

### Пауза на барьере при следующем ожидающем vCPU

Здесь и далее в стенде D/T/S/P показатель CPU за VM измерен по
разнице user + system в RUSAGE_CHILDREN. Это суммарная работа
дочерних процессов за всю загрузку, включая один вызов ps для
проверки PID, UID и nice. Подготовка образов до запуска исключена.
Время гостевых фаз измерено независимо по наблюдению полных строк
COM1 на хосте, с периодом опроса 2 мс. Интервал повторов включает
проверку суммы и вывод статуса рабочих процессов.

В [прототипе B6](data/geekbench-smp-b6.patch) на базе I4 поток,
остановленный владельцем дескрипторного шлюза, мог оставаться в quiet
ещё до 2 мкс после освобождения. Условие — другой занятый сосед в quiet
с объявленным намерением занять шлюз. Пауза допускалась один раз за
вход на барьер. При смене irq_epoch, новом владельце или остановке VM
ожидание прекращалось. Это не гарантия времени реакции на прерывание,
в частности пришедшее до входа. Порядок снятия quiet и перепроверки
владения сохранён. Отдельных тестов паузы не проводили.

Тот же [стенд](#pf2-smp), release с s8-20-nvme-fixture, SHA-256 B6
`a8b021b2df89bacfe559ffc0a248e7fbc8709a7798f078af992c79e3e3fd2c9b`.
Запуск [b6-series.py](data/geekbench-smp-b6-series.py.txt) под nice −5.
Порядок и проверка как у SL4, заменить SL4 на B6 и 400–407 на 450–457.
[Все 32 загрузки](data/geekbench-smp-b6-data.json) прошли с UID 501,
nice −5 и гостевым PASS.

| Медиана | I4 | B6 | Изменение времени |
|---|---:|---:|---:|
| Первое заполнение P, первая серия, мс | 660,38 | 628,01 | −4,90% |
| Первое заполнение P, вторая серия, мс | 678,22 | 705,56 | +4,03% |
| Первое заполнение P, вместе, мс | 669,16 | 666,77 | −0,36% |
| Повторы P, мс | 104,88 | 103,61 | −1,21% |
| CPU за VM на P, с | 5,433 | 5,536 | +1,89% |
| Первое заполнение S, мс | 149,99 | 146,51 | −2,31% |

На P диапазоны первого заполнения пересеклись, 658,04–680,83 мс
у I4 и 611,79–721,80 мс у B6. Направление эффекта сменилось.
Условие снижения времени на 5% не выполнено. Прототип отклонён
до mmap, sparse, rare и Single File. В рабочий код не переносился.
Sol перепроверил расчёт по всем 32 исходным журналам и подтвердил отказ.

<a id="t14-file"></a>

### Размер кеша трансляций, четыре vCPU и Single File Compression

14 декабря. В [отдельной копии T14](data/geekbench-smp-t14.patch)
изменена только константа TLB_BITS с 12 на 14. Индекс в JIT и маска
в помощниках берутся из общей константы. В таблицах чтения и записи
по 16 384 элемента вместо 4 096. Добавка по 12 288 × 32 байта на
каждую из двух таблиц даёт 768 КиБ на контекст, 3 МиБ на движок
с тремя сохранёнными контекстами, 12 МиБ на четыре vCPU.
Это расчёт размера массивов, фактический RSS не измерен.

В копии с [двумя дополнительными тестами](data/geekbench-smp-t14-tests.patch)
проверены замена при коллизии и инвалидирование по обратным ссылкам.
Шаг 4 096 страниц больше не даёт коллизию с исходным индексом,
шаг 16 384 её даёт. Отзыв старого отображения должен сохранять новое.
Выборка тестов прошла, 112 успешно, 2 пропущены. Команда в копии
с патчем T14 и тестами, отдельно от сборки runner

```sh
cargo test --offline -j2 -p od-machine --lib -- --test-threads=2 \
    turbo::leaf_retention_tests tlb invlpg revocation table_written \
    turbo::tests::smp turbo::tests::watch cr3 context_switch dirty_home
```

Хост и запуск как в [контроле I4](#i4-modes), только parallel,
без профилирования и фоновой VM. В двух сериях I4/T14/T14/I4
использованы разные значения OD_SECTION_RUNNER и одинаковые
загрузочные файлы. Release, fat LTO, s8-20-nvme-fixture.
SHA-256 runner-T14
`74118845d234a22632b72f256ce5793a7367bafa87bb12f6e2acb638d3b93125`.
Четыре vCPU с TSO и Q65536, холодный старт каждой VM. Время
между полными строками File Compression и Navigation в COM1,
после чего остановка. Перепроверены PID, UID 501, nice −5, хеши
входов и префиксов COM1, порядок и причина остановки.

| Серия | I4, с | T14, с | Медианы I4 → T14, с | Изменение времени |
|---|---|---|---|---:|
| 1 | 97,820 и 88,013 | 67,395 и 67,146 | 92,917 → 67,270 | −27,60% |
| 2 | 89,771 и 85,304 | 66,092 и 65,352 | 87,538 → 65,722 | −24,92% |
| Обе | 85,304–97,820 | 65,352–67,395 | 88,892 → 66,619 | −25,06% |

[Восемь запусков](data/geekbench-smp-t14-navigation.json).
Все четыре прямые пары улучшились. Разница медиан превысила размах
каждой версии в обеих сериях и вместе. Пройден первый порог только
для Single File. Это не оценка масштабирования на четыре работающих
потока. [Проверка](data/geekbench-smp-t14-audit.py.txt) для этой серии

```sh
python3 "$L/audit-t14.py" navigation 092129 092320 092441 092601 092741 092922 093040 093158
```

Независимая проверка Sol подтвердила длительности и допуск к
контролю до Clang по всем восьми исходным журналам.

<a id="qt14-profile"></a>

### Проверка механизма на File Compression

Запуск 093338 с QT14, тот же [профиль Q6](#q6-file) с единственным
изменением TLB_BITS до 14. SHA-256
`288b2be85deffbd4e022fd2fbcd47f62275f9b5164ababddf922e3f83ebd5380`.
Одинаковые хеши kernel и initrd, бюджет, Q65536 и порядок этапов,
UID 501 и nice −5. Проверены оба выхода по бюджету и обе границы окна.
Сопоставлены vCPU с наибольшим retired каждого запуска.

| Ведущий поток | Q6 091406 | QT14 093338 |
|---|---:|---:|
| Номер vCPU | 3 | 0 |
| Завершено гостевых инструкций | 159 858 247 716 | 159 856 944 033 |
| Входы в обходчики категории 0 | 271 739 650 | 54 388 727 |
| На тысячу завершённых инструкций | 1,69988 | 0,34023 |
| Время внутри обходчиков категории 0, с | 10,519 | 2,648 |
| Запросы шлюза и барьер, мс | 86,937 | 130,577 |
| Окно профиля, с | 94,731 | 72,939 |

При суммировании по всем vCPU отношение сумм на тысячу инструкций
также снизилось, с 1,70081 до 0,34124. Сокращение числа обращений
к обходчикам почти в пять раз согласуется с объяснением через кеш
трансляций. По одному профилю на вариант нельзя разделить конфликты
индексов и нехватку общей ёмкости, а также приписать выигрыш времени
целиком одному участку. Накладные расходы счётчиков зависят от числа
вызовов. Для скорости используется отдельное [сравнение](#t14-file).

[Обе записи](data/geekbench-smp-qt14-data.json), [наблюдатель](data/geekbench-smp-qt14-file.py.txt)
и [проверка](data/geekbench-smp-qt14-audit.py.txt). Повтор по процедуре
Q6 с W=qt14-file.py и runner-QT14, затем
`python3 "$L/audit-qt14-file.py" 091406 093338` для исходных точек.
При воспроизведении с новыми идентификаторами заменить в проверке
и привязку первого запуска к q6-file-v2.py и runner-Q6.

Sol перепроверил оба профиля и нормализацию. В лабораторных копиях
разница исходников ограничена константой TLB_BITS. До сборки QT14
был сохранён хеш изменённого файла, полный манифест исходников
до сборки отсутствует.

<a id="i4-nav"></a>

### Повторы Navigation на рабочей I4

14 декабря, без T14 и профилирования. Три старта Debian на четырёх
параллельных vCPU, 4096 МиБ, TSO, release I4 как в
[контроле режимов](#i4-modes). Квант по умолчанию 65 536, без
переопределения. Наблюдатель фиксирует значение по конфигурации.
Из-за остановки по LF нет итогового отчёта runner для проверки кванта
в самих трёх запусках. Включён фильтр Navigation с байтом f8.
UID запуска 501, nice −5 проверен по PID дочернего процесса.

| Старт | File → Navigation, с | Navigation → HTML5 Browser, с |
|---|---:|---:|
| 093518 | 90,792 | 47,910 |
| 093749 | 85,936 | 46,281 |
| 094013 | 85,894 | 46,729 |

[Все три](data/geekbench-smp-i4-nav.json) достигли полной строки
HTML5 Browser. Подтверждены порядок и хеши префиксов COM1. Маркеров
segfault и паники ядра не было. Каждый процесс остановлен SIGTERM
по границе, код обёртки 143. Медиана Navigation 46,729 с. Это проверка
воспроизводимости, а не сравнение скорости. Отличия от случая 132111
включают сборку и квант. Остановка раньше Multi-Core не проверяет
отдельное проявление в Asset Compression с фильтром f9.
[ISSUE-861](../KNOWN_ISSUES.md#issue-861) остаётся открытой.

Для повтора сохранить [наблюдатель](data/geekbench-smp-i4-nav-runner.py.txt)
под именем navigation-i4.py и [проверку](data/geekbench-smp-i4-nav-audit.py.txt)
под именем audit-i4-nav.py рядом с runner-I4. Наблюдатель исполняемый.
Из корня с очищенным окружением под nice −5, от UID 501 выполнить
три раза с проверкой latest после каждого. Прервать при первой ошибке.

```sh
OD_SECTION_RUNNER="$L/runner-I4" python3 tools/bench/debian_bench.py \
    --runner "$L/navigation-i4.py" --vcpus 4 --mode geekbench \
    --budget 6000000000000 --com1-live --page-fault-signature 410fb64610a8010f85f8feffff
python3 "$L/audit-i4-nav.py" latest
python3 "$L/audit-i4-nav.py" 093518 093749 094013
```

Sol независимо подтвердил хеши, префиксы и медиану по трём журналам.
SIGTERM до штатного завершения не сохраняет итоговые внутренние
снимки. Отсутствие соответствующих фильтру #PF из этого не следует.

<a id="t14-clang"></a>

### T14 от File Compression до входа в Clang

Тот же [стенд I4/T14](#t14-file) без счётчиков, четыре vCPU, UID 501
и nice −5. В обёртке изменить только OD_SMP_ENDPOINT на clang,
остановиться по первой полной строке Clang. Для проверки
[четырёх запусков](data/geekbench-smp-t14-clang.json) использован
`python3 "$L/audit-t14.py" clang 094241 094740 095207 095626`.
Clang в длительность не входит.

| Время, с | I4 094241 | T14 094740 | T14 095207 | I4 095626 | Изменение медианы |
|---|---:|---:|---:|---:|---:|
| File Compression | 90,735 | 65,977 | 65,205 | 84,916 | −25,32% |
| Navigation | 47,754 | 43,221 | 42,882 | 46,395 | −8,55% |
| HTML5 Browser | 10,443 | 9,609 | 9,411 | 9,472 | −4,49% |
| PDF Renderer | 40,189 | 39,205 | 38,982 | 38,291 | −0,37% |
| Photo Library | 97,395 | 96,333 | 91,117 | 91,640 | −0,84% |
| **Всего** | **286,517** | **254,345** | **247,597** | **270,714** | **−9,92%** |

Медиана снизилась с 278,615 до 250,971 с. Разница 27,644 с больше
размаха I4 (15,803 с) и T14 (6,748 с), обе пары положительны,
диапазоны не пересекаются. Ни у одной секции нет регрессии медианы.
В последних трёх секциях интервалы версий пересекаются, отдельное
ускорение этих секций не подтверждено. Ни зависания, ни видимого
гостевого падения до заданной границы не было. Требуется оценка на
одном vCPU, стенде с несколькими процессами и при очистке кеша.

Sol независимо проверил входы, SHA-256, все границы и результаты
четырёх запусков. Критерии до входа в Clang выполнены.

<a id="t14-core"></a>

### T14 и четыре работающих процесса на страницах по 4 КиБ

[Тот же стенд](#pf2-smp) и те же режимы. D и T используют один
vCPU с порядком по умолчанию и TSO соответственно. S и P используют
четыре параллельных vCPU с TSO, один и четыре рабочих процесса.
Каждый процесс сначала записывает по слову на 8 192 страницах,
затем после общего сигнала обновляет их 64 раза и проверяет сумму.
[Порядок](data/geekbench-smp-t14-series.py.txt) I4/T14/T14/I4 дважды,
номера 460–467. Запуск и обработка как у B6 с заменой меток и номеров.
Сверены все [32 загрузки](data/geekbench-smp-t14-short.json),
включая гостевые отметки PASS, Shutdown, UID 501 и nice −5.
Sol подтвердил показатели и ограничения.

| Режим | Первое заполнение I4 → T14, мс | Повторы I4 → T14, мс | До PASS I4 → T14, мс |
|---|---:|---:|---:|
| D | 74,99 → 72,55 | 69,56 → 6,06 | 150,45 → 84,52 |
| T | 80,12 → 81,63 | 80,14 → 6,06 | 166,34 → 93,75 |
| S | 147,02 → 135,98 | 88,33 → 3,04 | 245,61 → 146,62 |
| P | 693,97 → 691,83 | 100,37 → 17,41 | 805,42 → 723,72 |

На P первое заполнение −0,31% с перекрытием диапазонов, CPU хоста за
VM 5,471 → 5,302 с. На S CPU за VM 3,534 → 3,588 с.
Ускорение первого заполнения P не доказано. Повторный обход 8 192
страниц с таким шагом благоприятен для 16 384 записей, поскольку
на 4 096 каждая пара страниц с разницей в 4 096 конкурирует за один
индекс. Интервалы порядка 3–6 мс слишком близки к шагу опроса 2 мс,
который сам по себе не ограничивает погрешность. Сравнивать
эффективность ядер на повторах по этому короткому опыту ненадёжно.

<a id="t14-words"></a>

### Проверка сгенерированного кода для TLB_BITS=14

Снимки всей инициализированной области кода сняты в копиях через
[добавление печати в тест](data/geekbench-smp-t14-words.patch).
Старые эталоны на момент проверки сохранены. На каждой конфигурации
I4 исходный тест прошёл. На обеих T14 тест ожидаемо завершился
с ошибкой сравнения эталона. [Проверка слов](data/geekbench-smp-t14-words.py.txt)
требует старого числа и FNV-1a для I4, совпадения неявного и явно
заданного Relaxed и точной замены всех ожидаемых извлечений индекса.
По каждому слову допускается только замена `d34c5d8e` на `d34c658e`
у всех прежних UBFX x14,x12 с младшим битом 12. Ширина поля с 12
увеличилась до 14, остальные слова обязаны совпасть.

| Шаблон | [Обычный release](data/geekbench-smp-t14-default-words.json) | [turbo-frame-pointer, dev](data/geekbench-smp-t14-frame-words.json) |
|---|---|---|
| scalar | 82, 97 | 82, 97 |
| sse | 87, 140 | 87, 138 |
| locked | 83, 101 | 83, 101 |
| branch | без изменений | без изменений |

Позиции считаются с нуля. Все шесть замен в каждой конфигурации
проверены. Это четыре набора Relaxed, без утверждения об остальных
шаблонах или всех путях TSO. Повтор в каждой копии

```sh
cargo test --offline --release -p od-machine --lib \
    turbo::tests::relaxed_turbo_words_match_two_way_baselines -- --exact --nocapture
cargo test --offline --features turbo-frame-pointer -p od-machine --lib \
    turbo::tests::relaxed_turbo_words_match_two_way_baselines -- --exact --nocapture
```

Сохранить stdout и stderr, проверить отдельно для каждой пары
`python3 "$L/audit-t14-words.py" "$I4_LOG" "$T14_LOG"`.
При проверке release запускался уже собранный cargo test --no-run
бинарник с тем же фильтром.

<a id="t14-flush"></a>

### Стоимость полного сброса и выборочная очистка TLB

В четырёх лабораторных копиях вызван реальный `flush_translations`
на синтетически заполненных таблицах одного движка Parallel. Более
ранний тест одного массива для выбора не применялся. У I4 и T14
весь массив очищается независимо от занятости. Измерены ещё два
варианта на T14 без изменения кода попадания в JIT.

* [Диапазон](data/geekbench-smp-t14-span14.patch) очищает записи
  между крайними индексами всех заполнений после предыдущего сброса.
* [Карта блоков](data/geekbench-smp-t14-bitmap14.patch) хранит бит
  на 32 записи (1 КиБ), всего 64 байта на массив. Отмеченный целиком
  фрагмент из 64 бит очищается одним заполнением. В остальных случаях
  очищаются отмеченные блоки. Дополнительная память на метки при
  четырёх контекстах 512 байт на vCPU.

В обоих случаях при публикации в fill и fill_fast охват расширяется,
при частичной инвалидации не сужается. Метаданные следуют за буферами
при смене контекста. При сбросе записей обработаны все четыре WTLB до
подтверждения отзыва. Остальная очистка выполняется по прежним правилам.
В направленной выборке release у диапазона 113 проверок успешно,
у карты 114, по 3 пропущено, включая отдельно вызываемый замер.
Sol подтвердил статически точки публикации, перенос и очистку.
Это проверка прототипов в копиях.

Каждый [запуск](data/geekbench-smp-t14-sweep-series.py.txt) фиксирует
хеши двух исполняемых файлов на всю серию, UID 501 и nice −5.
Две ABBA на столбец, в клетках медиана средних длительностей процесса
в микросекундах для первой и второй версий. После 8 разогревов измерено
128 вызовов на случай, 16 при занятости 7/8. Проверка наполнения при
первом разогреве, заполнение таблиц и проверка очистки вынесены за
таймер. Внутри есть цена измерения времени. Один и четыре контекста
содержат по 64 записи в каждом массиве чтения и записи и по одному
элементу lookup. В разреженном случае 64 записи распределены от
нулевого до последнего индекса по всей таблице, в остальных идут подряд.

| Сценарий | [I4 → T14](data/geekbench-smp-t14-sweep-12-14.json) | [T14 → диапазон](data/geekbench-smp-t14-sweep-14-span.json) | [T14 → карта](data/geekbench-smp-t14-sweep-14-bitmap.json) | [I4 → карта](data/geekbench-smp-t14-sweep-12-bitmap.json) |
|---|---:|---:|---:|---:|
| Пусто | 17,98 → 45,52 | 45,95 → 9,55 | 45,11 → 9,49 | 17,96 → 9,37 |
| Один контекст | 18,89 → 45,83 | 46,06 → 9,83 | 45,84 → 9,79 | 18,83 → 9,85 |
| Четыре контекста | 18,90 → 45,72 | 45,98 → 9,91 | 45,86 → 9,97 | 18,94 → 9,95 |
| Четыре разреженных | 22,47 → 46,12 | 46,23 → 46,27 | 46,16 → 17,53 | 22,20 → 17,63 |
| Четыре по 7/8 | 19,96 → 46,55 | 46,38 → 41,87 | 46,31 → 42,70 | 19,83 → 42,70 |

Простое увеличение таблиц отклонено. Диапазон сохранил дорогую
очистку при разбросанных индексах. Карта прошла отбор по всем случаям
с равным числом заполнений. В строке 7/8 для I4 всего 3 584 записи
на массив, для T14 и его вариантов 14 336. При такой занятости цена
сброса с картой выше исходной примерно вдвое. При одинаковой ёмкости
карта снизила её относительно T14 на 7,80%. Микротест не измеряет
частоту сброса в госте, цену отметок при заполнении и влияние на VM.
Для этого требуется отдельная проверка итогового варианта.

Повтор в копиях 12 (I4), 14 (T14), span и bitmap (T14 с соответствующим
патчем). Применить [стенд для исходных](data/geekbench-smp-t14-span14-baseline-bench.patch),
[для диапазона](data/geekbench-smp-t14-span14-bench.patch) или
[для карты](data/geekbench-smp-t14-bitmap14-bench.patch) и общий
[тест вывода слов](data/geekbench-smp-t14-words.patch). Исполняемые
файлы od-machine из `cargo test --release --offline -p od-machine --lib --no-run`
сохранить рядом со sweep-series.py под именами test-sweep12,
test-sweep14, test-sweepspan и test-sweepbitmap. Под nice −5
от UID 501 запускать `python3 "$L/sweep-series.py" A B` с парами
`12 14`, `14 span`, `14 bitmap` и `12 bitmap`.

Sol сверил все 32 журнала сбросов и четыре журнала машинных слов.
При проверке зафиксирован один неизменный хеш бинарника на вариант.

<a id="t14-long"></a>

### Длительный прогретый цикл и эффективность одного ядра

Увеличено только число повторов в [стенде D/T/S/P](#t14-core),
с 64 до 2 048. По 16 777 216 обновлений на процесс в прогретой фазе,
начальное заполнение и проверка суммы не изменены. Для повторения
взять исходники pages и onepage, в новых каталогах longpages и
longonepage заменить `#define ROUNDS 64UL` на `#define ROUNDS 2048UL`.
Собрать тем же [prepare.py](data/geekbench-smp-verification-prepare.py.txt).
Сохранить [long-scale-T14.py](data/geekbench-smp-t14-long-scale.py.txt)
и его копию long-scale-I4.py с заменой runner-T14 на runner-I4.
Запустить [t14-long.py](data/geekbench-smp-t14-long.py.txt) через
nice −5. Проверка по тому же порядку с номерами 470–477.
[Все 32 запуска](data/geekbench-smp-t14-long.json) прошли с UID 501,
nice −5, совпадением COM1, PASS и гостевым Shutdown.

| Режим | Первое заполнение I4 → T14, мс | Прогретый цикл I4 → T14, мс | До PASS I4 → T14, мс | CPU за VM, с |
|---|---:|---:|---:|---:|
| D | 75,60 → 75,58 | 2 250,57 → 71,11 | 2 332,25 → 152,69 | 3,971 → 1,841 |
| T | 81,67 → 81,22 | 2 535,13 → 84,17 | 2 622,84 → 169,64 | 4,497 → 2,099 |
| S | 130,21 → 135,64 | 2 791,03 → 80,37 | 2 933,72 → 224,08 | 6,286 → 3,702 |
| P | 746,87 → 702,59 | 3 148,99 → 223,61 | 3 852,98 → 957,88 | 17,311 → 6,183 |

У P время прогретой фазы по сериям снизилось на 92,89% и 93,10%,
вместе на 92,90%. Диапазоны 3 022,83–3 405,66 и 198,13–245,49 мс.
У D, T и S в обеих сериях снижение больше 96%, диапазоны не
пересекаются. Холодный P −5,93% в объединении с пересечением
диапазонов. Устойчивое улучшение первого заполнения не доказано.

При фиксированной работе на процесс эффективность ядра относительно
одного процесса в той же VM равна S/P, суммарное ускорение от четырёх
процессов равно 4 × S/P. На прогретом цикле I4 это 88,63% и 3,55×,
T14 даёт 35,94% и 1,44×. Относительно D на отдельной VM доля D/P
составляет 71,47% и 31,80% соответственно. Четыре процесса выполнили
прежний объём быстрее, но время одного процесса снизилось ещё сильнее.
Уменьшение относительной эффективности требует отдельной проверки
влияния объёма и размещения данных. Это обращение к одному слову
с шагом 4 КиБ на процессе, не усреднённый профиль Debian. Простой
T14 отклонён по стоимости очистки и остаётся лабораторной точкой.

Sol независимо подтвердил полные журналы всех 32 загрузок и отношения
пропускных способностей на длинной серии.

<a id="bm14-file"></a>

### BM14, увеличенные таблицы с выборочной очисткой блоков

[Изменение в лабораторной копии](data/geekbench-smp-bm14.patch) основано
на рабочем дереве с направленным тестом XMM. Изменены четыре файла Turbo.
В итоговом варианте размер блока 32 вынесен в константу, из неё
вычисляются размеры карты. Добавлена проверка кратности при компиляции.
Обновлены [шесть проверенных эталонов](#t14-words). Код JIT не менялся,
ширина поля UBFX вычисляется из TLB_BITS. Изменены только внутренние
кеши и их обслуживание. Нет проверок имени процесса, адреса приложения
или последовательности вызовов бенчмарка.

В обычной тестовой сборке прошли 490 Turbo tests, 15 пропущены.
Включены реальное заполнение чтения и записи через fill_fast с проверкой
двух видов сброса, медленный fill, отслеживание границ слов битовой
карты, коллизии, частичный отзыв, перестановка и вытеснение контекстов.
В turbo-frame-pointer прошли 7 проверок битовой карты, коллизий и слов
JIT. Статическое ревью Sol подтвердило инварианты. Для повтора в копии

```sh
cargo test --offline -p od-machine --lib turbo:: -- --test-threads=3
cargo test --offline -p od-machine --features turbo-frame-pointer --lib -- \
    --test-threads=2 relaxed_turbo_words_match_two_way_baselines tlb_bitmap enlarged_tlb frame_pointer
cargo build --offline --release -p od-runner --features s8-20-nvme-fixture
```

Release BM14 SHA-256
`c8f24ffa52a6620b9d0cda215292e8c6e59f472aef50304520b64647eb75cd35`.
Условия как в [первом сравнении](#t14-file), отдельная новая серия
с заменой T14 на BM14. [Восемь запусков](data/geekbench-smp-bm14-navigation.json)
и [проверка](data/geekbench-smp-bm14-audit.py.txt). Все 4 vCPU, UID 501,
nice −5. Полные LF в COM1, первая строка Navigation завершает наблюдение.

| Серия | I4, с | BM14, с | Медианы I4 → BM14, с | Изменение времени |
|---|---|---|---|---:|
| 1 | 91,332 и 84,877 | 66,032 и 65,367 | 88,105 → 65,699 | −25,43% |
| 2 | 95,275 и 87,412 | 70,508 и 71,117 | 91,344 → 70,813 | −22,48% |
| Обе | 84,877–95,275 | 65,367–71,117 | 89,372 → 68,270 | −23,61% |

Обе прямые пары каждой серии положительны. Диапазоны раздельны,
разница медиан больше каждого размаха отдельно и в объединении.
Порог File выполнен. Сравнение с предыдущей серией T14 не даёт
изолированной оценки цены отметок в fill.

[Снимки RSS](data/geekbench-smp-bm14-rss.jsonl) сняты
[наблюдателем](data/geekbench-smp-bm14-rss.py.txt) через 28,05–28,90 с
после времени последней записи File в журнал событий, пока до
Navigation оставался незавершённый интервал. По одной строке ps
на PID с проверкой UID и nice. Медиана I4 5 007,97 МиБ
(4 945,80–5 116,42), BM14 5 128,16 МиБ (4 991,16–5 303,61).
Разница 120,20 МиБ с пересечением диапазонов. Сравнение выполнено
при равном времени наблюдения, но при разном прогрессе гостя.
Это память всего процесса на момент опроса. Пиковый RSS и вклад
одних таблиц по этим точкам не определены. Сами массивы добавляют
12 МиБ на 4 vCPU, карты ещё 2 КиБ. При повторе наблюдения заменить
дату и нижнюю границу идентификаторов в скрипте. Для исходной серии

```sh
python3 "$L/audit-bm14.py" navigation 102100 102242 102401 102516 102651 102837 103000 103122
```

Sol проверил восемь исходных журналов и связь всех снимков RSS с
PID, хешами и интервалами этих запусков.

<a id="bm14-five"></a>

### Пять секций BM14 и один vCPU

[Четыре новых запуска](data/geekbench-smp-bm14-clang.json) с теми же
параметрами, что в [сравнении T14](#t14-clang), теперь I4 против BM14.
Медианы секунд между полными строками COM1 на четырёх vCPU

| Секция | I4 | BM14 | Время |
|---|---:|---:|---:|
| File Compression | 85,739 | 67,672 | −21,07% |
| Navigation | 45,874 | 43,202 | −5,83% |
| HTML5 Browser | 9,522 | 9,805 | +2,97% |
| PDF Renderer | 38,848 | 39,301 | +1,17% |
| Photo Library | 91,727 | 96,167 | +4,84% |
| **До появления Clang** | **271,710** | **256,146** | **−5,73%** |

Прямые пары 273,492 → 260,799 и 269,929 → 251,493 с.
Разница медиан 15,564 с больше обоих размахов, диапазоны раздельны.
В HTML5 и PDF интервалы пересекаются. У Photo обе пары медленнее,
на 5,62% и 4,06%. Диапазоны 91,636–91,818 и 95,548–96,785 с не
пересекаются. Это наблюдаемое замедление в данной серии, хотя медиана
в пределах заранее установленного допуска 5%. Его нужно проверить
повторно на рабочей сборке. Sol сверил все четыре исходных журнала
и подтвердил расчёт. Идентификаторы для проверки

```sh
python3 "$L/audit-bm14.py" clang 103301 103746 104217 104639
```

На одном vCPU [обычный порядок](data/geekbench-smp-bm14-default.json)
61,228 → 45,873 с (−25,08%) и [TSO](data/geekbench-smp-bm14-tso.json)
74,903 → 57,709 с (−22,96%). В обеих сериях File → Navigation
раздельные диапазоны, обе пары быстрее, обе медианы проходят допуск.
Условия [контроля режимов](#i4-modes), I4/BM14/BM14/I4 в каждом
режиме. [Проверка](data/geekbench-smp-bm14-single.py.txt)

```sh
python3 "$L/audit-bm14-single.py" default 105122 105232 105327 105423
python3 "$L/audit-bm14-single.py" tso 105534 105702 105810 105919
```

<a id="bm14-long"></a>

### BM14 на длинном цикле и перенос в рабочее дерево

Повтор [длинного цикла](#t14-long) для BM14. Заменить runner-T14
на runner-BM14 в long-scale-T14.py, сохранить как long-scale-BM14.py.
[Порядок запусков](data/geekbench-smp-bm14-long.py.txt) задаёт два
ABBA на каждый режим. Номера 480–487, команда проверки
`python3 "$L/core-i4.py" BM14 480`.
[Все 32 запуска](data/geekbench-smp-bm14-long.json) с UID 501, nice −5,
PASS и Shutdown. Медианы по четырём загрузкам на вариант и режим.

| Режим | Заполнение I4 → BM14, мс | Прогретый цикл I4 → BM14, мс | До PASS I4 → BM14, мс | CPU за VM, с |
|---|---:|---:|---:|---:|
| D | 75,58 → 75,59 | 2 228,43 → 69,58 | 2 310,73 → 150,28 | 3,941 → 1,756 |
| T | 83,13 → 80,82 | 2 543,12 → 79,95 | 2 632,39 → 168,38 | 4,514 → 2,020 |
| S | 132,52 → 132,58 | 2 867,32 → 76,40 | 3 007,79 → 216,81 | 6,203 → 3,379 |
| P | 735,74 → 748,10 | 3 030,13 → 214,22 | 3 771,95 → 977,37 | 16,984 → 5,803 |

На четырёх процессах время прогретой фазы снизилось на 92,93%.
Диапазоны 2 911,69–3 206,24 и 196,21–235,72 мс. Первое заполнение
заняло на 1,68% больше, диапазоны перекрываются. Все медианы в пределах
допуска регрессии 5%. На прогретой фазе S/P снизилось с 94,63% до
35,66%, а 4 × S/P с 3,79× до 1,43×. Одиночный процесс на четырёх
vCPU выиграл от кеша сильнее, чем четыре одновременных процесса.
Причина потери относительной эффективности остаётся открытой.
Эти цифры относятся к циклу с шагом 4 КиБ, измеряющему работу с памятью.

Sol независимо сверил журналы этих 32 и восьми одноядерных загрузок.
После переноса четыре изменённых файла Turbo побайтно совпали с
лабораторным BM14. Проверки рабочего дерева прошли, включая fmt,
workspace check all-targets offline, release od-runner с
`s8-20-nvme-fixture` и Turbo (490 прошли, 15 пропущено).
Graphify обновлён. SHA-256 рабочей сборки
`eee7203f4ae51adce3179843f16058a2eb7ab2171fb6bb9fd73d52e695ff184b`.

<a id="bm14-workspace"></a>

### Проверка рабочей сборки BM14 на пяти секциях

[Контрольный ABBA](data/geekbench-smp-bm14-workspace.json)
на тех же условиях, что и [лабораторная серия](#bm14-five).
4 vCPU parallel, UID 501, nice −5. На первом полном LF Clang
наблюдатель остановил каждый процесс, exit 143 ожидаем.
BMW обозначает рабочую сборку BM14. Для повторной проверки заменить
`BM14` на `BMW` и `bm14` на `bmw` в
[аудиторе](data/geekbench-smp-bm14-audit.py.txt) и вызвать
`python3 "$L/audit-bmw.py" clang 111403 111850 112312 112730`.

| Секция | I4, с | Рабочая BM14, с | Изменение времени |
|---|---:|---:|---:|
| File Compression | 86,590 | 67,703 | −21,81% |
| Navigation | 46,653 | 42,669 | −8,54% |
| HTML5 Browser | 9,514 | 9,457 | −0,60% |
| PDF Renderer | 39,367 | 38,316 | −2,67% |
| Photo Library | 94,595 | 90,042 | −4,81% |
| **До появления Clang** | **276,719** | **248,186** | **−10,31%** |

Обе пары быстрее, 275,820 → 251,055 и 277,617 → 245,318 с.
Разность медиан 28,532 с превышает оба размаха 1,797 и 5,737 с.
Все секции проходят допуск, диапазоны HTML5 пересекаются.
Рост времени Photo Library на 4,84% из лабораторной серии не повторился.
Знак изменения Photo различается между сериями, устойчивое ускорение
этой секции не установлено. Общее время и File Compression
снизились в обеих сериях. Решение оставить перенос BM14 опирается
на эти замеры, [File на одном vCPU](#bm14-five) и [длинные циклы](#bm14-long).
Сохраняются затраты памяти и риск при почти полном кеше. Первые
пять Single-Core секций не измеряют загрузку четырёх активных ядер.

Sol независимо сверил четыре исходных журнала и подтвердил пороги,
включая обе пары и все пять секций. SHA target/release/od-runner
на момент проверки совпал с BMW.

<a id="sse14-multi"></a>

### Проверка сбоя Multi Asset после BM14 и SSE14

14 декабря 2026, `173531`, [рабочий SSEW](GEEKBENCH_HDR_SLOW_2026-12-13.md#sse14-transfer)
на M3 Max. Четыре vCPU в экспериментальной конфигурации, 4 096 МиБ,
parallel, обычный квант 65 536. Все 16 Single и 8 Multi завершились
до первого полного LF Multi Object Detection. В COM1 нет segfault,
panic или ODBENCH-END. Первый следующий Running стал границей
`next_running`, валидный префикс 32 245 байт. Наблюдатель отправил
SIGTERM (−15), обёртка вернула 143. Гостевого shutdown и итогового
score нет. В stderr только предупреждение об экспериментальном режиме
3–4 vCPU. Native PID 22380, UID 501, nice −5, SHA-256 до и после
`d6aef8e11e4d581f72b7ac149be6d7a306883d0bc79067485b956ccdc4b43632`.
Сверены [гостевые входы](data/geekbench-horizon-phase-guest-sha.txt).
До старта на хосте fseventsd занимал 90,1% одного ядра.

```sh
sudo -n nice -n -5 su senya -c 'env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya OD_SECTION_RUNNER=/private/tmp/od-iret-1214/runner-SSEW python3 tools/bench/debian_bench.py --runner tools/bench/multicore_asset_runner.py --vcpus 4 --mode geekbench --budget 6000000000000 --com1-live --page-fault-signature 410fb64610a8010f85f9feffff'
```

[Результаты по всем секциям и потокам](data/geekbench-smp-sse14-173531.json).
Один трёхсекундный sample на секцию, начало через 5 с после локального
наблюдения полной строки. [Наблюдатель и анализатор](#ограниченный-контроль-fix-171659)
прежние. [Аудитор](data/geekbench-smp-sse14-audit.py.txt) заново проверяет
границы, SHA исходных выборок и обоих ps, нумерацию и суммы по четырём
потокам. Подстановка имени image для классификации сделана в памяти.
Все 24 снимка попали целиком внутрь своих секций.

У системного Python и Python наблюдателя разные начала отсчёта
monotonic. [Измеритель смещения](data/geekbench-smp-sse14-clock.py.txt)
запущен перед VM с SHA runner и последним ID каталога до старта.
Нижнюю границу даёт время до последней проверки отсутствия журнала
событий, верхнюю — время сразу после чтения первой полной записи.
Из обоих вычтена метка launch. Ширина интервала 15,070 мс.
Для каждого sample проверены обе крайние поправки, а также SHA
префиксов до и после. В `171659` такой привязки не было.
Повторная проверка сохранённых данных из корня проекта

```sh
python3 "$L/sse-multi-audit.py" work/debian-bench/runs/20261214-173531-firmware-geekbench-4vcpu d6aef8e11e4d581f72b7ac149be6d7a306883d0bc79067485b956ccdc4b43632 --out "$L/replay-173531.json"
```

| Multi-Core | До следующего LF секции, с | mutexwait | semaphore_wait |
|---|---:|---:|---:|
| File Compression | 50,476 | 5,7% | 10,0% |
| Navigation | 19,042 | 5,1% | 7,3% |
| HTML5 Browser | 22,785 | 8,2% | 26,0% |
| PDF Renderer | 76,894 | 9,8% | 28,3% |
| Photo Library | 158,727 | 12,1% | 10,7% |
| Clang | 204,771 | 3,1% | 3,7% |
| Text Processing | 57,858 | 2,2% | 55,4% |
| Asset Compression | 202,981 | 0,7% | 1,0% |

Проценты отражают доли наблюдений стеков четырёх vCPU без повторного
счёта вложенных вызовов. Они не измеряют долю потерянного CPU.
В Multi Text 4 619 из 8 656 наблюдений — ожидание внутри
`SharedState::sleep`. В Multi PDF 1 910 из 8 968 относятся к
ожиданию на барьере, ещё 588 к `acquire_exclusive`. В Photo Library
417 из 8 824 приходятся на mutexwait внутри `publish_parallel_deadline`.
В Asset 94,3% наблюдений без именованного листа стека. По этому
профилю нельзя идентифицировать конкретную гостевую инструкцию.

У [прежней сборки](#ограниченный-контроль-fix-171659) и SSEW полная
секция Single HDR заняла соответственно 4 756,117 и 986,999 с.
Время от первого Single File до заголовка Multi — 15 056,990 и
10 975,339 с, первых восьми Multi до Object Detection — 901,799 и
793,535 с. Сравнение двух одиночных запусков разных версий, с разным
фоном и с диагностикой, не изолирует вклад SSE. Для этого служит
[отдельное сравнение HDR на одном vCPU](GEEKBENCH_HDR_SLOW_2026-12-13.md#sse14-hdr).

Multi Asset и Single Navigation прошли без воспроизведения
[ISSUE-861](../KNOWN_ISSUES.md#issue-861). Гипотеза о влиянии
сохранения XMM на старое падение остаётся непроверенной. Диагностический
фильтр f9 относится к Multi Asset, сигнатура f8 отдельная. Отсутствие
снимка при внешней остановке не доказывает отсутствия #PF.

Sol подтвердил исходные журналы запуска и 24 выборки. Минимальные
запасы до границ при крайних значениях смещения часов около 4,953 с
от начала и 1,592 с до конца. Ошибки проверки временных границ и
причин остановки исправлены до итогового аудита.

<a id="bm14-sizes"></a>

### Объём на процесс при фиксированном числе обновлений

Завершён отложенный контроль BM14. Использован прежний лабораторный
runner-BM14 с SHA-256
`c8f24ffa52a6620b9d0cda215292e8c6e59f472aef50304520b64647eb75cd35`,
без изменений SSE. В [режимах D/T/S/P](#scale-after-wakeup)
выполняется 16 777 216 прибавлений единицы к одному слову на странице
4 КиБ на каждый процесс. У процессов разные анонимные отображения.
Количество страниц × число обходов составляет 512 × 32 768,
2 048 × 8 192 или 8 192 × 2 048. В фазу повторов включена финальная
сверка суммы на всех страницах. В результате число самих обновлений
фиксировано, число проверочных чтений и итераций внешнего цикла разное.

[48 загрузок](data/geekbench-smp-bm14-sizes.json), по четыре на ячейку.
Чередовались и размеры, и порядок режимов. UID 501 и nice −5, все
завершились PASS и Shutdown. Медианы в мс до последнего процесса,
границы фаз по наблюдению COM1 на хосте с паузой 2 мс между опросами.
Для коротких интервалов отдельные миллисекунды ненадёжны.

| На процесс | Фаза | D, один vCPU | T, один vCPU TSO | S, один из четырёх | P, четыре из четырёх |
|---|---|---:|---:|---:|---:|
| 2 МиБ | Заполнение | 4,22 | 6,06 | 11,23 | 53,19 |
| 8 МиБ | Заполнение | 18,16 | 22,24 | 45,09 | 179,90 |
| 32 МиБ | Заполнение | 73,02 | 79,58 | 139,82 | 686,90 |
| 2 МиБ | Повторы | 75,56 | 38,75 | 37,82 | 93,89 |
| 8 МиБ | Повторы | 73,08 | 38,93 | 42,96 | 221,13 |
| 32 МиБ | Повторы | 69,49 | 86,69 | 78,17 | 256,90 |

При 2, 8 и 32 МиБ на процесс эффективность прогретого ядра S/P
составила 40,28%, 19,43% и 30,43%. Суммарная пропускная способность
четырёх процессов относительно одного в той же VM — 1,61×, 0,78× и
1,22×. Худший случай наблюдается на 8 МиБ на процесс. При переходе
с 2 на 8 МиБ диапазон P меняется с 88,39–99,93 на 208,53–229,63 мс.
В этом случае в каждой из четырёх загрузок все четыре процесса
закончили позже 189 мс от общего старта. Эффект затрагивает всю группу.

На 32 МиБ диапазон P 204,79–271,33 мс пересекается с диапазоном на
8 МиБ. Отношение S/P выросло главным образом из-за замедления S.
В [другой серии 32 МиБ](#bm14-long) получено 35,66%, в этой 30,43%.
Время T меньше D на двух малых объёмах, но больше на 32 МиБ.
Приравнивать разность T и D к чистой стоимости барьеров нельзя.
Изменились также суммарный объём, размещение страниц, число разных
трансляций и нагрузка на кеши хоста. Прямой причины по этому опыту
установить нельзя.

Для воспроизведения использовать [длинные исходники](#t14-long).
Под рабочим каталогом working-set-bm14 создать шесть подкаталогов
guest-PAGES-N для трёх размеров и N=1 либо 4. Сохранить в каждом
соответствующий init.c с указанными PAGES и ROUNDS,
[prepare.py](data/geekbench-smp-verification-prepare.py.txt) и выполнить
его из корня. В working-set-bm14 сохранить [run.py](data/geekbench-smp-bm14-sizes-run.py.txt)
и [audit.py](data/geekbench-smp-bm14-sizes-audit.py.txt), runner-BM14
на уровень выше. Запуск run.py через nice −5, затем audit.py.
Счётчик CPU дочерних процессов включает загрузку VM и ps.

Sol независимо сверил 48 журналов, шесть гостевых исходников и медианы
12 групп. Время повторов T относительно D изменилось на −48,71%,
−46,73% и +24,75% по возрастанию объёма, тогда как время всей VM
с загрузкой и Shutdown выросло на 12,87%, 12,58% и 15,15%.
Ускорение малого цикла не распространяется на полную загрузку.
Прогоны выполнены с 2 048 МиБ RAM и бюджетом 20 млрд, S и P с
квантом 65 536. Образы дисков в независимом аудите не перечитывались.

<a id="bg16-multi"></a>

### Multi Object Detection после BG16

15 декабря 2026, 00:28:14 UTC. Рабочий [BGW](GEEKBENCH_BACKGROUND_PACKED_2026-12-14.md#перенос-и-проверки)
на M3 Max, macOS 26.7.1, 4 vCPU, 4 096 МиБ, parallel, обычный квант
65 536. Режим 3–4 vCPU экспериментальный, в stderr только предупреждение
о нём. Проверены [гостевые входы](data/geekbench-horizon-phase-guest-sha.txt),
совпадение release runner и его копии, PID 61430, UID 501, nice −5,
SHA до и после. Перед стартом fseventsd занимал 87,1% ядра.

Все 16 Single и 9 Multi достигли следующей границы. Первое полное
сообщение Running Background Blur после заголовка Multi завершило
запуск. В наблюдаемых 32 273 байтах COM1 нет признаков segfault, panic
или ODBENCH-END. Ожидаемая остановка по next_running, SIGTERM от
наблюдателя, native −15, обёртка 143. Полного завершения гостя нет.
[ISSUE-861](../KNOWN_ISSUES.md#issue-861) остаётся открытой. Сигнатура
f9 относится к прежнему падению в Multi Asset Compression. Отсутствие
повтора не объясняет тот сбой.

[Результаты по всем секциям и четырём потокам](data/geekbench-smp-bg16-002814.json).
По сравнению с [173531](#sse14-multi) граница отодвинута на одну секцию.
Для воспроизведения в `/private/tmp/od-iret-1214` сохранить
[обёртку](data/geekbench-smp-bg16-runner.py.txt) как исполняемую
`bg-multi-runner.py`, [наблюдатель](data/geekbench-smp-bg16-watch.py.txt)
как `bg-multi-watch.py`, [аудитор](data/geekbench-smp-bg16-audit.py.txt)
как `bg-multi-audit.py` и копию release как `runner-BGW`.
Перед VM запустить [измеритель смещения часов](data/geekbench-smp-sse14-clock.py.txt)
с SHA-256 runner и последним именем каталога runs. Получив каталог и PID,
запустить наблюдатель в том же интерпретаторе с аргументами
`RUN_DIR --pid PID --runner /private/tmp/od-iret-1214/runner-BGW --runner-sha256 SHA`.

```sh
sudo -n nice -n -5 su senya -c 'env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya OD_SECTION_RUNNER=/private/tmp/od-iret-1214/runner-BGW python3 tools/bench/debian_bench.py --runner /private/tmp/od-iret-1214/bg-multi-runner.py --vcpus 4 --mode geekbench --budget 6000000000000 --com1-live --page-fault-signature 410fb64610a8010f85f9feffff'
L=/private/tmp/od-iret-1214
python3 "$L/bg-multi-audit.py" work/debian-bench/runs/20261215-002814-firmware-geekbench-4vcpu 5c58022a7b6151919479760888dfaf5a3c0bd9a9741b18f4e51b673ff4463e25 --out "$L/replay-002814.json"
```

Все 25 трёхсекундных выборок сняты после задержки 5 с, отсутствующих нет.
Интервал возможного смещения часов имеет ширину 15,125 мс. На обеих
его границах выборки полностью внутри соответствующих секций.
В таблице длительности между полными строками и доли наблюдений
стеков всех четырёх vCPU без повторного учёта вложенных вызовов.

| Multi-Core | До следующей секции, с | mutexwait | semaphore_wait |
|---|---:|---:|---:|
| File Compression | 51,024 | 6,1% | 9,7% |
| Navigation | 19,294 | 5,2% | 9,9% |
| HTML5 Browser | 23,561 | 10,8% | 27,4% |
| PDF Renderer | 80,493 | 12,8% | 24,4% |
| Photo Library | 165,564 | 13,7% | 10,0% |
| Clang | 207,285 | 3,6% | 4,0% |
| Text Processing | 57,420 | 2,7% | 55,7% |
| Asset Compression | 171,039 | 1,7% | 3,1% |
| Object Detection | 414,074 | 11,1% | 13,2% |

В Multi Object Detection 977 из 8 788 наблюдений относятся к
mutexwait, из них 317 с ближайшим именованным кадром
`Worker::publish_parallel_deadline`. Из 1 163 наблюдений semaphore_wait
502 относятся к `SharedState::barrier`, 385 к `SharedState::sleep` и
254 к `SharedState::acquire_exclusive`. Для разбора использован
[анализатор](data/geekbench-smp-analyze-vcpu-sample.py.txt) с заменой
имени образа в памяти по правилу [173531](#sse14-multi). Узкая выборка
в начале секции не показывает потерю времени за все 414 с. Интервалы
Single и Multi имеют разный объём работы, их отношение не является
эффективностью ядра.

Сумма интервалов Single от File до заголовка Multi 8 783,178 с,
включая 2 343,502 с в Background Blur. Первые восемь Multi до Object
Detection заняли 775,681 с. В 173531 это были 10 975,339, 3 374 и
793,535 с соответственно. Это два одиночных диагностических запуска.
Для оценки эффекта BG16 использована только
[отдельная серия ABBA на одном vCPU](GEEKBENCH_BACKGROUND_PACKED_2026-12-14.md#серия-abba-в-debian).

Sol независимо проверил журналы запуска, повторил аудит и сверил
все 25 выборок с исходными sample и ps. Минимальные запасы по крайним
оценкам смещения составили 4,960 с от начала и 1,790 с до конца
соответствующей секции. Замечаний к границам нет. При повторном
аудите SHA rootfs взят из предварительной проверки.

<a id="mblur-multi"></a>

### Multi Background Blur после BG16

15 декабря 2026, 04:05:52 UTC, тот же стенд и release BGW, что при
[002814](#bg16-multi). PID 77124, UID 501, nice −5, перед стартом
fseventsd занимал 97,7% одного ядра. Проверены SHA входов и runner.
За 10 587,348 с прошли 16 Single и 10 Multi. На первой полной строке
Multi Horizon Detection обёртка остановила процесс, native −15, exit 143,
`next_running`, `final_valid=True`. В stderr только предупреждение об
экспериментальном режиме 4 vCPU. Признаков segfault или panic в COM1 нет.
[ISSUE-861](../KNOWN_ISSUES.md#issue-861) открыта. Естественное завершение
гостя и последующие секции здесь не проверялись.

[Основные выборки](data/geekbench-smp-mblur-040552.json) через 5 с
после наблюдения строки и [дополнительные](data/geekbench-smp-mblur-late-040552.json)
через 30, 120 и 300 с. По обеим границам смещения часов (ширина 25,708 мс)
26 основных и 11 дополнительных трёхсекундных выборок целиком внутри
своих секций. Для четырёх пропусков доказано окончание секции до срока
выборки. Время записи самого пропуска неизвестно. В таблице пары долей
mutexwait / semaphore_wait в процентах от всех наблюдений четырёх vCPU
с учётом только остатка каждого кадра после вычитания дочерних ветвей.
Прочерк означает, что секция уже кончилась. Пустые поля вне плана.

| Multi-Core | До следующей строки, с | +5 с | +30 с | +120 с | +300 с |
|---|---:|---:|---:|---:|---:|
| File Compression | 50,840 | 5,2 / 8,9 | | | |
| Navigation | 19,062 | 4,2 / 10,9 | | | |
| HTML5 Browser | 22,464 | 7,9 / 25,2 | | | |
| PDF Renderer | 78,609 | 9,4 / 30,1 | 5,6 / 41,8 | — | — |
| Photo Library | 160,050 | 12,0 / 15,5 | 14,7 / 10,3 | 15,2 / 8,6 | — |
| Clang | 206,084 | 3,2 / 4,2 | | | |
| Text Processing | 57,257 | 2,2 / 55,2 | | | |
| Asset Compression | 170,237 | 1,3 / 3,0 | 1,8 / 4,0 | 0,8 / 2,0 | — |
| Object Detection | 411,381 | 10,0 / 12,4 | 14,2 / 10,0 | 14,1 / 12,4 | 0,0 / 75,0 |
| Background Blur | 656,148 | 0,3 / 1,0 | 0,4 / 0,8 | 0,3 / 0,9 | 0,5 / 3,9 |

В Object Detection на +300 с все 6 882 из 9 176 наблюдений
semaphore_wait относятся к `SharedState::sleep`. В Background Blur
94,1–97,9% всех наблюдений заканчиваются в анонимном коде. Эти
снимки не определяют конкретные инструкции или суммарное время ожидания.
Single Background Blur занял 2 322,005 с. Объём работы Single и Multi
различается, эффективность ядра по отношению этих времён не определялась.

Для mutexwait с ближайшим кадром VM `Worker::publish_parallel_deadline`
проверены адреса возврата в sample. В этом runner `otool -tvV -p`
для символа с суффиксом `25publish_parallel_deadline` из `nm` показывает
вызовы pthread_mutex_lock на +56 для sh.irq и +336 для PairState LAPIC.
Учитываются только кадры с единственным смещением +60 или +340
соответственно. Для сравнения в 002814 на +5 с в Object Detection
получено 264 и 53. В 040552 распределение следующее.

| Секция | +5 с, IRQ / LAPIC | +30 с | +120 с | +300 с |
|---|---:|---:|---:|---:|
| Photo Library | 338 / 45 | 435 / 64 | 479 / 40 | — |
| Object Detection | 284 / 39 | 451 / 50 | 425 / 55 | 0 / 0 |
| Background Blur | 11 / 1 | 13 / 1 | 6 / 1 | 11 / 3 |

Sol независимо воспроизвёл оба JSON из исходных журналов, проверил
все 37 выборок, пропуски и смещения вызовов в том же бинарном файле.
Минимальный запас от начала секции 4,949 с, до конца 1,499 с.
SHA rootfs при ревью взят из предварительной проверки. Кадры показывают
места ожидания в вызывающем потоке. Владелец мьютекса и длительность
удержания по ним неизвестны.

Кандидат для отдельного опыта по [ISSUE-868](../KNOWN_ISSUES.md#issue-868)
связан с повторным вызовом PIT. Если цепочка IRQ только делегирует
запрос срока тому же PIT, можно проверить устранение повторного опроса
под sh.irq. Нужна гарантия состава цепочки, сохранение catch-up и
отдельная проверка xHCI и пользовательских источников. Код IRQ здесь
не менялся. Выигрыш от этой гипотезы ещё не измерен.

Воспроизведение по [002814](#bg16-multi) со следующими файлами в том
же каталоге, без суффикса .txt и префикса geekbench-smp-.
[Обёртка](data/geekbench-smp-mblur-runner.py.txt) должна быть исполняемой.
После запуска [первого наблюдателя](data/geekbench-smp-mblur-watch.py.txt)
и появления fullwatch-events.jsonl запустить [второй](data/geekbench-smp-mblur-late.py.txt)
с теми же аргументами. Оба используют /opt/homebrew/bin/python3, как
и измеритель смещения. После остановки запустить [основную](data/geekbench-smp-mblur-audit.py.txt)
и [дополнительную](data/geekbench-smp-mblur-late-audit.py.txt) проверки.

```sh
sudo -n nice -n -5 su senya -c 'env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya OD_SECTION_RUNNER=/private/tmp/od-iret-1214/runner-BGW python3 tools/bench/debian_bench.py --runner /private/tmp/od-iret-1214/mblur-runner.py --vcpus 4 --mode geekbench --budget 6000000000000 --com1-live --page-fault-signature 410fb64610a8010f85f9feffff'
L=/private/tmp/od-iret-1214
D=work/debian-bench/runs/20261215-040552-firmware-geekbench-4vcpu
SHA=5c58022a7b6151919479760888dfaf5a3c0bd9a9741b18f4e51b673ff4463e25
python3 "$L/mblur-audit.py" "$D" "$SHA" --out "$L/replay-040552.json"
python3 "$L/mblur-late-audit.py" "$D" "$SHA" --out "$L/replay-late-040552.json"
```

<a id="mhz-multi"></a>

### Multi Horizon Detection на ORW

15 декабря 2026, 10:35:58 UTC, на том же стенде, что и
[040552](#mblur-multi), с рабочим release после [переноса OR18](GEEKBENCH_OBJECT_REMOVER_SSE_FPSR_2026-12-13.md#or18-vm).
Проверены входные SHA, соответствие runner-ORW рабочей сборке, PID 89841,
UID 501, nice −5. Перед запуском fseventsd занимал 94,5% одного ядра.
Предел 6 трлн инструкций, обычный квант 65 536, 4 vCPU, 4 ГиБ, parallel,
фильтр f9. За 10 448,451 с пройдены 16 Single и 11 Multi.
Обёртка остановила VM при первой полной строке Multi Object Remover.
Причина next_running, final_valid, native −15, exit 143. В stderr
только предупреждение об экспериментальном режиме. Падения в COM1 нет,
[ISSUE-861](../KNOWN_ISSUES.md#issue-861) открыта.

[Все 27 профилей и интервалы](data/geekbench-smp-mhz-103558.json).
Задержка до выборки 5 с от локального наблюдения, длительность sample
3 с. Ширина интервала смещения часов 12,604 мс, на обеих границах все
выборки в пределах своих секций. Для сравнения с предыдущим запуском
взят только ранний снимок в каждой секции.

| Multi-Core | Длительность, с | mutexwait | semaphore_wait |
|---|---:|---:|---:|
| File Compression | 50,286 | 6,0% | 9,0% |
| Navigation | 18,244 | 5,3% | 6,0% |
| HTML5 Browser | 22,295 | 7,8% | 26,4% |
| PDF Renderer | 74,782 | 10,1% | 29,7% |
| Photo Library | 158,023 | 12,7% | 10,7% |
| Clang | 205,622 | 3,4% | 4,1% |
| Text Processing | 56,947 | 2,5% | 55,5% |
| Asset Compression | 162,682 | 1,2% | 3,4% |
| Object Detection | 404,505 | 10,6% | 13,2% |
| Background Blur | 654,387 | 0,6% | 1,1% |
| Horizon Detection | 124,874 | 0,6% | 44,5% |

В Horizon на vCPU 0–3 приходится по 2 206 наблюдений стека. В каждой
группе соответственно 1 994, 2, 3 и 1 925 наблюдений semaphore_wait.
Из 3 924 таких наблюдений 3 916 с ближайшим кадром SharedState::sleep.
Из 8 824 наблюдений 1 178 заканчиваются в step_configured_with_profile_mode,
882 в run_cpl0_set_loop_impl и 82 в sse_fp_misc_from_narrow. Применён
[тот же анализатор](data/geekbench-smp-analyze-vcpu-sample.py.txt)
с нормализацией runner-ORW. Это остатки после вычитания дочерних ветвей.
Одна выборка не определяет причину сна, ведущую гостевую инструкцию
или эффективность на ядро. Длительность Single Object Remover составила
1 100,080 с. Сравнение скорости OR18 опирается на ABBA в отдельной VM.

Воспроизведение по [040552](#mblur-multi) с именами
[mhz-runner.py](data/geekbench-smp-mhz-runner.py.txt),
[mhz-watch.py](data/geekbench-smp-mhz-watch.py.txt),
[mhz-audit.py](data/geekbench-smp-mhz-audit.py.txt) и runner-ORW.
Дополнительный наблюдатель поздних точек в этом запуске не используется.

```sh
sudo -n nice -n -5 su senya -c 'env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya OD_SECTION_RUNNER=/private/tmp/od-iret-1214/runner-ORW python3 tools/bench/debian_bench.py --runner /private/tmp/od-iret-1214/mhz-runner.py --vcpus 4 --mode geekbench --budget 6000000000000 --com1-live --page-fault-signature 410fb64610a8010f85f9feffff'
python3 /private/tmp/od-iret-1214/mhz-audit.py work/debian-bench/runs/20261215-103558-firmware-geekbench-4vcpu 469b44769163461aa5a13864910dd17de72a933159af0ca5ecec6a3578eae35d --out /private/tmp/od-iret-1214/replay-103558.json
```

Sol воспроизвёл аудит из исходных данных. Для всех 27 выборок минимальные
запасы до границ 4,950 с от начала и 2,091 с до конца. SHA rootfs при
ревью взят из проверки перед запуском. Анализатор com1_lf_interval.py
в этом запуске не используется. Зафиксированный в предварительной проверке
SHA относится к версии до изменения в 299e56a.

<a id="mor-multi"></a>

### Multi Object Remover на ORW и воспроизведение следующих этапов

Условия как в [103558](#mhz-multi), без изменения рабочего runner-ORW.
Для запуска следующей секции используется [подготовка трёх скриптов](data/geekbench-smp-prefix-next.py.txt)
из проверенных mhz-*.py. Сохранить файл как prefix-next.py в лабораторном
каталоге. Каждому запуску предшествует проверка входов и отсутствия
конкурирующих VM и сборок. Запускать отдельные VM последовательно после
проверки предыдущей. Каждый вариант ограничен первой полной строкой
следующей секции. Создание скриптов проверяет три исходных SHA и не
перезаписывает имеющиеся файлы. В командах использовать выбранное имя
вместо mor и новый каталог запуска. Аргументы [измерителя часов](data/geekbench-smp-sse14-clock.py.txt)
и наблюдателя те же, что в 103558. Для наблюдателя и измерителя
использовать один интерпретатор /opt/homebrew/bin/python3.

```sh
L=/private/tmp/od-iret-1214
python3 "$L/prefix-next.py" mor
sudo -n nice -n -5 su senya -c 'env -i PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/Users/senya OD_SECTION_RUNNER=/private/tmp/od-iret-1214/runner-ORW python3 tools/bench/debian_bench.py --runner /private/tmp/od-iret-1214/mor-runner.py --vcpus 4 --mode geekbench --budget 6000000000000 --com1-live --page-fault-signature 410fb64610a8010f85f9feffff'
python3 "$L/mor-audit.py" work/debian-bench/runs/20261215-133616-firmware-geekbench-4vcpu 469b44769163461aa5a13864910dd17de72a933159af0ca5ecec6a3578eae35d --out "$L/replay-133616.json"
```

[133616](data/geekbench-smp-mor-133616.json) от 15 декабря 2026,
PID 86535, UID 501, nice −5. Перед стартом fseventsd занимал 83,4%
ядра. За 11 000,823 с пройдены 16 Single и 12 Multi. Остановка на
Multi HDR, next_running, final_valid, native −15, обёртка 143.
Только предупреждение о 4 vCPU в stderr. Видимого падения нет.
Все 28 выборок внутри секций на обеих границах смещения часов
с шириной интервала 22,502 мс.

Multi Object Remover занял 468,292554750 с. Через 5 с в выборке из
9 004 наблюдений 11 mutexwait, 4 501 semaphore_wait, из них 4 460 с
ближайшим кадром SharedState::sleep. На vCPU 0–3 пришлось соответственно
1 624, 1 219, 1 638 и 20 наблюдений semaphore_wait из 2 251 на каждый
поток. Доля анонимных окончаний стека 26,8%. Это трёхсекундное окно
в начале секции. Нагрузка позднее могла измениться. В этом запуске
отдельного сравнения OR18 с BG16 нет.

Sol независимо сверил 28 профилей с исходными данными и подтвердил
остановку. Минимальный запас от начала и до конца секций составил
4,970 и 1,690 с соответственно. SHA rootfs при ревью взят из проверки
перед запуском.

<a id="mhdr-multi"></a>

### Multi HDR на ORW

[164137](data/geekbench-smp-mhdr-164137.json) от 15 декабря 2026,
PID 79276, UID 501, nice −5. Порядок [133616](#mor-multi) с именем
mhdr. Перед стартом fseventsd занимал 84,0% ядра. За 11 144,071 с
пройдены 16 Single и 13 Multi. Все 29 выборок внутри секций, ширина
интервала смещения 15,094 мс. На первой полной строке Multi Photo Filter
остановка next_running, final_valid, native −15, обёртка 143. В stderr
только предупреждение о 4 vCPU. Видимого падения нет.

Multi HDR занял 316,784271959 с. В раннем профиле 8 484 наблюдения.
На semaphore_wait пришлось 22 (0,26%), на mutexwait — 281 (3,31%),
из них 209 с ближайшим кадром quantum_loop. Анонимные окончания стека
составили 3 487 (41,1%). В step_configured_with_profile_mode завершились
1 162 наблюдения, в run_cpl0_set_loop_impl — 911. В раннем Single HDR
того же запуска на semaphore_wait пришлось 6 842 из 9 124, на
step_configured_with_profile_mode — 369. Наблюдения охватывают четыре
потока в обеих секциях. Разный объём работы и разная активность
потоков исключают оценку масштабирования по этим долям. Для локализации
причин выхода в интерпретатор нужен профиль гостевых операций.

Sol независимо воспроизвёл результат по исходным журналам. Для 29 выборок
минимальные запасы от начала и до конца составили 4,952 и 1,551 с.
При ревью SHA rootfs взят из проверки перед запуском.

<a id="mpf-multi"></a>

### Multi Photo Filter на ORW

[194914](data/geekbench-smp-mpf-194914.json) от 15 декабря 2026 года,
PID 73123, UID 501, nice −5. Порядок [133616](#mor-multi) с именем mpf.
Перед запуском fseventsd занимал 85,4% ядра. За 11 508,346 с пройдены
16 Single и 14 Multi. Остановка на первой полной строке Multi Ray Tracer,
next_running, final_valid, native −15, обёртка 143. В stderr только
предупреждение о 4 vCPU. В ходе запуска прервалась внешняя сессия
ожидания. Процессы runner, обёртки и наблюдателя продолжали работу.
Повторного старта не было. Все 30 выборок внутри своих секций при
обеих оценках смещения, ширина интервала 11,414 мс.

Multi Photo Filter занял 246,214811292 с. В ранней выборке из 8 688
наблюдений 8 293 (95,45%) завершаются в анонимном коде, 56 относятся
к mutexwait, 135 к semaphore_wait. Из последних 98 приходятся на barrier
и 37 на acquire_exclusive. В Single Photo Filter на тех же четырёх
потоках 6 768 из 9 088 наблюдений относятся к ожиданию в SharedState::sleep.
Эти снимки не определяют стоимость отдельных инструкций или ускорение
на ядро. Видимое падение не воспроизвелось.

Sol независимо сверил 30 профилей и 60 снимков ps с исходными
журналами. Минимальные запасы до границ 4,964 с от начала и 1,664 с
до конца. В Multi Photo Filter все четыре потока до выборки показывали
100% в ps, после неё 93,7–95,3%. SHA rootfs при ревью взят из проверки
перед запуском.

<a id="mrt-multi"></a>

### Multi Ray Tracer на ORW

[230259](data/geekbench-smp-mrt-230259.json) от 15 декабря 2026 UTC,
PID 77393, UID 501, nice −5. Порядок [133616](#mor-multi) с именем mrt.
Перед запуском fseventsd занимал 86,0% ядра, также наблюдался процесс
Python на 100% ядра. За 11 953,200 с пройдены 16 Single и 15 Multi.
Остановка на первой полной строке Multi Structure from Motion,
next_running, final_valid, native −15, обёртка 143. В stderr только
предупреждение о 4 vCPU. Проверена 31 выборка. Все окна внутри секций при обеих
оценках смещения, ширина интервала 15,176 мс. Видимого падения нет.

От Multi Ray Tracer до следующей строки прошло 229,055777625 с.
В начале Multi Ray Tracer 6 586 из 9 060 наблюдений относятся к
semaphore_wait (72,7%). Из них 6 564 с ближайшим кадром SharedState::sleep.
На vCPU 0, 1, 2 и 3 соответственно 2 202, 12, 2 187 и 2 185 ожиданий
из 2 265 наблюдений на поток. Из 1 417 анонимных окончаний стека
1 413 пришлись на vCPU 1. В ранней выборке Single Ray Tracer 6 619
из 9 116 наблюдений отнесены к semaphore_wait. Это короткие окна
после старта. Для оценки остальной части секции нужны более поздние пробы.

Sol независимо проверил 31 выборку, 62 снимка ps и границы COM1.
[Следующий проход](GEEKBENCH_SMP_FINAL_2026-12-16.md)
показал смену фазы в Ray Tracer. К +30 с заняты все четыре vCPU,
а основное наблюдаемое ожидание связано с опросом ACPI PM.
