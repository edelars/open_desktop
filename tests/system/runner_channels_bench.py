#!/usr/bin/env python3
"""Cost of the executor channels on the install fixture (docs/testing/WINDOWS.md, "Цена каналов").

Runs `od-runner boot-firmware` on the unattended install fixture (442 million guest instructions)
in the interleaved and the parallel loop, five variants each (`none`, `observer` = --stop-on-sigterm
alone, `input`, `frame`, `both`), the variants alternating inside every repetition, and prints the
time of each run and a table (median, min, max). Benchmarks run at nice -5 (AGENTS.md):

    CARGO_TARGET_DIR=... sudo -n nice -n -5 sudo -n -u "$USER" env CARGO_TARGET_DIR=$CARGO_TARGET_DIR \
        PATH="$PATH" python3 tests/system/runner_channels_bench.py <new scratch dir> [repetitions=8]
"""

import json, os, shutil, statistics, struct, subprocess, sys, time, mmap
from pathlib import Path
from firmware_esp_boot_smoke import ROOT
from install_fixture_route_smoke import build, prepare
import runner_input_pipe_smoke as ip
from runner_frame_shm_smoke import FrameObject

scratch = Path(sys.argv[1]); scratch.mkdir(parents=True)
reps = int(sys.argv[2])
runner, tool, rom, app_dir = build(scratch)
media, payload, target, expected, nonce = prepare(scratch, tool, app_dir)
base = target.read_bytes()
nvram0 = scratch / "nvram0.bin"
subprocess.run([str(runner), "prepare-secure-boot-nvram", "setup", "--out", str(nvram0)], check=True, capture_output=True)
user = os.environ["USER"]

def run(mode, variant, idx):
    target.write_bytes(base)
    nv = scratch / f"nv-{idx}.bin"; shutil.copy(nvram0, nv)
    args = [str(runner), "boot-firmware", "--image", str(rom), "--com1-out", str(scratch / f"c{idx}.com1"), "--budget", "unlimited",
            "--cpu-loop", "unified", "--guest", "windows", "--vcpus", "2", "--ram-mib", "4096", "--nvme-pci", "--tpm",
            "--nvram-in", str(nv), "--nvram-out", str(nv),
            "--disk", f"{media},ro", "--disk", str(target), "--disk", str(payload)]
    if mode == "parallel": args += ["--parallel", "--turbo-order", "tso"]
    fds = []
    keep = []
    if variant == "observer":
        args += ["--stop-on-sigterm"]
    if variant in ("input", "both"):
        r, w = os.pipe(); os.write(w, ip.HEADER); keep.append(w); fds.append(r)
        args += ["--xhci", "--input-fd", str(r)]
    if variant in ("frame", "both"):
        fo = FrameObject(scratch, f"f{idx}"); fds.append(fo.fd); keep.append(fo)
        args += ["--frame-shm-fd", str(fo.fd)]
    cmd = args
    t = time.monotonic()
    p = subprocess.run(cmd, capture_output=True, text=True, cwd=ROOT, pass_fds=tuple(fds))
    dt = time.monotonic() - t
    for k in keep:
        if isinstance(k, int): os.close(k)
    for fd in fds: os.close(fd)
    rep = json.loads(p.stdout)
    assert p.returncode == 0 and rep["stop_reason"] == "Shutdown", p.stdout[:400] + p.stderr[-300:]
    return dt, rep["retired"], rep.get("frame"), rep.get("input")

results = {}
idx = 0
for mode in ("interleaved", "parallel"):
    for _ in range(reps):
        for variant in ("none", "observer", "input", "frame", "both"):
            idx += 1
            dt, retired, frame, inp = run(mode, variant, idx)
            results.setdefault((mode, variant), []).append((dt, retired))
            print(mode, variant, f"{dt:.3f}s", retired, flush=True)
print("TABLE")
for (mode, variant), v in results.items():
    ts = [a for a, _ in v]; rs = [b for _, b in v]
    rate = [b / a / 1e6 for a, b in v]
    print(f"{mode:12} {variant:6} n={len(v)} median {statistics.median(ts):.3f}s min {min(ts):.3f} max {max(ts):.3f} retired {statistics.median(rs)} Minstr/s median {statistics.median(rate):.1f}")
