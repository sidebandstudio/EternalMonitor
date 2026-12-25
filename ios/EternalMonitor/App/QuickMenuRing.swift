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
            #if DEBUG
            PencilPlayer.Tip()
            #endif
        }
        .ignoresSafeArea()
        .streamSurfaceDirection()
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
                    .accessibilityLabel(place.name)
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
        Image(systemName: "xmark")
            .font(.system(size: 12, weight: .semibold))
            .foregroundStyle(Theme.textMuted)
            .frame(width: 32, height: 32)
            .background(Circle().fill(Theme.surfaceRaised.opacity(0.9)))
            .overlay(Circle().strokeBorder(Theme.borderStrong, lineWidth: 1))
            .animation(isOpen ? Motion.menuCome : Motion.menuLeave) {
                $0.opacity(isOpen && ring.showsWayOut ? 1 : 0)
            }
            .offset(x: -ring.shape.bounds.midX, y: -ring.shape.bounds.midY)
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
            Image(systemName: DeckSymbol.name(place.symbol))
                .font(.system(size: 20 * scale, weight: .medium))
                .frame(height: 22 * scale)
            Text(place.name)
                .font(.app(12.5 * scale, .medium))
                .multilineTextAlignment(.center)
                .lineSpacing(-1)
                .lineLimit(2)
                .minimumScaleFactor(0.72)
        }
        .foregroundStyle(isChosen ? Theme.onAccent : Theme.text)
        .padding(.horizontal, 5 * scale)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(shape.fill(isChosen ? Theme.accent : Theme.surfaceRaised))
        .overlay(shape.strokeBorder(isChosen ? .clear : Theme.borderStrong, lineWidth: 1))
    }
}

extension Motion {
    /// The quick menu comes, goes, and shows a moment longer what it did.
    static let menuCome = Animation.easeOut(duration: 0.13)
    static let menuLeave = Animation.easeIn(duration: 0.09)
    static let menuRan = Animation.easeIn(duration: 0.14).delay(0.1)
}
