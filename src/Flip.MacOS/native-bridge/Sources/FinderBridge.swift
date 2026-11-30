import Foundation
import AppKit
import CoreGraphics
import ApplicationServices

enum FinderBridge {
    private static let appleScriptQueue = DispatchQueue(label: "com.thetinyfoundry.flip.applescript")
    private static var compiledFullContextScript: NSAppleScript?
    private static var compiledSelectionOnlyScript: NSAppleScript?

    private static let fullContextScriptSource = """
    with timeout of 3 seconds
        tell application "Finder"
            set selPaths to {}
            try
                set selList to selection as alias list
                repeat with itemRef in selList
                    set itemPath to POSIX path of itemRef
                    set end of selPaths to itemPath
                end repeat
            on error
                try
                    set singleItem to (selection as alias)
                    set end of selPaths to POSIX path of singleItem
                end try
            end try
            set targetPath to ""
            try
                if (count of Finder windows) > 0 then
                    set winTarget to (target of front Finder window as alias)
                    set targetPath to POSIX path of winTarget
                end if
            end try
            if targetPath is "" then
                try
                    set insLoc to (insertion location as alias)
                    set targetPath to POSIX path of insLoc
                end try
            end if
            return {targetPath, selPaths}
        end tell
    end timeout
    """

    private static let selectionOnlyScriptSource = """
    with timeout of 2 seconds
        tell application "Finder"
            try
                set selList to selection as alias list
                set selPaths to {}
                repeat with itemRef in selList
                    set end of selPaths to POSIX path of itemRef
                end repeat
                return selPaths
            on error
                try
                    return {POSIX path of (selection as alias)}
                on error
                    return {}
                end try
            end try
        end tell
    end timeout
    """

    private final class AppleScriptResultBox {
        private let lock = NSLock()
        private var descriptor: NSAppleEventDescriptor?
        private var error: String?
        private var errorNumber: Int?

        func set(descriptor: NSAppleEventDescriptor?, error: String?, errorNumber: Int?) {
            lock.lock()
            self.descriptor = descriptor
            self.error = error
            self.errorNumber = errorNumber
            lock.unlock()
        }

        func get() -> (descriptor: NSAppleEventDescriptor?, error: String?, errorNumber: Int?) {
            lock.lock()
            let res = (descriptor, error, errorNumber)
            lock.unlock()
            return res
        }
    }

    private static func executeScriptOnQueue(
        timeoutSeconds: TimeInterval,
        scriptProvider: @escaping () -> NSAppleScript?
    ) -> (descriptor: NSAppleEventDescriptor?, error: String?, errorNumber: Int?) {
        let sem = DispatchSemaphore(value: 0)
        let box = AppleScriptResultBox()

        appleScriptQueue.async {
            guard let script = scriptProvider() else {
                box.set(descriptor: nil, error: "Failed to compile AppleScript", errorNumber: nil)
                sem.signal()
                return
            }
            var errInfo: NSDictionary?
            let result = script.executeAndReturnError(&errInfo)
            if let errInfo = errInfo {
                let msg = (errInfo[NSAppleScript.errorMessage] as? String) ?? "AppleScript error"
                let num = (errInfo[NSAppleScript.errorNumber] as? NSNumber)?.intValue
                box.set(descriptor: nil, error: msg, errorNumber: num)
            } else {
                box.set(descriptor: result, error: nil, errorNumber: nil)
            }
            sem.signal()
        }

        if sem.wait(timeout: .now() + timeoutSeconds) == .timedOut {
            return (nil, "AppleScript timed out after \(Int(timeoutSeconds))s", nil)
        }
        return box.get()
    }

    private static func getCompiledFullContextScript() -> NSAppleScript? {
        if let existing = compiledFullContextScript {
            return existing
        }
        guard let script = NSAppleScript(source: fullContextScriptSource) else { return nil }
        var err: NSDictionary?
        _ = script.compileAndReturnError(&err)
        compiledFullContextScript = script
        return script
    }

    private static func getCompiledSelectionOnlyScript() -> NSAppleScript? {
        if let existing = compiledSelectionOnlyScript {
            return existing
        }
        guard let script = NSAppleScript(source: selectionOnlyScriptSource) else { return nil }
        var err: NSDictionary?
        _ = script.compileAndReturnError(&err)
        compiledSelectionOnlyScript = script
        return script
    }

