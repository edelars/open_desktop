#!/usr/bin/env python3
"""Run the S11-26 readdir A/B workload in alternating independent processes."""

from __future__ import annotations

import argparse
import csv
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


ROOT = Path(__file__).resolve().parents[2]
TEST_NAME = "shared_folders::tests::s11_26_readdir_ab_sample"
ROW_PREFIX = "S11_26_ROW\t"
RAW_HEADER = [
    "pair",
    "process_order",
    "scenario",
    "variant",
    "page_size",
    "mode",
    "elapsed_ns",
    "operations",
    "entries_examined",
    "fingerprint",
    "uid",
    "nice",
    "pid",
    "ps_uid",
    "ps_nice",
    "ps_elapsed",
    "ps_cpu",
    "ps_state",
    "ps_command",
]
PROCESS_HEADER = [
    "pair",
    "process_order",
    "variant",
    "pid",
    "uid",
    "nice",
    "ps_uid",
    "ps_nice",
    "ps_elapsed",
    "ps_cpu",
    "ps_state",
    "ps_command",
    "started_ns",
    "finished_ns",
    "exit_code",
]


def external_snapshot(pid: int) -> tuple[str, str, str, str, str, str]:
    result = subprocess.run(
        ["ps", "-p", str(pid), "-o", "pid=,uid=,ni=,etime=,pcpu=,state=,comm="],
        check=True,
        capture_output=True,
        text=True,
    )
    fields = result.stdout.split(maxsplit=6)
    if len(fields) != 7:
        raise RuntimeError(f"could not parse external ps output: {result.stdout!r}")
    fields[-1] = fields[-1].replace("\r", " ").replace("\n", " ").strip()
    return tuple(fields)


