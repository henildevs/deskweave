// A try, not a part of Deskweave: what macOS does with a drag when Escape is posted.
//   drag app <name> <x> <y> <w> <h>    a program with a window: a source and a target of drags
//   drag read <drag|general> <file>    reads a pasteboard and writes down what it got
//   drag run <folder>                  the hand and the eyes
import AppKit
import ApplicationServices

setvbuf(stdout, nil, _IOLBF, 0)
let args = CommandLine.arguments
func ms() -> Double { Double(DispatchTime.now().uptimeNanoseconds) / 1e6 }
func f(_ x: Double) -> String { String(format: "%.1f", x) }

// ---------------------------------------------------------------- the program

final class Pad: NSView, NSDraggingSource {
    var mode = "file", path = "", began = false, clear = false
    func tell(_ s: String) { print("\(ms()) \(s)") }

    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    // As file managers do: a press on something that can be dragged does not bring the window up.
    override func shouldDelayWindowOrdering(for event: NSEvent) -> Bool { true }
    override func mouseDown(with event: NSEvent) { NSApp.preventWindowOrdering(); began = false }
    override func mouseDragged(with event: NSEvent) {
        if began { return }
        began = true
        let what: NSPasteboardWriting = mode == "text" ? "some words" as NSString : URL(fileURLWithPath: path) as NSURL
        let item = NSDraggingItem(pasteboardWriter: what)
        let picture = NSImage(size: NSSize(width: 32, height: 32), flipped: false) { NSColor.red.setFill(); $0.fill(); return true }
        let at = convert(event.locationInWindow, from: nil)
        item.setDraggingFrame(NSRect(x: at.x - 16, y: at.y - 16, width: 32, height: 32), contents: picture)
        beginDraggingSession(with: [item], event: event, source: self)
        tell("began")
    }
    func draggingSession(_ s: NSDraggingSession, sourceOperationMaskFor c: NSDraggingContext) -> NSDragOperation { [.copy, .move, .generic] }
    func draggingSession(_ s: NSDraggingSession, endedAt p: NSPoint, operation: NSDragOperation) {
        tell("ended:\(operation.rawValue)")
    }
    override func draggingEntered(_ i: NSDraggingInfo) -> NSDragOperation { tell("entered"); return .copy }
    override func draggingExited(_ i: NSDraggingInfo?) { tell("exited") }
    override func performDragOperation(_ i: NSDraggingInfo) -> Bool { tell("dropped"); return true }
    override func keyDown(with event: NSEvent) {}
    override func draw(_ r: NSRect) { if !clear { NSColor.lightGray.setFill(); r.fill() } }
}

func program() {
    let app = NSApplication.shared
    // The one that catches: nearly nothing to see, above all others, never in front.
    let catches = args[2] == "Catcher"
    app.setActivationPolicy(catches ? .accessory : .regular)
    let n = args[3...6].map { Double($0)! }
    let top = NSScreen.screens[0].frame.height
    let area = NSRect(x: n[0], y: top - n[1] - n[3], width: n[2], height: n[3] - 28)
    let window = catches ? NSPanel(contentRect: area, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        : NSWindow(contentRect: area, styleMask: [.titled], backing: .buffered, defer: false)
    window.title = args[2]
    let pad = Pad()
    window.contentView = pad
    pad.registerForDraggedTypes([.fileURL])
    if catches {
        pad.clear = true
        window.isOpaque = false
        window.backgroundColor = NSColor(white: 0, alpha: 0.02)
        window.hasShadow = false
        window.level = .popUpMenu
    } else { window.makeKeyAndOrderFront(nil) }
    window.makeFirstResponder(pad)
    NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp]) {
        pad.tell(($0.type == .keyDown ? "down" : "up") + ":\($0.keyCode)")
        return $0
    }
    Thread.detachNewThread {
        while let line = readLine() {
            let w = line.split(separator: " ", maxSplits: 1).map(String.init)
            DispatchQueue.main.async {
                switch w[0] {
                case "front": app.activate(ignoringOtherApps: true); window.makeKeyAndOrderFront(nil)
                case "show": window.orderFrontRegardless(); pad.tell("shown")
                case "hide": window.orderOut(nil)
                default: pad.mode = w[0]; pad.path = w.count > 1 ? w[1] : ""
                }
            }
        }
        exit(0)
    }
    app.run()
}