    static func warmFinderScriptsIfAuthorized() {
        appleScriptQueue.async {
            _ = getCompiledSelectionOnlyScript()
            _ = getCompiledFullContextScript()
            let isFinderRunning = !NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.finder").isEmpty
            guard isFinderRunning else { return }
            let finderTarget = NSAppleEventDescriptor(bundleIdentifier: "com.apple.finder")
            guard let aeDesc = finderTarget.aeDesc else { return }
            let status = AEDeterminePermissionToAutomateTarget(aeDesc, typeWildCard, typeWildCard, false)
            if status == noErr, let script = getCompiledSelectionOnlyScript() {
                var errInfo: NSDictionary?
                _ = script.executeAndReturnError(&errInfo)
            }
        }
    }

    static func runAppleScriptDetailed(_ source: String, timeoutSeconds: TimeInterval = 5.0) -> (descriptor: NSAppleEventDescriptor?, error: String?, errorNumber: Int?) {
        executeScriptOnQueue(timeoutSeconds: timeoutSeconds) {
            NSAppleScript(source: source)
        }
    }

    static func runAppleScript(_ source: String, timeoutSeconds: TimeInterval = 5.0) -> (descriptor: NSAppleEventDescriptor?, error: String?) {
        let res = runAppleScriptDetailed(source, timeoutSeconds: timeoutSeconds)
        return (res.descriptor, res.error)
    }

    private static func isAutomationDenied(error: String, errorNumber: Int?) -> Bool {
        if let code = errorNumber, code == -1743 || code == -1744 {
            return true
        }
        if error.localizedCaseInsensitiveContains("Not authorized") {
            return true
        }
        let finderTarget = NSAppleEventDescriptor(bundleIdentifier: "com.apple.finder")
        if let aeDesc = finderTarget.aeDesc {
            let status = AEDeterminePermissionToAutomateTarget(aeDesc, typeWildCard, typeWildCard, false)
            return status == OSStatus(errAEEventNotPermitted) || status == OSStatus(errAEEventWouldRequireUserConsent)
        }
        return false
    }

    private static func isTrashFolder(_ path: String) -> Bool {
        let standardized = URL(fileURLWithPath: path).resolvingSymlinksInPath().standardizedFileURL.path
        let rawTrash = FileManager.default.urls(for: .trashDirectory, in: .userDomainMask).first?.path
            ?? (NSHomeDirectory() + "/.Trash")
        let trashPath = URL(fileURLWithPath: rawTrash).resolvingSymlinksInPath().standardizedFileURL.path
        if standardized == trashPath || standardized.hasPrefix(trashPath + "/") {
            return true
        }
        return standardized == "/.Trashes"
            || standardized.hasPrefix("/.Trashes/")
            || standardized.contains("/.Trashes/")
    }

    private static func filterSelectedPaths(_ listDesc: NSAppleEventDescriptor?) -> [String] {
        guard let listDesc = listDesc, listDesc.numberOfItems > 0 else { return [] }
        var selectedFiles: [String] = []
        selectedFiles.reserveCapacity(listDesc.numberOfItems)
        let fm = FileManager.default
        let ws = NSWorkspace.shared
        for i in 1...listDesc.numberOfItems {
            if let rawPath = listDesc.atIndex(i)?.stringValue, !rawPath.isEmpty {
                let cleaned = rawPath.hasSuffix("/") && rawPath.count > 1 ? String(rawPath.dropLast()) : rawPath
                var isDir: ObjCBool = false
                let exists = fm.fileExists(atPath: cleaned, isDirectory: &isDir)
                guard exists else { continue }
                if !isDir.boolValue {
                    selectedFiles.append(cleaned)
                } else {
                    let ext = URL(fileURLWithPath: cleaned).pathExtension.lowercased()
                    if ["pages", "numbers", "key"].contains(ext) && ws.isFilePackage(atPath: cleaned) {
                        selectedFiles.append(cleaned)
                    }
                }
            }
        }
        return selectedFiles
    }

