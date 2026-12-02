#!/usr/bin/env swift
// Batch-replay WAV files through BlackHole 2ch into a focused TextEdit document using Doubao IME,
// emitting one JSON object per clip to stdout as soon as each utterance completes.

import AppKit
import Carbon
import CoreAudio
import Foundation

struct ManifestItem: Decodable {
    let id: String
    let wav: String
    let duration_s: Double?
}

struct BatchConfig {
    var manifestPath: String = ""
    var docName: String = "LocalDictation-Doubao-Test.txt"
    var audioDevice: String = "BlackHole 2ch"
    var hotkey: String = "ralt"
    var postWaitSeconds: Double = 6.5
    var stableSeconds: Double = 1.8
    var checkIdle: Bool = false
    var idleAbort: Bool = false
    var outputDevice: String = ""
}

func parseArgs() -> BatchConfig {
    var cfg = BatchConfig()
    var it = CommandLine.arguments.dropFirst().makeIterator()
    while let arg = it.next() {
        switch arg {
        case "--manifest":
            cfg.manifestPath = it.next() ?? ""
        case "--doc-name":
            cfg.docName = it.next() ?? cfg.docName
        case "--device":
            cfg.audioDevice = it.next() ?? cfg.audioDevice
        case "--output-device":
            cfg.outputDevice = it.next() ?? ""
        case "--hotkey":
            cfg.hotkey = (it.next() ?? cfg.hotkey).lowercased()
        case "--wait":
            if let raw = it.next(), let val = Double(raw) {
                cfg.postWaitSeconds = val
            }
        case "--stable":
            if let raw = it.next(), let val = Double(raw) {
                cfg.stableSeconds = val
            }
        case "--check-idle":
            cfg.checkIdle = true
        case "--idle-abort":
            cfg.idleAbort = true
        default:
            break
        }
    }
    return cfg
}

