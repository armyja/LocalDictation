#!/usr/bin/env swift
// Stream live 16kHz mono PCM16LE chunks from stdin (4-byte LE length-prefixed; length 0 = finish)
// into BlackHole 2ch via AudioQueue while Doubao IME transcribes into a temporary TextEdit doc.

import AppKit
import AudioToolbox
import Carbon
import CoreAudio
import Foundation

struct StreamConfig {
    var docName: String = ""
    var audioDevice: String = "BlackHole 2ch"
    var hotkey: String = "ralt"
    var minIdleSeconds: Double = 3.0
    var postWaitSeconds: Double = 5.0
    var stableSeconds: Double = 0.85
    var idleAbort: Bool = true
    var probe: Bool = false
}

func parseArgs() -> StreamConfig {
    var cfg = StreamConfig()
    var it = CommandLine.arguments.dropFirst().makeIterator()
    while let arg = it.next() {
        switch arg {
        case "--doc-name":
            cfg.docName = it.next() ?? ""
        case "--device":
            cfg.audioDevice = it.next() ?? cfg.audioDevice
        case "--hotkey":
            cfg.hotkey = (it.next() ?? cfg.hotkey).lowercased()
        case "--min-idle":
            if let raw = it.next(), let val = Double(raw) { cfg.minIdleSeconds = val }
        case "--wait":
            if let raw = it.next(), let val = Double(raw) { cfg.postWaitSeconds = val }
        case "--stable":
            if let raw = it.next(), let val = Double(raw) { cfg.stableSeconds = val }
        case "--probe":
            cfg.probe = true
        case "--no-idle-abort":
            cfg.idleAbort = false
        default:
            break
        }
    }
    return cfg
}

func defaultDevice(_ selector: AudioObjectPropertySelector) -> AudioDeviceID? {
    var addr = AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal,
                                          mElement: kAudioObjectPropertyElementMain)
    var device: AudioDeviceID = 0
    var size = UInt32(MemoryLayout<AudioDeviceID>.size)
    let status = AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size, &device)
    return status == noErr && device != 0 ? device : nil
}

@discardableResult
func setDefaultDevice(_ selector: AudioObjectPropertySelector, _ device: AudioDeviceID) -> Bool {
    if defaultDevice(selector) == device { return true }
    var addr = AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal,
                                          mElement: kAudioObjectPropertyElementMain)
    var target = device
    return AudioObjectSetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil,
                                      UInt32(MemoryLayout<AudioDeviceID>.size), &target) == noErr
}

func findAudioDeviceID(named target: String) -> AudioDeviceID? {
    var addr = AudioObjectPropertyAddress(
        mSelector: kAudioHardwarePropertyDevices,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain
    )
    var size: UInt32 = 0
    guard AudioObjectGetPropertyDataSize(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size) == noErr,
          size > 0 else { return nil }
    var devices = [AudioDeviceID](repeating: 0, count: Int(size) / MemoryLayout<AudioDeviceID>.size)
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
        if status == noErr, let cfName = unmanagedName?.takeRetainedValue(), (cfName as String) == target {
            return dev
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
        Thread.sleep(forTimeInterval: 0.04)
    }
    return isAudioDeviceRunning(deviceID) == expected
}

func sessionIdleSeconds() -> Double {
    CGEventSource.secondsSinceLastEventType(.combinedSessionState, eventType: CGEventType(rawValue: ~0)!)
}

func isMacReadyForStream(minIdle: Double, outputDevice: AudioDeviceID) -> (Bool, String) {
    let session = CGSessionCopyCurrentDictionary() as? [String: Any]
    let locked = (session?["CGSSessionScreenIsLocked"] as? Bool) ?? ((session?["CGSSessionScreenIsLocked"] as? Int ?? 0) != 0)
    if locked { return (false, "mac_screen_locked") }
    let onConsole = (session?["kCGSSessionOnConsoleKey"] as? Bool) ?? ((session?["kCGSSessionOnConsoleKey"] as? Int ?? 1) != 0)
    if !onConsole { return (false, "mac_off_console") }
    if isAudioDeviceRunning(outputDevice) == true {
        return (false, "mac_audio_busy")
    }
    if minIdle > 0 && sessionIdleSeconds() < minIdle {
        return (false, "mac_user_active")
    }
    return (true, "ok")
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
        Thread.sleep(forTimeInterval: 0.06)
        sendHotkey(down: false, hotkey: hotkey)
    } else {
        sendHotkey(down: true, hotkey: hotkey)
    }
}

