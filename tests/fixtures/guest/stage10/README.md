# Эталоны дисплея этапа 10

Происхождение: файлы созданы собственным генератором [tools/build/display_pattern.py](../../../../tools/build/display_pattern.py) без внешних изображений и без скриншотов ОС. Размер первых двух — 12 288 байт, третьего — 19 200 байт.

## Формат

- Raw, без заголовка: 4 байта на пиксель, строки сверху вниз, без паддинга; stride = width × 4.
- Порядок байтов пикселя в памяти: `B, G, R, X`; `X` всегда `0x00`.
- Все числа целые; вычисления в формулах ниже выполняются без округления с плавающей точкой.

## Формулы узоров

Обозначения: `x` ∈ [0, width), `y` ∈ [0, height), `s` — seed (0…2³²−1). Значения `R, G, B` ∈ [0, 255].

- `gradient`: `R = (x·256 // width) XOR (s & 0xFF)`; `G = (y·256 // height) XOR ((s >> 8) & 0xFF)`; `B = ((x + y) & 0xFF) XOR ((s >> 16) & 0xFF)`.
- `bars`: `i = (x·8 // width + s) mod 8`; цвет `i` берётся из таблицы (R,G,B): 0 белый FFFFFF, 1 жёлтый FFFF00, 2 голубой 00FFFF, 3 зелёный 00FF00, 4 пурпурный FF00FF, 5 красный FF0000, 6 синий 0000FF, 7 чёрный 000000.
- `checker`: ячейки 8×8 пикселей; если `((x // 8) + (y // 8)) & 1 == 0`, то чёрный 000000; иначе `(0xFF XOR (s & 0xFF), 0xFF XOR ((s >> 8) & 0xFF), 0xFF XOR ((s >> 16) & 0xFF))`.

Гостевой probe (S10-08) реализует те же формулы; при расхождении эталон считается правильным, а probe — ошибочным, пока не доказано обратное.

## Файлы

| Файл | Команда генерации | SHA-256 |
|---|---|---|
| `bars_64x48_seed0.raw` | `python3 tools/build/display_pattern.py --width 64 --height 48 --pattern bars --seed 0 --output tests/fixtures/guest/stage10/bars_64x48_seed0.raw` | `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2` |
| `checker_64x48_seed0x204080.raw` | `python3 tools/build/display_pattern.py --width 64 --height 48 --pattern checker --seed 0x204080 --output tests/fixtures/guest/stage10/checker_64x48_seed0x204080.raw` | `12779eb36b1949960129604b0f81f19cc8ec5c58d70c43240b3f744c0884d529` |
| `checker_80x60_seed0x204080.raw` | `python3 tools/build/display_pattern.py --width 80 --height 60 --pattern checker --seed 0x204080 --output tests/fixtures/guest/stage10/checker_80x60_seed0x204080.raw` | `9d7970a72f5c37a0c4035d948b307dacd0b09763717aff81658bec7b0d0eccdb` |

Проверка: `python3 -m unittest tools/build/test_display_pattern.py` сравнивает эти хеши с повторной генерацией.

## Гостевой probe дисплея (S10-08)

Образ собственного гостевого кода, который сам программирует режим, рисует `bars` 64 × 48, seed 0, и выполняет `HLT`. Он собран генератором [tools/build/build_stage10_display_probe.py](../../../../tools/build/build_stage10_display_probe.py) вручную (без внешнего ассемблера) и лежит в контейнере `ODFWIMG1` платы firmware с обрезанными хвостовыми нулями (288 байт; загрузчик дополняет нулями до 4 МиБ, CRC32 в заголовке посчитан по полному образу). Гость считает узор по формуле `bars` выше без деления (счётчик 8 на пиксель и индекс бара по модулю 8); результат совпадает с `bars_64x48_seed0.raw` байт в байт.

| Файл | Команда генерации | SHA-256 |
|---|---|---|
| `display_probe_bars_64x48_seed0.img` | `python3 tools/build/build_stage10_display_probe.py --pattern bars --width 64 --height 48 --seed 0 --output-dir tests/fixtures/guest/stage10` | `4ebe326b92f544575cc2d3ffbe0874c91ef6e8c37ae8070dcda86f03a2cb6a4a` |
| `display_probe_bars_64x48_seed0.json` | та же команда | манифест: хеш кадра, размеры, число инструкций (`expected_retired` = 25 983), STATUS гостя (`0x1` после `MODE_COMMIT`, `0x3` после doorbell) |

Проверки: `python3 -m unittest tools/build/test_build_stage10_display_probe.py` (повторная генерация совпадает с файлами); `cargo test -p od-machine --offline --lib stage10_display_probe` (загрузчик на плате firmware сравнивает хеш кадра из `read_frame_into` и `expected_retired` с манифестом); `od-runner display-probe --image tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0.img --frame-out FILE`.

### Opt-in двухэкранный probe S10-15

