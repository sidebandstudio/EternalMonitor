import SwiftUI

/// Landscape iPad artwork. Only the handwriting over the glass animates.
struct GreetingTablet: View {
    static let aspect: CGFloat = 1.45

    /// Keep room for ascenders, descenders and the longest greetings.
    static func writingSize(in tablet: CGSize) -> CGSize {
        CGSize(width: tablet.width * 0.77, height: tablet.height * 0.40)
    }

    var body: some View {
        Canvas { context, size in
            let w = size.width, h = size.height
            let edge = w * 0.006, bezel = w * 0.042
            let body = CGRect(origin: .zero, size: size).insetBy(dx: edge, dy: edge)
            let radius = w * 0.065
            let metal = Gradient(colors: [Color(hex: 0xF3F3F6), Color(hex: 0x757780), Color(hex: 0xCDD0D7),
                                          Color(hex: 0x44454E), Color(hex: 0xA9ABB1)])
            let rim = GraphicsContext.Shading.linearGradient(metal, startPoint: .zero, endPoint: CGPoint(x: w, y: h))
            // Volume keys on top and the sleep button on the short edge.
            for x in [0.115, 0.186] {
                let key = CGRect(x: w * x, y: 0, width: w * 0.056, height: edge * 2)
                context.fill(Path(roundedRect: key, cornerRadius: edge), with: rim)
            }
            let power = CGRect(x: 0, y: h * 0.13, width: edge * 2, height: h * 0.105)
            context.fill(Path(roundedRect: power, cornerRadius: edge), with: rim)
            context.fill(Path(roundedRect: body, cornerRadius: radius, style: .continuous), with: rim)
            let face = body.insetBy(dx: edge, dy: edge)
            context.fill(Path(roundedRect: face, cornerRadius: radius - edge, style: .continuous), with: .color(.black))

            // Front camera and its catchlight.
            let lens = CGRect(x: w * 0.491, y: w * 0.018, width: w * 0.018, height: w * 0.018)
            context.fill(Path(ellipseIn: lens), with: .color(Color(hex: 0x1D2027)))
            context.fill(Path(ellipseIn: lens.insetBy(dx: edge * 0.55, dy: edge * 0.55)), with: .color(Color(hex: 0x060918)))
            let light = CGRect(x: lens.midX, y: lens.midY - edge * 0.6, width: edge * 0.65, height: edge * 0.65)
            context.fill(Path(ellipseIn: light), with: .color(Color(hex: 0x888EB6)))

            let display = body.insetBy(dx: bezel, dy: bezel)
            let glass = Path(roundedRect: display, cornerRadius: radius - bezel, style: .continuous)
            context.clip(to: glass)
            context.fill(glass, with: .linearGradient(Gradient(colors: [Color(hex: 0x233139), Color(hex: 0x0D121A), Color(hex: 0x162436)]),
                                                      startPoint: .zero, endPoint: CGPoint(x: w, y: h)))
            // Two soft arcs frame the writing without crossing it.
            for (center, tint) in [(CGPoint(x: w * 0.08, y: -h * 0.72), Color(hex: 0xB7DC80)),
                                   (CGPoint(x: w * 0.94, y: h * 1.66), Color(hex: 0x73C6EB))] {
                let glow = Gradient(stops: [.init(color: .clear, location: 0.55),
                                            .init(color: tint.opacity(0.34), location: 0.77),
                                            .init(color: tint.opacity(0.09), location: 0.775),
                                            .init(color: .clear, location: 1)])
                context.fill(glass, with: .radialGradient(glow, center: center, startRadius: 0, endRadius: h * 1.21))
            }
            let bar = CGRect(x: w * 0.392, y: display.maxY - w * 0.018, width: w * 0.216, height: w * 0.0055)
            context.fill(Path(roundedRect: bar, cornerRadius: bar.height / 2), with: .color(.white.opacity(0.75)))
        }
        .aspectRatio(Self.aspect, contentMode: .fit)
        .accessibilityHidden(true)
    }
}
