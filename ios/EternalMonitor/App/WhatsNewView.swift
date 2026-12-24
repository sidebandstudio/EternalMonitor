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
                .scrollBounceBehavior(.basedOnSize)
                .id(showsAll)
                .transition(.opacity)
                bottom(wide: wide)
            }
        }
        .background(Theme.canvas.ignoresSafeArea())
        .animation(Motion.fade, value: showsAll)
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(.isModal)
        .accessibilityIdentifier("whatsNew")
    }

    private func heading(_ text: String) -> some View {
        Text(text)
            .font(.app(30, .semibold, relativeTo: .title))
            .foregroundStyle(Theme.text)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityAddTraits(.isHeader)
    }

    @ViewBuilder private func page(wide: Bool) -> some View {
        heading(L("What's new in EternalMonitor"))
        if afterUpdate {
            CheckLine(text: L("Your computers and your settings are still here."), color: Theme.accent)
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
            FixesFold(fixes: since.fixes, isOpen: $opensFixes)
                .padding(.horizontal, 16)
                .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(Theme.surface))
                .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(Theme.border, lineWidth: 1))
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
                VStack(alignment: .leading, spacing: 7) {
                    KindTag(kind: thing.kind)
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
            .accessibilityLabel("\(thing.title.said), \(KindTag.word(thing.kind))")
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

    private func bottom(wide: Bool) -> some View {
        BesideOrBelow(below: textSize.isAccessibilitySize) {
            Button(showsAll ? L("Back") : L("All changes")) { showsAll.toggle() }
                .buttonStyle(ConnectButtonStyle(kind: .quiet))
                .accessibilityIdentifier("whatsNew.all")
            Button(L("Done"), action: done)
                .buttonStyle(ConnectButtonStyle(kind: .primary))
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("whatsNew.done")
        }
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

/// "New" or "Better", with its sign.
struct KindTag: View {
    let kind: WhatsNewRelease.Kind

    static func word(_ kind: WhatsNewRelease.Kind) -> String {
        switch kind {
        case .new: L("New")
        case .better: L("Better")
        case .fixed: L("Fixed")
        }
    }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 7, style: .continuous)
        HStack(spacing: 5) {
            Image(systemName: kind == .new ? "asterisk" : kind == .better ? "arrow.up" : "checkmark")
                .font(.system(size: 10, weight: .bold))
            Text(Self.word(kind)).font(.app(13, .semibold, relativeTo: .caption))
        }
        .foregroundStyle(kind == .new ? Theme.onAccent : kind == .better ? Theme.accent : Theme.textMuted)
        .padding(.horizontal, 9)
        .padding(.vertical, 4)
        .background(shape.fill(kind == .new ? Theme.accent : kind == .better ? Theme.accent.opacity(0.06) : Theme.surfaceRaised))
        .overlay(shape.strokeBorder(kind == .better ? Theme.accent.opacity(0.6) : .clear, lineWidth: 1))
        .accessibilityHidden(true)
    }
}

private struct CheckLine: View {
    let text: String
    var color = Theme.textMuted

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Image(systemName: "checkmark")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(color)
                .accessibilityHidden(true)
            Text(text)
                .font(.app(16, relativeTo: .callout))
                .foregroundStyle(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// All fixes in one line, closed until it is tapped.
struct FixesFold: View {
    let fixes: [WhatsNewRelease.Thing]
    @Binding var isOpen: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : Motion.screen) { isOpen.toggle() }
            } label: {
                HStack(spacing: 12) {
                    Text(FixesCount.text(fixes.count))
                        .font(.app(17, .medium, relativeTo: .body))
                        .foregroundStyle(Theme.text)
                    Spacer(minLength: 0)
                    Image(systemName: "chevron.down")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(Theme.textMuted)
                        .rotationEffect(.degrees(isOpen ? 180 : 0))
                }
                .frame(minHeight: 52)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(isOpen ? L("Open") : L("Closed"))
            .accessibilityIdentifier("whatsNew.fixes")
            if isOpen {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(fixes) { CheckLine(text: $0.title.said) }
                }
                .padding(.bottom, 16)
                .transition(.opacity)
            }
        }
        .clipped()
    }
}

/// One release in All changes: new and better open, fixes closed.
private struct ReleaseChanges: View {
    let release: WhatsNewRelease
    @State private var opensFixes = false

    var body: some View {
        let others = release.things.filter { $0.kind != .fixed }
        let fixes = release.things.filter { $0.kind == .fixed }
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(others.enumerated()), id: \.element.id) { at, thing in
                if at > 0 { SettingsLine() }
                VStack(alignment: .leading, spacing: 7) {
                    KindTag(kind: thing.kind)
                    Text(thing.title.said)
                        .font(.app(17, .medium, relativeTo: .body))
                        .foregroundStyle(Theme.text)
                    if !thing.detail.isEmpty {
                        Text(thing.detail.said)
                            .font(.app(15, relativeTo: .callout))
                            .foregroundStyle(Theme.textMuted)
                    }
                }
                .fixedSize(horizontal: false, vertical: true)
                .padding(.vertical, 14)
                .accessibilityElement(children: .combine)
                .accessibilityValue(KindTag.word(thing.kind))
            }
            if !fixes.isEmpty {
                if !others.isEmpty { SettingsLine() }
                FixesFold(fixes: fixes, isOpen: $opensFixes)
            }
        }
        .padding(.horizontal, 16)
        .background(RoundedRectangle(cornerRadius: 16, style: .continuous).fill(Theme.surface))
        .overlay(RoundedRectangle(cornerRadius: 16, style: .continuous).strokeBorder(Theme.border, lineWidth: 1))
    }
}

/// Connect screen: a small update has just come. One line, and what it fixed
/// behind it.
struct UpdatedLine: View {
    @ObservedObject private var news = WhatsNew.shared
    @ObservedObject private var language = LanguageStore.shared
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
                ForEach(since.others) { CheckLine(text: $0.title.said).padding(.top, 10) }
                if !since.fixes.isEmpty { FixesFold(fixes: since.fixes, isOpen: $opensFixes) }
            }
            .card(padding: 16)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("updated.line")
            .transition(.opacity)
        }
    }
}
