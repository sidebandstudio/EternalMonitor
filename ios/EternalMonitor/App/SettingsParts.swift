import SwiftUI

// The pieces of the Settings sheet and its pages: a page of cards, a card of
// rows, and the rows.

/// One page of Settings: cards that scroll under the title and Done.
struct SettingsPage<Content: View>: View {
    let title: String
    /// The first page has its title at the side, as Get help does.
    var first = false
    let done: () -> Void
    @ViewBuilder let content: Content

    var body: some View {
        ScrollView {
            VStack(spacing: 14) { content }
                .padding(EdgeInsets(top: 10, leading: 22, bottom: 24, trailing: 22))
        }
        .scrollsBesideTheCamera()
        .background(Self.background.ignoresSafeArea())
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .keepsNavigationBar()
        .toolbar {
            if first { heading }
            ToolbarItem(placement: .topBarTrailing) {
                Button(L("Done"), action: done)
                    .font(.app(17, .semibold, relativeTo: .body))
                    .foregroundStyle(Theme.accent)
                    .keyboardShortcut(.cancelAction)
                    .accessibilityIdentifier("settings.done")
            }
        }
        .modifier(NoBarTitle(on: first))
        .toolbarBackground(Self.background, for: .navigationBar)
        .tint(Theme.accent)
    }

    @ToolbarContentBuilder private var heading: some ToolbarContent {
        let item = ToolbarItem(placement: .topBarLeading) {
            Text(title)
                .font(.app(23, .semibold, relativeTo: .title2))
                .foregroundStyle(Theme.text)
                .fixedSize()
                // In line with the cards.
                .padding(.leading, 8)
                .accessibilityAddTraits(.isHeader)
        }
        // iPadOS 26 puts what is in a bar on glass, like a button.
        #if compiler(>=6.2)
        if #available(iOS 26, *) { item.sharedBackgroundVisibility(.hidden) } else { item }
        #else
        item
        #endif
    }

    /// As in Get help.
    private static var background: Color { Color(hex: 0x0F0F11) }
}

/// Takes away the title in the middle of the bar. The page keeps its name.
private struct NoBarTitle: ViewModifier {
    let on: Bool

    func body(content: Content) -> some View {
        if !on {
            content
        } else if #available(iOS 18, *) {
            content.toolbar(removing: .title)
        } else {
            content.toolbar { ToolbarItem(placement: .principal) { Color.clear.frame(width: 1, height: 1) } }
        }
    }
}

/// Rows that belong together, with a line between them.
struct SettingsCard<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 18, style: .continuous)
        VStack(spacing: 0) { content }
            .background(Theme.surface)
            .clipShape(shape)
            .overlay(shape.strokeBorder(Theme.border, lineWidth: 1))
    }
}

struct SettingsLine: View {
    var body: some View { Rectangle().fill(Theme.border).frame(height: 1) }
}

/// The room a row takes, whatever is in it.
private struct SettingsRowSpace: ViewModifier {
    func body(content: Content) -> some View {
        content
            .padding(.horizontal, 18)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, minHeight: 62, alignment: .leading)
            .contentShape(Rectangle())
    }
}

/// What a row is called, and what that means in a few words.
struct SettingsLabel: View {
    let title: String
    var detail: String?
    var strong = false

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title).font(.app(17, strong ? .semibold : .medium, relativeTo: .body)).foregroundStyle(Theme.text)
            if let detail {
                Text(detail).font(.app(15, relativeTo: .callout)).foregroundStyle(Theme.textMuted)
            }
        }
        .multilineTextAlignment(.leading)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// A row with something beside its label, or under it when the text is very
/// large or the two don't fit.
struct SettingsRow<Trailing: View>: View {
    let title: String
    var detail: String?
    /// VoiceOver hears the title and the detail from the control instead.
    var controlSpeaks = false
    @ViewBuilder let trailing: Trailing
    @Environment(\.dynamicTypeSize) private var textSize

    var body: some View {
        BesideOrBelow(below: textSize.isAccessibilitySize) {
            SettingsLabel(title: title, detail: detail).accessibilityHidden(controlSpeaks)
            trailing
        }
        // Keeps the control its own size for VoiceOver. Alone in the row it
        // takes the row's, and the middle of that is beside the control.
        .accessibilityElement(children: .contain)
        .modifier(SettingsRowSpace())
    }
}

/// A label and its control. The control keeps the width its words need: when
/// that would leave the label less than half of a narrow row, it goes below.
struct BesideOrBelow: Layout {
    let below: Bool

    private struct Arrangement {
        var isBelow = false
        var label = CGSize.zero, control = CGSize.zero
        var gap: CGFloat = 0
    }

