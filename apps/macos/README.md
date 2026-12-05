# macOS display viewer (S10-07, S10-11)

`Sources/display_viewer_main.swift` is a local smoke viewer, not the SwiftUI application of stage 11. It starts VMHost with the shared launch code (`Sources/Shared/VMHostLaunch.swift`, also used by `Sources/launcher.swift`) in the **test-only** mode `--display-smoke pattern`, receives frames over frame transport v2 ([`protocols/control/FRAME_TRANSPORT_V1.md`](../../protocols/control/FRAME_TRANSPORT_V1.md); v1 plus the cursor, S10-14) and shows them through Metal.

- `Shared/FrameReader.swift` — reader of the shared memory: `recvmsg` with `SCM_RIGHTS`, version and size checks, `fstat` before `mmap`, seqlock slot read with the generation re-check, reader states of section 7.2.
- `Viewport.swift` (S10-11) — pure integer geometry shared by the window, the offscreen dump and the unit test: `drawableSize` (physical = round(logical × backingScaleFactor)), `viewport` (`fit`: aspect-preserving letterbox/pillarbox, centred, rounded half up; `pixelExact`: 1 guest pixel = 1 drawable pixel, centred, cropped around the frame centre if the drawable is smaller: the viewport is clipped to the drawable and the texture coordinates are narrowed, so Metal never gets a viewport outside the render pass; with an odd positive difference the extra pixel goes to the right/bottom margin, with an odd negative one it is cropped on the left/top) and `guestPixel` (drawable pixel → guest pixel, the transform the mouse input of S10-16 uses; nil outside the frame rectangle).
- `MetalPresenter.swift` — `MTLTexture` (`bgra8Unorm`, bytes B, G, R, X as in the slot) filled once per frame with `replace(region:)`, fullscreen-triangle pipeline with nearest-neighbour sampling drawn into the viewport (the target is cleared to the background first, so margins are plain background), and the offscreen path (render into a texture of a given physical size, read back with `getBytes`).
- `DisplayWindow.swift` — AppKit window whose view is backed by a `CAMetalLayer`; the drawable is always bounds × `backingScaleFactor`; a resize or a scale change only redraws with a new drawable size and viewport (the shown texture is neither recreated nor dropped). "no signal", "changing mode", "disconnected" and "incompatible version" are a colour plus a text label, never a frozen frame.

The viewer links no Rust code: it only spawns VMHost, so `libod_host.a` is needed for the VMHost binary, not for the viewer. The atomic C shim `apps/macos/Sources/ODAtomics/include/FrameTransportAtomics.h` (target `ODAtomics`) is shared by the VMHost writer and the viewer reader (`FrameReader`); SwiftPM imports it through the `ODAtomics` target (the header is not copied).

## Swift Package (S11-05a)

`apps/Package.swift` ([ADR-0006](../../docs/decisions/ADR-0006-desktop-app-shell.md), solution (a)) is the only normative build system of the macOS products (S11-05c removed the former `xcrun swiftc` command lines); the application bundle is built by `tools/build/build_app_bundle.py` (next section). There are no remote SwiftPM package dependencies; Unicode normalization uses the locally vendored utf8proc 2.11.3 target. Targets that exist now:

| Target | Kind | Sources |
| --- | --- | --- |
| `ODAtomics` | C (header only plus one translation unit that compiles it) | `Sources/ODAtomics/include/FrameTransportAtomics.h` |
| `ODUtf8proc` | vendored C leaf (utf8proc 2.11.3, Unicode 17 tables; full upstream license in target directory) | `Sources/ODUtf8proc/` |
| `ODLocalization` | Swift library | `Sources/Localization/` selects the interface language and reads the catalogs from `Resources/` |
| `ODShared` | library, depends on `ODAtomics` and `ODUtf8proc` | `Sources/Shared/`: `GuestNameKey` (Unicode 17 guest-name collision key), `ControlFrame`, `ControlV2` (S11-04: codec of control protocol v2), `ErrorCatalog` (S11-09: user-facing words for every code, exit status and issue), `InputProtocol`, `InputQueue`, `VMHostLaunch`, `FrameReader`, `HIDUsage`, `InputTranslation`, `Viewport`. Public API for the other targets; no `FrameTransport`, no `libod_host.a` |
| `ODDisplay` | library, depends on `ODShared` (S11-10) | `DisplayWindow`, `MetalPresenter`, `InputChannel` (this directory, not moved); `package` access for the application and the viewer |
| `open-desktop-display-viewer` | executable, depends on `ODShared` and `ODDisplay` | `display_viewer_main` (this directory); keeps `--dump-frame` |
| `ODHostConstants` | C (header plus one translation unit that compiles it) | `Sources/ODHostConstants/include/ODHostConstants.h`: includes only `include/open_desktop/host_abi.h` (`OD_HOST_ABI_VERSION_V0`, `OD_FRAGMENT_MAX_LENGTH_V0`); no session or display ABI, no VMHost helpers |
| `open-desktop-launcher-smoke` | executable | `launcher.swift`; depends on `ODShared` and `ODHostConstants` (constants only), does not link `libod_host.a` |
| `OpenDesktop` | executable | `Sources/App/`; depends on `ODShared` and `ODDisplay`, does not link `libod_host.a` |
| `odctl` | executable | `../cli/Sources/odctl/`; depends on `ODShared`, does not link `libod_host.a` |
| `OpenDesktopMacTests` | tests (XCTest) | `Tests/ViewportTests.swift`, `Tests/InputTests.swift`, `Tests/ControlV2Tests.swift` (`swift test --filter ControlV2XCTests`, 11 tests); `@testable import` of `ODShared` and `ODDisplay` (since S11-10; before it, of the viewer module), because the tests use internal API |

The `OpenDesktop` and `odctl` rows describe manifest target registration only; they do not claim bundle/runtime or CLI behavior acceptance. The VMHost targets (`od-vmhost`, `ODHostABI`, `OpenDesktopVMHostTests`) are described in [`apps/vmhost/README.md`](../vmhost/README.md).

