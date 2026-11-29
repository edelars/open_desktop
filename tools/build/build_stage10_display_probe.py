#!/usr/bin/env python3
"""Build the Stage 10 guest display probe (S10-08/S10-15): image and JSON manifest.

The probe is own freestanding x86-64 code, hand-assembled here (no external
assembler, no foreign boot code). It is wrapped in the ODFWIMG1 firmware image
container (docs/specs/FIRMWARE_BOOT.md 3.2) and is run by the firmware board
(od-machine load_firmware_image / run_boot), the same path that already
executes dword MMIO stores for the display registers (DISPLAY_DEVICE.md 13.1).

Guest program, Long64 CPL0, identity-mapped boot page tables:

1. by default, write WIDTH, HEIGHT, FORMAT and MODE_COMMIT (dword MMIO stores);
2. read STATUS into EDX (expected 0x1: ACTIVE);
3. store the `bars` pattern of tests/fixtures/guest/stage10/README.md into the
   framebuffer memory, one dword per pixel, computed by the guest;
4. write FRAME_GENERATION (doorbell), read STATUS into R9D (expected 0x3);
5. HLT.

Pattern in the guest, without division: `acc` counts 8 per pixel and the bar
index `idx` (seed mod 8 at the start of each row) is incremented, modulo 8, each time
`acc` reaches WIDTH (then WIDTH is subtracted). For WIDTH >= 8 this equals
(x * 8 // WIDTH + seed) mod 8 for every x, the formula of the reference.

The stored image is the container with trailing zero bytes trimmed; the loader
pads it with zeros to 4 MiB. The CRC32 in the header is computed over the padded
image, exactly as the firmware board checks it.

With `--second-screen`, the same guest continues after screen 0 and configures
screen 1 at its mirrored register block, paints the fixed 80x60 checker fixture
into its own framebuffer, rings its generation doorbell, and then halts.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import struct
import sys
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

IMAGE_BYTES = 0x0040_0000
HEADER_BYTES = 0x40
LINK_BASE = 0x0020_0000
CRC_OFFSET = 0x30
CODE_OFFSET = HEADER_BYTES
TABLE_OFFSET = 0x100
TABLE_GVA = LINK_BASE + TABLE_OFFSET

DISPLAY_REGISTERS_BASE = 0xFC00_0000
DISPLAY_FRAMEBUFFER_BASE = 0xF800_0000
FORMAT_BGRX8888 = 1
MIN_WIDTH = 8
MAX_WIDTH = 4096
MAX_HEIGHT = 2304
BAR_COUNT = 8
STATUS_AFTER_COMMIT = 0x1  # ACTIVE
STATUS_AFTER_FRAME = 0x3  # ACTIVE | FRAME_SINCE_COMMIT
BUDGET_FACTOR = 2


class BuildError(Exception):
    pass


def _load_display_pattern():
    path = ROOT / "tools/build/display_pattern.py"
    spec = importlib.util.spec_from_file_location("display_pattern_for_stage10_probe", path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


DISPLAY_PATTERN = _load_display_pattern()


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def u32(value: int) -> bytes:
    return struct.pack("<I", value)


class Assembler:
    """Straight-line code with short backward and forward jumps."""

    def __init__(self) -> None:
        self.code = bytearray()
        self.labels: dict[str, int] = {}
        self.fixups: list[tuple[int, str]] = []

    def emit(self, *parts: bytes | int) -> None:
        for part in parts:
            if isinstance(part, int):
                self.code.append(part)
            else:
                self.code += part

    def label(self, name: str) -> None:
        self.labels[name] = len(self.code)

    def jump8(self, opcode: int, target: str) -> None:
        self.emit(opcode, 0)
        self.fixups.append((len(self.code) - 1, target))

    def finish(self) -> bytes:
        for position, target in self.fixups:
            displacement = self.labels[target] - (position + 1)
            if not -128 <= displacement <= 127:
                raise BuildError(f"jump to {target} does not fit in rel8: {displacement}")
            self.code[position] = displacement & 0xFF
        return bytes(self.code)


def bars_table_dwords() -> list[int]:
    """Eight 0x00RRGGBB values, in the reference order (display_pattern.BARS_COLORS)."""
    return [(r << 16) | (g << 8) | b for r, g, b in DISPLAY_PATTERN.BARS_COLORS]


def validate_parameters(pattern: str, width: int, height: int, seed: int) -> None:
    if pattern != "bars":
        raise BuildError("only the bars pattern is implemented by the guest probe")
    if not MIN_WIDTH <= width <= MAX_WIDTH:
        raise BuildError(f"width must be in {MIN_WIDTH}..{MAX_WIDTH}")
    if not 1 <= height <= MAX_HEIGHT:
        raise BuildError(f"height must be in 1..{MAX_HEIGHT}")
    if not 0 <= seed <= 0xFFFFFFFF:
        raise BuildError("seed must fit in 32 bits")


def assemble_probe(
    width: int,
    height: int,
    seed: int,
    *,
    table_gva: int = TABLE_GVA,
    halt: bool = True,
    read_frame_status: bool = True,
    save_frame_status: bool = False,
    benchmark_loop: bool = False,
) -> tuple[bytes, int]:
    """Return (machine code, retired instruction count up to and including HLT)."""
    a = Assembler()
    # Display registers: ESI = 0xFC000000.
    a.emit(0xBE, u32(DISPLAY_REGISTERS_BASE))  # mov esi, imm32
    a.emit(0xB9, u32(width), 0x89, 0x4E, 0x40)  # mov ecx, W ; mov [rsi+0x40], ecx
    a.emit(0xB9, u32(height), 0x89, 0x4E, 0x44)  # mov ecx, H ; mov [rsi+0x44], ecx
    a.emit(0xB9, u32(FORMAT_BGRX8888), 0x89, 0x4E, 0x48)  # mov ecx, 1 ; mov [rsi+FORMAT], ecx
    a.emit(0x89, 0x4E, 0x4C)  # mov [rsi+MODE_COMMIT], ecx (ECX = 1)
    a.emit(0x8B, 0x56, 0x70)  # mov edx, [rsi+STATUS]
    a.emit(0xBF, u32(DISPLAY_FRAMEBUFFER_BASE))  # mov edi, framebuffer
    a.emit(0xBD, u32(height))  # mov ebp, H
    setup = 11
    a.label("row")
    a.emit(0xB9, u32(width))  # mov ecx, W
    a.emit(0x45, 0x31, 0xC0)  # xor r8d, r8d  (acc)
    a.emit(0xBB, u32(seed & 7))  # mov ebx, seed mod 8  (idx)
    a.label("pixel")
    a.emit(0x8B, 0x04, 0x9D, u32(table_gva))  # mov eax, [rbx*4 + table]
    a.emit(0x89, 0x07)  # mov [rdi], eax
    a.emit(0x83, 0xC7, 0x04)  # add edi, 4
    a.emit(0x41, 0x83, 0xC0, 0x08)  # add r8d, 8
    a.emit(0x41, 0x81, 0xF8, u32(width))  # cmp r8d, W
    a.jump8(0x72, "skip")  # jb skip
    a.emit(0x41, 0x81, 0xE8, u32(width))  # sub r8d, W
    a.emit(0xFF, 0xC3)  # inc ebx
    a.emit(0x83, 0xE3, 0x07)  # and ebx, 7
    a.label("skip")
    a.emit(0xFF, 0xC9)  # dec ecx
    a.jump8(0x75, "pixel")  # jnz pixel
    a.emit(0xFF, 0xCD)  # dec ebp
    a.jump8(0x75, "row")  # jnz row
    a.emit(0xB9, u32(1), 0x89, 0x8E, u32(0x80))  # mov ecx, 1 ; mov [rsi+FRAME_GENERATION], ecx
    if read_frame_status:
        a.emit(0x44, 0x8B, 0x4E, 0x70)  # mov r9d, [rsi+STATUS]
        if save_frame_status:
            a.emit(0x45, 0x89, 0xCC)  # mov r12d, r9d (screen-1 loop uses r9d)
    if benchmark_loop:
        # S10-10 opt-in: pixels are drawn once, then the guest produces one new
        # generation per owner-run quantum.  The host holds execution until the
        # matching Metal presentation ACK, so this loop cannot outrun the reader.
        a.emit(0x41, 0xBB, u32(1))  # mov r11d, 1 (frame generation already published above)
        a.label("benchmark_generation")
        a.emit(0x41, 0xFF, 0xC3)  # inc r11d
        a.emit(0x44, 0x89, 0x9E, u32(0x80))  # mov [rsi+FRAME_GENERATION], r11d
        a.emit(0xB9, u32(750_000))  # mov ecx, 750000
        a.label("benchmark_delay")
        a.emit(0xFF, 0xC9)  # dec ecx
        a.jump8(0x75, "benchmark_delay")  # jnz; 1.5M instructions separate generations
        a.jump8(0xEB, "benchmark_generation")
    if halt:
        a.emit(0xF4)  # hlt
    tail = (5 if save_frame_status else 4) if read_frame_status else 3
    # Per row: 3 before the pixel loop, 2 after; per pixel 8, and 3 more for each of
    # the 8 carries (WIDTH >= 8: acc < WIDTH after each pixel, so one subtraction suffices).
    per_row = 3 + 2 + 8 * width + 3 * BAR_COUNT
    return a.finish(), setup + height * per_row + tail


def assemble_checker_second_screen() -> tuple[bytes, int]:
    """Guest code that commits and paints screen 1's 80x60 seeded checker."""
    a = Assembler()
    # Screen 1 mirrors screen 0's register block at +0x300; framebuffer 1 is 0xF4000000.
    a.emit(0xBE, u32(DISPLAY_REGISTERS_BASE + 0x300))  # mov esi, S1 registers
    a.emit(0xB9, u32(80), 0x89, 0x8E, u32(0x40))  # width at S1_WIDTH (+0x340)
    a.emit(0xB9, u32(60), 0x89, 0x8E, u32(0x44))  # height at S1_HEIGHT (+0x344)
    a.emit(0xB9, u32(FORMAT_BGRX8888), 0x89, 0x8E, u32(0x48))
    a.emit(0xB9, u32(1), 0x89, 0x8E, u32(0x4C))  # S1_MODE_COMMIT
    a.emit(0xBF, u32(0xF400_0000))  # framebuffer 1
    a.emit(0xBD, u32(60))  # ebp = row count
    a.emit(0x45, 0x31, 0xC0)  # r8d = vertical checker parity
    a.emit(0x45, 0x31, 0xC9)  # r9d = rows in current 8-row cell
    a.label("checker_row")
    a.emit(0xB9, u32(80))  # ecx = pixels in row
    a.emit(0x44, 0x89, 0xC3)  # ebx = vertical parity (initial horizontal parity)
    a.emit(0x41, 0xBA, u32(8))  # r10d = pixels left in this 8-pixel cell
    a.label("checker_pixel")
    a.emit(0x85, 0xDB)  # test ebx, ebx
    a.jump8(0x75, "checker_light")
    a.emit(0xB8, u32(0))  # black cell
    a.jump8(0xEB, "checker_store")
    a.label("checker_light")
    a.emit(0xB8, u32(0x007F_BFDF))  # seed 0x204080 in BGRX memory order
    a.label("checker_store")
    a.emit(0x89, 0x07, 0x83, 0xC7, 0x04)  # store pixel; advance framebuffer
    a.emit(0x41, 0xFF, 0xCA)  # dec r10d
    a.jump8(0x75, "checker_same_cell")
    a.emit(0x83, 0xF3, 0x01)  # xor ebx, 1
    a.emit(0x41, 0xBA, u32(8))
    a.label("checker_same_cell")
    a.emit(0xFF, 0xC9)  # dec ecx
    a.jump8(0x75, "checker_pixel")
    a.emit(0x41, 0xFF, 0xC1)  # inc r9d
    a.emit(0x41, 0x83, 0xF9, 0x08)  # cmp r9d, 8
    a.jump8(0x75, "checker_next_row")
    a.emit(0x41, 0x83, 0xF0, 0x01)  # xor r8d, 1
    a.emit(0x45, 0x31, 0xC9)  # reset r9d row-in-cell counter
    a.label("checker_next_row")
    a.emit(0xFF, 0xCD)  # dec ebp
    a.jump8(0x75, "checker_row")
    a.emit(0xB9, u32(1), 0x89, 0x8E, u32(0x80))  # S1_FRAME_GENERATION
    # Guest HLT follows the return; this block itself does not terminate.
    # Count is exact for the fixed 80x60 loop, including taken/not-taken branches and
    # the generation doorbell. Kept as a named fixture constant and checked by the loader.
    retired = 47_310
    return a.finish(), retired