    static func getFinderSelectionFast(timeoutSeconds: TimeInterval = 0.45) -> [String] {
        let isFinderRunning = !NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.finder").isEmpty
        guard isFinderRunning else {
            return []
        }

        let finderTarget = NSAppleEventDescriptor(bundleIdentifier: "com.apple.finder")
        if let aeDesc = finderTarget.aeDesc {
            let status = AEDeterminePermissionToAutomateTarget(aeDesc, typeWildCard, typeWildCard, false)
            if status == OSStatus(errAEEventNotPermitted) {
                return []
            }
            if status != noErr && NSWorkspace.shared.frontmostApplication?.bundleIdentifier != "com.apple.finder" {
                return []
            }
        }

        let (desc, err, _) = executeScriptOnQueue(timeoutSeconds: timeoutSeconds) {
            getCompiledSelectionOnlyScript()
        }
        if err != nil {
            return []
        }
        return filterSelectedPaths(desc)
    }

    static func getFinderContext() -> [String: Any] {
        let frontmostId = NSWorkspace.shared.frontmostApplication?.bundleIdentifier ?? ""

        let isFinderRunning = !NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.finder").isEmpty
        if !isFinderRunning {
            return [
                "frontmostBundleId": frontmostId,
                "selectedFiles": [],
                "targetFolder": "",
                "automationGranted": false,
                "error": "Finder is not running"
            ]
        }

        let (desc, err, errNum) = executeScriptOnQueue(timeoutSeconds: 4.0) {
            getCompiledFullContextScript()
        }
        if let err = err {
            return [
                "frontmostBundleId": frontmostId,
                "selectedFiles": [],
                "targetFolder": "",
                "automationGranted": !isAutomationDenied(error: err, errorNumber: errNum),
                "error": err
            ]
        }

        var targetFolder = ""
        var selectedFiles: [String] = []

        if let desc = desc, desc.numberOfItems >= 2 {
            if let folderStr = desc.atIndex(1)?.stringValue, !folderStr.isEmpty {
                let normalized = (folderStr as NSString).standardizingPath
                var isDir: ObjCBool = false
                if FileManager.default.fileExists(atPath: normalized, isDirectory: &isDir),
                   isDir.boolValue,
                   !isTrashFolder(normalized),
                   !NSWorkspace.shared.isFilePackage(atPath: normalized) {
                    targetFolder = normalized
                }
            }
            selectedFiles = filterSelectedPaths(desc.atIndex(2))
        }

        return [
            "frontmostBundleId": frontmostId,
            "selectedFiles": selectedFiles,
            "targetFolder": targetFolder,
            "automationGranted": true,
            "error": NSNull()
        ]
    }

    static func revealFiles(_ paths: [String], rename: Bool) -> [String: Any] {
        _ = rename // Conversions never trigger Finder inline rename
        let urls = paths.map { URL(fileURLWithPath: $0) }
        guard !urls.isEmpty else {
            return ["ok": false, "renameTriggered": false, "error": "No paths supplied"]
        }
        NSWorkspace.shared.activateFileViewerSelecting(urls)
        return [
            "ok": true,
            "renameTriggered": false,
            "error": NSNull()
        ]
    }

    static func trashFiles(_ paths: [String]) -> [String: Any] {
        var trashed: [[String: String]] = []
        for path in paths {
            let url = URL(fileURLWithPath: path)
            var resultingURL: NSURL? = nil
            do {
                try FileManager.default.trashItem(at: url, resultingItemURL: &resultingURL)
                let trashedPath = resultingURL?.path ?? ""
                trashed.append([
                    "original": path,
                    "trashed": trashedPath
                ])
            } catch {
                return [
                    "ok": false,
                    "trashed": trashed,
                    "error": error.localizedDescription
                ]
            }
        }
        return [
            "ok": true,
            "trashed": trashed
        ]
    }

    static func restoreFromTrash(originalPath: String, trashedPath: String) -> [String: Any] {
        let fm = FileManager.default
        if fm.fileExists(atPath: originalPath) {
            return ["ok": true, "restored": false, "reason": "already_exists"]
        }
        guard !trashedPath.isEmpty && fm.fileExists(atPath: trashedPath) else {
            return ["ok": false, "restored": false, "error": "Trashed original not found"]
        }
        do {
            let origURL = URL(fileURLWithPath: originalPath)
            let parentDir = origURL.deletingLastPathComponent()
            try fm.createDirectory(at: parentDir, withIntermediateDirectories: true)
            try fm.moveItem(at: URL(fileURLWithPath: trashedPath), to: origURL)
            return ["ok": true, "restored": true, "path": originalPath]
        } catch {
            return ["ok": false, "restored": false, "error": error.localizedDescription]
        }
    }