From the repository root (the Rust staticlib first, because `od-vmhost` links `target/<profile>/libod_host.a`; `swift build` is debug, `-c release` needs `cargo build --release -p od-host --offline`):

```sh
cargo build -p od-host --offline
(cd apps && swift build && swift test)
cargo build --release -p od-host --offline
(cd apps && swift build -c release && swift test -c release)
```

S11-05a release parity smokes, with explicit SwiftPM-built binaries:

```sh
python3 tests/system/display_viewer_dump_smoke.py apps/.build/release/open-desktop-display-viewer apps/.build/release/od-vmhost
python3 tests/system/display_transport_smoke.py apps/.build/release/od-vmhost
python3 tests/system/input_channel_smoke.py apps/.build/release/od-vmhost
python3 tests/system/vmhost_control_v1_same_code_smoke.py apps/.build/release/od-vmhost
```

Binaries are in `apps/.build/debug/` (or `apps/.build/release/` after `-c release`): `od-vmhost`, `open-desktop-display-viewer`, `open-desktop-launcher-smoke`, `OpenDesktop`. The smokes in `tests/system/` take these paths as optional arguments; **by default they use `apps/.build/debug/`** (the same rule everywhere: run `cargo build -p od-host --offline` and `cd apps && swift build` first). SwiftPM links `od-vmhost` ad hoc without hardened runtime and without entitlements; MAP_JIT works in that state, so the smokes run the unsigned debug binary. The signed helper with `com.apple.security.cs.allow-jit` is checked separately: `sh tests/system/vmhost_app_bundle_smoke.sh` builds the bundle (`build_app_bundle.py`, `target/app-bundle/OpenDesktop.app`) and runs a fragment through `Contents/Helpers/od-vmhost`.

Run:

```sh
# Window (closes with the window; --close-after-ms N closes it after N ms):
apps/.build/debug/open-desktop-display-viewer --vmhost apps/.build/debug/od-vmhost
# Offscreen, no window: render through Metal, read back, write the raw frame (B, G, R, X rows, stride = width * 4):
apps/.build/debug/open-desktop-display-viewer --vmhost apps/.build/debug/od-vmhost --dump-frame /private/tmp/frame_64x48.raw
python3 tests/system/display_compare.py tests/fixtures/guest/stage10/bars_64x48_seed0.raw /private/tmp/frame_64x48.raw --width 64 --height 48 --tolerance 0
python3 tests/system/display_viewer_dump_smoke.py [VIEWER [VMHOST]]
# S10-11: scaled offscreen dump: logical window size 100x100 points at scale 2 -> physical drawable 200x200, frame letterboxed (viewport 0,25,200,150)
apps/.build/debug/open-desktop-display-viewer --vmhost apps/.build/debug/od-vmhost --dump-frame /private/tmp/frame_scaled.raw --dump-size 100x100 --backing-scale 2
# Pixel-exact (1 guest pixel = 1 drawable pixel, centred) in the window, or in a dump of a larger drawable:
apps/.build/debug/open-desktop-display-viewer --vmhost apps/.build/debug/od-vmhost --pixel-exact
python3 tests/system/display_viewer_scaled_smoke.py [VIEWER [VMHOST]]
# Unit test of Shared/Viewport.swift (no Metal, no VMHost); XCTest, run from apps/:
(cd apps && swift test --filter ViewportXCTests)
```

Options: `--vmhost PATH` (required), `--profile pattern|probe` (smoke only; `pattern` by default; `probe` starts VMHost with `--display-smoke probe`, the S10-08 guest, one screen, see `apps/vmhost/README.md`; end-to-end: `tests/system/display_end_to_end_smoke.py`), `--dump-frame PATH`, `--dump-size WxH` (with `--dump-frame` only: the logical window size in points, default the frame size), `--backing-scale S` (with `--dump-frame` only: 1…4, default 1; the dumped drawable is round(W × S) × round(H × S) physical pixels), `--pixel-exact` (no value; default is aspect-preserving fit), `--watch-ms N` (S10-24, test-only, offscreen, one screen, not with `--dump-frame`/`--input-channel`: no window; prints a `viewer-state: …` line for every change of the reader state of screen 0 until the connection ends or N ms have passed, then stops VMHost and prints `viewer-end: state=… generation=… accepted=… vmhost_status=…`; exit 0 whatever the final state, so a test reads the state from the lines; used by `tests/system/display_failure_smoke.py`), `--timeout-ms N` (wait for ANNOUNCE and the first frame, default 10000), `--close-after-ms N`. Exit status: 0 success; 1 failure; 2 usage. In window mode failure means a startup error (Metal, spawn), a reader that ended in `DISCONNECTED` or `INCOMPATIBLE`, or a VMHost exit status other than 0 when the viewer stops it; the status is kept and returned by `exit` after `NSApp.terminate`. In offscreen mode: no frame, VMHost exit status other than 0 after EOF, I/O. On `DISCONNECTED`/`INCOMPATIBLE` the viewer unmaps and closes the socket and stops VMHost (EOF up to 2 s, SIGTERM, 500 ms, SIGKILL, reap) and shows VMHost's real exit status in the window text.

Without `--dump-size` and `--backing-scale` the dump has the frame size and is the 1:1 reference dump (tolerance 0). Every dump prints the guest frame size (`width`, `height`), `logical`, `physical`, `scale`, `mode`, `viewport=x,y,w,h` (full frame rectangle in drawable pixels, origin top-left, may start below 0 when pixel-exact crops) and `visible=x,y,w,h` (the part handed to Metal); the window mode prints `window geometry: logical=… physical=… scale=…` on exit. Logical (points) and physical (pixels) sizes differ on Retina and both belong in every measurement report. S10-16 uses `ViewportLayout.guestPixel` for the absolute mouse position (see the input section below).

