# Asset Compression: регистровый DIVSS в Turbo (2026-12-11)

## Ограниченный замер

На [прежнем стенде и условиях](GEEKBENCH_ASSET_DIVPS_2026-12-11.md) сравнивался интервал от наблюдения COM1 `Running Asset Compression` до исчерпания общего бюджета 700 млрд инструкций. Это не полная секция Asset и не результат Geekbench. Все запуски: 1 vCPU, 4096 MiB, release `s8-20-nvme-fixture`, обычный пользователь, runner nice −5, без profiler и sample. Опрос COM1 каждые 100 мс, внешний предел внутри Asset — семь минут. Во всех шести случаях последний маркер — Asset, retired 699 999 999 060, exit 5 означает исчерпание бюджета, `completed=false` ожидаем. Порядок: до/после, после/до, до/после.

| Пара | DIVPS до, с | DIVPS + DIVSS после, с |
|---|---:|---:|
| 1 | 250.230 | 235.137 |
| 2 | 249.961 | 234.913 |
| 3 | 251.553 | 239.508 |
| Медиана | 250.230 | 235.137 |

Медиана ограниченного интервала уменьшилась на 6.03%; третий candidate медленнее первых на 4.4–4.6 с по неустановленной причине, все данные сохранены. Max RSS 4 741 447 680–4 744 708 096 байт. Полная длительность Asset, последующие секции и SMP не измерены. [Точные значения и локальные run IDs](data/geekbench-asset-divss-20261211.txt).

Повторить можно [монитором и командой предыдущего среза](GEEKBENCH_ASSET_DIVPS_2026-12-11.md#ограниченный-замер), подставив `OD_SECTION_RUNNER` с абсолютным путём соответствующего бинарника и отключив профилирование; монитор проверяет nice и наблюдает COM1, внешний контроллер должен ограничить пребывание в Asset семью минутами. SHA-256 фактического release runner до: `188f36093054256c9fef6b924824121ee2872a89becc1dc45f7b8ad571f9387f`, после: `42cb1e50cd12403821173701167ff4368c77fedac95556ca49fb96e22dbd2f9b`. `summary.runner.sha256` — хеш wrapper `a7a0ec2f44c4a8dc2d1a0e112e6bedf0c8442c6c37192a561d225a9bd6c1973f`, `profile=debug` — эвристика пути wrapper, не профиль release runner. Пробный запуск `20261211-162335` исключён: сборка без feature второго NVMe остановилась сразу с ошибкой аргументов, нагрузка не начиналась.

## Профиль и реализация

У принятого DIVPS две накопительные точки `--turbo-profile` на 650 и 700 млрд показали в их разности внутри Asset +24 436 416 `no-template DivssRegister` и +34 587 226 общих шагов. После DIVSS точки с теми же бюджетами также завершились внутри Asset при nice −5: общие шаги +10 155 274, на 24 431 952 меньше. DIVSS отсутствует в опубликованном top-40; это не позволяет точно вычислить долю его отказов. Host profile delta 214.60 → 200.66 с — диагностическая разность отдельных накопительных снимков, не чистый замер скорости. Profile IDs и бюджеты — в файле данных.

Только `DivssRegister` подключён к существующему `FpArith(Div, Scalar32)` и ARM64 scalar FDIV. Гейт нормальных конечных входов проверяет младший элемент обоих операндов; старшие 96 бит не участвуют и сохраняются. Специальные входы и недопустимый MXCSR уходят в общий шаг до изменения гостевого состояния. Существующий FP tail восстанавливает host FPCR/FPSR и откатывает XMM/MXCSR при исключительных статусах, включая overflow/underflow после FDIV. Memory, DIVSD и AVX не расширялись.

При directed тесте обнаружен латентный дефект scalar `fdiv_s` encoder: установленный бит шаблона мог изменить Rm. Исправлена база на `0x1e201800`, слова для Rm=0, 1 и 17 проверены; прежний единственный production caller RCP/RSQRT использовал Rm=2 и не менялся. Подтверждённой прежней ошибки гостевого исполнения нет. Подробности — [ISSUE-864](../KNOWN_ISSUES.md#issue-864--решена-латентный-неверный-номер-rm-в-scalar-fdiv-encoder).

Дифференциальные тесты проверяют реальные байты DIVSS, CPL0/3 × Relaxed/TSO, четыре режима округления, сохранение sticky flags и установку PE, special low32 и special high96, alias и high registers, dirty-home, rollback после overflow/underflow, FTZ/DAZ, шесть масок, и сохранение host FPCR/FPSR. Тесты DIVPS, S2b/RCP/RSQRT и encoder прошли. Независимое Sol/high ревью архитектуры и кода не выявило дефектов.

Проверки прошли: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline`, `cargo test -p od-jit --lib --offline enc_simd`, directed DIVSS и DIVPS, `cargo test -p od-machine --lib --offline sse_s2b_forms_match_the_general_step`, `cargo test -p od-machine --lib --offline -- turbo::` (429 passed, 9 ignored), `python3 tools/check_layout.py`, `git diff --check`. Workspace check выводит существующие предупреждения компилятора. `graphify update .` завершён после изменений кода.