@discardableResult
func runCommand(_ path: String, _ args: [String], timeoutSeconds: Double = 15.0) -> (Int32, String) {
    let proc = Process()
    proc.executableURL = URL(fileURLWithPath: path)
    proc.arguments = args
    let pipe = Pipe()
    proc.standardOutput = pipe
    proc.standardError = pipe
    do {
        try proc.run()
        let deadline = Date().addingTimeInterval(timeoutSeconds)
        while proc.isRunning && Date() < deadline {
            Thread.sleep(forTimeInterval: 0.05)
        }
        if proc.isRunning {
            proc.terminate()
            return (-2, "timeout after \(timeoutSeconds)s")
        }
        let out = String(data: pipe.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
        return (proc.terminationStatus, out.trimmingCharacters(in: .whitespacesAndNewlines))
    } catch {
        return (-1, "\(error)")
    }
}

func switchAudioPath() -> String {
    for candidate in ["/opt/homebrew/bin/SwitchAudioSource", "/usr/local/bin/SwitchAudioSource"] {
        if FileManager.default.isExecutableFile(atPath: candidate) {
            return candidate
        }
    }
    return "SwitchAudioSource"
}

func currentAudioDevice(_ tool: String, type: String) -> String {
    let (_, out) = runCommand(tool, ["-t", type, "-c"])
    return out
}

func setAudioDevice(_ tool: String, type: String, name: String) {
    guard !name.isEmpty else { return }
    _ = runCommand(tool, ["-t", type, "-s", name])
}

func selectDoubaoInputSource() -> Bool {
    let filter = [kTISPropertyInputSourceID as String: "com.bytedance.inputmethod.doubaoime.pinyin"] as CFDictionary
    guard let list = TISCreateInputSourceList(filter, false)?.takeRetainedValue() as? [TISInputSource],
          let source = list.first else {
        return false
    }
    return TISSelectInputSource(source) == noErr
}

func sendHotkey(down: Bool, hotkey: String) {
    guard let src = CGEventSource(stateID: .combinedSessionState) else { return }
    if hotkey == "fn" {
        if let ev = CGEvent(keyboardEventSource: src, virtualKey: 63, keyDown: down) {
            ev.type = .flagsChanged
            ev.flags = down ? .maskSecondaryFn : []
            ev.post(tap: .cghidEventTap)
        }
    } else if hotkey == "ralt" || hotkey == "right-option" {
        if let ev = CGEvent(keyboardEventSource: src, virtualKey: 61, keyDown: down) {
            ev.type = .flagsChanged
            // NX_DEVICERALTKEYMASK (0x40) | kCGEventFlagMaskAlternate (0x80000)
            ev.flags = down ? CGEventFlags(rawValue: CGEventFlags.maskAlternate.rawValue | 0x40) : []
            ev.post(tap: .cghidEventTap)
        }
    } else if hotkey == "option" || hotkey == "alt" {
        if let ev = CGEvent(keyboardEventSource: src, virtualKey: 58, keyDown: down) {
            ev.type = .flagsChanged
            ev.flags = down ? .maskAlternate : []
            ev.post(tap: .cghidEventTap)
        }
    }
}

func startVoiceCapture(hotkey: String) {
    if hotkey == "ralt" || hotkey == "right-option" {
        sendHotkey(down: true, hotkey: hotkey)
        Thread.sleep(forTimeInterval: 0.08)
        sendHotkey(down: false, hotkey: hotkey)
    } else {
        sendHotkey(down: true, hotkey: hotkey)
    }
}

func stopVoiceCapture(hotkey: String) {
    if hotkey == "ralt" || hotkey == "right-option" {
        sendHotkey(down: true, hotkey: hotkey)
        Thread.sleep(forTimeInterval: 0.08)
        sendHotkey(down: false, hotkey: hotkey)
    } else {
        sendHotkey(down: false, hotkey: hotkey)
    }
}

func findAudioDeviceID(named target: String) -> AudioDeviceID? {
    var addr = AudioObjectPropertyAddress(
        mSelector: kAudioHardwarePropertyDevices,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain
    )
    var size: UInt32 = 0
    guard AudioObjectGetPropertyDataSize(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size) == noErr,
          size > 0 else {
        return nil
    }
    let count = Int(size) / MemoryLayout<AudioDeviceID>.size
    var devices = [AudioDeviceID](repeating: 0, count: count)
    guard AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size, &devices) == noErr else {
        return nil
    }
    var nameAddr = AudioObjectPropertyAddress(
        mSelector: kAudioDevicePropertyDeviceNameCFString,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain
    )
    for dev in devices {
        var nameSize = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        var unmanagedName: Unmanaged<CFString>?
        let status = withUnsafeMutablePointer(to: &unmanagedName) { ptr in
            AudioObjectGetPropertyData(dev, &nameAddr, 0, nil, &nameSize, ptr)
        }
        if status == noErr, let cfName = unmanagedName?.takeRetainedValue() {
            if (cfName as String) == target {
                return dev
            }
        }
    }
    return nil
}

func isAudioDeviceRunning(_ deviceID: AudioDeviceID?) -> Bool? {
    guard let deviceID else { return nil }
    var running: UInt32 = 0
    var size = UInt32(MemoryLayout<UInt32>.size)
    var addr = AudioObjectPropertyAddress(
        mSelector: kAudioDevicePropertyDeviceIsRunningSomewhere,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain
    )
    guard AudioObjectGetPropertyData(deviceID, &addr, 0, nil, &size, &running) == noErr else {
        return nil
    }
    return running != 0
}

func waitForDeviceRunning(_ deviceID: AudioDeviceID?, expected: Bool, timeoutSeconds: Double) -> Bool {
    guard deviceID != nil else { return true }
    let deadline = Date().addingTimeInterval(timeoutSeconds)
    while Date() < deadline {
        if isAudioDeviceRunning(deviceID) == expected {
            return true
        }
        Thread.sleep(forTimeInterval: 0.05)
    }
    return isAudioDeviceRunning(deviceID) == expected
}