## OpenDesktop.app (S11-05b, written, awaiting review)

One command builds the application with VMHost inside (from the repository root, macOS only):

```sh
python3 tools/build/build_app_bundle.py            # release; prints app_bundle_path=<path> as the last stdout line
python3 tools/build/build_app_bundle.py --configuration debug --output /private/tmp/od-app
```

What it does: `cargo build --release -p od-host --offline` (the staticlib that only `od-vmhost` links), `swift build -c release --product OpenDesktop` and `--product od-vmhost` from `apps/`, then the layout below, `plutil -lint`, ad-hoc `codesign --options runtime` of the helper (entitlements `apps/vmhost/Configuration/vmhost.entitlements`: `com.apple.security.cs.allow-jit` only) and then of the application (`apps/macos/Configuration/OpenDesktop.entitlements`: empty, no App Sandbox, no JIT; ADR-0006 (b)), and `codesign --verify --strict` of both. The default output is `target/app-bundle/OpenDesktop.app` (`--output DIR` changes the directory).

**Windows installation profile (development, until S8-20 is accepted; ADR-0034, ISSUE-807).** A Windows installation attaches several NVMe disks (`[media, target]` or `[media, target, payload]`; the installed system boots from `[target]` alone), which only the `s8-20-nvme-fixture` builds of `od-runner` and of the firmware can do. `--with-firmware` alone packages the production ROM (handoff minor 19, which cannot parse the multi-NVMe handoff of minor 20) and `--runner` takes whatever runner it is given; neither can run an installation. The explicit option `--s8-20-nvme-fixture` (requires `--with-firmware` and `--runner`; without it nothing changes) makes the builder run `build_firmware.py --s8-20-nvme-fixture` itself (handoff minor 20; the option builds no test application into the firmware volume, only the feature of the handoff parser) and check the packaged resource against that profile: an image of the other profile is refused in both directions. The runner is probed twice, before the long builds and again on the file that is copied into the bundle (a shared `target/` may be rebuilt without the feature in between): the probe runs `boot-firmware` with two `--disk` options and missing paths; a runner built without `od-runner/s8-20-nvme-fixture` answers "has one NVMe controller" and the builder stops, an `arguments` error with another text counts as no answer and also stops, a later error kind (`paths`) is accepted. The profile is not a product firmware.

```sh
cargo build --release --offline -p od-runner --features od-runner/s8-20-nvme-fixture
python3 tools/build/build_app_bundle.py --with-firmware --s8-20-nvme-fixture --runner target/release/od-runner
```

For the owner, one command does all of it and installs the result: `python3 tools/build/install_app.py [--dest DIR]` (default `~/Applications`). It builds the runner with the feature in its own target directory `target/install-fixture`, calls the builder above into a fresh directory (`--output` never replaces an existing bundle), copies the bundle with `ditto`, verifies it with `codesign --verify --deep --strict` and puts it in place with one atomic `renamex_np(RENAME_SWAP)` (an interrupt at any step leaves an application at the destination; after the exchange the old copy is deleted). It refuses to touch an existing `OpenDesktop.app` that is not a plain directory with our `CFBundleIdentifier`, or that is running (by the executable path the kernel reports, compared by inode), before it builds anything; the destination must be on APFS (checked by a trial exchange before the build); hidden leftovers of interrupted runs are removed only when they are ours, not running and the process whose pid is in the name is gone, otherwise reported with their path; the previous copy is likewise kept and reported if it was started during the swap. At the end it prints the installed path and an `open` line. Tests: `tools/build/test_install_app.py`.

```text
OpenDesktop.app/Contents/Info.plist            (apps/macos/Resources/Info.plist)
OpenDesktop.app/Contents/MacOS/OpenDesktop     (SwiftPM product OpenDesktop, apps/macos/Sources/App/)
OpenDesktop.app/Contents/Helpers/od-vmhost     (SwiftPM product od-vmhost)
OpenDesktop.app/Contents/Resources/OpenDesktop.icns (export of docs/brand/assets/od-app-icon.svg)
```

**Tabbed UI (2026-12-03).** Welcome opens with actions to open an `.odvm` directory or create a VM and a list of previously opened VMs. Selecting a VM opens its own AppKit window in a logical tab group even before it starts. When VMHost reaches `running`, the existing Metal display window replaces that tab; stopped output remains in the tab. The blue title strip uses a compact unified toolbar and owns selection, close, new/welcome, vertical-drag detach, cross-window drop merge, and explicit commands in the `Вкладки` menu. Native AppKit tabbing is disabled to prevent a second strip. A single tab shows the brand and status without a tab label. Closing the last window keeps the app running without immediately reopening it; a later Dock activation restores welcome. `+` places welcome in the current tab group. The welcome screen uses the brand mark, palette and native type, with Liquid Glass on macOS 26 and a system material on macOS 14–15; technical details are in its disclosure section. The strip shows live input-capture status and release shortcut. The icon is packaged from the brandbook SVG, with its simplified mark at 16/32 px. Thirteen `MachineTabWorkspaceXCTests`, a real catalog-to-window smoke test and `tools/build/smoke_app_bundle_ui.py` pass. The custom strip, close/reopen, detach/merge by menu and modal sheet were visually checked in the dark theme; drag/drop, fullscreen, running-display replacement, input capture and light theme still need live checks.

