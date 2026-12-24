import SwiftUI

/// The small moving pictures of What's new. Each plays three times and then
/// rests at its end, where it also is with Reduce Motion. They show nothing
/// that the text beside them does not say.
struct WhatsNewPicture: View {
    let scene: WhatsNewRelease.Scene
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var began = Date()
    @State private var rests = false

    private static let lasts = 5.2
    private static let plays = 3.0

    var body: some View {
        TimelineView(.animation(paused: reduceMotion || rests)) { timeline in
            let since = max(0, timeline.date.timeIntervalSince(began))
            let over = reduceMotion || rests || since >= Self.lasts * Self.plays
            let t = over ? Self.lasts : since.truncatingRemainder(dividingBy: Self.lasts)
            let left = since >= Self.lasts * (Self.plays - 1) ? 1 : Self.lasts - t
            Canvas { context, size in
                Stage(context: context, k: size.width / 480, t: t, phone: DeviceNoun.isPhone).draw(scene)
            }
            .opacity(over ? 1 : min(t / 0.22, left / 0.22, 1))
        }
        .aspectRatio(480 / 268, contentMode: .fit)
        .background {
            ZStack {
                Theme.surface
                RadialGradient(colors: [Theme.accent.opacity(0.10), .clear], center: .bottom, startRadius: 0, endRadius: 260)
            }
        }
        .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 16, style: .continuous).strokeBorder(Theme.border, lineWidth: 1))
        // Drawn the same way round in every language, like the PC's picture.
        .environment(\.layoutDirection, .leftToRight)
        .accessibilityHidden(true)
        .task {
            try? await Task.sleep(for: .seconds(Self.lasts * Self.plays))
            if !Task.isCancelled { rests = true }
        }
    }
}

/// 480 by 268, scaled to its place, at `t` seconds.
private struct Stage {
    let context: GraphicsContext
    let k: Double
    let t: Double
    let phone: Bool

    private static let sky = Gradient(colors: [Color(hex: 0x16202E), Color(hex: 0x24384A), Color(hex: 0x0D141B)])
    private static let paper = Color(hex: 0xEDEDE8)

    func draw(_ scene: WhatsNewRelease.Scene) {
        switch scene {
        case .bar: bar()
        case .text: text()
        case .pen: pen()
        case .buttons: buttons()
        case .fingers: fingers()
        case .auto: auto()
        }
    }

    /// How far something is that goes from `start` for `lasts` seconds.
    private func part(_ start: Double, _ lasts: Double) -> Double {
        let x = min(max((t - start) / lasts, 0), 1)
        return 1 - pow(1 - x, 3)
    }

    private func mix(_ from: Double, _ to: Double, _ much: Double) -> Double { from + (to - from) * much }

    private func rect(_ x: Double, _ y: Double, _ w: Double, _ h: Double) -> CGRect {
        CGRect(x: x * k, y: y * k, width: w * k, height: h * k)
    }

    private func round(_ rect: CGRect, _ radius: Double) -> Path {
        Path(roundedRect: rect, cornerRadius: radius * k, style: .continuous)
    }

    private func fill(_ rect: CGRect, _ radius: Double, _ color: Color, _ opacity: Double = 1) {
        context.fill(round(rect, radius), with: .color(color.opacity(opacity)))
    }

    /// This device, and where its screen is.
    @discardableResult
    private func device(_ x: Double, _ y: Double, _ w: Double, _ h: Double, lit: Double = 1) -> CGRect {
        let whole = rect(x, y, w, h)
        fill(whole, 13, Color(hex: 0x050506))
        context.stroke(round(whole, 13), with: .color(Theme.accent.opacity(0.35 + 0.3 * lit)), lineWidth: 1.5 * k)
        return whole.insetBy(dx: 6 * k, dy: 6 * k)
    }

    private func night(_ screen: CGRect, _ opacity: Double = 1, moon: Bool = true) {
        var context = context
        context.opacity = opacity
        context.clip(to: round(screen, 8))
        context.fill(Path(screen), with: .linearGradient(Self.sky, startPoint: screen.origin,
                                                         endPoint: CGPoint(x: screen.minX, y: screen.maxY)))
        if moon {
            let place = CGRect(x: screen.maxX - screen.width * 0.24, y: screen.minY + screen.height * 0.16, width: 20 * k, height: 20 * k)
            context.fill(Path(ellipseIn: place), with: .color(Color(hex: 0xF1F1DE).opacity(0.9)))
        }
        var hill = Path()
        hill.move(to: CGPoint(x: screen.minX, y: screen.maxY))
        hill.addLine(to: CGPoint(x: screen.minX, y: screen.minY + screen.height * 0.74))
        hill.addQuadCurve(to: CGPoint(x: screen.midX, y: screen.minY + screen.height * 0.78),
                          control: CGPoint(x: screen.minX + screen.width * 0.28, y: screen.minY + screen.height * 0.5))
        hill.addQuadCurve(to: CGPoint(x: screen.maxX, y: screen.minY + screen.height * 0.7),
                          control: CGPoint(x: screen.maxX - screen.width * 0.2, y: screen.minY + screen.height * 0.6))
        hill.addLine(to: CGPoint(x: screen.maxX, y: screen.maxY))
        context.fill(hill, with: .color(Color(hex: 0x0A0F14).opacity(0.85)))
    }

