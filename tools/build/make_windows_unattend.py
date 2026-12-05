#!/usr/bin/env python3
r"""Генератор постоянного ответ-файла автоматической установки Windows 11 (S8-22).

Результат - autounattend.xml без nonce; ключ продукта добавляется только из явно заданного файла. Nonce прогона лежит
на диске полезной нагрузки (OD8\nonce.txt), поэтому носитель с ответ-файлом
собирается один раз на версию шаблона, а не на каждый прогон. Только стандартная
библиотека Python. Генератор детерминирован: одинаковые аргументы и пароль дают
побайтно одинаковый файл. Пароль берётся из файла (по умолчанию work/stage8/secret),
в вывод и в отчёт он не попадает; печатается только SHA-256 готового файла.

Первоисточники Microsoft (все прочитаны 2026-11-20; релевантные страницы сверены
по тексту learn.microsoft.com, номер build Windows 11 не фиксировался):

* Windows Setup Automation Overview, раздел Implicit Answer File Search Order:
  https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-setup-automation-overview
  Для фаз windowsPE и offlineServicing Setup ищет файл Autounattend.xml в каталоге
  \Sources дистрибутива Windows (пункт 6 таблицы); корни дисков проверяются только
  у съёмных носителей (пункты 4 и 5). Setup удаляет чувствительные данные из
  кешированной копии ответ-файла в конце каждой фазы.
* Unattended Windows Setup Reference (по компонентам, база URL
  https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/):
  microsoft-windows-setup-runsynchronous, -diskconfiguration, -diskconfiguration-disk,
  -imageinstall-osimage, -imageinstall-osimage-installfrom-metadata,
  -imageinstall-osimage-installto, -userdata-accepteula;
  microsoft-windows-international-core-winpe, microsoft-windows-international-core;
  microsoft-windows-shell-setup-autologon, -oobe, -firstlogoncommands,
  -useraccounts-localaccounts-localaccount;
  microsoft-windows-securestartup-filterdriver-preventdeviceencryption.
* Split a Windows image file (.wim) to span across multiple DVDs:
  https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/split-a-windows-image--wim--file-to-span-across-multiple-dvds
  "If you're installing from Windows Setup, copy the set of .swm files into the
  Sources folder on the installation media and then run Windows Setup."
* wpeutil: https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/wpeutil-command-line-options
  (команда "Wpeutil Shutdown").

Принятые решения и записанные факты

1. Язык и раскладка: en-US (InputLocale 0409:00000409; формат значения подтверждён
   страницей InputLocale) в windowsPE (International-Core-WinPE) и oobeSystem
   (International-Core).
2. Образ: ImageInstall/OSImage/InstallFrom/MetaData Key=/IMAGE/INDEX, Value=6
   (индекс Pro по плану S8-22). Для набора SWM в справочнике Unattended Windows
   Setup Reference отдельных параметров нет: страница Path требует имя файла и
   называет install.wim именем по умолчанию, а страница про SWM предписывает
   положить install.swm, install2.swm... в \Sources и запускать Setup. Поэтому
   InstallFrom/Path в шаблон по умолчанию НЕ входит (поддержка Path=install.swm
   источником не подтверждена - источник не найден); аргумент --image-path
   добавляет Path только для проверки на S8-24, если Setup не найдёт набор сам.
3. Разметку выполняет sources\od8prep.cmd, который необходимо добавить на носитель.
   После проверки он использует diskpart для GPT: EFI 260 МБ, MSR 16 МБ и
   основной NTFS-раздел; InstallTo ссылается на раздел 3. Пример Microsoft:
   https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/oem-deployment-of-windows-desktop-editions-sample-scripts
   RunSynchronous для разметки: https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/add-a-custom-script-to-windows-setup
   (проверены 2026-12-03). Порядок разрешения InstallTo требует проверки в Windows.
4. Проверка использует округлённый размер diskpart list disk и допускает только
   один online-диск с заданным размером и номером. Хост обязан предоставить ровно
   три фиксированных NVMe-диска без hotplug: пустой целевой диск точно 64 GiB,
   оба остальных меньше 32 GiB. Размер по выводу diskpart не доказывает точный
   размер и сам по себе не идентифицирует диск. При ошибке helper останавливается
   с wpeutil shutdown; реализация и нумерация дисков требуют проверки в Windows.
5. Пользователь и AutoLogon: локальная учётная запись в группе Administrators
   (UserAccounts/LocalAccounts), AutoLogon Enabled=true, LogonCount=1. Известная
   проблема из справочника (страница LogonCount): Windows прибавляет 1 к значению,
   большему 0, поэтому для ровно одного входа справочник предписывает первой
   командой FirstLogonCommands записать AutoLogonCount=0 (reg add ... /v
   AutoLogonCount /t REG_DWORD /d 0 /f) - так и сделано перед запуском скрипта. Пароль пишется как
   PlainText=true (значение false справочник не позволяет задать напрямую);
   скрывает его только Setup в кешированной копии в конце фазы - проверка на S8-24.
6. OOBE: HideEULAPage, HideOnlineAccountScreens, HideWirelessSetupInOOBE = true,
   ProtectYourPC = 3 (Express settings выключены). Создание пользователя через
   UserAccounts по справочнику (страница AutoLogon) пропускает экран создания
   учётной записи. HideLocalAccountScreen относится только к Windows Server и не
   используется; NetworkLocation в Windows 10+ устарел и не используется.
   Что Windows 11 Pro без интернета достаточно этих параметров - наблюдать на S8-24.
7. FirstLogonCommands: единственная команда сначала сбрасывает AutoLogonCount;
   при ошибке она не запускает скрипт. Затем она находит том с меткой диска полезной нагрузки
   (Get-Volume -FileSystemLabel, до 120 с ожидания) и запускает с него
   <том>:\OD8\firstlogon.ps1 вызовом
   powershell.exe -NoProfile -ExecutionPolicy Bypass -File <путь>.
   about_Execution_Policies: "The execution policy isn't a security boundary, it's
   defense in depth" (https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_execution_policies,
   2026-11-20), поэтому -ExecutionPolicy Bypass здесь не обход проверки безопасности.
   Microsoft отмечает, что команды FirstLogonCommands запускаются одновременно;
   поэтому сброс и запуск сценария объединены в одну команду (страницы
   FirstLogonCommands и LogonCount, проверены 2026-12-03).
8. Шифрование устройства: решение S8-05 принято архитектурным ревью
   (docs/specs/WINDOWS_GUEST_PROFILE.md). В приёмочном профиле этапа 8 шифрование
   выключено по умолчанию: компонент
   Microsoft-Windows-SecureStartup-FilterDriver, PreventDeviceEncryption=true, фаза
   specialize (Microsoft Learn, страница OEMBL для Windows 11: "To disable BitLocker
   automatic device encryption, you can use an Unattend file and set
   PreventDeviceEncryption to True"). Замечание: страница PreventDeviceEncryption подписана "These settings
   only apply to Windows 8" (пример для Windows 8.1), поэтому
   действие компонента на конкретной сборке Windows 11 - наблюдать на S8-25. Режим
   --device-encryption allow не выпускает параметр вообще. Генератор печатает
   предупреждение. DisableEncryptedDiskProvisioning относится к аппаратным
   eDrive (Opal) и к BitLocker device encryption не относится - не используется.
9. Опциональный --product-key-file добавляет UserData/ProductKey/Key для выбора
   редакции, без Shell-Setup/ProductKey для активации. Значение и путь не выводятся.
   Ключ должен соответствовать редакции; эта настройка сама по себе не активирует Windows:
   https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/work-with-product-keys-and-activation-auth-phases
   (проверено 2026-12-03). Результат на конкретном носителе ещё не проверен.
10. Не используются обходы LabConfig, bypass-ключи TPM и Secure Boot.
11. Опциональный --compact-os disable добавляет OSImage/Compact=false;
    по умолчанию параметр отсутствует. Компактная установка описана Microsoft:
    https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/compact-os
    https://learn.microsoft.com/en-us/windows-hardware/customize/desktop/unattend/changed-answer-file-settings-for-previous-windows10-builds
    (проверено 2026-12-03). Эффект и длительность установки ещё нужно измерить.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import re
import sys
import tempfile
import xml.etree.ElementTree as ET
from dataclasses import dataclass, field
from pathlib import Path
from typing import Optional

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_OUTPUT = ROOT / "work/stage8/autounattend.xml"
DEFAULT_PASSWORD_FILE = ROOT / "work/stage8/secret"
WORK_DIR = ROOT / "work"

UNATTEND_NS = "urn:schemas-microsoft-com:unattend"
WCM_NS = "http://schemas.microsoft.com/WMIConfig/2002/State"
XSI_NS = "http://www.w3.org/2001/XMLSchema-instance"
PUBLIC_KEY_TOKEN = "31bf3856ad364e35"

LOCALE = "en-US"
INPUT_LOCALE = "0409:00000409"

# Раздел Windows всегда третий: EFI=1, MSR=2, Windows=3 (см. docstring, п. 3).
WINDOWS_PARTITION_ID = 3
ESP_MB = 260
MSR_MB = 16

FIRSTLOGON_SCRIPT = "firstlogon.ps1"
PAYLOAD_WAIT_SECONDS = 120

DEVICE_ENCRYPTION_NOTE = (
    "шифрование устройства выключено по решению S8-05 (принято архитектурным ревью): "
    "PreventDeviceEncryption=true, фаза specialize; страница компонента относит "
    "параметр к Windows 8.x, страница OEMBL документирует его для Windows 11 - "
    "действие на конкретной сборке наблюдать на S8-25"
)

ET.register_namespace("", UNATTEND_NS)
ET.register_namespace("wcm", WCM_NS)
ET.register_namespace("xsi", XSI_NS)


class UnattendError(Exception):
    pass


@dataclass(frozen=True)
class Options:
    password: str
    user: str = "od8"
    disk_id: int = 0
    disk_size_gib: int = 64
    image_index: int = 6
    image_path: Optional[str] = None
    payload_label: str = "OD8PAYLOAD"
    payload_dir: str = "OD8"
    device_encryption: str = "prevent"
    product_key: Optional[str] = field(default=None, repr=False)
    compact_os: str = "auto"
    boot_task: str = "register"


def _q(tag: str) -> str:
    return f"{{{UNATTEND_NS}}}{tag}"


def _el(parent: Optional[ET.Element], tag: str, text: Optional[str] = None, add: bool = False) -> ET.Element:
    element = ET.Element(_q(tag)) if parent is None else ET.SubElement(parent, _q(tag))
    if text is not None:
        element.text = text
    if add:
        element.set(f"{{{WCM_NS}}}action", "add")
    return element


def _component(settings: ET.Element, name: str) -> ET.Element:
    component = _el(settings, "component")
    component.set("name", name)
    component.set("processorArchitecture", "amd64")
    component.set("publicKeyToken", PUBLIC_KEY_TOKEN)
    component.set("language", "neutral")
    component.set("versionScope", "nonSxS")
    return component


def _intl(component: ET.Element, winpe: bool) -> None:
    if winpe:
        setup_ui = _el(component, "SetupUILanguage")
        _el(setup_ui, "UILanguage", LOCALE)
    _el(component, "InputLocale", INPUT_LOCALE)
    _el(component, "SystemLocale", LOCALE)
    _el(component, "UILanguage", LOCALE)
    _el(component, "UserLocale", LOCALE)


def size_check_command(disk_id: int, disk_size_gib: int) -> str:
    """Найти подготовленный helper на установочном носителе и передать ему профиль."""
    letters = " ".join(chr(c) for c in range(ord("C"), ord("Z") + 1))
    return (
        'cmd /d /v:on /c "set n=0&set h=\\sources\\od8prep.cmd&'
        f'for %i in ({letters}) do @if exist %i:!h! (set /a n+=1&set p=%i:)&'
        f'if !n!==1 (call !p!!h! {disk_id} {disk_size_gib}) else (for /l %z in (0,0,1) do @wpeutil shutdown)"'
    )


def payload_launch_command(label: str, directory: str, script: str, boot_task: str = "register") -> str:
    """Сбрасывает AutoLogonCount, затем запускает script с тома label (без задачи OD8Boot при boot_task=none)."""
    finder = (
        "& reg.exe add 'HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon' "
        "/v AutoLogonCount /t REG_DWORD /d 0 /f;"
        "if($LASTEXITCODE -ne 0){exit $LASTEXITCODE};"
        "$v=$null;"
        f"for($i=0;$i -lt {PAYLOAD_WAIT_SECONDS // 2} -and -not $v;$i++)"
        f"{{$v=Get-Volume -FileSystemLabel '{label}' -ErrorAction SilentlyContinue"
        "|Where-Object DriveLetter|Select-Object -First 1;"
        "if(-not $v){Start-Sleep -Seconds 2}};"
        "if(-not $v){exit 2};"
        "& powershell.exe -NoProfile -ExecutionPolicy Bypass -File "
        f"('{{0}}:\\{directory}\\{script}' -f $v.DriveLetter)"
        f"{' -NoBootTask' if boot_task == 'none' else ''};"
        "exit $LASTEXITCODE"
    )
    return f'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "{finder}"'


def _windows_pe_pass(root: ET.Element, opts: Options) -> None:
    settings = _el(root, "settings")
    settings.set("pass", "windowsPE")

    intl = _component(settings, "Microsoft-Windows-International-Core-WinPE")
    _intl(intl, winpe=True)

    setup = _component(settings, "Microsoft-Windows-Setup")

    run_sync = _el(setup, "RunSynchronous")
    command = _el(run_sync, "RunSynchronousCommand", add=True)
    _el(command, "Order", "1")
    _el(command, "Path", size_check_command(opts.disk_id, opts.disk_size_gib))
    _el(command, "Description", "Guard and partition the installation disk")

    image = _el(setup, "ImageInstall")
    os_image = _el(image, "OSImage")
    if opts.compact_os == "disable":
        _el(os_image, "Compact", "false")
    install_from = _el(os_image, "InstallFrom")
    if opts.image_path is not None:
        _el(install_from, "Path", opts.image_path)
    meta = _el(install_from, "MetaData", add=True)
    _el(meta, "Key", "/IMAGE/INDEX")
    _el(meta, "Value", str(opts.image_index))
    install_to = _el(os_image, "InstallTo")
    _el(install_to, "DiskID", str(opts.disk_id))
    _el(install_to, "PartitionID", str(WINDOWS_PARTITION_ID))
    _el(os_image, "InstallToAvailablePartition", "false")
    _el(os_image, "WillShowUI", "OnError")

    user_data = _el(setup, "UserData")
    _el(user_data, "AcceptEula", "true")
    if opts.product_key is not None:
        product_key = _el(user_data, "ProductKey")
        _el(product_key, "Key", opts.product_key)
        _el(product_key, "WillShowUI", "Never")


def _specialize_pass(root: ET.Element, opts: Options) -> None:
    if opts.device_encryption != "prevent":
        return
    settings = _el(root, "settings")
    settings.set("pass", "specialize")
    component = _component(settings, "Microsoft-Windows-SecureStartup-FilterDriver")
    _el(component, "PreventDeviceEncryption", "true")


def _oobe_pass(root: ET.Element, opts: Options) -> None:
    settings = _el(root, "settings")
    settings.set("pass", "oobeSystem")

    intl = _component(settings, "Microsoft-Windows-International-Core")
    _intl(intl, winpe=False)

    shell = _component(settings, "Microsoft-Windows-Shell-Setup")

    logon = _el(shell, "AutoLogon")
    password = _el(logon, "Password")
    _el(password, "Value", opts.password)
    _el(password, "PlainText", "true")
    _el(logon, "Enabled", "true")
    _el(logon, "LogonCount", "1")
    _el(logon, "Username", opts.user)

    accounts = _el(shell, "UserAccounts")
    local_accounts = _el(accounts, "LocalAccounts")
    account = _el(local_accounts, "LocalAccount", add=True)
    account_password = _el(account, "Password")
    _el(account_password, "Value", opts.password)
    _el(account_password, "PlainText", "true")
    _el(account, "Name", opts.user)
    _el(account, "Group", "Administrators")
    _el(account, "DisplayName", opts.user)

    oobe = _el(shell, "OOBE")
    _el(oobe, "HideEULAPage", "true")
    _el(oobe, "HideOnlineAccountScreens", "true")
    _el(oobe, "HideWirelessSetupInOOBE", "true")
    _el(oobe, "ProtectYourPC", "3")

    commands = _el(shell, "FirstLogonCommands")
    command = _el(commands, "SynchronousCommand", add=True)
    _el(command, "Order", "1")
    _el(command, "CommandLine", payload_launch_command(opts.payload_label, opts.payload_dir, FIRSTLOGON_SCRIPT, opts.boot_task))
    _el(command, "Description", "Limit AutoLogon and run firstlogon.ps1")


def _is_xml10_text(text: str) -> bool:
    """True, если все символы допустимы в XML 1.0 (production Char); иначе XML не well-formed."""
    for ch in text:
        code = ord(ch)
        if not (code in (0x9, 0xA, 0xD) or 0x20 <= code <= 0xD7FF or 0xE000 <= code <= 0xFFFD or 0x10000 <= code <= 0x10FFFF):
            return False
    return True


def validate_options(opts: Options) -> None:
    if opts.compact_os not in ("auto", "disable"):
        raise UnattendError("compact-os must be auto or disable")
    if opts.product_key is not None and not re.fullmatch(r"[A-Z0-9]{5}(?:-[A-Z0-9]{5}){4}", opts.product_key, flags=re.ASCII):
        raise UnattendError("product key must be five groups of five uppercase ASCII letters or digits")
    if not 0 <= opts.disk_id <= 31:
        raise UnattendError("disk-id must be in 0..31")
    if not 1 <= opts.disk_size_gib <= 1023:
        raise UnattendError("disk-size-gib must be in 1..1023 (diskpart prints larger disks in TB)")
    if not 1 <= opts.image_index <= 99:
        raise UnattendError("image-index must be in 1..99")
    if opts.device_encryption not in ("prevent", "allow"):
        raise UnattendError("device-encryption must be prevent or allow")
    if opts.boot_task not in ("register", "none"):
        raise UnattendError("boot-task must be register or none")
    if not opts.password or any(ch in opts.password for ch in "\r\n\0"):
        raise UnattendError("password must be a non-empty single line")
    if not _is_xml10_text(opts.password):
        raise UnattendError(
            "password contains characters not allowed in XML 1.0 (control characters "
            "U+0000..U+001F other than tab, lone surrogates, U+FFFE, U+FFFF)"
        )
    if not opts.user or not all(ch.isalnum() or ch in "_-" for ch in opts.user) or len(opts.user) > 20:
        raise UnattendError("user must be 1..20 characters of letters, digits, _ and -")
    if opts.payload_label != "OD8PAYLOAD":
        raise UnattendError("payload-label must be OD8PAYLOAD (the guest script uses this fixed label)")
    if opts.payload_dir != "OD8":
        raise UnattendError("payload-dir must be OD8 (the guest script uses this fixed directory)")
    if opts.image_path is not None and (not opts.image_path or '"' in opts.image_path or "\n" in opts.image_path):
        raise UnattendError("image-path must be a non-empty path without quotes")


def build_unattend(opts: Options) -> bytes:
    validate_options(opts)
    root = _el(None, "unattend")
    _windows_pe_pass(root, opts)
    _specialize_pass(root, opts)
    _oobe_pass(root, opts)
    tree = ET.ElementTree(root)
    ET.indent(tree, space="  ")
    return ET.tostring(root, encoding="utf-8", xml_declaration=True) + b"\n"


def read_password(path: Path) -> str:
    try:
        raw = path.read_bytes()
    except OSError as error:
        raise UnattendError(f"cannot read password file {path}: {error.strerror}") from error
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as error:
        raise UnattendError("password file must be UTF-8") from error
    if text.endswith("\r\n"):
        text = text[:-2]
    elif text.endswith("\n"):
        text = text[:-1]
    if not text:
        raise UnattendError("password file is empty")
    return text


def read_product_key(path: Path) -> str:
    """Read a selection key without exposing its path or contents in errors."""
    try:
        resolved = path.resolve()
        if _is_inside(resolved, ROOT) and not _is_inside(resolved, WORK_DIR):
            raise UnattendError("product key file inside the repository must be under work/")
        value = path.read_text(encoding="ascii")
    except (OSError, UnicodeError):
        raise UnattendError("cannot read product key file as ASCII") from None
    if value.endswith("\n"):
        value = value[:-1]
    if not re.fullmatch(r"[A-Z0-9]{5}(?:-[A-Z0-9]{5}){4}", value, flags=re.ASCII):
        raise UnattendError("product key must be five groups of five uppercase ASCII letters or digits")
    return value


def _is_inside(path: Path, directory: Path) -> bool:
    """path лежит в directory (или совпадает с ним).

    Сравнение по строкам регистрозависимо, а APFS по умолчанию регистронезависима:
    .../OPEN_DESKTOP/Work/x указывает в тот же каталог, но relative_to() его не
    узнает. Поэтому предки path сверяются с directory через os.path.samefile
    (st_dev/st_ino); строковое сравнение остаётся запасным для случая, когда
    directory ещё не существует.
    """
    for candidate in (path, *path.parents):
        try:
            if os.path.samefile(candidate, directory):
                return True
        except OSError:
            continue
    try:
        path.relative_to(directory)
    except ValueError:
        return False
    return True


def _check_not_in_git_tree(path: Path, what: str) -> None:
    resolved = path.resolve()
    if not _is_inside(resolved, ROOT):
        return
    if not _is_inside(resolved, WORK_DIR):
        raise UnattendError(f"{what} inside the repository must be under work/ (ignored by Git): {path}")


def write_atomic(path: Path, data: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(dir=path.parent, prefix=".autounattend.", suffix=".tmp")
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
        os.replace(tmp_name, path)
    except BaseException:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Generate the permanent autounattend.xml for the Stage 8 Windows install (S8-22). "
        "The password is read from a file and never printed; only the SHA-256 of the result is printed."
    )
    parser.add_argument("--output", type=Path, default=DEFAULT_OUTPUT, help="output file (default: work/stage8/autounattend.xml)")
    parser.add_argument("--password-file", type=Path, default=DEFAULT_PASSWORD_FILE, help="file with the local user password (default: work/stage8/secret)")
    parser.add_argument("--product-key-file", type=Path, default=None, help="optional private file containing an edition selection key")
    parser.add_argument("--compact-os", choices=("auto", "disable"), default="auto", help="auto: omit Compact; disable: request uncompressed installation")
    parser.add_argument("--user", default="od8", help="local administrator user name (default: od8)")
    parser.add_argument("--disk-id", type=int, default=0, help="Setup DiskID of the target disk, by controller order (default: 0)")
    parser.add_argument("--disk-size-gib", type=int, default=64, help="expected target disk size in GiB (default: 64)")
    parser.add_argument("--image-index", type=int, default=6, help="install image index in the SWM set (default: 6, Pro)")
    parser.add_argument("--image-path", default=None, help="optional InstallFrom/Path (unconfirmed for SWM; for S8-24 diagnostics only)")
    parser.add_argument("--payload-label", default="OD8PAYLOAD", help="payload volume label (only OD8PAYLOAD is supported)")
    parser.add_argument("--payload-dir", default="OD8", help="payload directory (only OD8 is supported)")
    parser.add_argument("--device-encryption", choices=("prevent", "allow"), default="prevent", help="prevent: emit PreventDeviceEncryption=true (default; S8-05 decision accepted by architecture review); allow: emit nothing")
    parser.add_argument("--boot-task", choices=("register", "none"), default="register", help="register: firstlogon.ps1 registers the OD8Boot task (the verification pipeline); none: it is started with -NoBootTask (the product)")
    return parser.parse_args(argv)


def main(argv: Optional[list[str]] = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    try:
        if args.product_key_file is not None and args.output.resolve() == args.product_key_file.resolve():
            raise UnattendError("output must differ from product key file")
        if args.product_key_file is not None and args.password_file.resolve() == args.product_key_file.resolve():
            raise UnattendError("password and product key must use different files")
        _check_not_in_git_tree(args.output, "output")
        _check_not_in_git_tree(args.password_file, "password file")
        opts = Options(
            password=read_password(args.password_file),
            user=args.user,
            disk_id=args.disk_id,
            disk_size_gib=args.disk_size_gib,
            image_index=args.image_index,
            image_path=args.image_path,
            payload_label=args.payload_label,
            payload_dir=args.payload_dir,
            device_encryption=args.device_encryption,
            product_key=read_product_key(args.product_key_file) if args.product_key_file is not None else None,
            compact_os=args.compact_os,
            boot_task=args.boot_task,
        )
        data = build_unattend(opts)
        write_atomic(args.output, data)
    except UnattendError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    print(f"output: {args.output}")
    print(f"sha256: {hashlib.sha256(data).hexdigest()}")
    print(
        f"parameters: disk_id={opts.disk_id} disk_size_gib={opts.disk_size_gib} image_index={opts.image_index} "
        f"payload_label={opts.payload_label} device_encryption={opts.device_encryption}"
    )
    if opts.device_encryption == "prevent":
        print(f"note: {DEVICE_ENCRYPTION_NOTE}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
