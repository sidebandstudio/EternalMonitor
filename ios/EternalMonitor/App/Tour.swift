import SwiftUI

/// The short tour: at most three things to do once in the app itself, when
/// the first picture is there. It blocks nothing, and whatever gets in its
/// way ends it.
struct Tour: Equatable {
    enum Step: Equatable { case handle, text, side, picture }

    /// What it says when it is over.
    enum Ending { case done, skipped }

    /// This device's first picture is still to come, or Settings asked for
    /// the tour. Never set by an update.
    static let waitsKey = "tourWaits"

    let steps: [Step]
    private(set) var at = 0

    /// Only what is so with this PC, in this mode.
    init(_ facts: ControlPanel.Facts) {
        var steps = [Step.handle]
        if facts.screen.mode == .secondScreen {
            if facts.screen.can(.text), facts.screen.text != .bigger { steps.append(.text) }
            if facts.screen.can(.side) { steps.append(.side) }
        } else if !facts.isTablet, facts.hasBars, !facts.fills {
            steps.append(.picture)
        }
        self.steps = steps
    }

    var step: Step { steps[at] }
    var isLast: Bool { at == steps.count - 1 }

    mutating func goOn() { at += 1 }

    /// What the bubble says and points at, for what is open now.
    func words(open page: ControlPanel.Page?) -> String {
        switch (step, page) {
        case (.handle, _): L("Tap this small bar for the controls")
        case (_, nil): L("Tap the bar again to go on")
        case (_, .deck): L("Tap Screen to go on")
        case (.text, _): L("Too small to read? Tap the big A")
        case (.side, .position): L("Tap the side it really sits on")
        case (.side, _): L("Is your iPad on another side? Tap Position")
        case (.picture, _): L("Black bars? Tap Picture to fill the screen")
        }
    }

    func target(on page: ControlPanel.Page) -> ControlPanel.Action? {
        // Somebody looks at the buttons meanwhile.
        if page == .deck { return .tab(.tiles) }
        return switch step {
        case .handle: nil
        case .text: .text(.bigger)
        case .side: page == .position ? nil : .position
        case .picture: .fit
        }
    }
}

extension EnvironmentValues {
    /// The control the tour points at.
    @Entry var tourTarget: ControlPanel.Action?
}

/// Where the handle is, and the control the tour points at.
struct TourPlaces: PreferenceKey {
    var handle: Anchor<CGRect>?
    var control: Anchor<CGRect>?

    static let defaultValue = TourPlaces()
    static func reduce(value: inout TourPlaces, nextValue: () -> TourPlaces) {
        let next = nextValue()
        value.handle = next.handle ?? value.handle
        value.control = next.control ?? value.control
    }
}

/// The bubble under the handle, or under the panel so that it covers none of
/// the controls. Afterwards one sentence in the same place.
struct TourLayer: View {
    let places: TourPlaces
    let page: ControlPanel.Page?
    /// Where the open panel ends.
    let panelEnd: CGFloat
    let focus: ControlPanel.Action?
    let frames: PanelFrames
    @Binding var height: CGFloat
    let act: (ControlPanel.Action) -> Void

    @EnvironmentObject private var model: StreamControlsModel
    @ObservedObject private var language = LanguageStore.shared
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var textSize

    var body: some View {
        GeometryReader { geometry in
            let handle = places.handle.map { geometry[$0] }
            let control = page == nil ? handle : places.control.map { geometry[$0] }
            let x = control?.midX ?? geometry.size.width / 2
            let y = page == nil ? (handle?.maxY ?? 0) + 7 : panelEnd + 14
            ZStack {
                if let tour = model.tour {
                    let words = tour.words(open: page)
                    BesidePoint(x: x, y: y, widest: textSize.isAccessibilitySize ? 560 : 340) {
                        TourBubble(tour: tour, words: words, open: page != nil, focus: focus, frames: frames, act: act)
                            // A little less on a screen with little room.
                            .dynamicTypeSize(...(geometry.size.height < 500 ? .accessibility1 : .accessibility5))
                            .environment(\.layoutDirection, language.layoutDirection)
                            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
                        // In the panel other controls lie between the two;
                        // there the frame around the right one shows it.
                        TourArrow().opacity(page == nil ? 1 : 0)
                    }
                    // The two fade as one.
                    .compositingGroup()
                    // It goes along with what it points at. With less motion
                    // the next one fades in where it belongs.
                    .id(reduceMotion ? words : "")
                    .transition(.opacity)
                } else if let ending = model.tourEnding {
                    TourWords(ending: ending)
                        .padding(.horizontal, 24)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                        .padding(.top, page == nil ? StreamControls.belowHandle : y)
                        .environment(\.layoutDirection, language.layoutDirection)
                        // Once the bubble and the panel are gone from there.
                        .transition(.asymmetric(insertion: .opacity.animation(Motion.fade.delay(0.25)), removal: .opacity))
                }
            }
            .animation(reduceMotion ? Motion.fade : Motion.screen, value: [x, y])
            .animation(Motion.fade, value: model.tour)
            .animation(Motion.fade, value: model.tourEnding)
        }
        .environment(\.layoutDirection, .leftToRight)
        // Someone draws: out of the way, as the handle is.
        .opacity(model.handleAway && page == nil ? 0 : 1)
        .allowsHitTesting(!(model.handleAway && page == nil))
    }
}

