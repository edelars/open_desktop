#!/usr/bin/env python3
"""Serial ad-hoc process fixture; this never establishes Developer ID trust."""
import hashlib
import json
import os
from pathlib import Path
import plistlib
import select
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]


def run(*args, expect=0, env=None, error=None):
    result = subprocess.run([str(a) for a in args], text=True, capture_output=True, env=env, timeout=20)
    if (result.returncode == 0) != (expect == 0):
        raise RuntimeError(f"{args}: exit {result.returncode}\n{result.stdout}\n{result.stderr}")
    if error is not None and error not in result.stderr:
        raise RuntimeError(f"unexpected rejection for {args}: {result.stderr}")
    if expect != 0:
        print(result.stderr.strip())
    return result


def aba(helper, app, valid, held, args, expected, replace_helper=False):
    ready_r, ready_w = os.pipe()
    resume_r, resume_w = os.pipe()
    env = dict(os.environ, FIXTURE_READY_FD=str(ready_w), FIXTURE_RESUME_FD=str(resume_r))
    proc = subprocess.Popen([str(helper), *args], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            text=True, env=env, pass_fds=(ready_w, resume_r))
    os.close(ready_w)
    os.close(resume_r)
    a_inode, b_inode = app.stat().st_ino, valid.stat().st_ino
    def wait_for(byte):
        if not select.select([ready_r], [], [], 20)[0] or os.read(ready_r, 1) != byte:
            raise RuntimeError(f"fixture handshake {byte!r} failed")
    try:
        wait_for(b'A')
        if replace_helper:
            replacement = held.parent / 'replacement-helper'
            shutil.copy2(helper, replacement)
            with replacement.open('ab') as stream:
                stream.write(b'not the running executable')
            assert hashlib.sha256(replacement.read_bytes()).digest() != hashlib.sha256(helper.read_bytes()).digest()
            os.replace(replacement, helper)
        app.rename(held)
        valid.rename(app)
        assert held.stat().st_ino == a_inode and app.stat().st_ino == b_inode
        os.write(resume_w, b'1')
        wait_for(b'B')
        app.rename(valid)
        held.rename(app)
        assert app.stat().st_ino == a_inode and valid.stat().st_ino == b_inode
        os.write(resume_w, b'2')
        stdout, stderr = proc.communicate(timeout=20)
        if expected == 'verified':
            assert proc.returncode == 0 and stdout.strip() == 'verified 1.0', (stdout, stderr)
        else:
            assert proc.returncode != 0 and expected in stderr, (stdout, stderr)
    finally:
        if proc.poll() is None:
            proc.kill()
        proc.communicate()
        os.close(ready_r)
        os.close(resume_w)
        if held.exists():
            if app.exists():
                app.rename(valid)
            held.rename(app)


