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
@_silgen_name("CGSetLocalEventsSuppressionInterval") func suppress(_ s: Double) -> Int32
func steps(_ what: String, _ n: Int = 4) { var o: [Double] = []; for _ in 0..<n { let p = at(); hand(10, 0); o.append(at().x - p.x) }; print("  \(what): each hand of 10 moves", o) }
_ = openHid(); let mid = CGPoint(x: 600, y: 400); let me = CGMainDisplayID()
func home() { CGAssociateMouseAndMouseCursorPosition(1); CGWarpMouseCursorPosition(mid); usleep(400000) }
home(); steps("nothing done")
print("R1 disconnect, no background property"); CGAssociateMouseAndMouseCursorPosition(0); steps("disconnected"); home()
print("R2 background property", background()); CGAssociateMouseAndMouseCursorPosition(0); steps("disconnected"); home()
print("R3 swallow only"); swallow = true; let t = tap(.defaultTap)!; onThread(t); steps("swallowing"); _ = take()
CGAssociateMouseAndMouseCursorPosition(0); steps("swallowing and disconnected"); print("  seen", take()); CGEvent.tapEnable(tap: t, enable: false); CFMachPortInvalidate(t); swallow = false
CGAssociateMouseAndMouseCursorPosition(1); steps("connected, no warp"); home()
print("R4 hide and show; visible now", visible())
for i in 1...3 { let h = CGDisplayHideCursor(me); let v = visible(); usleep(100000); let v2 = visible(); let sh = CGDisplayShowCursor(me); let v3 = visible(); usleep(100000); print("  round \(i): hide", h.rawValue, "at once", v, "later", v2, "show", sh.rawValue, "at once", v3, "later", visible()) }
print("R5 warp then connect"); CGAssociateMouseAndMouseCursorPosition(0); CGWarpMouseCursorPosition(mid); CGAssociateMouseAndMouseCursorPosition(1); steps("after it", 7); home()
print("R6 suppression 0", suppress(0)); CGAssociateMouseAndMouseCursorPosition(0); CGWarpMouseCursorPosition(mid); CGAssociateMouseAndMouseCursorPosition(1); steps("after it", 5); home()
print("R7 disconnected by one thread, connected by another"); let g = DispatchSemaphore(value: 0); Thread.detachNewThread { CGAssociateMouseAndMouseCursorPosition(0); CGDisplayHideCursor(me); g.signal() }; g.wait(); steps("disconnected", 2); CGAssociateMouseAndMouseCursorPosition(1); CGDisplayShowCursor(me); usleep(100000); steps("connected", 2); print("  visible", visible())
print("R8 a tap on a stopped loop"); swallow = true; let u = tap(.defaultTap)!; let stuck = DispatchSemaphore(value: 0); Thread.detachNewThread { CFRunLoopAddSource(CFRunLoopGetCurrent(), CFMachPortCreateRunLoopSource(nil, u, 0), .commonModes); CGEvent.tapEnable(tap: u, enable: true); stuck.signal(); Thread.sleep(forTimeInterval: 6); CFRunLoopRun() }; stuck.wait()
let w = Date(); for i in 1...12 { let p = at(); hand(10, 0); let q = at(); if q.x != p.x || !CGEvent.tapIsEnabled(tap: u) { print("  hand \(i) after s", Date().timeIntervalSince(w), "moved", q.x - p.x, "enabled", CGEvent.tapIsEnabled(tap: u)); break }; usleep(200000) }
sleep(6); print("  told", take().suffix(3)); exit(0)
