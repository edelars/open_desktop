# S7-32 M1d core: частичная веха (2026-12-02)

## Реализованная граница

Windows firmware board N=2 может использовать `boot-firmware --cpu-loop unified
--guest windows --vcpus 2 --parallel`: каждый vCPU исполняется на отдельном
потоке, Turbo использует порядок `Tso`. Общий Windows quantum сохраняет
индивидуальные CPUID/APIC/CR8 и наблюдения vCPU. Запись IA32_TSC применяется
к offset соответствующего vCPU под замком владельца часов после успешного
начисления retired и device time. Консервативная граница RDTSC по-прежнему
завершает quantum. Параллельный путь явно отказывает для неподдерживаемых
xHCI, NIC, COM2, console hooks, CR0 log и периодического journal; в runner
также отвергаются несовместимые режимы и диагностика.

Естественное завершение по бюджету или AllIdle возвращает управление только
после join всех потоков; после этого runner читает диагностический JSON через
эксклюзивную плату. Это не поддельный `StopProof`: снимку `VmSnapshot::take_parallel`
во время исполнения по-прежнему нужны `stop_all` и действующее доказательство
остановки. `halted_ns` по vCPU в параллельном отчёте обозначен как недоступный,
а не выдан за ноль.

D10 добавляет spin перед park с предварительным значением 50 мкс. Это значение
не выбрано по измерениям. Тест проверяет окно пробуждения 50 000 раз; удаление
только заключительного перечитывания флага само по себе не воспроизводит
потерю пробуждения, поскольку `unpark` сохраняет токен до `park`. Такая мутация
не является доказанным runtime witness. Ядро D9 добавляет отдельные
`ParallelTimeDomain` и `ParallelTimeRun`, зеркало времени и deadline hint; оно
проверено изолированно и ещё не подключено к исполнению Turbo.

## Проверки


Все команды запущены на текущем интегрированном дереве с `-j 2`, offline и
одним тестовым потоком. Это функциональные проверки, а не бенчмарки.

- `cargo test -j 2 -p od-machine --offline --lib windows_parallel_ -- --test-threads=1`: 2/2 PASS. Активная синтетическая фикстура проверяет запуск AP, сумму 200 от LOCK ADD, по три Fixed IPI в каждом направлении, HLT и join; второй тест читает состояние после естественного завершения.
- `cargo test -j 2 -p od-machine --offline --lib parallel_tsc_write_is_ -- --test-threads=1`: 2/2 PASS. Запись учитывает retired и device time; при ошибке второго начисления остаётся ожидающей, а offset не меняется.
- `cargo test -j 2 -p od-machine --offline --lib clock_owner::tests -- --test-threads=1`: 17/17 PASS, включая отдельное ядро D9.
- `cargo test -j 2 -p od-runner --offline --test firmware_boot_cli windows_smp_cli_reports_two_cpus_and_validates_parallel -- --test-threads=1`: 1/1 PASS; допустимый 2p отличается от 2i по доступности `halted_ns`; неподходящие аргументы отклонены.
- `cargo fmt --all -- --check`: PASS.
- `cargo check -j 2 --workspace --all-targets --offline`: PASS.
- `cargo test --release -j 2 -p od-machine --offline --lib wake_up_at_spin_park_boundary_many_rounds -- --ignored --test-threads=1`: 1/1 PASS, 50 000 раундов.

Независимое ревью Sol приняло ограниченный вертикальный срез; повторное
узкое ревью различающего 2i/2p CLI-assertion также завершилось ACCEPT.

## Непроверенное и продолжение

Это не подтверждение загрузки реальной Windows в 2p: W48-2p, выполнение AP в
CPL3, достижение Setup, устройства из M1d-6 и критерии §13.3 не проверены.
D9 ещё требует подключения к Turbo, публикации deadline и межпоточных проверок;
D11 не реализован. Долгие 1000-повторные Windows-фикстуры и сравнительные
измерения 1v/2i/2p, подбор spin и QoS не выполнялись. W120-2p с ожидаемой
длительностью более 8 часов пользователь разрешил пропустить; это не PASS.
Нет утверждения об ускорении. [ISSUE-742](../KNOWN_ISSUES.md#issue-742)
остаётся открытой.