func frontmostProcessID() -> pid_t? {
    let systemWide = AXUIElementCreateSystemWide()
    var focusedApp: CFTypeRef?
    guard AXUIElementCopyAttributeValue(systemWide, kAXFocusedApplicationAttribute as CFString, &focusedApp) == .success,
          let focusedApp else {
        return nil
    }
    var pid: pid_t = 0
    guard AXUIElementGetPid(focusedApp as! AXUIElement, &pid) == .success else {
        return nil
    }
    return pid
}

func isTextEditFrontmost(_ editorPid: pid_t) -> Bool {
    let ax = AXUIElementCreateApplication(editorPid)
    var front: CFTypeRef?
    if AXUIElementCopyAttributeValue(ax, kAXFrontmostAttribute as CFString, &front) == .success,
       let isFront = front as? Bool {
        return isFront
    }
    return frontmostProcessID() == editorPid
}

func focusedTextArea(editorPid: pid_t, docName: String) -> AXUIElement? {
    for attempt in 0..<3 {
        if isTextEditFrontmost(editorPid) {
            let ax = AXUIElementCreateApplication(editorPid)
            var window: CFTypeRef?
            var title: CFTypeRef?
            var field: CFTypeRef?
            var role: CFTypeRef?
            if AXUIElementCopyAttributeValue(ax, kAXFocusedWindowAttribute as CFString, &window) == .success,
               let window,
               AXUIElementCopyAttributeValue(window as! AXUIElement, kAXTitleAttribute as CFString, &title) == .success,
               (title as? String) == docName,
               AXUIElementCopyAttributeValue(ax, kAXFocusedUIElementAttribute as CFString, &field) == .success,
               let field {
                let area = field as! AXUIElement
                if AXUIElementCopyAttributeValue(area, kAXRoleAttribute as CFString, &role) == .success,
                   (role as? String) == kAXTextAreaRole {
                    return area
                }
            }
        }
        if attempt < 2 {
            Thread.sleep(forTimeInterval: 0.06)
        }
    }
    return nil
}

func readText(area: AXUIElement) -> String {
    var value: CFTypeRef?
    AXUIElementCopyAttributeValue(area, kAXValueAttribute as CFString, &value)
    return value as? String ?? ""
}

func clearTextArea(area: AXUIElement, editorPid: pid_t) -> Bool {
    if AXUIElementSetAttributeValue(area, kAXValueAttribute as CFString, "" as CFTypeRef) == .success {
        Thread.sleep(forTimeInterval: 0.08)
        if readText(area: area).isEmpty {
            return true
        }
    }
    // Fallback: Cmd+A then Delete directly to TextEdit PID.
    if let downA = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true),
       let upA = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: false),
       let downDel = CGEvent(keyboardEventSource: nil, virtualKey: 51, keyDown: true),
       let upDel = CGEvent(keyboardEventSource: nil, virtualKey: 51, keyDown: false) {
        downA.flags = .maskCommand
        upA.flags = .maskCommand
        downA.postToPid(editorPid)
        upA.postToPid(editorPid)
        Thread.sleep(forTimeInterval: 0.05)
        downDel.postToPid(editorPid)
        upDel.postToPid(editorPid)
        Thread.sleep(forTimeInterval: 0.1)
    }
    return readText(area: area).isEmpty
}

func emitJSON(_ payload: [String: Any]) {
    if let data = try? JSONSerialization.data(withJSONObject: payload, options: []),
       let line = String(data: data, encoding: .utf8) {
        print(line)
        fflush(stdout)
    }
}

func sessionIdleSeconds() -> Double {
    CGEventSource.secondsSinceLastEventType(.combinedSessionState, eventType: CGEventType(rawValue: ~0)!)
}