    static func inspectDragBrowserData() -> [String: Any] {
        let pb = NSPasteboard(name: .drag)
        let types = (pb.types ?? []).map { $0.rawValue }
        let html = pb.string(forType: .html) ?? ""
        let urlStr = pb.string(forType: .URL) ?? ""
        let plain = pb.string(forType: .string) ?? ""
        return [
            "ok": !html.isEmpty || !urlStr.isEmpty || !plain.isEmpty,
            "html": html,
            "url": urlStr,
            "text": plain,
            "types": types
        ]
    }

    private static func readClipboardFileURLs(_ pb: NSPasteboard) -> [String] {
        let options: [NSPasteboard.ReadingOptionKey: Any] = [.urlReadingFileURLsOnly: true]
        guard let urls = pb.readObjects(forClasses: [NSURL.self], options: options) as? [URL], !urls.isEmpty else {
            return []
        }
        var out: [String] = []
        let fm = FileManager.default
        for url in urls {
            guard url.isFileURL else { continue }
            var isDir: ObjCBool = false
            if fm.fileExists(atPath: url.path, isDirectory: &isDir), !isDir.boolValue {
                out.append(url.path)
            }
        }
        return out
    }

    static func materializeClipboard(to stagingDir: String) -> [String: Any] {
        let pb = NSPasteboard.general
        let files = readClipboardFileURLs(pb)
        if !files.isEmpty {
            return [
                "ok": true,
                "kind": "files",
                "files": files,
                "usesTemporaryStaging": false
            ]
        }

        let fm = FileManager.default
        do {
            try fm.createDirectory(atPath: stagingDir, withIntermediateDirectories: true)
        } catch {
            return ["ok": false, "error": error.localizedDescription]
        }

        let types = (pb.types ?? []).map { $0.rawValue }
        if clipboardHasTrueImage(pb, types: types) {
            let filename = "clipboard_image_\(UUID().uuidString.prefix(8)).png"
            let outPath = (stagingDir as NSString).appendingPathComponent(filename)
            let outURL = URL(fileURLWithPath: outPath)
            if let pngData = pb.data(forType: .png) {
                do {
                    try pngData.write(to: outURL, options: .withoutOverwriting)
                    return ["ok": true, "kind": "image", "files": [outPath], "usesTemporaryStaging": true]
                } catch {
                    return ["ok": false, "error": error.localizedDescription]
                }
            }
            if let img = NSImage(pasteboard: pb),
               let tiff = img.tiffRepresentation,
               let rep = NSBitmapImageRep(data: tiff),
               let pngData = rep.representation(using: .png, properties: [:]) {
                do {
                    try pngData.write(to: outURL, options: .withoutOverwriting)
                    return ["ok": true, "kind": "image", "files": [outPath], "usesTemporaryStaging": true]
                } catch {
                    return ["ok": false, "error": error.localizedDescription]
                }
            }
        }

        if let str = pb.string(forType: .string)?.trimmingCharacters(in: .whitespacesAndNewlines), !str.isEmpty {
            let lines = str.components(separatedBy: CharacterSet.newlines).filter { !$0.isEmpty }
            if lines.count >= 2 && lines.allSatisfy({ $0.contains("\t") }) {
                let outPath = (stagingDir as NSString).appendingPathComponent("clipboard_table.tsv")
                do {
                    try Data(str.utf8).write(to: URL(fileURLWithPath: outPath), options: .withoutOverwriting)
                    return ["ok": true, "kind": "table", "files": [outPath], "usesTemporaryStaging": true, "rowCount": lines.count]
                } catch {
                    return ["ok": false, "error": error.localizedDescription]
                }
            }
            if (str.hasPrefix("{") && str.hasSuffix("}")) || (str.hasPrefix("[") && str.hasSuffix("]")) {
                if let jsonData = str.data(using: .utf8),
                   (try? JSONSerialization.jsonObject(with: jsonData, options: [])) != nil {
                    let outPath = (stagingDir as NSString).appendingPathComponent("clipboard_data.json")
                    do {
                        try jsonData.write(to: URL(fileURLWithPath: outPath), options: .withoutOverwriting)
                        return ["ok": true, "kind": "json", "files": [outPath], "usesTemporaryStaging": true]
                    } catch {
                        return ["ok": false, "error": error.localizedDescription]
                    }
                }
            }
            let outPath = (stagingDir as NSString).appendingPathComponent("clipboard_note.md")
            do {
                try Data(str.utf8).write(to: URL(fileURLWithPath: outPath), options: .withoutOverwriting)
                return ["ok": true, "kind": "text", "files": [outPath], "usesTemporaryStaging": true]
            } catch {
                return ["ok": false, "error": error.localizedDescription]
            }
        }

        return ["ok": false, "error": "No file, image, or text found in the clipboard."]
    }