    /// The PC's monitor, and where its screen is.
    @discardableResult
    private func monitor(_ x: Double, _ y: Double, _ w: Double, _ h: Double) -> CGRect {
        fill(rect(x + w / 2 - 9, y + h, 18, 15), 0, Color(hex: 0x26262B))
        fill(rect(x + w / 2 - 28, y + h + 13, 56, 5), 2.5, Color(hex: 0x303036))
        let whole = rect(x, y, w, h)
        fill(whole, 8, Color(hex: 0x26262B))
        return whole.insetBy(dx: 4 * k, dy: 4 * k)
    }

    private func symbol(_ name: String, _ center: CGPoint, _ size: Double, _ color: Color) {
        var image = context.resolve(Image(systemName: name))
        image.shading = .color(color)
        let scale = size * k / max(image.size.width, image.size.height)
        let drawn = CGSize(width: image.size.width * scale, height: image.size.height * scale)
        context.draw(image, in: CGRect(x: center.x - drawn.width / 2, y: center.y - drawn.height / 2,
                                       width: drawn.width, height: drawn.height))
    }

    /// A fingertip that comes, presses at `at`, and goes.
    private func finger(_ center: CGPoint, at: Double, stays: Double = 0.3) {
        let there = part(at - 0.45, 0.35) * (1 - part(at + stays, 0.3))
        guard there > 0.01 else { return }
        let press = part(at - 0.05, 0.12) * (1 - part(at + 0.12, 0.2))
        let radius = (15 - 3 * press) * k
        let spot = Path(ellipseIn: CGRect(x: center.x - radius, y: center.y - radius, width: 2 * radius, height: 2 * radius))
        context.fill(spot, with: .color(.white.opacity(0.24 * there + 0.2 * press)))
        context.stroke(spot, with: .color(.white.opacity(0.75 * there)), lineWidth: 1.5 * k)
    }

    /// The small bar opens the panel, and a tap in it switches the sound.
    private func bar() {
        let screen = phone ? device(70, 44, 340, 172) : device(92, 26, 296, 214)
        night(screen)
        let opens = part(1.15, 0.45)
        let handle = CGPoint(x: screen.midX, y: screen.minY + 8 * k)
        fill(CGRect(x: handle.x - 26 * k, y: handle.y - 2 * k, width: 52 * k, height: 4.5 * k), 2.2, .white, 0.9)
        if opens > 0 {
            let (w, h) = (236.0 * k, 76.0 * k)
            let panel = CGRect(x: screen.midX - w / 2, y: screen.minY + (18 - 14 * (1 - opens)) * k, width: w, height: h)
            var layer = context
            layer.opacity = opens
            layer.fill(round(panel, 14), with: .color(Color(hex: 0x17171A).opacity(0.97)))
            layer.stroke(round(panel, 14), with: .color(.white.opacity(0.14)), lineWidth: k)
            let on = part(2.75, 0.25)
            for (at, name) in ["speaker.wave.2.fill", "keyboard", "textformat.size", "rectangle.lefthalf.inset.filled"].enumerated() {
                let tile = CGRect(x: panel.minX + (12 + Double(at) * 54.6) * k, y: panel.minY + 14 * k, width: 48 * k, height: 48 * k)
                let lit = at == 0 ? on : 0
                layer.fill(round(tile, 11), with: .color(Color(hex: 0x26262B)))
                layer.fill(round(tile, 11), with: .color(Theme.accent.opacity(lit)))
                let stage = Stage(context: layer, k: k, t: t, phone: phone)
                stage.symbol(name, CGPoint(x: tile.midX, y: tile.midY), 22, lit > 0.5 ? Theme.onAccent : Theme.text)
            }
            finger(CGPoint(x: panel.minX + 36 * k, y: panel.minY + 40 * k), at: 2.7)
        }
        finger(CGPoint(x: handle.x, y: handle.y + 3 * k), at: 1.05)
    }

