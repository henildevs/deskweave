import AppKit
import Carbon
import CoreGraphics
import Foundation
import IOKit.hidsystem
setvbuf(stdout, nil, _IONBF, 0)
let mark: Int64 = 0x4457
var seen: [String] = []
let lock = NSLock()
var swallow = false
let all: CGEventMask = ~0
func cb(_ p: CGEventTapProxy, _ t: CGEventType, _ e: CGEvent, _ r: UnsafeMutableRawPointer?) -> Unmanaged<CGEvent>? {
  lock.lock(); defer { lock.unlock() }
  if t.rawValue > 0xFFFF { seen.append("DISABLED \(t.rawValue)"); return nil }
  var s = "type \(t.rawValue) at \(Int(e.location.x)),\(Int(e.location.y)) delta \(e.getIntegerValueField(.mouseEventDeltaX)),\(e.getIntegerValueField(.mouseEventDeltaY)) mark \(e.getIntegerValueField(.eventSourceUserData))"
  if t.rawValue == 14 { let n = NSEvent(cgEvent: e); s += " media subtype \(n?.subtype.rawValue ?? -1) data \(n?.data1 ?? -1)" }
  seen.append(s)
  return swallow ? nil : Unmanaged.passUnretained(e)
}
func tap(_ o: CGEventTapOptions, _ m: CGEventMask = all) -> CFMachPort? {
  CGEvent.tapCreate(tap: .cghidEventTap, place: .headInsertEventTap, options: o, eventsOfInterest: m, callback: cb, userInfo: nil)
}
func visible() -> Int32 {
  guard let f = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGCursorIsVisible") else { return -1 }
  return unsafeBitCast(f, to: (@convention(c) () -> Int32).self)() }
func onThread(_ port: CFMachPort) {
  let up = DispatchSemaphore(value: 0)
  Thread.detachNewThread {
    CFRunLoopAddSource(CFRunLoopGetCurrent(), CFMachPortCreateRunLoopSource(nil, port, 0), .commonModes)
    CGEvent.tapEnable(tap: port, enable: true); up.signal(); CFRunLoopRun() }
  up.wait() }
func at() -> CGPoint { CGEvent(source: nil)!.location }
let src = CGEventSource(stateID: .combinedSessionState)!
func post(_ x: Double, _ y: Double, _ dx: Int64, _ marked: Bool) {
  let e = CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left)!
  e.setIntegerValueField(.mouseEventDeltaX, value: dx)
  if marked { e.setIntegerValueField(.eventSourceUserData, value: mark) }
  e.post(tap: .cghidEventTap); usleep(60000) }
var hid: io_connect_t = 0
func openHid() -> kern_return_t { IOServiceOpen(IOServiceGetMatchingService(kIOMainPortDefault, IOServiceMatching("IOHIDSystem")), mach_task_self_, UInt32(kIOHIDParamConnectType), &hid) }
@discardableResult func hand(_ dx: Int32, _ dy: Int32) -> kern_return_t { // relative, through the input system, as a mouse does
  var d = NXEventData(); d.mouseMove.dx = dx; d.mouseMove.dy = dy
  let r = IOHIDPostEvent(hid, UInt32(NX_MOUSEMOVED), IOGPoint(x: 0, y: 0), &d, UInt32(kNXEventDataVersion), 0, IOOptionBits(kIOHIDSetRelativeCursorPosition)); usleep(60000); return r }
func take() -> [String] { lock.lock(); defer { lock.unlock() }; let s = seen; seen = []; return s }
func rss() -> Int { var i = task_vm_info_data_t(); var n = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / 4)
  _ = withUnsafeMutablePointer(to: &i) { $0.withMemoryRebound(to: integer_t.self, capacity: Int(n)) { task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &n) } }; return Int(i.phys_footprint) / 1024 }
func background() -> Bool { // private: lets a program without windows hide the cursor
  guard let h = dlopen(nil, RTLD_NOW), let a = dlsym(h, "_CGSDefaultConnection") ?? dlsym(h, "CGSMainConnectionID"), let b = dlsym(h, "CGSSetConnectionProperty") else { return false }
  let c = unsafeBitCast(a, to: (@convention(c) () -> Int32).self)()
  return unsafeBitCast(b, to: (@convention(c) (Int32, Int32, CFString, CFTypeRef) -> Int32).self)(c, c, "SetsCursorInBackground" as CFString, kCFBooleanTrue) == 0 }
let mode = CommandLine.arguments.dropFirst().first ?? "probe"
if mode == "where" { // the state another program sees
  print("  hid open", openHid(), "pointer", at(), "visible", visible())
  let a = at(); hand(40, 0); let b = at(); hand(-40, 0); print("  a hand moves it by", b.x - a.x)
  exit(0) }
