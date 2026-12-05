#!/usr/bin/env python3
"""Host-side tests for the Stage 8 answer-file generator (S8-22).

Run: python3 -I tools/build/test_make_windows_unattend.py
Windows itself is not involved: the tests parse the generated XML and check that
the parameters land where the generator documents them. That Windows Setup accepts
the file is checked on S8-24, not here.
"""

from __future__ import annotations

import hashlib
import importlib.util
import re
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "tools/build/make_windows_unattend.py"
FIRSTLOGON = ROOT / "guest/windows/tests/firstlogon.ps1"
NS = {"u": "urn:schemas-microsoft-com:unattend", "wcm": "http://schemas.microsoft.com/WMIConfig/2002/State"}
PASSWORD = "S3cret-Pass_for-test-only!"


def load_module():
    spec = importlib.util.spec_from_file_location("make_windows_unattend", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    sys.modules["make_windows_unattend"] = module
    spec.loader.exec_module(module)
    return module


gen = load_module()


def run_cli(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run([sys.executable, "-I", str(SCRIPT), *args], capture_output=True, text=True, check=False)


class GeneratorTestBase(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.tmp = Path(self._tmp.name)
        self.password_file = self.tmp / "secret"
        self.password_file.write_text(PASSWORD + "\n", encoding="utf-8")

    def generate(self, *extra: str, name: str = "out.xml") -> tuple[subprocess.CompletedProcess[str], Path]:
        out = self.tmp / name
        result = run_cli("--output", str(out), "--password-file", str(self.password_file), *extra)
        return result, out

    def parse(self, *extra: str) -> ET.Element:
        result, out = self.generate(*extra)
        self.assertEqual(result.returncode, 0, result.stderr)
        return ET.parse(out).getroot()


def settings(root: ET.Element, pass_name: str) -> ET.Element | None:
    for node in root.findall("u:settings", NS):
        if node.get("pass") == pass_name:
            return node
    return None


def component(root: ET.Element, pass_name: str, name: str) -> ET.Element:
    node = settings(root, pass_name)
    assert node is not None, pass_name
    for comp in node.findall("u:component", NS):
        if comp.get("name") == name:
            return comp
    raise AssertionError(f"component {name} not found in {pass_name}")


class StructureTest(GeneratorTestBase):
    def test_xml_parses_with_expected_passes_and_language(self) -> None:
        root = self.parse()
        self.assertEqual(root.tag, "{urn:schemas-microsoft-com:unattend}unattend")
        self.assertEqual([s.get("pass") for s in root.findall("u:settings", NS)], ["windowsPE", "specialize", "oobeSystem"])
        for pass_name, name in (
            ("windowsPE", "Microsoft-Windows-International-Core-WinPE"),
            ("oobeSystem", "Microsoft-Windows-International-Core"),
        ):
            intl = component(root, pass_name, name)
            self.assertEqual(intl.findtext("u:UILanguage", namespaces=NS), "en-US")
            self.assertEqual(intl.findtext("u:UserLocale", namespaces=NS), "en-US")
            self.assertEqual(intl.findtext("u:SystemLocale", namespaces=NS), "en-US")
            self.assertEqual(intl.findtext("u:InputLocale", namespaces=NS), "0409:00000409")

    def test_default_disk_index_and_partitions(self) -> None:
        root = self.parse()
        setup = component(root, "windowsPE", "Microsoft-Windows-Setup")
        self.assertIsNone(setup.find("u:DiskConfiguration", NS))
        os_image = setup.find("u:ImageInstall/u:OSImage", NS)
        self.assertEqual(os_image.findtext("u:InstallFrom/u:MetaData/u:Key", namespaces=NS), "/IMAGE/INDEX")
        self.assertEqual(os_image.findtext("u:InstallFrom/u:MetaData/u:Value", namespaces=NS), "6")
        self.assertEqual(os_image.findtext("u:InstallTo/u:DiskID", namespaces=NS), "0")
        self.assertEqual(os_image.findtext("u:InstallTo/u:PartitionID", namespaces=NS), "3")
        self.assertIsNone(os_image.find("u:InstallFrom/u:Path", NS))
        self.assertEqual(setup.findtext("u:UserData/u:AcceptEula", namespaces=NS), "true")

    def test_disk_id_size_and_image_index_parameters(self) -> None:
        root = self.parse("--disk-id", "2", "--disk-size-gib", "80", "--image-index", "4", "--image-path", "install.swm")
        setup = component(root, "windowsPE", "Microsoft-Windows-Setup")
        self.assertIsNone(setup.find("u:DiskConfiguration", NS))
        self.assertEqual(setup.findtext("u:ImageInstall/u:OSImage/u:InstallTo/u:DiskID", namespaces=NS), "2")
        self.assertEqual(setup.findtext("u:ImageInstall/u:OSImage/u:InstallFrom/u:MetaData/u:Value", namespaces=NS), "4")
        self.assertEqual(setup.findtext("u:ImageInstall/u:OSImage/u:InstallFrom/u:Path", namespaces=NS), "install.swm")
        check = setup.findtext("u:RunSynchronous/u:RunSynchronousCommand/u:Path", namespaces=NS)
        self.assertIn("call !p!!h! 2 80", check)

    def test_size_check_runs_in_windowspe_and_shuts_down_on_mismatch(self) -> None:
        root = self.parse()
        setup = component(root, "windowsPE", "Microsoft-Windows-Setup")
        commands = setup.findall("u:RunSynchronous/u:RunSynchronousCommand", NS)
        self.assertEqual(len(commands), 1)
        self.assertEqual(commands[0].findtext("u:Order", namespaces=NS), "1")
        path = commands[0].findtext("u:Path", namespaces=NS)
        self.assertIn("sources\\od8prep.cmd", path)
        self.assertIn("cmd /d /v:on /c", path)
        self.assertIn("if !n!==1 (call !p!!h! 0 64) else (for /l %z in (0,0,1) do @wpeutil shutdown)", path)

    def test_launcher_command_is_under_practical_length_bound(self) -> None:
        # This is a local bound, not a claimed schema limit for windowsPE Path.
        self.assertLess(len(gen.size_check_command(31, 1023)), 240)

    def test_disk_guard_uses_builtins_and_precedes_partitioning(self) -> None:
        helper = (ROOT / "tools/build/od8prep.cmd").read_text()
        self.assertNotIn("findstr /", helper.lower())
        self.assertIn('for /f "usebackq tokens=1-7"', helper)
        self.assertIn('if defined seen_%%b goto fail', helper)
        self.assertIn('for /f "delims=0123456789" %%h in ("%%b") do goto fail', helper)
        self.assertLess(helper.index('if not "%%c"=="Online" goto fail'), helper.index('echo clean'))
        self.assertLess(helper.index('if not "!disks!"=="3" goto fail'), helper.index('echo clean'))
        self.assertLess(helper.index('if not "!matches!"=="1" goto fail'), helper.index('echo clean'))
        self.assertLess(helper.index('if not "!target!"=="%~1" goto fail'), helper.index('echo clean'))

    def test_autologon_and_firstlogon(self) -> None:
        root = self.parse("--payload-label", "OD8PAYLOAD", "--payload-dir", "OD8")
        shell = component(root, "oobeSystem", "Microsoft-Windows-Shell-Setup")
        self.assertEqual(shell.findtext("u:AutoLogon/u:LogonCount", namespaces=NS), "1")
        self.assertEqual(shell.findtext("u:AutoLogon/u:Enabled", namespaces=NS), "true")
        self.assertEqual(shell.findtext("u:AutoLogon/u:Username", namespaces=NS), "od8")
        self.assertEqual(shell.findtext("u:AutoLogon/u:Password/u:Value", namespaces=NS), PASSWORD)
        self.assertEqual(shell.findtext("u:UserAccounts/u:LocalAccounts/u:LocalAccount/u:Group", namespaces=NS), "Administrators")
        commands = shell.findall("u:FirstLogonCommands/u:SynchronousCommand", NS)
        lines = [c.findtext("u:CommandLine", namespaces=NS) for c in commands]
        self.assertEqual([c.findtext("u:Order", namespaces=NS) for c in commands], ["1"])
        self.assertIn("/v AutoLogonCount /t REG_DWORD /d 0", lines[0])
        self.assertIn("if($LASTEXITCODE -ne 0){exit $LASTEXITCODE}", lines[0])
        self.assertLess(lines[0].index("AutoLogonCount"), lines[0].index("-FileSystemLabel 'OD8PAYLOAD'"))
        # DriveLetter is a Char: "$v.DriveLetter + ':\\...'" does not concatenate in PowerShell, so the path is built with -f.
        self.assertIn("powershell.exe -NoProfile -ExecutionPolicy Bypass -File ('{0}:\\OD8\\firstlogon.ps1' -f $v.DriveLetter)", lines[0])
        self.assertIsNone(re.search(r"DriveLetter\s*\+|\+\s*\$\w+\.DriveLetter", lines[0]), lines[0])
        for line in lines:
            self.assertNotIn(PASSWORD, line)
        for flag in ("HideEULAPage", "HideOnlineAccountScreens", "HideWirelessSetupInOOBE"):
            self.assertEqual(shell.findtext(f"u:OOBE/u:{flag}", namespaces=NS), "true")
        self.assertEqual(shell.findtext("u:OOBE/u:ProtectYourPC", namespaces=NS), "3")

    def test_boot_task_none_adds_the_switch_and_register_stays_byte_identical(self) -> None:
        default_result, default_out = self.generate(name="default.xml")
        register_result, register_out = self.generate("--boot-task", "register", name="register.xml")
        none_result, none_out = self.generate("--boot-task", "none", name="none.xml")
        for result in (default_result, register_result, none_result):
            self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(default_out.read_bytes(), register_out.read_bytes())
        default_text = default_out.read_text(encoding="utf-8")
        none_text = none_out.read_text(encoding="utf-8")
        self.assertNotIn("NoBootTask", default_text)
        self.assertEqual(none_text, default_text.replace("DriveLetter);exit", "DriveLetter) -NoBootTask;exit"))
        self.assertNotEqual(none_text, default_text)
        bad, _ = self.generate("--boot-task", "maybe", name="bad.xml")
        self.assertNotEqual(bad.returncode, 0)

    def test_device_encryption_modes(self) -> None:
        root = self.parse()
        node = component(root, "specialize", "Microsoft-Windows-SecureStartup-FilterDriver")
        self.assertEqual(node.findtext("u:PreventDeviceEncryption", namespaces=NS), "true")
        allowed = self.parse("--device-encryption", "allow")
        self.assertIsNone(settings(allowed, "specialize"))

    def test_no_product_key_or_bypass_in_output(self) -> None:
        result, out = self.generate()
        self.assertEqual(result.returncode, 0, result.stderr)
        text = out.read_text(encoding="utf-8")
        lowered = text.lower()
        for forbidden in ("ProductKey", "LabConfig", "BypassTPMCheck", "BypassSecureBootCheck", "BypassCPUCheck", "BypassNRO", "nonce",
                          "testsigning", "nointegritychecks"):
            self.assertNotIn(forbidden.lower(), lowered)


class DeterminismAndSecretTest(GeneratorTestBase):
    def test_compact_os_disable_is_explicit_and_auto_is_byte_identical(self) -> None:
        default, default_path = self.generate(name='default.xml')
        explicit, explicit_path = self.generate('--compact-os', 'auto', name='auto.xml')
        disabled, disabled_path = self.generate('--compact-os', 'disable', name='disable.xml')
        self.assertEqual((default.returncode, explicit.returncode, disabled.returncode), (0, 0, 0))
        self.assertEqual(default_path.read_bytes(), explicit_path.read_bytes())
        for path, expected in ((default_path, None), (disabled_path, 'false')):
            root = ET.parse(path).getroot()
            setup = component(root, 'windowsPE', 'Microsoft-Windows-Setup')
            self.assertEqual(setup.findtext('u:ImageInstall/u:OSImage/u:Compact', namespaces=NS), expected)
            self.assertEqual(len(root.findall('.//u:Compact', NS)), 0 if expected is None else 1)
        with self.assertRaises(gen.UnattendError):
            gen.build_unattend(gen.Options(password=PASSWORD, compact_os='unsupported'))

    def test_optional_product_key_selection_is_private_and_not_activation(self) -> None:
        key = 'AAAAA-BBBBB-CCCCC-DDDDD-EEEEE'  # Synthetic shape only; not a real key.
        key_file = self.tmp / 'private-key-file'
        key_file.write_text(key + '\n', encoding='ascii')
        result, out = self.generate('--product-key-file', str(key_file))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn(key, result.stdout + result.stderr)
        self.assertNotIn(str(key_file), result.stdout + result.stderr)
        self.assertEqual(out.stat().st_mode & 0o777, 0o600)
        root = ET.parse(out).getroot()
        setup = component(root, 'windowsPE', 'Microsoft-Windows-Setup')
        self.assertEqual(setup.findtext('u:UserData/u:ProductKey/u:Key', namespaces=NS), key)
        self.assertEqual(setup.findtext('u:UserData/u:ProductKey/u:WillShowUI', namespaces=NS), 'Never')
        shell = component(root, 'oobeSystem', 'Microsoft-Windows-Shell-Setup')
        self.assertIsNone(shell.find('u:ProductKey', NS))
        self.assertNotIn(key, repr(gen.Options(password=PASSWORD, product_key=key)))

    def test_invalid_product_key_does_not_expose_secret_or_path(self) -> None:
        key_file = self.tmp / 'sensitive-key-path'
        for bad in ('wrong-secret', 'aaaaa-bbbbb-ccccc-ddddd-eeeee', 'AAAAA-BBBBB-CCCCC-DDDDD-EEEE!', 'AAAAA-BBBBB-CCCCC-DDDDD-EEEEE\n\n'):
            key_file.write_text(bad, encoding='ascii')
            result, out = self.generate('--product-key-file', str(key_file))
            self.assertEqual(result.returncode, 2)
            self.assertFalse(out.exists())
            self.assertNotIn(bad.strip(), result.stdout + result.stderr)
            self.assertNotIn(str(key_file), result.stdout + result.stderr)
        with self.assertRaises(gen.UnattendError):
            gen.build_unattend(gen.Options(password=PASSWORD, product_key='invalid'))
        key_file.unlink()
        result, out = self.generate('--product-key-file', str(key_file))
        self.assertEqual(result.returncode, 2)
        self.assertFalse(out.exists())
        self.assertNotIn(str(key_file), result.stdout + result.stderr)

    def test_same_inputs_same_bytes_and_printed_hash_matches(self) -> None:
        first, out1 = self.generate(name="one.xml")
        second, out2 = self.generate(name="two.xml")
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertEqual(out1.read_bytes(), out2.read_bytes())
        digest = hashlib.sha256(out1.read_bytes()).hexdigest()
        self.assertIn(f"sha256: {digest}", first.stdout)
        self.assertEqual(re.findall(r"sha256: ([0-9a-f]{64})", second.stdout), [digest])

    def test_different_password_changes_hash(self) -> None:
        _, out1 = self.generate(name="one.xml")
        self.password_file.write_text(PASSWORD + "x", encoding="utf-8")
        _, out2 = self.generate(name="two.xml")
        self.assertNotEqual(hashlib.sha256(out1.read_bytes()).hexdigest(), hashlib.sha256(out2.read_bytes()).hexdigest())

    def test_password_not_in_stdout_or_stderr(self) -> None:
        result, out = self.generate()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn(PASSWORD, result.stdout)
        self.assertNotIn(PASSWORD, result.stderr)
        self.assertIn(PASSWORD, out.read_text(encoding="utf-8"))
        self.assertIn("PreventDeviceEncryption", result.stdout)  # the encryption note is printed

    def test_trailing_newline_of_password_file_is_stripped(self) -> None:
        self.assertEqual(gen.read_password(self.password_file), PASSWORD)
        self.password_file.write_bytes((PASSWORD + "\r\n").encode())
        self.assertEqual(gen.read_password(self.password_file), PASSWORD)

    def test_xml_special_characters_in_password_are_escaped(self) -> None:
        self.password_file.write_text('a<b>&"c\'', encoding="utf-8")
        root = self.parse()
        shell = component(root, "oobeSystem", "Microsoft-Windows-Shell-Setup")
        self.assertEqual(shell.findtext("u:AutoLogon/u:Password/u:Value", namespaces=NS), 'a<b>&"c\'')


class ErrorTest(GeneratorTestBase):
    def test_password_with_xml_invalid_characters_is_rejected(self) -> None:
        for bad in ("Zq\x01Kw", "Zq\x1fKw", "Zq" + chr(0xFFFE) + "Kw", "Zq" + chr(0xFFFF) + "Kw"):
            self.password_file.write_bytes(bad.encode("utf-8"))
            result, out = self.generate()
            self.assertEqual(result.returncode, 2, repr(bad))
            self.assertFalse(out.exists(), repr(bad))
            self.assertIn("XML 1.0", result.stderr)
            self.assertNotIn("Zq", result.stderr + result.stdout)  # password is not echoed
            self.assertNotIn("Kw", result.stderr + result.stdout)
        with self.assertRaises(gen.UnattendError):
            gen.validate_options(gen.Options(password="ab" + chr(0xD800) + "cd"))
        # tab is a valid XML 1.0 character
        gen.validate_options(gen.Options(password="ab\tcd"))

    def test_missing_and_empty_password_file(self) -> None:
        missing = run_cli("--output", str(self.tmp / "o.xml"), "--password-file", str(self.tmp / "nope"))
        self.assertEqual(missing.returncode, 2)
        self.assertIn("error:", missing.stderr)
        self.password_file.write_text("\n", encoding="utf-8")
        result, out = self.generate()
        self.assertEqual(result.returncode, 2)
        self.assertFalse(out.exists())

    def test_invalid_parameters_are_rejected(self) -> None:
        for bad in (("--disk-id", "-1"), ("--disk-size-gib", "0"), ("--disk-size-gib", "2048"), ("--image-index", "0"),
                    ("--payload-label", "BAD LABEL"), ("--payload-label", "WAYTOOLONGLABEL"), ("--user", "a b")):
            result, out = self.generate(*bad)
            self.assertEqual(result.returncode, 2, bad)
            self.assertFalse(out.exists(), bad)

    def test_nondefault_payload_settings_rejected_by_cli_and_library(self) -> None:
        for flag, value, field, supported in (
            ("--payload-label", "OD8TEST", "payload_label", "OD8PAYLOAD"),
            ("--payload-dir", "OTHER", "payload_dir", "OD8"),
        ):
            result, out = self.generate(flag, value)
            self.assertEqual(result.returncode, 2)
            self.assertFalse(out.exists())
            self.assertIn(supported, result.stderr)
            with self.assertRaisesRegex(gen.UnattendError, supported):
                gen.build_unattend(gen.Options(password=PASSWORD, **{field: value}))

    def test_output_inside_repository_outside_work_is_refused(self) -> None:
        target = ROOT / "tools/build/should_not_exist_autounattend.xml"
        result = run_cli("--output", str(target), "--password-file", str(self.password_file))
        self.assertEqual(result.returncode, 2)
        self.assertFalse(target.exists())
        self.assertIn("work/", result.stderr)

    def test_case_variant_of_repository_path_is_still_inside_the_repository(self) -> None:
        # APFS is case-insensitive by default: <ROOT in other case>/x must not slip past the check.
        base = Path(self._tmp.name).resolve()
        repo = base / "repo"
        (repo / "work").mkdir(parents=True)
        (repo / "docs").mkdir()
        if not (base / "REPO").exists():
            self.skipTest("file system is case-sensitive")
        saved = (gen.ROOT, gen.WORK_DIR)
        gen.ROOT, gen.WORK_DIR = repo, repo / "work"
        try:
            for bad in (base / "REPO" / "docs" / "o.xml", base / "repo" / "DOCS" / "o.xml", base / "Repo" / "new_dir" / "o.xml"):
                with self.assertRaises(gen.UnattendError, msg=str(bad)):
                    gen._check_not_in_git_tree(bad, "output")
            for good in (base / "REPO" / "WORK" / "o.xml", base / "repo" / "Work" / "sub" / "o.xml", base / "elsewhere" / "o.xml"):
                gen._check_not_in_git_tree(good, "output")
        finally:
            gen.ROOT, gen.WORK_DIR = saved

    def test_help(self) -> None:
        result = run_cli("--help")
        self.assertEqual(result.returncode, 0)
        self.assertIn("--password-file", result.stdout)


class FirstLogonScriptStaticTest(unittest.TestCase):
    """Static checks only: no PowerShell is available on the host."""

    @classmethod
    def setUpClass(cls) -> None:
        cls.text = FIRSTLOGON.read_text(encoding="utf-8")

    def test_marker_format_and_phases(self) -> None:
        self.assertIn("'OD8 {0} {1} {2} {3}'", self.text)
        for phase in ("'firstlogon'", "'boot'", "'shutdown'"):
            self.assertIn(phase, self.text)

    def test_task_and_shutdown(self) -> None:
        self.assertIn("$TaskName = 'OD8Boot'", self.text)
        self.assertIn("New-ScheduledTaskTrigger -AtStartup", self.text)
        self.assertIn("-UserId 'SYSTEM'", self.text)
        self.assertIn("shutdown.exe /s /t 0", self.text)
        self.assertIn("Flush($true)", self.text)

    def test_nonce_is_checked_strictly(self) -> None:
        # 128 bits as 32 lowercase hex digits; -cnotmatch (case-sensitive) and \z (no trailing LF).
        self.assertIn("-cnotmatch '^[0-9a-f]{32}\\z'", self.text)
        self.assertNotIn("\\S{1,256}", self.text)

    def test_drive_letter_is_never_concatenated(self) -> None:
        # DriveLetter is a Char: "+" with a string does not work in PowerShell; paths are built with -f.
        self.assertIsNone(re.search(r"DriveLetter\s*\+|\+\s*\$\w+\.DriveLetter", self.text))
        self.assertIn("('{0}:\\__DIR__\\__SCRIPT__' -f $v.DriveLetter)", self.text)

    def test_hash_uses_dotnet_cryptography(self) -> None:
        self.assertIn("[System.Security.Cryptography.SHA256]::Create()", self.text)
        for external in ("certutil", "Get-FileHash", "sha256sum"):
            self.assertNotIn(external, self.text)

    def test_no_secrets(self) -> None:
        lowered = self.text.lower()
        for word in ("password", "productkey", "product key", "labconfig"):
            self.assertNotIn(word, lowered)

    def test_braces_and_parentheses_balanced_outside_strings(self) -> None:
        text = re.sub(r"<#.*?#>", "", self.text, flags=re.S)
        text = re.sub(r"@'\n.*?\n'@", "", text, flags=re.S)
        text = re.sub(r'"(?:[^"\\\n]|\\.|\x60.)*"', '""', text)
        text = re.sub(r"'[^'\n]*'", "''", text)
        text = re.sub(r"#[^\n]*", "", text)
        for opener, closer in (("{", "}"), ("(", ")"), ("[", "]")):
            self.assertEqual(text.count(opener), text.count(closer), opener)


if __name__ == "__main__":
    unittest.main()
