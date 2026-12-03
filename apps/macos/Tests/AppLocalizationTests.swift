import Foundation
import ODLocalization
import ODShared
import XCTest
@testable import OpenDesktop

final class AppLocalizationXCTests: XCTestCase {
    private var allErrorEntries: [ErrorEntry] {
        var entries = [ErrorCatalog.unknown]
        entries += ControlV2ErrorCode.allCases.map { ErrorCatalog.entry(for: $0) }
        entries += ControlV2AckCode.allCases.map { ErrorCatalog.entry(for: $0) }
        entries += ControlClientExit.Disposition.allCases.map { ErrorCatalog.entry(for: $0) }
        entries += ClientIssue.allCases.map { ErrorCatalog.entry(for: $0) }
        entries += LibraryIssue.allCases.map { ErrorCatalog.entry(for: $0) }
        entries += HostConditionIssue.allCases.map { ErrorCatalog.entry(for: $0) }
        return entries
    }

    private var sourceResources: URL {
        URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .appendingPathComponent("../Resources")
            .standardizedFileURL
    }

    private func strings(for language: AppLanguage) throws -> [String: String] {
        let url = sourceResources.appendingPathComponent("\(language.rawValue).lproj/Localizable.strings")
        let data = try Data(contentsOf: url)
        let plist = try PropertyListSerialization.propertyList(from: data, options: [], format: nil)
        return try XCTUnwrap(plist as? [String: String], "\(url.path) must be a strings dictionary")
    }

    func testSupportedPrimaryLanguageSelectsItsBaseLanguage() {
        XCTAssertEqual(AppLocalization.language(forPreferredLanguages: ["en-US"]), .english)
        XCTAssertEqual(AppLocalization.language(forPreferredLanguages: ["es-419"]), .spanish)
        XCTAssertEqual(AppLocalization.language(forPreferredLanguages: ["ru-RU"]), .russian)
        XCTAssertEqual(AppLocalization.language(forPreferredLanguages: ["ES_mx"]), .spanish)
        XCTAssertEqual(AppLocalization.language(forPreferredLanguages: ["RU"]), .russian)
    }

    func testOnlyThePrimaryPreferredLanguageIsConsidered() {
        XCTAssertEqual(AppLocalization.language(forPreferredLanguages: ["fr-CA", "es-ES"]), .english)
        XCTAssertEqual(AppLocalization.language(forPreferredLanguages: ["es-419", "en-US"]), .spanish)
        XCTAssertEqual(AppLocalization.language(forPreferredLanguages: ["ru", "es"]), .russian)
    }

    func testEmptyAndUnsupportedPreferencesFallBackToEnglish() {
        XCTAssertEqual(AppLocalization.language(forPreferredLanguages: []), .english)
        XCTAssertEqual(AppLocalization.language(forPreferredLanguages: ["fr-CA"]), .english)
        XCTAssertEqual(AppLocalization.language(forPreferredLanguages: ["zh-Hans", "ru-RU"]), .english)
    }

    func testCurrentLanguageAndLocaleFollowMacOSPreferredLanguages() {
        XCTAssertEqual(
            AppLocalization.currentLanguage,
            AppLocalization.language(forPreferredLanguages: Locale.preferredLanguages)
        )
        XCTAssertEqual(AppLocalization.locale.identifier, AppLocalization.currentLanguage.rawValue)
    }

    func testMissingTranslationUsesTheProvidedEnglishFallback() {
        XCTAssertEqual(
            AppLocalization.string("test.missing.translation", defaultValue: "English fallback", language: .spanish),
            "English fallback"
        )
    }

    func testLocalizationCatalogsHaveMatchingKeysAndNonemptyValues() throws {
        let catalogs = try Dictionary(uniqueKeysWithValues: AppLanguage.allCases.map { ($0, try strings(for: $0)) })
        let englishKeys = Set(try XCTUnwrap(catalogs[.english]).keys)
        XCTAssertFalse(englishKeys.isEmpty)
        for language in AppLanguage.allCases {
            let catalog = try XCTUnwrap(catalogs[language])
            XCTAssertEqual(Set(catalog.keys), englishKeys, "\(language.rawValue).lproj must match the English key set")
            for (key, value) in catalog {
                XCTAssertFalse(value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, "\(language.rawValue): \(key)")
                let c1Control = value.unicodeScalars.first { (0x80...0x9F).contains($0.value) }
                XCTAssertNil(c1Control, "\(language.rawValue): \(key) contains a C1 control character (possible mojibake)")
            }
        }
    }

    func testSwiftPackageBundleLoadsEveryCatalogValue() throws {
        for language in AppLanguage.allCases {
            for (key, value) in try strings(for: language) {
                XCTAssertEqual(
                    AppLocalization.string(key, defaultValue: "missing: \(key)", language: language),
                    value,
                    "\(language.rawValue): \(key)"
                )
            }
        }
    }

    func testEveryErrorCatalogFieldHasAValueInAllThreeLanguages() {
        for entry in allErrorEntries {
            for language in AppLanguage.allCases {
                for key in [entry.titleKey, entry.explanationKey, entry.actionKey] {
                    let sentinel = "MISSING:\(key)"
                    let localized = AppLocalization.string(key, defaultValue: sentinel, language: language)
                    XCTAssertNotEqual(localized, sentinel, "\(language.rawValue): missing \(key)")
                    XCTAssertFalse(localized.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, "\(language.rawValue): empty \(key)")
                }
            }
        }
    }