func emitIdleStatus(outputDevice: String) {
    let session = CGSessionCopyCurrentDictionary() as? [String: Any]
    let locked = (session?["CGSSessionScreenIsLocked"] as? Bool) ?? ((session?["CGSSessionScreenIsLocked"] as? Int ?? 0) != 0)
    let onConsole = (session?["kCGSSessionOnConsoleKey"] as? Bool) ?? ((session?["kCGSSessionOnConsoleKey"] as? Int ?? 1) != 0)
    let devName = outputDevice.isEmpty ? currentAudioDevice(switchAudioPath(), type: "output") : outputDevice
    let outID = findAudioDeviceID(named: devName)
    let outRunning = isAudioDeviceRunning(outID) ?? false
    emitJSON([
        "idle_s": (sessionIdleSeconds() * 100).rounded() / 100,
        "screen_locked": locked,
        "on_console": onConsole,
        "output_device": devName,
        "output_running": outRunning,
    ])
}

let cfg = parseArgs()
if cfg.checkIdle {
    emitIdleStatus(outputDevice: cfg.outputDevice)
    exit(0)
}
guard !cfg.manifestPath.isEmpty,
      let manifestData = FileManager.default.contents(atPath: cfg.manifestPath),
      let items = try? JSONDecoder().decode([ManifestItem].self, from: manifestData) else {
    fputs("Usage: doubao_textedit_batch.swift --manifest <manifest.json> [--doc-name name] [--hotkey ralt] [--idle-abort] | --check-idle\n", stderr)
    exit(2)
}

guard let editor = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.TextEdit").first else {
    fputs("TextEdit is not running\n", stderr)
    exit(1)
}
let editorPid = editor.processIdentifier

let tool = switchAudioPath()
let previousOutput = currentAudioDevice(tool, type: "output")
let previousInput = currentAudioDevice(tool, type: "input")
let previousSource = TISCopyCurrentKeyboardInputSource()?.takeRetainedValue()

