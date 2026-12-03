import AppKit
import Darwin
import Metal
import ODShared
import QuartzCore

private final class GPUWindowCloseDelegate: NSObject, NSWindowDelegate {
    private let lock = NSLock()
    private var callback: (() -> Void)?
    let key = DispatchSemaphore(value: 0)
    let becameKey = DispatchSemaphore(value: 0)
    func set(_ callback: @escaping () -> Void) { lock.lock(); self.callback = callback; lock.unlock() }
    func windowWillClose(_ notification: Notification) { lock.lock(); let call = callback; lock.unlock(); call?() }
    func windowDidBecomeKey(_ notification: Notification) { becameKey.signal() }
}
private final class GPUOffscreenBridge {
    private let lock = NSLock()
    private weak var receiver: IOSurfaceGPUFrameReceiver?
    func set(_ receiver: IOSurfaceGPUFrameReceiver) { lock.lock(); self.receiver = receiver; lock.unlock() }
    func allow() -> Bool { lock.lock(); let receiver = receiver; lock.unlock(); receiver?.allowOffscreenRelease(); return receiver != nil }
}

/// AppKit event-loop fixture, enabled only by the private C3 smoke flag.
enum IOSurfaceGPUSmoke {
    static func windowGateSatisfied(offscreen: Bool, visible: Bool, key: Bool, appActive: Bool,
                                    foregroundPID: Int32, processID: Int32) -> Bool {
        offscreen || IOSurfaceGPUFrameReceiver.activeWindowGate(visible: visible, key: key, appActive: appActive,
                                                                  foregroundPID: foregroundPID, processID: processID)
    }

    static func run(imagePath: String, manual: Bool = false, offscreen: Bool = false, hold: Bool = false) -> Never {
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 640, height: 480),
                              styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        window.title = "S10-17 C3 GPU probe"
        let closeDelegate = GPUWindowCloseDelegate(); window.delegate = closeDelegate
        let view = NSView(frame: NSRect(x: 0, y: 0, width: 640, height: 480))
        let layer = CAMetalLayer(); layer.device = MTLCreateSystemDefaultDevice(); layer.pixelFormat = .bgra8Unorm
        layer.framebufferOnly = true; layer.drawableSize = CGSize(width: 640, height: 480)
        view.wantsLayer = true; view.layer = layer; window.contentView = view
        let clickMonitor = NSEvent.addLocalMonitorForEvents(matching: .leftMouseDown) { event in
            if manual && event.window === window { closeDelegate.key.signal() }
            return event
        }
        if !offscreen { window.makeKeyAndOrderFront(nil); app.activate(ignoringOtherApps: true) }
        fputs("C3 WINDOW READY id=\(window.windowNumber) pid=\(getpid()) visible=\(window.isVisible) key=\(window.isKeyWindow) guest=NOT_STARTED\n", stderr); fflush(stderr)
        if !offscreen {
            DispatchQueue.main.async {
                window.makeKeyAndOrderFront(nil)
                NSRunningApplication.current.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])
            }
        }
        DispatchQueue.global().async {
            if !offscreen && closeDelegate.becameKey.wait(timeout: .now() + 5) != .success {
                fputs("C3 WINDOW ACTIVE KEY GATE FAIL\n", stderr); exit(1)
            }
            let activeKeyWindow = DispatchQueue.main.sync {
                Self.windowGateSatisfied(offscreen: offscreen, visible: window.isVisible, key: window.isKeyWindow,
                    appActive: app.isActive,
                    foregroundPID: NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1,
                    processID: getpid())
            }
            guard activeKeyWindow else { fputs("C3 WINDOW ACTIVE KEY GATE FAIL\n", stderr); exit(1) }
            if manual {
                fputs("C3 WAIT CLICK WINDOW: S10-17 C3 GPU probe\n", stderr); fflush(stderr)
                guard closeDelegate.key.wait(timeout: .now() + 300) == .success else {
                    fputs("C3 WINDOW WAIT TIMEOUT\n", stderr); exit(1)
                }
            }
            let helper = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/od-vmhost").path
            do {
                let process = Process(); let output = Pipe()
                let sockets = try VMHostLaunch.makeIOSurfaceBootstrapSocketPair()
                let parent = FileHandle(fileDescriptor: sockets.parent, closeOnDealloc: true)
                let child = FileHandle(fileDescriptor: sockets.child, closeOnDealloc: true)
                let bridge = GPUOffscreenBridge()
                let lease = try IOSurfaceBrokerLease(vmhost: helper, gpuFactory: { run, epoch, remote, failed in
                    let receiver = IOSurfaceGPUFrameReceiver(run: run, epoch: epoch, helper: remote, layer: layer,
                        offscreen: offscreen, offscreenHold: hold, offscreenComplete: {
                            var byte: UInt8 = 0x47
                            if write(parent.fileDescriptor, &byte, 1) != 1 { failed() }
                        }, fail: failed)
                    closeDelegate.set { [weak receiver] in receiver?.windowClosed() }
                    bridge.set(receiver)
                    return receiver
                })
                defer { try? parent.close(); try? child.close(); _ = lease.close() }
                process.executableURL = URL(fileURLWithPath: helper)
                process.arguments = [offscreen ? "--iosurface-gpu-offscreen-fixture" : "--iosurface-gpu-fixture", imagePath]
                process.standardInput = child; process.standardOutput = output
                let done = DispatchSemaphore(value: 0); process.terminationHandler = { _ in done.signal() }
                try process.run(); try child.close(); try output.fileHandleForWriting.close()
                defer { if process.isRunning { _ = kill(process.processIdentifier, SIGKILL); _ = done.wait(timeout: .now() + 2) } }
                let pid = process.processIdentifier
                guard lease.register(vmhostPID: pid), var record = lease.bootstrapRecord() else { throw POSIXError(.EIO) }
                fputs("C3 SERVICE \(lease.service) HELPER=\(pid)\n", stderr)
                let sent = record.send(to: parent.fileDescriptor); record.clearCapability()
                if offscreen && sent {
                    let controlFD = sockets.parent
                    DispatchQueue.global().async {
                        var waiter = pollfd(fd: controlFD, events: Int16(POLLIN), revents: 0)
                        var checked: UInt8 = 0
                        guard poll(&waiter, 1, 180_000) > 0, read(controlFD, &checked, 1) == 1,
                              checked == 0x42, bridge.allow() else { return }
                    }
                }
                guard sent, done.wait(timeout: .now() + 180) == .success,
                      process.terminationStatus == 0 else { throw POSIXError(.EIO) }
                let data = output.fileHandleForReading.readDataToEndOfFile()
                let expected = offscreen ? "C3 OWNER OFFSCREEN=3 PRESENTED=0 DRAIN CLOSE PASS" : "C3 OWNER COMPLETE PRESENTED=3 DRAIN CLOSE PASS"
                guard let text = String(data: data, encoding: .utf8), text.contains(expected),
                      lease.close() else { throw POSIXError(.EIO) }
                fputs("\(text)C3 HELPER=\(pid) EXIT0 REAP BOOTOUT PASS\n", stderr); exit(0)
            } catch { fputs("C3 SMOKE FAIL \(error)\n", stderr); exit(1) }
        }
        app.run()
        if let clickMonitor { NSEvent.removeMonitor(clickMonitor) }
        exit(1)
    }
}