def build_image(
    code: bytes, *, table_offset: int = TABLE_OFFSET, allow_code_table_gap: bool = False,
    handoff_minor_max: int = 0,
) -> bytes:
    """ODFWIMG1 container, trailing zero bytes trimmed; CRC32 over the padded image."""
    if CODE_OFFSET + len(code) > table_offset and not allow_code_table_gap:
        raise BuildError("code overlaps the color table")
    table = b"".join(u32(value) for value in bars_table_dwords())
    full = bytearray(IMAGE_BYTES)
    full[0:8] = b"ODFWIMG1"
    full[0x08:0x0C] = u32(1)  # format_version
    full[0x0C:0x10] = u32(HEADER_BYTES)
    full[0x10:0x18] = struct.pack("<Q", IMAGE_BYTES)
    full[0x18:0x20] = struct.pack("<Q", LINK_BASE)
    full[0x20:0x28] = struct.pack("<Q", CODE_OFFSET)  # entry_offset
    full[0x28:0x2A] = struct.pack("<H", 1)  # handoff_major
    if not 0 <= handoff_minor_max <= 0xFFFF:
        raise BuildError("handoff_minor_max must be in 0..65535")
    full[0x2A:0x2C] = struct.pack("<H", handoff_minor_max)
    full[CODE_OFFSET : CODE_OFFSET + len(code)] = code
    full[table_offset : table_offset + len(table)] = table
    full[CRC_OFFSET : CRC_OFFSET + 4] = u32(zlib.crc32(bytes(full)))
    return bytes(full[: max(table_offset + len(table), CODE_OFFSET + len(code))])