private struct TourBubble: View {
    let tour: Tour
    let words: String
    let open: Bool
    let focus: ControlPanel.Action?
    let frames: PanelFrames
    let act: (ControlPanel.Action) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(words)
                .font(.app(17, .semibold, relativeTo: .body))
                .fixedSize(horizontal: false, vertical: true)
                .padding(.trailing, 10)
                .accessibilityIdentifier("tour.words")
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 0) {
                    count
                    Spacer(minLength: 20)
                    buttons
                }
                VStack(alignment: .leading, spacing: 0) {
                    count
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 0) { buttons }
                        VStack(alignment: .leading, spacing: 0) { buttons }
                    }
                    .padding(.leading, -10)
                }
            }
        }
        .multilineTextAlignment(.leading)
        .foregroundStyle(Theme.onAccent)
        .padding(EdgeInsets(top: 13, leading: 17, bottom: 3, trailing: 7))
        .background(RoundedRectangle(cornerRadius: 15, style: .continuous).fill(Theme.accent))
        .compositingGroup()
        .shadow(color: .black.opacity(0.45), radius: 14, y: 8)
        .accessibilityElement(children: .contain)
        .accessibilityAction(.escape) { act(.tourSkip) }
        .accessibilityIdentifier("tour")
        .onAppear(perform: say)
        .onChange(of: words) { say() }
    }

    private func say() { AccessibilityNotification.Announcement(words).post() }

    private var count: some View {
        Text(L("\(tour.at + 1) of \(tour.steps.count)"))
            .font(.app(14, .medium, relativeTo: .footnote))
            .opacity(0.75)
            .fixedSize()
    }

    @ViewBuilder private var buttons: some View {
        // Where nothing follows, Skip does the same.
        if open, tour.step == .side || !tour.isLast {
            button(tour.step == .side ? L("Already correct") : L("Next"), .tourNext, "tour.next")
        }
        button(L("Skip"), .tourSkip, "tour.skip")
    }

    private func button(_ title: String, _ action: ControlPanel.Action, _ id: String) -> some View {
        Button { act(action) } label: {
            Text(title)
                .underline()
                .font(.app(15, .semibold, relativeTo: .subheadline))
                .fixedSize()
                .padding(.horizontal, 10)
                .frame(minWidth: 44, minHeight: 44)
        }
        .buttonStyle(TourButtonStyle(focused: focus == action))
        .accessibilityIdentifier(id)
        .panelItem(action, frames)
    }
}

private struct TourButtonStyle: ButtonStyle {
    let focused: Bool

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        configuration.label
            .background(shape.fill(Color.black.opacity(configuration.isPressed ? 0.14 : 0)))
            .overlay(shape.strokeBorder(Theme.onAccent, lineWidth: focused ? 2.5 : 0).padding(3))
            .contentShape(shape)
            .contentShape(.hoverEffect, shape)
            .hoverEffect(.highlight)
    }
}

/// Points up at the handle.
private struct TourArrow: View {
    var body: some View {
        RoundedRectangle(cornerRadius: 3).fill(Theme.accent)
            .frame(width: 14, height: 14)
            .rotationEffect(.degrees(45))
            .accessibilityHidden(true)
            .allowsHitTesting(false)
    }
}

/// The bubble with its middle at `x`, as far as the screen's edges allow, and
/// its arrow at `x`.
private struct BesidePoint: Layout {
    var x: CGFloat
    var y: CGFloat
    let widest: CGFloat

    var animatableData: AnimatablePair<CGFloat, CGFloat> {
        get { .init(x, y) }
        set { (x, y) = (newValue.first, newValue.second) }
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        proposal.replacingUnspecifiedDimensions()
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let most = ProposedViewSize(width: min(widest, bounds.width - 24), height: nil)
        let size = subviews[0].sizeThatFits(most)
        let left = max(12, min(bounds.width - size.width - 12, x - size.width / 2))
        subviews[0].place(at: CGPoint(x: bounds.minX + left, y: bounds.minY + y), proposal: ProposedViewSize(size))
        let arrow = max(left + 22, min(left + size.width - 22, x))
        subviews[1].place(at: CGPoint(x: bounds.minX + arrow, y: bounds.minY + y + 1), anchor: .center, proposal: .unspecified)
    }
}

private struct TourWords: View {
    let ending: Tour.Ending

    private var words: String {
        switch ending {
        case .done: L("That's all. The small bar stays up here")
        case .skipped: L("OK. It stays in Settings if you want it later")
        }
    }

    var body: some View {
        Text(words)
            .font(.app(16, .medium, relativeTo: .callout))
            .foregroundStyle(Theme.text)
            .multilineTextAlignment(.center)
            .padding(.horizontal, 20)
            .padding(.vertical, 10)
            .frame(minHeight: 48)
            .background(RoundedRectangle(cornerRadius: 24, style: .continuous).fill(Theme.surfaceRaised))
            .overlay(RoundedRectangle(cornerRadius: 24, style: .continuous).strokeBorder(Theme.borderStrong, lineWidth: 1))
            .allowsHitTesting(false)
            .accessibilityIdentifier("tour.ending")
            .onAppear { AccessibilityNotification.Announcement(words).post() }
    }
}
