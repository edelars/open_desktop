# Background Blur: VEX.256 VBROADCASTSS из памяти (2026-12-12)

Ограниченный профиль [позднего Background](GEEKBENCH_BACKGROUND_DIAGNOSTIC_2026-12-12.md#профиль-позднего-окна) выделил четыре RIP с `no-template VexCross`, декодированным как `Broadcastss` 256 бит из памяти. Добавлен общий Turbo-путь только для этой формы: после SSE/VEX/XCR0 gates и вычисления адреса выполняется unaligned `load_mem(4)`; только после успешной загрузки значение размножается в восемь 32-битных дорожек обеих половин YMM. Используются существующие memory helper, XMM home и YMM state. Register/128-bit и сегментные формы этим срезом не расширены. Неподдержка одной FS+VEX последовательности общим шагом отдельно зарегистрирована как [ISSUE-865](../KNOWN_ISSUES.md#issue-865--открыта-fs-перед-vex-vbroadcastss-не-исполняется-2026-12-12).

## Замер

Apple M3 Max, macOS 26.7.1 arm64, Debian, 1 vCPU, RAM 4096 MiB, NVMe write cache, release `s8-20-nvme-fixture`; runner пользователя senya с nice −5. Нет profile, sample и PC map. Общий бюджет 1 165 700 000 000 инструкций; [монитор](../../tools/bench/background_lf_runner.py) ограничивает Object 600 с, Background 180 с и весь запуск 2400 с, останавливает при следующем маркере. Все три завершились по бюджету с exit 5, `completed=false`, до Horizon. Полный Geekbench и полная Background не запускались.

| Порядок | Вариант | Background LF → бюджет, с | Весь префикс до бюджета, с | Max RSS, байт |
|---|---|---:|---:|---:|
| 1 | baseline | 70.700012292 | 1223.733 | 4 743 970 816 |
| 2 | candidate | 46.563945625 | 1200.579 | 4 744 658 944 |
| 3 | candidate | 46.309875666 | 1200.478 | 4 744 986 624 |

Один baseline и два candidate-наблюдения дают снижение ограниченного интервала на 34.139% и 34.498% относительно одного baseline, медиана candidate — 46.436910646 с (−34.318%). Это не две независимые пары. В начале baseline и ранее в префиксе второго candidate CodexBar кратковременно занимал около одного ядра; при проверке у Background он не нагружал CPU. `fseventsd` в измерениях занимал примерно 83–89% одного ядра в проверенных точках; тепловое состояние не контролировалось. Различия RSS малы для этих наблюдений, вывод об общей экономии памяти не делается.

Начало — завершённый LF строки `Running Background Blur`, конец — событие бюджетной остановки producer после возврата run loop. Во всех трёх: offset 31389, marker retired 1 162 022 968 322, final retired 1 165 699 998 825, разность 3 677 030 503. Все 465 пар (offset LF, retired), COM1 и итоговый JSON после нормализации путей run directory совпадают. Это наблюдаемое состояние, не полный хеш CPU и RAM. Интервал не охватывает всю Background, другие участки или SMP; префиксные числа включают другие секции и не являются отдельным результатом Geekbench.

[Сырые сводные данные и воспроизведение](data/geekbench-background-broadcastss-20261212.txt) включают run IDs, SHA runner и трасс, условия и проверку provenance. Manifests [baseline](data/geekbench-background-broadcastss-baseline-sources.sha256) и [candidate](data/geekbench-background-broadcastss-candidate-sources.sha256) содержат по 942 исходных Rust/Cargo файла и отличаются только `jit.rs`: candidate добавляет enum, homed admission, распознавание и emission формы. Candidate восстановлен побайтно после baseline build, manifest сверен после сборки. Manifests фиксируют исходники, но не доказывают криптографически процесс компиляции.

## Корректность и проверки

Семь направленных дифференциальных тестов сравнивают с общим шагом: реальные четыре кодировки/SIB, низкие и высокие назначения, произвольные биты включая NaN, денормал и −0, CPL0/CPL3, Relaxed/TSO, две загрузки на прогретом TLB, dirty-home producer/consumer, budget и native retirement. Проверены unaligned и пересекающая страницу загрузки, m32 в последних четырёх байтах страницы с unmapped следующей страницей без overread, fault при +0xffd с точными RIP/CR2 и неизменными половинами назначения, noncanonical, supervisor, MMIO и gates CR0.TS/EM, CR4.OSFXSR/OSXSAVE и XCR0.SSE/YMM. Проверенные register/128-bit формы исполняются общим шагом; FS-пример возвращает `Unsupported` (ISSUE-865). Проверки: 7 directed passed; `turbo::` 446 passed, 9 ignored; `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline`, `python3 tools/check_layout.py`, `git diff --check`, 10 mock-сценариев LF watcher и `graphify update .` прошли. Workspace check выводит предупреждения компилятора. Независимое Sol/high ревью кода, данных и документа принято без замечаний.