- **Helper path `Contents/Helpers/od-vmhost`: source not found.** Context7 has no Apple documentation of the bundle structure (queries for SwiftPM and for bundle layout returned only SwiftPM manifest docs and Bazel `rules_apple`, whose `additional_contents` says only that files go to a chosen subdirectory of `Contents`). The choice is a convention, not a verified Apple rule. A reviewer recalls that Apple TN2206 mentions `Contents/Helpers` for helper programs; this was not checked through Context7 and is not relied on. What was checked on this machine instead: `codesign --verify --strict` and `--strict --deep` pass for the helper and for the application, the helper keeps its own entitlements (`codesign -d --entitlements -`), and the helper runs from that path (`open-desktop-launcher-smoke --vmhost .../Contents/Helpers/od-vmhost` returns a result). The alternative is `Contents/MacOS`. Note that `_CodeSignature/CodeResources` of the application records `Helpers/od-vmhost` with a `cdhash` and a `requirement`, that is, the helper is signed as nested code: the application must be signed after the helper, which the script does.
- **VMHost lookup and launch:** the application finds VMHost inside its bundle (`Bundle.main.bundleURL + Contents/Helpers/od-vmhost`, `Sources/App/AppOptions.swift`); `--vmhost PATH` (or `--vmhost=PATH`) overrides it for smoke. Unknown arguments of the system are ignored; `--vmhost` without a value exits with code 2. `MachineController` launches VMHost for a machine start. `OpenDesktop` does not link `libod_host.a`; VMHost is the process that links the Rust host library.
- **Catalog status:** the bookmark-backed Catalog persistence slice is implemented (S11-06a): new records store bookmarks, and eligible legacy path-only records migrate when resolved. The complete S11-06 library UI integration has not been accepted; its manual UI screenshot/evidence remains open. Do not infer that the GUI flow or file-access behavior has been verified from the Catalog tests.
- **Deployment target:** `apps/Package.swift` declares `platforms: [.macOS(.v14)]` and `Info.plist` has `LSMinimumSystemVersion` 14.0: the oldest macOS verified by the project (M1 Pro, macOS 14.6.1, `docs/testing/STAND.md`) and the value of `tests/system/vmhost_app_bundle_smoke.sh`. Before S11-05b SwiftPM built for 12.0 (checked with `vtool` on an empty package). The bundle was built and run on macOS 26.7 only; **running on macOS 14 was not re-checked for this bundle**.
- `CFBundleIdentifier` is `dev.opendesk.OpenDesktop` (the smoke bundle uses `dev.opendesk.stage0.smoke`); it is a working value, to be fixed with the Developer ID work of stage 12.
- Not checked: the window and its text by eye (only that a window of the process exists and is on screen), behaviour with Developer ID signing or notarization (stage 12), Gatekeeper, access to user files from the bundle (ADR-0006 (b): without App Sandbox, file access is not verified), launch through Finder or `open`, macOS 14.
- Tests: `Tests/AppOptionsTests.swift` (`swift test --filter AppOptionsXCTests`, 5 tests): argument parsing and the helper location (no window, no process).

## S10-16 input from the window (host part written, awaiting review; NOT delivered to the guest)

Spec: [`protocols/control/INPUT_TRANSPORT_V1.md`](../../protocols/control/INPUT_TRANSPORT_V1.md). The board has no input device yet (xHCI + USB HID, `VIRTUAL_BOARD.md`), so events reach only VMHost's bounded queue; `ACCEPT` carries `GUEST_DELIVERY = 0` and the window subtitle says "input is not delivered to the guest". Manual input in a window has not been checked.

- `Shared/InputProtocol.swift` — ODIT messages (header 16 bytes, `VERSION`/`HELLO`/`ACCEPT`/`FOCUS`/`USAGE`/`MOTION`/`STATUS`), stream decoder with header-before-payload checks, `recvmsg`/`send` helpers. Shared source with VMHost (`apps/vmhost/README.md`).
- `Shared/InputQueue.swift` — the 256-record queue of section 7 (motion merging with saturation, DOWN refused when `free < 2h + 5`, `UP`/`FOCUS` by the invariant, GAINED_PENDING, `popForConsumer` with the `mode_change_count` re-check). Shared with VMHost.
- `Shared/HIDUsage.swift` — `kVK_*` → HID usage table (page 0x07), HUT 1.7 numbers and macOS SDK 27.0 `Events.h` constants; `kVK_Function` and the three media keys are listed as not transmitted with a reason.
- `Shared/InputTranslation.swift` — point → physical pixel → guest pixel through `ViewportLayout` (section 5.3), fractional accumulation of relative motion and wheel. `WHEEL_UNITS_PER_POINT = 7.5` (not measured).
- `InputChannel.swift` — UI end: HELLO/ACCEPT (5 s limit), the UI queue, non-blocking writes from its head, STATUS, focus rules, counters of dropped or ignored events. A 10 ms main-queue timer pumps the socket.
- `DisplayWindow.swift` — collects `keyDown`/`keyUp`/`flagsChanged` (local monitor, before menu key equivalents), mouse, drag, button and wheel events of the view, a `MOTION` with the click position before every button `USAGE`, `FOCUS GAINED`/`LOST` on key window, resign key/active, minimise and close.
- `Shared/VMHostLaunch.swift` — `spawnHelper(..., input:)` puts a second socketpair end on descriptor 4 and adds `--input-fd 4`; without `input` the spawn is unchanged.

Viewer option `--input-channel` (window mode only): creates the second socketpair and enables the collection above. Without it nothing changes. While the window is key and the channel is active (HANDSHAKE and UNFOCUSED states too), all keys and key equivalents (Cmd-Q, Cmd-W, ...) are swallowed by the local event monitor (open decision 3 of the spec). Ways out: the window close button, the menu with the mouse, Ctrl-C in the terminal, `--close-after-ms`. If a `keyUp` is not delivered while Command is held, the key stays pressed in the guest queue until `FOCUS LOST`; changing the window focus releases it. The wait for ACCEPT (5 s) counts from the moment the window is shown, when HELLO is sent. On an ISO keyboard Apple swaps `kVK_ISO_Section` (0x0A) and `kVK_ANSI_Grave` (0x32); the table follows the SDK names and has not been checked on hardware.

Unit tests (no AppKit, no VMHost process; 10⁶ random queue steps with a fixed seed, kVK table against the SDK header, coordinates, focus release through a real socketpair). Since S11-05a they are XCTest cases (`InputXCTests`, 19 tests; the former executable printed `input tests ok (2925454 checks)`, the test case prints the same number of checks).:

