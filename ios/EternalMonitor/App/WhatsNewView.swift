import SwiftUI

/// What's new: once after an update that brought something big, before the
/// picture, and any time from Settings. The things, a moving picture and a
/// sentence for the chosen one, and the fixes in one closed line.
struct WhatsNewView: View {
    let since: WhatsNewSince
    /// It came after an update, not from Settings.
    var afterUpdate = false
    let done: () -> Void

    @ObservedObject private var language = LanguageStore.shared
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var textSize
    @State private var chosen = 0
    @State private var plays = 0
    @State private var opensFixes = false
    @State private var showsAll = false

    var body: some View {
        GeometryReader { geometry in
            let wide = geometry.size.width >= 740 && !textSize.isAccessibilitySize
            VStack(spacing: 0) {
                ScrollView {
                    VStack(alignment: .leading, spacing: 0) {
                        if showsAll { changes } else { page(wide: wide) }
                    }
                    .frame(maxWidth: wide ? 940 : 560, alignment: .leading)
                    .padding(EdgeInsets(top: wide ? 40 : 28, leading: wide ? 36 : 22, bottom: 20, trailing: wide ? 36 : 22))
                    .frame(maxWidth: .infinity)
                }
                .scrollsBesideTheCamera()
                .scrollBounceBehavior(.basedOnSize)
                // Nothing runs under the clock.
                .overlay(alignment: .top) {
                    Color.clear.frame(height: 0).background(Theme.canvas, ignoresSafeAreaEdges: .top)
                }
                .id(showsAll)
                .transition(.opacity)
                bottom(wide: wide, low: geometry.size.isLowPage)
            }
        }
        .besideWindowButtons(.top)
        .background(Theme.canvas.ignoresSafeArea())
        .animation(Motion.fade, value: showsAll)
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(.isModal)
        .accessibilityIdentifier("whatsNew")
    }