def main():
    with tempfile.TemporaryDirectory(prefix="od-tools-trust-") as temporary:
        root = Path(temporary)
        module = root / "module"
        module.mkdir()
        (module / "pin.h").write_text("int vmhost_copy_catalog_pin(unsigned char out_pin[32]);\n")
        (module / "module.modulemap").write_text('module ODHostABI { header "pin.h" export * }\n')
        names = ("OpenDesktopClipboardBridge.exe", "OpenDesktopGuestAgent.exe", "install.ps1")
        rows = []
        for i, name in enumerate(names):
            payload = f"synthetic tool {i}".encode()
            (root / f"tool{i}").write_bytes(payload)
            rows.append({"path": "ODTOOLS/WINDOWS/X64/" + name,
                         "source": f"tool{i}", "sha256": hashlib.sha256(payload).hexdigest()})
        manifest = root / "manifest.json"
        manifest.write_text(json.dumps({"version": 1, "release": "1.0", "target": "windows-x64", "files": rows}))
        image = root / "tools.raw"
        run(ROOT / "target/debug/od-image-tool", "make-tools-disk", manifest, image)
        image_bytes = image.read_bytes()
        catalog = {"version": 1, "release": "1.0", "target": "windows-x64",
                   "image": {"path": "tools.raw", "size": len(image_bytes), "sha256": hashlib.sha256(image_bytes).hexdigest()},
                   "files": [{"path": row["path"], "sha256": row["sha256"]} for row in rows]}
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
        shutil.copyfile(image, resource / "tools.raw")
        mismatched_resource = resource.parent / "2.0"
        mismatched_resource.mkdir()
        (mismatched_resource / "catalog.json").write_bytes(data)
        shutil.copyfile(image, mismatched_resource / "tools.raw")
        other_resource = contents / "Resources" / "unrelated.txt"
        other_resource.write_text("original")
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
        assert source.count("private static func verify(release: String, helperRequirement:") == 1
        source = source.replace("private static func verify(release: String, helperRequirement:", "static func verify(release: String, helperRequirement:")
        # Hooks exist only in the temporary test copy, never in product source.
        source += '''
private func fixturePause(_ marker: UInt8) {
    guard let ready = ProcessInfo.processInfo.environment["FIXTURE_READY_FD"].flatMap(Int32.init),
          let resume = ProcessInfo.processInfo.environment["FIXTURE_RESUME_FD"].flatMap(Int32.init) else { return }
    var value = marker
    guard write(ready, &value, 1) == 1, read(resume, &value, 1) == 1 else { exit(90) }
}
'''
        assert source.count('        let contentsFD = try openDirectory(appFD, "Contents")') == 1
        assert source.count('        let resourcesFD = try openDirectory(contentsFD, "Resources")') == 1
        source = source.replace('        let contentsFD = try openDirectory(appFD, "Contents")',
                                '        fixturePause(65)\n        let contentsFD = try openDirectory(appFD, "Contents")')
        source = source.replace('        let resourcesFD = try openDirectory(contentsFD, "Resources")',
                                '        fixturePause(66)\n        let resourcesFD = try openDirectory(contentsFD, "Resources")')
        assert source.count("        return AuthenticatedToolsCatalog(catalog: catalog, bytes: bytes, rawFD: rawFD)") == 1
        source = source.replace("        return AuthenticatedToolsCatalog(catalog: catalog, bytes: bytes, rawFD: rawFD)",
                                "        try fixtureSnapshot(releaseFD, catalog)\n        return AuthenticatedToolsCatalog(catalog: catalog, bytes: bytes, rawFD: rawFD)")
        source += (ROOT / "tools/build/tools_trust_snapshot_fixture.swift").read_text()
        fixture_source = root / "ToolsBundleVerifier.swift"
        fixture_source.write_text(source)
        env = dict(os.environ, CLANG_MODULE_CACHE_PATH=str(root / "cache"))
        def build_signed(catalog_bytes):
            catalog_path.write_bytes(catalog_bytes)
            pin.write_bytes(hashlib.sha256(catalog_bytes).digest())
            run("xcrun", "swiftc", "-num-threads", "1", "-I", module,
                ROOT / "apps/vmhost/Sources/ToolsCatalog.swift", fixture_source,
                ROOT / "tools/build/tools_trust_fixture.swift", obj, ROOT / "target/debug/examples/libtools_trust_snapshot_fixture.a", "-Xlinker", "-sectcreate", "-Xlinker", "__TEXT",
                "-Xlinker", "__od_catalog", "-Xlinker", pin, "-framework", "AudioToolbox", "-o", helper, env=env)
            shutil.copy2(helper, contents / "MacOS" / "Fixture")
            run("codesign", "--force", "--sign", "-", "--identifier", "org.opendesktop.fixture.helper", helper)
            run("codesign", "--force", "--sign", "-", app)

        def encode(value):
            return (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode()

        wrong_size = json.loads(data)
        wrong_size["image"]["size"] += 512
        build_signed(encode(wrong_size))
        run(helper, expect=1, error="capture(6)")
        wrong_file = json.loads(data)
        wrong_file["files"][0]["sha256"] = "00" * 32
        build_signed(encode(wrong_file))
        run(helper, expect=1, error="capture(5)")
        print("PASS: authenticated wrong image size and file hash rejected before attach")
        build_signed(data)
        run(helper, env=dict(env, FIXTURE_SNAPSHOT_MODE="descriptors"))
        print("PASS: writable and directory descriptors rejected; sought read-only descriptor captured from zero")
        run(helper, env=dict(env, FIXTURE_SNAPSHOT_MODE="mutation"))
        print("PASS: owned snapshot survives pathname replacement and inode mutation; write denied and flush succeeds")
        (resource / "tools.raw").unlink()
        (resource / "old.raw").unlink()
        shutil.copyfile(image, resource / "tools.raw")
        run("codesign", "--force", "--sign", "-", app)
        result = run(helper)
        assert result.stdout.strip() == "verified 1.0", result.stdout
        print("PASS: real helper, loaded pin, catalog and ad-hoc requirements")
        run(helper, "wrong-release", expect=1, error="rejected: releaseUnavailable")
        run(helper, "missing-release", expect=1, error="rejected: releaseUnavailable")
        run(helper, "wrong-helper", expect=1, error="rejected: security(")
        run(helper, "wrong-app", expect=1, error="rejected: security(")
        print("PASS: wrong helper and app requirements rejected")
        valid = root / "Valid.app"
        held = root / "Held.app"
        shutil.copytree(app, valid, symlinks=True)
        other_resource.write_text("corrupted unrelated sealed resource")
        run(helper, expect=1, error="rejected: security(")
        for args in ([], ["no-static"]):
            aba(helper, app, valid, held, args, 'verified')
            catalog_path.write_bytes(data + b'corrupt')
            aba(helper, app, valid, held, args, 'pinMismatch')
            catalog_path.write_bytes(data)
            raw_path = resource / 'tools.raw'
            raw_path.write_bytes(bytes([image_bytes[0] ^ 1]) + image_bytes[1:])
            aba(helper, app, valid, held, args, 'image_hash_mismatch')
            raw_path.write_bytes(image_bytes)
        aba(helper, app, valid, held, [], 'verified', replace_helper=True)
        print("PASS: A/B/A static filter on/off, catalog pin and running helper identity")
        shutil.copy2(valid / 'Contents/Helpers/od-vmhost', helper)
        other_resource.write_text("original")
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
        # Compile the actual owner with a private, temporary trust substitution and
        # a deterministic post-capture pause. Product sources expose neither hook.
        catalog_path.unlink()
        catalog_path.write_bytes(data)
        raw_path.write_bytes(image_bytes)
        (module / "pin.h").write_text('#include "' + str(ROOT / "apps/vmhost/Sources/ODHostABI/include/VMHostABI.h") + '"\n')
        owner_source = (ROOT / "apps/vmhost/Sources/PreparedToolsMediaOwner.swift").read_text()
        assert owner_source.count("try ToolsCatalogTrust.production(release: releaseSelector)") == 1
        owner_source = owner_source.replace("try ToolsCatalogTrust.production(release: releaseSelector)", "try fixtureCandidate(release: releaseSelector)")
        owner_copy = root / "PreparedToolsMediaOwner.swift"
        owner_copy.write_text(owner_source)
        verifier = (ROOT / "apps/vmhost/Sources/ToolsBundleVerifier.swift").read_text()
        verifier = verifier.replace("private static func verify(release: String, helperRequirement:", "static func verify(release: String, helperRequirement:")
        fixture_source.write_text(verifier)
        run("xcrun", "swiftc", "-num-threads", "1", "-I", module,
            ROOT / "apps/vmhost/Sources/ToolsCatalog.swift", fixture_source, owner_copy,
            ROOT / "tools/build/tools_media_owner_fixture.swift", obj, ROOT / "target/debug/libod_host.a",
            "-Xlinker", "-sectcreate", "-Xlinker", "__TEXT", "-Xlinker", "__od_catalog", "-Xlinker", pin,
            "-framework", "AudioToolbox", "-framework", "Security", "-framework", "SystemConfiguration", "-o", helper, env=env)
        shutil.copy2(helper, contents / "MacOS" / "Fixture")
        run("codesign", "--force", "--sign", "-", "--identifier", "org.opendesktop.fixture.helper", helper)
        run("codesign", "--force", "--sign", "-", app)
        print(run(helper).stdout.strip())


if __name__ == "__main__":
    main()