```sh
(cd apps && swift test --filter InputXCTests)
python3 tests/system/input_channel_smoke.py [VMHOST]
# Window with the input channel (closes by itself after 2.5 s; prints "input channel: ..." on exit):
apps/.build/debug/open-desktop-display-viewer --vmhost apps/.build/debug/od-vmhost --input-channel --close-after-ms 2500
```

## S10-14 cursor overlay (written, awaiting review; live cursor not checked)

Spec: [`protocols/control/FRAME_TRANSPORT_V1.md`](../../protocols/control/FRAME_TRANSPORT_V1.md) sections 10.6 and 10.8, device: [`docs/specs/DISPLAY_DEVICE.md`](../../docs/specs/DISPLAY_DEVICE.md) 15.5.

- `Shared/FrameReader.swift` — v2 header and cursor area checks (`INCOMPATIBLE` for a wrong value), `CURSOR` messages, the cursor read of 10.6 (claim, `g1`, every field once, validation, image copy only for a new `shape_seq`, `g2`), accepted state `FrameReader.cursor`. The state is kept in every reader state and dies with the connection; the presenter draws it only over a shown frame.
- `Shared/Viewport.swift` — `CursorOverlay.placement`: image rectangle `pos − hot` cut by the frame, mapped to the drawable with the affine function of the frame, intersected with the visible part of the drawable (a `pixelExact` drawable smaller than the frame never gets a cursor viewport outside the render target), texture coordinates narrowed like `visibleUV`.
- `MetalPresenter.swift` — cursor texture (`bgra8Unorm`, premultiplied bytes unchanged) created only when `shape_seq` changes; second draw in the same render pass after the frame, own pipeline with blending `one`/`oneMinusSourceAlpha`, `writeMask` without alpha (the X byte of the frame is not changed), nearest sampling, scissor = visible part. Counters `frameUploadCount` and `cursorUploadCount` are for tests. `DisplayWindow.swift` is unchanged: a cursor update makes `pump` report a change, and the existing redraw path draws it.

Builds are the SwiftPM ones above (viewer and VMHost); both speak transport v2. Tests:

```sh
# Geometry, including cursor placement (pixel-exact drawable smaller than the frame, cursor at cropped edges), XCTest:
(cd apps && swift test --filter ViewportXCTests)
# Offscreen overlay against a reference that the script builds itself (tolerance 0 for A in {0, 255}):
python3 tests/system/cursor_overlay_smoke.py [VIEWER [VMHOST]]
# Writer and reader of the cursor area together: see apps/vmhost/README.md
```

`--dump-cursor-test X,Y,HX,HY,E` (viewer, offscreen only, test-only, needs `--dump-frame`) injects a synthetic accepted cursor into the presenter after the frame is shown: a fixed 4x4 `BGRA8888_PREMUL` image (formula in the header of `cursor_overlay_smoke.py`), hotspot `HX,HY` (0…3), position `X,Y`, enabled `E` (0 or 1). It goes through the real `uploadCursor`/`commitCursor` and the real draw, but not through the transport or the device. The dump line gains `cursor=none` or `cursor=rect=x0,y0,x1,y1 uv=u0,v0,du,dv` (drawable pixels). Without the flag the viewer draws only what arrives in `CURSOR` messages, and the test pattern profile sends none: **a cursor from a guest on a window or in a dump has not been shown.** The window with a cursor was not looked at. The host cursor over the window (`NSCursor`) is a separate limit of S10-16.

## Два экрана (S10-15, тестовый путь)

- `--screens 2` — viewer ждёт ANNOUNCE обоих экранов, создаёт два окна (экран 0 — основное, его закрытие завершает viewer и VMHost; экран 1 — только окно) и запускает VMHost с `--display-screens 2` (профиль 4, DISPLAY_HOST_ABI_V1.md, раздел 10).
- `--dump-screen 1` (нужен `--screens 2`) — offscreen-дамп экрана 1; без флага дампится экран 0.
- `tests/system/display_viewer_two_screen_window_smoke.py <viewer> <vmhost> [aux-first|single|primary-first]` — opt-in реальный AppKit lifecycle smoke: auxiliary-first (по умолчанию), одно окно profile 1, либо закрытие primary при видимом auxiliary. Это проверка shared viewer path, не product `MachineWindowController` и не guest driver.
- Пример (после `cargo build -p od-host --offline` и `cd apps && swift build`):

```bash
apps/.build/debug/open-desktop-display-viewer --vmhost apps/.build/debug/od-vmhost --screens 2 --dump-screen 1 --dump-frame /private/tmp/screen1.raw
```

Экран 1 в тестовом профиле 4 (test-only, без гостя) — `checker` 80×60, seed `0x204080`; профиль 4 сравнивает кадры с золотыми файлами в `TwoScreenTransportTests.swift`, а парный viewer smoke `tests/system/display_viewer_two_screen_dump_smoke.py` проверяет точные дампы обоих экранов за одну сессию (допуск 0). Отдельный freestanding guest-MMIO probe рисует эти два узора и сравнивает кадры на firmware board; он не проверяет путь guest registers → VMHost. В `OpenDesktop` один `MachineFrameSession` маршрутизирует оба `screen ID`; вспомогательное окно и свой presenter создаются только после `ANNOUNCE(1)`. Закрытие этого окна отсоединяет его presenter, оставляя VMHost, основной экран и reader запущенными; reader продолжает проверять скрытый экран и не открывает окно повторно. Это покрыто coordinator/state tests. Отдельный opt-in `tests/system/display_viewer_two_screen_window_smoke.py` также проверяет реальные окна shared viewer path, auxiliary close с продолжением reader/VMHost, новую screen-0 generation и primary teardown; он не запускает `MachineWindowController` product lifecycle. Сквозной guest-to-VMHost путь и driver sequence остаются непроверенными (ISSUE-654).

## User-facing errors (S11-09)

