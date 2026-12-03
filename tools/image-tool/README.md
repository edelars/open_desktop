# od-image-tool: offline guest tools disk

`od-image-tool make-tools-disk <manifest.json> <out.raw>` builds a new raw GPT/FAT32 disk for the initial Windows x64 guest-tools delivery slice. The only partition is Microsoft Basic Data; its FAT label is `ODTOOLS`. This command does not install or execute anything in a guest.

The input JSON has `version: 1`, `target: "windows-x64"`, a nonempty `release` token (up to 128 ASCII letters, digits, `.`, `_` or `-`), and exactly three `files` rows. Each row has `path`, `source`, and `sha256`; optional `origin` is a string. Relative sources resolve against the input manifest's directory. The paths, matched case-insensitively, are:

- `ODTOOLS/WINDOWS/X64/OpenDesktopGuestAgent.exe`
- `ODTOOLS/WINDOWS/X64/OpenDesktopClipboardBridge.exe`
- `ODTOOLS/WINDOWS/X64/install.ps1`

Unknown fields, duplicate or other paths, invalid hashes and missing files are refused. Each source must be nonempty and is limited to 256 MiB by the current read-back interface. The tool checks source hashes before and after writing, holds read leases, then verifies the generated disk's inventory and hashes before publishing without replacing an existing output. An error after writing may leave `<out.raw>.partial`, reported in the command output.

The disk contains a generated `ODTOOLS/manifest.json` with only version, release, target and each payload's canonical path, size and hash. It does not contain source paths or hash itself. Identical payloads and metadata yield identical disk bytes. SHA-256 checks integrity against the caller's input; they do not establish provenance, signatures, executable format, installation, or runtime behavior.

`od-image-tool verify-tools-disk <manifest.json> <image.raw> <expected-image-sha256>` independently checks an existing image without opening the manifest's source files. The caller must obtain both the input manifest and the whole-image SHA-256 from an authenticated release channel; the image digest is the `output_sha256` reported by the builder. The command hashes the entire image, parses its GPT/FAT inventory, checks the exact paths and label, hashes every payload, and compares the embedded manifest with canonical bytes reconstructed from the trusted manifest and image file sizes. Reads are bounded. When the caller keeps the image immutable throughout verification, the trusted digest covers every byte, including GPT/FAT backups and slack. The read lease excludes cooperating writers only; it does not prevent another process from writing in place. This is integrity verification only: signature verification and publisher authentication are not implemented. Verification is a point-in-time CLI operation; production attachment must verify and use the same retained descriptor together with immutable or sealed backing, or an equivalent guarantee, to prevent substitution and in-place changes. Guest installation and runtime are not established by this check.

The macOS development bundle packager can consume an explicitly supplied manifest, raw image, expected whole-image SHA-256 and prebuilt `od-image-tool`; see [the macOS README](../../apps/macos/README.md#offline-guest-tools-bundle-development-only). It verifies a private staged copy before packaging. Its ad-hoc signature and catalog pin do not authenticate the publisher or enable product attachment.