def pad_image(stored: bytes) -> bytes:
    if len(stored) > IMAGE_BYTES:
        raise BuildError("stored image is longer than the firmware image")
    return stored + bytes(IMAGE_BYTES - len(stored))


def image_crc_is_valid(stored: bytes) -> bool:
    full = bytearray(pad_image(stored))
    expected = struct.unpack_from("<I", full, CRC_OFFSET)[0]
    full[CRC_OFFSET : CRC_OFFSET + 4] = bytes(4)
    return zlib.crc32(bytes(full)) == expected


def simulate_guest_bars(width: int, height: int, seed: int) -> bytes:
    """The guest's loop in Python (acc/idx, no division): the BGRX frame it stores."""
    table = bars_table_dwords()
    out = bytearray()
    for _ in range(height):
        acc = 0
        idx = seed & 7
        for _ in range(width):
            out += u32(table[idx])
            acc += 8
            if acc >= width:
                acc -= width
                idx = (idx + 1) & 7
    return bytes(out)


def build(
    pattern: str, width: int, height: int, seed: int, second_screen: bool = False,
    benchmark_loop: bool = False, handoff_minor_max: int = 0, screen1_lifecycle: bool = False,
    reset_reinit: bool = False, reset_disabled: bool = False,
) -> tuple[bytes, dict]:
    validate_parameters(pattern, width, height, seed)
    if reset_disabled and not reset_reinit:
        raise BuildError("reset disabled requires --reset-reinit")
    if screen1_lifecycle and not second_screen:
        raise BuildError("screen1 lifecycle requires --second-screen")
    if reset_reinit and (not second_screen or screen1_lifecycle):
        raise BuildError("reset reinit requires --second-screen without --screen1-lifecycle")
    if second_screen and benchmark_loop:
        raise BuildError("the benchmark loop is single-screen only")
    table_offset = 0x200 if benchmark_loop else TABLE_OFFSET
    table_gva = LINK_BASE + table_offset
    code, retired = assemble_probe(width, height, seed, table_gva=table_gva, halt=not (second_screen or benchmark_loop),
                                   save_frame_status=second_screen, benchmark_loop=benchmark_loop)
    if reset_reinit:
        # Initial negotiation and guest readback precede the two screen frames.
        code = (b"\xBE" + u32(DISPLAY_REGISTERS_BASE) + b"\xB9" + u32(1)
                + b"\x89\x8E" + u32(0x104) + b"\x44\x8B\xAE" + u32(0x104) + code)
        retired += 4
    if second_screen:
        checker_code, checker_retired = assemble_checker_second_screen()
        # Keep the established table address. Jump across its reserved 32-byte range to
        # screen-1 code, so the screen-0 instruction sequence remains byte-identical.
        checker_offset = 0x120 - CODE_OFFSET
        displacement = checker_offset - (len(code) + 5)
        code += b"\xE9" + struct.pack("<i", displacement)
        code += bytes(checker_offset - len(code))
        if screen1_lifecycle:
            # Capture CAPS and the failed commit of the initial zero-sized mode in guest registers.
            code += b"\xBE" + u32(DISPLAY_REGISTERS_BASE)
            code += b"\x44\x8B\x6E\x08"  # mov r13d, [rsi+CAPS]
            code += b"\x41\xF7\xC5" + u32(8) + b"\x75\x01\xF4"  # test bit 3; absent -> HLT
            code += b"\xBE" + u32(DISPLAY_REGISTERS_BASE + 0x300)
            code += b"\xB9" + u32(1) + b"\x89\x8E" + u32(0x4C)
            code += b"\x44\x8B\x76\x70"  # mov r14d, [rsi+STATUS]
            retired += 8
        code += checker_code
        if reset_disabled:
            # The host reset checkpoint follows the guest's explicit screen-1 disable.
            code += b"\xB9" + u32(2) + b"\x89\x8E" + u32(0x4C) + b"\x44\x8B\x7E\x70"
            retired += 3
        if reset_reinit:
            # Host resets at this instruction boundary. Read reset protocol and renegotiate.
            code += (b"\xBE" + u32(DISPLAY_REGISTERS_BASE)
                     + b"\x8B\x5E\x40" + b"\x44\x8B\x66\x70"  # ebx/r12d: S0 width/status
                     + b"\xBE" + u32(DISPLAY_REGISTERS_BASE + 0x300)
                     + b"\x44\x8B\x56\x40" + b"\x44\x8B\x5E\x70")  # r10d/r11d: S1 width/status
            if reset_disabled:
                code += b"\x44\x8B\x46\x44\x44\x8B\x4E\x48"  # r8d/r9d: S1 height/format
                retired += 2
            code += (b"\xBE" + u32(DISPLAY_REGISTERS_BASE)
                     + b"\x44\x8B\xB6" + u32(0x104)
                     + b"\xB9" + u32(1) + b"\x89\x8E" + u32(0x104)
                     + b"\x44\x8B\xBE" + u32(0x104))
            second_primary, primary_retired = assemble_probe(width, height, seed, table_gva=table_gva,
                                                            halt=False, save_frame_status=True)
            code += second_primary
            if reset_disabled:
                # Keep screen 1 disabled after reset; capture the rejected doorbell status.
                code += (b"\xBE" + u32(DISPLAY_REGISTERS_BASE + 0x300)
                         + b"\xB9" + u32(2) + b"\x89\x8E" + u32(0x4C)
                         + b"\x44\x8B\x46\x70" + b"\xB9" + u32(1)
                         + b"\x89\x8E" + u32(0x80) + b"\x44\x8B\x4E\x70")
                retired += 11 + primary_retired - 1 + 7
            else:
                code += checker_code
                # Both helpers count a terminal HLT shared by the combined image.
                retired += 11 + primary_retired + checker_retired - 2
        if screen1_lifecycle:
            # Snapshot each result in a register before proceeding to the next guest operation.
            code += b"\xB9" + u32(2) + b"\x89\x8E" + u32(0x4C)
            code += b"\x44\x8B\x7E\x70"  # r15d = disabled status
            code += b"\xB9" + u32(1) + b"\x89\x8E" + u32(0x80)
            code += b"\x8B\x5E\x70"  # ebx = rejected doorbell status
            code += b"\x89\x8E" + u32(0x4C) + b"\x44\x8B\x5E\x70"  # r11d = re-enabled
            code += b"\x89\x8E" + u32(0x80) + b"\x44\x8B\x56\x70"  # r10d = frame status
            retired += 10
        code += b"\xF4"
        retired += checker_retired
    image = build_image(code, table_offset=table_offset, allow_code_table_gap=second_screen,
                        handoff_minor_max=handoff_minor_max)
    reference = DISPLAY_PATTERN.render(pattern, width, height, seed)
    if simulate_guest_bars(width, height, seed) != reference:
        raise BuildError("guest algorithm disagrees with the reference pattern")
    stem = f"display_bench_{pattern}_{width}x{height}_seed{seed:#x}" if benchmark_loop and seed else (
        f"display_bench_{pattern}_{width}x{height}_seed0" if benchmark_loop else
        f"display_probe_{pattern}_{width}x{height}_seed{seed:#x}" if seed else (
        f"display_probe_{pattern}_{width}x{height}_seed0"
        )
    )
    if second_screen:
        stem = f"{stem}_two_screen"
    if screen1_lifecycle:
        stem = f"{stem}_lifecycle"
    if reset_reinit:
        stem = f"{stem}_reset_reinit"
    if reset_disabled:
        stem = f"{stem}_disabled"
    if handoff_minor_max:
        stem = f"{stem}_handoff_minor_{handoff_minor_max}"
    manifest = {
        "schema_version": 1,
        "name": "Stage10DisplayFrameBenchmarkProbeV1" if benchmark_loop else (
            "Stage10DisplayProbeV1TwoScreen" if second_screen else "Stage10DisplayProbeV1"
        ),
        "generator": "tools/build/build_stage10_display_probe.py",
        "command": (
            f"python3 tools/build/build_stage10_display_probe.py --pattern {pattern} "
            f"--width {width} --height {height} --seed {seed:#x} "
            f"{'--second-screen ' if second_screen else ''}{'--benchmark-loop ' if benchmark_loop else ''}"
            f"{'--screen1-lifecycle ' if screen1_lifecycle else ''}"
            f"{'--reset-reinit ' if reset_reinit else ''}"
            f"{'--reset-disabled ' if reset_disabled else ''}"
            f"{'--handoff-minor-max ' + str(handoff_minor_max) + ' ' if handoff_minor_max else ''}"
            f"--output-dir tests/fixtures/guest/stage10"
        ),
        "image": f"{stem}.img",
        "image_container": "ODFWIMG1, trailing zero bytes trimmed; zero-padded to image_padded_bytes before load",
        "image_bytes": len(image),
        "image_padded_bytes": IMAGE_BYTES,
        "image_sha256": sha256(image),
        "image_padded_sha256": sha256(pad_image(image)),
        "pattern": pattern,
        "width": width,
        "height": height,
        "seed": seed,
        "format": FORMAT_BGRX8888,
        "stride": width * 4,
        "frame_bytes": len(reference),
        "expected_frame_sha256": sha256(reference),
        "reference_frame": "bars_64x48_seed0.raw" if (pattern, width, height, seed) == ("bars", 64, 48, 0) else None,
        "expected_status_after_commit": STATUS_AFTER_COMMIT,
        "expected_status_after_frame": STATUS_AFTER_FRAME,
        "expected_generation": 2 if reset_reinit else 1,
        "expected_retired": retired,
        "instruction_budget": retired * BUDGET_FACTOR,
    }
    if second_screen:
        checker_reference = DISPLAY_PATTERN.render("checker", 80, 60, 0x204080)
        manifest["second_screen"] = {
            "screen": 1,
            "pattern": "checker",
            "width": 80,
            "height": 60,
            "seed": 0x204080,
            "format": FORMAT_BGRX8888,
            "stride": 80 * 4,
            "frame_bytes": len(checker_reference),
            "expected_frame_sha256": sha256(checker_reference),
            "reference_frame": "checker_80x60_seed0x204080.raw",
            "expected_generation": 2 if (screen1_lifecycle or (reset_reinit and not reset_disabled)) else 1,
        }
    if screen1_lifecycle:
        manifest["screen1_lifecycle"] = {"caps_register": "r13d", "invalid_status_register": "r14d",
            "disabled_status_register": "r15d", "rejected_status_register": "ebx",
            "enabled_status_register": "r11d", "frame_status_register": "r10d"}
    if handoff_minor_max:
        manifest["handoff_minor_max"] = handoff_minor_max
    if benchmark_loop:
        manifest["benchmark"] = {
            "pixel_writes_per_frame": "guest draws the frame once before generation 1; later generations reuse those guest bytes",
            "generation_loop_instructions": 1_500_004,
            "generation_register": "r11d",
            "bounded_owner_step": 1_000_000,
            "requires_presentation_ack_before_next_owner_step": True,
        }
    return image, manifest


