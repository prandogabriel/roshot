// Sends real keyboard and mouse events, for scripts/input-test.sh.
// key:<code>[+opt][+shift][+cmd]  move:<x>,<y>  drag:<x>,<y>,<x>,<y>  click:<x>,<y>  wait:<ms>
import CoreGraphics
import Foundation

let source = CGEventSource(stateID: .hidSystemState)
func pause(_ ms: Int) { usleep(UInt32(ms * 1000)) }
func mouse(_ type: CGEventType, _ x: Double, _ y: Double) {
    CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left)?
        .post(tap: .cghidEventTap)
    pause(30)
}
for arg in CommandLine.arguments.dropFirst() {
    let parts = arg.split(separator: ":", maxSplits: 1).map(String.init)
    let n = parts[1].split(separator: ",").compactMap { Double($0) }
    switch parts[0] {
    case "key":
        let bits = parts[1].split(separator: "+").map(String.init)
        var flags: CGEventFlags = []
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
    case "click":
        mouse(.mouseMoved, n[0], n[1])
        mouse(.leftMouseDown, n[0], n[1])
        mouse(.leftMouseUp, n[0], n[1])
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