func stopVoiceCapture(hotkey: String) {
    if hotkey == "ralt" || hotkey == "right-option" {
        sendHotkey(down: true, hotkey: hotkey)
        Thread.sleep(forTimeInterval: 0.06)
        sendHotkey(down: false, hotkey: hotkey)
    } else {
        sendHotkey(down: false, hotkey: hotkey)
    }
}

func focusedTextArea(editorPid: pid_t, docName: String) -> AXUIElement? {
    for attempt in 0..<3 {
        let ax = AXUIElementCreateApplication(editorPid)
        var front: CFTypeRef?
        let isFront = (AXUIElementCopyAttributeValue(ax, kAXFrontmostAttribute as CFString, &front) == .success) && ((front as? Bool) == true)
        if isFront {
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
        if attempt < 2 { Thread.sleep(forTimeInterval: 0.05) }
    }
    return nil
}

func readText(area: AXUIElement) -> String {
    var value: CFTypeRef?
    AXUIElementCopyAttributeValue(area, kAXValueAttribute as CFString, &value)
    return value as? String ?? ""
}

func clearTextArea(area: AXUIElement) -> Bool {
    if readText(area: area).isEmpty { return true }
    if AXUIElementSetAttributeValue(area, kAXValueAttribute as CFString, "" as CFTypeRef) == .success {
        Thread.sleep(forTimeInterval: 0.05)
        if readText(area: area).isEmpty { return true }
    }
    return false
}

func emitJSON(_ payload: [String: Any]) {
    if let data = try? JSONSerialization.data(withJSONObject: payload, options: []),
       let line = String(data: data, encoding: .utf8) {
        print(line)
        fflush(stdout)
    }
}

final class LiveAudioPlayer {
    private var queue: AudioQueueRef?
    private let lock = NSLock()
    private var inflight = 0
    private var started = false

    init?() {
        var asbd = AudioStreamBasicDescription(
            mSampleRate: 16000.0,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kLinearPCMFormatFlagIsSignedInteger | kLinearPCMFormatFlagIsPacked,
            mBytesPerPacket: 2,
            mFramesPerPacket: 1,
            mBytesPerFrame: 2,
            mChannelsPerFrame: 1,
            mBitsPerChannel: 16,
            mReserved: 0
        )
        let selfPtr = Unmanaged.passUnretained(self).toOpaque()
        let status = AudioQueueNewOutput(&asbd, { userData, aq, buf in
            AudioQueueFreeBuffer(aq, buf)
            guard let userData else { return }
            let me = Unmanaged<LiveAudioPlayer>.fromOpaque(userData).takeUnretainedValue()
            me.lock.lock()
            me.inflight = max(0, me.inflight - 1)
            me.lock.unlock()
        }, selfPtr, nil, nil, 0, &queue)
        guard status == noErr, let queue else { return nil }
        AudioQueueSetParameter(queue, kAudioQueueParam_Volume, 1.0)
    }

    func enqueue(_ data: Data) {
        guard !data.isEmpty, let queue else { return }
        var buf: AudioQueueBufferRef?
        guard AudioQueueAllocateBuffer(queue, UInt32(data.count), &buf) == noErr, let buf else { return }
        data.copyBytes(to: buf.pointee.mAudioData.assumingMemoryBound(to: UInt8.self), count: data.count)
        buf.pointee.mAudioDataByteSize = UInt32(data.count)
        lock.lock()
        inflight += 1
        let needStart = !started
        if needStart { started = true }
        lock.unlock()
        if AudioQueueEnqueueBuffer(queue, buf, 0, nil) != noErr {
            AudioQueueFreeBuffer(queue, buf)
            lock.lock()
            inflight = max(0, inflight - 1)
            lock.unlock()
            return
        }
        if needStart {
            AudioQueueStart(queue, nil)
        }
    }

    var inflightCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return inflight
    }

    func flushAndStop() {
        guard let queue else { return }
        if started {
            AudioQueueFlush(queue)
        }
    }

    func dispose() {
        if let queue {
            AudioQueueStop(queue, true)
            AudioQueueDispose(queue, true)
            self.queue = nil
        }
    }
}

final class StdinPacketReader {
    private let lock = NSLock()
    private var chunks: [Data] = []
    private var finished = false
    private var closedUnexpectedly = false

