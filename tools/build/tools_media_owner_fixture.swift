import Dispatch
import Foundation

private let entered = DispatchSemaphore(value: 0)
private let resume = DispatchSemaphore(value: 0)
private var pause = false
private var useProduction = false
func fixturePauseOwner() {
    if pause { entered.signal(); resume.wait() }
}
func fixtureCandidate() throws -> AuthenticatedToolsCatalog {
    if useProduction { return try ToolsCatalogTrust.production() }
    return try ToolsBundleVerifier.verify(helperRequirement: "identifier \"org.opendesktop.fixture.helper\"", appRequirement: nil)
}
private func wait(_ semaphore: DispatchSemaphore) {
    precondition(semaphore.wait(timeout: .now() + 10) == .success)
}
@main struct OwnerFixture {
    static func main() throws {
        let owner = PreparedToolsMediaOwner()
        let done = DispatchSemaphore(value: 0)
        useProduction = true
        try owner.prepare { result in
            guard case .failure(ToolsCatalog.Failure.trustUnavailable) = result else { fatalError("production trust") }
            done.signal()
        }
        wait(done)
        useProduction = false
        pause = true
        try owner.prepare { result in
            guard case .failure(PreparedToolsMediaOwner.Failure.cancelled) = result else { fatalError("cancel") }
            done.signal()
        }
        wait(entered)
        owner.cancel()
        do { try owner.prepare { _ in }; fatalError("cancelled preparation must remain busy") }
        catch PreparedToolsMediaOwner.Failure.busy {}
        resume.signal(); wait(done)
        pause = false
        try owner.prepare { result in try! result.get(); done.signal() }
        wait(done)
        owner.releaseReady()
        try owner.prepare { result in try! result.get(); done.signal() }
        wait(done)
        owner.releaseReady()
        try owner.prepare { result in
            try! result.get()
            owner.releaseReady()
            try! owner.prepare { result in
                try! result.get()
                owner.close()
                done.signal()
            }
        }
        wait(done)
        owner.close()
        do { try owner.prepare { _ in }; fatalError("closed owner") }
        catch PreparedToolsMediaOwner.Failure.closed {}
        let late = PreparedToolsMediaOwner()
        pause = true
        try late.prepare { _ in fatalError("closed owner published") }
        wait(entered)
        late.close()
        resume.signal()
        // A fresh owner can acquire the real ABI slot once the late handle is released.
        pause = false
        let fresh = PreparedToolsMediaOwner()
        var acquired = false
        for _ in 0..<20 {
            try fresh.prepare { result in
                if case .success = result { acquired = true }
                done.signal()
            }
            wait(done)
            if acquired { break }
            usleep(1000)
        }
        precondition(acquired, "late handle was not released")
        fresh.releaseReady()
        fresh.close()
        let deliveryOwner = PreparedToolsMediaOwner()
        let deliveryEntered = DispatchSemaphore(value: 0)
        let finishDelivery = DispatchSemaphore(value: 0)
        let closeReturned = DispatchSemaphore(value: 0)
        let closeStarted = DispatchSemaphore(value: 0)
        try deliveryOwner.prepare { result in
            try! result.get()
            deliveryEntered.signal()
            finishDelivery.wait()
        }
        wait(deliveryEntered)
        DispatchQueue.global().async {
            closeStarted.signal()
            deliveryOwner.close()
            closeReturned.signal()
        }
        wait(closeStarted)
        precondition(closeReturned.wait(timeout: .now() + .milliseconds(200)) == .timedOut,
                     "close returned during completion")
        finishDelivery.signal()
        wait(closeReturned)
        print("PASS: production trust, cancellation, close, release and restart")
    }
}