    /// A tap on the big A, and what the PC shows grows.
    private func text() {
        let screen = phone ? device(70, 44, 340, 172) : device(92, 26, 296, 214)
        night(screen, 0.8, moon: false)
        let grows = part(1.9, 0.5)
        let page = CGRect(x: screen.minX + 20 * k, y: screen.minY + 22 * k, width: screen.width - 110 * k, height: screen.height - 40 * k)
        fill(page, 7, Self.paper)
        var inside = context
        inside.clip(to: round(page, 7))
        let (line, gap) = (mix(3.4, 7, grows), mix(9, 18, grows))
        var y = 14.0
        for (at, long) in [0.52, 0.86, 0.78, 0.9, 0.6, 0.84, 0.72, 0.88, 0.5, 0.8, 0.9, 0.7, 0.82, 0.6].enumerated() {
            let thick = at == 0 ? line * 1.7 : line
            let bar = CGRect(x: page.minX + 14 * k, y: page.minY + y * k, width: (page.width - 28 * k) * long, height: thick * k)
            inside.fill(round(bar, thick / 2), with: .color(Color(hex: at == 0 ? 0x22222A : 0x8D8D96)))
            y += (at == 0 ? 1.5 : 1) * gap
        }
        let lit = part(1.35, 0.2)
        for (at, size) in [15.0, 25.0].enumerated() {
            let key = CGRect(x: page.maxX + 14 * k, y: page.minY + (4 + Double(at) * 62) * k, width: 52 * k, height: 52 * k)
            let on = at == 1 ? lit : 1 - lit
            fill(key, 12, Color(hex: 0x1E1E22))
            fill(key, 12, Theme.accent, on)
            var letter = context.resolve(Text(verbatim: "A").font(.custom("Geist-SemiBold", fixedSize: size * k)))
            letter.shading = .color(on > 0.5 ? Theme.onAccent : Theme.text)
            context.draw(letter, at: CGPoint(x: key.midX, y: key.midY))
            if at == 1 { finger(CGPoint(x: key.midX + 6 * k, y: key.midY + 8 * k), at: 1.3) }
        }
    }

    /// A line on this device, and the same one on the PC.
    private func pen() {
        let pad = device(28, 78, 180, 132)
        let screen = monitor(262, 44, 190, 126)
        fill(pad, 8, Color(hex: 0x101013))
        fill(screen, 5, Self.paper)
        let drawn = part(0.5, 0.01) * min(max((t - 0.5) / 2.9, 0), 1)
        func curve(in rect: CGRect) -> Path {
            var path = Path()
            func at(_ x: Double, _ y: Double) -> CGPoint { CGPoint(x: rect.minX + rect.width * x, y: rect.minY + rect.height * y) }
            path.move(to: at(0.12, 0.66))
            path.addCurve(to: at(0.44, 0.44), control1: at(0.2, 0.12), control2: at(0.4, 0.1))
            path.addCurve(to: at(0.55, 0.62), control1: at(0.47, 0.75), control2: at(0.36, 0.86))
            path.addCurve(to: at(0.88, 0.34), control1: at(0.7, 0.42), control2: at(0.76, 0.86))
            return path.trimmedPath(from: 0, to: drawn)
        }
        let style = StrokeStyle(lineWidth: 3.2 * k, lineCap: .round, lineJoin: .round)
        let here = curve(in: pad)
        context.stroke(here, with: .color(Theme.accent), style: style)
        context.stroke(curve(in: screen), with: .color(Color(hex: 0x22222A)), style: style)
        if let tip = here.currentPoint, drawn > 0 {
            let away = part(3.6, 0.4)
            var pencil = context
            pencil.opacity = 1 - 0.85 * away
            pencil.translateBy(x: tip.x + 14 * away * k, y: tip.y - 14 * away * k)
            pencil.rotate(by: .degrees(38))
            var body = Path()
            body.move(to: .zero)
            body.addLine(to: CGPoint(x: -4 * k, y: -12 * k))
            body.addLine(to: CGPoint(x: -4 * k, y: -74 * k))
            body.addQuadCurve(to: CGPoint(x: 4 * k, y: -74 * k), control: CGPoint(x: 0, y: -79 * k))
            body.addLine(to: CGPoint(x: 4 * k, y: -12 * k))
            body.closeSubpath()
            pencil.fill(body, with: .color(Color(hex: 0xF4F4F5)))
        }
    }

