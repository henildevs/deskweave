// A try, not a part of the program: the hand, and the eyes, of the test in try/drag.rs.
import AppKit
import ApplicationServices

setvbuf(stdout, nil, _IOLBF, 0)
let args = CommandLine.arguments

/// A program with the keyboard. It says each key that it gets.
func other() {
    let app = NSApplication.shared
    app.setActivationPolicy(.regular)
    let top = NSScreen.screens[0].frame
    let area = NSRect(x: top.maxX - 460, y: top.height - 230, width: 200, height: 150)
    let window = NSWindow(contentRect: area, styleMask: [.titled], backing: .buffered, defer: false)
    window.title = "Other"
    window.makeKeyAndOrderFront(nil)
    NSEvent.addLocalMonitorForEvents(matching: [.keyDown]) { print("key \($0.keyCode)"); return nil }
    app.activate(ignoringOtherApps: true)
    Thread.detachNewThread { while readLine() != nil {}; exit(0) }
    app.run()
}

func rest(_ ms: Double) { usleep(UInt32(ms * 1000)) }
let source = CGEventSource(stateID: .hidSystemState)!
var hand = CGPoint(x: 5, y: 5)
let screen = CGDisplayBounds(CGMainDisplayID())

func mouse(_ kind: CGEventType, _ to: CGPoint, _ dx: Double? = nil) {
    let e = CGEvent(mouseEventSource: source, mouseType: kind, mouseCursorPosition: to, mouseButton: .left)!
    e.setIntegerValueField(.mouseEventDeltaX, value: Int64(dx ?? to.x - hand.x))
    e.setIntegerValueField(.mouseEventDeltaY, value: Int64(to.y - hand.y))
    if kind == .leftMouseDown || kind == .leftMouseUp { e.setIntegerValueField(.mouseEventClickState, value: 1) }
    hand = to
    e.post(tap: .cghidEventTap)
}
func glide(_ kind: CGEventType, _ to: CGPoint) {
    let from = hand, n = max(1, Int(hypot(to.x - from.x, to.y - from.y) / 14))
    for i in 1...n {
        let k = Double(i) / Double(n)
        mouse(kind, CGPoint(x: (from.x + (to.x - from.x) * k).rounded(), y: (from.y + (to.y - from.y) * k).rounded()))
        rest(8)
    }
}

func attribute(_ e: AXUIElement, _ name: String) -> AnyObject? {
    var v: AnyObject?
    return AXUIElementCopyAttributeValue(e, name as CFString, &v) == .success ? v : nil
}
func frame(_ e: AXUIElement) -> CGRect? {
    guard let p = attribute(e, "AXPosition"), let s = attribute(e, "AXSize") else { return nil }
    var at = CGPoint.zero, size = CGSize.zero
    AXValueGetValue(p as! AXValue, .cgPoint, &at); AXValueGetValue(s as! AXValue, .cgSize, &size)
    return CGRect(origin: at, size: size)
}
func window(_ title: String) -> AXUIElement? {
    guard let app = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.finder").first else { return nil }
    let finder = AXUIElementCreateApplication(app.processIdentifier)
    return (attribute(finder, "AXWindows") as? [AXUIElement] ?? []).first { attribute($0, "AXTitle") as? String == title }
}
func find(_ e: AXUIElement, _ name: String, _ depth: Int = 0) -> CGRect? {
    let role = attribute(e, "AXRole") as? String ?? ""
    let names = ["AXFilename", "AXTitle", "AXValue", "AXDescription"].compactMap { attribute(e, $0) as? String }
    if ["AXImage", "AXTextField", "AXStaticText"].contains(role), names.contains(name) { return frame(e) }
    if depth > 14 { return nil }
    for child in attribute(e, "AXChildren") as? [AXUIElement] ?? [] { if let r = find(child, name, depth + 1) { return r } }
    return nil
}
@discardableResult func shell(_ s: String) -> String {
    let p = Process(), o = Pipe()
    p.executableURL = URL(fileURLWithPath: "/bin/bash"); p.arguments = ["-c", s]
    p.standardOutput = o; p.standardError = o
    try! p.run()
    let d = o.fileHandleForReading.readDataToEndOfFile()
    p.waitUntilExit()
    return String(decoding: d, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
}
let level = Int(CGWindowLevelForKey(.draggingWindow))
func pictures() -> Int {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    return all.filter { $0[kCGWindowLayer as String] as? Int == level }.count
}

func open(_ dir: String, _ r: CGRect) -> String {
    let title = (dir as NSString).lastPathComponent
    shell("open '\(dir)'")
    for _ in 0..<60 { if window(title) != nil { break }; rest(500) }
    guard let w = window(title) else { return "no window" }
    var at = r.origin, size = r.size
    AXUIElementSetAttributeValue(w, "AXSize" as CFString, AXValueCreate(.cgSize, &size)!)
    AXUIElementSetAttributeValue(w, "AXPosition" as CFString, AXValueCreate(.cgPoint, &at)!)
    rest(500)
    return "\(frame(w) ?? .zero)"
}

func answer(_ w: [String]) -> String {
    let n = w.dropFirst().compactMap(Double.init)
    let at = n.count >= 2 ? CGPoint(x: n[0], y: n[1]) : hand
    switch w[0] {
    case "wake":
        shell("open -a Finder"); rest(1500)
        for _ in 0..<12 {
            let said = shell("osascript -e 'with timeout of 15 seconds' -e 'tell application \"Finder\" to close every window' -e 'end timeout' 2>&1")
            if !said.contains("error") { return "awake" }
            rest(2000)
        }
        return "asleep"
    case "size": return "\(Int(screen.width)) \(Int(screen.height))"
    case "open": return open(w[1], CGRect(x: n[0], y: n[1], width: n[2], height: n[3]))
    case "icon":
        for _ in 0..<60 {
            if let f = window(w[1]), let r = find(f, w[2]) { return "\(Int(r.midX)) \(Int(min(r.midY, r.minY + 30)))" }
            rest(100)
        }
        return "none"
    case "move": glide(.mouseMoved, at)
    case "down": mouse(.leftMouseDown, at); rest(80)
    case "up": mouse(.leftMouseUp, at)
    case "drag": glide(.leftMouseDragged, at)
    // As a hand that pushes on against the edge.
    case "push": for _ in 0..<Int(n[0]) { mouse(.leftMouseDragged, CGPoint(x: screen.width - 1, y: hand.y), 12); rest(10) }
    case "pictures": return "\(pictures())"
    case "held": return "\(CGEventSource.buttonState(.hidSystemState, button: .left))"
    case "shot": shell("screencapture -x '\(w[1])'")
    default: return "what?"
    }
    return "ok"
}

if args[1] == "other" { other() } else {
    while let line = readLine() { autoreleasepool { print(answer(line.split(separator: " ").map(String.init))) } }
}
