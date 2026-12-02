# od-image-tool: offline guest tools disk

`od-image-tool make-tools-disk <manifest.json> <out.raw>` builds a new raw GPT/FAT32 disk for the initial Windows x64 guest-tools delivery slice. The only partition is Microsoft Basic Data; its FAT label is `ODTOOLS`. This command does not install or execute anything in a guest.

The input JSON has `version: 1`, `target: "windows-x64"`, a nonempty `release` token (up to 128 ASCII letters, digits, `.`, `_` or `-`), and exactly three `files` rows. Each row has `path`, `source`, and `sha256`; optional `origin` is a string. Relative sources resolve against the input manifest's directory. The paths, matched case-insensitively, are:

- `ODTOOLS/WINDOWS/X64/OpenDesktopGuestAgent.exe`
- `ODTOOLS/WINDOWS/X64/OpenDesktopClipboardBridge.exe`
- `ODTOOLS/WINDOWS/X64/install.ps1`

Unknown fields, duplicate or other paths, invalid hashes and missing files are refused. Each source must be nonempty and is limited to 256 MiB by the current read-back interface. The tool checks source hashes before and after writing, holds read leases, then verifies the generated disk's inventory and hashes before publishing without replacing an existing output. An error after writing may leave `<out.raw>.partial`, reported in the command output.

The disk contains a generated `ODTOOLS/manifest.json` with only version, release, target and each payload's canonical path, size and hash. It does not contain source paths or hash itself. Identical payloads and metadata yield identical disk bytes. SHA-256 checks integrity against the caller's input; they do not establish provenance, signatures, executable format, installation, or runtime behavior.
