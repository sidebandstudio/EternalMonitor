import SwiftUI

/// The code from the PC: six places and a keypad. It goes by itself with the
/// last digit. A hardware keyboard and paste work too.
struct PairingScreen: View {
    @ObservedObject var model: PairingModel
    let pc: Computer?
    let submit: () -> Void
    let cancel: () -> Void
    @ObservedObject private var language = LanguageStore.shared
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var shakes: CGFloat = 0
    @ScaledMetric(relativeTo: .title3) private var keyWidth: CGFloat = 92
    /// The refused code, while it shakes.
    @State private var leaving = ""
    @Environment(\.dynamicTypeSize) private var textSize

    var body: some View {
        GeometryReader { geometry in
            let size = geometry.size
            if DeviceNoun.isPhone && (min(size.width, size.height) < 560 || textSize.isAccessibilitySize) {
                phone(wide: size.width > size.height)
            } else {
                ConnectPage {
                    title
                    digits(narrow: size.width < 480)
                        .padding(.top, 28)
                    status
                    keypad
                }
            }
        }
        .background(HardwareKeys(enter: model.enter, delete: model.delete, cancel: cancel).accessibilityHidden(true))
        .onChange(of: model.code) { _, _ in if model.isDue() { submit() } }
        .task(id: model.blockedUntil) {
            guard let until = model.blockedUntil else { return }
            Haptics.play(.failed)
            AccessibilityNotification.Announcement(L("Too many tries. Try again in \(model.remaining(at: .now)) s.")).post()
            // A code completed during the wait goes when it ends.
            try? await Task.sleep(for: .seconds(max(0, until.timeIntervalSinceNow)))
            if !Task.isCancelled && model.isDue() { submit() }
        }
        .task(id: model.refusals) {
            guard model.refusals > 0 else { return }
            Haptics.play(.failed)
            leaving = model.refused
            if !reduceMotion { withAnimation(.linear(duration: 0.32)) { shakes += 1 } }
            try? await Task.sleep(for: .milliseconds(340))
            leaving = ""
        }
        .onChange(of: model.error) { _, error in
            if let error { AccessibilityNotification.Announcement(error).post() }
        }
        .accessibilityIdentifier("pairing.sheet")
    }

