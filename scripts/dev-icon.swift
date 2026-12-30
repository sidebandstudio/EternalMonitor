// Regenerate the checked-in developer artwork with "swift scripts/dev-icon.swift" at the repo root.
import CoreGraphics
import CoreText
import Foundation
import ImageIO

func icon(_ size: Int) -> Data {
    let c = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: 0,
                      space: CGColorSpace(name: CGColorSpace.sRGB)!,
                      bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
    let scale = CGFloat(size) / 256
    c.scaleBy(x: scale, y: scale)
    let ink = CGColor(gray: 0.048, alpha: 1)
    let blue = CGColor(red: 0.31, green: 0.76, blue: 1, alpha: 1)
    c.setFillColor(ink)
    c.fill(CGRect(x: 0, y: 0, width: 256, height: 256))

    // Keep the original bar proportions and shorter middle stroke.
    // Tiny notification-area icons need crisp edges and no type.
    c.setFillColor(blue)
    if size < 48 {
        for i in 0...2 {
            c.fill(CGRect(x: 64, y: 48 + 64 * i, width: i == 1 ? 96 : 128, height: 32))
        }
    } else {
        c.saveGState()
        c.setShadow(offset: .zero, blur: 15 * scale, color: blue.copy(alpha: 0.55))
        for i in 0...2 {
            c.fill(CGRect(x: 73.5, y: 84 + 51 * CGFloat(i), width: i == 1 ? 97 : 109, height: 25.5))
        }
        c.restoreGState()
        let face = CGFont(CGDataProvider(url: URL(fileURLWithPath:
            "ios/EternalMonitor/Resources/Fonts/GeistMono-Medium.ttf") as CFURL)!)!
        let font = CTFontCreateWithGraphicsFont(face, 35, nil, nil)
        let text = NSAttributedString(string: "dev", attributes: [
            NSAttributedString.Key(kCTFontAttributeName as String): font,
            NSAttributedString.Key(kCTForegroundColorAttributeName as String): blue,
        ])
        let line = CTLineCreateWithAttributedString(text)
        let bounds = CTLineGetBoundsWithOptions(line, .useGlyphPathBounds)
        c.textPosition = CGPoint(x: 128 - bounds.midX, y: 37 - bounds.minY)
        CTLineDraw(line, c)
    }
    let png = NSMutableData()
    let output = CGImageDestinationCreateWithData(png, "public.png" as CFString, 1, nil)!
    CGImageDestinationAddImage(output, c.makeImage()!, nil)
    precondition(CGImageDestinationFinalize(output))
    return png as Data
}

try icon(1024).write(to: URL(fileURLWithPath: "ios/Developer/Developer.xcassets/DevIcon.appiconset/DevIcon.png"))
try icon(256).write(to: URL(fileURLWithPath: "host/assets/dev_256.png"))
// Windows accepts a directory of PNGs. Width and height zero encode 256.
let sizes = [16, 24, 32, 48, 64, 128, 256]
var ico = Data([0, 0, 1, 0, UInt8(sizes.count), 0])
var images = Data()
for size in sizes {
    let png = icon(size)
    let side = UInt8(truncatingIfNeeded: size)
    ico.append(contentsOf: [side, side, 0, 0, 1, 0, 32, 0])
    for number in [png.count, 6 + 16 * sizes.count + images.count] {
        withUnsafeBytes(of: UInt32(number).littleEndian) { ico.append(contentsOf: $0) }
    }
    images.append(png)
}
try (ico + images).write(to: URL(fileURLWithPath: "host/assets/dev.ico"))
