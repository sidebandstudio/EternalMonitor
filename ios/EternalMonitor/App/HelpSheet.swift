import SwiftUI

/// What Get help is about, as it was when it was opened.
struct HelpRequest: Identifiable {
    let id = UUID()
    /// What the screen said, in English.
    let problem: String?
    let context: Feedback.Context
}

/// One tap from a screen that says something is wrong: what the person was
/// trying to do, and the report about it, to read and trim before it goes.
struct HelpSheet: View {
    let request: HelpRequest
    @Environment(\.dismiss) private var dismiss
    @ObservedObject private var language = LanguageStore.shared
    @State private var goal: Goal?
    @State private var comment = ""
    @State private var leavesOutNames = true
    @State private var showsReport = false
    @State private var report: String?
    @Environment(\.dynamicTypeSize) private var textSize
    @State private var sending: FeedbackRequest?
    @State private var sent = false
    @FocusState private var typing: Bool

    enum Goal: String, CaseIterable {
        case secondScreen, mirror, draw, cable, connect

        var title: Phrase {
            switch self {
            case .secondScreen: return Phrase("Use a second screen")
            case .mirror: return Phrase("Mirror my computer")
            case .draw: return Phrase("Draw")
            case .cable: return Phrase("Use a cable")
            case .connect: return Phrase("Just connect")
            }
        }
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                if sent { thanks } else { questions }
            }
            .padding(EdgeInsets(top: 20, leading: 24, bottom: 24, trailing: 24))
        }
        .scrollsBesideTheCamera()
        .scrollBounceBehavior(.basedOnSize)
        .scrollDismissesKeyboard(.interactively)
        // Not as the presentation's own background: on iOS 17 that, the corners
        // and a sheet over this one keep SwiftUI in a loop, and the app hangs.
        .background(Color(hex: 0x0F0F11).ignoresSafeArea())
        .presentationCornerRadius(28)
        .tint(Theme.accent)
        .task(id: leavesOutNames) {
            // The report as it was before the switch must not go.
            report = nil
            SupportDiagnostics.noteSavedPCs()
            let text = await SupportDiagnostics.shared.report(leavingOutNames: leavesOutNames)
            if !Task.isCancelled { report = text }
        }
        .feedbackSheet($sending) { result in if result == .sent { sent = true } }
    }

    private var feedback: FeedbackRequest {
        .init(kind: .problem(request.problem ?? "Not said"), context: request.context,
              answers: .init(goal: goal?.title.english, comment: comment),
              route: .current, attachment: report.map { Data($0.utf8) }, leavesOutNames: leavesOutNames)
    }

    private var questions: some View {
        // An iPhone has no room for both beside each other when the text is very large.
        let top = DeviceNoun.isPhone && textSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout(alignment: .firstTextBaseline))
        return Group {
            top {
                heading(L("What were you trying to do?"))
                Spacer()
                textButton(L("Cancel")) {
                    typing = false
                    dismiss()
                }
                    .keyboardShortcut(.cancelAction)
                    .accessibilityIdentifier("help.cancel")
            }
            FlowRow(spacing: 11) {
                ForEach(Goal.allCases, id: \.self) { item in
                    Button { goal = goal == item ? nil : item } label: { Text(item.title.text) }
                        .buttonStyle(ChoiceStyle(chosen: goal == item))
                        .accessibilityAddTraits(goal == item ? .isSelected : [])
                        .accessibilityIdentifier("help.goal.\(item.rawValue)")
                }
            }
            TextField(L("Anything else? You can skip this"), text: $comment, axis: .vertical)
                .font(.app(17, relativeTo: .body))
                .foregroundStyle(Theme.text)
                .lineLimit(2...6)
                .padding(16)
                .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(Theme.canvas))
                .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(Color(hex: 0x34343B), lineWidth: 1))
                .focused($typing)
                .accessibilityIdentifier("help.comment")
            details
            Button { typing = false; sending = feedback } label: {
                if report == nil { ProgressView().tint(Theme.onAccent) } else { Text(L("Send")) }
            }
            .buttonStyle(ConnectButtonStyle(kind: .primary, fills: true))
            .disabled(report == nil)
            .accessibilityIdentifier("help.send")
            Text(L("Technical details go with it, never what's on your screen."))
                .font(.app(14, relativeTo: .footnote))
                .foregroundStyle(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity)
        }
    }

    /// The whole report, as it goes.
    private var details: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button { withAnimation(Motion.fade) { showsReport.toggle() } } label: {
                HStack {
                    Text(L("Read the report")).font(.app(17, relativeTo: .body)).foregroundStyle(Theme.text)
                    Spacer()
                    Image(systemName: "chevron.down")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(Theme.textMuted)
                        .rotationEffect(.degrees(showsReport ? 180 : 0))
                }
                .padding(16)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(showsReport ? L("Open") : L("Closed"))
            .accessibilityIdentifier("help.details")
            Rectangle().fill(Theme.border).frame(height: 1)
            Toggle(isOn: $leavesOutNames) {
                Text(L("Leave out computer names and addresses")).font(.app(17, relativeTo: .body)).foregroundStyle(Theme.text)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 12)
            .accessibilityIdentifier("help.leaveOut")
            if showsReport {
                Rectangle().fill(Theme.border).frame(height: 1)
                ReportText(text: feedback.preview)
                    .frame(height: 260)
                    .environment(\.layoutDirection, .leftToRight)
                    .transition(.opacity)
            }
        }
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(Theme.canvas))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(Color(hex: 0x34343B), lineWidth: 1))
        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    private var thanks: some View {
        VStack(spacing: 12) {
            HStack { Spacer(); textButton(L("Done")) { dismiss() }.accessibilityIdentifier("help.done") }
            Image(systemName: "checkmark.circle").font(.system(size: 48, weight: .light)).foregroundStyle(Theme.accent)
                .accessibilityHidden(true)
            heading(L("Thanks. It's on its way"))
            Text(L("A person will write back to the address you sent it from."))
                .font(.app(17, relativeTo: .body))
                .foregroundStyle(Theme.textMuted)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity)
        .padding(.bottom, 24)
    }

    private func heading(_ text: String) -> some View {
        Text(text)
            .font(.app(23, .semibold, relativeTo: .title2))
            .foregroundStyle(Theme.text)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityAddTraits(.isHeader)
            .accessibilityIdentifier("help.title")
    }

    private func textButton(_ title: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .font(.app(17, .semibold, relativeTo: .body))
                .foregroundStyle(Theme.accent)
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private struct ChoiceStyle: ButtonStyle {
        let chosen: Bool

        func makeBody(configuration: Configuration) -> some View {
            let shape = RoundedRectangle(cornerRadius: 15, style: .continuous)
            ButtonText { configuration.label }
                .font(.app(17, .medium, relativeTo: .body))
                .foregroundStyle(Theme.text)
                .padding(.horizontal, 19)
                .padding(.vertical, 8)
                .frame(minHeight: 52)
                .background(shape.fill(chosen ? Color(hex: 0x1D1F12) : Theme.surfaceRaised))
                .overlay(shape.strokeBorder(chosen ? Theme.accent : Color(hex: 0x34343B), lineWidth: 1))
                .opacity(configuration.isPressed ? 0.8 : 1)
                .contentShape(shape)
        }
    }

    /// A long text that scrolls by itself: logs reach megabytes, too much
    /// for `Text`.
    private struct ReportText: UIViewRepresentable {
        let text: String

        func makeUIView(context: Context) -> UITextView {
            let view = UITextView()
            view.isEditable = false
            view.backgroundColor = .clear
            view.textColor = UIColor(Theme.textMuted)
            view.font = .monospacedSystemFont(ofSize: 12, weight: .regular)
            view.textContainerInset = UIEdgeInsets(top: 12, left: 11, bottom: 12, right: 11)
            view.accessibilityIdentifier = "help.report"
            return view
        }

        func updateUIView(_ view: UITextView, context: Context) {
            if view.text != text { view.text = text }
        }
    }
}

