#!/usr/bin/env python3
"""Build the code-only flat Long64 S10B display/graphics probe."""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RIP = 0x9000
DISPLAY = 0xFC00_0000
FRAMEBUFFER = 0xF800_0000
GRAPHICS = 0xFC40_0000
IMAGE = 0xFC60_0000
WIDTH = 800
HEIGHT = 600
STRIDE = WIDTH * 4
PIXELS = WIDTH * HEIGHT
FORMAT_BGRX8888 = 1
MAGIC = 0x5847_444F
GRAPHICS_VERSION = 0x0001_0000
READY = 1
LOST = 2
SLOT_EMPTY = 0
SLOT_PENDING = 1
SLOT_DONE = 2
SUCCESS_RAX = 0


def _load_display_builder():
    path = ROOT / "tools/build/build_stage10_display_probe.py"
    spec = importlib.util.spec_from_file_location("stage10_display_assembler", path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


DISPLAY_BUILDER = _load_display_builder()
Assembler = DISPLAY_BUILDER.Assembler


def u32(value: int) -> bytes:
    return struct.pack("<I", value & 0xFFFF_FFFF)


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class ProbeAssembler(Assembler):
    """Use the existing hand assembler and add near rel32 jumps for long paths."""

    def __init__(self) -> None:
        super().__init__()
        self.fixups32: list[tuple[int, str]] = []

    def jump32(self, opcode: bytes, target: str) -> None:
        self.emit(opcode, bytes(4))
        self.fixups32.append((len(self.code) - 4, target))

    def finish(self) -> bytes:
        code = bytearray(super().finish())
        for position, target in self.fixups32:
            displacement = self.labels[target] - (position + 4)
            struct.pack_into("<i", code, position, displacement)
        return bytes(code)


class Program:
    """Small encoding helpers for the explicitly used Long64 integer subset."""

    def __init__(self) -> None:
        self.a = ProbeAssembler()
        self.check_id = 0
        self.await_id = 0

    def label(self, name: str) -> None:
        self.a.label(name)

    def read(self, base: int, offset: int, destination: int = 10) -> None:
        # mov r32, [base+disp8], with REX.R for r8d..r15d.
        reg = destination & 7
        mod = 0x40 if offset <= 0x7F else 0x80
        displacement = bytes([offset]) if mod == 0x40 else u32(offset)
        parts: list[bytes | int] = []
        if destination >= 8:
            parts.append(0x44)
        parts.extend([0x8B, mod | (reg << 3) | base, displacement])
        self.a.emit(*parts)

    def write_reg(self, base: int, offset: int, source: int = 1) -> None:
        # mov [base+disp8], r32, with REX.R for r8d..r15d.
        reg = source & 7
        mod = 0x40 if offset <= 0x7F else 0x80
        displacement = bytes([offset]) if mod == 0x40 else u32(offset)
        parts: list[bytes | int] = []
        if source >= 8:
            parts.append(0x44)
        parts.extend([0x89, mod | (reg << 3) | base, displacement])
        self.a.emit(*parts)

    def store_reg(self, base: int, offset: int, source: int) -> None:
        self.write_reg(base, offset, source)

    def imm(self, register: int, value: int) -> None:
        parts: list[bytes | int] = []
        if register >= 8:
            parts.append(0x41)
        parts.extend([0xB8 + (register & 7), u32(value)])
        self.a.emit(*parts)

    def store_imm(self, base: int, offset: int, value: int, scratch: int = 1) -> None:
        self.imm(scratch, value)
        self.write_reg(base, offset, scratch)

    def compare(self, register: int, value: int) -> None:
        if register == 0:
            self.a.emit(0x3D, u32(value))
        else:
            if register >= 8:
                self.a.emit(0x41)
            self.a.emit(0x81, 0xF8 | (register & 7), u32(value))

    def compare_reg(self, left: int, right: int) -> None:
        rex = 0x40 | (0x04 if right >= 8 else 0) | (0x01 if left >= 8 else 0)
        if rex != 0x40:
            self.a.emit(rex)
        self.a.emit(0x39, 0xC0 | ((right & 7) << 3) | (left & 7))

    def check_eq(self, base: int, offset: int, value: int, diagnostic: int) -> None:
        self.check_id += 1
        label = f"check_ok_{self.check_id}"
        self.read(base, offset)
        self.compare(10, value)
        self.a.jump8(0x74, label)
        self.imm(0, diagnostic)
        self.a.emit(0xF4)
        self.label(label)

    def check_eq_reg(self, base: int, offset: int, register: int, diagnostic: int) -> None:
        self.check_id += 1
        label = f"check_reg_ok_{self.check_id}"
        self.read(base, offset)
        self.compare_reg(10, register)
        self.a.jump8(0x74, label)
        self.imm(0, diagnostic)
        self.a.emit(0xF4)
        self.label(label)

    def mfence(self) -> None:
        self.a.emit(0x0F, 0xAE, 0xF0)

    def submit(
        self,
        fence: int,
        op: int,
        object_id: int,
        args: tuple[int, int, int],
        gpa: int,
        size: int,
        arg_registers: dict[int, int] | None = None,
        defer_ack: bool = False,
    ) -> None:
        for offset, value in [
            (0x40, fence), (0x44, op), (0x48, object_id),
            (0x4C, args[0]), (0x50, args[1]), (0x54, args[2]),
            (0x58, gpa & 0xFFFF_FFFF), (0x5C, gpa >> 32), (0x60, size),
        ]:
            self.store_imm(7, offset, value)
        for index, register in (arg_registers or {}).items():
            self.write_reg(7, 0x4C + index * 4, register)
        self.store_reg(7, 0x14, 12)
        self.mfence()
        self.store_imm(7, 0x18, 2)
        self.mfence()
        self.check_eq(7, 0x1C, 0, 0x100 + fence)
        self.check_eq_reg(7, 0x0C, 12, 0x120 + fence)
        self.await_done(fence, defer_ack)

    def await_done(self, fence: int, defer_ack: bool = False) -> None:
        self.await_id += 1
        suffix = f"{fence}_{self.await_id}"
        poll = f"poll_{suffix}"
        done = f"done_{suffix}"
        success = f"success_{suffix}"
        self.label(poll)
        self.mfence()
        self.check_eq_reg(7, 0x0C, 12, 0x140 + fence)
        self.read(7, 0x20)
        self.compare(10, SLOT_PENDING)
        self.a.jump8(0x74, f"pending_{suffix}")
        self.compare(10, SLOT_DONE)
        self.a.jump8(0x74, done)
        self.imm(0, 0x1A0 + fence)
        self.a.emit(0xF4)
        self.label(f"pending_{suffix}")
        self.read(7, 0x08)
        self.compare(10, READY)
        self.a.jump8(0x74, poll)
        self.imm(0, 0x160 + fence)
        self.a.emit(0xF4)
        self.label(done)
        self.check_eq(7, 0x24, fence, 0x1C0 + fence)
        self.check_eq_reg(7, 0x0C, 12, 0x1E0 + fence)
        self.mfence()
        self.read(7, 0x28, 11)
        self.compare(11, 0)
        self.a.jump32(b"\x0F\x84", success)
        self.ack(fence)
        self.imm(0, 0x200)
        self.a.emit(0x44, 0x01, 0xD8)  # add eax, r11d
        self.a.emit(0xF4)
        self.label(success)
        if not defer_ack:
            self.ack(fence)

    def ack(self, fence: int) -> None:
        self.store_reg(7, 0x14, 12)
        self.store_imm(7, 0x34, fence)
        self.mfence()
        self.store_imm(7, 0x18, 3)
        self.mfence()
        self.check_eq(7, 0x1C, 0, 0x280 + fence)
        self.check_eq(7, 0x20, SLOT_EMPTY, 0x2A0 + fence)
        self.check_eq(7, 0x24, 0, 0x2C0 + fence)
        self.check_eq(7, 0x30, fence, 0x2E0 + fence)
        self.check_eq_reg(7, 0x0C, 12, 0x2F0 + fence)

    def finish(self) -> bytes:
        return self.a.finish()


def _emit_display_checks(p: Program) -> None:
    for offset, value, diagnostic in [
        (0x70, 1, 0x301), (0x60, WIDTH, 0x302), (0x64, HEIGHT, 0x303),
        (0x68, FORMAT_BGRX8888, 0x304), (0x6C, STRIDE, 0x305),
    ]:
        p.check_eq(6, offset, value, diagnostic)


def _emit_frame_transfer(p: Program, fence: int) -> None:
    # PRESENT status/fence/epoch were checked by submit(); recheck immediately around readback.
    p.mfence()
    p.check_eq_reg(7, 0x0C, 12, 0x320 + fence)
    p.check_eq(7, 0x20, SLOT_DONE, 0x330 + fence)
    p.check_eq(7, 0x24, fence, 0x340 + fence)
    p.check_eq(7, 0x28, 0, 0x350 + fence)
    _emit_display_checks(p)
    p.imm(6, IMAGE)
    p.imm(7, FRAMEBUFFER)
    p.imm(1, PIXELS)
    p.a.emit(0xF3, 0xA5)  # rep movsd: 480000 dwords, image to display framebuffer
    p.mfence()
    p.imm(6, DISPLAY)
    p.imm(7, GRAPHICS)
    p.check_eq_reg(7, 0x0C, 12, 0x360 + fence)
    p.check_eq(7, 0x20, SLOT_DONE, 0x370 + fence)
    p.check_eq(7, 0x24, fence, 0x380 + fence)
    p.check_eq(7, 0x28, 0, 0x390 + fence)
    _emit_display_checks(p)
    # Preserve the actual 64-bit display generation and refuse u64 exhaustion.
    p.read(6, 0x80, 13)
    p.read(6, 0x84, 14)
    p.compare(13, 0xFFFF_FFFF)
    p.a.jump8(0x75, f"generation_increment_{fence}")
    p.compare(14, 0xFFFF_FFFF)
    p.a.jump8(0x74, f"generation_overflow_{fence}")
    p.label(f"generation_increment_{fence}")
    p.a.emit(0x41, 0x83, 0xC5, 0x01)  # add r13d, 1
    p.a.emit(0x41, 0x83, 0xD6, 0x00)  # adc r14d, 0
    p.a.jump8(0xEB, f"generation_ready_{fence}")
    p.label(f"generation_overflow_{fence}")
    p.imm(0, 0x3D2)
    p.a.emit(0xF4)
    p.label(f"generation_ready_{fence}")
    p.store_imm(6, 0x80, 1)
    p.mfence()
    p.check_eq(6, 0x70, 3, 0x3A0 + fence)
    p.check_eq_reg(6, 0x80, 13, 0x3B0 + fence)
    p.check_eq_reg(6, 0x84, 14, 0x3C0 + fence)
    p.ack(fence)


def assemble_probe() -> bytes:
    p = Program()
    p.imm(6, DISPLAY)
    p.imm(7, GRAPHICS)
    p.check_eq(7, 0x00, MAGIC, 0x401)
    p.check_eq(7, 0x04, GRAPHICS_VERSION, 0x402)
    p.read(7, 0x0C, 12)
    p.compare(12, 0)
    p.a.jump8(0x75, "epoch_nonzero")
    p.imm(0, 0x408)
    p.a.emit(0xF4)
    p.label("epoch_nonzero")
    p.store_imm(7, 0x10, GRAPHICS_VERSION)
    p.store_reg(7, 0x14, 12)
    p.mfence()
    p.store_imm(7, 0x18, 1)
    p.mfence()
    p.check_eq(7, 0x1C, 0, 0x404)
    p.check_eq(7, 0x08, READY, 0x405)
    p.check_eq_reg(7, 0x0C, 12, 0x409)
    for offset, value in [(0x40, WIDTH), (0x44, HEIGHT), (0x48, FORMAT_BGRX8888)]:
        p.store_imm(6, offset, value)
    p.store_imm(6, 0x4C, 1)
    p.mfence()
    _emit_display_checks(p)

    p.submit(1, 1, 1, (WIDTH, HEIGHT, 0), 0, 0)
    p.submit(2, 5, 1, (0, 0, 0), 0, 0, {0: 9})
    p.compare(8, 1)
    p.a.jump32(b"\x0F\x84", "scene_a")
    p.compare(8, 2)
    p.a.jump32(b"\x0F\x84", "scene_b")
    p.imm(0, 0x407)
    p.a.emit(0xF4)

    # Scene A's PRESENT is fence 3; TARGET is destroyed at fence 4.
    p.label("scene_a")
    p.submit(3, 7, 1, (0, 0, 0), 0, 0, defer_ack=True)
    _emit_frame_transfer(p, 3)
    p.submit(4, 8, 1, (0, 0, 0), 0, 0)
    p.imm(0, SUCCESS_RAX)
    p.a.emit(0xF4)

    p.label("scene_b")
    for index, operation, address, size in [
        (3, 2, 0x20000, 36),
        (4, 3, 0x21000, 0),
        (5, 4, 0x22000, 0),
    ]:
        if size == 0:
            p.imm(10, address)
            p.a.emit(0x41, 0x8B, 0x4A, 0x04)  # mov ecx, [r10+4] dwords
            p.a.emit(0xC1, 0xE1, 0x02)  # shl ecx, 2 => BYTES
            p.write_reg(7, 0x60)
            p.imm(1, address)
            p.write_reg(7, 0x58)
            p.store_imm(7, 0x5C, 0)
            p.store_imm(7, 0x54, 0)
            p.store_imm(7, 0x50, 0)
            p.store_imm(7, 0x4C, 0)
            p.store_imm(7, 0x48, index)
            p.store_imm(7, 0x44, operation)
            p.store_imm(7, 0x40, index)
            p.store_reg(7, 0x14, 12)
            p.mfence()
            p.store_imm(7, 0x18, 2)
            p.mfence()
            p.check_eq(7, 0x1C, 0, 0x100 + index)
            p.await_done(index)
        else:
            p.submit(index, operation, index, (0, 0, 0), address, size)
    p.submit(6, 6, 1, (3, 4, 5), 0, 0)
    p.submit(7, 7, 1, (0, 0, 0), 0, 0, defer_ack=True)
    _emit_frame_transfer(p, 7)
    for fence, resource in [(8, 3), (9, 4), (10, 5)]:
        p.submit(fence, 8, resource, (0, 0, 0), 0, 0)
    p.submit(11, 8, 1, (0, 0, 0), 0, 0)
    p.imm(0, SUCCESS_RAX)
    p.a.emit(0xF4)
    return p.finish()


def build() -> tuple[bytes, dict]:
    code = assemble_probe()
    manifest = {
        "schema_version": 1,
        "name": "Stage10GraphicsDisplayProbeV1",
        "generator": "tools/build/build_stage10_graphics_probe.py",
        "command": "python3 tools/build/build_stage10_graphics_probe.py --output-dir tests/fixtures/guest/stage10",
        "fixture": "graphics_probe.bin",
        "fixture_format": "raw executable bytes loaded at GPA 0x9000; harness supplies all runtime RAM",
        "entry_gpa": RIP,
        "scene_register": "R8D: 1=A, 2=B",
        "clear_register": "R9D: RGBA8 little-endian",
        "epoch_source": "R12D is read once from graphics EPOCH before OPEN; zero is rejected; all EXPECT writes and later EPOCH checks use R12D",
        "display_generation": "R13D:R14D captures FRAME_GENERATION LO:HI before the doorbell; checked increment by one includes carry, and u64 exhaustion is rejected",
        "success_rax": 0,
        "failure_rax": "diagnostic ID or 0x200 + graphics STATUS; all failures HLT before frame publication unless PRESENT already succeeded",
        "code_bytes": len(code),
        "runtime_inputs": {
            "vertices": {"gpa": 0x20000, "bytes": 36},
            "vertex_shader": {"gpa": 0x21000, "byte_length": "u32 at GPA+4 times 4"},
            "pixel_shader": {"gpa": 0x22000, "byte_length": "u32 at GPA+4 times 4"},
        },
        "display": {"registers": DISPLAY, "framebuffer": FRAMEBUFFER, "image": IMAGE,
                     "width": WIDTH, "height": HEIGHT, "stride": STRIDE,
                     "format": FORMAT_BGRX8888, "dwords_copied": PIXELS},
        "graphics_registers": GRAPHICS,
        "diagnostics": {
            "0x100+fence": "SUBMIT RESULT not OK; not accepted; no ACK",
            "0x200+status": "accepted command DONE with non-OK STATUS; ACK then HLT",
            "0x300..0x3cf": "display mode/frame publication mismatch; generation exhaustion is 0x3d2",
            "0x400..0x409": "graphics OPEN / state / epoch mismatch; epoch zero is 0x408",
            "other fixed codes": "identified register or queue invariant failure; no host fallback",
        },
    }
    manifest["fixture_sha256"] = sha256(code)
    return code, manifest


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output-dir", type=Path, required=True)
    args = parser.parse_args(argv)
    image, manifest = build()
    args.output_dir.mkdir(parents=True, exist_ok=True)
    (args.output_dir / "graphics_probe.bin").write_bytes(image)
    (args.output_dir / "graphics_probe.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"fixture_sha256={manifest['fixture_sha256']} code_bytes={manifest['code_bytes']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
