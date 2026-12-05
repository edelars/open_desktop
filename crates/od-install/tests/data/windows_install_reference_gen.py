#!/usr/bin/env python3
"""Regenerate the reference data that crates/od-install is compared against.

Both files are made by calling the functions of tests/compat/windows_install.py
(S8-24), the reference the Rust crate ports; nothing is started: the runner is
never executed (subprocess and run_attempt are replaced) and all inputs are tiny
fake files in a temporary directory.

* marker_cases.json: `verify_markers` results for byte strings of markers.
* launch_argv_reference.json: the `boot-firmware` argv of `launch_install` and
  `launch_boot` for several option sets. The temporary directory is written as
  `/R`; the layout below is the one tests/launch_plan.rs rebuilds.

Usage: python3 windows_install_reference_gen.py <repo-root>
"""
import hashlib
import json
import os
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

repo = Path(sys.argv[1]).resolve()
sys.path.insert(0, str(repo / "tests/compat"))
import windows_install as m  # noqa: E402

here = Path(__file__).resolve().parent

# ---------------------------------------------------------------- markers
NONCE = "0123456789abcdef0123456789abcdef"
OTHER = "fedcba9876543210fedcba9876543210"
BUILD = "26100.1234"
BUILD_HASH = hashlib.sha256(BUILD.encode()).hexdigest()


def marker(phase, status="ok", value=BUILD_HASH, nonce=NONCE, eol=b"\n"):
    return f"OD8 {nonce} {phase} {status} {value}".encode() + eol


def with_shutdown(prefix, **kw):
    return prefix + marker("shutdown", value=hashlib.sha256(prefix).hexdigest(), **kw)


first = marker("firstlogon")
boot = marker("boot")
cases = {
    "good_firstlogon_shutdown": (with_shutdown(first), ("firstlogon", "shutdown")),
    "good_firstlogon_only": (first, ("firstlogon",)),
    "good_firstlogon_then_shutdown_not_required": (with_shutdown(first), ("firstlogon",)),
    "good_boot_shutdown": (with_shutdown(boot), ("boot", "shutdown")),
    "empty": (b"", ("firstlogon",)),
    "foreign_nonce": (marker("firstlogon", nonce=OTHER), ("firstlogon",)),
    "own_and_foreign": (marker("firstlogon", nonce=OTHER) + first, ("firstlogon",)),
    "unterminated_last_line": (first[:-1], ("firstlogon",)),
    "truncated_mid_line": (first[:40], ("firstlogon",)),
    "truncated_hash": (first[:-10] + b"\n", ("firstlogon",)),
    "duplicate_firstlogon": (first + first, ("firstlogon",)),
    "reordered": (with_shutdown(b"") + first, ("firstlogon", "shutdown")),
    "wrong_build_hash": (marker("firstlogon", value="f" * 64), ("firstlogon",)),
    "boot_where_firstlogon_required": (boot, ("firstlogon",)),
    "fail_status": (marker("firstlogon", status="fail"), ("firstlogon",)),
    "fail_status_wrong_hash_not_checked": (marker("firstlogon", status="fail", value="f" * 64), ("firstlogon",)),
    "ok_and_fail": (first + marker("firstlogon", status="fail"), ("firstlogon",)),
    "crlf_lines": (marker("firstlogon", eol=b"\r\n"), ("firstlogon",)),
    "lone_cr_terminator": (marker("firstlogon", eol=b"\r"), ("firstlogon",)),
    "lone_cr_inside": (b"junk\r" + first, ("firstlogon",)),
    "uppercase_hex": (marker("firstlogon", value="F" * 64), ("firstlogon",)),
    "extra_field": (first[:-1] + b" x\n", ("firstlogon",)),
    "double_space": (first.replace(b" firstlogon", b"  firstlogon"), ("firstlogon",)),
    "unknown_phase": (marker("reboot"), ("firstlogon",)),
    "leading_space": (b" " + first, ("firstlogon",)),
    "blank_lines": (b"\n" + first + b"\n", ("firstlogon",)),
    "shutdown_wrong_prefix_hash": (first + marker("shutdown", value="a" * 64), ("firstlogon", "shutdown")),
    "shutdown_failed": (first + marker("shutdown", status="fail", value=hashlib.sha256(first).hexdigest()), ("firstlogon", "shutdown")),
    "app_phase_ok": (first + marker("app:node-1.2", value="1" * 64), ("firstlogon",)),
    "app_phase_name_too_long": (first + marker("app:" + "a" * 33, value="1" * 64), ("firstlogon",)),
    "app_phase_bad_first_char": (first + marker("app:-x", value="1" * 64), ("firstlogon",)),
    "build_and_update_phases": (first + marker("build", value="2" * 64) + marker("update", value="3" * 64), ("firstlogon",)),
    "firstlogon_after_boot_required_both": (boot + first, ("firstlogon", "boot")),
    "both_in_order": (first + boot, ("firstlogon", "boot")),
    "no_required_phases": (first, ()),
    "garbage": (b"\x00\xff\xfe binary", ("firstlogon",)),
}
marker_cases = []
for name, (data, required) in cases.items():
    marker_cases.append({
        "name": name, "data_hex": data.hex(), "nonce": NONCE, "build_hash": BUILD_HASH,
        "required": list(required), "errors": m.verify_markers(data, NONCE, BUILD_HASH, required),
    })
