// Original Finder artwork. Coordinates are in points, measured from the top left.
// Keep the two clear spaces at (186, 244) and (494, 244) in sync with dmg.py.
import AppKit

let size = NSSize(width: 680, height: 420)
let ink = NSColor(srgbRed: 0.09, green: 0.09, blue: 0.1, alpha: 1)

func label(_ string: String, font: NSFont, centerY: CGFloat, opacity: CGFloat) {
    let title = NSAttributedString(string: string, attributes: [
        .font: font, .foregroundColor: ink.withAlphaComponent(opacity)
    ])
    let s = title.size()
    title.draw(at: NSPoint(x: (size.width - s.width) / 2, y: centerY - s.height / 2))
}

func artwork() {
    NSColor(srgbRed: 0.973, green: 0.966, blue: 0.945, alpha: 1).setFill()
    NSRect(origin: .zero, size: size).fill()
    for (x, color) in [(186.0, NSColor(srgbRed: 1, green: 0.76, blue: 0.56, alpha: 0.26)),
                       (494.0, NSColor(srgbRed: 0.55, green: 0.81, blue: 1, alpha: 0.23))] {
        let center = NSPoint(x: x, y: 244)
        NSGradient(starting: color, ending: color.withAlphaComponent(0))!
            .draw(fromCenter: center, radius: 0, toCenter: center, radius: 176, options: [])
    }
    let serif = NSFont(name: "Georgia-Bold", size: 34) ?? NSFont.boldSystemFont(ofSize: 34)
    label("Install MagicInput", font: serif, centerY: 81, opacity: 1)
    label("Drag to Applications", font: .systemFont(ofSize: 16), centerY: 122, opacity: 0.68)

    let line = NSBezierPath()
    line.lineCapStyle = .round
    line.lineJoinStyle = .round
    line.lineWidth = 3.4
    line.move(to: NSPoint(x: 277, y: 246))
    line.curve(to: NSPoint(x: 345, y: 229), controlPoint1: NSPoint(x: 300, y: 270), controlPoint2: NSPoint(x: 347, y: 251))
    line.curve(to: NSPoint(x: 324, y: 237), controlPoint1: NSPoint(x: 344, y: 216), controlPoint2: NSPoint(x: 321, y: 219))
    line.curve(to: NSPoint(x: 401, y: 242), controlPoint1: NSPoint(x: 328, y: 266), controlPoint2: NSPoint(x: 371, y: 253))
    line.move(to: NSPoint(x: 386, y: 236))
    line.line(to: NSPoint(x: 402, y: 242))
    line.line(to: NSPoint(x: 393, y: 256))
    ink.setStroke()
    line.stroke()
}

for scale in [1, 2] {
    let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size.width) * scale,
        pixelsHigh: Int(size.height) * scale, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true,
        isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    bitmap.size = size
    let context = NSGraphicsContext(bitmapImageRep: bitmap)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(cgContext: context.cgContext, flipped: true)
    context.cgContext.translateBy(x: 0, y: size.height)
    context.cgContext.scaleBy(x: 1, y: -1)
    artwork()
    NSGraphicsContext.restoreGraphicsState()
    let file = scale == 1 ? "background.png" : "background@2x.png"
    try bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: "installer/macos/" + file))
}