Опция `--second-screen` создаёт отдельный гостевой образ. Он сохраняет прежний bars-путь screen 0, затем сам пишет регистры screen 1 (`80×60`, формат BGRX8888), записывает seeded checker в framebuffer `0xF4000000`, подаёт doorbell и останавливается через `HLT`. Второй кадр не заполняется host loader-ом. Таблица bars остаётся по прежнему адресу; гостевой код переходит через её диапазон к screen-1 коду.

| Файл | Команда генерации | Проверяемые кадры |
|---|---|---|
| `display_probe_bars_64x48_seed0_two_screen.img/.json` | `python3 tools/build/build_stage10_display_probe.py --pattern bars --width 64 --height 48 --seed 0 --second-screen --output-dir tests/fixtures/guest/stage10` | screen 0: bars 64×48 `a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2`; screen 1: checker 80×60 `9d7970a72f5c37a0c4035d948b307dacd0b09763717aff81658bec7b0d0eccdb` |

Loader-тест запускает образ на двухэкранной firmware board, проверяет обе активные mode/generation записи и сравнивает оба скопированных framebuffer побайтно со своими raw fixtures. Это headless guest-MMIO evidence; тест не запускает AppKit окна, драйвер ОС или гостевую ОС.

Сравнение кадра с эталоном: `python3 tests/system/display_compare.py EXPECTED ACTUAL --width 64 --height 48 [--tolerance N]`.

## Графический клиент x86-64 без ОС (стенд S10B)

Файлы `graphics_probe.bin` и `graphics_probe.json` получены из
[собственного генератора](../../../../tools/build/build_stage10_graphics_probe.py).
Он использует сборщик инструкций и меток из S10-08. Для отдельной
[карты стенда](../../../../docs/specs/VIRTUAL_BOARD.md#изолированный-стенд-s10b)
нужна плоская программа при `RIP = 0x9000`, CPL0, DF = 0. Заголовка
`ODFWIMG1` у неё нет. В поставляемый образ firmware она не входит.

```sh
python3 -B tools/build/build_stage10_graphics_probe.py --output-dir tests/fixtures/guest/stage10
python3 -B -m unittest tools/build/test_build_stage10_graphics_probe.py
```

Длина `graphics_probe.bin` составляет 7596 байт, SHA-256
`099fd823cc635f9626ecba16c0a9f886ccd98b37ed35ed7e059865c33331622e`.

В `R8D` передаётся номер сцены (A = 1, B = 2), в `R9D` цвет RGBA8
с младшим байтом R. Для B испытательная среда отдельно размещает
вершины и программы VS/PS в RAM. Длину каждой программы в байтах
клиент получает из второго слова заголовка, умножая его на четыре.

Клиент устанавливает режим 800×600 BGRX8888 и управляет
[очередью](../../../../protocols/guest/GRAPHICS_PROTOCOL_V1.md).
До OPEN он сохраняет ненулевую эпоху очереди в `R12D`. Это значение
действует до остановки программы. Повторный запуск после RESET читает
уже новую эпоху. Перед публикацией программа вычисляет следующее
поколение дисплея в `R13D` (младшее слово) и `R14D` (старшее).
Перенос учитывается, переполнение 64 бит останавливает программу.
После публикации обе части поколения должны совпасть с расчётом.

До ACK успешного PRESENT он выполняет `REP MOVSD` для 480 000 слов,
снова проверяет состояние устройств и сигнализирует о готовности
кадра. В конце он удаляет ресурсы. Для успеха требуется `HLT` с
`EAX = 0`. Ненулевой код указывает на причину остановки по манифесту.
Подробности проверки описаны в [методике](../../../../docs/testing/DISPLAY.md#s10b-lab).

<a id="s10b-guest-recovery"></a>
## Восстановление графической очереди после потери устройства

Той же командой генератора получены `graphics_recovery.bin` и
`graphics_recovery.json`. Размер программы 1881 байт, SHA-256
`5357c709ca76a370a9c10cfa28b8e978ec0cf906049c2a43afaa9dee46f49d21`.
Карта памяти и RIP остаются прежними. Тест загружает эту программу
между запусками клиента A или B на той же машине.
В R8D передаётся состояние слота на момент потери устройства.

| R8D | Слот до потери | Ожидаемый результат после потери |
|---|---|---|
| 0 | EMPTY | Нет завершения для подтверждения |
| 1 | PENDING | DONE с DEVICE_LOST |
| 2 | DONE | Сохранён успешный PRESENT |

Клиент проверяет состояние очереди, подтверждает результат при наличии
и запрашивает RESET. Код HLT в EAX равен 0 только после проверки OFF
в новой эпохе. Для отказов ожидания в манифесте указаны
коды `0x563` при исчерпании 4096 опросов, `0x564` при DISABLED и `0x565`
для неожиданного состояния. Программу запускают только тесты
восстановления без ОС. Для профилей VMHost по-прежнему используется
`graphics_probe.bin`.
