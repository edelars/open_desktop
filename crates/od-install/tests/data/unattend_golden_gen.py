#!/usr/bin/env python3
"""Regenerate the Autounattend.xml golden files of the od-install crate.

The files are the byte-exact output of tools/build/make_windows_unattend.py
(S8-22), the reference implementation that the Rust generator
(crates/od-install/src/unattend.rs) must reproduce for the same parameters.
They were produced before the Rust port existed. The case table below is
mirrored in crates/od-install/tests/unattend_golden.rs; keep both in step.

Usage: python3 unattend_golden_gen.py <repo-root>
"""
import sys
from pathlib import Path

repo = Path(sys.argv[1]).resolve()
sys.path.insert(0, str(repo / "tools/build"))
import make_windows_unattend as gen  # noqa: E402

CASES = {
    "default": dict(password="OpenDesktop-test-1"),
    "product_key": dict(password="s3cret pass", user="admin_2", disk_id=1,
                        product_key="AAAAA-BBBBB-CCCCC-DDDDD-EEEEE"),
    "compact_disable": dict(password="x", compact_os="disable", disk_size_gib=128,
                            image_index=1, disk_id=2, device_encryption="allow"),
    "special_chars": dict(password="p<a>&\"x'yü✓\U0001F600", image_path="sources\\install.swm"),
    # The product's launch command: firstlogon.ps1 started with -NoBootTask.
    "boot_task_none": dict(password="OpenDesktop-test-1", boot_task="none"),
}

out = Path(__file__).resolve().parent / "unattend_golden"
out.mkdir(exist_ok=True)
for name, params in CASES.items():
    (out / f"{name}.xml").write_bytes(gen.build_unattend(gen.Options(**params)))
    print("wrote", name)