func runBatch() -> Int32 {
    guard focusedTextArea(editorPid: editorPid, docName: cfg.docName) != nil else {
        fputs("TextEdit document '\(cfg.docName)' is not focused\n", stderr)
        return 1
    }
    defer {
        setAudioDevice(tool, type: "output", name: previousOutput)
        setAudioDevice(tool, type: "input", name: previousInput)
        if let previousSource {
            _ = TISSelectInputSource(previousSource)
        }
    }
    guard selectDoubaoInputSource() else {
        fputs("Doubao input source is not enabled or could not be selected\n", stderr)
        return 1
    }
    setAudioDevice(tool, type: "output", name: cfg.audioDevice)
    setAudioDevice(tool, type: "input", name: cfg.audioDevice)
    let blackHoleID = findAudioDeviceID(named: cfg.audioDevice)
    Thread.sleep(forTimeInterval: 0.7)

    for (index, item) in items.enumerated() {
        let clipStart = Date()
        if !waitForDeviceRunning(blackHoleID, expected: false, timeoutSeconds: 1.5),
           cfg.hotkey == "ralt" || cfg.hotkey == "right-option" {
            stopVoiceCapture(hotkey: cfg.hotkey)
            _ = waitForDeviceRunning(blackHoleID, expected: false, timeoutSeconds: 1.5)
        }
        guard let area = focusedTextArea(editorPid: editorPid, docName: cfg.docName) else {
            emitJSON(["id": item.id, "text": "", "error": "focus lost before clip"])
            return 1
        }
        guard clearTextArea(area: area, editorPid: editorPid) else {
            emitJSON(["id": item.id, "text": "", "error": "failed to clear TextEdit document"])
            return 1
        }
        if index == 0 {
            for down in [true, false] {
                CGEvent(keyboardEventSource: nil, virtualKey: 124, keyDown: down)?.postToPid(editorPid)
            }
            Thread.sleep(forTimeInterval: 0.2)
        }
        guard focusedTextArea(editorPid: editorPid, docName: cfg.docName) != nil else {
            emitJSON(["id": item.id, "text": "", "error": "focus lost after clear"])
            return 1
        }

        startVoiceCapture(hotkey: cfg.hotkey)
        if !waitForDeviceRunning(blackHoleID, expected: true, timeoutSeconds: 1.5),
           cfg.hotkey == "ralt" || cfg.hotkey == "right-option" {
            startVoiceCapture(hotkey: cfg.hotkey)
            _ = waitForDeviceRunning(blackHoleID, expected: true, timeoutSeconds: 1.2)
        }
        Thread.sleep(forTimeInterval: 0.35)

        let player = Process()
        player.executableURL = URL(fileURLWithPath: "/usr/bin/afplay")
        player.arguments = [item.wav]
        do {
            try player.run()
        } catch {
            if focusedTextArea(editorPid: editorPid, docName: cfg.docName) != nil {
                stopVoiceCapture(hotkey: cfg.hotkey)
            }
            emitJSON(["id": item.id, "text": "", "error": "afplay failed: \(error)"])
            return 1
        }

        var last = ""
        var lastChangeAt = Date()
        func sample() -> Bool {
            guard let curArea = focusedTextArea(editorPid: editorPid, docName: cfg.docName) else {
                return false
            }
            let value = readText(area: curArea)
            if value != last {
                last = value
                lastChangeAt = Date()
            }
            return true
        }

        let playLimit = max(15.0, (item.duration_s ?? 15.0) + 12.0)
        let playbackDeadline = Date().addingTimeInterval(playLimit)
        let startedAt = Date()
        while player.isRunning && Date() < playbackDeadline {
            if cfg.idleAbort && Date().timeIntervalSince(startedAt) > 2.0 && sessionIdleSeconds() < 1.2 {
                player.terminate()
                if focusedTextArea(editorPid: editorPid, docName: cfg.docName) != nil {
                    stopVoiceCapture(hotkey: cfg.hotkey)
                }
                emitJSON(["id": item.id, "text": "", "aborted_by_user_activity": true, "error": "user activity detected"])
                return 1
            }
            guard sample() else {
                player.terminate()
                emitJSON(["id": item.id, "text": "", "error": "focus lost during playback"])
                return 1
            }
            Thread.sleep(forTimeInterval: 0.1)
        }
        if player.isRunning {
            player.terminate()
            if focusedTextArea(editorPid: editorPid, docName: cfg.docName) != nil {
                stopVoiceCapture(hotkey: cfg.hotkey)
            }
            emitJSON(["id": item.id, "text": last.trimmingCharacters(in: .whitespacesAndNewlines), "error": "playback timed out"])
            continue
        }

        Thread.sleep(forTimeInterval: 0.45)
        guard focusedTextArea(editorPid: editorPid, docName: cfg.docName) != nil else {
            emitJSON(["id": item.id, "text": "", "error": "focus lost before stop"])
            return 1
        }
        stopVoiceCapture(hotkey: cfg.hotkey)
        _ = waitForDeviceRunning(blackHoleID, expected: false, timeoutSeconds: 1.5)

        let postDeadline = Date().addingTimeInterval(cfg.postWaitSeconds)
        while Date() < postDeadline {
            guard sample() else {
                emitJSON(["id": item.id, "text": "", "error": "focus lost after stop"])
                return 1
            }
            if !last.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty &&
                Date().timeIntervalSince(lastChangeAt) >= cfg.stableSeconds {
                break
            }
            Thread.sleep(forTimeInterval: 0.15)
        }

        let final = last.trimmingCharacters(in: .whitespacesAndNewlines)
        let elapsed = (Date().timeIntervalSince(clipStart) * 100).rounded() / 100
        emitJSON([
            "id": item.id,
            "text": final,
            "elapsed_s": elapsed,
            "error": final.isEmpty ? "empty Doubao output" : NSNull(),
        ])

        if index + 1 < items.count {
            Thread.sleep(forTimeInterval: 0.9)
        }
    }
    return 0
}

exit(runBatch())
