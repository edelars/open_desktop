#!/usr/bin/env python3
"""Build the synthetic installation ISO of the ISO-route fixture (a few MiB, no Windows).

The ISO (ECMA-119 Level 1, so `od-image-tool import-install-media` converts it) holds:

* `EFI/BOOT/BOOTX64.EFI`  the installer double, `firmware/uefi/tests/apps/install-fixture`;
* `SOURCES/INSTALL.WIM`   a WIM that has only its 208-byte header and the XML resource, with
                          two editions (`Windows 11 Home`, `Windows 11 Pro`; BUILD 26100,
                          SPBUILD 1, so the build string is `26100.1`). Enough for
                          `od-image-tool install-editions`; it cannot be applied;
* `SOURCES/FIXTURE.IMG`   the "installed system" the double writes to the empty target disk:
                          a sparse image (format in `install-fixture/main.rs`; `--disk-gib` lays it
                          out for a larger target) of the GPT + FAT32
                          ESP that `make_test_disk.py --esp-fat32` builds, with `--system-app` as
                          its `\\EFI\\BOOT\\BOOTX64.EFI`.

The output depends only on the two EFI files.
"""

from __future__ import annotations

import argparse
import struct
import sys
import tempfile
from pathlib import Path

import make_test_disk as disk

SECTOR = disk.BLOCK
IMAGE_MAGIC = b"ODFXIMG1"
TABLE_AT = 32
# Zero stretches shorter than this are written as data rather than split into two runs.
MAX_GAP = 8

WIM_HEADER_BYTES = 208
BUILD = "26100"
SPBUILD = "1"
EDITIONS = (("Windows 11 Home", "Core"), ("Windows 11 Pro", "Professional"))


def wim(editions=EDITIONS) -> bytes:
    """A WIM header and UTF-16 XML resource; the file lookup table is empty."""
    images = "".join(
        f'<IMAGE INDEX="{index}"><NAME>{name}</NAME><DESCRIPTION>{name}</DESCRIPTION>'
        f"<DISPLAYNAME>{name}</DISPLAYNAME><WINDOWS><ARCH>9</ARCH><EDITIONID>{edition}</EDITIONID>"
        f"<VERSION><MAJOR>10</MAJOR><MINOR>0</MINOR><BUILD>{BUILD}</BUILD><SPBUILD>{SPBUILD}</SPBUILD>"
        f"</VERSION></WINDOWS></IMAGE>"
        for index, (name, edition) in enumerate(editions, 1)
    )
    xml = b"\xff\xfe" + f"<WIM><TOTALBYTES>0</TOTALBYTES>{images}</WIM>".encode("utf-16le")
    header = bytearray(WIM_HEADER_BYTES)
    header[:8] = b"MSWIM\0\0\0"
    struct.pack_into("<II", header, 8, WIM_HEADER_BYTES, 0x10D00)
    header[24:40] = bytes(range(16))  # a fixed WIM GUID
    struct.pack_into("<HHI", header, 40, 1, 1, len(editions))  # part 1 of 1, image count
    struct.pack_into("<QQQ", header, 72, len(xml), WIM_HEADER_BYTES, len(xml))
    return bytes(header) + xml


def sparse_image(total_sectors: int, sectors: dict[int, bytes]) -> bytes:
    """The non-zero `sectors` (LBA -> 512 bytes) of a `total_sectors` disk, in the fixture image format."""
    runs: list[list[int]] = []  # [first sector, sector count]
    for number in sorted(sectors):
        if runs and number - (runs[-1][0] + runs[-1][1]) < MAX_GAP:
            runs[-1][1] = number + 1 - runs[-1][0]
        else:
            runs.append([number, 1])
    zero = bytes(SECTOR)
    table = b"".join(struct.pack("<QII", first, count, 0) for first, count in runs)
    head = (IMAGE_MAGIC + struct.pack("<QI", total_sectors, len(runs))).ljust(TABLE_AT, b"\0") + table
    head = head.ljust((len(head) + SECTOR - 1) // SECTOR * SECTOR, b"\0")
    data = b"".join(
        sectors.get(number, zero) for first, count in runs for number in range(first, first + count)
    )
    return head + data


def installed_system(system_app: bytes, disk_sectors: int | None) -> tuple[int, dict[int, bytes]]:
    """The installed system: GPT + FAT32 ESP booting `system_app`, as its non-zero sectors.

    The disk is the 40 MiB image of `make_test_disk.py --esp-fat32`, or, with `disk_sectors`, a
    larger one whose GPT is laid out for that size (the firmware wants the backup GPT in the last
    sectors of the disk; the partition stays where it is).
    """
    with tempfile.TemporaryDirectory(prefix="od-fixture-system-") as directory:
        path = Path(directory) / "system.raw"
        disk.write_fat32(path, "none", ((b"BOOTX64 EFI", system_app),))
        raw = path.read_bytes()
    count = len(raw) // SECTOR
    zero = bytes(SECTOR)
    sectors = {n: raw[n * SECTOR:(n + 1) * SECTOR] for n in range(count) if raw[n * SECTOR:(n + 1) * SECTOR] != zero}
    if disk_sectors is None or disk_sectors == count:
        return count, sectors
    if disk_sectors < count:
        raise ValueError("the disk is smaller than the installed system")
    gpt = disk.ARRAY_BLOCKS + 2  # MBR, header and entries at the start; entries and header at the end
    for number in [*range(gpt), *range(count - gpt + 1, count)]:
        sectors.pop(number, None)
    for lba, data in disk.gpt_regions(disk_sectors, disk.FAT32_PARTITIONS, "none"):
        for offset in range(0, len(data), SECTOR):
            sectors[lba + offset // SECTOR] = bytes(data[offset:offset + SECTOR])
    return disk_sectors, sectors


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--installer", type=Path, required=True, help="the install-fixture EFI app")
    parser.add_argument("--system-app", type=Path, required=True,
                        help="the EFI app of the installed system (for example hello.efi)")
    parser.add_argument("--disk-gib", type=int, help="lay the installed system out for a target disk of this many "
                        "GiB (default: the 40 MiB image; a larger target needs its backup GPT at its end)")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args(argv)
    disk.write_iso9660_tree(args.out, {
        "EFI/BOOT/BOOTX64.EFI": args.installer.read_bytes(),
        "SOURCES/INSTALL.WIM": wim(),
        "SOURCES/FIXTURE.IMG": sparse_image(*installed_system(
            args.system_app.read_bytes(), args.disk_gib and args.disk_gib * 1024**3 // SECTOR)),
    })
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
