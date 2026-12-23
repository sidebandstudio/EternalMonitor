import MessageUI
import SwiftUI

/// One Send feedback tap: what to write and how to send it.
struct FeedbackRequest: Identifiable {
    let id = UUID()
    let kind: Feedback.Kind
    let context: Feedback.Context
    var answers = Feedback.Answers()
    let route: Feedback.Route
    /// The Diagnostics report, attached in Mail. The user can remove it there.
    let attachment: Data?
    /// PC names and addresses were taken out of the report.
    var leavesOutNames = false

    /// What Mail opens with. It says so whenever the report is attached with
    /// names in it.
    var mailBody: String {
        Feedback.body(kind, context, answers: answers, attachesDiagnostics: attachment != nil && !leavesOutNames)
    }

    /// Everything that goes, to read before sending it.
    var preview: String {
        mailBody.trimmingCharacters(in: .whitespacesAndNewlines) + "\n\n"
            + (attachment.map { String(decoding: $0, as: UTF8.self) } ?? "")
    }

    /// Mail with the Diagnostics report attached when Mail is set up, or the
    /// sheet to copy from when it isn't.
    @MainActor
    static func make(_ kind: Feedback.Kind, context: Feedback.Context,
                     canSendMail: Bool? = nil) async -> FeedbackRequest {
        switch Feedback.route(canSendMail: canSendMail ?? MFMailComposeViewController.canSendMail()) {
        case .mail:
            let report = await SupportDiagnostics.shared.report()
            return FeedbackRequest(kind: kind, context: context, route: .mail, attachment: Data(report.utf8))
        case .copy:
            return FeedbackRequest(kind: kind, context: context, route: .copy, attachment: nil)
        }
    }
}

extension Feedback.Route {
    /// How this iPad can send.
    @MainActor static var current: Feedback.Route { Feedback.route(canSendMail: MFMailComposeViewController.canSendMail()) }
}

extension View {
    /// Presents Mail or the copy sheet for `request`.
    func feedbackSheet(_ request: Binding<FeedbackRequest?>,
                       closed: @escaping (MFMailComposeResult) -> Void = { _ in }) -> some View {
        sheet(item: request) { request in
            switch request.route {
            case .mail:
                MailComposer(request: request, closed: closed).ignoresSafeArea()
            case .copy:
                FeedbackCopySheet(request: request).appLanguage()
            }
        }
    }
}

private struct MailComposer: UIViewControllerRepresentable {
    let request: FeedbackRequest
    let closed: (MFMailComposeResult) -> Void
    @Environment(\.dismiss) private var dismiss

    func makeUIViewController(context: Context) -> MFMailComposeViewController {
        let mail = MFMailComposeViewController()
        mail.mailComposeDelegate = context.coordinator
        mail.setToRecipients([Feedback.email])
        mail.setSubject(Feedback.subject(request.kind, request.context))
        mail.setMessageBody(request.mailBody, isHTML: false)
        if let attachment = request.attachment {
            mail.addAttachmentData(attachment, mimeType: "text/plain", fileName: Feedback.attachmentName)
        }
        return mail
    }

    func updateUIViewController(_ controller: MFMailComposeViewController, context: Context) {}

    func makeCoordinator() -> Coordinator { Coordinator(closed: { closed($0); dismiss() }) }

    final class Coordinator: NSObject, MFMailComposeViewControllerDelegate {
        let closed: @MainActor (MFMailComposeResult) -> Void
        init(closed: @escaping @MainActor (MFMailComposeResult) -> Void) { self.closed = closed }

        func mailComposeController(_ controller: MFMailComposeViewController,
                                   didFinishWith result: MFMailComposeResult, error: Error?) {
            SupportDiagnostics.shared.record("info", "feedback", "Mail closed result=\(result.rawValue)")
            // Mail calls its delegate on the main thread.
            MainActor.assumeIsolated { closed(result) }
        }
    }
}

/// When Mail isn't set up: the message to copy, the address, and, in a
/// TestFlight build, TestFlight's own feedback.
struct FeedbackCopySheet: View {
    @EnvironmentObject private var connectionManager: ConnectionManager
    let request: FeedbackRequest
    @Environment(\.dismiss) private var dismiss
    @ObservedObject private var language = LanguageStore.shared
    @State private var copied: String?

    private var text: String { Feedback.fullText(request.kind, request.context, answers: request.answers) }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(L("Mail isn't set up on this iPad"))
                            .font(.app(20, .semibold, relativeTo: .title3))
                            .foregroundStyle(Theme.text)
                            .accessibilityIdentifier("feedback.copyTitle")
                        Text(L("We're a small studio and we read every message. Copy this message, add what's on your mind, and send it to \(Feedback.email) from any email app."))
                            .font(.app(15, relativeTo: .callout))
                            .foregroundStyle(Theme.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                    }

                    Text(text.trimmingCharacters(in: .whitespacesAndNewlines))
                        .font(.appMono(13, relativeTo: .footnote))
                        .foregroundStyle(Theme.text)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .card(padding: 14)
                        .accessibilityIdentifier("feedback.message")

