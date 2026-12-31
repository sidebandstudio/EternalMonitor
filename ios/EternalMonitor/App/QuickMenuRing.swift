import SwiftUI

/// The quick menu over a pad, with what hears the Pencil for it.
struct QuickMenuLayer: View {
    @ObservedObject var menu: QuickMenuModel
    let active: Bool

    var body: some View {
        ZStack {
            PencilGestures(menu: menu, active: active)
            if let ring = menu.ring {
                GeometryReader { proxy in
                    QuickMenuRing(ring: ring, choose: menu.choose, close: menu.close)
                        .offset(x: -proxy.frame(in: .global).minX, y: -proxy.frame(in: .global).minY)
                }
                // Touches go to `PencilGestures`.
                .allowsHitTesting(false)
            }
            if let note = menu.note {
                GeometryReader { proxy in
                    QuickMenuNote(text: note.text)
                        .position(x: min(max(note.at.x, menu.screen.minX + 110), menu.screen.maxX - 110) - proxy.frame(in: .global).minX,
                                  y: min(max(note.at.y, menu.screen.minY + 40), menu.screen.maxY - 40) - proxy.frame(in: .global).minY)
                }
                .allowsHitTesting(false)
                .transition(.opacity)
            }
            #if DEBUG
            PencilPlayer.Tip()
            #endif
        }
        // On iPadOS 17 the SwiftUI layer itself can intercept taps on the
        // pad. Keep the Pencil interaction installed, even between gestures.
        .allowsHitTesting(menu.isOpen)
        .animation(Motion.fade, value: menu.note)
        .ignoresSafeArea()
        .streamSurfaceDirection()
    }
}

/// Why nothing came of a choice, where the tip was.
private struct QuickMenuNote: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.app(14, .medium))
            .foregroundStyle(Theme.text)
            .multilineTextAlignment(.center)
            .padding(.horizontal, 14)
            .padding(.vertical, 9)
            .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(Theme.surfaceRaised))
            .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(Theme.borderStrong, lineWidth: 1))
            .frame(maxWidth: 220)
            .accessibilityIdentifier("quickMenu.note")
    }
}

/// The actions around the tip. What is drawn follows what counts, never the
/// other way round: a choice made while the menu still grows is one.
struct QuickMenuRing: View {
    let ring: QuickMenuModel.Ring
    let choose: (Int) -> Void
    let close: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// From the first moment on, so that it has somewhere to grow from.
    @State private var isThere = false

    private var isOpen: Bool { ring.isOpen && isThere }
    private var frame: CGRect { ring.shape.bounds.offsetBy(dx: ring.middle.x, dy: ring.middle.y) }

    /// It grows out of the tip, also when it had to move in.
    private var tip: UnitPoint {
        UnitPoint(x: (ring.start.x - frame.minX) / max(1, frame.width), y: (ring.start.y - frame.minY) / max(1, frame.height))
    }

    var body: some View {
        ZStack {
            wayOut
            ForEach(Array(ring.places.enumerated()), id: \.offset) { at, place in
                QuickMenuKey(place: place, isChosen: ring.over == at, scale: ring.shape.scale)
                    .frame(width: ring.shape.key.width, height: ring.shape.key.height)
                    // Only this is animated: an action fills at once. The one
                    // that ran is seen a moment longer.
                    .animation(isOpen ? Motion.menuCome : ring.ran == at ? Motion.menuRan : Motion.menuLeave) {
                        $0.opacity(isOpen ? 1 : 0)
                    }
                    .offset(x: ring.shape.offset(at).x - ring.shape.bounds.midX, y: ring.shape.offset(at).y - ring.shape.bounds.midY)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(QuickMenuNames.spoken(place.name))
                    .accessibilityAddTraits(.isButton)
                    .accessibilityAction { choose(at) }
                    .accessibilityIdentifier("quickMenu.\(at)")
            }
        }
        .frame(width: ring.shape.bounds.width, height: ring.shape.bounds.height)
        .animation(isOpen ? Motion.menuCome : Motion.menuLeave) {
            $0.scaleEffect(isOpen || reduceMotion ? 1 : 0.92, anchor: tip)
        }
        .position(x: frame.midX, y: frame.midY)
        .onAppear { isThere = true }
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(.isModal)
        .accessibilityAction(.escape, close)
        // The keys grow with the text by themselves.
        .dynamicTypeSize(.large)
    }

    private var wayOut: some View {
        QuickMenuWayOut()
            .animation(isOpen ? Motion.menuCome : Motion.menuLeave) {
                $0.opacity(isOpen && ring.showsWayOut ? 1 : 0)
            }
            .offset(x: -ring.shape.bounds.midX, y: -ring.shape.bounds.midY)
    }
}