`Sources/Shared/ErrorCatalog.swift` (`ODShared`, shared with the CLI) maps every `ControlV2ErrorCode`, `ControlV2AckCode`, exit disposition, `ClientIssue` and `LibraryIssue` to localization keys, a severity and a flag for showing details. `Sources/App/ErrorPresentation.swift` supplies the localized title, explanation and action along with the diagnostic code, request ID, log line and time. The CLI reads its Russian messages from `ErrorCatalog`. `Tests/ErrorCatalogTests.swift` checks catalog coverage (`swift test --filter ErrorCatalog`). See the [user-facing error specification](../../docs/specs/USER_FACING_ERRORS.md).

## Application language

Open Desktop selects English, Spanish or Russian using the primary macOS language at launch. Regional variants such as `es-419` use their base language. If the primary language is missing or unsupported, Open Desktop uses English. This selection applies to the app's library, machine windows, creation wizard, commands, alerts and error messages.

The catalogs in `Resources/en.lproj`, `Resources/es.lproj` and `Resources/ru.lproj` are used by SwiftPM and copied into `OpenDesktop.app` during packaging. macOS localizes its own controls and dialogs using the system's language settings.

## Окно машины и ввод внутри приложения (S11-10)

Реализовано, ревью не пройдено; окно и взаимодействие с ним глазами не проверены (см. «Не проверено»).

**Что происходит.** На событии `running` (`stateChanged`, только оно меняет строку машины) приложение открывает окно машины:

- `MachineController` запускает VMHost с `--display-fd 5` и `--input-fd 4`, если у него есть «хозяин окон» (`MachineWindowHost`); без хозяина запуск прежний (ни кадров, ни ввода — так в тестах библиотеки).
- `MachineWindowCenter` (`Sources/App/MachineWindowController.swift`) забирает родительские концы сокетов (`takeDisplaySocket()` и `takeInputSocket()` отдают дескриптор один раз за запуск) и создаёт `MachineWindowController`: `DisplayWindow` + `MetalPresenter` + `InputChannelUI` из цели `ODDisplay` (тот же код, что у viewer) и один читатель кадров `ODShared.FrameReader` в своём потоке (`MachineFrameSession`). Копирование, commit/discard и состояние маршрутизируются по screen ID; frame pointers остаются внутри reader-thread callbacks. Screen 1 получает отдельные окно и presenter только после своего `ANNOUNCE`; ввод и курсор остаются на экране 0.
- Порядок `running` на дескрипторе 3 и первого `ANNOUNCE` на дескрипторе 5 (CONTROL_PROTOCOL_V2.md, раздел 13, п. 11) окну не нужен: оно открывается на `running`, читатель шлёт `HELLO` тогда же (VMHost читает его после `START`), до `ANNOUNCE` окно пишет «Нет сигнала», предел ожидания 10 с.
- Состояние окна: `MachineWindowModel.overlay(run:frame:)` (чистая функция, `Sources/App/MachineWindowModel.swift`). «Нет сигнала», «Пауза», «Остановлено» (и «Остановлено: сбой машины»), «Несовместимая версия» (с причиной), «Смена режима экрана», «Экран отключён гостем», «Останавливается…», «Запуск…» — текст на однотонном фоне; кадр в этих состояниях не рисуется (текстура остаётся в презентере, но окно её не выводит: после «Продолжить» кадр на месте). Кадр рисуется только при `running` и состоянии читателя `showing`.
- Остановка машины: окно остаётся и говорит «Остановлено»; читатель и канал ввода закрыты. Следующий запуск открывает новое окно на том же месте, старое закрывается без вопроса.
- Закрытие окна при `running` или `paused`: вопрос «Закрыть окно и остановить машину?». Окно нельзя открыть заново до следующего запуска (кадры передаются один раз за запуск), поэтому «Остановить и закрыть» отправляет `STOP`. Если `STOP` сейчас невозможен (в полёте другой запрос), окно не закрывается. В остальных состояниях закрытие без вопроса.
- Несколько экранов: приложение создаёт вспомогательное окно экрана 1 по `ANNOUNCE(1)` и держит его lifecycle отдельно от машины. Экран 1 остаётся test-only профилем 4 для VMHost; freestanding guest-MMIO probe проверяет два кадра на firmware board, но не регистры гостя через VMHost. Shared viewer AppKit lifecycle автоматически проверен `tests/system/display_viewer_two_screen_window_smoke.py`; product `MachineWindowController` lifecycle и guest driver sequence остаются непроверенными (ISSUE-654).

**Меню.** «Вид»: «По размеру окна» (`PresentMode.fit`), «Пиксель в пиксель» (`.pixelExact`), «Во весь экран» (`toggleFullScreen`, Control-Command-F); действуют на окно машины, которое сейчас ключевое, иначе недоступны. «Машина»: «Запустить», «Приостановить», «Продолжить», «Остановить» (по `MachineActionTable`; цель — машина ключевого окна машины, иначе выбранная в библиотеке) и «Захватить ввод» / «Освободить ввод».

**Захват ввода (открытые решения 2 и 3 `INPUT_TRANSPORT_V1.md`, раздел 11; решение этого среза, поведение UI, в протокол не входит).**

