#!/usr/bin/env python3
"""TEST-ONLY stand-in for `od-runner windows-install` (docs/specs/CLI.md 9.3, protocols/control/EXECUTOR_CHANNELS_V1.md).

It speaks the contract that slice 6 (VMHost, profile 128) relies on, so that `tests/system/vmhost_windows_install_smoke.py` can run
the whole chain without the Rust runner, which does not exist yet:

  prepare --bundle DIR --iso-fd 3 [--mode manual|unattended] [--user NAME --password-fd 5] [--lock-fd 4]
  run     --bundle DIR [--memory-mib M] [--completion-source payload|com1] [--stop-on-sigterm] [--stop-on-parent-exit]
          [--parallel] [--fast-storage] [--reset-restarts N] [--lock-fd 4] [--input-fd 6] [--frame-shm-fd 7]
  finish  --bundle DIR [--lock-fd 4]
  status  --bundle DIR [--boot-media 0|1]

What it simulates (nothing of it is a guest):
  * `prepare`: reads the size of the ISO descriptor, prints phase and progress lines for the steps of INSTALL_MESSAGES.md 3, writes
    `install/media.raw` (a few bytes) and `install/state.json` (schema 2) last; refuses a completed installation and a touched
    target without state (`install_exists`), as the contract says. The password is read from its descriptor and only its length is kept.
  * `run`: validates the `ODEI` header of the input pipe, reads records of 64 bytes and mirrors every one as a line of
    `logs/com1.txt`; publishes frames into the shared memory (seqlock, two slots, `mode_epoch`), a new one after each input record;
    reacts to SIGTERM (exit 5, outcome `sigterm`); key F2 switches the mode (epoch + 1), F9 writes the marker of a finished Setup into
    the target, F10 is the guest `Shutdown` (exit 0, outcome `guest_shutdown`). An unattended installation completes by itself.
  * `finish`: the check of the target is "the marker of F9 is in the first sector" (`install_incomplete`, `no_gpt` otherwise).
  * `status`: prints the state file; with `--boot-media` also `target_pristine` and `start`, the decision of `od_install::start::decide_start`
    (`{"action": install|resume_install|installed|not_prepared, "aux0", "clear_install_dir", "drop_boot_media"}`), the only place that
    knows the table of START: VMHost executes the answer.
  * `prepare` decides `install_exists` itself: `error.phase` is 4 for `completed`, 3 or 5 for `installing` or `failed` without
    `--discard-target`, 0 for a target without state that is not untouched; `insufficient_space` carries `error.required` and `error.available`.

Every call writes `logs/stub-<verb>.json` with its argv, pid and the open descriptors above 2 (the test checks the inherited list).
Environment knobs (read from the VMHost environment): OD_STUB_PREPARE_MS (default 1500), OD_STUB_PREPARE_FAIL (a `failure.code`),
OD_STUB_UNATTENDED_MS (default 1200, 0 = never), OD_STUB_IGNORE_SIGTERM, OD_STUB_UNSUPPORTED, OD_STUB_INPUT_PAUSE_AFTER and
OD_STUB_INPUT_PAUSE_MS (stop reading the input pipe for a while after that many records), OD_STUB_FRAME_MIN_MS (default 50),
OD_STUB_FRAME_LOOP (publish a new frame at every pass of the loop, whatever the input; OD_STUB_FRAME_SIZE=WxH, default 640x480),
OD_STUB_TERM_DELAY_MS (a soft stop that takes this long after SIGTERM or the death of the parent), OD_STUB_DIE_AFTER_STEP=N (the
first `prepare` that erases an installation dies, exit 9, after effect N: 1 target recreated, 2 state removed, 3 install/ rebuilt,
4 state written; once per bundle), OD_STUB_MARKERS_COMPLETE (a `prepare` of an unattended `installing` or `failed` finds the markers
and records `completed`: `install_exists` with phase 4), OD_STUB_PREPARE_NO_ATTEMPT (no `attempt` in the lines and the result of
`prepare`; `status` still has it), OD_STUB_STATUS_FAIL (`status` prints nothing and exits 1), OD_STUB_FINISH_CHECK (the `check` of an
`install_incomplete` of `finish`), OD_STUB_RUN_FAIL (`run` ends with this `failure.code` as an unattended installation failure).
"""