    /// A button here opens something there.
    private func buttons() {
        let pad = phone ? device(48, 32, 104, 204) : device(26, 66, 196, 146)
        let screen = monitor(phone ? 206 : 262, 44, phone ? 232 : 190, phone ? 146 : 126)
        night(screen)
        let names = ["speaker.slash.fill", "camera.fill", "folder.fill", "play.fill", "doc.on.doc.fill", "moon.fill"]
        let columns = phone ? 2 : 3
        let gap = 9.0 * k
        let side = min((pad.width - gap * Double(columns + 1)) / Double(columns), 60 * k)
        let rows = names.count / columns
        let left = pad.midX - (side * Double(columns) + gap * Double(columns - 1)) / 2
        let top = pad.midY - (side * Double(rows) + gap * Double(rows - 1)) / 2
        let lit = part(1.2, 0.15) * (1 - part(3.4, 0.5))
        for (at, name) in names.enumerated() {
            let key = CGRect(x: left + (side + gap) * Double(at % columns), y: top + (side + gap) * Double(at / columns), width: side, height: side)
            let on = at == 2 ? lit : 0
            fill(key, 12, Color(hex: 0x1E1E22))
            fill(key, 12, Theme.accent, on)
            symbol(name, CGPoint(x: key.midX, y: key.midY), 19, on > 0.5 ? Theme.onAccent : Theme.text)
            if at == 2 { finger(CGPoint(x: key.midX + 5 * k, y: key.midY + 8 * k), at: 1.2) }
        }
        let opens = part(1.55, 0.4)
        guard opens > 0 else { return }
        let size = 0.86 + 0.14 * opens
        let (w, h) = (screen.width * 0.62 * size, screen.height * 0.66 * size)
        let window = CGRect(x: screen.midX - w / 2, y: screen.midY - h / 2, width: w, height: h)
        fill(window, 5, Self.paper, opens)
        fill(CGRect(x: window.minX, y: window.minY, width: window.width, height: 11 * k), 4, Color(hex: 0xCFCFC8), opens)
        for at in 0..<6 {
            let folder = CGRect(x: window.minX + (12 + Double(at % 3) * 34) * k * size, y: window.minY + (20 + Double(at / 3) * 26) * k * size,
                                width: 22 * k * size, height: 16 * k * size)
            fill(folder, 3, Color(hex: 0xE3B44C), opens)
        }
    }

    /// Fingers move a page, as on a touchscreen.
    private func fingers() {
        let screen = phone ? device(70, 44, 340, 172) : device(92, 26, 296, 214)
        night(screen, 0.8, moon: false)
        let page = screen.insetBy(dx: 44 * k, dy: 16 * k)
        fill(page, 7, Self.paper)
        let moved = (part(1.0, 0.9) + part(2.8, 0.9)) * 58
        var inside = context
        inside.clip(to: round(page, 7))
        for at in 0..<9 {
            let y = page.minY + (12 + Double(at) * 40 - moved) * k
            inside.fill(round(CGRect(x: page.minX + 12 * k, y: y, width: 44 * k, height: 30 * k), 5),
                        with: .color([Color(hex: 0x2D4254), Color(hex: 0x6E8B74), Color(hex: 0xC59A5B)][at % 3]))
            inside.fill(round(CGRect(x: page.minX + 66 * k, y: y + 5 * k, width: page.width - 110 * k, height: 6 * k), 3),
                        with: .color(Color(hex: 0x3A3A42)))
            inside.fill(round(CGRect(x: page.minX + 66 * k, y: y + 18 * k, width: page.width - 140 * k, height: 5 * k), 2.5),
                        with: .color(Color(hex: 0xA2A2AA)))
        }
        for start in [1.0, 2.8] {
            let up = part(start, 0.9)
            let spot = CGPoint(x: page.maxX - 66 * k, y: page.maxY - (34 + 58 * up) * k)
            finger(spot, at: start, stays: 0.65)
            finger(CGPoint(x: spot.x + 34 * k, y: spot.y - 9 * k), at: start, stays: 0.65)
        }
    }

    /// The app opens, finds the PC, and the picture is there.
    private func auto() {
        let pad = phone ? device(40, 78, 176, 96, lit: part(1.6, 0.3)) : device(28, 72, 184, 136, lit: part(1.6, 0.3))
        let screen = monitor(282, 52, 172, 116)
        night(screen)
        let comes = part(1.8, 0.5)
        fill(pad, 8, Color(hex: 0x101013))
        if comes < 1 {
            var logo = context
            logo.opacity = part(0.25, 0.35) * (1 - comes)
            logo.draw(Image("LogoImage"), in: CGRect(x: pad.midX - 17 * k, y: pad.midY - 17 * k, width: 34 * k, height: 34 * k))
        }
        night(pad, comes)
        for at in 0..<5 {
            let dot = CGRect(x: ((phone ? 226 : 222) + Double(at) * 11.5) * k, y: (phone ? 122 : 118) * k, width: 5 * k, height: 5 * k)
            fill(dot, 2.5, Color(hex: 0x34343B))
            fill(dot, 2.5, Theme.accent, part(0.75 + Double(at) * 0.16, 0.2))
        }
        let done = part(2.4, 0.3)
        if done > 0 {
            let spot = CGPoint(x: pad.midX, y: pad.midY)
            let radius = (13 + 4 * done) * k
            context.fill(Path(ellipseIn: CGRect(x: spot.x - radius, y: spot.y - radius, width: 2 * radius, height: 2 * radius)),
                         with: .color(Theme.accent.opacity(done)))
            symbol("checkmark", spot, 15, Theme.onAccent.opacity(done))
        }
    }
}
