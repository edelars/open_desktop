#!/usr/bin/env python3
"""Build and check the boot media of the checks and benches from the local ISOs.

The ISO images live in `iso/` of the repository root and are not in Git. This
tool turns them into the raw disks that `od-runner boot-firmware` takes as
`--nvme-image`/`--disk`, and keeps a manifest of the result, so that a golden
check (the vocabulary and exit codes of `tools/bench/linux_boot_perf.py`) can
tell whether the stored medium is still the one that was built:

  build  convert the ISOs named by the spec into `work/media/` and write
         `work/media/media.json` (source and output sizes and SHA-256);
  check  compare the sources, the stored media and, with `--rebuild`, a fresh
         conversion in a temporary directory with the manifest:
         GOLDEN: MATCH (0), GOLDEN: MISMATCH (1), INPUTS DIFFER (2).

The spec (`tools/build/bench_media.json` by default) lists each medium:

* `builder: "od-image-tool"` runs `od-image-tool import-install-media` (the
  supported ISO subset: ISO 9660 without Rock Ridge records, or UDF) and writes
  one Microsoft Basic Data partition with the whole installation tree. Its
  identity comes from the ISO, so the same ISO always writes the same bytes.
* `builder: "esp-fat32"` places the `files` of the ISO (`from` inside the ISO,
  `to` a `\\EFI\\BOOT` 8.3 name) on the FAT32 ESP that `make_test_disk.py
  --esp-fat32` builds: `BOOTX64.EFI` is the boot application, the other names
  are extra files. The ISO is read with `7zz`, the documented extraction tool
  of the Windows media audit (S7-30). The bytes depend only on those files.

Every output is new: an existing file is refused unless `--force` is given, and
its sources are only read. The manifest also records the size and SHA-256 of the
tool binary (`target/release/od-image-tool` unless `--tool` names another).
Only the standard library is used; the media stay in `work/`, which `.gitignore`
keeps out of Git (`/work/**`).
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_SPEC = ROOT / "tools" / "build" / "bench_media.json"
DEFAULT_OUT = ROOT / "work" / "media"
DEFAULT_MANIFEST = "media.json"
DEFAULT_TOOL = ROOT / "target" / "release" / "od-image-tool"
EXTRACTOR = "7zz"
SPEC_SCHEMA = "od-bench-media-spec-v1"
MANIFEST_SCHEMA = "od-bench-media-v1"
BUILDERS = ("od-image-tool", "esp-fat32")
BOOT_APP = "BOOTX64.EFI"
SHORT_NAME = "NAME.EXT"  # the 8.3 form `make_test_disk.py --boot-file` takes
EXIT_MATCH, EXIT_MISMATCH, EXIT_INPUTS, EXIT_USAGE = 0, 1, 2, 3


def sha256_file(path: Path) -> str:
    hasher = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(8 * 1024 * 1024), b""):
            hasher.update(block)
    return hasher.hexdigest()


def regular_file(path: Path) -> bool:
    return path.is_file() and not path.is_symlink()


def resolve(path: str, base: Path) -> Path:
    """`path` of the spec or the manifest: relative to `base`, or whole."""
    candidate = Path(path)
    return candidate if candidate.is_absolute() else base / candidate


def display_path(path: Path) -> str:
    """The path relative to the repository root, or the whole path for a temporary file."""
    whole = path.resolve()
    try:
        return str(whole.relative_to(ROOT))
    except ValueError:
        return str(whole)


def refuse(message: str) -> int:
    print(message, file=sys.stderr)
    return EXIT_USAGE


def load_spec(path: Path) -> list[dict]:
    """The media of the spec, or a `ValueError` with what is wrong."""
    try:
        spec = json.loads(path.read_text(encoding="utf-8"))
    except OSError as error:
        raise ValueError(f"cannot read the spec {path}: {error}") from error
    except json.JSONDecodeError as error:
        raise ValueError(f"the spec {path} is not JSON: {error}") from error
    if not isinstance(spec, dict) or spec.get("schema") != SPEC_SCHEMA:
        raise ValueError(f"the spec needs schema {SPEC_SCHEMA}")
    media = spec.get("media")
    if not isinstance(media, list) or not media:
        raise ValueError("the spec needs a nonempty media list")
    seen = set()
    for row in media:
        if not isinstance(row, dict):
            raise ValueError("every medium of the spec is an object")
        unknown = set(row) - {"name", "iso", "builder", "output", "files"}
        if unknown:
            raise ValueError(f"unknown fields of a medium: {', '.join(sorted(unknown))}")
        for key in ("name", "iso", "builder", "output"):
            if not isinstance(row.get(key), str) or not row[key]:
                raise ValueError(f"every medium needs a nonempty {key}")
        if row["name"] in seen:
            raise ValueError(f"the medium {row['name']!r} is listed twice")
        seen.add(row["name"])
        if row["builder"] not in BUILDERS:
            raise ValueError(f"builder {row['builder']!r} is not one of {', '.join(BUILDERS)}")
        if Path(row["output"]).name != row["output"]:
            raise ValueError(f"output {row['output']!r} is a file name, not a path")
        files = row.get("files", [])
        if not isinstance(files, list) or (row["builder"] == "esp-fat32" and not files):
            raise ValueError(f"the esp-fat32 medium {row['name']!r} needs files")
        for item in files:
            if not isinstance(item, dict) or set(item) != {"from", "to"}:
                raise ValueError(f"every file of {row['name']!r} has from and to")
            for key in ("from", "to"):
                if not isinstance(item[key], str) or not item[key]:
                    raise ValueError(f"every file of {row['name']!r} needs a nonempty {key}")
        if row["builder"] == "od-image-tool" and files:
            raise ValueError(f"the od-image-tool medium {row['name']!r} takes no files")
        if row["builder"] == "esp-fat32" and not any(item["to"] == BOOT_APP for item in files):
            raise ValueError(f"the esp-fat32 medium {row['name']!r} needs a {BOOT_APP} file")
    return media


def build_tool(path: Path) -> None:
    """Build `od-image-tool` when the spec's tool binary is missing."""
    if path.exists():
        return
    print(f"building {display_path(path)} (cargo build --release -p od-image-tool --offline)")
    subprocess.run(["cargo", "build", "--release", "-p", "od-image-tool", "--offline"], cwd=ROOT, check=True)


