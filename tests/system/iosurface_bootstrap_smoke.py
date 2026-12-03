#!/usr/bin/env python3
"""Run the bounded S10-17 per-user launchd/XPC/IOSurface proof."""
import argparse
import datetime as dt
import hashlib
import json
import os
import pathlib
import plistlib
import re
import signal
import subprocess
import sys
import time
import uuid


ROOT = pathlib.Path(__file__).resolve().parents[2]
SOURCE = ROOT / "tests/system/iosurface_bootstrap/bootstrap.c"
TIMEOUT = 45
EXPECTED_OWNERSHIP = {
    "producer_surface_creates": 1,
    "producer_surface_releases": 1,
    "producer_send_right_creates": 1,
    "producer_send_right_deallocations": 1,
    "receiver_imports": 2,
    "receiver_iosurface_releases": 2,
    "receiver_send_right_copies": 2,
    "receiver_send_right_deallocations": 2,
}
REQUIRED_STAGES = {"ping_pong", "generation1_release", "generation2_held", "producer_refs_released", "quit_ack=PASS", "receiver_exit"}


def run(args, *, timeout=TIMEOUT, check=False, **kwargs):
    result = subprocess.run(args, text=True, capture_output=True, timeout=timeout, **kwargs)
    if check and result.returncode:
        raise RuntimeError(f"command failed ({result.returncode}): {args}\n{result.stdout}\n{result.stderr}")
    return result


def write_text(path, value):
    path.write_text(value, encoding="utf-8")


