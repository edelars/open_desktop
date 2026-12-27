<div align="center">

# Open Desktop

**Run x86-64 Windows and Linux on Apple Silicon Macs, powered by an emulation engine built from scratch.**

[![License: AGPL-3.0-only](https://img.shields.io/badge/license-AGPL--3.0--only-blue.svg)](LICENSE)
[![Platform: macOS on Apple Silicon](https://img.shields.io/badge/platform-macOS%20%C2%B7%20Apple%20Silicon-lightgrey.svg)](#requirements)
[![Rust 2024](https://img.shields.io/badge/rust-2024%20edition-orange.svg)](https://www.rust-lang.org)
[![Status: alpha](https://img.shields.io/badge/status-alpha-orange.svg)](#status)

[Architecture](#architecture) · [Status](#status) · [Building](#building) · [Documentation](#documentation) · [Contributing](#contributing) · [License](#licensing)

</div>

> [!WARNING]
> Open Desktop is alpha software for testing and development. A minimal Linux initramfs booted without a disk in development tests. [Windows 11 Pro 26H2](#windows-11) has booted to the desktop in development testing. Full guest support is still in development.

## About

Open Desktop is a desktop virtualization product for macOS that runs full x86-64 guest operating systems on Apple Silicon. Unlike products that rely on existing emulators, every core piece is written in this project:

- **Own x86-64 decoder and reference interpreter**, checked instruction by instruction against real x86 hardware.
- **Own JIT** that translates x86-64 to native ARM64 through its own IR and code emitter, with no LLVM at runtime.
- **Own machine model**: guest MMU and software TLB, interrupts, virtual board and devices.
- **Own firmware**: UEFI, ACPI tables and a virtual TPM 2.0 for Windows.
- **Own disk and snapshot formats**, guest drivers and Metal-based graphics translation.
- **Native macOS app** in SwiftUI/AppKit, with one isolated process per virtual machine.

General-purpose libraries are used for infrastructure such as logging, serialization and testing. The rules are described in the [dependency policy](docs/policies/DEPENDENCIES.md).

## Principles

- **Correctness first.** CPU semantics are validated against physical x86 machines with versioned fixtures and differential testing. A faster path that breaks guest semantics is a bug.
- **Measured performance.** Performance decisions are made from reproducible benchmarks, not intuition.
- **Honest status.** A feature counts as done only when it works and has been verified. A skeleton or a passing build does not count.
- **Isolation.** Each VM runs in its own `VMHost` process, so a crashing engine cannot take down the app or other machines.

## Architecture

```mermaid
flowchart LR
    subgraph App["macOS app · Swift"]
        UI["SwiftUI / AppKit<br/>VM library, settings"]
        Display["Display<br/>Metal"]
    end

    subgraph VMHost["VMHost process per VM · Swift + Rust"]
        Host["od-host<br/>host primitives, C ABI"]
        subgraph Engine["Engine · Rust"]
            ISA["od-isa<br/>decoder, interpreter"]
            JIT["od-jit<br/>x86-64 → ARM64"]
            Machine["od-machine<br/>MMU, interrupts, devices"]
            Storage["od-storage<br/>disks, snapshots"]
            TPM["od-tpm<br/>vTPM 2.0"]
        end
    end

    subgraph Guest["Guest VM"]
        FW["UEFI firmware"]
        OS["Windows / Linux x86-64<br/>+ guest drivers"]
    end

    UI -- "control protocol" --> Host
    Host -- "frames, input" --> Display
    Host --> Engine
    Engine --> Guest
```

The full design is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

### Windows 11

**Tested guest:** Windows 11 Pro x64, version 26H2 (en-US installation media, build `26300.9457`). This is the build on the installer, not a claim about an updated guest. [Tested media](docs/specs/SUPPORT_MATRIX.md)

**What works:** Windows Setup has applied the image to a virtual NVMe disk, and the project maintainer has since confirmed that Windows boots to the desktop in a development run. This is an alpha milestone; repeatable unattended installation and compatibility with other Windows builds are not yet established.

[Windows test instructions](docs/testing/WINDOWS.md) · [Earlier install and reboot report](https://github.com/edelars/open_desktop/blob/0ed27f38e83a753a76180f2687b6cecee759e3a3/docs/reports/STAGE_8_REPORT.md#L457-L460)

### Virtual devices

These are emulated guest devices. A working device model or firmware test does not necessarily mean the device is ready to use inside Windows or Linux.

| Device | What works today |
| --- | --- |
| **USB keyboard and pointer** | The emulated xHCI controller provides a USB HID keyboard and absolute pointer. Input has been exercised in firmware tests; Windows guest input is not yet verified. A running Windows VM can also [attach a raw image as USB storage](docs/specs/USB_PRINT_SCOPE.md#8-как-подключить-накопитель-к-windows). [USB report](docs/reports/STAGE_8_REPORT.md#s8-43-реализовать-usb-hid-клавиатуру-и-абсолютный-указатель) |
| **Audio** | An experimental Intel HD Audio (HDA) controller model is implemented. Guest-driver compatibility and audible playback through the macOS app are not yet verified. [Audio spec](docs/specs/AUDIO_DEVICE.md) |
| **Networking** | An experimental Intel 82540EM-compatible Ethernet adapter is implemented (off by default). Guest networking is not yet verified end to end. [Network spec](docs/specs/NIC_DEVICE.md) |
| **Display** | UEFI GOP provides boot and Windows Setup output. The [Windows display driver](#windows-display-driver) adds resolution changes and cursor support. [Display spec](docs/specs/DISPLAY_DEVICE.md) |
| **Storage** | A minimal virtual NVMe controller uses RAW disk images. A Linux test guest read from it, and a Windows test booted from the virtual NVMe disk into OOBE. [NVMe spec](docs/specs/NVME_DEVICE.md) |
| **Firmware and security** | Built-in UEFI, ACPI/SMBIOS, virtual TPM 2.0, Secure Boot and measured boot. Firmware tests cover these features; they are not a guarantee of guest OS compatibility. [Firmware report](docs/reports/STAGE_7_REPORT.md) |

## Windows display driver

`oddisplay.sys` is an experimental WDDM display-only driver for x64 Windows (build 19041 or later). It provides no Direct3D acceleration or GPU passthrough.

- **Display modes.** Each output supports 32-bit BGRX frames up to 4096 × 2304.
- **Window resizing.** When you finish resizing the main macOS window, `odresize.exe` asks Windows to match the first display to the window for the current session.
- **Two displays.** The separate dual-output lab profile gives each display its own framebuffer and independent resolution. The standard Windows VM uses one display.
- **Cursor.** The driver uses a hardware cursor when available in single-display mode. Windows draws the pointer in dual-display mode.

### Install in a development VM

For a [first test with the local USB kit](docs/testing/DISPLAY_FIRST_BOOT.md), take a snapshot of the stopped VM. Start Windows, open **USB storage → Choose raw image** and attach `DisplayTest.raw` read-only. Open `OD8\START.txt` on the new drive. Run `.\tools\build\prepare_display_test.ps1` from `OD8` in Windows PowerShell 5.1 to build the signed package inside the test VM. [Build the kit on macOS](docs/testing/DISPLAY.md#s10-22-first-boot).

Start an installed `windows-x64` VM with the [macOS development build](#macos-app). Open Desktop automatically presents a [virtual PCI display adapter](docs/specs/DISPLAY_DEVICE.md#31-pci-profile-дисплея-s10-12-test-only) to Windows (`PCI\VEN_4F44&DEV_0001&CC_038000`). The adapter remains available after you detach the driver disk.

1. Use the signed directory created in the VM, copy a complete [test-signed driver package](#build-the-driver-package) into the guest, or open `OD8\Display` on the [read-only `OD8PAYLOAD` disk](docs/testing/DISPLAY.md#s10-22-wdk-export).
2. Use a guest configured to load test-signed drivers. Confirm the certificate thumbprint with the package builder before trusting the signer. The installer leaves boot settings and certificate stores unchanged.
3. Open PowerShell as administrator in the package directory with `signtool.exe` on `PATH` and run `.\install-display.ps1`.
4. For automatic resizing, open a regular PowerShell window in the same directory and start `.\odresize.exe` once per interactive session.

### Build the driver package

On macOS, [build the driver and resize helper](docs/testing/DISPLAY.md#s10-23-driver) with `--with-resize`. Copy the output directory to `C:\oddisplay-x64` on a Windows build machine. The installer requires a signed `oddisplay.cat`, which the macOS build omits.

From the repository root in Windows PowerShell 5.1, run the [packaging script](tools/build/build_display_package_wdk.ps1) with `Inf2Cat.exe` and `signtool.exe` from the Windows Driver Kit (WDK) and `openssl.exe` on `PATH`. Choose a new output directory.

```powershell
.\tools\build\build_display_package_wdk.ps1 -SourceRoot C:\oddisplay-x64 -OutputDir C:\oddisplay-signed
```

## Building

### Requirements

- A Mac with Apple Silicon running a recent macOS.
- Rust stable with edition 2024 support.
- Xcode command line tools (Swift 5.9 or later) for the macOS app.
- Python 3 for repository tools and test scripts.

### Engine

```sh
git clone https://github.com/edelars/open_desktop.git
cd open_desktop
cargo build --workspace
cargo test --workspace
```

### macOS app

```sh
python3 tools/build/install_app.py
```

See [apps/macos/README.md](apps/macos/README.md) and [docs/testing/DESKTOP_APP.md](docs/testing/DESKTOP_APP.md) for app bundles, smoke tests and display tools.

### Repository checks

```sh
python3 tools/check_layout.py
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked --offline
```

## Repository layout

| Path | Contents |
| --- | --- |
| [`crates/`](crates/) | Rust engine: `od-isa`, `od-jit`, `od-machine`, `od-storage`, `od-tpm`, `od-host`, `od-testkit` |
| [`apps/`](apps/) | macOS app, `od-vmhost` process and the `odctl` CLI (Swift) |
| [`firmware/`](firmware/) | Own UEFI firmware (freestanding) |
| [`guest/`](guest/) | Components that run inside Windows and Linux guests |
| [`protocols/`](protocols/) | Normative IPC and guest message formats |
| [`include/`](include/) | Public C ABI of the host engine |
| [`tools/`](tools/) | Developer tools: runners, benchmarks, image and build tools |
| [`tests/`](tests/) | Cross-component scenarios and fixtures |
| [`docs/`](docs/) | Architecture, specifications, plans, decisions and reports |

The full map is in [docs/PROJECT_LAYOUT.md](docs/PROJECT_LAYOUT.md).

## Documentation

- [Architecture](docs/ARCHITECTURE.md) and [roadmap](docs/ROADMAP.md)
- [Specifications](docs/specs/): CPU, JIT and machine contracts, host ABI, control protocol, storage format, firmware and vTPM
- [Testing guides](docs/testing/): CPU oracle, interpreter, JIT, machine, benchmarks
- [Architecture decision records](docs/decisions/)
- [Project rules](AGENTS.md)

Some design documents are written in Russian. Contributor-facing documentation is in English.

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) before you start: the project has strict clean-room rules on code provenance, and every contributor signs the [CLA](CLA.md). Please open an issue before working on anything non-trivial.

## Security

Please report vulnerabilities privately through [GitHub Security Advisories](https://github.com/edelars/open_desktop/security/advisories/new), not in public issues.

## Licensing

Copyright © 2026 Arseni Edel.

Open Desktop is free software licensed under the [GNU Affero General Public License v3.0 only](LICENSE) (`AGPL-3.0-only`). If you modify and distribute it, or let users interact with a modified version over a network, you must make the corresponding source available under the same license.

Commercial licenses without the AGPL obligations, as well as paid support, integration and other services for businesses, are available from the copyright holder. To ask about them, open an issue titled `Commercial licensing` or contact the repository owner through GitHub.

The name "Open Desktop" and project logos are not licensed under the AGPL.