    func start() {
        DispatchQueue.global(qos: .userInitiated).async {
            let stdinHandle = FileHandle.standardInput
            while true {
                guard let header = try? stdinHandle.read(upToCount: 4), header.count == 4 else {
                    self.lock.lock()
                    self.closedUnexpectedly = true
                    self.finished = true
                    self.lock.unlock()
                    return
                }
                let length = Int(UInt32(littleEndian: header.withUnsafeBytes { $0.load(as: UInt32.self) }))
                if length == 0 {
                    self.lock.lock()
                    self.finished = true
                    self.lock.unlock()
                    return
                }
                var buf = Data()
                while buf.count < length {
                    guard let part = try? stdinHandle.read(upToCount: length - buf.count), !part.isEmpty else {
                        self.lock.lock()
                        self.closedUnexpectedly = true
                        self.finished = true
                        self.lock.unlock()
                        return
                    }
                    buf.append(part)
                }
                self.lock.lock()
                self.chunks.append(buf)
                self.lock.unlock()
            }
        }
    }

    func popAll() -> ([Data], Bool, Bool) {
        lock.lock()
        defer { lock.unlock() }
        let out = chunks
        chunks.removeAll(keepingCapacity: true)
        return (out, finished, closedUnexpectedly)
    }
}

let outputSelector = kAudioHardwarePropertyDefaultOutputDevice
let inputSelector = kAudioHardwarePropertyDefaultInputDevice
if CommandLine.arguments.count == 4, CommandLine.arguments[1] == "--restore-devices",
   let output = AudioDeviceID(CommandLine.arguments[2]), let input = AudioDeviceID(CommandLine.arguments[3]) {
    let outputRestored = setDefaultDevice(outputSelector, output)
    let inputRestored = setDefaultDevice(inputSelector, input)
    exit(outputRestored && inputRestored ? 0 : 1)
}

let cfg = parseArgs()
guard let prevOut = defaultDevice(outputSelector), let prevIn = defaultDevice(inputSelector),
      let blackHoleID = findAudioDeviceID(named: cfg.audioDevice) else {
    emitJSON(["event": "error", "error": "audio_device_unavailable"])
    exit(1)
}
if cfg.probe {
    let (ready, error) = isMacReadyForStream(minIdle: cfg.minIdleSeconds, outputDevice: prevOut)
    emitJSON(["ready": ready, "error": error, "output": prevOut, "input": prevIn])
    exit(0)
}
guard !cfg.docName.isEmpty else {
    fputs("Usage: doubao_stream_feeder.swift --doc-name <name> [--hotkey ralt] | --probe\n", stderr)
    exit(2)
}
let prevSource = TISCopyCurrentKeyboardInputSource()?.takeRetainedValue()
let (ready, readyErr) = isMacReadyForStream(minIdle: cfg.minIdleSeconds, outputDevice: prevOut)
guard ready else {
    emitJSON(["event": "error", "error": readyErr])
    exit(1)
}

guard let editor = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.TextEdit").first else {
    emitJSON(["event": "error", "error": "textedit_not_running"])
    exit(1)
}
let editorPid = editor.processIdentifier

