// Sends real keyboard and mouse events, for scripts/input-test.sh.
// key:<code>[+ctrl][+opt][+shift][+cmd]  move:<x>,<y>  drag:<x>,<y>,<x>,<y>  click:<x>,<y>  wait:<ms>
// clickin:<x>,<y>  clicks inside the front window of OpenShot. A negative y counts from its bottom edge.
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
/// The front window of OpenShot on a layer: 0 for normal windows, 25 for the menu bar item.
func window(layer: Int) -> CGRect {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    let mine = all.first { $0["kCGWindowOwnerName"] as? String == "OpenShot" && $0["kCGWindowLayer"] as? Int == layer }
    guard let bounds = mine?["kCGWindowBounds"] as? NSDictionary, let r = CGRect(dictionaryRepresentation: bounds) else {
        print("FAIL  no OpenShot window on layer \(layer)")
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
    case "wait": pause(Int(n[0]))
    default: fatalError("unknown step \(arg)")
    }
}
