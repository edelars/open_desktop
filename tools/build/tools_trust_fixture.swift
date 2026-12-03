import Foundation

@main
struct ToolsTrustFixture {
    static func main() {
        let wrongHelper = CommandLine.arguments.contains("wrong-helper")
        let wrongApp = CommandLine.arguments.contains("wrong-app")
        let helperID = wrongHelper ? "wrong.helper" : "org.opendesktop.fixture.helper"
        let appID = wrongApp ? "wrong.app" : "org.opendesktop.fixture.app"
        do {
            let value = try ToolsBundleVerifier.verify(
                release: CommandLine.arguments.contains("wrong-release") ? "2.0" :
                    (CommandLine.arguments.contains("missing-release") ? "3.0" : "1.0"),
                helperRequirement: "identifier \"\(helperID)\"",
                appRequirement: CommandLine.arguments.contains("no-static") ? nil : "identifier \"\(appID)\"")
            print("verified \(value.catalog.release)")
        } catch {
            fputs("rejected: \(error)\n", stderr)
            exit(1)
        }
    }
}
