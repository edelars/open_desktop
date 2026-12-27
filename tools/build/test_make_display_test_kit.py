import hashlib
import json
import tempfile
import unittest
import zipfile
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import make_display_test_kit as kit


def make_pe(*, certificate: bool = False) -> bytes:
    data = bytearray(512)
    data[:2] = b"MZ"
    data[0x3C:0x40] = (0x80).to_bytes(4, "little")
    data[0x80:0x84] = b"PE\0\0"
    optional = 0x80 + 24
    data[0x80 + 20:0x80 + 22] = (224).to_bytes(2, "little")
    data[optional:optional + 2] = (0x10B).to_bytes(2, "little")
    data[optional + 92:optional + 96] = (16).to_bytes(4, "little")
    if certificate:
        data[optional + 96 + 8 * 4:optional + 96 + 8 * 4 + 4] = (480).to_bytes(4, "little")
        data[optional + 96 + 8 * 4 + 4:optional + 96 + 8 * 4 + 8] = (32).to_bytes(4, "little")
    return bytes(data)


class DisplayTestKitTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.source = self.root / "source"
        self.source.mkdir()
        (self.source / "oddisplay.sys").write_bytes(make_pe())
        (self.source / "oddisplay.inf").write_text("[Version]\n", encoding="ascii")
        (self.source / "odresize.exe").write_bytes(make_pe())
        self.wdk_zip = self.root / "wdk.zip"
        self.sdk_zip = self.root / "sdk.zip"
        self.image = self.root / "od-image-tool"
        self.image.write_bytes(b"image tool")
        self.disk = self.root / "new-disk.raw"
        self.readme = self.root / "instructions.txt"
        self.readme.write_text("User instructions\n", encoding="utf-8")
        self.wdk_files = {"kits/x86/Inf2Cat.exe": "fake/Inf2Cat.exe",
                          "WDK-LICENSE.txt": "LICENSE.txt"}
        self.sdk_files = {"kits/x64/signtool.exe": "fake/signtool.exe"}
        self.repo_files = {"tools/build/prepare_display_test.ps1": self.root / "prepare.ps1",
                           "tools/build/build_display_package_wdk.ps1": self.root / "build.ps1",
                           "guest/windows/drivers/display/install-display.ps1": self.root / "install.ps1"}
        for source in self.repo_files.values():
            source.write_text("script", encoding="ascii")
        self._write_archive(self.wdk_zip, kit.WDK_ID, kit.WDK_VERSION,
                            {"fake/Inf2Cat.exe": b"inf2cat", "LICENSE.txt": b"WDK license"})
        self._write_archive(self.sdk_zip, kit.SDK_ID, kit.SDK_VERSION,
                            {"fake/signtool.exe": b"signtool"})
        self.wdk_hash = hashlib.sha256(self.wdk_zip.read_bytes()).hexdigest()
        self.sdk_hash = hashlib.sha256(self.sdk_zip.read_bytes()).hexdigest()

    def tearDown(self):
        self.temporary.cleanup()

    @staticmethod
    def _write_archive(path, package_id, version, files):
        with zipfile.ZipFile(path, "w") as archive:
            archive.writestr("package.nuspec", f"<package><id>{package_id}</id><version>{version}</version></package>")
            for name, content in files.items():
                archive.writestr(name, content)

    def _copy_kit(self):
        with patch.multiple(kit, WDK_FILES=self.wdk_files, SDK_FILES=self.sdk_files,
                            KIT_REPO_FILES=self.repo_files, WDK_SHA256=self.wdk_hash,
                            SDK_SHA256=self.sdk_hash):
            stage = self.root / "stage"
            stage.mkdir()
            hashes = kit.copy_kit(self.source, self.wdk_zip, self.sdk_zip, self.readme, stage)
        return stage, hashes

    def test_builds_explicit_manifest_and_keeps_certification_claim_bounded(self):
        stage, hashes = self._copy_kit()
        self.assertIn("OD8/driver/oddisplay.sys", hashes)
        self.assertEqual((stage / "OD8/START.txt").read_text(encoding="utf-8"), "User instructions\n")
        manifest = {
            "comment": kit.KIT_COMMENT,
            "files": [{"path": path, "source": path, "sha256": digest}
                      for path, digest in sorted(hashes.items())],
        }
        self.assertIn("not a WDK-certified driver package", manifest["comment"])
        for row in manifest["files"]:
            self.assertEqual(kit.delivery.digest(stage / row["source"]), row["sha256"])

    def test_wrong_archive_hash_fails_before_staging_output(self):
        with patch.multiple(kit, WDK_FILES=self.wdk_files, SDK_FILES=self.sdk_files,
                            KIT_REPO_FILES=self.repo_files, WDK_SHA256="0" * 64,
                            SDK_SHA256=self.sdk_hash):
            with self.assertRaisesRegex(kit.KitError, "SHA-256 mismatch"):
                kit.copy_kit(self.source, self.wdk_zip, self.sdk_zip, self.readme, self.root / "stage")

    def test_archive_replacement_after_private_copy_does_not_change_validated_input(self):
        copy_regular = kit.delivery.copy_regular

        def replace_original_after_snapshot(source, destination):
            copy_regular(source, destination)
            if source == self.wdk_zip:
                self._write_archive(self.wdk_zip, kit.WDK_ID, kit.WDK_VERSION,
                                    {"fake/Inf2Cat.exe": b"replacement", "LICENSE.txt": b"replacement"})

        with patch.object(kit.delivery, "copy_regular", side_effect=replace_original_after_snapshot), \
                patch.multiple(kit, WDK_FILES=self.wdk_files, SDK_FILES=self.sdk_files,
                               KIT_REPO_FILES=self.repo_files, WDK_SHA256=self.wdk_hash,
                               SDK_SHA256=self.sdk_hash):
            stage = self.root / "stage-after-replacement"
            stage.mkdir()
            hashes = kit.copy_kit(self.source, self.wdk_zip, self.sdk_zip, self.readme, stage)

        self.assertEqual((stage / "OD8/kits/x86/Inf2Cat.exe").read_bytes(), b"inf2cat")
        self.assertEqual((stage / "OD8/WDK-LICENSE.txt").read_bytes(), b"WDK license")
        self.assertIn("OD8/kits/x64/signtool.exe", hashes)

    def test_extra_source_file_is_rejected_as_possible_secret_or_payload(self):
        (self.source / "secret.pfx").write_bytes(b"private key")
        with self.assertRaises(kit.delivery.DeliveryError):
            self._copy_kit()

    def test_signed_input_is_rejected_even_if_certificate_bytes_are_present(self):
        (self.source / "oddisplay.sys").write_bytes(make_pe(certificate=True))
        with self.assertRaisesRegex(kit.KitError, "signed driver input"):
            self._copy_kit()

    def test_image_tool_receives_manifest_and_disk_must_be_new(self):
        def image_tool_call(command, check=False):
            self.assertEqual(command[1], "make-data-disk")
            manifest_path = Path(command[2])
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            self.assertEqual(manifest["comment"], kit.KIT_COMMENT)
            self.assertTrue(all((manifest_path.parent / row["source"]).is_file()
                                and kit.delivery.digest(manifest_path.parent / row["source"])
                                == row["sha256"] for row in manifest["files"]))
            self.assertEqual({row["path"] for row in manifest["files"]},
                             {row["source"] for row in manifest["files"]})
            Path(command[3]).write_bytes(b"synthetic raw disk")
            return SimpleNamespace(returncode=0)

        with patch.multiple(kit, WDK_FILES=self.wdk_files, SDK_FILES=self.sdk_files,
                            KIT_REPO_FILES=self.repo_files, WDK_SHA256=self.wdk_hash,
                            SDK_SHA256=self.sdk_hash), \
                patch.object(kit.delivery.subprocess, "run", side_effect=image_tool_call):
            kit.make_disk(self.source, self.wdk_zip, self.sdk_zip, self.image, self.disk, self.readme)
            self.assertEqual(self.disk.read_bytes(), b"synthetic raw disk")
            with self.assertRaisesRegex(kit.KitError, "refusing to replace"):
                kit.make_disk(self.source, self.wdk_zip, self.sdk_zip, self.image, self.disk, self.readme)


if __name__ == "__main__":
    unittest.main()
