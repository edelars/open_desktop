import Dispatch
import Foundation

private let entered = DispatchSemaphore(value: 0)
private let resume = DispatchSemaphore(value: 0)
private var pause = false
private var useProduction = false
private var forceRelease: String?

func fixtureCandidate(release: String) throws -> AuthenticatedToolsCatalog {
    if useProduction { return try ToolsCatalogTrust.production(release: release) }
    if pause { entered.signal(); resume.wait() }
    return try ToolsBundleVerifier.verify(release: forceRelease ?? release,
        helperRequirement: "identifier \"org.opendesktop.fixture.helper\"", appRequirement: nil)
}

@main struct OwnerFixture {
    static func main() throws {
        let owner = PreparedToolsMediaOwner()
        useProduction = true
        try owner.prepare(release: "1.0")
        guard case .failure(ToolsCatalog.Failure.trustUnavailable)? = owner.wait() else { fatalError("production trust") }
        useProduction = false
        forceRelease = "1.0"
        try owner.prepare(release: "2.0")
        guard case .failure(PreparedToolsMediaOwner.Failure.releaseUnavailable)? = owner.wait() else { fatalError("selector mismatch") }
        forceRelease = nil
        pause = true
        try owner.prepare(release: "1.0")
        precondition(entered.wait(timeout: .now() + 10) == .success)
        do { try owner.prepare(release: "1.0"); fatalError("capture must remain busy") }
        catch PreparedToolsMediaOwner.Failure.busy {}
        resume.signal()
        let handle = try owner.wait()!.get()
        PreparedToolsMediaOwner.release(handle)
        pause = false
        try owner.prepare(release: "1.0")
        let next = try owner.wait()!.get()
        PreparedToolsMediaOwner.release(next)
        print("PASS: production trust, exact selector, busy, release and restart")
    }
}