    private func heading(_ text: String) -> some View {
        Text(text)
            .font(.app(30, .semibold, relativeTo: .title))
            // Larger, the app's name doesn't fit across an iPhone.
            .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility2 : .accessibility5))
            .foregroundStyle(Theme.text)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityAddTraits(.isHeader)
    }

    @ViewBuilder private func page(wide: Bool) -> some View {
        heading(L("What's new in EternalMonitor"))
        if afterUpdate {
            CalmLine(text: L("Your computers and your settings are still here."))
                .padding(.top, 8)
        }
        Group {
            if wide {
                HStack(alignment: .top, spacing: 26) {
                    VStack(spacing: 10) {
                        ForEach(Array(since.cards.enumerated()), id: \.element.id) { at, thing in card(thing, at: at) }
                    }
                    .frame(maxWidth: 340)
                    if since.cards.indices.contains(chosen) {
                        VStack(alignment: .leading, spacing: 0) {
                            picture(since.cards[chosen])
                            Text(since.cards[chosen].title.said)
                                .font(.app(22, .semibold, relativeTo: .title3))
                                .foregroundStyle(Theme.text)
                                .padding(.top, 18)
                                .accessibilityHidden(true)
                            detail(since.cards[chosen]).padding(.top, 6)
                        }
                        .id(chosen)
                        .transition(.opacity)
                    }
                }
            } else {
                // The chosen one opens in its place.
                VStack(spacing: 10) {
                    ForEach(Array(since.cards.enumerated()), id: \.element.id) { at, thing in card(thing, at: at, opens: true) }
                }
            }
        }
        .padding(.top, 22)
        if !since.fixes.isEmpty {
            ThingsGrid(things: [], fixes: since.fixes, isOpen: $opensFixes)
                .modifier(ThingsFrame())
                .padding(.top, 14)
        }
    }

    private func card(_ thing: WhatsNewRelease.Thing, at: Int, opens: Bool = false) -> some View {
        let isChosen = at == chosen
        let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
        return VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : Motion.screen) { chosen = at }
                plays += 1
            } label: {
                VStack(alignment: .leading, spacing: 5) {
                    KindWord(kind: thing.kind)
                    Text(thing.title.said)
                        .font(.app(17, .semibold, relativeTo: .body))
                        .foregroundStyle(Theme.text)
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .padding(14)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("\(thing.title.said), \(thing.kind.word)")
            .accessibilityHint(thing.detail.said)
            .accessibilityAddTraits(isChosen ? .isSelected : [])
            .accessibilityIdentifier("whatsNew.\(thing.id)")
            if opens, isChosen {
                VStack(alignment: .leading, spacing: 0) {
                    picture(thing)
                    detail(thing).padding(.top, 12)
                }
                .padding(EdgeInsets(top: 0, leading: 14, bottom: 16, trailing: 14))
                .transition(.opacity)
            }
        }
        .background(shape.fill(isChosen ? Theme.accent.opacity(0.08) : Theme.surface))
        .overlay(shape.strokeBorder(isChosen ? Theme.accent : Theme.border, lineWidth: isChosen ? 1.5 : 1))
        .clipShape(shape)
        .contentShape(.hoverEffect, shape)
        .hoverEffect(.highlight)
    }

    @ViewBuilder private func picture(_ thing: WhatsNewRelease.Thing) -> some View {
        if let scene = thing.picture {
            WhatsNewPicture(scene: scene)
                .id("\(thing.id) \(plays)")
                .overlay(alignment: .bottomTrailing) {
                    if !reduceMotion {
                        Button { plays += 1 } label: {
                            Image(systemName: "arrow.clockwise")
                                .font(.system(size: 14, weight: .semibold))
                                .foregroundStyle(Theme.textMuted)
                                .frame(width: 44, height: 44)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(L("Play again"))
                        .accessibilityIdentifier("whatsNew.again")
                    }
                }
        }
    }

    private func detail(_ thing: WhatsNewRelease.Thing) -> some View {
        Text(thing.detail.said)
            .font(.app(17, relativeTo: .body))
            .foregroundStyle(Theme.textMuted)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityHidden(true)
    }

    // MARK: - All changes

    @ViewBuilder private var changes: some View {
        heading(L("All changes"))
        ForEach(WhatsNewRelease.all.filter { release in AppVersion(WhatsNew.current).map { release.version <= $0 } ?? true }, id: \.name) { release in
            Text(L("Version \(release.name)"))
                .font(.app(15, .medium, relativeTo: .callout))
                .foregroundStyle(Theme.textMuted)
                .padding(.top, 24)
                .padding(.bottom, 10)
                .accessibilityAddTraits(.isHeader)
            ReleaseChanges(release: release)
        }
    }

    /// `low`: an iPhone on its side keeps its room for the page.
    private func bottom(wide: Bool, low: Bool) -> some View {
        BesideOrBelow(below: textSize.isAccessibilitySize && !low) {
            Button(showsAll ? L("Back") : L("All changes")) { showsAll.toggle() }
                .buttonStyle(ConnectButtonStyle(kind: .quiet))
                .accessibilityIdentifier("whatsNew.all")
                // Its words start where the page's do.
                .padding(.leading, -24)
            Button(L("Done"), action: done)
                .buttonStyle(ConnectButtonStyle(kind: .primary))
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("whatsNew.done")
        }
        .dynamicTypeSize(...(low ? .xxxLarge : .accessibility5))
        .frame(maxWidth: wide ? 940 : 560)
        .padding(.horizontal, wide ? 36 : 22)
        .padding(.vertical, 14)
        .frame(maxWidth: .infinity)
        .background(Theme.canvas)
        .overlay(alignment: .top) { Rectangle().fill(Theme.border).frame(height: 1) }
        .background {
            Button("", action: { if showsAll { showsAll = false } else { done() } })
                .keyboardShortcut(.cancelAction)
                .opacity(0)
                .accessibilityHidden(true)
        }
    }
}

extension [String: String] {
    /// A release's text in the app's language, for this device.
    var said: String {
        DeviceNoun.worded(self[LanguageStore.shared.current.rawValue] ?? self["en"] ?? "")
    }
}

extension WhatsNewRelease.Kind {
    var word: String {
        switch self {
        case .new: L("New")
        case .better: L("Better")
        case .fixed: L("Fixed")
        }
    }
}

/// "New", "Better" or "Fixed" in its colour.
private struct KindWord: View {
    let kind: WhatsNewRelease.Kind
    /// In a column that is as wide as the longest of the three.
    var inColumn = false

    var body: some View {
        ZStack(alignment: .leading) {
            if inColumn {
                ForEach([WhatsNewRelease.Kind.new, .better, .fixed], id: \.self) { text($0).hidden() }
            }
            text(kind).foregroundStyle(kind == .new ? Theme.accent : kind == .better ? Theme.accentMuted : Theme.textMuted)
        }
        .accessibilityHidden(true)
    }

    private func text(_ kind: WhatsNewRelease.Kind) -> some View {
        Text(kind.word).font(.app(15, .semibold, relativeTo: .callout)).fixedSize()
    }
}

private struct CalmLine: View {
    let text: String

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Image(systemName: "checkmark")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(Theme.accent)
                .accessibilityHidden(true)
            Text(text)
                .font(.app(16, relativeTo: .callout))
                .foregroundStyle(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// Words that open what is under them, with the arrow right behind them.
private struct FoldLine: View {
    let text: String
    var weight = AppFontFace.regular
    @Binding var isOpen: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button {
            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) { isOpen.toggle() }
        } label: {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(text)
                    .font(.app(16, weight, relativeTo: .callout))
                    .foregroundStyle(Theme.text)
                    .multilineTextAlignment(.leading)
                Image(systemName: "chevron.down")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(Theme.textMuted)
                    .rotationEffect(.degrees(isOpen ? 180 : 0))
            }
            // A finger's worth, without moving the rows apart.
            .contentShape(Rectangle().inset(by: -12))
        }
        .buttonStyle(.plain)
        .accessibilityValue(isOpen ? L("Open") : L("Closed"))
    }
}