(here / "marker_cases.json").write_text(json.dumps(marker_cases, indent=1) + "\n")
print("marker cases:", len(marker_cases))

# ------------------------------------------------------------ launch argv
captured = []


def fake_run_attempt(output, args, wall_seconds, run_id):
    captured.append(list(args))
    return {'status': 'finished'}, True  # interrupted: no handoff is created


def digest_of(path):
    return m.digest(path)


def fp(path):
    info = Path(path).stat()
    return {'size': info.st_size, 'sha256': m.digest(path), 'device': info.st_dev, 'inode': info.st_ino}


def tidy(argv, root):
    return [a.replace(str(root), '/R') for a in argv]


def install_case(opts_extra):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        run = root / 'run-1'
        run.mkdir(mode=0o700)
        stage = root / 'stage'
        stage.mkdir()
        paths = {'runner': root / 'runner', 'rom': root / 'firmware', 'staged_media': stage / 'install.raw'}
        for name, path in paths.items():
            path.write_bytes(name.encode())
        payload, nvram, target = run / 'install-payload.raw', run / 'nvram.bin', run / 'target.raw'
        payload.write_bytes(b'payload')
        nvram.write_bytes(b'nvram')
        with target.open('wb') as f:
            f.truncate(64 * 1024**3)
        media_hash = m.digest(paths['staged_media'])
        report_base = {'outcome': 'ok', 'verified': 'true', 'published': 'true'}
        answer_hash, source_hash, first_hash, root_hash = 'a' * 64, 'b' * 64, 'c' * 64, 'd' * 64
        helper_hash = m.digest(m.REPO / 'tools/build/od8prep.cmd')
        stage_info = {'schema_version': 2, 'status': 'staged', 'target_disk_id': 2, 'image_sha256': media_hash,
                      'answer_paths': [r'sources\Autounattend.xml', 'Autounattend.xml'],
                      'answer_report': {**report_base, 'input_sha256': source_hash, 'output_sha256': first_hash, 'added_file_sha256': answer_hash},
                      'root_answer_report': {**report_base, 'input_sha256': first_hash, 'output_sha256': root_hash, 'added_file_sha256': answer_hash},
                      'helper_report': {**report_base, 'input_sha256': root_hash, 'output_sha256': media_hash, 'added_file_sha256': helper_hash},
                      'inputs': {'generator': {'sha256': m.digest(m.REPO / 'tools/build/make_windows_unattend.py')},
                                 'partition_helper': {'sha256': helper_hash}, 'answer_file': {'sha256': answer_hash}, 'install_media': {'sha256': source_hash}}}
        (stage / 'stage.json').write_text(json.dumps(stage_info))
        prep = {'schema_version': 1, 'run_id': 'run-1', 'status': 'prepared_but_blocked', 'target_disk_id': 2,
                'runner_probe': {'multi_disk': 'unknown'},
                'inputs': {k: {'path': str(v), 'sha256': m.digest(v)} for k, v in paths.items()},
                'install_payload_report': {'output_sha256': m.digest(payload)},
                'nvram_report': {'snapshot_sha256': m.digest(nvram)}}
        (run / 'prepare.json').write_text(json.dumps(prep))
        opts = SimpleNamespace(out_root=root, run_id='run-1', wall_seconds=30, **opts_extra)
        captured.clear()
        with mock.patch.object(m, 'run_attempt', side_effect=fake_run_attempt), \
             mock.patch.object(m, 'probe_runner_tpm_handoff', return_value=True), \
             mock.patch.object(m, 'probe_runner_turbo_compat32', return_value=True), \
             mock.patch('builtins.print'):
            assert m.launch_install(opts) == 130
        return tidy(captured[0], root)