    func testInterpolationPlaceholdersStayInParityAcrossCatalogs() throws {
        let catalogs = try Dictionary(uniqueKeysWithValues: AppLanguage.allCases.map { ($0, try strings(for: $0)) })
        let formatPattern = try NSRegularExpression(pattern: #"%(?:(\d+)\$)?[-+#0 ]*(?:\d+)?(?:\.\d+)?(llu|lld|ld|@|d|i|u|f)"#)
        let interpolationPattern = try NSRegularExpression(pattern: #"\\\([^)]*\)"#)
        func placeholderSignature(_ value: String) -> [String] {
            let range = NSRange(value.startIndex..., in: value)
            let formatMatches = formatPattern.matches(in: value, range: range)
            var nextImplicitArgument = 1
            let formatPlaceholders = formatMatches.compactMap { match -> String? in
                guard let typeRange = Range(match.range(at: 2), in: value) else { return nil }
                let matchRange = Range(match.range(at: 1), in: value)
                let argument: Int
                if let matchRange, let explicitArgument = Int(value[matchRange]) {
                    argument = explicitArgument
                } else {
                    argument = nextImplicitArgument
                    nextImplicitArgument += 1
                }
                return "printf:\(argument):\(value[typeRange])"
            }
            let interpolations: [String] = interpolationPattern.matches(in: value, range: range).compactMap { match -> String? in
                guard let matchRange = Range(match.range, in: value) else { return nil }
                return "swift:\(value[matchRange])"
            }
            return (formatPlaceholders + interpolations).sorted()
        }
        let english = try XCTUnwrap(catalogs[.english])
        for (key, value) in english {
            let expected = placeholderSignature(value)
            for language in AppLanguage.allCases.dropFirst() {
                let localized = try XCTUnwrap(catalogs[language]?[key])
                XCTAssertEqual(placeholderSignature(localized), expected, "\(language.rawValue): interpolation placeholders for \(key)")
            }
        }
    }

    func testLocalizedFormatInterpolatesArgumentsForEachLanguage() {
        XCTAssertEqual(
            AppLocalization.format("wizard.step", defaultValue: "Step %d of %d: %@", language: .english, arguments: [2, 5, "Test"]),
            "Step 2 of 5: Test"
        )
        XCTAssertEqual(
            AppLocalization.format("wizard.step", defaultValue: "Step %d of %d: %@", language: .spanish, arguments: [2, 5, "Prueba"]),
            "Paso 2 de 5: Prueba"
        )
        XCTAssertEqual(
            AppLocalization.format("wizard.step", defaultValue: "Step %d of %d: %@", language: .russian, arguments: [2, 5, "Тест"]),
            "Шаг 2 из 5: Тест"
        )
        XCTAssertEqual(
            AppLocalization.format("test.missing.positional", defaultValue: "%2$@ — %1$d", language: .english, arguments: [5, "Units"]),
            "Units — 5"
        )
    }

    func testErrorPresentationLocalizesScreenTextAndLeavesCatalogDefaultsAlone() {
        let entry = ErrorCatalog.entry(for: ControlV2ErrorCode.busy)
        let originalEntry = entry
        let details = "Code: busy"
        let english = ErrorPresentation(entry: entry, details: details, language: .english)
        let spanish = ErrorPresentation(entry: entry, details: details, language: .spanish)
        let russian = ErrorPresentation(entry: entry, details: details, language: .russian)

        XCTAssertEqual(english.title, AppLocalization.string(entry.titleKey, defaultValue: entry.title, language: .english))
        XCTAssertEqual(spanish.title, AppLocalization.string(entry.titleKey, defaultValue: entry.title, language: .spanish))
        XCTAssertEqual(russian.title, entry.title)
        XCTAssertNotEqual(english.title, entry.title)
        XCTAssertNotEqual(spanish.title, entry.title)
        XCTAssertTrue(english.message.contains(english.explanation))
        XCTAssertTrue(english.message.contains(english.action))
        XCTAssertEqual(spanish.message, spanish.explanation + " " + spanish.action)
        XCTAssertEqual(english.details, details)
        XCTAssertEqual(spanish.details, details)
        XCTAssertEqual(entry, originalEntry, "the shared catalog defaults remain available to non-UI consumers such as odctl")
    }

    func testErrorDetailsLocalizeLabelsAndPreserveTechnicalValues() throws {
        let report = ControlV2ErrorReport(
            code: .invalidName,
            failedKind: 5,
            state: 1,
            aux0: 4_294_967_296,
            aux1: .max,
            detail: "disk root.raw"
        )
        let presentation = ErrorPresentation.control(report, context: ErrorContext(requestID: 7))
        let details = try XCTUnwrap(presentation.details)
        let expectedState = AppLocalization.format(
            "details.process_state", defaultValue: "Process state at error: %@", arguments: [String(report.state)]
        )
        let expectedNumbers = AppLocalization.format(
            "details.error_numbers", defaultValue: "Error numbers: %@, %@",
            arguments: [String(report.aux0), String(report.aux1)]
        )
        let expectedMessage = AppLocalization.format(
            "details.process_message", defaultValue: "Process message: %@", arguments: ["disk root.raw"]
        )
        XCTAssertTrue(details.contains(expectedState), details)
        XCTAssertTrue(details.contains(expectedNumbers), details)
        XCTAssertTrue(details.contains("4_294_967_296") || details.contains("4294967296"), details)
        XCTAssertTrue(details.contains("18446744073709551615"), details)
        XCTAssertTrue(details.contains(expectedMessage), details)
        XCTAssertTrue(details.contains("7"), details)
    }
}