func runStream() -> Int32 {
    guard let area0 = focusedTextArea(editorPid: editorPid, docName: cfg.docName) else {
        emitJSON(["event": "error", "error": "textedit_not_focused"])
        return 1
    }
    guard clearTextArea(area: area0) else {
        emitJSON(["event": "error", "error": "failed_to_clear"])
        return 1
    }

    let reader = StdinPacketReader()
    reader.start()

    guard let player = LiveAudioPlayer() else {
        emitJSON(["event": "error", "error": "audio_queue_init_failed"])
        return 1
    }
    defer {
        player.dispose()
        setDefaultDevice(outputSelector, prevOut)
        setDefaultDevice(inputSelector, prevIn)
        if let prevSource {
            _ = TISSelectInputSource(prevSource)
        }
    }

    guard selectDoubaoInputSource() else {
        emitJSON(["event": "error", "error": "doubao_source_unavailable"])
        return 1
    }
    guard setDefaultDevice(outputSelector, blackHoleID), setDefaultDevice(inputSelector, blackHoleID) else {
        emitJSON(["event": "error", "error": "blackhole_switch_failed"])
        return 1
    }

    if !waitForDeviceRunning(blackHoleID, expected: false, timeoutSeconds: 1.0),
       cfg.hotkey == "ralt" || cfg.hotkey == "right-option" {
        stopVoiceCapture(hotkey: cfg.hotkey)
        _ = waitForDeviceRunning(blackHoleID, expected: false, timeoutSeconds: 1.0)
    }

    for down in [true, false] {
        CGEvent(keyboardEventSource: nil, virtualKey: 124, keyDown: down)?.postToPid(editorPid)
    }

    guard focusedTextArea(editorPid: editorPid, docName: cfg.docName) != nil else {
        emitJSON(["event": "error", "error": "focus_lost_before_start"])
        return 1
    }

    startVoiceCapture(hotkey: cfg.hotkey)
    if !waitForDeviceRunning(blackHoleID, expected: true, timeoutSeconds: 1.5),
       cfg.hotkey == "ralt" || cfg.hotkey == "right-option" {
        startVoiceCapture(hotkey: cfg.hotkey)
        _ = waitForDeviceRunning(blackHoleID, expected: true, timeoutSeconds: 1.0)
    }
    guard isAudioDeviceRunning(blackHoleID) == true else {
        emitJSON(["event": "error", "error": "doubao_capture_not_started"])
        return 1
    }
    emitJSON(["event": "ready"])

    var last = ""
    var lastChangeAt = Date()
    var lastSyntheticAt = Date()
    var finishSeenAt: Date? = nil
    var flushedAudio = false
    var playbackDoneAt: Date? = nil

    while true {
        if cfg.idleAbort && Date().timeIntervalSince(lastSyntheticAt) > 1.8 && sessionIdleSeconds() < 1.2 {
            if focusedTextArea(editorPid: editorPid, docName: cfg.docName) != nil {
                stopVoiceCapture(hotkey: cfg.hotkey)
            }
            emitJSON(["event": "error", "error": "user_activity_detected"])
            return 1
        }
        guard let curArea = focusedTextArea(editorPid: editorPid, docName: cfg.docName) else {
            emitJSON(["event": "error", "error": "focus_lost"])
            return 1
        }

        let (batch, eof, broken) = reader.popAll()
        if broken {
            stopVoiceCapture(hotkey: cfg.hotkey)
            emitJSON(["event": "error", "error": "stdin_closed"])
            return 1
        }
        for chunk in batch {
            player.enqueue(chunk)
        }
        if eof && finishSeenAt == nil {
            finishSeenAt = Date()
        }
        if eof && !flushedAudio {
            flushedAudio = true
            player.flushAndStop()
        }

        let value = readText(area: curArea)
        if value != last {
            last = value
            lastChangeAt = Date()
            emitJSON(["event": "partial", "text": value])
        }

        if flushedAudio && player.inflightCount == 0 {
            playbackDoneAt = Date()
            break
        }
        Thread.sleep(forTimeInterval: 0.03)
    }

    Thread.sleep(forTimeInterval: 0.15)
    guard focusedTextArea(editorPid: editorPid, docName: cfg.docName) != nil else {
        emitJSON(["event": "error", "error": "focus_lost_before_stop"])
        return 1
    }
    lastSyntheticAt = Date()
    stopVoiceCapture(hotkey: cfg.hotkey)
    _ = waitForDeviceRunning(blackHoleID, expected: false, timeoutSeconds: 1.2)

    let postDeadline = Date().addingTimeInterval(cfg.postWaitSeconds)
    while Date() < postDeadline {
        if cfg.idleAbort && Date().timeIntervalSince(lastSyntheticAt) > 1.8 && sessionIdleSeconds() < 1.2 {
            emitJSON(["event": "error", "error": "user_activity_detected"])
            return 1
        }
        guard let curArea = focusedTextArea(editorPid: editorPid, docName: cfg.docName) else {
            emitJSON(["event": "error", "error": "focus_lost_after_stop"])
            return 1
        }
        let value = readText(area: curArea)
        if value != last {
            last = value
            lastChangeAt = Date()
            emitJSON(["event": "partial", "text": value])
        }
        if !last.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty &&
            Date().timeIntervalSince(lastChangeAt) >= cfg.stableSeconds {
            break
        }
        Thread.sleep(forTimeInterval: 0.1)
    }

    let final = last.trimmingCharacters(in: .whitespacesAndNewlines)
    let sinceFinishMs = finishSeenAt.map { Int((Date().timeIntervalSince($0) * 1000).rounded()) } ?? 0
    let sincePlayEndMs = playbackDoneAt.map { Int((Date().timeIntervalSince($0) * 1000).rounded()) } ?? 0
    emitJSON([
        "event": "final",
        "text": final,
        "since_finish_ms": sinceFinishMs,
        "since_playback_end_ms": sincePlayEndMs,
        "error": final.isEmpty ? "empty_doubao_output" : NSNull(),
    ])
    return final.isEmpty ? 1 : 0
}

exit(runStream())
