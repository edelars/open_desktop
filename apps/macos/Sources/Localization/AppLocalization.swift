import Foundation

/// The language used for application-owned text.
public enum AppLanguage: String, CaseIterable, Equatable {
    case english = "en"
    case spanish = "es"
    case russian = "ru"
}

/// Resolves the primary system language and reads the matching application catalog.
public enum AppLocalization {
    /// Resolves only the primary preferred language. An unsupported primary language falls back to English.
    public static func language(forPreferredLanguages preferredLanguages: [String]) -> AppLanguage {
        guard let primary = preferredLanguages.first else { return .english }
        let languageCode = primary
            .replacingOccurrences(of: "_", with: "-")
            .split(separator: "-", omittingEmptySubsequences: true)
            .first
            .map(String.init)?
            .lowercased()
        switch languageCode {
        case "es": return .spanish
        case "ru": return .russian
        default: return .english
        }
    }

    public static var currentLanguage: AppLanguage {
        language(forPreferredLanguages: Locale.preferredLanguages)
    }

    /// Locale injected into SwiftUI so localized text follows the same primary-language policy.
    public static var locale: Locale { Locale(identifier: currentLanguage.rawValue) }

    /// Locates an app resource without retaining a SwiftPM build path. `OpenDesktop.app` installs artwork directly in Contents/Resources;
    /// command-line `swift run` uses the resource bundle generated for ODLocalization.
    public static func resourceURL(named name: String, extension fileExtension: String) -> URL? {
        if Bundle.main.bundleURL.pathExtension == "app" {
            return Bundle.main.url(forResource: name, withExtension: fileExtension, subdirectory: "assets")
        }
        return Bundle.module.url(forResource: name, withExtension: fileExtension, subdirectory: "assets")
    }

    /// Looks up a key in the chosen `.lproj` catalog, falling back to the supplied English value.
    public static func string(_ key: String, defaultValue: String, language: AppLanguage = currentLanguage) -> String {
        let mainBundle = Bundle.main
        // A relocated app must never ask SwiftPM's generated accessor to search the original build directory.
        if mainBundle.bundleURL.pathExtension == "app" {
            if let selected = localizedString(key, in: mainBundle, language: language) { return selected }
            return localizedString(key, in: mainBundle, language: .english) ?? defaultValue
        }
        if let selected = localizedString(key, in: Bundle.module, language: language) { return selected }
        if let english = localizedString(key, in: Bundle.module, language: .english) { return english }
        return defaultValue
    }

    /// Formats a localized template while keeping all user supplied values as runtime arguments.
    public static func format(
        _ key: String,
        defaultValue: String,
        language: AppLanguage = currentLanguage,
        arguments: [CVarArg]
    ) -> String {
        let template = string(key, defaultValue: defaultValue, language: language)
        return String(format: template, locale: Locale(identifier: language.rawValue), arguments: arguments)
    }

    private static func localizedString(_ key: String, in bundle: Bundle, language: AppLanguage) -> String? {
        guard let path = bundle.path(forResource: language.rawValue, ofType: "lproj"),
              let languageBundle = Bundle(path: path) else { return nil }
        let missingKey = "\u{F8FF}missing:\(key)"
        let value = languageBundle.localizedString(forKey: key, value: missingKey, table: nil)
        return value == missingKey ? nil : value
    }
}
