// swift-tools-version: 5.9
// Swift Package of the macOS products (S11-05a, docs/decisions/ADR-0006-desktop-app-shell.md). Vendored dependencies are declared below.
//
// Build from this directory: `swift build` / `swift build -c release` / `swift test`. `od-vmhost` links the Rust
// staticlib: build it first from the repository root (`cargo build -p od-host --offline` for debug, add `--release` for
// release). The path below is `target/<profile>/libod_host.a` of the repository root; nothing else links it.
import PackageDescription
import Foundation

// The directory of this manifest is `apps/`; the Cargo `target/` directory is in its parent.
let repositoryRoot = Context.packageDirectory + "/.."
let fixtureLibrary = ProcessInfo.processInfo.environment["OD_S11_27_FIXTURE_LIBRARY"]
let graphicsLabLibrary = ProcessInfo.processInfo.environment["OD_GRAPHICS_LAB_LIBRARY"]
precondition(fixtureLibrary == nil || graphicsLabLibrary == nil, "select one VMHost fixture library")
if let graphicsLabLibrary {
    precondition(FileManager.default.fileExists(atPath: graphicsLabLibrary), "OD_GRAPHICS_LAB_LIBRARY must name an existing static library")
}
let selectedHostLibrary = graphicsLabLibrary ?? fixtureLibrary
let hostLibrary = { (profile: String) in selectedHostLibrary ?? (repositoryRoot + "/target/" + profile + "/libod_host.a") }
let fixtureSwiftSettings: [SwiftSetting] = fixtureLibrary == nil ? [] : [.define("S11_27_STOP_FIXTURE")]
let graphicsLabSwiftSettings: [SwiftSetting] = graphicsLabLibrary == nil ? [] : [.define("OD_GRAPHICS_LAB")]
let graphicsLabLinkerSettings: [LinkerSetting] = graphicsLabLibrary == nil ? [] : [.linkedFramework("Metal")]

