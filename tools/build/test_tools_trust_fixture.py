#!/usr/bin/env python3
"""Serial ad-hoc process fixture; this never establishes Developer ID trust."""
import hashlib
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]


def run(*args, expect=0, env=None, error=None):
    result = subprocess.run([str(a) for a in args], text=True, capture_output=True, env=env)
    if (result.returncode == 0) != (expect == 0):
        raise RuntimeError(f"{args}: exit {result.returncode}\n{result.stdout}\n{result.stderr}")
    if error is not None and error not in result.stderr:
        raise RuntimeError(f"unexpected rejection for {args}: {result.stderr}")
    if expect != 0:
        print(result.stderr.strip())
    return result


def main():
    with tempfile.TemporaryDirectory(prefix="od-tools-trust-") as temporary:
        root = Path(temporary)
        module = root / "module"
        module.mkdir()
        (module / "pin.h").write_text("int vmhost_copy_catalog_pin(unsigned char out_pin[32]);\n")
        (module / "module.modulemap").write_text('module ODHostABI { header "pin.h" export * }\n')
        catalog = {"version": 1, "release": "1.0", "target": "windows-x64",
                   "image": {"path": "tools.raw", "size": 512, "sha256": "a" * 64},
                   "files": [{"path": "ODTOOLS/WINDOWS/X64/" + path, "sha256": "a" * 64}
                             for path in ("OpenDesktopClipboardBridge.exe", "OpenDesktopGuestAgent.exe", "install.ps1")]}
        data = (json.dumps(catalog, sort_keys=True, separators=(",", ":")) + "\n").encode()
        pin = root / "pin"
        pin.write_bytes(hashlib.sha256(data).digest())
        app = root / "Fixture.app"
        contents = app / "Contents"
        helpers = contents / "Helpers"
        resource = contents / "Resources" / "GuestTools" / "1.0"
        helpers.mkdir(parents=True)
        (contents / "MacOS").mkdir()
        resource.mkdir(parents=True)
        catalog_path = resource / "catalog.json"
        catalog_path.write_bytes(data)
        with (contents / "Info.plist").open("wb") as output:
            plistlib.dump({"CFBundleIdentifier": "org.opendesktop.fixture.app", "CFBundleName": "Fixture",
                           "CFBundleExecutable": "Fixture", "CFBundlePackageType": "APPL"}, output)
        obj = root / "pin.o"
        run("xcrun", "clang", "-c", "-I", ROOT / "apps/vmhost/Sources/ODHostABI/include",
            ROOT / "apps/vmhost/Sources/ODHostABI/ODHostABI.c", "-o", obj)
        helper = helpers / "od-vmhost"
        # Change only visibility in a temporary copy: release products have no
        # policy injection API, regardless of compiler flags.
        source = (ROOT / "apps/vmhost/Sources/ToolsBundleVerifier.swift").read_text()
        assert source.count("private enum ToolsBundleVerifier {") == 1
        assert source.count("private static func verify(helperRequirement:") == 1
        source = source.replace("private enum ToolsBundleVerifier {", "enum ToolsBundleVerifier {")
        source = source.replace("private static func verify(helperRequirement:", "static func verify(helperRequirement:")
        fixture_source = root / "ToolsBundleVerifier.swift"
        fixture_source.write_text(source)
        env = dict(os.environ, CLANG_MODULE_CACHE_PATH=str(root / "cache"))
        run("xcrun", "swiftc", "-num-threads", "1", "-I", module,
            ROOT / "apps/vmhost/Sources/ToolsCatalog.swift", fixture_source,
            ROOT / "tools/build/tools_trust_fixture.swift", obj, "-Xlinker", "-sectcreate", "-Xlinker", "__TEXT",
            "-Xlinker", "__od_catalog", "-Xlinker", pin, "-o", helper, env=env)
        shutil.copy2(helper, contents / "MacOS" / "Fixture")
        run("codesign", "--force", "--sign", "-", "--identifier", "org.opendesktop.fixture.helper", helper)
        run("codesign", "--force", "--sign", "-", app)
        result = run(helper)
        assert result.stdout.strip() == "verified 1.0", result.stdout
        print("PASS: real helper, loaded pin, catalog and ad-hoc requirements")
        run(helper, "wrong-helper", expect=1, error="rejected: security(")
        run(helper, "wrong-app", expect=1, error="rejected: security(")
        print("PASS: wrong helper and app requirements rejected")
        catalog_path.write_bytes(data + b"corrupt")
        run(helper, expect=1, error="rejected: security(")
        print("PASS: changed sealed catalog rejected")
        run("codesign", "--force", "--sign", "-", app)
        run(helper, expect=1, error="rejected: pinMismatch")
        print("PASS: re-sealed catalog with wrong loaded pin rejected")
        catalog_path.unlink()
        (resource / "real.json").write_bytes(data)
        catalog_path.symlink_to("real.json")
        run("codesign", "--force", "--sign", "-", app)
        run(helper, expect=1, error="rejected: io")
        print("PASS: catalog symlink rejected")


if __name__ == "__main__":
    main()