from __future__ import annotations

import hashlib
import json
import mmap
import os
import select
import shutil
import signal
import struct
import sys
import time

MARKER = b"ODSTUBESP"
RECORD = 64
PAGE = 4096
SHM_PAGE = 16384  # EXECUTOR_CHANNELS_V1 3.1: the page of Apple Silicon
KEY, MOTION, BUTTON, FOCUS_LOST = 1, 2, 3, 4
USAGE_F2, USAGE_F9, USAGE_F10 = 0x3B, 0x42, 0x43
FAIL_CODES = {"stop_not_shutdown", "budget_exhausted", "reset_limit_exhausted", "marker_invalid", "host_stop", "runner_exited"}

# The descriptors that are open right now, before anything else runs (the VMHost passes an explicit list).
def _ok(fd: int) -> bool:
    try:
        os.fstat(fd)
        return True
    except OSError:
        return False


INHERITED = [fd for fd in range(3, 128) if _ok(fd)]


STEP_NAMES = ["reading_iso", "converting_media", "verifying_media", "payload_disk", "nvram", "finalizing"]


def preparing(step: int, attempt: int, no_attempt: bool) -> None:
    """The `phase` line of a preparation as the real runner prints it: numeric `step` 1 to 6 and the string `step_name`."""
    emit(event="phase", phase="preparing", step=step, step_name=STEP_NAMES[step - 1], **attempt_field(attempt, no_attempt), restarts=0)


def emit(**fields) -> None:
    sys.stdout.write(json.dumps(fields, sort_keys=True) + "\n")
    sys.stdout.flush()


def parse(argv: list[str]) -> tuple[str, dict]:
    if len(argv) < 3 or argv[0] != "windows-install":
        sys.stderr.write("usage: windows-install prepare|run|finish|status ...\n")
        sys.exit(3)
    verb = argv[1]
    options: dict = {}
    flags = {"--stop-on-sigterm", "--parallel", "--discard-target", "--stop-on-parent-exit", "--fast-storage"}
    index = 2
    while index < len(argv):
        name = argv[index]
        if name in flags:
            options[name] = True
            index += 1
            continue
        if index + 1 >= len(argv):
            sys.stderr.write(f"missing value for {name}\n")
            sys.exit(3)
        options[name] = argv[index + 1]
        index += 2
    return verb, options


def fd_option(options: dict, name: str) -> int | None:
    if name not in options:
        return None
    try:
        value = int(options[name])
    except ValueError:
        sys.exit(3)
    if value in (0, 1, 2) or not _ok(value):
        sys.stderr.write(f"{name} {value} is not an open descriptor\n")
        sys.exit(3)
    return value


# ---------------------------------------------------------------------------------------------------------------------
# state


def paths(bundle: str) -> dict:
    return {
        "state": os.path.join(bundle, "install", "state.json"),
        "install": os.path.join(bundle, "install"),
        "media": os.path.join(bundle, "install", "media.raw"),
        "disk": os.path.join(bundle, "disks", "system.raw"),
        "logs": os.path.join(bundle, "logs"),
        "com1": os.path.join(bundle, "logs", "com1.txt"),
    }


HEAD_BYTES, TAIL_BYTES = 34 * 512, 33 * 512  # the protective MBR with the primary GPT, and the backup GPT (INSTALL_MESSAGES.md 6)