def stem_of(manifest: dict) -> str:
    return manifest["image"].removesuffix(".img")


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--pattern", choices=("bars",), default="bars")
    parser.add_argument("--width", type=int, required=True, help=f"{MIN_WIDTH}..{MAX_WIDTH}")
    parser.add_argument("--height", type=int, required=True, help=f"1..{MAX_HEIGHT}")
    parser.add_argument("--seed", type=lambda text: int(text, 0), default=0)
    parser.add_argument("--second-screen", action="store_true", help="also configure and draw screen 1")
    parser.add_argument("--screen1-lifecycle", action="store_true", help="exercise screen 1 errors, disable and re-enable")
    parser.add_argument("--reset-reinit", action="store_true", help="resume after host reset and reinitialize both screens")
    parser.add_argument("--reset-disabled", action="store_true", help="keep screen 1 disabled across reset via guest reinitialization")
    parser.add_argument("--benchmark-loop", action="store_true", help="draw once, then emit paced guest generations for S10-10")
    parser.add_argument("--handoff-minor-max", type=int, default=0,
                        help="maximum firmware handoff minor this test image accepts")
    parser.add_argument("--output-dir", type=Path, required=True)
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        image, manifest = build(args.pattern, args.width, args.height, args.seed, args.second_screen,
                                args.benchmark_loop, args.handoff_minor_max, args.screen1_lifecycle, args.reset_reinit,
                                args.reset_disabled)
    except (BuildError, DISPLAY_PATTERN.PatternError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    args.output_dir.mkdir(parents=True, exist_ok=True)
    (args.output_dir / manifest["image"]).write_bytes(image)
    manifest_path = args.output_dir / f"{stem_of(manifest)}.json"
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(
        f"image_sha256={manifest['image_sha256']} frame_sha256={manifest['expected_frame_sha256']} "
        f"retired={manifest['expected_retired']} manifest={manifest_path}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