/// What a release brings, in one grid wherever it is listed: the kind, as wide
/// as the longest of the three words, then the thing. The fixes are the last
/// row, closed until it is tapped, and stand at the same edge.
private struct ThingsGrid: View {
    let things: [WhatsNewRelease.Thing]
    let fixes: [WhatsNewRelease.Thing]
    @Binding var isOpen: Bool
    @Environment(\.dynamicTypeSize) private var textSize

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            ForEach(things.grouped) { thing in
                row(thing.kind) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(thing.title.said)
                            .font(.app(16, relativeTo: .callout))
                            .foregroundStyle(Theme.text)
                        if !thing.detail.isEmpty {
                            Text(thing.detail.said)
                                .font(.app(15, relativeTo: .callout))
                                .foregroundStyle(Theme.textMuted)
                        }
                    }
                    .fixedSize(horizontal: false, vertical: true)
                }
                .accessibilityElement(children: .combine)
                .accessibilityValue(thing.kind.word)
            }
            if !fixes.isEmpty {
                row(.fixed) {
                    VStack(alignment: .leading, spacing: 0) {
                        FoldLine(text: FixesCount.text(fixes.count), isOpen: $isOpen)
                            .accessibilityHint(L("Fixed"))
                            .accessibilityIdentifier("whatsNew.fixes")
                        if isOpen {
                            VStack(alignment: .leading, spacing: 8) {
                                ForEach(fixes) { fix in
                                    Text(fix.title.said)
                                        .font(.app(16, relativeTo: .callout))
                                        .foregroundStyle(Theme.textMuted)
                                        .fixedSize(horizontal: false, vertical: true)
                                        .accessibilityIdentifier("whatsNew.fix.\(fix.id)")
                                }
                            }
                            .padding(.top, 10)
                            .transition(.opacity)
                        }
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .clipped()
    }

    @ViewBuilder private func row(_ kind: WhatsNewRelease.Kind, @ViewBuilder content: () -> some View) -> some View {
        if textSize.isAccessibilitySize {
            VStack(alignment: .leading, spacing: 2) {
                KindWord(kind: kind)
                content()
            }
        } else {
            HStack(alignment: .firstTextBaseline, spacing: 18) {
                KindWord(kind: kind, inColumn: true)
                content()
            }
        }
    }
}

private struct ThingsFrame: ViewModifier {
    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
        content
            .padding(16)
            .background(shape.fill(Theme.surface))
            .overlay(shape.strokeBorder(Theme.border, lineWidth: 1))
    }
}

/// One release in All changes: new and better open, fixes closed.
private struct ReleaseChanges: View {
    let release: WhatsNewRelease
    @State private var opensFixes = false

    var body: some View {
        ThingsGrid(things: release.things.filter { $0.kind != .fixed },
                   fixes: release.things.filter { $0.kind == .fixed },
                   isOpen: $opensFixes)
            .modifier(ThingsFrame())
    }
}

/// Connect screen: a small update has just come. One line, and what it fixed
/// behind it.
struct UpdatedLine: View {
    @ObservedObject private var news = WhatsNew.shared
    @ObservedObject private var language = LanguageStore.shared
    @State private var opensAll = false
    @State private var opensFixes = false

    var body: some View {
        if let since = news.line {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 12) {
                    Image(systemName: "checkmark.circle.fill")
                        .font(.system(size: 18))
                        .foregroundStyle(Theme.accent)
                        .accessibilityHidden(true)
                    Text(L("Updated. Everything is as it was"))
                        .font(.app(15, .semibold, relativeTo: .headline))
                        .foregroundStyle(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                    Button(L("OK")) { withAnimation(Motion.fade) { news.closeLine() } }
                        .buttonStyle(PillButtonStyle())
                        .accessibilityIdentifier("updated.ok")
                }
                VStack(alignment: .leading, spacing: 14) {
                    if !since.others.isEmpty { FoldLine(text: L("What's new"), weight: .medium, isOpen: $opensAll) }
                    if since.others.isEmpty || opensAll {
                        ThingsGrid(things: since.others, fixes: since.fixes, isOpen: $opensFixes)
                            .transition(.opacity)
                    }
                }
                // Where the words above begin.
                .padding(.leading, 30)
                .padding(.top, 8)
            }
            .card(padding: 16)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("updated.line")
            .transition(.opacity)
        }
    }
}
