import AppKit
import Darwin
import Foundation
import ODDisplay
import ODShared

/// Explicit opt-in native AppKit integration probe, using the product controller and window.
enum NativeConInSmoke {
    private final class Profile16Session: MachineSession {
        let base: ControlClientV2
        init(_ base: ControlClientV2) { self.base = base }
        func requestConfigure(_ configure: ControlV2Configure, completion: @escaping ControlClientV2.Completion) {
            var config = configure
            config.machineProfile = ControlV2Configure.stage10FirmwareOwnerTestProfile
            config.displayScreens = 1
            base.configure(config, completion: completion)
        }
        func requestStart(completion: @escaping ControlClientV2.Completion) { base.start(completion: completion) }
        func requestPause(reason: ControlV2Reason, completion: @escaping ControlClientV2.Completion) { base.pause(reason: reason, completion: completion) }
        func requestResume(reason: ControlV2Reason, completion: @escaping ControlClientV2.Completion) { base.resume(reason: reason, completion: completion) }
        func requestStop(completion: @escaping ControlClientV2.Completion) { base.stop(completion: completion) }
        func requestQuery(completion: @escaping ControlClientV2.Completion) { base.query(completion: completion) }
        func terminateSession() { base.terminate() }
        func takeDisplaySocket() -> Int32? { base.takeDisplaySocket() }
        func takeInputSocket() -> Int32? { base.takeInputSocket() }
        var processID: pid_t? { base.processID }
    }

    private struct Failure: Error, CustomStringConvertible { let description: String }
    private static func require(_ condition: @autoclosure () -> Bool, _ message: String) throws {
        if !condition() { throw Failure(description: message) }
    }
    private static func wait(_ name: String, seconds: TimeInterval = 90, _ condition: () -> Bool) throws {
        let deadline = Date().addingTimeInterval(seconds)
        while !DispatchQueue.main.sync(execute: condition) && Date() < deadline { Thread.sleep(forTimeInterval: 0.02) }
        try require(DispatchQueue.main.sync(execute: condition), "timeout: \(name)")
    }
    private static func sendKey(_ kind: NSEvent.EventType, window: NSWindow) throws {
        guard let event = NSEvent.keyEvent(with: kind, location: .zero, modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
            context: nil, characters: "a", charactersIgnoringModifiers: "a", isARepeat: false, keyCode: 0) else {
            throw Failure(description: "could not create key event")
        }
        NSApp.sendEvent(event)
    }

