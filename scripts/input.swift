// Sends real keyboard and mouse events, for scripts/input-test.sh.
// key:<code>[+ctrl][+opt][+shift][+cmd]  move:<x>,<y>  drag:<x>,<y>,<x>,<y>  click:<x>,<y>  wait:<ms>
// hold:<x>,<y>,<x>,<y>  a drag with Shift pressed halfway, which takes a picture before it lets go
// carry:<x>,<y>,<x>,<y>  a slow drag and drop between apps, with a picture before it lets go
// swipe:<x>,<y>  two fingers to the left    count:<level>  prints how many Roshot windows are at a level
// clickin:<x>,<y>  clicks inside the front window of Roshot. A negative y counts from its bottom edge.
// clickmenu:0      clicks its menu bar item.
import CoreGraphics
import Foundation

let source = CGEventSource(stateID: .hidSystemState)
func pause(_ ms: Int) { usleep(UInt32(ms * 1000)) }
func mouse(_ type: CGEventType, _ x: Double, _ y: Double) {
    CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left)?
        .post(tap: .cghidEventTap)
    pause(30)
}
func click(_ x: Double, _ y: Double) {
    mouse(.mouseMoved, x, y)
    mouse(.leftMouseDown, x, y)
    mouse(.leftMouseUp, x, y)
}
/// The front window of Roshot on a layer: 0 for normal windows, 25 for the menu bar item.
func window(layer: Int) -> CGRect {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    let mine = all.first { $0["kCGWindowOwnerName"] as? String == "Roshot" && $0["kCGWindowLayer"] as? Int == layer }
    guard let bounds = mine?["kCGWindowBounds"] as? NSDictionary, let r = CGRect(dictionaryRepresentation: bounds) else {
        print("FAIL  no Roshot window on layer \(layer)")
        exit(1)
    }
    return r
}
for arg in CommandLine.arguments.dropFirst() {
    let parts = arg.split(separator: ":", maxSplits: 1).map(String.init)
    let n = parts[1].split(separator: ",").compactMap { Double($0) }
    switch parts[0] {
    case "key":
        let bits = parts[1].split(separator: "+").map(String.init)
        var flags: CGEventFlags = []
        if bits.contains("ctrl") { flags.insert(.maskControl) }
        if bits.contains("opt") { flags.insert(.maskAlternate) }
        if bits.contains("shift") { flags.insert(.maskShift) }
        if bits.contains("cmd") { flags.insert(.maskCommand) }
        for down in [true, false] {
            let e = CGEvent(keyboardEventSource: source, virtualKey: CGKeyCode(bits[0])!, keyDown: down)
            e?.flags = flags
            e?.post(tap: .cghidEventTap)
            pause(40)
        }
    case "move": mouse(.mouseMoved, n[0], n[1])
    case "click": click(n[0], n[1])
    case "clickin":
        let r = window(layer: 0)
        click(r.minX + n[0], n[1] < 0 ? r.maxY + n[1] : r.minY + n[1])
    case "clickmenu":
        let r = window(layer: 25)
        click(r.midX, r.midY)
    case "drag":
        mouse(.mouseMoved, n[0], n[1])
        mouse(.leftMouseDown, n[0], n[1])
        for i in 1...10 {
            let t = Double(i) / 10
            mouse(.leftMouseDragged, n[0] + (n[2] - n[0]) * t, n[1] + (n[3] - n[1]) * t)
        }
        mouse(.leftMouseUp, n[2], n[3])
    case "carry":
        mouse(.mouseMoved, n[0], n[1])
        mouse(.leftMouseDown, n[0], n[1])
        for i in 1...40 {
            let t = Double(i) / 40
            mouse(.leftMouseDragged, n[0] + (n[2] - n[0]) * t, n[1] + (n[3] - n[1]) * t)
            // The app writes the file when the drag starts.
            if i == 2 { pause(700) }
        }
        // Small moves over the target, so that it notices the drag before the drop.
        for i in 0..<12 {
            mouse(.leftMouseDragged, n[2] + Double(i % 2), n[3])
            pause(60)
        }
        let photo = Process()
        photo.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        photo.arguments = ["-x", "-C", "/tmp/carry.png"]
        try? photo.run()
        photo.waitUntilExit()
        mouse(.leftMouseUp, n[2], n[3])
    case "hold":
        mouse(.mouseMoved, n[0], n[1])
        mouse(.leftMouseDown, n[0], n[1])
        func shift(_ down: Bool) {
            let e = CGEvent(keyboardEventSource: source, virtualKey: 56, keyDown: down)
            e?.flags = down ? .maskShift : []
            e?.post(tap: .cghidEventTap)
            pause(40)
        }
        func move(_ t: Double, _ flags: CGEventFlags) {
            let at = CGPoint(x: n[0] + (n[2] - n[0]) * t, y: n[1] + (n[3] - n[1]) * t)
            let e = CGEvent(mouseEventSource: source, mouseType: .leftMouseDragged, mouseCursorPosition: at, mouseButton: .left)
            e?.flags = flags
            e?.post(tap: .cghidEventTap)
            pause(30)
        }
        for i in 1...5 { move(Double(i) / 10, []) }
        shift(true)
        for i in 6...10 { move(Double(i) / 10, .maskShift) }
        pause(200)
        let shot = Process()
        shot.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        shot.arguments = ["-x", "/tmp/hold.png"]
        try! shot.run()
        shot.waitUntilExit()
        mouse(.leftMouseUp, n[2], n[3])
        shift(false)
    case "swipe":
        mouse(.mouseMoved, n[0], n[1])
        for i in 0...8 {
            let e = CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 2, wheel1: 0, wheel2: i == 8 ? 0 : 15, wheel3: 0)
            // Began, changed, ended.
            e?.setIntegerValueField(.scrollWheelEventScrollPhase, value: i == 0 ? 1 : i == 8 ? 4 : 2)
            e?.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
            e?.location = CGPoint(x: n[0], y: n[1])
            e?.post(tap: .cghidEventTap)
            pause(16)
        }
    case "count":
        let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
        print(all.filter { ($0["kCGWindowOwnerName"] as? String)?.lowercased() == "roshot" && $0["kCGWindowLayer"] as? Int == Int(n[0]) }.count)
    case "wait": pause(Int(n[0]))
    default: fatalError("unknown step \(arg)")
    }
}