let package = Package(
    name: "OpenDesktop",
    defaultLocalization: "en",
    // S11-05b: 14.0 is the oldest macOS the project verified (docs/testing/STAND.md, M1 Pro, macOS 14.6.1) and the
    // `LSMinimumSystemVersion` of `macos/Resources/Info.plist`. Without this line SwiftPM builds for 12.0 (checked on an empty package with `vtool`).
    platforms: [.macOS(.v14)],
    products: [
        .executable(name: "OpenDesktop", targets: ["OpenDesktop"]),
        .executable(name: "od-vmhost", targets: ["od-vmhost"]),
        .executable(name: "odctl", targets: ["odctl"]),
        .executable(name: "open-desktop-display-viewer", targets: ["open-desktop-display-viewer"]),
        .executable(name: "open-desktop-launcher-smoke", targets: ["open-desktop-launcher-smoke"]),
    ],
    targets: [
        // Atomic C shim of the frame transport (FRAME_TRANSPORT_V1.md 5.3). Only this header; no engine ABI.
        .target(name: "ODAtomics", path: "macos/Sources/ODAtomics", publicHeadersPath: "include"),
        // Vendored Unicode 17 normalization/case-folding primitives; only ODShared consumes this leaf target.
        .target(
            name: "ODUtf8proc",
            path: "macos/Sources/ODUtf8proc",
            exclude: ["utf8proc_data.c"],
            sources: ["utf8proc.c"],
            resources: [.copy("LICENSE.md")],
            publicHeadersPath: "include"
        ),
        // Only include/open_desktop/host_abi.h (ABI version and fragment length constants) for the launcher smoke.
        .target(name: "ODHostConstants", path: "macos/Sources/ODHostConstants", publicHeadersPath: "include"),
        // C ABI of the engine (include/open_desktop/*.h) and the VMHost helpers. Used by `od-vmhost` and its tests only;
        // it declares symbols, it does not link `libod_host.a`.
        .target(name: "ODHostABI", dependencies: ["ODAtomics"], path: "vmhost/Sources/ODHostABI", publicHeadersPath: "include"),
        // Code shared by the application, the CLI and VMHost. No FrameTransport, no libod_host.a.
        .target(
            name: "ODLocalization",
            path: "macos",
            exclude: [
                "Configuration", "Tests", "README.md", "Sources/App", "Sources/Shared", "Sources/ODAtomics", "Sources/ODHostConstants", "Sources/ODUtf8proc",
                "Sources/DisplayWindow.swift", "Sources/MetalPresenter.swift", "Sources/InputChannel.swift", "Sources/GPUFrameProbe.swift",
                "Sources/display_viewer_main.swift", "Sources/launcher.swift", "Resources/Info.plist", "Resources/OpenDesktop.icns",
            ],
            sources: ["Sources/Localization/AppLocalization.swift"],
            resources: [.process("Resources/en.lproj"), .process("Resources/es.lproj"), .process("Resources/ru.lproj"), .copy("Resources/assets")]
        ),
        .target(name: "ODShared", dependencies: ["ODAtomics", "ODUtf8proc"], path: "macos/Sources/Shared"),
        // The only target that links the Rust engine.
        .executableTarget(
            name: "od-vmhost",
            dependencies: ["ODShared", "ODAtomics", "ODHostABI"],
            path: "vmhost/Sources",
            exclude: ["ODHostABI", ".gitkeep"],
            sources: [
                "ToolsCatalog.swift", "ToolsBundleVerifier.swift", "PreparedToolsMediaOwner.swift", "InputChannel.swift", "InputOwnerSmoke.swift", "FirmwareMachineOwner.swift", "FrameTransport.swift", "DisplayFrameBenchmark.swift", "DisplayFaultHook.swift", "BundleLock.swift", "Lifecycle.swift", "LifecycleWindows.swift", "LinuxDirectRunner.swift", "InputEventEncoderV1.swift", "ExecutorChannels.swift", "HelperProcess.swift", "WindowsMachineRunner.swift", "ProfileRouter.swift", "AgentProtocol.swift", "AgentService.swift", "FileDropSource.swift", "IOSurfaceBroker.swift", "IOSurfaceRevocationFixture.swift", "IOSurfaceTransferFixture.swift", "IOSurfaceFrameProducer.swift", "IOSurfaceFrameFixture.swift", "IOSurfaceGPUFixture.swift", "ControlV2Host.swift", "ControlV3Stream.swift", "ControlV3Host.swift", "VMHostMain.swift", "GraphicsLabCLI.swift",
            ],
            swiftSettings: fixtureSwiftSettings + graphicsLabSwiftSettings,
            linkerSettings: [
                .unsafeFlags([hostLibrary("debug")], .when(configuration: .debug)),
                .unsafeFlags([hostLibrary("release")], .when(configuration: .release)),
                .linkedLibrary("dl"), .linkedLibrary("pthread"), .linkedLibrary("m"),
                .linkedFramework("Security"), .linkedFramework("SystemConfiguration"),
                .linkedFramework("CoreFoundation"), .linkedFramework("CoreServices"), .linkedFramework("Foundation"),
                // libod_host.a (audio_output, S11-41) uses AudioToolbox; a staticlib does not pass its frameworks on (ISSUE-651).
                .linkedFramework("AudioToolbox"),
            ] + graphicsLabLinkerSettings
        ),
        // The command line tool (S11-13, ADR-0006 (в), (г)). Control v2 client, catalog and error catalog of `ODShared`; no AppKit, no engine,
        // no libod_host.a (it starts `od-vmhost` from its own directory or from `--vmhost`).
        .executableTarget(
            name: "odctl",
            dependencies: ["ODShared"],
            path: "cli/Sources/odctl"
        ),
        // The application (S11-05b). SwiftUI window; finds VMHost inside its bundle; no engine, no libod_host.a.
        .executableTarget(
            name: "OpenDesktop",
            dependencies: ["ODShared", "ODDisplay", "ODLocalization"],
            path: "macos/Sources/App",
            linkerSettings: [.linkedFramework("DiskArbitration"), .linkedFramework("IOKit")]
        ),
        // S11-10: AppKit/Metal display window, Metal presenter and the input channel, shared by the application and the smoke viewer.
        // The files stay in `macos/Sources` next to the viewer (no move); what the other targets use is `package` access.
        .target(
            name: "ODDisplay",
            dependencies: ["ODShared", "ODLocalization"],
            path: "macos/Sources",
            exclude: ["Shared", "App", "Localization", "ODAtomics", "ODHostConstants", "ODUtf8proc", "launcher.swift", "display_viewer_main.swift", ".gitkeep"],
            sources: ["DisplayWindow.swift", "MetalPresenter.swift", "InputChannel.swift", "GPUFrameProbe.swift"],
            swiftSettings: graphicsLabSwiftSettings,
            linkerSettings: [.linkedFramework("AppKit"), .linkedFramework("Metal"), .linkedFramework("QuartzCore")]
        ),
        // Smoke programs of stage 10 (windows with Metal; spawn of VMHost). They link no Rust code.
        .executableTarget(
            name: "open-desktop-display-viewer",
            dependencies: ["ODShared", "ODDisplay"],
            path: "macos/Sources",
            exclude: ["Shared", "App", "Localization", "ODAtomics", "ODHostConstants", "ODUtf8proc", "launcher.swift", "DisplayWindow.swift", "MetalPresenter.swift", "InputChannel.swift", "GPUFrameProbe.swift", ".gitkeep"],
            sources: ["display_viewer_main.swift"],
            swiftSettings: graphicsLabSwiftSettings,
            linkerSettings: [.linkedFramework("AppKit"), .linkedFramework("Metal"), .linkedFramework("QuartzCore")]
        ),
        .executableTarget(
            name: "open-desktop-launcher-smoke",
            dependencies: ["ODShared", "ODHostConstants"],
            path: "macos/Sources",
            exclude: [
                "Shared", "App", "Localization", "ODAtomics", "ODHostConstants", "ODUtf8proc", "DisplayWindow.swift", "MetalPresenter.swift", "InputChannel.swift", "GPUFrameProbe.swift",
                "display_viewer_main.swift", ".gitkeep",
            ],
            sources: ["launcher.swift"]
        ),
        // Tests (XCTest). The former executables with `@main` are test cases now.
        .testTarget(
            name: "OpenDesktopMacTests",
            dependencies: ["ODShared", "ODDisplay", "ODLocalization", "open-desktop-display-viewer", "OpenDesktop"],
            path: "macos/Tests",
            swiftSettings: graphicsLabSwiftSettings
        ),
        .testTarget(
            name: "OpenDesktopVMHostTests",
            dependencies: ["ODShared", "ODAtomics", "ODHostABI", "od-vmhost"],
            path: "vmhost/Tests",
            swiftSettings: fixtureSwiftSettings
        ),
    ]
)
