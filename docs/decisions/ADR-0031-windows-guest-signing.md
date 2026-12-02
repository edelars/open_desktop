# ADR-0031 — Подпись гостевых компонентов Windows

**Статус:** проект решения для S8-70 и S8-71, 2026-12-02. Не принят: неизвестны издатель, доступный сертификат, владелец ключа, канал выпуска и Windows-среда сборки. Проверки внутри гостя отложены владельцем. Номер 0031 выбран потому, что [ADR-0014](ADR-0014-mxcsr-daz-mask.md) уже занят.

## Контекст и граница

[S11-27](../plans/STAGE_11.md#s11-27-гостевой-агент-windows) подготовил Windows-службу, отдельный пользовательский clipboard bridge и `install.ps1`. [ADR-0030](ADR-0030-guest-agent-delivery.md) доставляет их отдельным read-only GPT/FAT32 NVMe-диском инструментов. Текущие SHA-256, проверка FAT и immutable host snapshot подтверждают целостность выбранных байтов, **но не удостоверяют издателя**: manifest и ожидаемый digest пока задаёт вызывающий. Установщик не проверяет подписи. Драйверы этапов 10/11 являются отдельным классом артефактов с другими требованиями Windows.

Этот draft разделяет решение о выпуске и фактическую приёмку. Наличие подписанного файла, работающего кросс-компилятора или включённого Secure Boot не доказывает установку и работу компонента в обычной Windows.

## Проверенные правила платформы

| Область | Документированное поведение | Следствие для проекта |
|---|---|---|
| User-mode EXE и скрипт | [SignTool](https://learn.microsoft.com/en-us/windows/win32/seccrypto/using-signtool-to-sign-a-file) рекомендует подписывать запускаемые файлы, helpers, installer и scripts, использовать SHA-256 и RFC 3161 timestamp. [PowerShell 5.1](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.security/set-authenticodesignature?view=powershell-5.1) поддерживает Authenticode-подпись `.ps1`. | Служба, bridge и установщик требуют отдельного правила подписи и проверки. Сама служба остаётся user-mode EXE, её подпись не требует Hardware Dashboard. |
| PowerShell execution policy | [AllSigned](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_execution_policies?view=powershell-5.1) требует доверенную подпись скриптов, но execution policy не является границей безопасности. `RemoteSigned` не проверяет каждый локальный файл. | Самопроверка внутри уже запущенного `install.ps1` и одна лишь execution policy не заменяют доверенный bootstrap до запуска с повышенными правами. |
| Kernel driver | [Microsoft driver signing policy](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/kernel-mode-code-signing-policy--windows-vista-and-later-) и [Hardware Dev Center](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/driver-signing-offerings) отделяют драйверный пакет от обычных приложений. HLK/WHCP — рекомендуемый путь dashboard signing с проверкой совместимости. | Для production-драйверов планировать WHCP/HLK и подпись Microsoft; наша собственная EV-подпись сама по себе не заменяет требуемый путь kernel signing. |
| Attestation | [Текущие варианты Microsoft](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/driver-signing-offerings) называют attestation вариантом для testing scenarios; он не даёт Windows Certification и не допускает retail Windows Update. | Допускать его только в отдельной контролируемой тестовой линии, не выдавать за production/retail-приёмку S8-72. |
| Partner Center | Для attestation и WHCP аккаунт Hardware Dev Center должен иметь действующий связанный EV-сертификат. Конкретную submission можно подписать зарегистрированным Authenticode-сертификатом, SHA-2 с `/fd sha256` ([требования](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-reqs)). | Доступ к аккаунту и сертификатам подтверждает владелец; секреты не передаются в репозиторий. |
| Testsigning | [BCDEdit TESTSIGNING](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/the-testsigning-boot-configuration-option) меняет boot configuration с правами администратора и перезагрузкой; Secure Boot policy может запретить переключение. | Разработка с тестовой подписью — отдельный профиль, не обычная production-конфигурация. Отключение Secure Boot само по себе не превращает неподписанный драйвер в допустимый. |

Источники — официальная документация Microsoft, просмотрена 2026-12-02. Указанные платформенные правила не являются свидетельством, что наша сборка, сертификат или Windows-стенд готовы.

## Предлагаемая политика выпуска

1. **User-mode набор S11-27.** Подписывать каждый окончательный service EXE, bridge EXE и `install.ps1` Authenticode с SHA-256 и доверенной временной меткой. Проверять цепочку, ожидаемого издателя и назначение сертификата, а не просто факт наличия любой подписи. Не использовать `AllSigned` как единственный bootstrap: привилегированный запуск допустим только после независимой проверки доверенного выпуска host или операционной процедурой до исполнения скрипта. Если это не удаётся обеспечить для `.ps1`, заменить точку входа подписанным native installer и отдельно ревьюировать его полномочия.
2. **Порядок байтов.** Сначала два воспроизводимых построения *неподписанных* PE на закреплённом toolchain; затем подписание и timestamp в отдельной контролируемой среде; после этого измерить SHA-256 окончательно подписанных файлов, сформировать release manifest и `ODTOOLS` из этих точных байтов. Повторная упаковка одних signed inputs может быть детерминированной; повторная подпись с новой временной меткой не обязана давать тот же hash. Проверка самого manifest требует корня доверия **вне диска**.
3. **Host и guest — разные рубежи.** Host до attach аутентифицирует release metadata по заранее доверенному каналу/ключу и сверяет [owned snapshot](ADR-0030-guest-agent-delivery.md); guest перед привилегированными изменениями проверяет те же payload bytes и подписи по ожидаемому publisher. Текущий host API принимает manifest/digest от вызывающего и этих рубежей ещё не реализует. Проверка внутри самого изменяемого `install.ps1` не является самостоятельной защитой до его запуска.
4. **Ключи.** Приватный ключ только в защищённом Windows certificate store, аппаратном модуле или управляемом signing service с назначенным владельцем и журналом release approval. Не хранить ключи, PFX, пароль или токены в Git, tools disk, образе гостя либо неутверждённом CI. При компрометации — отзыв/ротация и обновление доверенных publisher identities.
5. **Драйверы.** Для обычного выпуска выбрать WHCP/HLK с Microsoft dashboard signing. Attestation, testsigning и специально provisioned preproduction trust допускаются лишь для явно помеченных проверок и не закрывают S8-72. Критерий S8-72: Secure Boot UserMode включён, `TESTSIGNING` выключен, нет обхода Code Integrity, драйвер устанавливается/загружается и его собственная функция проверена; это будущий гостевой тест.
6. **Отказы.** Неизвестный publisher, неправильная архитектура/версия, неполный набор, несовпадение подписанных байтов, невалидная цепочка или проверка времени означают отказ до privileged installation. Timestamp не отменяет отзыв сертификата. Политика онлайн-проверки отзыва и поведения без сети требует решения владельца; [WINTRUST_DATA](https://learn.microsoft.com/en-us/windows/win32/api/wintrust/ns-wintrust-wintrust_data) различает параметры проверки отзыва и использования cache.

Это **предложение Open Desktop**, а не утверждение, что Microsoft требует Authenticode для самого запуска каждой user-mode службы. Реализация подписания, доверенный host metadata channel, проверка гостевым установщиком и кодовая подпись конкретного выпуска ещё отсутствуют.

## Среда сборки S8-71

Текущий MinGW-w64 cross-build подтверждает только C++/PE link и локальную повторяемость на одном toolchain. Он не заменяет принятую Windows SDK/WDK/MSVC-среду или проверку Windows API во время работы. [Страница загрузки WDK](https://learn.microsoft.com/en-us/windows-hardware/drivers/download-the-wdk) указывает актуальные WDK/Visual Studio и альтернативную ветку для Visual Studio 2022; версии меняются, поэтому этот draft их не закрепляет. Выбор точных SDK, WDK/EWDK, компилятора, Windows build host, лицензий и signing station относится к S8-71 после доступа владельца. Результатом станут записанные команды чистой сборки собственных user-mode EXE и минимального собственного driver fixture, hashes, объяснение timestamp-различий и отдельная процедура подписи. Время и сертификат не должны быть скрытым входом теста воспроизводимости исходного PE.

## Решения владельца до принятия S8-70

- Юридическое имя publisher и ответственный за выпуск.
- Наличие доверенного code-signing certificate, его назначение, срок, владелец ключа и способ hardware-backed/managed хранения; без передачи секретов.
- Есть ли Hardware Developer Program/Partner Center account со связанным EV-сертификатом; нужен ли retail driver release сейчас или только user-mode агент.
- Канал распространения tools disk: ресурсы подписанного macOS app bundle с заранее закреплённым digest либо отдельно скачиваемый выпуск с detached подписанными metadata. Для каждого выбрать проверяемый host trust anchor и гостевой bootstrap.
- Обязателен ли выпуск и установка без сети; правило проверки отзыва, timestamp и поведение при недоступности CA/OCSP.
- Windows build/sign host и release approval: кто собирает, кто подписывает, что разрешено CI; версии и лицензии SDK/WDK фиксирует S8-71.

Пока ответы не зафиксированы, S8-70 остаётся draft, S8-71 и S8-72 не принимаются, а [ADR-0030](ADR-0030-guest-agent-delivery.md) сохраняет production attach закрытым.