/// Buttons in rows, as many to a row as fit.
struct FlowRow: Layout {
    var spacing: CGFloat
    var centered = false

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let rows = rows(width: proposal.width ?? .infinity, subviews)
        return CGSize(width: proposal.width ?? rows.map(\.width).max() ?? 0,
                      height: rows.map(\.height).reduce(0, +) + spacing * CGFloat(max(0, rows.count - 1)))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var y = bounds.minY
        for row in rows(width: bounds.width, subviews) {
            var x = bounds.minX + (centered ? (bounds.width - row.width) / 2 : 0)
            for index in row.items {
                let size = subviews[index].sizeThatFits(ProposedViewSize(width: bounds.width, height: nil))
                subviews[index].place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
                x += size.width + spacing
            }
            y += row.height + spacing
        }
    }

    private struct Row { var items: [Int] = []; var width: CGFloat = 0; var height: CGFloat = 0 }

    private func rows(width: CGFloat, _ subviews: Subviews) -> [Row] {
        var rows = [Row()]
        for index in subviews.indices {
            let size = subviews[index].sizeThatFits(ProposedViewSize(width: width, height: nil))
            if !rows[rows.count - 1].items.isEmpty, rows[rows.count - 1].width + spacing + size.width > width { rows.append(Row()) }
            let gap = rows[rows.count - 1].items.isEmpty ? 0 : spacing
            rows[rows.count - 1].items.append(index)
            rows[rows.count - 1].width += gap + size.width
            rows[rows.count - 1].height = max(rows[rows.count - 1].height, size.height)
        }
        return rows
    }
}