- Два режима: «не захвачено» (по умолчанию при открытии окна) и «захвачено». Захват только явный: комбинация **Control-Option-Command-G** (физическая клавиша `G`, раскладка не важна) или пункт меню «Машина → Захватить ввод». Щелчок по окну не захватывает.
- Освобождение: та же комбинация (в режиме «захвачено» её обрабатывает окно до перевода клавиши в HID, гостю она не уходит) или пункт меню. Кроме того захват снимается сам: пауза, остановка, потеря ключевого окна (в том числе смена приложения), сворачивание, закрытие окна, закрытие канала ввода VMHost. При снятии гость получает `FOCUS LOST` и отпускает все нажатые клавиши, включая Control, Option и Command комбинации.
- Захват возможен только при `running`, ключевом окне и канале ввода в состоянии READY; иначе пункт меню неактивен, а комбинация ничего не меняет.
- «Не захвачено»: окно ничего не отправляет в канал, все клавиши и Cmd-сочетания (Cmd-Q, Cmd-W, Cmd-N …) идут приложению и меню, курсор хоста виден.
- «Захвачено»: все клавиши, включая Cmd-сочетания, идут в канал ввода (локальный монитор забирает их до меню), приложение их не видит. Курсор хоста скрыт (прозрачный курсор) над содержимым окна и только в этом режиме. Курсор не отвязывается от мыши (`CGAssociateMouseAndMouseCursorPosition` не используется) и может выйти за окно; при выходе за окно он снова виден, а абсолютная позиция берётся как раньше.
- Индикатор: заголовок окна, «<имя> — ввод захвачен (⌃⌥⌘G — освободить)» / «<имя> — ввод не захвачен (⌃⌥⌘G — захватить)»; при состоянии машины не `running` — «<имя> — приостановлена» и т. п.
- Подзаголовок: «ввод в гостевую систему пока не доставляется» (`GUEST_DELIVERY = 0`), через « · » строка профиля («Тестовый узор (test-only, без гостя)»).
- **Конфликт с системными сочетаниями.** Страница Apple «Mac keyboard shortcuts» (support.apple.com/en-us/102650) перечисляет сочетания с тремя модификаторами: Control-Option-Command-8, -запятая, -точка, -кнопка питания; сочетания Control-Option-Command-G там нет. Это не проверка конфликта с пользовательскими сочетаниями (System Settings → Keyboard → Keyboard Shortcuts), с Accessibility и со сторонними программами: **они не проверены**. Сочетание не меняется пользователем; настройка комбинации — остаток.

**Проверки без окна.** `Tests/MachineWindowTests.swift` (`swift test --filter MachineWindow`): текст по состояниям (в том числе «кадр только при running + showing»), заголовок и подзаголовок, модель захвата (переходы, условия, освобождение), комбинация, выбор режима масштабирования, политика закрытия, хозяин окон контроллера и тест с настоящим `od-vmhost`: кадры и канал ввода доходят до стороны окна (`MachineFrameSession`, `MetalPresenter`, `InputChannelUI`), `GUEST_DELIVERY = 0`, конец машины заканчивает читатель.

**Не проверено.** Окно глазами (оверлеи, заголовок, подзаголовок, меню «Вид» и «Машина», порядок меню: `CommandMenu("Вид")` может оказаться рядом с системным меню «View»), полноэкранный режим, скрытие курсора, переключение захвата с клавиатуры, вопрос при закрытии, перенос позиции окна на новый запуск, поведение под несколькими мониторами и @2x. Скриншотов нет.

**Viewer.** `open-desktop-display-viewer` остаётся (цель, `--dump-frame`, `--input-channel`, `--screens 2`): `DisplayWindow`, `MetalPresenter`, `InputChannel` находятся в цели `ODDisplay`; по умолчанию ввод по-прежнему «захвачен».

Input-enabled viewer and MachineWindow launchers select input transport v2 explicitly (`--input-version 2` on VMHost, `InputChannelUI(protocolVersion: 2)` on the UI). V2 maps the current shown pointer to absolute HID coordinates `0…32767` and sends button position before `DOWN`; v1 remains available to callers that omit the version and retains its guest-pixel/relative motion fields unchanged. The mapping and wire contract are in [`INPUT_TRANSPORT_V2.md`](../../protocols/control/INPUT_TRANSPORT_V2.md). Automated tests cover v1 compatibility, v2 selection/mismatch and coordinate mapping; live window `NSEvent` behavior and guest delivery are not verified. `GUEST_DELIVERY=0`: the VMHost queue has no consumer through the C ABI.

## Сон, экраны, место и память (S11-12)

Реализовано в коде и в unit-тестах (`swift test --filter HostConditions`), ревью не пройдено; **настоящий сон, смена экранов и давление памяти не проверялись** (см. «Не проверено»). Приложение по-прежнему не исполняет гостя и не пишет в диск работающей машины: оно отправляет VMHost `PAUSE`/`RESUME` с полем `reason` (CONTROL_PROTOCOL_V2.md 6.8) и показывает то, что знает. Код: `Sources/App/HostConditions.swift`, часть `MachineController.swift`.

**Источники (Context7, документация Apple; проверено 2026-11-06).**

- `NSWorkspace.willSleepNotification` — перед засыпанием, `NSWorkspace.didWakeNotification` — после пробуждения; оба приходят только через `NSWorkspace.shared.notificationCenter`, подписка на обычном центре ничего не получит. Предел времени обработчика и гарантия, что асинхронный запрос закончится до сна, в документации не найдены: **источник не найден**, приложение этого не обещает (`PAUSE` отправляется и не ждётся).
- `NSApplication.didChangeScreenParametersNotification` — конфигурация дисплеев изменилась; приходит на главном акторе.
- `URLResourceKey.volumeAvailableCapacityForImportantUsageKey` (`URLResourceValues.volumeAvailableCapacityForImportantUsage`) — свободные байты тома для важных данных; тот же вызов, что в мастере (`CreateMachineModel.volumeAvailableBytes(at:)`, берётся ближайший существующий предок).
- `DispatchSource.makeMemoryPressureSource(eventMask:queue:)` и `DispatchSource.MemoryPressureEvent` `.normal`/`.warning`/`.critical`; источник создаётся неактивным, `activate()` обязателен.

