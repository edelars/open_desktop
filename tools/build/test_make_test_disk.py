"""Tests for deterministic combined firmware/rootfs GPT images."""
from __future__ import annotations

import importlib.util
import contextlib
import io
import os
import struct
import tempfile
import unittest
import uuid
from pathlib import Path
from unittest import mock

MODULE_PATH = Path(__file__).with_name("make_test_disk.py")
SPEC = importlib.util.spec_from_file_location("make_test_disk", MODULE_PATH)
assert SPEC and SPEC.loader
make_test_disk = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(make_test_disk)

BLOCK = make_test_disk.BLOCK


def read_gpt_partitions(path: Path) -> list[dict[str, object]]:
    with path.open("rb") as disk:
        disk.seek(BLOCK)
        header = disk.read(BLOCK)
        if header[:8] != b"EFI PART":
            raise AssertionError("primary GPT header is missing")
        entries_lba = struct.unpack_from("<Q", header, 72)[0]
        count, entry_size = struct.unpack_from("<II", header, 80)
        disk.seek(entries_lba * BLOCK)
        entries = disk.read(count * entry_size)
    result = []
    for slot in range(count):
        entry = entries[slot * entry_size:(slot + 1) * entry_size]
        if entry[:16] == bytes(16):
            continue
        first, end = struct.unpack_from("<QQ", entry, 32)
        name = entry[56:128].decode("utf-16le").rstrip("\0")
        result.append({
            "type": uuid.UUID(bytes_le=entry[:16]),
            "id": uuid.UUID(bytes_le=entry[16:32]),
            "first": first,
            "end": end,
            "name": name,
        })
    return result


def read_fat_file(disk_path: Path, partition_start: int, path_parts: tuple[str, ...]) -> bytes:
    with disk_path.open("rb") as disk:
        volume_start = partition_start * BLOCK
        disk.seek(volume_start)
        boot = disk.read(BLOCK)
        sectors_per_cluster = boot[13]
        reserved, fats = struct.unpack_from("<HB", boot, 14)
        fat_sectors = struct.unpack_from("<I", boot, 36)[0]
        root_cluster = struct.unpack_from("<I", boot, 44)[0]
        data_sector = reserved + fats * fat_sectors
        fat_start = volume_start + reserved * BLOCK
        fat_bytes = fats * fat_sectors * BLOCK
        disk.seek(fat_start)
        fat = disk.read(fat_bytes)

        cluster = root_cluster
        for component in path_parts:
            cluster_offset = volume_start + (data_sector + (cluster - 2) * sectors_per_cluster) * BLOCK
            disk.seek(cluster_offset)
            directory = disk.read(sectors_per_cluster * BLOCK)
            stem, dot, extension = component.upper().partition(".")
            short_name = (stem.ljust(8) + (extension if dot else "").ljust(3)).encode("ascii")
            found = None
            for offset in range(0, len(directory), 32):
                row = directory[offset:offset + 32]
                if not row or row[0] == 0:
                    break
                if row[0] == 0xe5 or row[11] == 0x0f:
                    continue
                if row[:11] == short_name:
                    high, low = struct.unpack_from("<HH", row, 20)[0], struct.unpack_from("<H", row, 26)[0]
                    found = (high << 16) | low, struct.unpack_from("<I", row, 28)[0]
                    break
            if found is None:
                raise AssertionError(f"FAT entry {component!r} not found")
            cluster, size = found

        output = bytearray()
        while cluster >= 2 and len(output) < size:
            data_offset = volume_start + (data_sector + (cluster - 2) * sectors_per_cluster) * BLOCK
            disk.seek(data_offset)
            output.extend(disk.read(sectors_per_cluster * BLOCK))
            next_cluster = struct.unpack_from("<I", fat, cluster * 4)[0] & 0x0fffffff
            if next_cluster >= 0x0ffffff8:
                break
            cluster = next_cluster
        return bytes(output[:size])