    static func run(bundlePath: String, wrapperPath: String, logPath: String) {
        var machine: MachineController?
        var center: MachineWindowCenter?
        do {
            let bundle = URL(fileURLWithPath: bundlePath, isDirectory: true)
            try BundleConfigStore.write(BundleConfig(name: "Native ConIn smoke"), bundle: bundle, mode: .create)
            let launcher: MachineLauncher = { launch, handler in
                Profile16Session(try ControlClientV2.launch(launch, deliveryQueue: .main, eventHandler: handler))
            }
            let vmhost = VMHostLocation(url: URL(fileURLWithPath: wrapperPath), source: .argument, isExecutable: true)
            let (host, controller): (MachineWindowCenter, MachineController) = DispatchQueue.main.sync {
                let host = MachineWindowCenter()
                let controller = MachineController(entry: CatalogEntry(bundleURL: bundle),
                    status: .config(BundleConfigCodec.read(bundle: bundle)), vmhost: vmhost, launcher: launcher)
                controller.windowHost = host
                return (host, controller)
            }
            machine = controller; center = host
            var hashes: [UInt64: String] = [:]
            var observedRuns = Set<UUID>()
            var malformed = false
            DispatchQueue.main.sync { host.acceptedFrameSHAObserverForTesting = { _, runID, screen, frame, digest in
                if screen != 0 || frame.width != 640 || frame.height != 480 || frame.stride != 2560 { malformed = true }
                observedRuns.insert(runID); hashes[frame.generation] = digest
            } }
            DispatchQueue.main.sync { controller.start() }
            try wait("profile16 running") { controller.runState == .running && !controller.requestInFlight }
            try wait("READY generation 2") { hashes[2] != nil }
            guard let window = DispatchQueue.main.sync(execute: { host.window(for: controller) }) else { throw Failure(description: "machine window missing") }
            try wait("input channel ready") { window.display.inputPhase == .ready(guestDelivery: false) }
            try require(DispatchQueue.main.sync { !malformed && hashes[2] == "5fb54a52d1ff462760e082c3affd1c70184d14b36c32b805cf531bba28347279" }, "READY frame SHA-256/metadata")
            DispatchQueue.main.sync {
                let policy = NSApp.setActivationPolicy(.regular)
                fputs("S10-16 activation requested policySet=\(policy) current=\(NSApp.activationPolicy().rawValue) active=\(NSApp.isActive)\n", stderr)
                NSApp.activate(ignoringOtherApps: true)
                window.display.window.makeKeyAndOrderFront(nil)
                let native = window.display.window
                fputs("S10-16 ACTIVATION WAIT pid=\(getpid()) window=\(native.windowNumber) visible=\(native.isVisible) activeSpace=\(native.isOnActiveSpace) key=\(native.isKeyWindow) frontmostPID=\(NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1)\n", stderr)
            }
            try wait("app activation", seconds: 180) { NSApp.isActive }
            DispatchQueue.main.sync { window.display.window.makeKeyAndOrderFront(nil) }
            try wait("machine key window", seconds: 5) { window.display.window.isKeyWindow }
            try require(DispatchQueue.main.sync { !window.isCaptured }, "input unexpectedly captured")
            try DispatchQueue.main.sync { try sendKey(.keyDown, window: window.display.window) }
            try DispatchQueue.main.sync { try sendKey(.keyUp, window: window.display.window) }
            Thread.sleep(forTimeInterval: 0.3)
            try require(DispatchQueue.main.sync { hashes[3] == nil }, "uncaptured key reached owner")
            DispatchQueue.main.sync { window.toggleCapture() }
            try require(DispatchQueue.main.sync { window.isCaptured }, "capture failed")
            try DispatchQueue.main.sync { try sendKey(.keyDown, window: window.display.window) }
            try wait("DOWN generation 3") { hashes[3] != nil }
            try require(DispatchQueue.main.sync { hashes[3] == "c496aeb060e1332889e16df0e7374e97ec40b98cb9231342dd96f01b3c3b2e27" }, "DOWN frame SHA-256")
            try DispatchQueue.main.sync { try sendKey(.keyUp, window: window.display.window) }
            try wait("UP generation 4") { hashes[4] != nil }
            try require(DispatchQueue.main.sync { hashes[4] == "ce8d0b31eed3a2a78cc828b265788551a28734e80fc823f96a0ade93d42438a1" }, "UP frame SHA-256")
            try require(DispatchQueue.main.sync { !malformed && observedRuns.count == 1 }, "more than one owner or invalid frame")
            DispatchQueue.main.sync { controller.pause() }
            try wait("pause") { controller.runState == .paused && !controller.requestInFlight }
            DispatchQueue.main.sync { controller.resume() }
            try wait("resume") { controller.runState == .running && !controller.requestInFlight }
            DispatchQueue.main.sync { controller.stop() }
            try wait("STOP and reap") { !controller.hasSession }
            try require(DispatchQueue.main.sync { controller.lastExit?.termination == .exited(0) }, "VMHost exit was not 0")
            try require(DispatchQueue.main.sync { window.isEnded }, "window did not end")
            guard case .closed? = DispatchQueue.main.sync(execute: { window.display.inputPhase }) else { throw Failure(description: "input channel not closed") }
            DispatchQueue.main.sync { window.closeWithoutQuestion() }
            try require(DispatchQueue.main.sync { host.window(for: controller) == nil }, "window was not cleaned up")
            let log = try String(contentsOfFile: logPath, encoding: .utf8)
            let finalHashes = DispatchQueue.main.sync { hashes }
            for (stage, generation, digest) in [("READY", 2, finalHashes[2]!), ("DOWN", 3, finalHashes[3]!), ("UP", 4, finalHashes[4]!)] {
                try require(log.contains("ConIn \(stage) generation=\(generation) epoch=1 sha256=\(digest)"), "missing VMHost \(stage) evidence")
                fputs("S10-16 \(stage) generation=\(generation) sha256=\(digest)\n", stderr)
            }
            try require(log.contains("keyboardUsages=0007/0004:DOWN,0007/0004:UP keyboardUsageOverflow=0"), "incorrect key pair/overflow")
            try require(log.components(separatedBy: "firmware-owner test stopped").count == 2, "owner count not one")
            fputs("S10-16 ACTIVE KEY CAPTURE; UNCAPTURED REJECTED; PAUSE RESUME STOP EXIT0 REAP INPUT WINDOW CLOSED PASS\n", stderr)
            exit(0)
        } catch {
            if let machine, DispatchQueue.main.sync(execute: { machine.hasSession }) {
                DispatchQueue.main.sync { machine.stop() }
                try? wait("failure cleanup", seconds: 5) { !machine.hasSession }
                if DispatchQueue.main.sync(execute: { machine.hasSession }) {
                    DispatchQueue.main.sync { machine.forceTerminate() }
                    do {
                        try wait("forced termination and reap", seconds: 10) { !machine.hasSession }
                    } catch {
                        fputs("S10-16 NATIVE CONIN FAIL: forced cleanup did not complete: \(error)\n", stderr)
                    }
                }
            }
            if let machine { DispatchQueue.main.sync { center?.window(for: machine)?.closeWithoutQuestion() } }
            fputs("S10-16 NATIVE CONIN FAIL: \(error)\n", stderr)
            exit(1)
        }
    }
}