**Сон.** До сна каждой машине в `running` уходит `PAUSE reason=system_sleep` (отметка «приостановлено системой» берётся из `STATE_CHANGED.reason`, а не из того, что приложение просило). После пробуждения `RESUME reason=system_wake` получает только машина с причиной паузы `system_sleep`: пауза пользователя (`user`) и пауза по месту (`disk_space`) не снимаются. Настройка «Приостанавливать машины при сне» — пункт меню «Машина», `UserDefaults` (ключ `pauseMachinesOnSleep`), по умолчанию включена; пробуждение настройку не смотрит. Отказ `PAUSE` (`pause_timeout` и другие) и отказ `RESUME` не глотаются: пока Mac спит, отказ копится и становится строкой машины после пробуждения; если машина была занята другим запросом и `PAUSE` не отправлен, строка говорит об этом. Если Mac проснулся раньше, чем пауза дошла, `RESUME` уходит сразу после неё.

**Смена дисплеев.** `didChangeScreenParametersNotification` → каждое окно машины переносится на основной экран, если его не видно ни на одном (`WindowPlacement.adjusted`, чистая функция; окно, у которого на экране остаётся хотя бы 100 x 60 pt, не двигается; полноэкранное окно не трогается), и перестраивает drawable и viewport тем же `redraw()`, что при изменении размера (S10-11; `DisplayWindow.screenParametersChanged()` — единственная правка существующего кода, нужна, чтобы перерисовка и `contentsScale` шли и без перемещения окна). Число экранов гостя само не меняется.

**Место.** Перед `START` (`MachineController.start`) и перед `PREPARE_DISK` (`CreateMachineExecutor`) смотрится свободное место тома bundle. Пороги — **гипотеза** без замера: предупреждение 5 GiB, жёсткий 1 GiB (строго ниже порога); см. `docs/testing/DESKTOP_APP.md`, раздел 6. Ниже жёсткого — старт и `PREPARE_DISK` отказаны словами каталога (`HostConditionIssue.diskSpaceStartRefused`, `.diskSpacePrepareRefused`), процесс не запускается / образ не просится (`PREPARE_DISK` проверяет только сам том: RAW может быть sparse — гипотеза, ёмкость не вычитается). Ниже предупреждения — строка `diskSpaceLow`, запуск идёт. В `running` — проверка раз в 30 с (`HostConditions.diskCheckInterval`, единственный таймер приложения; VMHost таймером не опрашивается): строка предупреждения один раз за период, ниже жёсткого порога — `PAUSE reason=disk_space` и строка `diskSpacePaused`; сама машина не продолжается, пользователь нажимает «Продолжить» (`RESUME reason=user`). Неизвестная ёмкость тома запуск не блокирует.

**Память.** Источник давления памяти (`warning`/`critical`) → баннер в библиотеке (`MemoryBanner`, `HostConditionIssue.memoryPressure*`) с объяснением и предложением остановить ненужные машины; показывается, только пока есть процесс машины; кнопка «Скрыть» прячет баннер до следующего уровня. Приложение ничего не останавливает и не ставит на паузу само.

**Тексты** — только через каталог (`HostConditionIssue`, ключи `host.*`, тест полноты `ErrorCatalogTests`). Записи `host.*` внесены в `docs/specs/USER_FACING_ERRORS.md` (раздел «Состояния хоста (S11-12)»).

**TEST-ONLY аргумент `--simulate-host-event <sleep|wake|screens|low-space|memory>`.** Только для автоматических проверок (smoke S11-61), не функция для пользователя. Через 1 секунду после запуска приложение один раз вызывает обработчик события, как будто оно произошло: Mac **не засыпает**, память **не давит**, экраны **не меняются**. `sleep`/`wake` — те же `handleWillSleep`/`handleDidWake` (настоящие `PAUSE`/`RESUME` машинам, которые к этой секунде уже `running`), `screens` — перестройка окон, `low-space` — каждая машина с этого момента видит 512 MiB свободного места и получает `PAUSE reason=disk_space`, `memory` — баннер уровня `critical`. Неизвестное значение — код выхода 2. Для `sleep`/`wake` машина должна уже работать через секунду после запуска; как это обеспечить, решает S11-61.

**Не проверено.** Настоящий сон (крышка, `pmset sleepnow`), пробуждение, перерисовка окна после него; отключение внешнего монитора при открытом окне и перенос окна; настоящее давление памяти и вид баннера; вид пункта меню и баннера глазами; пороги места на живой нагрузке; поведение `PAUSE` в окне между `willSleep` и самим сном. Ручная процедура — `docs/testing/DESKTOP_APP.md`, раздел 6.

### Offline guest-tools bundle (development only)

`tools/build/build_app_bundle.py` optionally accepts `--tools-manifest`, `--tools-raw`, `--tools-sha256`, and `--image-tool` together. The digest must identify the complete raw image; obtain the manifest and digest through a trusted release process. The image tool must already be built. The packager captures a regular image of at most 128 MiB in a private staging directory, checks the digest and invokes `verify-tools-disk` on that copy. The manifest release is a single path component other than `.` or `..`.

The bundle contains `Contents/Resources/GuestTools/<release>/catalog.json` and `tools.raw`. The catalog is compact, sorted JSON with a trailing newline: version, release, target, image path/size/SHA-256, and the three canonical Windows x64 payload paths and SHA-256 hashes; source paths are excluded. A 32-byte SHA-256 of these exact catalog bytes is linked into the thin arm64 VMHost `__TEXT,__od_catalog` section. The packager checks the copied resources and the structural Mach-O section before and after ad-hoc signing. `--skip-build` rejects a missing or stale pin. Without the four options, the previous bundle layout remains available. Publication is atomic and never replaces an existing `OpenDesktop.app`; choose a fresh directory with `--output` for each build (for example, `--output target/app-bundle-release-2`). Failed builds remove their temporary bundle and leave any previous output untouched.

This is an offline packaging and integrity check, not publisher authentication: ad-hoc signing does not establish production trust. No runtime catalog validation, guest installation, or attachment is provided by this step; see [ADR-0032](../../docs/decisions/ADR-0032-tools-media-session.md).

A full release packaging smoke with fixture payloads passed outside the sandbox, including the serial Cargo and Swift builds and ad-hoc seal verification. An earlier sandbox run failed at `dsymutil`; these checks do not establish production trust or guest behavior.