    private static func clipboardHasTrueImage(_ pb: NSPasteboard, types: [String]) -> Bool {
        // Finder file copies put `public.file-url` + a generic file icon TIFF on the pasteboard.
        // Only treat clipboard as an image when explicit image pasteboard data exists or there is no file-url icon shadow.
        let hasDirectImage = pb.data(forType: .png) != nil
            || types.contains("public.heic")
            || types.contains("public.jpeg")
            || types.contains("com.apple.uikit.image")
        if hasDirectImage {
            return true
        }
        if types.contains("public.file-url") {
            return false
        }
        return pb.data(forType: .tiff) != nil || NSImage(pasteboard: pb) != nil
    }

    private static func clipboardWebURL(_ pb: NSPasteboard) -> String? {
        if let urlStr = pb.string(forType: .URL)?.trimmingCharacters(in: .whitespacesAndNewlines),
           urlStr.lowercased().hasPrefix("http://") || urlStr.lowercased().hasPrefix("https://") {
            return urlStr
        }
        return nil
    }

    private static func weblocData(for urlString: String) -> Data? {
        let plist: [String: Any] = ["URL": urlString]
        return try? PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0)
    }

    static func inspectClipboard() -> [String: Any] {
        let pb = NSPasteboard.general
        let types = (pb.types ?? []).map { $0.rawValue }
        if clipboardHasTrueImage(pb, types: types) {
            return ["available": true, "kind": "image", "extension": "png", "types": types]
        }
        if pb.data(forType: .pdf) != nil {
            return ["available": true, "kind": "pdf", "extension": "pdf", "types": types]
        }
        if pb.data(forType: .rtf) != nil {
            return ["available": true, "kind": "rtf", "extension": "rtf", "types": types]
        }
        if let urlStr = clipboardWebURL(pb) {
            let plain = pb.string(forType: .string)?.trimmingCharacters(in: .whitespacesAndNewlines)
            if plain == nil || plain == urlStr {
                return ["available": true, "kind": "webloc", "extension": "webloc", "url": urlStr, "types": types]
            }
        }
        if let str = pb.string(forType: .string), !str.isEmpty {
            return ["available": true, "kind": "text", "extension": "txt", "length": str.count, "types": types]
        }
        return ["available": false, "kind": "empty", "extension": "", "types": types]
    }

    static func saveClipboard(to targetPath: String) -> [String: Any] {
        if FileManager.default.fileExists(atPath: targetPath)
            || (try? FileManager.default.attributesOfItem(atPath: targetPath)) != nil {
            return ["ok": false, "error": "Target path already exists: \(targetPath)"]
        }
        let pb = NSPasteboard.general
        let types = (pb.types ?? []).map { $0.rawValue }
        let outURL = URL(fileURLWithPath: targetPath)

        if clipboardHasTrueImage(pb, types: types) {
            if let pngData = pb.data(forType: .png) {
                do {
                    try pngData.write(to: outURL, options: .withoutOverwriting)
                    return ["ok": true, "kind": "image", "path": targetPath]
                } catch {
                    return ["ok": false, "error": error.localizedDescription]
                }
            }
            if let img = NSImage(pasteboard: pb),
               let tiff = img.tiffRepresentation,
               let rep = NSBitmapImageRep(data: tiff),
               let pngData = rep.representation(using: .png, properties: [:]) {
                do {
                    try pngData.write(to: outURL, options: .withoutOverwriting)
                    return ["ok": true, "kind": "image", "path": targetPath]
                } catch {
                    return ["ok": false, "error": error.localizedDescription]
                }
            }
        }
        if let pdfData = pb.data(forType: .pdf) {
            do {
                try pdfData.write(to: outURL, options: .withoutOverwriting)
                return ["ok": true, "kind": "pdf", "path": targetPath]
            } catch {
                return ["ok": false, "error": error.localizedDescription]
            }
        }
        if let rtfData = pb.data(forType: .rtf) {
            do {
                try rtfData.write(to: outURL, options: .withoutOverwriting)
                return ["ok": true, "kind": "rtf", "path": targetPath]
            } catch {
                return ["ok": false, "error": error.localizedDescription]
            }
        }
        if let urlStr = clipboardWebURL(pb) {
            let plain = pb.string(forType: .string)?.trimmingCharacters(in: .whitespacesAndNewlines)
            if (plain == nil || plain == urlStr), let plistData = weblocData(for: urlStr) {
                do {
                    try plistData.write(to: outURL, options: .withoutOverwriting)
                    return ["ok": true, "kind": "webloc", "path": targetPath]
                } catch {
                    return ["ok": false, "error": error.localizedDescription]
                }
            }
        }
        if let str = pb.string(forType: .string), !str.isEmpty {
            do {
                try Data(str.utf8).write(to: outURL, options: .withoutOverwriting)
                return ["ok": true, "kind": "text", "path": targetPath]
            } catch {
                return ["ok": false, "error": error.localizedDescription]
            }
        }
        return ["ok": false, "error": "Clipboard does not contain supported image, PDF, RTF, URL, or text data"]
    }

    static func resolveAppBundleOrExecutableURL() -> URL {
        let exePath = ProcessInfo.processInfo.arguments.first
            ?? Bundle.main.executablePath
            ?? Bundle.main.bundlePath
        let exeURL = URL(fileURLWithPath: exePath).standardizedFileURL
        var current = exeURL
        while current.path != "/" && !current.path.isEmpty {
            if current.pathExtension.lowercased() == "app" {
                return current
            }
            let parent = current.deletingLastPathComponent()
            if parent == current { break }
            current = parent
        }
        var bundleCurrent = Bundle.main.bundleURL.standardizedFileURL
        while bundleCurrent.path != "/" && !bundleCurrent.path.isEmpty {
            if bundleCurrent.pathExtension.lowercased() == "app" {
                return bundleCurrent
            }
            let parent = bundleCurrent.deletingLastPathComponent()
            if parent == bundleCurrent { break }
            bundleCurrent = parent
        }
        return exeURL
    }

    static func checkPermissions(
        promptAx: Bool,
        openAx: Bool,
        openAutomation: Bool,
        openInputMonitoring: Bool = false,
        repairAx: Bool = false
    ) -> [String: Any] {
        if repairAx {
            let targetURL = resolveAppBundleOrExecutableURL()
            if targetURL.pathExtension.lowercased() == "app",
               Bundle(url: targetURL)?.bundleIdentifier == "com.thetinyfoundry.flip" {
                let resetAx = Process()
                resetAx.executableURL = URL(fileURLWithPath: "/usr/bin/tccutil")
                resetAx.arguments = ["reset", "Accessibility", "com.thetinyfoundry.flip"]
                resetAx.standardOutput = FileHandle.nullDevice
                resetAx.standardError = FileHandle.nullDevice
                do {
                    try resetAx.run()
                    resetAx.waitUntilExit()
                } catch {}

                if !CGPreflightListenEventAccess() {
                    let resetListen = Process()
                    resetListen.executableURL = URL(fileURLWithPath: "/usr/bin/tccutil")
                    resetListen.arguments = ["reset", "ListenEvent", "com.thetinyfoundry.flip"]
                    resetListen.standardOutput = FileHandle.nullDevice
                    resetListen.standardError = FileHandle.nullDevice
                    do {
                        try resetListen.run()
                        resetListen.waitUntilExit()
                    } catch {}
                }
            }

            _ = AXIsProcessTrustedWithOptions(["AXTrustedCheckOptionPrompt": true] as CFDictionary)
            _ = CGRequestListenEventAccess()

            if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
                NSWorkspace.shared.open(url)
            }
            NSWorkspace.shared.activateFileViewerSelecting([targetURL])
        }

        let options = ["AXTrustedCheckOptionPrompt": (repairAx ? false : promptAx)] as CFDictionary
        let axTrusted = AXIsProcessTrustedWithOptions(options)
        let inputMonitoring = CGPreflightListenEventAccess()

        var automationStatus = "unknown"
        let finderTarget = NSAppleEventDescriptor(bundleIdentifier: "com.apple.finder")
        if let aeDesc = finderTarget.aeDesc {
            let status = AEDeterminePermissionToAutomateTarget(aeDesc, typeWildCard, typeWildCard, false)
            switch status {
            case noErr: automationStatus = "granted"
            case OSStatus(errAEEventNotPermitted): automationStatus = "denied"
            case OSStatus(errAEEventWouldRequireUserConsent): automationStatus = "not_determined"
            case OSStatus(procNotFound): automationStatus = "finder_not_running"
            default: automationStatus = "code_\(status)"
            }
        }

        if openAx && !repairAx, let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
            NSWorkspace.shared.open(url)
        }
        if openAutomation, let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation") {
            NSWorkspace.shared.open(url)
        }
        if openInputMonitoring, let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent") {
            NSWorkspace.shared.open(url)
        }

        return [
            "accessibility": axTrusted,
            "automationFinder": automationStatus,
            "inputMonitoring": inputMonitoring
        ]
    }

    static func sendNotification(title: String, body: String, revealPath: String?) -> [String: Any] {
        let cleanTitle = String(title.trimmingCharacters(in: .whitespacesAndNewlines).prefix(160))
        let cleanBody = String(body.trimmingCharacters(in: .whitespacesAndNewlines).prefix(320))
        guard !cleanTitle.isEmpty, !cleanBody.isEmpty else {
            return [
                "ok": false,
                "method": "osascript",
                "error": "Notification title and body must be non-empty"
            ]
        }

        let trimmedReveal = revealPath?.trimmingCharacters(in: .whitespacesAndNewlines)
        let effectiveReveal = (trimmedReveal?.isEmpty == false) ? trimmedReveal : nil
        let subtitle: String = {
            guard let rp = effectiveReveal else { return "" }
            let url = URL(fileURLWithPath: rp)
            let folder = url.deletingLastPathComponent().lastPathComponent
            return (folder.isEmpty || folder == "/") ? url.lastPathComponent : "Saved in \(folder)"
        }()

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
        if subtitle.isEmpty {
            proc.arguments = [
                "-e", "on run argv",
                "-e", "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e", "end run",
                "--", cleanTitle, cleanBody
            ]
        } else {
            proc.arguments = [
                "-e", "on run argv",
                "-e", "display notification (item 2 of argv) with title (item 1 of argv) subtitle (item 3 of argv)",
                "-e", "end run",
                "--", cleanTitle, cleanBody, subtitle
            ]
        }

        let errPipe = Pipe()
        proc.standardOutput = FileHandle.nullDevice
        proc.standardError = errPipe

        let sem = DispatchSemaphore(value: 0)
        proc.terminationHandler = { _ in
            sem.signal()
        }

        do {
            try proc.run()
        } catch {
            return [
                "ok": false,
                "method": "osascript",
                "error": error.localizedDescription
            ]
        }

        if sem.wait(timeout: .now() + 5.0) == .timedOut {
            proc.terminate()
            return [
                "ok": false,
                "method": "osascript",
                "error": "osascript notification timed out"
            ]
        }

        let errData = errPipe.fileHandleForReading.readDataToEndOfFile()
        let errStr = String(data: errData, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""

        if proc.terminationStatus != 0 {
            return [
                "ok": false,
                "method": "osascript",
                "error": errStr.isEmpty ? "osascript exited with status \(proc.terminationStatus)" : errStr
            ]
        }

        return [
            "ok": true,
            "method": "osascript",
            "title": cleanTitle,
            "body": cleanBody,
            "revealPath": effectiveReveal as Any? ?? NSNull()
        ]
    }
}
