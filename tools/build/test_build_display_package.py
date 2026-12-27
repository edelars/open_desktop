import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import build_display_package as package


class DisplayPackageTests(unittest.TestCase):
    def test_layout_requires_fixed_regular_inputs(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "source"
            output = root / "output"
            source.mkdir()
            for name in package.FILES:
                (source / name).write_bytes(name.encode())
            package.validate_layout(source, output)
            (source / "oddisplay.inf").unlink()
            with self.assertRaisesRegex(package.PackageError, "regular"):
                package.validate_layout(source, output)

    def test_refuses_existing_output(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "source"
            output = root / "output"
            source.mkdir()
            output.mkdir()
            for name in package.FILES:
                (source / name).write_bytes(name.encode())
            (output / "oddisplay.sys").write_bytes(b"existing")
            with self.assertRaisesRegex(package.PackageError, "output directory must be new"):
                package.validate_layout(source, output)
            self.assertEqual((output / "oddisplay.sys").read_bytes(), b"existing")

    def test_verify_rejects_tampered_package_before_signature_tool(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            values = {name: b"input-" + name.encode() for name in (*package.FILES,
                                                                     package.CERT_NAME,
                                                                     package.INSTALLER_NAME)}
            for name, data in values.items():
                (root / name).write_bytes(data)
            manifest = {
                "format": "open-desktop-test-driver-package-v1",
                "files": {name: {"sha256": package.sha256(root / name)} for name in package.FILES},
                package.CERT_NAME: {"sha256": package.sha256(root / package.CERT_NAME)},
                package.INSTALLER_NAME: {"sha256": package.sha256(root / package.INSTALLER_NAME)},
            }
            (root / package.MANIFEST_NAME).write_text(json.dumps(manifest), encoding="utf-8")
            (root / "oddisplay.sys").write_bytes(b"tampered")
            with patch.object(package, "executable") as executable:
                with self.assertRaisesRegex(package.PackageError, "hash mismatch: oddisplay.sys"):
                    package.verify(root)
                executable.assert_not_called()


if __name__ == "__main__":
    unittest.main()