/// The middle, where nothing is chosen.
struct QuickMenuWayOut: View {
    var body: some View {
        Image(systemName: "xmark")
            .font(.system(size: 12, weight: .semibold))
            .foregroundStyle(Theme.textMuted)
            .frame(width: 32, height: 32)
            .background(Circle().fill(Theme.surfaceRaised.opacity(0.9)))
            .overlay(Circle().strokeBorder(Theme.borderStrong, lineWidth: 1))
            .accessibilityHidden(true)
    }
}

/// One action: its picture and its name. It fills at once.
struct QuickMenuKey: View {
    let place: QuickMenuModel.Place
    var isChosen = false
    var scale: CGFloat = 1

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 18 * scale, style: .continuous)
        VStack(spacing: 3 * scale) {
            Group {
                if let image = place.image {
                    Image(uiImage: image).resizable().interpolation(.high).scaledToFit()
                        .clipShape(RoundedRectangle(cornerRadius: 6 * scale, style: .continuous))
                } else {
                    Image(systemName: DeckSymbol.name(place.symbol)).font(.system(size: 20 * scale, weight: .medium))
                }
            }
            .frame(height: 22 * scale)
            QuickMenuNames.text(place.name, scale: scale)
        }
        .foregroundStyle(isChosen ? Theme.onAccent : Theme.text)
        .padding(.horizontal, QuickMenuNames.margin * scale)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(shape.fill(isChosen ? Theme.accent : Theme.surfaceRaised))
        .overlay(shape.strokeBorder(isChosen ? .clear : Theme.borderStrong, lineWidth: 1))
    }
}

/// The names on the keys. Two that belong together have the same height, so
/// that they look like a pair in every language.
enum QuickMenuNames {
    static let size: CGFloat = 12.5, margin: CGFloat = 5
    private static let pairs = [("smaller", "bigger"), ("undo", "redo")]

    static func places(_ buttons: [Deck.Button], _ pictures: [String: UIImage]) -> [QuickMenuModel.Place] {
        zip(buttons, even(buttons.map { ($0.name, $0.symbol) })).map { .init($0, named: $1, pictures: pictures) }
    }

    /// Both names of a pair on one line, or both on two.
    static func even(_ all: [(name: String, symbol: String)]) -> [String] {
        var names = all.map(\.name)
        for pair in pairs {
            guard let a = all.firstIndex(where: { $0.symbol == pair.0 }), let b = all.firstIndex(where: { $0.symbol == pair.1 }),
                  !fits(names[a]) || !fits(names[b]) else { continue }
            for at in [a, b] { names[at] = broken(names[at]) }
        }
        return names
    }

    /// As the keys show it. They and their text grow alike.
    static func text(_ name: String, scale: CGFloat = 1) -> some View {
        Text(name)
            .font(.app(size * scale, .medium))
            .multilineTextAlignment(.center)
            .lineSpacing(-1)
            .lineLimit(2)
            .minimumScaleFactor(0.72)
    }

    /// On one line, with some room left: what just fits here may not when it
    /// is drawn.
    private static func fits(_ name: String) -> Bool {
        let font = UIFont(name: AppFontFace.medium.postScriptName, size: size) ?? .systemFont(ofSize: size, weight: .medium)
        return (name as NSString).size(withAttributes: [.font: font]).width <= QuickMenuShape(count: 1).key.width - 2 * margin - 3
    }

    /// As it is said, whatever its lines.
    static func spoken(_ name: String) -> String {
        name.replacingOccurrences(of: "\n", with: " ").trimmingCharacters(in: .whitespaces)
    }

    /// Between the words, or after a single one. One that is too long and has
    /// no spaces breaks by itself.
    private static func broken(_ name: String) -> String {
        let middle = name.count / 2
        func off(_ at: String.Index) -> Int { abs(name.distance(from: name.startIndex, to: at) - middle) }
        guard let at = name.indices.filter({ name[$0] == " " }).min(by: { off($0) < off($1) }) else { return fits(name) ? name + "\n" : name }
        return name.replacingCharacters(in: at...at, with: "\n")
    }
}

extension QuickMenuModel.Place {
    init(_ button: Deck.Button, named name: String, pictures: [String: UIImage]) {
        self.init(id: button.id, name: name, symbol: button.symbol, image: button.picture.flatMap { pictures[$0] })
    }
}

extension Motion {
    /// The quick menu comes, goes, and shows a moment longer what it did.
    static let menuCome = Animation.easeOut(duration: 0.13)
    static let menuLeave = Animation.easeIn(duration: 0.09)
    static let menuRan = Animation.easeIn(duration: 0.14).delay(0.1)
}
