# Object Detection: ограниченная карта JIT-блоков (2026-12-11)

## Наблюдение

В диагностическом run `20261211-201622-firmware-geekbench-1vcpu` на [прежнем стенде](GEEKBENCH_ASSET_DIVSS_2026-12-11.md) обычный пользователь исполнял runner с nice −5, 1 vCPU, Turbo profile и включённой картой JIT. На 60.088-й секунде после COM1 `Running Object Detection` запрошена четырёхсекундная host `sample`; вызов с запуском и обработкой занял 4.177 с, оболочка сохранила хеш/границы часов. Runner завершился по бюджету 900 млрд с 899 999 998 944 retired и exit 5; последний COM1 маркер — Object Detection. Это не полная секция и не замер ускорения.

Коррелятор сопоставил 2 837 из 3 065 отсчётов главного потока одному опубликованному блоку host `[0x10e7daa90, 0x10e7db464)`, guest `[0x56249d6777d0, 0x56249d677839)`, User/Relaxed, физическая страница `0x1066c0`, generation 46, seq 6 735 830. Ещё 25 отсчётов пришлись на блок с началом guest `0x56249d6777b7` и тем же концом: его пролог включает начало того же цикла. Эти числа относятся к одному короткому окну. JIT-блок включает пролог, последовательность инструкций и возможные выходы; сопоставление не назначает стоимость отдельной гостевой инструкции или конкретного пути памяти.

При ранее определённом load bias `0x56249d200000`, сохранённом ELF `work/debian-bench/geekbench/geekbench_x86_64` с SHA-256 `b5e4ca20ed954cd8fc88a9225c74e3fc30ff5fca16aba2447d73af406123e6fa` этому диапазону соответствует `.text` VMA `[0x4777d0, 0x477839)`, в символе `ml::cpu::gemmNT_lowp_naive`. Локальный `objdump -d --start-address=0x4777d0 --stop-address=0x477839 <ELF>` показывает цикл с четырьмя загрузками MOVD, распаковками, PSRAW/PSRAD, PMULLW, PADDD и ветвлением обратно на `0x4777d0`. Предыдущий вход `0x4777b7` добавляет MOVD/PXOR/XOR/NOP перед тем же телом цикла. Соответствие ELF и load bias следует перепроверять для другого процесса или образа.

Первая попытка `20261211-195632` с 860 млрд не годится для атрибуции: footer карты записан примерно через 44 мс после начала вызова sample и раньше его завершения; коррелятор отказал. Точный момент исчерпания бюджета из этой отметки не определяется. Повтор увеличил бюджет, оставив stop на Background Blur и cap 180 с внутри Object.

## Диагностический контракт

`OD_TURBO_PC_MAP_OUT=<путь>` действует только при `--turbo-profile`: ограниченное кольцо на 200 000 событий записывает host полуоткрытый диапазон точных машинных слов, guest entry/end, physical page, mode/order, номер engine, поколение и последовательность, wall и относительное monotonic время. При сбросе arena фиксируется отдельное событие; адреса могут быть повторно использованы. Вывод на бюджетной остановке — `<путь>.<pid>.<engine>.map`. Заголовок содержит версию, PID, arena/stub границы, OS/архитектуру, supplied runner/source SHA и счётчик вытеснения, footer отмечает конец истории. Эти хеши передаёт вызывающая оболочка, а не вычисляет движок. В этом run вытеснено 6 539 348 событий; при отсутствии нужной сохранённой записи адрес считается unknown. Прямые патчи связей не меняют block-level границы, но блок не является картой по инструкциям.

[Монитор](data/geekbench-object-pcmap-monitor.py) сохраняет sample, SHA-256, PID, время запуска runner и wall/monotonic anchors. [Коррелятор](../../tools/bench/turbo_pc_map.py) требует тот же процесс и runner hash, проверяет sample digest/время, последовательность/поколения, footer и согласованность часов. Вокруг окна принят консервативный запас 100 мс: reset или перекрывающая публикация дают ambiguous; stubs, padding, потерянные записи и адреса вне arena — unknown. Разница wall и monotonic больше 50 мс отвергает данные. Отдельный PC может отсутствовать в top-of-stack отчёте. История действительна только внутри одного процесса и до footer; адреса из другого запуска сопоставлять нельзя.

Исходные локальные данные: `work/debian-bench/runs/20261211-201622-firmware-geekbench-1vcpu/` — `section-observation.txt`, COM1, `object-pc-sample.txt`, `object-pc-bounds.json`, `turbo-pc.33165.0.map`, `object-pc-attribution.txt`, `stderr.txt` и `summary.json`. Runner SHA-256 `a9cdc7172ed88055d695f68072e461e4eed0300a859509501dd829d21001934c`. SHA-256 манифеста 935 исходных Rust/Cargo файлов `work/debian-bench/turbo-pc-source-manifest.txt` — `02b4b30db7c0d273ec27c57ac8639c8a84d9ba2fad65257205d91eca943af5e2`; он включает `pc_map.rs` и текущее содержимое tracked исходников. Журнал и большие данные остаются в `work/`.