def target_untouched(path: str) -> bool:
    """The first 34 and the last 33 sectors are zero; a file shorter than 67 sectors is not untouched (it is not a prepared image)."""
    try:
        with open(path, "rb") as handle:
            size = os.fstat(handle.fileno()).st_size
            if size < HEAD_BYTES + TAIL_BYTES:
                return False
            head = handle.read(HEAD_BYTES)
            handle.seek(size - TAIL_BYTES)
            tail = handle.read(TAIL_BYTES)
    except FileNotFoundError:
        return False
    return not any(head) and not any(tail)


def recreate_target(path: str) -> None:
    """A new empty sparse file of the same capacity next to the target, fsync, atomic rename, fsync of the directory
    (INSTALL_MESSAGES.md 2: the capacity is the old `st_size`, read before anything changes)."""
    size = os.stat(path).st_size
    temporary = path + ".new"
    with open(temporary, "wb") as handle:
        handle.truncate(size)
        handle.flush()
        os.fsync(handle.fileno())
    os.replace(temporary, path)
    directory = os.open(os.path.dirname(path), os.O_RDONLY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def read_state(p: dict) -> dict | None:
    try:
        with open(p["state"], "rb") as handle:
            return json.load(handle)
    except FileNotFoundError:
        return None


def write_state(p: dict, state: dict) -> None:
    os.makedirs(p["install"], exist_ok=True)
    state = dict(state, updated_at=int(time.time()))
    temporary = p["state"] + ".tmp"
    with open(temporary, "w") as handle:
        json.dump(state, handle, sort_keys=True)
        handle.flush()
        os.fsync(handle.fileno())
    os.replace(temporary, p["state"])


def record_call(verb: str, p: dict) -> None:
    os.makedirs(p["logs"], exist_ok=True)
    with open(os.path.join(p["logs"], f"stub-{verb}.json"), "w") as handle:
        json.dump({"argv": sys.argv[1:], "pid": os.getpid(), "fds": INHERITED, "stdin_is_null": os.fstat(0).st_rdev == os.stat("/dev/null").st_rdev}, handle)


def result(ok: bool, phase: str | None, code: int, error: dict | None = None, **extra) -> None:
    fields = {"event": "result", "ok": ok, "exit_code": code, **extra}
    if phase is not None:
        fields["phase"] = phase
    if error is not None:
        fields["error"] = error
    emit(**fields)
    sys.exit(code)


# ---------------------------------------------------------------------------------------------------------------------
# prepare


def attempt_field(attempt: int, omitted: bool) -> dict:
    return {} if omitted else {"attempt": attempt}


def do_prepare(options: dict) -> None:
    p = paths(options["--bundle"])
    iso = fd_option(options, "--iso-fd")
    if iso is None:
        sys.stderr.write("--iso-fd is required\n")
        sys.exit(3)
    mode = options.get("--mode", "manual")
    if mode not in ("manual", "unattended"):
        sys.exit(3)
    user = options.get("--user")
    password_fd = fd_option(options, "--password-fd")
    if mode == "unattended" and (user is None or password_fd is None):
        sys.exit(3)
    if (user is None) != (password_fd is None):
        sys.exit(3)
    password_bytes = 0
    if password_fd is not None:
        while True:
            chunk = os.read(password_fd, 4096)
            if not chunk:
                break
            password_bytes += len(chunk)
    with open(os.path.join(p["logs"], "stub-prepare-input.json"), "w") as handle:
        json.dump({"mode": mode, "user": user, "password_bytes": password_bytes}, handle)
    fail = os.environ.get("OD_STUB_PREPARE_FAIL")
    total = os.fstat(iso).st_size
    previous = read_state(p)
    no_attempt = bool(os.environ.get("OD_STUB_PREPARE_NO_ATTEMPT"))
    if previous is not None and previous.get("phase") == "completed":
        result(False, "completed", 1, {"code": "install_exists", "phase": 4, "message": "installation is completed"})
    if previous is None and os.path.exists(p["disk"]) and not target_untouched(p["disk"]):
        result(False, "none", 1, {"code": "install_exists", "phase": 0, "message": "the target disk is not untouched"})
    if previous is not None and previous.get("phase") in ("installing", "failed"):
        number = 3 if previous["phase"] == "installing" else 5
        if "--discard-target" not in options:
            result(False, previous["phase"], 1, {"code": "install_exists", "phase": number, "message": "the target needs the confirmation (discard_target)"})
        if os.environ.get("OD_STUB_MARKERS_COMPLETE") and previous.get("mode", "unattended") == "unattended":
            previous.update(phase="completed", completion={"source": "payload_marker"})
            previous.pop("failure", None)
            write_state(p, previous)
            result(False, "completed", 1, {"code": "install_exists", "phase": 4, "message": "the markers prove a finished installation"})
    if fail == "insufficient_space":
        result(False, None, 1, {"code": "insufficient_space", "required": 9 << 30, "available": 1 << 30, "message": "no space"})
    attempt = (previous or {}).get("attempt", 0) + 1
    die_step = int(os.environ.get("OD_STUB_DIE_AFTER_STEP", "0")) if previous is not None else 0
    died_marker = os.path.join(p["logs"], "stub-died")
    if os.path.exists(died_marker):
        die_step = 0

    def step_done(number: int) -> None:
        if die_step == number:
            open(died_marker, "w").close()
            os._exit(9)

    # Order of effects: the disk first, then the state file (a crash between them leaves the old state and an empty disk, and the
    # preparation can be repeated).
    if previous is not None and os.path.exists(p["disk"]):
        recreate_target(p["disk"])
    step_done(1)
    if os.path.exists(p["state"]):
        os.unlink(p["state"])
    step_done(2)
    shutil.rmtree(p["install"], ignore_errors=True)
    os.makedirs(p["install"])
    duration = float(os.environ.get("OD_STUB_PREPARE_MS", "1500")) / 1000
    preparing(1, attempt, no_attempt)
    time.sleep(duration / 6)
    if fail == "media_invalid":
        shutil.rmtree(p["install"], ignore_errors=True)
        result(False, None, 1, {"code": "media_invalid", "message": "no sources/install.wim"})
    preparing(2, attempt, no_attempt)
    for done in range(1, 6):
        time.sleep(duration / 6)
        emit(event="progress", step=2, completed=total * done // 5, total=total)
    preparing(3, attempt, no_attempt)
    emit(event="progress", step=3, completed=0, total=total)
    time.sleep(duration / 12)
    emit(event="progress", step=3, completed=total, total=total)
    if mode == "unattended":
        preparing(4, attempt, no_attempt)
    preparing(5, attempt, no_attempt)
    preparing(6, attempt, no_attempt)
    with open(p["media"], "wb") as handle:
        handle.write(b"stub media\n")
    state = {"schema_version": 2, "mode": mode, "phase": "prepared", "attempt": attempt, "restarts": 0,
             "iso": {"size_bytes": total, "sha256": hashlib.sha256(b"stub iso").hexdigest()}}
    if mode == "unattended":
        state["nonce"] = hashlib.sha256(os.urandom(8)).hexdigest()[:32]
        state["edition"] = {"index": 1, "name": "Pro"}
    step_done(3)
    write_state(p, state)
    step_done(4)
    emit(event="phase", phase="prepared", step=0, **attempt_field(attempt, no_attempt), restarts=0)
    result(True, "prepared", 0, **({} if no_attempt else {"attempt": attempt}))


# ---------------------------------------------------------------------------------------------------------------------
# status and finish


PHASE_WIRE = {"installing": 3, "failed": 5}


def decide_start(state: dict | None, boot_media: bool, pristine: bool | None) -> dict | None:
    """A copy of the table of `od_install::start::decide_start` (crates/od-install/src/start.rs) for the test; the crate is the original.
    `pristine` is None when the state of the target is unknown; the answer None is `TargetUnknown` (the caller reports an error)."""
    if state is None:
        if not boot_media or pristine is False:
            return {"action": "installed", "aux0": 0, "clear_install_dir": False, "drop_boot_media": boot_media}
        if pristine is None:
            return None
        return {"action": "not_prepared", "aux0": 0}
    phase, mode = state["phase"], state.get("mode", "unattended")
    if phase == "prepared":
        if pristine is None:
            return None
        return {"action": "install", "aux0": 0} if pristine else {"action": "not_prepared", "aux0": 2}
    if phase == "installing" and mode == "manual":
        return {"action": "resume_install", "aux0": 0}
    if phase in ("installing", "failed"):
        return {"action": "not_prepared", "aux0": PHASE_WIRE[phase]}
    return {"action": "installed", "aux0": 0, "clear_install_dir": True, "drop_boot_media": boot_media}


def do_status(options: dict) -> None:
    if os.environ.get("OD_STUB_STATUS_FAIL"):
        sys.exit(1)
    p = paths(options["--bundle"])
    state = read_state(p)
    extra: dict = {}
    if "--boot-media" in options:
        boot_media = options["--boot-media"] == "1"
        pristine = target_untouched(p["disk"]) if os.path.isfile(p["disk"]) else None
        start = decide_start(state, boot_media, pristine)
        if start is None:
            # The state of the target is unknown where it decides: no `start`, an `error`, a code other than 0 (as the real runner does).
            emit(event="status", phase=state["phase"] if state else "none", target_pristine=None,
                 error={"code": "io_error", "message": "the target disk cannot be read"})
            sys.exit(1)
        extra = {"target_pristine": pristine, "start": start}
    if state is None:
        emit(event="status", phase="none", **extra)
        return
    out = {"event": "status", "phase": state["phase"], "mode": state.get("mode", "unattended"), "attempt": state.get("attempt", 0),
           "restarts": state.get("restarts", 0), **extra}
    for key in ("completion", "failure", "updated_at", "edition"):
        if key in state:
            out[key] = state[key]
    emit(**out)


def do_finish(options: dict) -> None:
    p = paths(options["--bundle"])
    state = read_state(p)
    if state is None:
        result(False, None, 1, {"code": "install_not_prepared", "message": "no installation state"})
    if state["phase"] == "completed":
        result(False, "completed", 1, {"code": "install_exists", "message": "already completed"})
    if state.get("mode", "unattended") != "manual":
        result(False, state["phase"], 1, {"code": "unsupported", "message": "only a manual installation is finished by the user"})
    with open(p["disk"], "rb") as handle:
        head = handle.read(PAGE)
    if MARKER not in head:
        result(False, state["phase"], 1, {"code": "install_incomplete", "check": os.environ.get("OD_STUB_FINISH_CHECK", "no_gpt"),
                                          "message": "no partition table"})
    if os.path.exists(p["media"]):
        os.unlink(p["media"])
    state.update(phase="completed", completion={"source": "user"})
    write_state(p, state)
    emit(event="phase", phase="completed", step=0, attempt=state.get("attempt", 0), restarts=0)
    result(True, "completed", 0)


# ---------------------------------------------------------------------------------------------------------------------
# run


class FrameMemory:
    """The executor side of EXECUTOR_CHANNELS_V1 section 3: seqlock writer over the inherited memory object."""

    def __init__(self, fd: int) -> None:
        size = os.fstat(fd).st_size
        self.map = mmap.mmap(fd, size, mmap.MAP_SHARED, mmap.PROT_READ | mmap.PROT_WRITE)
        magic, version, header_size, slots, fmt, capacity, stride = struct.unpack_from("<4sHHIIQQ", self.map, 0)
        if magic != b"ODEF" or version != 1 or header_size != 128 or slots != 2 or fmt != 1 or stride != SHM_PAGE + capacity:
            sys.stderr.write("bad frame memory header\n")
            sys.exit(3)
        if size < SHM_PAGE + 2 * stride:
            sys.stderr.write("bad frame memory size\n")
            sys.exit(3)
        self.capacity = capacity
        self.stride = stride
        self.generation = 0
        self.current = 0
        self.last_seq = [0, 0]
        struct.pack_into("<I", self.map, 44, 1)  # writer_state: working

    def publish(self, epoch: int, width: int, height: int, seed: int, active: bool = True) -> None:
        slot = 0 if self.generation == 0 else 1 - self.current
        base = SHM_PAGE + slot * self.stride
        self.last_seq[slot] += 1
        struct.pack_into("<Q", self.map, base, self.last_seq[slot])  # odd: being written
        pixels = b""
        if active:
            row = bytes([seed & 0xFF, 0x40, 0x80, 0xFF]) * width
            pixels = row * height
            if len(pixels) > self.capacity:
                self.last_seq[slot] += 1
                struct.pack_into("<Q", self.map, base, self.last_seq[slot])
                oversize = struct.unpack_from("<Q", self.map, 48)[0] + 1
                struct.pack_into("<Q", self.map, 48, oversize)  # frames_oversize
                return  # oversize: not published
            self.map[base + SHM_PAGE:base + SHM_PAGE + len(pixels)] = pixels
        generation = self.generation + 1
        struct.pack_into("<QQIIII", self.map, base + 8, generation, epoch, width if active else 0, height if active else 0,
                         width * 4 if active else 0, 1 if active else 0)
        struct.pack_into("<Q", self.map, base + 40, generation)  # board_frame_generation: internal value
        self.last_seq[slot] += 1
        struct.pack_into("<Q", self.map, base, self.last_seq[slot])  # even: stable
        struct.pack_into("<I", self.map, 40, slot)
        struct.pack_into("<Q", self.map, 32, generation)  # last: generation of the object
        self.generation = generation
        self.current = slot

    def finish(self) -> None:
        struct.pack_into("<I", self.map, 44, 2)


class InputPipe:
    def __init__(self, fd: int) -> None:
        self.fd = fd
        self.buffer = b""
        self.eof = False
        self.records_read = 0
        self.invalid = 0
        self.version = 1
        header = b""
        deadline = time.monotonic() + 5
        while len(header) < 16 and time.monotonic() < deadline:
            chunk = os.read(fd, 16 - len(header))
            if not chunk:
                break
            header += chunk
        if (len(header) != 16 or header[:4] != b"ODEI" or
                struct.unpack_from("<HHII", header, 4) not in ((1, RECORD, 0, 0), (2, RECORD, 0, 0))):
            sys.stderr.write("bad input header\n")
            sys.exit(3)
        self.version = struct.unpack_from("<H", header, 4)[0]
        os.set_blocking(fd, False)

    def read(self) -> list[bytes]:
        records = []
        while not self.eof:
            try:
                chunk = os.read(self.fd, 64 * 64)
            except BlockingIOError:
                break
            if not chunk:
                self.eof = True
                break
            self.buffer += chunk
            if len(chunk) < 64 * 64:
                break
        while len(self.buffer) >= RECORD:
            records.append(self.buffer[:RECORD])
            self.buffer = self.buffer[RECORD:]
        if self.eof:
            self.buffer = b""
        return records


def decode(record: bytes) -> dict | None:
    if len(record) == RECORD and record[:4] == b"ODMR":
        version, screen, width, height = struct.unpack_from("<HHII", record, 4)
        if (version == 1 and screen == 0 and 1 <= width <= 4096 and 1 <= height <= 2304 and
                record[16:] == bytes(48)):
            return {"kind": "mode", "width": width, "height": height}
        return None
    (version, size, kind, flags, epoch, page, usage, value, abs_x, abs_y, wheel, pan) = struct.unpack_from("<IIIIQHHIHHii", record, 0)
    if version != 0x00010000 or size != 64 or record[44:] != bytes(20) or kind not in (KEY, MOTION, BUTTON, FOCUS_LOST):
        return None
    return {"kind": kind, "flags": flags, "epoch": epoch, "page": page, "usage": usage, "value": value, "x": abs_x, "y": abs_y,
            "wheel": wheel, "pan": pan}


def do_run(options: dict) -> None:
    p = paths(options["--bundle"])
    fd_option(options, "--lock-fd")
    input_fd = fd_option(options, "--input-fd")
    shm_fd = fd_option(options, "--frame-shm-fd")
    if os.environ.get("OD_STUB_UNSUPPORTED"):
        result(False, None, 4, {"code": "unsupported", "message": "build without the fixture feature"})
    state = read_state(p)
    mode = (state or {}).get("mode", "unattended")
    completion = options.get("--completion-source")
    if completion is not None and mode == "manual":
        sys.exit(3)
    if state is not None and state["phase"] in ("failed",) or (state is not None and state["phase"] == "installing" and mode == "unattended"):
        result(False, state["phase"], 1, {"code": "install_not_prepared", "message": "the owner of the installation is dead"})
    if mode == "manual" and (input_fd is None or shm_fd is None):
        sys.exit(3)
    if state is not None and state["phase"] == "completed":
        shutil.rmtree(p["install"], ignore_errors=True)  # unconditionally, then the installed system
        state = None
    installation = state is not None
    attempt = (state or {}).get("attempt", 0)
    if installation:
        state.update(phase="installing", restarts=0)
        write_state(p, state)
        emit(event="phase", phase="installing", step=0, attempt=attempt, restarts=0)
    ignore_term = bool(os.environ.get("OD_STUB_IGNORE_SIGTERM"))
    stop = {"term": False}

    def on_term(_signum, _frame):
        if not ignore_term:
            stop["term"] = True

    parent = os.getppid()
    watch_parent = "--stop-on-parent-exit" in options
    term_delay = float(os.environ.get("OD_STUB_TERM_DELAY_MS", "0")) / 1000
    frame_loop = bool(os.environ.get("OD_STUB_FRAME_LOOP"))
    frame_size = os.environ.get("OD_STUB_FRAME_SIZE", "640x480").split("x")

    signal.signal(signal.SIGTERM, on_term)
    pipe = InputPipe(input_fd) if input_fd is not None else None
    frames = FrameMemory(shm_fd) if shm_fd is not None else None
    epoch, width, height = 1, int(frame_size[0]), int(frame_size[1])
    seed = 1
    last_publish = 0.0
    dirty = True
    min_interval = float(os.environ.get("OD_STUB_FRAME_MIN_MS", "50")) / 1000
    pause_after = int(os.environ.get("OD_STUB_INPUT_PAUSE_AFTER", "0"))
    pause_ms = float(os.environ.get("OD_STUB_INPUT_PAUSE_MS", "0"))
    paused_until = 0.0
    paused_done = False
    pending: list[bytes] = []
    started = time.monotonic()
    unattended_ms = float(os.environ.get("OD_STUB_UNATTENDED_MS", "1200"))
    com1 = open(p["com1"], "a", buffering=1)
    com1.write(f"OD8 stub run start installation={int(installation)} mode={mode if installation else 'installed'}\n")
    outcome = None
    focus_lost_sent = False
    while outcome is None:
        if watch_parent and os.getppid() != parent and not stop["term"]:
            stop["term"] = True  # the death of VMHost is the same soft stop as SIGTERM (--stop-on-parent-exit)
        if stop["term"]:
            outcome = "sigterm"
            time.sleep(term_delay)  # a soft stop takes time (NVRAM, TPM, the report)
            break
        now = time.monotonic()
        if pipe is not None and now >= paused_until:
            pending.extend(pipe.read())
            while pending:
                record = pending.pop(0)
                pipe.records_read += 1
                event = decode(record)
                if event is not None and event["kind"] == "mode":
                    if pipe.version != 2:
                        pipe.invalid += 1
                        continue
                    epoch += 1
                    width, height = event["width"], event["height"]
                    com1.write(f"OD8 mode {width}x{height}\n")
                    dirty = True
                    continue
                if event is None:
                    pipe.invalid += 1
                    continue
                com1.write("OD8 stub input kind=%d flags=%d epoch=%d page=%d usage=%d value=%d abs=%d,%d wheel=%d\n"
                           % (event["kind"], event["flags"], event["epoch"], event["page"], event["usage"], event["value"],
                              event["x"], event["y"], event["wheel"]))
                seed += 1
                dirty = True
                if event["kind"] == KEY and event["value"] == 1:
                    if event["usage"] == USAGE_F2:
                        epoch += 1
                        width, height = (800, 600) if width == 640 else (640, 480)
                    elif event["usage"] == USAGE_F9:
                        with open(p["disk"], "r+b") as disk:
                            disk.write(MARKER)
                    elif event["usage"] == USAGE_F10:
                        outcome = "guest_shutdown"
                if pause_after and not paused_done and pipe.records_read >= pause_after:
                    paused_done = True
                    paused_until = time.monotonic() + pause_ms / 1000
                    break
            if pipe.eof and not focus_lost_sent:
                focus_lost_sent = True
                com1.write("OD8 stub input eof focus_lost\n")
        if frame_loop:
            seed += 1
            dirty = True
        if frames is not None and dirty and now - last_publish >= min_interval:
            frames.publish(epoch, width, height, seed)
            last_publish = now
            dirty = False
        if installation and mode == "unattended" and unattended_ms > 0 and (now - started) * 1000 >= unattended_ms and outcome is None:
            outcome = "guest_shutdown"
            if completion == "com1":
                com1.write("OD8 stubnonce firstlogon ok 0000\nOD8 stubnonce shutdown ok 1111\n")
        time.sleep(0.01)
    if frames is not None:
        frames.publish(epoch, width, height, seed)
        frames.finish()
    code = 0
    error = None
    phase = None
    if outcome == "sigterm":
        code = 5
        if installation and mode == "unattended":
            state.update(phase="failed", failure={"code": "host_stop"})
            write_state(p, state)
            error = {"code": "host_stop", "message": "stopped by the host"}
            phase = "failed"
        elif installation:
            phase = "installing"
    elif installation and mode == "unattended" and outcome == "guest_shutdown" and os.environ.get("OD_STUB_RUN_FAIL"):
        failure = os.environ["OD_STUB_RUN_FAIL"]
        state.update(phase="failed", failure={"code": failure, "message": "stub failure"})
        write_state(p, state)
        error = {"code": failure, "message": "stub failure"}
        phase = "failed"
        code = 1
    elif installation and mode == "unattended" and outcome == "guest_shutdown":
        state.update(phase="completed", completion={"source": "com1_marker" if completion == "com1" else "payload_marker"})
        write_state(p, state)
        emit(event="phase", phase="completed", step=0, attempt=attempt, restarts=0)
        phase = "completed"
    elif installation:
        phase = "installing"
    with open(os.path.join(p["logs"], "stub-run-report.json"), "w") as handle:
        json.dump({"records_read": pipe.records_read if pipe else 0, "invalid": pipe.invalid if pipe else 0,
                   "eof": bool(pipe and pipe.eof), "outcome": outcome}, handle)
    extra = {"outcome": outcome} if installation and mode == "manual" else {}
    result(code == 0, phase, code, error, **extra)


def main() -> None:
    verb, options = parse(sys.argv[1:])
    if "--bundle" not in options or not options["--bundle"].startswith("/"):
        sys.stderr.write("--bundle DIR (absolute) is required\n")
        sys.exit(3)
    p = paths(options["--bundle"])
    record_call(verb, p)
    os.dup2(os.open(os.path.join(p["logs"], f"stub-{verb}.err"), os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600), 2)
    handlers = {"prepare": do_prepare, "run": do_run, "finish": do_finish, "status": do_status}
    if verb not in handlers:
        sys.exit(3)
    handlers[verb](options)


if __name__ == "__main__":
    main()