if mode == "hold" { // drive until killed
  swallow = true; guard let t = tap(.defaultTap) else { print("no active tap"); exit(1) }; onThread(t)
  print("  hide in background", background()); print("  disconnect", CGAssociateMouseAndMouseCursorPosition(0).rawValue, "hide", CGDisplayHideCursor(CGMainDisplayID()).rawValue)
  _ = openHid(); let a = at(); _ = take(); hand(40, 0); print("  driving: pointer moved by", at().x - a.x, "events", take())
  print("  driving"); sleep(600); exit(0) }
print("trusted", AXIsProcessTrusted(), "listen", CGPreflightListenEventAccess(), "post", CGPreflightPostEventAccess(), "secure input", IsSecureEventInputEnabled())
print("session", (CGSessionCopyCurrentDictionary() as? [String: Any])?.map { "\($0.key)=\($0.key.contains("ame") ? "-" : "\($0.value)")" }.sorted() ?? ["none"])
let b = CGDisplayBounds(CGMainDisplayID()); print("display", b)
print("Q1 listen-only", tap(.listenOnly) != nil, "active", tap(.defaultTap) != nil, "empty mask listen", tap(.listenOnly, 0) != nil, "empty mask active", tap(.defaultTap, 0) != nil)
guard let l = tap(.listenOnly) else { exit(0) }; onThread(l)
post(300, 300, 0, true); _ = take()
post(310, 300, 10, true); print("Q2 marked move", take()); post(320, 300, 10, false); print("Q2 unmarked move", take())
post(b.maxX - 1, 300, 5, true); _ = take(); post(b.maxX + 50, 300, 50, true); print("Q2 pushed over the edge", take(), "pointer", at())
print("Q4 hid open", openHid()); post(500, 400, 0, true); _ = take(); print("Q4 a hand, result", hand(15, 0), take(), "pointer", at())
post(b.maxX - 1, 400, 0, true); _ = take(); hand(30, 0); hand(30, 0); print("Q4 a hand pushes at the edge", take(), "pointer", at())
post(500, 400, 0, true); _ = take(); print("Q4 disconnect", CGAssociateMouseAndMouseCursorPosition(0).rawValue); hand(25, 5); hand(25, 5); print("Q4 while disconnected", take(), "pointer", at())
let w0 = Date(); CGWarpMouseCursorPosition(CGPoint(x: 600, y: 400)); print("Q6b warp took ms", Date().timeIntervalSince(w0) * 1000, "pointer", at()); _ = take()
CGAssociateMouseAndMouseCursorPosition(1); hand(25, 5); print("Q4 after warp and connect, at once", take(), "pointer", at())
CGWarpMouseCursorPosition(CGPoint(x: 600, y: 400)); for i in 1...6 { let p = at(); hand(10, 0); print("Q4 warp without connect, move \(i): pointer moved", at().x - p.x) }
CGAssociateMouseAndMouseCursorPosition(1); _ = take()
CGEvent.tapEnable(tap: l, enable: false); print("Q9 enabled after disabling", CGEvent.tapIsEnabled(tap: l)); CGEvent.tapEnable(tap: l, enable: true)
let m0 = rss(); var worst = 0.0, sum = 0.0
for _ in 0..<500 { let t0 = Date(); let t = tap(.defaultTap)!; let ms = Date().timeIntervalSince(t0) * 1000; worst = max(worst, ms); sum += ms; CGEvent.tapEnable(tap: t, enable: false); CFMachPortInvalidate(t) }
print("Q6 active tap: ms mean", sum / 500, "worst", worst, "memory KiB before", m0, "after 500", rss())
print("Q7 visible", visible(), "background", background(), "hide", CGDisplayHideCursor(CGMainDisplayID()).rawValue, "visible", visible()); CGDisplayShowCursor(CGMainDisplayID()); print("Q7 shown again", visible())
_ = take(); let me = NSEvent.otherEvent(with: .systemDefined, location: .zero, modifierFlags: NSEvent.ModifierFlags(rawValue: 0xa00), timestamp: 0, windowNumber: 0, context: nil, subtype: 8, data1: (0 << 16) | (0xa << 8), data2: -1)!
me.cgEvent!.post(tap: .cghidEventTap); usleep(100000); print("Q10 media key", take())
_ = take(); post(700, 400, 1, true); let k = CGEvent(keyboardEventSource: src, virtualKey: 105, keyDown: true)!; k.post(tap: .cghidEventTap); let k2 = CGEvent(keyboardEventSource: src, virtualKey: 105, keyDown: false)!; k2.post(tap: .cghidEventTap); usleep(100000); print("Q3 keys in the listen-only tap", take())
