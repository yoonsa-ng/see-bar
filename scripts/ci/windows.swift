// Prints See Bar's windows as "layer x y width height", top left origin, and
// the screen's usable area. For smoke-mac.sh; needs no permission.
import AppKit

let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
for w in all where (w[kCGWindowOwnerName as String] as? String ?? "").lowercased().contains("see") {
    let b = w[kCGWindowBounds as String] as! [String: Double]
    print("window", w[kCGWindowLayer as String]!, Int(b["X"]!), Int(b["Y"]!), Int(b["Width"]!), Int(b["Height"]!))
}
let s = NSScreen.screens[0], v = s.visibleFrame
print("usable", Int(v.minX), Int(s.frame.maxY - v.maxY), Int(v.width), Int(v.height))