    private func arrange(_ width: CGFloat?, _ subviews: Subviews) -> Arrangement {
        var result = Arrangement()
        guard let label = subviews.first else { return result }
        let full = ProposedViewSize(width: width, height: nil)
        guard subviews.count > 1 else {
            result.label = label.sizeThatFits(full)
            return result
        }
        let own = subviews[1].sizeThatFits(.unspecified)
        result.isBelow = below
        if !below, let width {
            result.isBelow = label.sizeThatFits(.unspecified).width + 16 + own.width > width && own.width > (width - 16) / 2
        }
        result.gap = result.isBelow ? 8 : 16
        if result.isBelow {
            result.label = label.sizeThatFits(full)
            result.control = width.map { own.width > $0 } == true ? subviews[1].sizeThatFits(full) : own
        } else {
            result.label = label.sizeThatFits(ProposedViewSize(width: width.map { max(0, $0 - 16 - own.width) }, height: nil))
            result.control = own
        }
        return result
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.width.flatMap { $0.isFinite ? $0 : nil }
        let it = arrange(width, subviews)
        return it.isBelow
            ? CGSize(width: width ?? max(it.label.width, it.control.width), height: it.label.height + it.gap + it.control.height)
            : CGSize(width: width ?? it.label.width + it.gap + it.control.width, height: max(it.label.height, it.control.height))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let it = arrange(bounds.width, subviews)
        guard let label = subviews.first else { return }
        label.place(at: CGPoint(x: bounds.minX, y: it.isBelow ? bounds.minY : bounds.midY - it.label.height / 2),
                    proposal: ProposedViewSize(it.label))
        guard subviews.count > 1 else { return }
        subviews[1].place(at: it.isBelow ? CGPoint(x: bounds.minX, y: bounds.minY + it.label.height + it.gap)
                              : CGPoint(x: bounds.maxX - it.control.width, y: bounds.midY - it.control.height / 2),
                          proposal: ProposedViewSize(it.control))
    }
}

struct SettingsSwitch: View {
    let title: String
    var detail: String?
    @Binding var isOn: Bool
    let id: String
    @Environment(\.dynamicTypeSize) private var textSize

    var body: some View {
        Group {
            // Under very large words, which need an iPhone's whole width.
            if DeviceNoun.isPhone, textSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: 8) {
                    label.accessibilityHidden(true)
                    toggle.labelsHidden()
                }
            } else {
                toggle
            }
        }
        .modifier(SettingsRowSpace())
    }

    private var label: some View { SettingsLabel(title: title, detail: detail) }

    private var toggle: some View {
        Toggle(isOn: $isOn) { label }.accessibilityIdentifier(id)
    }
}

/// One of a few values, chosen from a menu. A segmented control in a
/// scrolling page takes a flick that starts on it as a tap.
struct SettingsMenu<Value: Hashable, Options: View>: View {
    let title: String
    var detail: String?
    @Binding var selection: Value
    /// The chosen value, as the menu names it.
    let value: String
    let id: String
    @ViewBuilder let options: Options

    var body: some View {
        SettingsRow(title: title, detail: detail, controlSpeaks: true) {
            Menu {
                Picker(title, selection: $selection) { options }.pickerStyle(.inline).labelsHidden()
            } label: {
                HStack(spacing: 9) {
                    Text(value)
                    Image(systemName: "chevron.down").font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.textMuted)
                }
                .modifier(SettingsButtonLook())
            }
            .accessibilityLabel(title)
            .accessibilityValue(value)
            .accessibilityHint(detail ?? "")
            .accessibilityIdentifier(id)
        }
    }
}

private struct SettingsButtonLook: ViewModifier {
    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        ButtonText { content }
            .font(.app(16, .medium, relativeTo: .body))
            .foregroundStyle(Theme.text)
            // Only when a whole row is too narrow for it.
            .lineLimit(1)
            .minimumScaleFactor(0.5)
            .padding(.horizontal, 15)
            .padding(.vertical, 6)
            .frame(minHeight: 44)
            .background(shape.fill(Theme.surfaceRaised))
            .overlay(shape.strokeBorder(Theme.borderStrong, lineWidth: 1))
            .contentShape(shape)
            .contentShape(.hoverEffect, shape)
            .hoverEffect(.highlight)
    }
}

/// The button at the end of a row.
struct SettingsButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .modifier(SettingsButtonLook())
            .opacity(!isEnabled ? 0.5 : configuration.isPressed ? 0.8 : 1)
            .animation(Motion.press, value: configuration.isPressed)
    }
}

/// A whole row to press. `symbol` says where it leads.
struct SettingsAction: View {
    let title: String
    var detail: String?
    var symbol = "chevron.forward"
    var tint = Theme.textFaint
    var symbolSize: CGFloat = 13

    var body: some View {
        HStack(spacing: 16) {
            SettingsLabel(title: title, detail: detail)
            Image(systemName: symbol)
                .font(.system(size: symbolSize, weight: .semibold))
                .foregroundStyle(tint)
                .accessibilityHidden(true)
        }
        .modifier(SettingsRowSpace())
    }
}

/// Opens in the browser or in Mail.
struct SettingsLink: View {
    let title: String
    var detail: String?
    let url: String
    let id: String

    var body: some View {
        if let destination = URL(string: url) {
            Link(destination: destination) { SettingsAction(title: title, detail: detail, symbol: "arrow.up.forward") }
                .buttonStyle(RowButtonStyle())
                .accessibilityIdentifier(id)
        }
    }
}

/// Something to read, not to change.
struct SettingsValue: View {
    let title: String
    let value: String
    var id = ""

    var body: some View {
        SettingsRow(title: title) {
            Text(value).font(.app(16, relativeTo: .body)).foregroundStyle(Theme.textMuted).multilineTextAlignment(.trailing)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title)
        .accessibilityValue(value)
        .accessibilityIdentifier(id)
    }
}

/// A few sentences under a card.
struct SettingsNote: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.app(15, relativeTo: .callout))
            .foregroundStyle(Theme.textMuted)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 18)
            .padding(.bottom, 6)
    }
}