    /// On a small screen the digits and the keys stay put, side by side when
    /// it is wide. The text above them scrolls when it is large.
    private func phone(wide: Bool) -> some View {
        let layout = wide ? AnyLayout(HStackLayout(spacing: 24)) : AnyLayout(VStackLayout(spacing: 0))
        return layout {
            VStack(spacing: 0) {
                ConnectPage(margin: 16) { title }
                digits(narrow: true)
                status
            }
            keypad
        }
        .padding(.horizontal, 24)
        .padding(.bottom, 16)
        // The keys and the digits keep their own names.
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder private var title: some View {
        ConnectTitle(text: pc.map { L("Type the code on \($0.inText)") } ?? L("Type the code on your computer"), size: 30)
        KindLine(pc: pc).padding(.top, 8)
        // It shows no code while another iPad is connected.
        Text(L("Look at EternalMonitor on your PC for the code. You only do this once.", on: pc?.kind))
            .font(.app(17, relativeTo: .body))
            // An iPhone keeps most of its screen for the keys.
            .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility1 : .accessibility5))
            .foregroundStyle(Theme.textMuted)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.top, 10)
        if model.isOpen {
            Text(L("This connection isn't private: others on your network could look on. Update EternalMonitor on the PC to make it private.", on: pc?.kind))
                .font(.app(15, relativeTo: .callout))
                .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility1 : .accessibility5))
                .foregroundStyle(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, 10)
                .accessibilityIdentifier("pairing.open")
        }
    }

    private var shown: [Character] { Array(model.code.isEmpty ? leaving : model.code) }

    /// `narrow`: the places share what there is.
    private func digits(narrow: Bool) -> some View {
        let shown = shown
        let wrong = model.code.isEmpty && !leaving.isEmpty
        return HStack(spacing: 11) {
            ForEach(0..<PairingModel.length, id: \.self) { index in
                let current = !wrong && !model.submitting && index == model.code.count
                Text(verbatim: index < shown.count ? String(shown[index]) : " ")
                    .font(.appMono(32, medium: true, relativeTo: .largeTitle))
                    .minimumScaleFactor(0.5)
                    .foregroundStyle(wrong ? Theme.danger : Theme.text)
                    .frame(maxWidth: 58, minHeight: 72)
                    .frame(width: narrow ? nil : 58)
                    .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(Theme.surface))
                    .overlay(
                        RoundedRectangle(cornerRadius: 14, style: .continuous)
                            .strokeBorder(wrong ? Theme.danger : current ? Theme.accent : Color(hex: 0x34343B), lineWidth: 1.5)
                    )
            }
        }
        .environment(\.layoutDirection, .leftToRight)
        .opacity(model.submitting ? 0.6 : 1)
        .modifier(Shake(amount: 9, animatableData: shakes))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(L("Pairing code"))
        .accessibilityValue(model.code.map(String.init).joined(separator: " "))
        .accessibilityIdentifier("pairing.code")
        .contextMenu {
            Button(L("Paste"), systemImage: "doc.on.clipboard") { model.enter(UIPasteboard.general.string ?? "") }
        }
    }

    private var status: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            let remaining = model.remaining(at: context.date)
            if remaining > 0 {
                message(L("Too many tries. Try again in \(remaining) s."))
            } else if model.submitting {
                ProgressView().tint(Theme.accent).accessibilityLabel(L("Checking the code"))
            } else if let error = model.error {
                message(error)
            }
        }
        .frame(minHeight: 20)
        .padding(.vertical, 12)
    }

    private func message(_ text: String) -> some View {
        Text(text)
            .font(.app(15, relativeTo: .callout))
            // An iPhone keeps most of its screen for the keys.
            .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility2 : .accessibility5))
            .foregroundStyle(Theme.danger)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityIdentifier("pairing.error")
    }

    private var keypad: some View {
        Grid(horizontalSpacing: 9, verticalSpacing: 9) {
            ForEach([["1", "2", "3"], ["4", "5", "6"], ["7", "8", "9"]], id: \.self) { row in
                GridRow { ForEach(row, id: \.self) { digit($0) } }
            }
            GridRow {
                Button(L("Cancel"), action: cancel)
                    .buttonStyle(KeypadStyle(word: true, width: keyWidth))
                    .accessibilityIdentifier("pairing.cancel")
                digit("0")
                Button(L("Delete"), action: model.delete)
                    .buttonStyle(KeypadStyle(word: true, width: keyWidth))
                    .accessibilityIdentifier("pairing.delete")
            }
        }
        .environment(\.layoutDirection, .leftToRight)
    }

    private func digit(_ digit: String) -> some View {
        Button { model.enter(digit) } label: { Text(verbatim: digit) }
            .buttonStyle(KeypadStyle(width: keyWidth))
            .accessibilityIdentifier("pairing.key.\(digit)")
    }

    private struct KeypadStyle: ButtonStyle {
        var word = false
        let width: CGFloat

        func makeBody(configuration: Configuration) -> some View {
            configuration.label
                .font(.app(word ? 16 : 22, .medium, relativeTo: .title3))
                .minimumScaleFactor(word ? (DeviceNoun.isPhone ? 0.3 : 0.5) : 0.6)
                .lineLimit(1)
                .foregroundStyle(word ? Theme.textMuted : Theme.text)
                .padding(.horizontal, 6)
                .frame(maxWidth: min(max(width, 92), 130))
                .frame(minHeight: 52)
                .background(
                    RoundedRectangle(cornerRadius: 13, style: .continuous)
                        .fill(configuration.isPressed ? Color(hex: 0x303036) : Theme.surfaceRaised)
                )
                .contentShape(Rectangle())
                .hoverEffect(.highlight)
                .onChange(of: configuration.isPressed) { _, pressed in if pressed { Haptics.play(.digit) } }
        }
    }
}

/// Digits, Delete, Escape and Paste from a hardware keyboard, without the
/// software one: the screen has its own keys.
private struct HardwareKeys: UIViewRepresentable {
    let enter: (String) -> Void
    let delete: () -> Void
    let cancel: () -> Void

    func makeUIView(context: Context) -> KeysView { KeysView() }

    func updateUIView(_ view: KeysView, context: Context) {
        view.enter = enter
        view.delete = delete
        view.cancel = cancel
    }

    final class KeysView: UIView, UIKeyInput {
        var enter: (String) -> Void = { _ in }
        var delete: () -> Void = {}
        var cancel: () -> Void = {}
        private let noKeyboard = UIView()

        override var canBecomeFirstResponder: Bool { true }
        override var inputView: UIView? { noKeyboard }
        var hasText: Bool { true }
        func insertText(_ text: String) { enter(text) }
        func deleteBackward() { delete() }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            inputAssistantItem.leadingBarButtonGroups = []
            inputAssistantItem.trailingBarButtonGroups = []
            // The first time, iPadOS loads its keyboards here and the app
            // stands still meanwhile: the screen has faded in first, also
            // when the app has only just opened.
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.6) { [weak self] in
                if let self, self.window != nil { self.becomeFirstResponder() }
            }
        }

        override var keyCommands: [UIKeyCommand]? {
            [UIKeyCommand(input: UIKeyCommand.inputEscape, modifierFlags: [], action: #selector(escape))]
        }
        @objc private func escape() { cancel() }

        override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
            action == #selector(paste(_:)) ? UIPasteboard.general.hasStrings : super.canPerformAction(action, withSender: sender)
        }
        override func paste(_ sender: Any?) { enter(UIPasteboard.general.string ?? "") }
    }
}