def run_sample(binary: Path, variant: str, scenarios: list[str], max_seconds: float) -> tuple[int, list[list[str]], list[str]]:
    with tempfile.TemporaryDirectory(prefix="od-s11-26-ab-") as marker_dir_text:
        marker_dir = Path(marker_dir_text)
        ready = marker_dir / "ready"
        go = marker_dir / "go"
        environment = os.environ.copy()
        environment.update(
            {
                "OD_S11_26_VARIANT": variant,
                "OD_S11_26_SCENARIOS": ",".join(scenarios),
                "OD_S11_26_READY_FILE": str(ready),
                "OD_S11_26_GO_FILE": str(go),
            }
        )
        command = [
            str(binary),
            "--ignored",
            "--exact",
            TEST_NAME,
            "--nocapture",
        ]
        started_ns = time.time_ns()
        process_started = time.monotonic()
        process = subprocess.Popen(command, cwd=ROOT, env=environment, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        wait_deadline = time.monotonic() + min(max_seconds, 600.0)
        while not ready.exists():
            if process.poll() is not None:
                output, _ = process.communicate()
                raise RuntimeError(f"benchmark exited before external ps barrier ({process.returncode}):\n{output}")
            if time.monotonic() >= wait_deadline:
                process.terminate()
                output, _ = process.communicate()
                raise TimeoutError(f"timed out waiting for benchmark ready marker:\n{output}")
            time.sleep(0.01)

        snapshot = external_snapshot(process.pid)
        ps_pid, ps_uid, ps_nice, ps_elapsed, ps_cpu, ps_state, _ps_command = snapshot
        if int(ps_pid) != process.pid or int(ps_uid) != 501 or int(ps_nice) != -5:
            process.terminate()
            output, _ = process.communicate()
            raise RuntimeError(f"external UID/nice check failed ({snapshot!r}):\n{output}")
        go.write_text("go\n", encoding="ascii")

        remaining = max_seconds - (time.monotonic() - process_started)
        try:
            output, _ = process.communicate(timeout=max(0.1, remaining))
        except subprocess.TimeoutExpired:
            process.terminate()
            try:
                output, _ = process.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                output, _ = process.communicate()
            raise TimeoutError(f"benchmark process exceeded remaining time budget:\n{output}")
        finished_ns = time.time_ns()
        if process.returncode != 0:
            raise RuntimeError(f"benchmark failed with exit {process.returncode}:\n{output}")

        rows: list[list[str]] = []
        for line in output.splitlines():
            if not line.startswith(ROW_PREFIX):
                continue
            row = line[len(ROW_PREFIX) :].split("\t")
            if len(row) != 10:
                raise RuntimeError(f"unexpected benchmark result row: {line!r}")
            if row[1] != variant or row[-2:] != ["501", "-5"]:
                raise RuntimeError(f"benchmark result identity mismatch: {line!r}")
            rows.append(row)
        expected_rows = sum(2 if scenario == "cap_65536" else 6 for scenario in scenarios)
        if len(rows) != expected_rows:
            raise RuntimeError(f"expected {expected_rows} workload rows, found {len(rows)}:\n{output}")
        process_row = [
            "",
            "",
            variant,
            str(process.pid),
            "501",
            "-5",
            ps_uid,
            ps_nice,
            ps_elapsed,
            ps_cpu,
            ps_state,
            snapshot[-1],
            str(started_ns),
            str(finished_ns),
            str(process.returncode),
        ]
        return process.pid, rows, process_row


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--test-binary", type=Path, required=True, help="Release od_host lib-test executable")
    parser.add_argument(
        "--output",
        type=Path,
        default=ROOT / "docs/reports/data/stage11/s11-26-readdir/release-ab.tsv",
    )
    parser.add_argument(
        "--process-output",
        type=Path,
        default=ROOT / "docs/reports/data/stage11/s11-26-readdir/processes-ab.tsv",
    )
    parser.add_argument("--repeats", type=int, default=5)
    parser.add_argument("--max-seconds", type=float, default=900.0)
    parser.add_argument(
        "--scenarios",
        nargs="+",
        choices=["small_mixed", "large_4096", "cap_65536"],
        default=["small_mixed", "large_4096", "cap_65536"],
    )
    args = parser.parse_args()
    binary = args.test_binary.resolve()
    if not binary.is_file():
        parser.error(f"test binary does not exist: {binary}")
    if os.getuid() != 501 or os.getpriority(os.PRIO_PROCESS, 0) != -5:
        parser.error("orchestrator must run as uid 501 with nice -5")
    if args.repeats < 3:
        parser.error("at least three paired repeats are required")
    for output in (args.output, args.process_output):
        if output.exists():
            parser.error(f"refusing to overwrite existing artifact: {output}")
        output.parent.mkdir(parents=True, exist_ok=True)

    started = time.monotonic()
    with args.output.open("w", encoding="utf-8", newline="") as raw_file, args.process_output.open(
        "w", encoding="utf-8", newline=""
    ) as process_file:
        raw_writer = csv.writer(raw_file, delimiter="\t", lineterminator="\n")
        process_writer = csv.writer(process_file, delimiter="\t", lineterminator="\n")
        raw_writer.writerow(RAW_HEADER)
        process_writer.writerow(PROCESS_HEADER)
        raw_file.flush()
        process_file.flush()

        process_order = 0
        for pair in range(args.repeats):
            variants = ["full_sort", "page_select"] if pair % 2 == 0 else ["page_select", "full_sort"]
            for variant in variants:
                remaining = args.max_seconds - (time.monotonic() - started)
                if remaining <= 0:
                    raise TimeoutError("the 15-minute matrix budget was exhausted")
                print(f"[A/B] pair={pair} order={process_order} variant={variant}; remaining={remaining:.1f}s", flush=True)
                pid, rows, process_row = run_sample(binary, variant, args.scenarios, remaining)
                process_row[0] = str(pair)
                process_row[1] = str(process_order)
                process_writer.writerow(process_row)
                for row in rows:
                    raw_writer.writerow(
                        [str(pair), str(process_order), *row, str(pid), "501", "-5", process_row[8], process_row[9], process_row[10], process_row[11]]
                    )
                raw_file.flush()
                process_file.flush()
                print(f"[A/B] completed pid={pid}; rows={len(rows)}; elapsed={time.monotonic() - started:.1f}s", flush=True)
                process_order += 1

    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (RuntimeError, TimeoutError) as error:
        print(f"error: {error}", file=sys.stderr)
        raise SystemExit(1)