class CombinedDiskTests(unittest.TestCase):
    def test_gpt_esp_files_and_ext4_partition_preserve_source_bytes_and_uuid(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            rootfs = root / "rootfs.raw"
            size = 2 * 1024 * 1024
            rootfs_data = bytearray(size)
            rootfs_uuid = uuid.UUID("23acb946-47e0-4768-9a5a-d7422d6a1da5")
            rootfs_data[1024 + 104:1024 + 120] = rootfs_uuid.bytes
            rootfs_data[128 * 1024:128 * 1024 + 19] = b"ext4-content-marker"
            rootfs.write_bytes(rootfs_data)
            disk_path = root / "combined.raw"
            kernel = b"kernel fixture\x00" * 100
            initrd = b"initrd fixture\x01" * 300

            layout = make_test_disk.write_combined_fat32_rootfs(
                disk_path,
                rootfs,
                ((b"BOOTX64 EFI", kernel), (b"INITRD  IMG", initrd)),
            )

            partitions = read_gpt_partitions(disk_path)
            self.assertEqual([item["name"] for item in partitions], ["OD ESP", "OD Rootfs"])
            esp, linux = partitions
            self.assertEqual(esp["type"], uuid.UUID("c12a7328-f81f-11d2-ba4b-00a0c93ec93b"))
            self.assertEqual(linux["type"], uuid.UUID("0fc63daf-8483-4772-8e79-3d69d8477de4"))
            self.assertEqual(esp["first"], layout["esp_start_lba"])
            self.assertEqual(linux["first"], layout["rootfs_start_lba"])
            self.assertLess(esp["end"], linux["first"])
            self.assertEqual(linux["end"] - linux["first"] + 1, len(rootfs_data) // BLOCK)
            self.assertEqual(read_fat_file(disk_path, int(esp["first"]), ("EFI", "BOOT", "BOOTX64.EFI")), kernel)
            self.assertEqual(
                read_fat_file(disk_path, int(esp["first"]), ("EFI", "BOOT", "INITRD.IMG")),
                initrd,
            )

            with disk_path.open("rb") as disk:
                disk.seek(int(linux["first"]) * BLOCK)
                copied = disk.read(len(rootfs_data))
            self.assertEqual(copied, bytes(rootfs_data))
            self.assertEqual(uuid.UUID(bytes=copied[1024 + 104:1024 + 120]), rootfs_uuid)

    def test_hardlink_output_cannot_truncate_rootfs_source(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            rootfs = root / "rootfs.raw"
            rootfs.write_bytes(b"source bytes" * 100)
            output_link = root / "combined.raw"
            os.link(rootfs, output_link)
            original = rootfs.read_bytes()

            with self.assertRaisesRegex(ValueError, "must differ"):
                make_test_disk.write_combined_fat32_rootfs(output_link, rootfs)

            self.assertEqual(rootfs.read_bytes(), original)

    def test_cli_rejects_layout_output_aliases_before_writing_any_input_or_disk(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            rootfs = root / "rootfs.raw"
            rootfs.write_bytes(b"rootfs source" * 128)
            kernel = root / "vmlinuz"
            kernel.write_bytes(b"kernel source")
            for layout_out in (rootfs, kernel, root / "combined.raw"):
                output = root / "combined.raw"
                argv = [
                    "make_test_disk.py", "--combined-fat32-rootfs", "--rootfs", str(rootfs),
                    "--bootx64", str(kernel), "--boot-file", f"INITRD.IMG={kernel}",
                    "--out", str(output), "--layout-out", str(layout_out),
                ]
                with mock.patch("sys.argv", argv), contextlib.redirect_stderr(io.StringIO()):
                    with self.assertRaises(SystemExit) as failure:
                        make_test_disk.main()
                self.assertEqual(failure.exception.code, 2)
                self.assertEqual(rootfs.read_bytes(), b"rootfs source" * 128)
                self.assertEqual(kernel.read_bytes(), b"kernel source")
                self.assertFalse(output.exists())

    def test_cli_rejects_layout_hardlink_to_input(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            rootfs = root / "rootfs.raw"
            rootfs.write_bytes(b"preserve me" * 100)
            kernel = root / "vmlinuz"
            kernel.write_bytes(b"kernel source")
            layout = root / "layout.json"
            os.link(rootfs, layout)
            output = root / "combined.raw"
            argv = [
                "make_test_disk.py", "--combined-fat32-rootfs", "--rootfs", str(rootfs),
                "--bootx64", str(kernel), "--out", str(output), "--layout-out", str(layout),
            ]
            with mock.patch("sys.argv", argv), contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as failure:
                    make_test_disk.main()
            self.assertEqual(failure.exception.code, 2)
            self.assertEqual(rootfs.read_bytes(), b"preserve me" * 100)
            self.assertFalse(output.exists())

    def test_sparse_rootfs_scan_copies_data_in_misreported_extent_ranges(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            rootfs = root / "sparse.raw"
            size = 16 * 1024 * 1024
            with rootfs.open("wb") as file:
                file.truncate(size)
                for offset, data in (
                    (0, b"start"),
                    (0x421008, b"journal-extent-data"),
                    (0x7abff0, b"cross-extent-marker"),
                    (size - 5, b"final"),
                ):
                    file.seek(offset)
                    file.write(data)
            disk_path = root / "combined.raw"
            # The old SEEK_DATA/SEEK_HOLE path could omit allocated data ranges on APFS.
            # Prove the copier no longer depends on that host-reported extent map.
            with mock.patch.object(make_test_disk.os, "lseek", side_effect=AssertionError("extent map used")):
                layout = make_test_disk.write_combined_fat32_rootfs(disk_path, rootfs)
            with disk_path.open("rb") as disk:
                disk.seek(layout["rootfs_start_lba"] * BLOCK)
                copied = disk.read(rootfs.stat().st_size)
            self.assertEqual(copied, rootfs.read_bytes())
            copied_sparse = root / "copied-sparse.raw"
            with copied_sparse.open("wb") as file:
                file.truncate(size)
                bytes_written = 0

                class CountingWriter:
                    def seek(self, offset: int) -> None:
                        file.seek(offset)

                    def write(self, data: bytes) -> int:
                        nonlocal bytes_written
                        bytes_written += len(data)
                        return file.write(data)

                make_test_disk.copy_file_preserving_holes(rootfs, CountingWriter(), 0)
            self.assertLess(bytes_written, 1024 * 1024)
            self.assertEqual(copied_sparse.read_bytes(), rootfs.read_bytes())


if __name__ == "__main__":
    unittest.main()
