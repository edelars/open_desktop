#!/usr/bin/env python3
"""Frame channel smoke: `od-runner boot-firmware --frame-shm-fd N` (EXECUTOR_CHANNELS_V1 section 3).

Python plays VMHost: it creates the object (the `ODEF` header, two slots; an unlinked temporary file
stands in for `shm_open` + `shm_unlink`), passes the descriptor to the runner and reads the object
through a read-only mapping with the seqlock reader of section 3.3. The guest is the interactive
mode of the `install-fixture` UEFI application (see `runner_input_pipe_smoke.py`): a key it reads
draws a white square, Escape resets the machine. The board is `--guest windows --vcpus 2
--nvme-pci --xhci`, interleaved and `--parallel`.

Asserts: the first frame appears with a consistent `seq` and a sane header (the fixture's frame:
a white box centred at 7H/8); a key pressed through the input channel shows as a new frame within a
bounded time; `generation` and `mode_epoch` never decrease across the whole run and a guest reset
(`--reset-restarts`) raises `mode_epoch`; a frame larger than `slot_capacity` is not published and
is counted in `frames_oversize`; `writer_state` is 2 after the run; a bad object (header, size)
is refused with code 3 before the guest starts; counters in the report.

Python has no atomics or fences: the reader relies on the interpreter's own ordering and on the
re-read of `seq`; a failure here is a failure of the protocol only if it is repeatable.

    CARGO_TARGET_DIR=... python3 tests/system/runner_frame_shm_smoke.py [--scratch <new dir>]
        [--only interleaved|parallel]
"""

from __future__ import annotations

import argparse
import mmap
import os
import struct
import sys
import tempfile
import time
from pathlib import Path

from firmware_esp_boot_smoke import require
from install_fixture_route_smoke import build
from runner_input_pipe_smoke import ENTER, ESC, Session, letter, prepare, tap

PAGE = 16384
CAPACITY = 37_748_736
BACKGROUND = bytes((0x2E, 0x1C, 0x12))  # B, G, R of the fixture's dark blue
WHITE = bytes((0xFF, 0xFF, 0xFF))
FRAME_WAIT = 120.0


class FrameObject:
    """The shared object VMHost would create, plus its read-only view (the reader of section 3.3)."""

    def __init__(self, scratch: Path, name: str, capacity: int = CAPACITY, patch: dict | None = None, size: int | None = None):
        path = scratch / f"{name}.frame"
        self.fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
        os.unlink(path)
        self.capacity = capacity
        total = size if size is not None else PAGE + 2 * (PAGE + capacity)
        os.ftruncate(self.fd, total)
        header = bytearray(struct.pack("<4sHHIIQQ", b"ODEF", 1, 128, 2, 1, capacity, PAGE + capacity).ljust(128, b"\0"))
        for offset, value in (patch or {}).items():
            header[offset : offset + len(value)] = value
        os.pwrite(self.fd, bytes(header), 0)
        self.map = mmap.mmap(self.fd, total, flags=mmap.MAP_SHARED, prot=mmap.PROT_READ)

    def u32(self, offset: int) -> int:
        return struct.unpack_from("<I", self.map, offset)[0]

    def u64(self, offset: int) -> int:
        return struct.unpack_from("<Q", self.map, offset)[0]

    @property
    def writer_state(self) -> int:
        return self.u32(44)

    @property
    def oversize(self) -> int:
        return self.u64(48)

    @property
    def generation(self) -> int:
        return self.u64(32)

    def read(self):
        """One consistent frame (section 3.3) or None (no frame yet, or no consistent copy in 8 tries)."""
        if self.generation == 0:
            return None
        for _ in range(8):
            slot = self.u32(40)
            require(slot in (0, 1), f"current_slot {slot}")
            base = PAGE + slot * (PAGE + self.capacity)
            first = self.u64(base)
            if first & 1:
                continue
            generation, epoch, width, height, stride, flags, board_generation = struct.unpack_from("<QQIIIIQ", self.map, base + 8)
            require(flags in (0, 1), f"slot flags {flags:#x}")
            if flags & 1:
                require(1 <= width <= 4096 and 1 <= height <= 2304 and stride == width * 4 and epoch >= 1, f"active slot header {width}x{height} stride {stride} epoch {epoch}")
            else:
                require(width == height == stride == 0, "inactive slot with a size")
            require(stride * height <= self.capacity, "slot larger than its capacity")
            require(not any(self.map[base + 48 : base + 64]), "slot reserved bytes")
            pixels = bytes(self.map[base + PAGE : base + PAGE + stride * height])
            if self.u64(base) == first:
                return {"generation": generation, "epoch": epoch, "width": width, "height": height, "active": bool(flags & 1),
                        "pixels": pixels, "board_generation": board_generation}
        return None

    def pixel(self, frame, x: int, y: int) -> bytes:
        offset = y * frame["width"] * 4 + x * 4
        return frame["pixels"][offset : offset + 3]


