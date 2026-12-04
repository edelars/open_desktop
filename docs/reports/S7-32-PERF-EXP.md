# S7-32: ускорения ветки `perf-exp` (2026-12-04)

Ветка `perf-exp` (от `f2811a1`) ускоряет turbo, физическую память, NVMe и
драйвер NVMe прошивки. Поведение гостя сохраняется. Ниже перечислены
изменения, замеры, тесты и открытые вопросы. Замеры выполнил координатор
ветки до подготовки к ревью. Числа взяты из его сводки, сырые выводы лежат
во временном каталоге сессии, и их там могут удалить. При подготовке
ветки к ревью новых серий замеров не было. Были только функциональные
прогоны K3200 и W20 (раздел «Проверки»).

## Изменения

| № | Изменение | Где | Контракт |
|---|---|---|---|
| 1 | Связывание блоков одной кодовой страницы прямыми ветвями | `turbo/mod.rs` (`chain_sites`, `chain_pending`, `patch_link`, `link_sites`, `resolve_links`), `turbo/jit.rs` (`Ctx::block_page/chain/links`) | [MACHINE_CONTRACT](../specs/MACHINE_CONTRACT.md#ускорения-turbo-ветки-perf-exp-2026-12-04) |
| 2 | Подсказка декодирования `PhysicalMemory::locate_index` | `physical_memory.rs` (`decode_hint`) | там же |
| 3 | Точечное удаление записей write-TLB по обратному индексу | `turbo/mod.rs` (`wtlb_pages`, `WritePages`, `evict_write_frame`, `note_write_page`) | там же |
| 4 | Тени верхних таблиц страниц (только `Interleaved`) | `turbo/mod.rs` (`upper_shadow`, `shadow_upper`, `upper_write_keeps_translations`), `page_walk.rs` (`ENTRY_IGNORED`) | там же |
| 5 | Inline-проба первого пути lookup на сайтах перехода (косвенные переходы и прямые на другую страницу) | `turbo/jit.rs` (`lookup_jump`) | там же |
| 6 | Короткая форма сдвигов `r32/r64` на CL с мёртвыми флагами | `turbo/jit.rs` (`shift_by_cl_wide`, `defined_dead`) | там же |
| 7 | Кеш трансляции устройств MMIO (только `Interleaved`) | `turbo/mod.rs` (`mtlb`, `fill_mmio`, `mmio_cached`) | там же |
| 8 | NVMe: передача без чтения PRP list для одной-двух страниц, буфер потока | `nvme/queues.rs` (`prp_direct`, `read_from_host_into`), `nvme/io.rs` (`with_transfer`) | [NVME_DEVICE](../specs/NVME_DEVICE.md#6-очереди-команды-и-completion) |
| 9 | `RamStorage::copy_in/copy_out` по 8 байт | `ram_storage.rs` | — |
| 10 | Драйвер NVMe прошивки: до 128 KiB на команду, PRP list, `MDTS` | `firmware/uefi/src/nvme/driver.rs`, `nvme/queue.rs`, `block/block_io.rs` | [UEFI_PROFILE](../specs/UEFI_PROFILE.md#хранилище) |

## Замеры

Хост — машина координатора (Apple Silicon, macOS). Приоритет −5:
`sudo -n nice -n -5 sudo -n -u "$USER" …`. Стороны сравнения
чередовались. Release-сборка runner: `python3 tools/bench/linux_boot_perf.py build --runner-only`.

| Сценарий | До | После | Примечание |
|---|---:|---:|---|
| Linux K3200 (пункты 1–6) | 3,335 с | 2,892 с | +15,3 % |
| Windows W20 (пункты 1–6) | 24,4 с | 17,55 с | |
| Инструкции host (пункты 1–6) | 375,2 млрд | 297,6 млрд | так в сводке координатора |
| W20, медианы трёх прогонов (пункты 7–10) | 18,49 с | 16,12 с со старой прошивкой; 15,95 с с новой | «до» — runner после пунктов 1–6 |
| Загрузка образа Windows 595 MiB | ≈3,8 с | 2,14 с со старой прошивкой; 1,86 с с новой | «≈3,8 с» — один прогон без приоритета |
| Команды чтения NVMe за загрузку Windows | 156 552 | 9 460 | счётчик, не время |
| Запись 16 MiB через Block I/O вызовами по 128 KiB | 0,9 и 0,6 MiB/с | 9–27 MiB/с, медиана 15 | разовая проба вне репозитория; предел — `F_FULLFSYNC` (≈4 мс на команду) |

Пары W20 до и после пунктов 1–6 и пары пунктов 7–10 измерены разными
сериями, и их абсолютные значения не сравниваются (18,49 с против 17,55 с).
Бинарники сравнений лежали во временном каталоге сессии:
`od-runner-base`, `od-runner-final`, `od-runner-io-final` и ROM
`fw-base.bin`. Их SHA-256 в сводку не вошли. Поэтому этот отчёт задаёт
направление и порядок эффекта, но не служит базой для будущих сравнений.

Что ускоряет пункт 10. До изменения прошивка отправляла NVMe-команду на
каждую страницу 4 KiB. Загрузчик Windows читает образ крупными блоками,
поэтому команд было около 156 тыс. Теперь команда передаёт до 128 KiB,
а `MDTS` контроллера (`8`, 1 MiB) это допускает.

## Тесты

Дифференциальные тесты turbo сравнивают движок с общим шагом. Совпадать
должны регистры, RAM вместе с битами A/D, журнал MMIO и счётчики
прерываний. Белый ящик проверяет, что проверяемый путь действительно
выполнен.

| Пункт | Тест | Что фиксирует |
|---|---|---|
| 1 | `turbo::tests::fast_paths::linked_blocks_of_one_page_match_the_general_step_with_every_budget` | В коде есть прямые ветви на входы блоков. Цикл из пяти блоков совпадает с общим шагом при каждом бюджете от 1 до полного, в обоих порядках памяти, а также при продолжении вызов за вызовом с малыми бюджетами |
| 1 | `…an_interrupt_raised_inside_a_linked_loop_is_delivered_at_the_next_boundary` | Прерывание от записи в регистр устройства внутри связанного цикла доставляется на следующей границе при каждом бюджете |
| 1 | `…a_rewritten_block_of_a_linked_page_is_seen_through_the_links` | Блок, переписанный между вызовами, исполняется в новом виде, хотя на него вели прямые ветви |
| 1 | `…a_remap_of_the_code_page_inside_a_linked_run_reaches_the_new_frame` | Блок меняет лист своей кодовой страницы и прыгает по связанной ветви. Переход попадает в новый кадр |
| 2 | `physical_memory::tests::the_decode_hint_answers_every_boundary_like_the_search` | `locate_index` равен поиску на границах регионов (±9 байт, разные длины). Подсказка есть только для целых гранул. После `replace_region_decodes` она перестроена |
| 3 | `…a_frame_that_becomes_a_table_loses_its_write_entries_in_every_context` | Кадр, записанный через write-TLB двух контекстов, становится таблицей. Последующие записи листа доходят до журнала в обоих контекстах. Ни одна запись write-TLB не держит кадр таблицы |
| 3 | `…write_pages_evict_the_noted_pages_or_every_entry_of_the_frame` | До трёх страниц удаляются точно, после «больше» — все записи кадра. Чужие кадры не затрагиваются |
| 3 | `…the_write_page_index_is_rebuilt_from_the_write_tlbs_past_its_limit` | При 2^16 кадрах индекс не перестраивается, после предела он точно равен содержимому write-TLB всех контекстов |
| 4 | `…upper_table_writes_keep_translations_only_when_no_walk_could_differ` | Девять случаев с ожидаемым числом сбросов: заполнение отсутствовавшей записи, перезапись неиспользуемой и игнорируемые биты при A и D не сбрасывают трансляции. Без D, со снятым A, с U/S, с другой таблицей, а также в `Parallel` сброс есть. Каждый случай затем исполняется через новую запись |
| 4 | `…byte_stores_into_an_upper_entry_inside_a_run_are_judged_by_the_entry` | Байтовые записи в запись PD внутри запуска: бит 9 — без сброса, снятие A — сброс |
| 5 | `…indirect_jumps_probe_the_first_way_and_fall_back_to_the_stub` | Три цели одного set, вытесняющие друг друга, в обоих порядках. Ни перезаписанная цель, ни цель на перекартированной странице (записи lookup удаляются через индекс листов) не достигаются по старому коду. `BR X11` inline-пробы есть в `Relaxed` и отсутствует в `Tso` |
| 6 | `…shifts_by_cl_match_the_general_step_with_dead_and_live_flags` | SHL/SHR/SAR × ширины 1/2/4/8 × 16 счётчиков (0, 1, 31, 32, 63, 64, 100, 255 и соседние) × приёмник RAX/RCX. Флаги мёртвые (ADD после сдвига) и живые (конец блока, `SETcc`) |
| 7 | `…repeated_device_accesses_are_served_by_the_cache_and_match_the_general_step` | Чтения и записи всех ширин совпадают с общим шагом. Кеш держит страницу с обеими отметками. Обращение из кеша не ставит бит A, снятый в обход движка, а свежий обход его ставит |
| 7 | `…a_write_after_cached_reads_takes_the_full_path_and_sets_the_dirty_bit` | Запись после кешированных чтений идёт полным путём и ставит D |
| 7 | `…a_changed_leaf_entry_of_a_cached_device_page_is_followed` | Лист меняется на RAM, ROM или RAM только для чтения между вызовами и внутри запуска |
| 7 | `…the_device_cache_follows_the_translation_context` | Пространство B отображает ту же линейную страницу на RAM. Шесть обращений к устройству за три прохода A ↔ B |
| 7 | `…an_upper_table_change_flushes_the_device_cache` | PD указывает на копию таблицы с другим листом: один сброс, второй запуск к устройству не обращается |
| 7 | `…a_device_window_that_is_no_longer_served_is_not_reached_through_the_cache` | После снятия окна устройства второй запуск завершается той же ошибкой памяти, что общий шаг |
| 7 | `…a_device_refusal_through_the_cache_matches_the_general_step` | Отказ устройства после заполнения кеша (чтение и запись) |
| 7 | `…the_device_cache_is_not_used_outside_the_interleaved_mode` | В `Parallel` кеш пуст |
| 8 | `nvme::queues::tests::prp_segments_and_write_to_host_match_the_list_walk_on_the_whole_grid` | Сетка `PRP1` × `PRP2` × длины: сегменты, статус и байты RAM равны прежнему обходу листа. Часть случаев идёт прямым путём |
| 8 | `nvme::queues::tests::read_from_host_into_resizes_a_reused_buffer_and_overwrites_every_byte` | Буфер больше и меньше нужного: длина точная, каждый байт перезаписан, ошибки равны прежним |
| 8 | `nvme::io::tests::the_transfer_buffer_takes_each_length_and_gives_back_a_large_capacity` | Длина, сохранённая ёмкость до 256 KiB, возврат большей, вложенный вызов |
| 8 | `nvme::tests::a_failed_backend_read_leaves_the_guest_buffer_untouched_after_a_good_read` | После успешного чтения отказ backend (`0x06`) не пишет в RAM гостя для трёх форм передачи |
| 8 | `nvme::tests::transfers_of_changing_sizes_return_exactly_their_own_sectors` | Размеры 1, 2048, 3, 16, 1, 8, 2 сектора подряд: только свои данные, байты за передачей целы |
| 8 | `nvme::tests::a_write_with_a_bad_listed_page_never_reaches_the_backend` | Неверный элемент листа (`0x13`) и страница вне RAM (`0x04`): backend не вызывается |
| 9 | `ram_storage::tests::bulk_copies_match_a_byte_model_and_the_width_walk_on_every_alignment` | Копирование в обе стороны на всех выравниваниях равно байтовой модели. Ширины обращений равны прежнему обходу |
| 10 | `nvme::driver::tests::the_transfer_size_follows_mdts_up_to_the_data_buffer` и ещё два теста в `firmware/uefi/src/nvme/driver.rs` | Размер команды по `MDTS` (0, меньше, больше 32 страниц), выбор `PRP2`, содержимое PRP list |
| 10 | `block::block_io::tests::accesses_are_cut_into_partial_sectors_and_whole_sectors_up_to_the_transfer_size` | Разбиение Block I/O и Disk I/O на неполные и целые сектора |
| 10 | Приложение `blk` в `firmware_boot_smoke.py` | Реальный DMA: чтение 256 секторов одним вызовом против 32 вызовов по 8; запись и чтение 12 KiB (PRP list), 6 KiB (вторая страница), невыровненные Disk I/O на 9000 и 12 281 байт |

Изменены два существовавших теста:

- В `relaxed_turbo_words_match_two_way_baselines` новый хеш слов программы
  «branch» при прежнем числе слов. Её переходы к блокам той же страницы
  теперь патчатся в прямые ветви. Хеши остальных программ не изменились.
- В `diagnostic_counters_count_their_events` запись неиспользуемой записи
  PDPT больше не сбрасывает трансляции, и для неё теперь ожидается
  отсутствие сброса. Сбрасывающий случай остался: снятие бита A в
  используемой записи PDPT с прежними счётчиками.

Чувствительность тестов проверена мутациями (каждая мутация вносилась
временно и откатывалась). Каждую из 11 мутаций поймали соответствующие
тесты:

- удаление выселения в слотах;
- «всегда без сброса» для теней;
- игнорирование отметки чтения/записи в `mtlb`;
- отключённая проверка окна устройства;
- SAR как SHR;
- ветвь связи со сдвигом на одно слово;
- подсказка для частичных гранул;
- обратный порядок копирования;
- проглоченная ошибка backend;
- статус `PRP2` без поля;
- буфер без уменьшения.

Отдельно проверена системная проба: элементы PRP list драйвера прошивки, записанные в обратном порядке, останавливают `blk` с кодом `0x35`.

## Проверки

Все прогоны 2026-12-04 выполнены на рабочем дереве ветки без приоритета и
по одному разу. Это функциональные прогоны, а не замеры.

- `cargo test -p od-machine --offline --lib -- nvme:: turbo:: ram_storage physical_memory page_walk`: 557 passed, 0 failed, 7 ignored. Новый вариант теста пункта 5 с перекартированной страницей добавлен позже и прогнан отдельно (1 passed).
- Тесты прошивки на host `cargo test --offline --lib -- nvme block` (в `firmware/uefi`): 36 passed (до ветки было 32).
- `python3 tests/system/firmware_boot_smoke.py`: прошёл. `blk` и `blk_backup` — 8 816 857 и 8 817 690 инструкций, `blk_no_gpt` — 7 422 639.
- Release runner SHA-256 `a7f42bb6eb825da218cffebf7284c45372210649dcc841d5da1d9e330f4a8223`. K3200 `record`, затем `compare` с `work/cpu-core-perf/base-3200000000.json`: `GOLDEN: MATCH`, 3,0 с wall (один прогон без приоритета, не замер).
- W20 со старой прошивкой (`work/s7-32/smp/m1d/firmware-m1d-6ad2.bin`) против базового runner: COM1, кадр и `stop.json` совпадают, отчёт — 308 путей, 0 различий. 15,66 с wall (один прогон без приоритета).
- W20 с прошивкой из текущего дерева (SHA-256 `964c0692…fdf73`) также дошёл до исчерпания бюджета в ядре Windows. COM1 отличается только картой памяти прошивки (образ больше на две страницы) и CRC таблиц, зависящими от раскладки кода. Кадр, stop и отчёт отличаются, как ожидается при другой прошивке.

## Ограничения и открытые вопросы

- Прямой DMA NVMe в буфер вызывающего был опробован и удалён:
  [ISSUE-790](../KNOWN_ISSUES.md#issue-790).
- Хранилище переменных прошивки читается по байту через MMIO:
  [ISSUE-791](../KNOWN_ISSUES.md#issue-791).
- Многостраничная запись через реальный DMA:
  [ISSUE-792](../KNOWN_ISSUES.md#issue-792).
- Тени верхних таблиц консервативны. Перезапись присутствующей записи без
  бита D сбрасывает трансляции. В записях не-листовых уровней D обычно 0,
  так что выигрыш даёт в основном заполнение отсутствовавших записей и
  изменение игнорируемых битов.
- Тени и кеш устройств работают только в `Interleaved`. В `Parallel`
  поведение прежнее.