                    HStack(spacing: 10) {
                        Button {
                            UIPasteboard.general.string = text
                            copied = "message"
                        } label: {
                            Label(copied == "message" ? L("Message copied") : L("Copy message"), systemImage: "doc.on.doc")
                        }
                        .buttonStyle(PrimaryButtonStyle())
                        .accessibilityIdentifier("feedback.copyMessage")

                        Button {
                            UIPasteboard.general.string = Feedback.email
                            copied = "address"
                        } label: {
                            Label(copied == "address" ? L("Address copied") : L("Copy email address"), systemImage: "envelope")
                        }
                        .buttonStyle(SecondaryButtonStyle())
                        .accessibilityIdentifier("feedback.copyAddress")
                    }

                    VStack(alignment: .leading, spacing: 8) {
                        if let report = request.attachment {
                            Button {
                                UIPasteboard.general.string = String(decoding: report, as: UTF8.self)
                                copied = "report"
                            } label: {
                                Label(copied == "report" ? L("Technical details copied") : L("Copy technical details"), systemImage: "doc.on.doc")
                            }
                            .buttonStyle(PillButtonStyle())
                            .accessibilityIdentifier("feedback.copyReport")
                        } else {
                            Text(connectionManager.pcHasSettings
                                 ? L("To add diagnostics, open Settings, Diagnostics, tap Copy diagnostics and paste them into your email.")
                                 : L("To add diagnostics, open Settings, Advanced, Diagnostics, tap Copy diagnostics and paste them into your email."))
                        }
                        if Distribution.current == .testFlight {
                            Text(L("Testing the beta? You can also open TestFlight, tap EternalMonitor, then Send Beta Feedback."))
                        }
                    }
                    .font(.app(13, relativeTo: .footnote))
                    .foregroundStyle(Theme.textFaint)
                    .fixedSize(horizontal: false, vertical: true)
                }
                .padding(24)
            }
            .background(Theme.canvas.ignoresSafeArea())
            .navigationTitle(L("Send feedback"))
            .navigationBarTitleDisplayMode(.inline)
            .keepsNavigationBar()
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(L("Done")) { dismiss() }
                        .font(.app(16, .semibold, relativeTo: .body))
                        .foregroundStyle(Theme.accent)
                        .accessibilityIdentifier("feedback.done")
                }
            }
            .toolbarBackground(Theme.canvas, for: .navigationBar)
        }
        .presentationBackground(Theme.canvas)
    }
}

/// The one-time card on the Connect screen.
struct FeedbackAskCard: View {
    @ObservedObject private var language = LanguageStore.shared
    let send: () -> Void
    let notNow: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .top, spacing: 12) {
                Image(systemName: "envelope.fill")
                    .font(.system(size: 15))
                    .foregroundStyle(Theme.accent)
                    .padding(.top, 2)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 6) {
                    Text(L("How's EternalMonitor working for you? :)"))
                        .font(.app(16, .semibold, relativeTo: .headline))
                        .foregroundStyle(Theme.text)
                        .accessibilityIdentifier("feedback.askTitle")
                    Text(L("We're a small studio building EternalMonitor so students, and anyone with an iPad sitting around, can put it to work. We read every message, and your feedback shapes what we fix next."))
                        .font(.app(14, relativeTo: .callout))
                        .foregroundStyle(Theme.textMuted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            HStack(spacing: 10) {
                Button(L("Send feedback"), action: send)
                    .buttonStyle(PillButtonStyle(foreground: Theme.onAccent, fill: Theme.accent))
                    .accessibilityIdentifier("feedback.askSend")
                Button(L("Not now"), action: notNow)
                    .buttonStyle(PillButtonStyle())
                    .accessibilityIdentifier("feedback.askNotNow")
            }
            .padding(.leading, 27)
        }
        .card(padding: 16, tint: Theme.accent)
        .transition(.opacity.combined(with: .move(edge: .top)))
    }
}

/// "Enjoying EternalMonitor?" under the PCs, as on the PC app. A tap opens
/// the repository on GitHub; the card then says thank you. VoiceOver reads
/// it as one button, with Close as its action.
struct StarAskCard: View {
    let thanked: Bool
    let open: () -> Void
    let close: () -> Void

    var body: some View {
        let title = thanked ? L("Thank you!") : L("Enjoying EternalMonitor?")
        let detail = thanked ? L("It helps others find us") : L("A GitHub star helps others put a spare iPad to work")
        HStack(spacing: 4) {
            Button(action: open) {
                HStack(spacing: 12) {
                    Image(systemName: thanked ? "star.fill" : "star")
                        .font(.system(size: 15, weight: .semibold))
                        .foregroundStyle(Theme.accent)
                        .frame(width: 34, height: 34)
                        .background(
                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                .fill(Theme.accent.opacity(thanked ? 0.16 : 0.1))
                        )
                    VStack(alignment: .leading, spacing: 2) {
                        Text(title)
                            .font(.app(15, .semibold, relativeTo: .subheadline))
                            .foregroundStyle(Theme.text)
                        Text(detail)
                            .font(.app(13, relativeTo: .footnote))
                            .foregroundStyle(Theme.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Spacer(minLength: 0)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            Button(action: close) {
                Image(systemName: "xmark")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(Theme.textFaint)
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        }
        .card(padding: 12)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: "\(title) \(detail)"))
        .accessibilityAddTraits(.isButton)
        .accessibilityAction(.default, open)
        .accessibilityAction(named: Text(verbatim: L("Close")), close)
        .accessibilityIdentifier("connect.starCard")
        .transition(.opacity)
    }
}