Направленные проверки: сериализация/reset/ring, normal/single/crossing публикации, off/on сравнение CPU/RAM/MMIO/retired и машинных слов, а также тесты коррелятора на границы, повторное использование, усечение, сбой часов и identity прошли; независимое Sol/high ревью producer/reader принято. Это диагностика, а не новая оптимизация VM.

## Выборочная детализация диапазонов генерации

В отдельном диагностическом run `20261211-205027-firmware-geekbench-1vcpu` включён дополнительный `OD_TURBO_PC_DETAIL_RIP=56249d6777d0` для того же гостевого entry; 1 vCPU, nice −5, бюджет 900 млрд, фактически 899 999 998 944 retired, exit 5, последний маркер — Object. Запрошенная четырёхсекундная sample началась примерно через 60 с Object; elapsed вызова 4.239 с включает запуск и обработку. Блок, sample и обе карты принадлежат одному процессу PID 52204. Runner SHA `c4489ed5d0fe21e65ce26ae21bf5d15219a95c3adb7295a72f6747126ed25e86`, SHA манифеста текущих исходников `bb97b04a766f7ac44fd8df20c343543bcf6e6baebd38323cbe5053cd6432804a` (`work/debian-bench/turbo-pc-detail-source-manifest.txt`). Это профиль, не замер скорости; накладные расходы instrumentation отдельно не количественно определены.

Для указанного entry журнал сохраняет не более 64 снимков post-fixup host words, seq/generation/base и диапазоны, выданные emitter для каждой guest инструкции; счётчик вытеснения обязателен. Общие пролог и отложенные хвосты не относятся к последней инструкции. Direct-link site может быть переписан после снимка: такой word помечен mutable и не выдаётся за актуальный opcode. [Коррелятор детализации](../../tools/bench/turbo_pc_detail.py) принимает только stable block из основной карты и точно совпадающий seq/generation/base/RIP/конец/сессию и хеши; он проверяет порядок и границы guest RIP, размеры и непересечение областей, неизвестные области оставляет shared/unknown. Даже валидная область — **область генерации**, она может включать flush предыдущих homes и не является точкой retirement гостевой инструкции.

Из отсчётов top-of-stack коррелятор отнёс 3 006 к областям генерации, 23 оставил shared/tail, 29 — unknown-detail; всего в main-thread call graph 3 367 отсчётов. Крупнейшие owners по областям: guest `0x56249d6777ff` (PSRAW) 492, `0x56249d677811` (PADDD) 388, `0x56249d677804` (PMULLW) 278, `0x56249d67782c` (PADDD) 272. Повторяющееся host слово `0xf94056b0` суммарно встретилось в 1 424 отсчётах по разным областям; host assembler подтверждает `ldr x16, [x21, #0xa8]`, а `CTX_XMM = 168`. В различных местах оно может быть частью SSE gate, ensure или flush; точная причинная стоимость и выигрыш от какой-либо правки этими отсчётами не доказаны.

Для повтора подготовить release runner с `s8-20-nvme-fixture`, запустить следующую команду от обычного пользователя с проверенным nice −5; источник SHA задаётся как хеш заранее сохранённого манифеста:

```sh
OD_SECTION_RUNNER=/absolute/path/od-runner \
OD_TURBO_PC_DETAIL_RIP=56249d6777d0 \
OD_TURBO_PC_MAP_SOURCE_SHA256=<manifest-sha256> \
python3 tools/bench/debian_bench.py --runner docs/reports/data/geekbench-object-pcdetail-monitor.py \
  --vcpus 1 --mode geekbench --budget 900000000000 --com1-live --turbo-profile
```

Затем передать map, `.map.detail`, sample и bounds в `python3 tools/bench/turbo_pc_detail.py` именно в таком порядке. Гостевой PIE address повторно проверять: selector не переносится на иное размещение ELF автоматически.

Локальные данные в `work/debian-bench/runs/20261211-205027-firmware-geekbench-1vcpu/`: `object-pc-sample.txt`, `object-pc-bounds.json` (включая SHA sample/map/detail), `turbo-pc.52204.0.map`, `.map.detail`, `object-pc-detail-attribution.txt`, COM1 и summary. [Монитор](data/geekbench-object-pcdetail-monitor.py) проверяет nice, останавливает при следующем маркере или через 180 с внутри Object и фиксирует идентичность файлов. Тесты детализации включают границы и пустые области, reset/reuse, неверный RIP/сессию, mutable direct-link patch и off/on сравнение гостевого состояния/памяти/MMIO/retired и сгенерированных слов. Независимое Sol/high ревью producer/reader принято.