func reading() {
    let board = args[2] == "drag" ? NSPasteboard(name: .drag) : .general
    var out = ""
    if #available(macOS 15.4, *) { out += "behaviour=\(board.accessBehavior.rawValue) " }
    let a = ms()
    let types = board.types ?? []
    let b = ms()
    let urls = board.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
    let c = ms()
    let raw = board.pasteboardItems?.first?.string(forType: .fileURL) ?? "-"
    let text = board.string(forType: .string) ?? "-"
    out += "count=\(board.changeCount) types=\(types.count) in \(f(b - a)) ms, urls=\(urls.count) in \(f(c - b)) ms, "
    out += "file=\(urls.first?.lastPathComponent ?? "-") raw=\(raw.hasPrefix("file:///.file/id=") ? "id" : raw.prefix(8) + "...") text=\(text.prefix(12))\n"
    try! out.write(toFile: args[3], atomically: true, encoding: .utf8)
}

// ---------------------------------------------------------------- the hand

let hidSource = CGEventSource(stateID: .hidSystemState)!
let leftDown = { CGEventSource.buttonState(.hidSystemState, button: .left) }
let leftDownAll = { CGEventSource.buttonState(.combinedSessionState, button: .left) }
var hand = CGPoint(x: 5, y: 5)

func mouse(_ kind: CGEventType, _ to: CGPoint) {
    let e = CGEvent(mouseEventSource: hidSource, mouseType: kind, mouseCursorPosition: to, mouseButton: .left)!
    e.setIntegerValueField(.mouseEventDeltaX, value: Int64(to.x - hand.x))
    e.setIntegerValueField(.mouseEventDeltaY, value: Int64(to.y - hand.y))
    if kind == .leftMouseDown || kind == .leftMouseUp { e.setIntegerValueField(.mouseEventClickState, value: 1) }
    hand = to
    e.post(tap: .cghidEventTap)
}
func rest(_ t: Double) { if t > 0 { usleep(UInt32(t * 1000)) } }
func glide(_ kind: CGEventType, _ to: CGPoint) {
    let from = hand
    let n = max(1, Int(hypot(to.x - from.x, to.y - from.y) / 14))
    for i in 1...n {
        let k = Double(i) / Double(n)
        mouse(kind, CGPoint(x: (from.x + (to.x - from.x) * k).rounded(), y: (from.y + (to.y - from.y) * k).rounded()))
        rest(8)
    }
}
func click(_ at: CGPoint) {
    mouse(.mouseMoved, at); rest(30); mouse(.leftMouseDown, at); rest(40); mouse(.leftMouseUp, at); rest(250)
}
func key(_ code: UInt16, _ down: Bool, flags: CGEventFlags? = nil) {
    let e = CGEvent(keyboardEventSource: hidSource, virtualKey: code, keyDown: down)!
    if let flags { e.flags = flags }
    e.post(tap: .cghidEventTap)
}

// ---------------------------------------------------------------- the eyes

let dragLevel = Int(CGWindowLevelForKey(.draggingWindow))
struct Seen: Equatable { var level = 0, count = 0, hid = false, all = false, others = "", x = 0, y = 0, pid: pid_t = 0, wide = 0 }

final class Eyes {
    private let lock = NSLock()
    private var log: [(Double, Seen)] = []
    private var costs: [Double] = []
    func start() {
        Thread.detachNewThread { [self] in
            let board = NSPasteboard(name: .drag)
            while true {
                autoreleasepool {
                    let t = ms()
                    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
                    let cost = ms() - t
                    var now = Seen()
                    var others: [String] = []
                    for w in list {
                        let layer = w[kCGWindowLayer as String] as? Int ?? 0
                        if layer == dragLevel {
                            now.level += 1
                            now.pid = w[kCGWindowOwnerPID as String] as? pid_t ?? 0
                            let b = w[kCGWindowBounds as String] as? [String: Double] ?? [:]
                            now.x = Int(b["X"] ?? 0); now.y = Int(b["Y"] ?? 0); now.wide = Int(b["Width"] ?? 0)
                        }
                        if layer > 0 { others.append("\(layer)/\(w[kCGWindowOwnerName as String] as? String ?? "?")" + (layer == dragLevel ? "[\(now.x),\(now.y) \(now.wide)]" : "")) }
                    }
                    now.others = Dictionary(grouping: others) { $0 }.map { "\($0.key)x\($0.value.count)" }.sorted().joined(separator: ",").replacingOccurrences(of: " ", with: "_")
                    now.count = board.changeCount
                    now.hid = leftDown(); now.all = leftDownAll()
                    lock.lock()
                    costs.append(cost)
                    if log.last?.1 != now { log.append((ms(), now)) }
                    lock.unlock()
                }
                usleep(pause)
            }
        }
    }
    func clear() { lock.lock(); log = log.suffix(1); costs = []; lock.unlock() }
    func get() -> [(Double, Seen)] { lock.lock(); defer { lock.unlock() }; return log }
    func now() -> Seen { get().last?.1 ?? Seen() }
    func cost() -> (Double, Double) {
        lock.lock(); defer { lock.unlock() }
        let s = costs.sorted()
        return s.isEmpty ? (0, 0) : (s[s.count / 2], s.last!)
    }
}
var pause: UInt32 = 5000
let eyes = Eyes()