def extract(iso: Path, member: str, directory: Path) -> Path:
    """`member` of the ISO, written by `7zz` under `directory`."""
    result = subprocess.run([EXTRACTOR, "x", "-y", f"-o{directory}", str(iso), member],
                            capture_output=True, text=True)
    path = directory / member
    if result.returncode != 0 or not path.is_file():
        raise RuntimeError(f"7zz could not extract {member} of {iso} "
                           f"(exit {result.returncode}): {result.stderr.strip()[-400:]}")
    return path


def run_od_image_tool(tool: Path, iso: Path, out: Path) -> dict:
    result = subprocess.run([str(tool), "import-install-media", str(iso), str(out)],
                            capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(f"import-install-media failed (exit {result.returncode}):\n"
                           f"{result.stdout}{result.stderr}")
    fields = {}
    for line in result.stdout.splitlines():
        key, separator, value = line.partition("=")
        if separator:
            fields[key] = value
    if fields.get("outcome") != "ok":
        raise RuntimeError(f"import-install-media did not report outcome=ok:\n{result.stdout}")
    return fields


def run_make_test_disk(iso: Path, row: dict, out: Path) -> None:
    builder = ROOT / "tools" / "build" / "make_test_disk.py"
    argv = [sys.executable, str(builder), "--esp-fat32", "--out", str(out)]
    with tempfile.TemporaryDirectory(prefix="od-bench-media-") as scratch:
        for item in row["files"]:
            path = extract(iso, item["from"], Path(scratch))
            if item["to"] == BOOT_APP:
                argv += ["--bootx64", str(path)]
            else:
                argv += ["--boot-file", f"{item['to']}={path}"]
        result = subprocess.run(argv, capture_output=True, text=True, cwd=ROOT)
    if result.returncode != 0:
        raise RuntimeError(f"make_test_disk.py failed (exit {result.returncode}):\n"
                           f"{result.stdout}{result.stderr}")


def build_one(row: dict, out_dir: Path, tool: Path, force: bool, iso_dir: Path) -> dict:
    iso = resolve(row["iso"], iso_dir)
    if not regular_file(iso):
        raise RuntimeError(f"the ISO {row['iso']} is missing or not a regular file")
    out = out_dir / row["output"]
    if out.exists():
        if not force:
            raise RuntimeError(f"{out} exists (pass --force to rebuild it)")
        out.unlink()
    out.parent.mkdir(parents=True, exist_ok=True)
    started = datetime.datetime.now(datetime.UTC).replace(microsecond=0)
    print(f"{row['name']}: {display_path(iso)} -> {display_path(out)} ({row['builder']})")
    fields = {}
    if row["builder"] == "od-image-tool":
        fields = run_od_image_tool(tool, iso, out)
    else:
        run_make_test_disk(iso, row, out)
    if not regular_file(out):
        raise RuntimeError(f"the builder wrote no {out}")
    record = {
        "name": row["name"],
        "builder": row["builder"],
        "iso": {"path": row["iso"], "size": iso.stat().st_size, "sha256": sha256_file(iso)},
        "output": {
            "path": display_path(out),
            "size": out.stat().st_size,
            "sha256": sha256_file(out),
        },
        "built_at": started.isoformat(),
    }
    if "files" in row:
        record["files"] = [{"from": item["from"], "to": item["to"]} for item in row["files"]]
    if fields.get("files"):
        record["output"]["files"] = int(fields["files"])
    if row["builder"] == "od-image-tool":
        record["tool"] = {"path": display_path(tool), "sha256": sha256_file(tool)}
    print(f"{row['name']}: {record['output']['size']} bytes, sha256 {record['output']['sha256']}")
    return record


def cmd_build(args: argparse.Namespace) -> int:
    try:
        media = load_spec(args.spec)
    except ValueError as error:
        return refuse(f"spec: {error}")
    chosen = [row for row in media if not args.only or row["name"] in args.only]
    if not chosen:
        return refuse(f"no medium of {args.spec} is named by --only")
    tool = args.tool
    try:
        if any(row["builder"] == "od-image-tool" for row in chosen):
            build_tool(tool)
        records = [build_one(row, args.out, tool, args.force, args.iso_dir) for row in chosen]
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        return refuse(f"build failed: {error}")
    manifest = args.out / DEFAULT_MANIFEST
    data = {"schema": MANIFEST_SCHEMA, "media": records}
    manifest.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {display_path(manifest)}")
    print(f"check it with: python3 tools/build/make_bench_media.py check --manifest {manifest}")
    return EXIT_MATCH


def load_manifest(path: Path) -> dict:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except OSError as error:
        raise ValueError(f"cannot read the manifest {path}: {error}") from error
    except json.JSONDecodeError as error:
        raise ValueError(f"the manifest {path} is not JSON: {error}") from error
    if not isinstance(data, dict) or data.get("schema") != MANIFEST_SCHEMA:
        raise ValueError(f"the manifest needs schema {MANIFEST_SCHEMA}")
    if not isinstance(data.get("media"), list) or not data["media"]:
        raise ValueError("the manifest needs a nonempty media list")
    return {entry["name"]: entry for entry in data["media"] if isinstance(entry, dict)
            and isinstance(entry.get("name"), str)}


def describe(entry: dict) -> str:
    iso, output = entry["iso"], entry["output"]
    return (f"{entry['name']}: iso {iso['size']} bytes sha256 {iso['sha256']}, "
            f"output {output['size']} bytes sha256 {output['sha256']}")


def compare_media(row: dict, entry: dict, args: argparse.Namespace) -> tuple[bool, list[str]]:
    """Whether the stored medium still matches the manifest, and what differs."""
    iso = resolve(row["iso"], args.iso_dir)
    if not regular_file(iso):
        return False, [f"{row['name']}: INPUTS: the ISO {row['iso']} is missing"]
    size, digest = iso.stat().st_size, sha256_file(iso)
    if (size, digest) != (entry["iso"]["size"], entry["iso"]["sha256"]):
        return False, [f"{row['name']}: INPUTS: the ISO is {size} bytes sha256 {digest}, "
                       f"the manifest has {entry['iso']['size']} bytes sha256 {entry['iso']['sha256']}"]
    out = resolve(entry["output"]["path"], ROOT)
    if not regular_file(out):
        return False, [f"{row['name']}: GOLDEN: {entry['output']['path']} is missing"]
    size, digest = out.stat().st_size, sha256_file(out)
    differ = []
    if (size, digest) != (entry["output"]["size"], entry["output"]["sha256"]):
        differ.append(f"{row['name']}: GOLDEN: the stored medium is {size} bytes sha256 {digest}, "
                      f"the manifest has {entry['output']['size']} bytes sha256 {entry['output']['sha256']}")
    if args.rebuild and not differ:
        digest = rebuilt_digest(row, args)
        if digest != entry["output"]["sha256"]:
            differ.append(f"{row['name']}: GOLDEN: a rebuilt medium is sha256 {digest}, "
                          f"the manifest has sha256 {entry['output']['sha256']}")
        print(f"{row['name']}: rebuilt a medium for the comparison")
    return not differ, differ


def rebuilt_digest(row: dict, args: argparse.Namespace) -> str:
    """Build `row` again in a fresh directory, hash the medium and remove it."""
    directory = Path(tempfile.mkdtemp(prefix=f"od-rebuild-{row['name']}-"))
    try:
        if row["builder"] == "od-image-tool":
            build_tool(args.tool)
        build_one(row, directory, args.tool, False, args.iso_dir)
        return sha256_file(directory / row["output"])
    finally:
        for path in directory.glob("*.raw"):
            path.unlink()
        directory.rmdir()


def cmd_check(args: argparse.Namespace) -> int:
    try:
        media = load_spec(args.spec)
    except ValueError as error:
        return refuse(f"spec: {error}")
    try:
        entries = load_manifest(args.manifest)
    except ValueError as error:
        return refuse(f"manifest: {error}")
    inputs_differ, mismatched = [], []
    for row in media:
        entry = entries.get(row["name"])
        if entry is None:
            inputs_differ.append(f"{row['name']}: INPUTS: the manifest has no such medium")
            continue
        try:
            same, differ = compare_media(row, entry, args)
        except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
            return refuse(f"check failed: {error}")
        print(describe(entry))
        if not same and differ and differ[0].split(": ")[1].startswith("INPUTS"):
            inputs_differ.extend(differ)
        elif not same:
            mismatched.extend(differ)
        else:
            print(f"{row['name']}: GOLDEN: MATCH")
    if inputs_differ:
        print("INPUTS DIFFER")
        for line in inputs_differ:
            print(f"  {line}")
        return EXIT_INPUTS
    if mismatched:
        print("GOLDEN: MISMATCH")
        for line in mismatched:
            print(f"  {line}")
        return EXIT_MISMATCH
    print("GOLDEN: MATCH")
    return EXIT_MATCH


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--spec", type=Path, default=DEFAULT_SPEC,
                        help="the media spec (default: tools/build/bench_media.json)")
    commands = parser.add_subparsers(dest="command", required=True)
    build = commands.add_parser("build", help="convert the ISOs and write the manifest")
    check = commands.add_parser("check", help="compare the stored media with the manifest")
    for command in (build, check):
        command.add_argument("--out", type=Path, default=DEFAULT_OUT,
                             help="the directory of the built media (default: work/media)")
        command.add_argument("--tool", type=Path, default=DEFAULT_TOOL,
                             help="the od-image-tool binary (default: target/release/od-image-tool)")
        command.add_argument("--iso-dir", type=Path, default=ROOT,
                             help="the directory a relative ISO path of the spec resolves from "
                                  "(default: the repository root; in a worktree without iso/, the "
                                  "checkout that has it)")
    build.add_argument("--manifest", type=Path,
                       help="where the build writes the manifest (default: <out>/media.json)")
    build.add_argument("--only", action="append", default=[], metavar="NAME",
                       help="build only this medium (repeatable)")
    build.add_argument("--force", action="store_true", help="replace an existing output")
    check.add_argument("--manifest", type=Path, help="the manifest to compare with (default: <out>/media.json)")
    check.add_argument("--rebuild", action="store_true",
                       help="convert every ISO again and compare the rebuilt medium too")
    args = parser.parse_args(argv)
    args.manifest = args.manifest or args.out / DEFAULT_MANIFEST
    if args.command == "build":
        return cmd_build(args)
    return cmd_check(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
