#!/usr/bin/env python3
"""VMHost -> the real `od-runner windows-install` -> the install fixture (no Windows image).

A thin driver over `vmhost_windows_install_smoke.py` (the scenarios, the control v2 helpers and the
checks live there and are not copied): it builds what the real executor needs and runs the scenarios
with `--runner <od-runner>`:

* the fixture firmware image and the `od-runner` with the `s8-20-nvme-fixture` feature (as
  `install_fixture_route_smoke.build`), the firmware image handed over by `OD_FIRMWARE_IMAGE`
  (VMHost starts the helper from a temporary copy, so "next to the executable" does not apply);
* the fixture ISO laid out for a 64 GiB target (`make_install_fixture_iso.py --disk-gib 64`), the
  installer double and, as the installed system, `installed-fixture.efi` (prints the line of `hello` and
  powers the machine off).

The checks that read the internals of the stub are skipped by the smoke itself for any other runner.
Scenarios of the VMHost smoke that rely on the stub's pretend system (a marker on the target, the
echo of the stub in COM1) are the ones that cannot pass against the fixture; `--only` picks the rest.

    CARGO_TARGET_DIR=... python3 tests/system/vmhost_windows_install_real_runner_smoke.py [--vmhost PATH]
        [--scratch <new dir>] [--only NAME ...]
"""

from __future__ import annotations

import argparse
import os
import sys
import tempfile
from pathlib import Path

import vmhost_windows_install_smoke as smoke
from install_fixture_route_smoke import FIXTURE_ISO, build, run
from firmware_esp_boot_smoke import ROOT


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--vmhost", default=str(smoke.v2.DEFAULT_BINARY))
    parser.add_argument("--scratch", type=Path)
    parser.add_argument("--only", nargs="*", choices=sorted(smoke.SCENARIOS))
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="od-vmhost-real-") as name:
        scratch = options.scratch or Path(name)
        scratch.mkdir(parents=True, exist_ok=options.scratch is None)
        scratch.chmod(0o700)
        runner, _tool, rom, app_dir = build(scratch)
        iso = scratch / "fixture.iso"
        run([sys.executable, FIXTURE_ISO, "--installer", app_dir / "install-fixture.efi", "--system-app",
             app_dir / "installed-fixture.efi", "--disk-gib", 64, "--out", iso], cwd=ROOT)
        os.environ["OD_FIRMWARE_IMAGE"] = str(rom)
        argv = ["vmhost_windows_install_smoke.py", "--vmhost", options.vmhost, "--runner", str(runner),
                "--iso", str(iso), "--disk-gib", "64"]
        if options.only:
            argv += ["--only", *options.only]
        return smoke.main(argv)


if __name__ == "__main__":
    sys.exit(main())