final class Child {
    let process = Process(), input = Pipe(), name: String
    private let lock = NSLock()
    private var lines: [(Double, String)] = []
    init(_ name: String, _ frame: CGRect) {
        self.name = name
        let output = Pipe()
        let bundled = "\(args[2])/\(name).app/Contents/MacOS/\(name)"
        process.executableURL = URL(fileURLWithPath: FileManager.default.fileExists(atPath: bundled) ? bundled : args[0])
        process.arguments = ["app", name] + [frame.minX, frame.minY, frame.width, frame.height].map { "\(Int($0))" }
        process.standardInput = input
        process.standardOutput = output
        try! process.run()
        Thread.detachNewThread { [self] in
            var rest = ""
            while true {
                let data = output.fileHandleForReading.availableData
                if data.isEmpty { return }
                rest += String(decoding: data, as: UTF8.self)
                while let end = rest.firstIndex(of: "\n") {
                    let w = rest[..<end].split(separator: " ", maxSplits: 1)
                    rest = String(rest[rest.index(after: end)...])
                    if w.count == 2, let t = Double(w[0]) { lock.lock(); lines.append((t, String(w[1]))); lock.unlock() }
                }
            }
        }
    }
    func set(_ s: String) { input.fileHandleForWriting.write(Data((s + "\n").utf8)); rest(60) }
    func said(since t: Double) -> [(Double, String)] { lock.lock(); defer { lock.unlock() }; return lines.filter { $0.0 >= t } }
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
func finder() -> AXUIElement? {
    NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.finder").first.map { AXUIElementCreateApplication($0.processIdentifier) }
}
func finderWindow(_ title: String) -> AXUIElement? {
    guard let finder = finder() else { return nil }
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
func tree(_ e: AXUIElement, _ depth: Int = 0) {
    let role = attribute(e, "AXRole") as? String ?? "?"
    let names = ["AXFilename", "AXTitle", "AXValue", "AXDescription"].compactMap { attribute(e, $0) as? String }
    print("TREE \(String(repeating: " ", count: depth))\(role) \(names) \(frame(e) ?? .zero)")
    if depth < 12 { for child in attribute(e, "AXChildren") as? [AXUIElement] ?? [] { tree(child, depth + 1) } }
}
var names: [pid_t: String] = [:]
func front() -> String {
    guard let app = attribute(AXUIElementCreateSystemWide(), "AXFocusedApplication") else { return "?" }
    var pid: pid_t = 0
    AXUIElementGetPid(app as! AXUIElement, &pid)
    return names[pid] ?? (attribute(app as! AXUIElement, "AXTitle") as? String) ?? "?"
}
func places() -> String {
    (CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? [])
        .filter { $0[kCGWindowLayer as String] as? Int == 0 }.map { "\($0[kCGWindowNumber as String] ?? 0)\($0[kCGWindowBounds as String] ?? 0)" }.sorted().joined()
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

// ---------------------------------------------------------------- the cases

struct Case {
    var name: String
    var own = false            // the drag comes from our program, else from Finder
    var other = false          // a third program is in front when the button goes down
    var tab = false            // ahead by Cmd and Tab, else by `open`, as a program that comes up by itself
    var ahead: String? = nil   // brought to the front during the drag: "third" or "source"
    var toPid = false          // Escape goes to the program that owns the picture of the drag
    var caught = false         // edge: no Escape, a window of ours comes up there and takes the drop
    var escape = true
    var modifier: (UInt16, CGEventFlags)? = nil
    var bare = false           // Escape without the flags of the held modifier
    var hold = 600.0           // ms from Escape to the release
    var early = false          // the button goes up right before Escape
    var overThird = false      // the pointer stands on the third program, not on the Finder window
    var edge = false           // as Deskweave would: push at the edge, Escape, wait for the sign, then go to the middle
    var wander = false         // the drag goes on for a while, all over the screen
}

func running() {
    let root = args[2], fm = FileManager.default
    let from = root + "/from-here", to = root + "/to-there", ours = root + "/ours"
    for d in [from, to, ours] { try! fm.createDirectory(atPath: d, withIntermediateDirectories: true) }
    fm.createFile(atPath: from + "/one.txt", contents: Data("one".utf8))
    fm.createFile(atPath: ours + "/two.txt", contents: Data("two".utf8))
    let screen = CGDisplayBounds(CGMainDisplayID())
    let (w, h) = (screen.width, screen.height)
    print("INFO screen \(Int(w))x\(Int(h)) level \(dragLevel) trusted \(AXIsProcessTrusted()) post \(CGPreflightPostEventAccess()) macOS \(ProcessInfo.processInfo.operatingSystemVersionString)")
    let middle = CGPoint(x: (w / 2).rounded(), y: (h / 2).rounded())
    // The target is in the middle of the screen: there the pointer waits after a crossing.
    let a = CGRect(x: 10, y: 50, width: 480, height: 330)
    let b = CGRect(x: middle.x - 320, y: middle.y - 130, width: 540, height: 330)
    shell("open -a Finder"); rest(1500)
    // On a fresh runner Finder answers nobody for a while.
    for _ in 0..<12 {
        let t = ms()
        let said = shell("osascript -e 'with timeout of 15 seconds' -e 'tell application \"Finder\" to close every window' -e 'end timeout' 2>&1")
        var role: AnyObject?
        let e = finder().map { AXUIElementCopyAttributeValue($0, "AXRole" as CFString, &role).rawValue } ?? -1
        print("INFO Finder after \(Int(ms() - t)) ms: \(said) accessibility \(e)")
        if !said.contains("error"), e == 0 { break }
        rest(2000)
    }
    // Two windows, put in place through accessibility: Finder hangs when a script hides its toolbar.
    for (dir, r) in [(from, a), (to, b)] {
        shell("open '\(dir)'")
        let title = (dir as NSString).lastPathComponent
        for _ in 0..<60 { if finderWindow(title) != nil { break }; rest(500) }
        guard let window = finderWindow(title) else { print("FAIL no window \(title)"); shell("screencapture -x \(root)/shot-start.png"); exit(1) }
        var at = r.origin, size = r.size
        let e1 = AXUIElementSetAttributeValue(window, "AXSize" as CFString, AXValueCreate(.cgSize, &size)!)
        let e2 = AXUIElementSetAttributeValue(window, "AXPosition" as CFString, AXValueCreate(.cgPoint, &at)!)
        rest(500)
        print("INFO window \(title) set \(e1.rawValue) \(e2.rawValue) is \(frame(window) ?? .zero)")
    }
    rest(1500)
    let own = Child("Source", CGRect(x: 10, y: 400, width: 300, height: 250))
    let third = Child("Third", CGRect(x: w - 260, y: 50, width: 200, height: 180))
    let catcher = Child("Catcher", CGRect(x: w - 60, y: middle.y - 100, width: 60, height: 228))
    names[own.process.processIdentifier] = "source"; names[third.process.processIdentifier] = "third"; names[catcher.process.processIdentifier] = "catcher"
    rest(2500)
    eyes.start()
    rest(300)
    let ownPad = CGPoint(x: 150, y: 560), ownTitle = CGPoint(x: 150, y: 412), thirdTitle = CGPoint(x: w - 120, y: 62)
    let thirdPad = CGPoint(x: w - 160, y: 160)
    own.set("file \(ours)/two.txt")
    shell("screencapture -x \(root)/shot-start.png")
    guard let window = finderWindow("from-here"), find(window, "one.txt") != nil else {
        print("FAIL no icon in the Finder window"); if let x = finder() { tree(x) }; exit(1)
    }
    print("INFO icon \(find(window, "one.txt")!) windows \(frame(window)!) \(frame(finderWindow("to-there")!)!) middle \(middle)")

    let place = frame(window)!
    let finderEmpty = CGPoint(x: place.maxX - 50, y: place.maxY - 50), finderTitle = CGPoint(x: place.minX + 110, y: place.minY + 8)
    func reset() {
        for name in try! fm.contentsOfDirectory(atPath: to) {
            if name == "one.txt", !fm.fileExists(atPath: from + "/one.txt") { try! fm.moveItem(atPath: to + "/one.txt", toPath: from + "/one.txt") }
            else { try! fm.removeItem(atPath: to + "/" + name) }
        }
    }
    func restore() { if !fm.fileExists(atPath: ours + "/two.txt") { fm.createFile(atPath: ours + "/two.txt", contents: Data("two".utf8)) } }
    func icon() -> CGPoint? {
        for _ in 0..<60 {
            if let w = finderWindow("from-here"), let r = find(w, "one.txt") { return CGPoint(x: r.midX.rounded(), y: min(r.midY, r.minY + 30).rounded()) }
            rest(100)
        }
        return nil
    }
    func bring(_ c: Case) {
        click(c.other ? thirdTitle : c.own ? ownTitle : finderEmpty)
    }

    func trial(_ c: Case, _ i: Int, shot: String? = nil) {
        reset(); restore(); rest(350)
        guard let start = c.own ? ownPad : icon() else { print("R \(c.name) \(i) NO ICON"); return }
        bring(c)
        let ahead = front()
        eyes.clear()
        let before = eyes.now()
        let t = ms()
        mouse(.mouseMoved, start); rest(40)
        let tDown = ms()
        mouse(.leftMouseDown, start); rest(80)
        let goal = c.edge ? CGPoint(x: w - 1, y: middle.y) : c.overThird ? thirdPad : CGPoint(x: middle.x + 40, y: middle.y + 60)
        glide(.leftMouseDragged, goal)
        func jiggle(_ n: Int) {
            // Whole steps of 20 ms, like a hand that is never quite still.
            let d: CGFloat = c.edge ? 0 : CGFloat(n % 2)
            mouse(.leftMouseDragged, CGPoint(x: goal.x - d, y: goal.y + CGFloat(n % 2)))
        }
        // This Mac is slow: wait until the drag is really there, and then a bit more.
        var k = 0
        while eyes.now().level == 0, ms() < tDown + 8000 { jiggle(k); k += 1; rest(20) }
        for n in 0..<15 { jiggle(n); rest(20) }
        if c.wander {
            for p in [thirdPad, CGPoint(x: w - 1, y: 300), CGPoint(x: w - 1, y: h - 160), CGPoint(x: 400, y: h - 160), ownPad, goal] { glide(.leftMouseDragged, p); rest(60) }
        }
        if let who = c.ahead {
            for k in 0..<(c.tab ? 4 : 0) {
                if k == 1, let shot { shell("screencapture -x \(root)/\(shot)-tab.png") }
                for n in 0..<15 { jiggle(n); rest(20) }
                if front() == who { break }
                key(55, true); rest(40); key(48, true, flags: .maskCommand); key(48, false, flags: .maskCommand); rest(40); key(55, false)
                for n in 0..<15 { jiggle(n); rest(20) }
            }
        }
        if let who = c.ahead, !c.tab {
            for _ in 0..<3 {
                if front() == who { break }
                shell("open '\(root)/\(who == "third" ? "Third" : "Source").app'")
                for n in 0..<30 { if front() == who { break }; jiggle(n); rest(20) }
            }
            for n in 0..<10 { jiggle(n); rest(20) }
        }
        if let m = c.modifier { key(m.0, true); rest(60) }
        let dragging = eyes.now()
        if let shot { shell("screencapture -x \(root)/\(shot)-before.png") }
        let ahead2 = front()
        let flags = CGEventSource.flagsState(.hidSystemState).rawValue & 0xff0000, flagsAll = CGEventSource.flagsState(.combinedSessionState).rawValue & 0xff0000

        // Escape
        var tUp = 0.0
        if c.early { tUp = ms(); mouse(.leftMouseUp, goal) }
        let pid = dragging.pid
        func escape(_ down: Bool) {
            if c.toPid {
                let e = CGEvent(keyboardEventSource: hidSource, virtualKey: 53, keyDown: down)!
                if c.bare { e.flags = [] }
                e.postToPid(pid)
            }
            else { key(53, down, flags: c.bare ? CGEventFlags() : nil) }
        }
        let held0 = leftDown()
        let t0 = ms()
        if c.escape { escape(true) }
        let held1 = leftDown()
        if c.escape { escape(false) }
        var sign = -1.0
        if c.caught {
            catcher.set("show")
            let end = t0 + 1000
            while ms() < end, !catcher.said(since: t0).contains(where: { $0.1 == "entered" }) { mouse(.leftMouseDragged, goal); rest(5) }
            tUp = ms()
            mouse(.leftMouseUp, goal)
            while ms() < tUp + 2000, eyes.now().level > 0 { rest(2) }
            sign = ms() - tUp
            catcher.set("hide")
        } else if c.edge {
            // Until no window is at the level of drags, one second at most. Without Escape it never comes.
            let end = t0 + (c.escape ? 1000 : 300)
            while ms() < end {
                let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
                let picture = list.first { $0[kCGWindowLayer as String] as? Int == dragLevel }
                if picture == nil { sign = ms() - t0; break }
                mouse(.leftMouseDragged, goal)
                rest(5)
            }
            CGAssociateMouseAndMouseCursorPosition(0)
            CGWarpMouseCursorPosition(middle)
            hand = middle
            for n in 0..<10 { mouse(.leftMouseDragged, CGPoint(x: middle.x + CGFloat(n % 2), y: middle.y)); rest(10) }
            tUp = ms()
            mouse(.leftMouseUp, middle)
            CGAssociateMouseAndMouseCursorPosition(1)
        } else if !c.early {
            if c.hold >= 100 {
                var n = 0
                while ms() < t0 + c.hold { jiggle(n); n += 1; rest(20) }
            } else { while ms() < t0 + c.hold {} }
            tUp = ms()
            mouse(.leftMouseUp, goal)
        }
        if let shot { shell("screencapture -x \(root)/\(shot)-after.png") }
        if let m = c.modifier { rest(60); key(m.0, false) }
        rest(900)
        k = 0
        while eyes.now().level > 0, k < 100 { rest(50); k += 1 }
        rest(200)

        // What came of it.
        let name = c.own ? "two.txt" : "one.txt"
        let there = fm.fileExists(atPath: to + "/" + name)
        let here = fm.fileExists(atPath: (c.own ? ours : from) + "/" + name)
        let log = eyes.get()
        let zero = c.escape ? t0 : tUp
        let on = log.first { $0.0 > tDown && $0.1.level > 0 }.map { $0.0 - tDown }
        var off: Double? = nil
        if on != nil { for (k, x) in log.enumerated() where k > 0 && x.1.level == 0 && log[k - 1].1.level > 0 { off = x.0 - zero } }
        // When the picture has left the pointer, and how far it was from its place before that.
        let still = log.last { $0.0 <= t0 }?.1 ?? Seen()
        let left = log.first { $0.0 > t0 && $0.1.level > 0 && hypot(Double($0.1.x - still.x), Double($0.1.y - still.y)) > 8 }.map { $0.0 - t0 }
        let gaps = zip(log, log.dropFirst()).filter { $0.1.level > 0 && $1.1.level == 0 }.count
        let counts = zip(log, log.dropFirst()).filter { $0.1.count != $1.1.count }.map { "\($1.1.count - $0.1.count)@\(f($1.0 - tDown))" }
        let bad = log.filter { $0.0 > tDown + 20 && $0.0 < tUp && !($0.1.hid && $0.1.all) }.count
        func words(_ x: Child) -> String { x.said(since: t).map { "\($0.1)@\(f($0.0 - zero))" }.joined(separator: ",") }
        let cost = eyes.cost()
        print("R \(c.name) \(i) file=\(there ? (here && !c.own ? "copied" : "moved") : "home") front=\(ahead)/\(ahead2) dragged=\(dragging.level)/\(dragging.count - before.count)"
            + " level=\(on.map(f) ?? "-")..\(off.map(f) ?? "never") ends=\(gaps) board=[\(counts.joined(separator: " "))] held=\(held0)/\(held1) wrong=\(bad) up=\(f(tUp - zero))"
            + (c.edge ? " sign=\(f(sign))" : "") + (c.caught ? " catcher=[\(words(catcher))]" : "") + " left=\(left.map(f) ?? "-") flags=\(String(flags, radix: 16))/\(String(flagsAll, radix: 16)) owner=\(names[pid] ?? "Finder?\(pid)")" + " cost=\(f(cost.0))/\(f(cost.1)) source=[\(words(own))] third=[\(words(third))]")
        if i == 1 {
            var last = ""
            for x in log { let bare = "\(x.1.level) " + x.1.others.replacingOccurrences(of: "\\[[^\\]]*\\]", with: "", options: .regularExpression); if bare != last { print("RAW \(c.name) \(f(x.0 - zero)) \(x.1.others)"); last = bare } }
        }
    }
    func many(_ c: Case, _ n: Int, shot: String? = nil) { for i in 1...n { trial(c, i, shot: i == 1 ? shot : nil) } }

    let only = args.count > 3 ? args[3] : "all"
    let n = only == "short" ? 1 : 10
    let groups = Set(args.dropFirst(4))
    func want(_ g: String) -> Bool { groups.isEmpty || groups.contains(g) }
    let option: (UInt16, CGEventFlags) = (58, .maskAlternate), command: (UInt16, CGEventFlags) = (55, .maskCommand)

    // Does the third program tell each key that it gets?
    for i in 1...n { click(thirdTitle); let t = ms(); key(53, true); key(53, false); rest(120); print("KEYS \(i) front=\(front()) third=\(third.said(since: t).map { $0.1 }) source=\(own.said(since: t).map { $0.1 })") }

    for own in [false, true] where want("esc") {
        let p = own ? "own" : "finder"
        if !want(p) { continue }
        if want("a") {
        many(Case(name: p + "-drop", own: own, escape: false), n, shot: p + "-drop")
        many(Case(name: p + "-esc", own: own), n, shot: p + "-esc")
        if own { many(Case(name: p + "-ahead-esc", own: own, ahead: "source"), n) }
        many(Case(name: p + "-behind-drop", own: own, other: true, escape: false), n)
        many(Case(name: p + "-behind-esc", own: own, other: true), n)
        many(Case(name: p + "-third-drop", own: own, other: true, ahead: "third", escape: false), n)
        many(Case(name: p + "-third-esc", own: own, other: true, ahead: "third"), n)
        many(Case(name: p + "-third-pid", own: own, other: true, ahead: "third", toPid: true), 2 * n)
        many(Case(name: p + "-over-third", own: own, overThird: true), n)
        many(Case(name: p + "-wander", own: own, escape: false, wander: true), n)
        // The same with eyes that look only ten times a second: do the eyes themselves slow it down?
        pause = 100_000
        many(Case(name: p + "-esc-slow-eyes", own: own), max(1, n / 2))
        pause = 5000
        }
        if want("c") {
        many(Case(name: p + "-edge-third", own: own, other: true, ahead: "third", edge: true), n, shot: p + "-edge-third")
        many(Case(name: p + "-edge-third-pid", own: own, other: true, ahead: "third", toPid: true, edge: true), n)
        many(Case(name: p + "-edge-third-pid-bare", own: own, other: true, ahead: "third", toPid: true, bare: true, edge: true), n)
        many(Case(name: p + "-caught", own: own, other: true, ahead: "third", caught: true, escape: false, edge: true), n)
        many(Case(name: p + "-edge-tab-pid", own: own, other: true, tab: true, ahead: "third", toPid: true, edge: true), n / 2, shot: p + "-edge-tab")
        many(Case(name: p + "-edge-tab-pid-bare", own: own, other: true, tab: true, ahead: "third", toPid: true, bare: true, edge: true), n / 2)
        }
        if want("b") {
        many(Case(name: p + "-edge-none", own: own, escape: false, edge: true), n)
        many(Case(name: p + "-edge", own: own, edge: true), 2 * n)
        for d in [0.0, 5] { many(Case(name: p + "-pid-up-after-\(Int(d))", own: own, toPid: true, hold: d), n) }
        for d in [0.0, 5, 20, 50] { many(Case(name: p + "-up-after-\(Int(d))", own: own, ahead: own ? "source" : nil, hold: d), n) }
        many(Case(name: p + "-up-first", own: own, other: true, ahead: "third", early: true), n)
        }
    }

    // The board and the level for what is no file.
    func other(_ name: String, _ n: Int, front: CGPoint, _ at: CGPoint, _ goal: CGPoint, back: Bool = false) {
        for i in 1...n {
            reset(); restore(); click(front); eyes.clear()
            let c0 = eyes.now().count, t = ms(), was = places()
            mouse(.mouseMoved, at); rest(40); mouse(.leftMouseDown, at); rest(80)
            if at != goal {
                glide(.leftMouseDragged, goal)
                // As long as a drag may need to start here.
                for n in 0..<75 { if eyes.now().level > 0 { break }; mouse(.leftMouseDragged, CGPoint(x: goal.x + CGFloat(n % 2), y: goal.y)); rest(20) }
            }
            let mid = eyes.now(), changed = places() != was
            if back { glide(.leftMouseDragged, at) }
            mouse(.leftMouseUp, hand); rest(1500)
            print("B \(name) \(i) board=\(eyes.now().count - c0) windowMoved=\(changed) dragged=\(mid.level) max=\(eyes.get().map { $0.1.level }.max()!) source=\(own.said(since: t).map { $0.1 })")
        }
    }
    if want("board") {
    other("window", n, front: ownTitle, ownTitle, CGPoint(x: 220, y: 470), back: true)
    other("finder-window", n, front: finderEmpty, finderTitle, CGPoint(x: finderTitle.x + 90, y: finderTitle.y + 40), back: true)
    other("frame-in-finder", n, front: finderEmpty, finderEmpty, CGPoint(x: finderEmpty.x - 80, y: finderEmpty.y - 80))
    other("click", n, front: ownTitle, finderEmpty, finderEmpty)
    if let i = icon() { other("click-on-file", n, front: finderEmpty, i, i) }
    own.set("text")
    other("text", n, front: ownTitle, ownPad, thirdPad)
    own.set("file \(ours)/two.txt")
    other("file", n, front: ownTitle, ownPad, CGPoint(x: 400, y: h - 160))

    // How fast is a release known?
    for i in 1...(2 * n) {
        click(ownTitle)
        mouse(.leftMouseDown, ownPad); rest(80); glide(.leftMouseDragged, thirdPad); while eyes.now().level == 0, hand.x > 0 { mouse(.leftMouseDragged, thirdPad); rest(20) }
        let was = leftDown() && leftDownAll(), t = ms()
        mouse(.leftMouseUp, thirdPad)
        var a = -1.0, b = -1.0
        while ms() < t + 200, a < 0 || b < 0 { if a < 0, !leftDown() { a = ms() - t }; if b < 0, !leftDownAll() { b = ms() - t } }
        print("U \(i) was=\(was) known=\(String(format: "%.3f", a)) all=\(String(format: "%.3f", b))")
        rest(1200)
    }
    }

    // With a key held, last: these may open something of the system.
    for own in [false, true] where want("keys") {
        let p = own ? "own" : "finder"
        for (m, what) in [(option, "option"), (command, "command")] {
            many(Case(name: p + "-none-" + what, own: own, ahead: own ? "source" : nil, escape: false, modifier: m), max(1, n / 2))
            many(Case(name: p + "-esc-" + what, own: own, ahead: own ? "source" : nil, modifier: m), n, shot: p + "-" + what)
            many(Case(name: p + "-esc-" + what + "-bare", own: own, ahead: own ? "source" : nil, modifier: m, bare: true), n)
            many(Case(name: p + "-third-pid-" + what, own: own, other: true, ahead: "third", toPid: true, modifier: m), n)
        }
    }

    // Reading the board of drags while something is dragged, by a program that was started by itself.
    for (k, extra) in ["", "-EnablePasteboardPrivacyDeveloperPreview YES"].enumerated() where want("read") {
        for own in [false, true] {
            for i in 1...max(1, n / 2) {
                reset(); restore(); rest(300)
                guard let start = own ? ownPad : icon() else { continue }
                click(own ? ownTitle : finderEmpty)
                let t9 = ms()
                mouse(.mouseMoved, start); rest(40); mouse(.leftMouseDown, start); rest(80)
                glide(.leftMouseDragged, CGPoint(x: 420, y: h - 160)); while eyes.now().level == 0, ms() < t9 + 8000 { mouse(.leftMouseDragged, hand); rest(20) }
                let file = "\(root)/read-\(k)-\(own)-\(i).txt"
                let t = ms()
                shell("open -g -n \(root)/Reader.app --args read drag \(file) \(extra)")
                while ms() < t + 4000, !fm.fileExists(atPath: file) { mouse(.leftMouseDragged, hand); rest(20) }
                rest(300)
                if i == 1 { shell("screencapture -x \(root)/shot-read-\(k)-\(own).png") }
                print("READ preview=\(k) own=\(own) \(i) after \(Int(ms() - t)) ms:", (try? String(contentsOfFile: file, encoding: .utf8))?.trimmingCharacters(in: .newlines) ?? "NO ANSWER", "layers", eyes.now().others)
                key(53, true); key(53, false); rest(300)
                mouse(.leftMouseUp, hand); rest(1500)
            }
        }
    }
    // The counter-check: the general board, where macOS is known to ask.
    shell("printf words | pbcopy")
    for (k, extra) in ["", "-EnablePasteboardPrivacyDeveloperPreview YES"].enumerated() where want("read") {
        let file = "\(root)/general-\(k).txt"
        shell("open -g -n \(root)/Reader.app --args read general \(file) \(extra)")
        let t = ms()
        while ms() < t + 12000, !fm.fileExists(atPath: file) { rest(100) }
        rest(500)
        shell("screencapture -x \(root)/shot-general-\(k).png")
        print("GENERAL preview=\(k):", (try? String(contentsOfFile: file, encoding: .utf8))?.trimmingCharacters(in: .newlines) ?? "NO ANSWER", "layers", eyes.now().others)
    }
    print("DONE")
    catcher.process.terminate(); own.process.terminate(); third.process.terminate()
}

switch args.count > 1 ? args[1] : "" {
case "app": program()
case "read": _ = NSApplication.shared; reading()
case "run": running()
default: print("drag app|read|run")
}