def boot_case(opts_extra):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        run = root / 'run-1'
        run.mkdir(mode=0o700)
        install = run / 'install-launch'
        install.mkdir(mode=0o700)
        runner, rom = root / 'runner', root / 'rom'
        runner.write_bytes(b'runner'); rom.write_bytes(b'rom')
        target = run / 'target.raw'
        target.write_bytes(b'target')  # the size is only checked after a real boot
        install_payload, boot_payload = run / 'install-payload.raw', run / 'boot-payload.raw'
        install_payload.write_bytes(b'install payload'); boot_payload.write_bytes(b'fresh boot payload')
        nvram, tpm = install / 'nvram-final.bin', install / 'tpm-final.bin'
        nvram.write_bytes(b'nvram'); tpm.write_bytes(b'tpm')
        report = {'command': 'boot-firmware', 'status': 'completed', 'exit': 'stopped', 'stop_reason': 'Shutdown',
                  'tpm_state': {'written': True}, 'nvram_snapshot_sha256': m.digest(nvram)}
        (install / 'runner-stdout.json').write_text(json.dumps(report))
        nonce_install, nonce_boot = 'a' * 32, 'b' * 32
        prep = {'schema_version': 1, 'run_id': 'run-1', 'status': 'prepared_but_blocked',
                'nonces': {'install': nonce_install, 'boot': nonce_boot},
                'inputs': {'runner': {'path': str(runner), 'sha256': m.digest(runner)},
                           'rom': {'path': str(rom), 'sha256': m.digest(rom)},
                           'manifest': {'sha256': 'f' * 64}},
                'boot_payload_report': {'output_sha256': m.digest(boot_payload), 'nonce_present': 'true', 'manifest_sha256': 'f' * 64}}
        (run / 'prepare.json').write_text(json.dumps(prep))
        (install / 'launch.json').write_text(json.dumps({
            'run_id': 'run-1', 'status': 'finished', 'host': {'status': 'exited', 'returncode': 0},
            'guest': {'stop_reason': 'Shutdown', 'runner_status': 'completed'}, 'handoff': 'created'}))
        handoff = {'schema_version': 1, 'run_id': 'run-1', 'runner_report': fp(install / 'runner-stdout.json'),
                   'target': fp(target), 'nvram': fp(nvram), 'tpm': fp(tpm), 'install_payload': fp(install_payload),
                   'runner_sha256': m.digest(runner), 'rom_sha256': m.digest(rom)}
        (install / 'install-handoff.json').write_text(json.dumps(handoff))
        summary = {'images': [{'before': {'sha256': handoff['target']['sha256']}}, {'before': {}}]}
        (root / 'summary.json').write_text(json.dumps(summary))
        for p in (run / 'prepare.json', install / 'launch.json', install / 'install-handoff.json', install / 'runner-stdout.json'):
            os.chmod(p, 0o600)
        opts = SimpleNamespace(out_root=root, run_id='run-1', build='26100.1', install_summary=root / 'summary.json',
                               wall_seconds=30, parallel=False, **opts_extra)
        captured.clear()
        with mock.patch.object(m, 'run_attempt', side_effect=fake_run_attempt), \
             mock.patch.object(m, 'inspect_collection', return_value=(b'', [], 'removed_or_empty')), \
             mock.patch.object(m, 'verify_markers', return_value=[]), \
             mock.patch.object(m, 'probe_runner_turbo_compat32', return_value=True), \
             mock.patch('builtins.print'):
            assert m.launch_boot(opts) == 130
        return tidy(captured[0], root)


install_sets = {
    "install_default": dict(budget=100, reset_restarts=3),
    "install_all_flags": dict(budget=4_000_000_000_000, reset_restarts=32, parallel=True,
                              turbo_compat32=True, write_cache=True, preserve_state=True),
    "install_preserve_state": dict(budget=1_000_000_000_000, reset_restarts=0, preserve_state=True),
    "install_turbo_only": dict(budget=7, reset_restarts=4, turbo_compat32=True),
    "install_write_cache": dict(budget=7, reset_restarts=4, write_cache=True),
    "install_parallel": dict(budget=7, reset_restarts=1, parallel=True),
}
boot_sets = {
    "boot_default": dict(budget=100, reset_restarts=2),
    "boot_turbo": dict(budget=1_000_000_000_000, reset_restarts=32, turbo_compat32=True),
}
reference = []
for name, extra in install_sets.items():
    reference.append({"name": name, "kind": "install", "options": extra, "argv": install_case(extra)})
for name, extra in boot_sets.items():
    reference.append({"name": name, "kind": "boot", "options": extra, "argv": boot_case(extra)})
(here / "launch_argv_reference.json").write_text(json.dumps(reference, indent=1) + "\n")
print("launch cases:", len(reference))