class Watch:
    """Samples the object while waiting and checks that nothing ever goes backwards."""

    def __init__(self, frames: FrameObject, session: Session):
        self.frames, self.session = frames, session
        self.generation = 0
        self.epoch = 0
        self.samples = 0

    def poll(self):
        frame = self.frames.read()
        if frame is None:
            return None
        require(frame["generation"] >= self.generation, f"generation went back: {frame['generation']} < {self.generation}")
        require(frame["epoch"] >= self.epoch, f"mode_epoch went back: {frame['epoch']} < {self.epoch}")
        self.generation, self.epoch = frame["generation"], frame["epoch"]
        self.samples += 1
        return frame

    def wait(self, predicate, what: str, timeout: float = FRAME_WAIT):
        deadline = time.monotonic() + timeout
        while True:
            frame = self.poll()
            if frame is not None and predicate(frame):
                return frame
            require(self.session.process.poll() is None, f"the runner ended while waiting for {what}")
            require(time.monotonic() < deadline, f"timed out waiting for {what}")
            time.sleep(0.005)


def box_drawn(frames: FrameObject):
    def check(frame):
        if not frame["active"]:
            return False
        w, h = frame["width"], frame["height"]
        return frames.pixel(frame, w // 2, h // 8 * 7) == WHITE and frames.pixel(frame, 4, h // 4 * 3 + 12) == BACKGROUND
    return check


def square_drawn(frames: FrameObject):
    def check(frame):
        return frame["active"] and frames.pixel(frame, 4, frame["height"] // 4 * 3 + 12) == WHITE
    return check


def check_frames(env, label):
    frames = FrameObject(env["scratch"], f"{label}-frames")
    session = Session(env, f"{label}-frames", ["--reset-restarts", "2"], frame=frames)
    watch = Watch(frames, session)
    first = watch.wait(box_drawn(frames), "the fixture's frame")
    started = time.monotonic()
    first_epoch = first["epoch"]
    print(f"{label}: first frame {first['width']}x{first['height']}, generation {first['generation']}, epoch {first_epoch}", flush=True)
    # The guest's USB driver is up when the fixture draws; a key must show as a new frame.
    session.send(tap(letter("a")))
    shown = watch.wait(square_drawn(frames), "the keypress to show in the frame", 30)
    latency = time.monotonic() - started
    require(shown["generation"] > first["generation"] and shown["epoch"] == first_epoch, f"{label}: the keypress frame {shown['generation']} epoch {shown['epoch']}")
    print(f"{label}: a keypress showed in the frame after {latency:.2f} s (generation {shown['generation']})", flush=True)
    # A guest reset: the new board publishes above every earlier epoch.
    session.send(tap(ESC))
    after = watch.wait(lambda frame: frame["active"] and frame["epoch"] > first_epoch and box_drawn(frames)(frame), "the frame after a guest reset")
    print(f"{label}: a guest reset raised mode_epoch {first_epoch} -> {after['epoch']} (generation {after['generation']})", flush=True)
    session.send(tap(ENTER))
    report, code, stderr, _ = session.finish()
    require(code == 0 and report.get("stop_reason") == "Shutdown", f"{label}-frames: exit {code}: {stderr[-400:]} {report}")
    last = watch.poll()
    require(last is not None and last["generation"] >= after["generation"], f"{label}: no last frame")
    require(frames.writer_state == 2, f"{label}: writer_state {frames.writer_state} after the run")
    require(frames.oversize == 0, f"{label}: frames_oversize {frames.oversize}")
    counters = report["frame"]
    require(counters["published"] == frames.generation and counters["oversize"] == 0 and counters["boards"] == 2, f"{label}: counters {counters}")
    print(f"{label}: writer_state 2 after the run, {watch.samples} reader samples, counters {counters}", flush=True)


def check_oversize(env, label):
    frames = FrameObject(env["scratch"], f"{label}-oversize", capacity=PAGE * 4)
    session = Session(env, f"{label}-oversize", frame=frames)
    session.wait_ready()
    session.send(tap(ENTER))
    report, code, stderr, _ = session.finish()
    require(code == 0, f"{label}-oversize: exit {code}: {stderr[-300:]}")
    counters = report["frame"]
    require(frames.oversize > 0 and frames.generation == 0 and counters["oversize"] == frames.oversize and counters["published"] == 0,
            f"{label}-oversize: header {frames.oversize}/{frames.generation} counters {counters}")
    require(frames.read() is None and frames.writer_state == 2, f"{label}-oversize: a frame was published")
    print(f"{label}: a frame larger than slot_capacity is not published; frames_oversize = {frames.oversize}", flush=True)


def check_bad_objects(env, label):
    cases = (
        ("magic", {"patch": {0: b"XXXX"}}),
        ("version", {"patch": {4: b"\x02\x00"}}),
        ("slot-count", {"patch": {8: struct.pack("<I", 3)}}),
        ("capacity-unaligned", {"patch": {16: struct.pack("<Q", CAPACITY - 1)}}),
        ("executor-field", {"patch": {32: struct.pack("<Q", 1)}}),
        ("short-object", {"size": PAGE * 3}),
    )
    for name, kwargs in cases:
        frames = FrameObject(env["scratch"], f"{label}-bad-{name}", **kwargs)
        session = Session(env, f"{label}-bad-{name}", frame=frames)
        report, code, stderr, _ = session.finish(timeout=60)
        require(code == 3 and report.get("error", {}).get("kind") == "frame_shm_fd", f"{label}-{name}: exit {code}: {report}")
        require(not session.com1.exists(), f"{label}-{name}: the guest started")
    print(f"{label}: a bad object (header or size) is refused with code 3 before the guest starts", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--scratch", type=Path, help="keep the artifacts in this new directory")
    parser.add_argument("--only", choices=["interleaved", "parallel"])
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="od-frame-shm-") as name:
        scratch = options.scratch or Path(name)
        scratch.mkdir(parents=True, exist_ok=options.scratch is None)
        runner, tool, rom, app_dir = build(scratch)
        media, payload, target_size, _ = prepare(scratch, tool, app_dir)
        env = {"scratch": scratch, "runner": runner, "rom": rom, "media": media, "payload": payload, "target_size": target_size}
        for label, mode in (("interleaved", []), ("parallel", ["--parallel", "--turbo-order", "tso"])):
            if options.only and options.only != label:
                continue
            env["mode"] = mode
            if label == "interleaved":
                check_bad_objects(env, label)
            check_frames(env, label)
            check_oversize(env, label)
        print("runner frame shm smoke: ok")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, RuntimeError, ValueError) as error:
        print(f"runner frame shm smoke: {error}", file=sys.stderr)
        raise SystemExit(1) from error