def terminate_process_group(pgid, leader=None):
    """Terminate a run's whole process group and verify it no longer exists."""
    def signal_group(sig):
        try:
            os.killpg(pgid, sig)
            return True
        except ProcessLookupError:
            return False

    def group_exists():
        try:
            os.killpg(pgid, 0)
            return True
        except ProcessLookupError:
            return False

    signal_group(signal.SIGTERM)
    deadline = time.monotonic() + 2.0
    while group_exists() and time.monotonic() < deadline:
        if leader is not None:
            leader.poll()  # reap the producer so its zombie does not look like a live group member
        time.sleep(0.05)
    if group_exists():
        signal_group(signal.SIGKILL)
        deadline = time.monotonic() + 2.0
        while group_exists() and time.monotonic() < deadline:
            if leader is not None:
                leader.poll()
            time.sleep(0.05)
    if leader is not None and leader.poll() is None:
        try:
            leader.wait(timeout=1)
        except subprocess.TimeoutExpired:
            signal_group(signal.SIGKILL)
            leader.wait()
    return not group_exists()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", required=True, type=pathlib.Path)
    args = parser.parse_args()
    output = args.output.expanduser().resolve()
    output.mkdir(mode=0o700, parents=True, exist_ok=True)
    run_id = f"{os.getuid()}-{uuid.uuid4().hex}"
    scratch = output / f"run-{run_id}"
    scratch.mkdir(mode=0o700)
    binary = scratch / "bootstrap"
    label = f"org.opendesktop.s10_17.{run_id}"
    domain = f"gui/{os.getuid()}"
    plist_path = scratch / "launch-agent.plist"
    report_path = scratch / "report.json"
    report = {
        "task": "S10-17 bounded XPC/IOSurface bootstrap correctness harness",
        "run_id": run_id,
        "service_label": label,
        "domain": domain,
        "uid": os.getuid(),
        "started_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
        "stages": [],
        "checksums": {},
        "ownership": {},
        "limitations": ["No product app/VMHost bootstrap integration", "No identity policy acceptance", "No IOSurface B-path or A/B benchmark"],
    }
    bootstrapped = False
    producer_process = None
    producer_group_cleanup_needed = False
    old_handlers = {}

    def on_signal(signum, _frame):
        report["signal"] = signal.Signals(signum).name
        raise KeyboardInterrupt

    for sig in (signal.SIGINT, signal.SIGTERM):
        old_handlers[sig] = signal.signal(sig, on_signal)

    try:
        sdk = run(["xcrun", "--show-sdk-path"], check=True).stdout.strip()
        compiler = run(["xcrun", "--find", "clang"], check=True).stdout.strip()
        compile_cmd = [compiler, "-fblocks", "-Werror=return-type", "-O0", "-g", "-isysroot", sdk,
                       str(SOURCE), "-framework", "IOSurface", "-framework", "CoreFoundation",
                       "-framework", "CoreServices", "-o", str(binary)]
        build = run(compile_cmd, timeout=90)
        write_text(scratch / "build.stdout.log", build.stdout)
        write_text(scratch / "build.stderr.log", build.stderr)
        report["build"] = {"command": compile_cmd, "returncode": build.returncode}
        if build.returncode:
            report["stages"].append({"name": "compile", "status": "FAIL"})
            raise RuntimeError("C harness compilation failed")
        report["binary_sha256"] = hashlib.sha256(binary.read_bytes()).hexdigest()
        cs = run(["codesign", "-dv", "--verbose=2", str(binary)])
        report["code_signing"] = {"returncode": cs.returncode, "stdout": cs.stdout, "stderr": cs.stderr}
        report["build_fingerprint"] = {"sdk": sdk, "compiler": compiler, "macos": run(["sw_vers"]).stdout.strip(),
                                       "architecture": run(["uname", "-m"]).stdout.strip(), "binary_sha256": report["binary_sha256"]}
        plist = {"Label": label, "ProgramArguments": [str(binary), "broker", label],
                 "RunAtLoad": True, "KeepAlive": False, "LimitLoadToSessionType": "Aqua",
                 "MachServices": {label: True},
                 "StandardOutPath": str(scratch / "broker.stdout.log"),
                 "StandardErrorPath": str(scratch / "broker.stderr.log")}
        plist_path.write_bytes(plistlib.dumps(plist))
        boot = run(["launchctl", "bootstrap", domain, str(plist_path)], timeout=20)
        report["launchctl_bootstrap"] = {"command": ["launchctl", "bootstrap", domain, str(plist_path)],
                                          "returncode": boot.returncode, "stdout": boot.stdout, "stderr": boot.stderr}
        if boot.returncode:
            report["stages"].append({"name": "launchd_bootstrap", "status": "FAIL"})
            raise RuntimeError("launchctl bootstrap failed")
        bootstrapped = True
        broker_status = run(["launchctl", "print", f"{domain}/{label}"])
        pid_match = re.search(r"\bpid = (\d+)", broker_status.stdout)
        if pid_match: report.setdefault("pids", {})["broker"] = int(pid_match.group(1))
        report.setdefault("uids", {})["broker"] = os.getuid()
        report["launchd_job"] = {"print_returncode": broker_status.returncode, "stdout": broker_status.stdout, "stderr": broker_status.stderr}
        producer_process = subprocess.Popen([str(binary), "producer", label, str(binary)], text=True,
                                             stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                             start_new_session=True)
        producer_group_cleanup_needed = True
        try:
            stdout, stderr = producer_process.communicate(timeout=TIMEOUT)
        except subprocess.TimeoutExpired:
            leader_returncode = producer_process.poll()
            report["producer_leader_returncode_before_group_cleanup"] = leader_returncode
            if leader_returncode == -signal.SIGTRAP:
                report["first_failure"] = "SIGTRAP"
            group_gone = terminate_process_group(producer_process.pid)
            stdout, stderr = producer_process.communicate(timeout=5)
            proc = subprocess.CompletedProcess([str(binary), "producer"], 124, stdout, stderr)
            report["producer_timeout"] = True
            report["producer_process_group_clean"] = group_gone
        else:
            proc = subprocess.CompletedProcess([str(binary), "producer"], producer_process.returncode, stdout, stderr)
            producer_group_cleanup_needed = proc.returncode != 0
        write_text(scratch / "producer.stdout.log", proc.stdout)
        write_text(scratch / "producer.stderr.log", proc.stderr)
        report["producer"] = {"returncode": proc.returncode, "stdout": proc.stdout, "stderr": proc.stderr}
        for line in proc.stdout.splitlines():
            if line.startswith("ROLE "):
                fields = dict(part.split("=", 1) for part in line.split()[1:] if "=" in part)
                role = line.split()[1]
                if "pid" in fields: report.setdefault("pids", {})[role] = int(fields["pid"])
                if "uid" in fields: report.setdefault("uids", {})[role] = int(fields["uid"])
                if "child_pid" in fields and "receiver" not in report.setdefault("pids", {}): report["pids"]["receiver"] = int(fields["child_pid"])
            if line.startswith("STAGE "):
                stage_token = line.split()[1]
                fields = dict(part.split("=", 1) for part in line.split()[1:] if "=" in part)
                stage_name = ("ping_pong" if "ping_pong" in fields else
                              "producer_refs_released" if "receiver_ref_verified" in fields else
                              "generation" if "generation" in fields else
                              stage_token if stage_token.startswith("quit_ack=") else stage_token)
                stage = {"name": stage_name, **fields}
                if "generation" in fields and "checksum" in fields:
                    report["checksums"][fields["generation"]] = fields["checksum"]
                if fields.get("generation") == "1" and fields.get("ack") == "RELEASE": stage["name"] = "generation1_release"
                if fields.get("generation") == "2" and fields.get("ack") == "HELD": stage["name"] = "generation2_held"
                report["stages"].append(stage)
            if line.startswith("OWNERSHIP "):
                fields = dict(part.split("=", 1) for part in line.split()[1:] if "=" in part)
                for key, value in fields.items(): report["ownership"][key] = int(value)
        if proc.returncode:
            if proc.returncode in (-signal.SIGTRAP, 128 + signal.SIGTRAP, 133): report["first_failure"] = "SIGTRAP"
            report["stages"].append({"name": "producer_runtime", "status": "FAIL", "returncode": proc.returncode})
            raise RuntimeError("producer/receiver runtime failed; later proof stages were not run")
        actual_stages = {entry["name"] for entry in report["stages"]}
        missing_stages = sorted(REQUIRED_STAGES - actual_stages)
        report["required_stages"] = sorted(REQUIRED_STAGES)
        if missing_stages:
            raise RuntimeError(f"required evidence stages missing: {missing_stages}")
        if not any(stage.get("name") == "ping_pong" and stage.get("ping_pong") == "PASS" for stage in report["stages"]):
            raise RuntimeError("PING/PONG evidence stage failed")
        if not any(stage.get("name") == "producer_refs_released" and stage.get("receiver_ref_verified") == "PASS" for stage in report["stages"]):
            raise RuntimeError("receiver held-reference lifetime evidence failed")
        if not any(stage.get("name") == "receiver_exit" and stage.get("status") == "0" for stage in report["stages"]):
            raise RuntimeError("receiver did not exit cleanly")
        for gen, ack in (("1", "RELEASE"), ("2", "HELD")):
            if not any(stage.get("name") == f"generation{gen}_{ack.lower()}" and stage.get("ack") == ack and stage.get("checksum") == stage.get("receiver") for stage in report["stages"]):
                raise RuntimeError(f"generation {gen} checksum/ack evidence invalid")
        if report["ownership"] != EXPECTED_OWNERSHIP:
            raise RuntimeError(f"ownership counts unbalanced or incomplete: {report['ownership']}")
        report["ownership_balanced"] = True
        report["stages"].append({"name": "runtime", "status": "PASS"})
        report["status"] = "PASS"
    except KeyboardInterrupt:
        report.setdefault("stages", []).append({"name": "interrupted", "status": "FAIL"})
        report["status"] = "FAIL"
    except Exception as exc:
        report["status"] = "FAIL"
        report["error"] = str(exc)
    finally:
        for sig in old_handlers:
            signal.signal(sig, signal.SIG_IGN)
        try:
            try:
                if producer_process and producer_group_cleanup_needed:
                    group_clean = terminate_process_group(producer_process.pid, producer_process)
                    report["producer_process_group_clean"] = group_clean
                    try:
                        stdout, stderr = producer_process.communicate(timeout=5)
                    except subprocess.TimeoutExpired:
                        group_clean = terminate_process_group(producer_process.pid, producer_process) and group_clean
                        stdout, stderr = producer_process.communicate()
                    write_text(scratch / "producer.stdout.log", stdout)
                    write_text(scratch / "producer.stderr.log", stderr)
                    if not group_clean:
                        report["status"] = "FAIL"
            except BaseException as exc:
                report["producer_group_cleanup_error"] = str(exc)
                report["status"] = "FAIL"
        finally:
            try:
                down = run(["launchctl", "bootout", f"{domain}/{label}"], timeout=20)
                report["launchctl_bootout"] = {"command": ["launchctl", "bootout", f"{domain}/{label}"],
                                                "returncode": down.returncode, "stdout": down.stdout, "stderr": down.stderr}
                report["cleanup"] = ("bootout_pass" if down.returncode == 0 else
                                     "bootout_attempted_not_bootstrapped" if not bootstrapped and down.returncode == 3 else
                                     "bootout_failed")
                if down.returncode not in (0, 3 if not bootstrapped else -1):
                    report["status"] = "FAIL"
            except BaseException as exc:
                report["launchctl_bootout"] = {"command": ["launchctl", "bootout", f"{domain}/{label}"],
                                                "error": str(exc)}
                report["cleanup"] = "bootout_failed"
                report["status"] = "FAIL"
            finally:
                report["finished_utc"] = dt.datetime.now(dt.timezone.utc).isoformat()
                report["run_directory"] = str(scratch)
                try:
                    write_text(report_path, json.dumps(report, indent=2, sort_keys=True) + "\n")
                finally:
                    for sig, handler in old_handlers.items(): signal.signal(sig, handler)
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0 if report.get("status") == "PASS" else 1


if __name__ == "__main__":
    sys.exit(main())
