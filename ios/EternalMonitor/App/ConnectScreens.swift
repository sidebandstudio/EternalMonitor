import SwiftUI

// The screens before the PC's picture, one struct each. They show what they
// are given; `ConnectView` chooses which one is up.

/// First launch: the computer needs EternalMonitor too. Where to get it, or
/// on to the search. iPadOS asks for Local Network once the search starts, so
/// the reason stands above its button.
struct WelcomeScreen: View {
    let find: () -> Void
    let getApp: () -> Void
    @ObservedObject private var language = LanguageStore.shared
    @Environment(\.dynamicTypeSize) private var textSize

    var body: some View {
        // Nothing sits in the corners here, so a low iPhone screen fits it all.
        ConnectPage(glows: true, margin: DeviceNoun.isPhone ? 24 : 54) {
            // Very large text needs an iPhone's whole screen.
            if !DeviceNoun.isPhone || !textSize.isAccessibilitySize { WelcomeDrawing() }
            ConnectTitle(text: L("One app here, one on your computer")).padding(.top, 22)
            ConnectText(text: L("EternalMonitor has to be on both. It's free for Windows and Mac."))
            Button {
                Haptics.play(.choice)
                getApp()
            } label: { Text(L("Get it on my computer")).frame(minWidth: 232) }
                .buttonStyle(ConnectButtonStyle(kind: .primary))
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("welcome.getApp")
                .padding(.top, 22)
            ConnectHint(text: L("Already open there? We'll find it on your Wi-Fi. If iPadOS asks, tap Allow."))
                .padding(.top, 20)
            Button {
                Haptics.play(.choice)
                find()
            } label: { Text(L("Find my computer")).frame(minWidth: 232) }
                .buttonStyle(ConnectButtonStyle(kind: .secondary))
                .accessibilityIdentifier("welcome.find")
                .padding(.top, 12)
        }
    }
}

/// What to know before the button under it.
private struct ConnectHint: View {
    let text: String

    var body: some View {
        Text(text.keptTogether)
            .accessibilityLabel(text)
            .font(.app(16, relativeTo: .callout))
            .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility4 : .accessibility5))
            .foregroundStyle(Theme.textMuted)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: 440)
    }
}

/// Where the computer gets its app: the address, as large as it is in a
/// browser's window, to type there, to send or to copy.
struct GetAppScreen: View {
    let find: () -> Void
    @ObservedObject private var language = LanguageStore.shared
    @State private var copied = false
    /// Short, to type.
    static let site = "eternalmonitor.dev"
    /// What is sent opens on the downloads themselves.
    static let link = URL(string: "https://\(site)/download")!

    var body: some View {
        ConnectPage(glows: true) {
            ConnectTitle(text: L("Get EternalMonitor for your computer"))
            ConnectText(text: L("Open this address on your Windows PC or Mac. It's free."))
            browser
                .frame(maxWidth: 540)
                .padding(.top, 24)
            ShareLink(item: Self.link, subject: Text(verbatim: "EternalMonitor")) {
                Label(L("Share the download link"), systemImage: "square.and.arrow.up")
            }
            .buttonStyle(ConnectButtonStyle(kind: .secondary))
            .accessibilityIdentifier("getApp.share")
            .padding(.top, 14)
            ConnectHint(text: L("Install it, open it there, then come back here. If iPadOS asks, tap Allow."))
                .padding(.top, 20)
            Button {
                Haptics.play(.choice)
                find()
            } label: { Text(L("Find my computer")).frame(minWidth: 232) }
                .buttonStyle(ConnectButtonStyle(kind: .primary))
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("getApp.find")
                .padding(.top, 12)
        }
    }

    private var browser: some View {
        let shape = RoundedRectangle(cornerRadius: 20, style: .continuous)
        return VStack(spacing: 0) {
            HStack(spacing: 7) {
                ForEach(0..<3, id: \.self) { _ in Circle().fill(Theme.borderStrong).frame(width: 10, height: 10) }
                Spacer()
            }
            .padding(.horizontal, 16)
            .frame(height: 34)
            .accessibilityHidden(true)
            HStack(spacing: 0) {
                Text(verbatim: Self.site)
                    .font(.app(32, .semibold, relativeTo: .largeTitle))
                    .foregroundStyle(Theme.accent)
                    .lineLimit(1)
                    .minimumScaleFactor(0.4)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity)
                    .accessibilityIdentifier("getApp.address")
                copy
            }
            .padding(.leading, 20)
            .padding(.trailing, 8)
            .environment(\.layoutDirection, .leftToRight)
            .frame(minHeight: 74)
            .background(Capsule().fill(Theme.canvas))
            .overlay(Capsule().strokeBorder(Theme.accent.opacity(0.45), lineWidth: 1.5))
            .padding(.horizontal, 16)
            .padding(.bottom, 20)
        }
        .background(shape.fill(Theme.surface))
        .overlay(shape.strokeBorder(Theme.borderStrong, lineWidth: 1))
    }

    private var copy: some View {
        Button {
            Haptics.play(.choice)
            UIPasteboard.general.string = Self.link.absoluteString
            copied = true
            AccessibilityNotification.Announcement(L("Link copied")).post()
        } label: {
            Image(systemName: copied ? "checkmark" : "doc.on.doc")
                .font(.system(size: 20, weight: .medium))
                .foregroundStyle(copied ? Theme.accent : Theme.text)
                .contentTransition(.symbolEffect(.replace))
                .frame(width: 52, height: 52)
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .hoverEffect(.highlight)
        .animation(Motion.fade, value: copied)
        .accessibilityLabel(copied ? L("Link copied") : L("Copy link"))
        .accessibilityIdentifier("getApp.copy")
    }
}

/// A PC and an iPad, with the app on each.
private struct WelcomeDrawing: View {
    @Environment(\.lowScreen) private var low

    var body: some View {
        // There, the button below it comes first.
        if !low { drawing }
    }

    private var drawing: some View {
        Canvas { context, _ in
            let grey = GraphicsContext.Shading.color(Color(hex: 0x5C5D67))
            let line = StrokeStyle(lineWidth: 3, lineCap: .round, lineJoin: .round)
            context.stroke(Path(roundedRect: CGRect(x: 22, y: 14, width: 184, height: 112), cornerRadius: 9), with: grey, style: line)
            var stand = Path()
            stand.move(to: CGPoint(x: 114, y: 126))
            stand.addLine(to: CGPoint(x: 114, y: 150))
            stand.move(to: CGPoint(x: 82, y: 151))
            stand.addLine(to: CGPoint(x: 146, y: 151))
            context.stroke(stand, with: grey, style: line)
            context.stroke(Path(roundedRect: CGRect(x: 222, y: 56, width: 98, height: 74), cornerRadius: 10),
                           with: .color(Theme.accent), style: line)
        }
        .overlay { LogoMark(size: 56).position(x: 114, y: 70) }
        .overlay { LogoMark(size: 40).position(x: 271, y: 93) }
        .frame(width: 340, height: 170)
        .environment(\.layoutDirection, .leftToRight)
        .accessibilityHidden(true)
    }
}

/// Bonjour is looking: the place where the PC will show up.
struct LookingScreen: View {
    /// A cable is in and waits for the user.
    var cable: (() -> Void)?

    var body: some View {
        ConnectPage {
            ConnectTitle(text: L("Looking for your computer"))
            PCAndWords(empty: true, spacing: 22) {
                ConnectProgress(text: L("Looking on your Wi-Fi")).frame(minHeight: 54)
            }
            .modifier(PCCardBackground())
            .frame(maxWidth: 540)
            .padding(.top, 30)
            if let cable { UseCableButton(kind: .primary, action: cable).padding(.top, 20) }
        }
    }
}

/// A cable is in, and Disconnect paused it: back in one tap.
struct UseCableButton: View {
    let kind: ConnectButtonStyle.Kind
    let action: () -> Void

    var body: some View {
        Button(action: action) { Label(L("Use the cable"), systemImage: "cable.connector") }
            .buttonStyle(ConnectButtonStyle(kind: kind))
            .accessibilityIdentifier("connect.useCable")
    }
}

/// A PC this iPad can connect to.
struct HomePC: Identifiable, Equatable {
    let id: String
    /// Its network name, which it is found and connected to by.
    let name: String
    /// How it is shown.
    let computer: Computer
    /// Its address, or nil while Bonjour is still getting it.
    var host: String?
    var port: UInt16
    /// The Bonjour service it was found by.
    var service: String?
    var finding = false
    var outdated = false
    /// When this iPad last had its picture.
    var lastUsed: Date?

    /// For one of two with the same name and kind: the kind, the network name
    /// and, if that differs, whether it was used today or is new here. nil
    /// when what the computer says of itself will do.
    func kindToTell(from others: [HomePC], now: Date = .now) -> String? {
        let twins = others.filter { isTwin(of: $0) }
        let use = use(now: now)
        guard let words = computer.kindWords, !twins.contains(where: { $0.use(now: now) == use }), !twins.isEmpty else { return nil }
        return switch use {
        case .today: L("\(words), used today")
        case .before: L("\(words), used before")
        case .never: L("\(words), new here")
        }
    }

    func isTwin(of other: HomePC) -> Bool {
        id != other.id && computer.name == other.computer.name && computer.kind == other.computer.kind
    }

    private enum Use { case today, before, never }

    private func use(now: Date) -> Use {
        guard let lastUsed else { return .never }
        return Calendar.current.isDate(lastUsed, inSameDayAs: now) ? .today : .before
    }
}

/// The PCs: one as one large button, several side by side.
struct PCsScreen<Notices: View>: View {
    let pcs: [HomePC]
    @ViewBuilder let notices: Notices
    let connect: (HomePC) -> Void
    let scan: () -> Void
    let notHere: () -> Void
    /// A cable is in and waits for the user.
    var cable: (() -> Void)?
    @Environment(\.dynamicTypeSize) private var textSize

    var body: some View {
        // Very large, a name needs the width of an iPad mini.
        GeometryReader { geometry in page(rows: geometry.size.width < (textSize.isAccessibilitySize ? 900 : 600) || geometry.size.isLowPage) }
    }

    private func page(rows: Bool) -> some View {
        let listed = pcs.filter { $0.service != nil }.count
        return ConnectPage(glows: true) {
            VStack(spacing: 12) { notices }
                .multilineTextAlignment(.leading)
                .frame(maxWidth: 560)
                .padding(.bottom, DeviceNoun.isPhone ? 8 : 24)
            if pcs.count == 1, let pc = pcs.first {
                ConnectTitle(text: pc.lastUsed != nil ? L("Welcome back") : L("Is this your computer?"))
                PCCard(computer: pc.computer, note: note(pc), ready: pc.host != nil) { connect(pc) }
                    .frame(maxWidth: 540)
                    .padding(.top, 30)
            } else {
                ConnectTitle(text: L("Which computer?"))
                if listed == pcs.count {
                    ConnectText(text: L("These have EternalMonitor open on your Wi-Fi."))
                }
                let kinds = pcs.map { $0.kindToTell(from: pcs) }
                Group {
                    // One under the other on a narrow window or a low screen, or side by side.
                    if rows {
                        VStack(spacing: 10) {
                            ForEach(Array(zip(pcs, kinds)), id: \.0.id) { pc, kind in
                                PCRow(computer: pc.computer, kind: kind, note: note(pc), ready: pc.host != nil) { connect(pc) }
                            }
                        }
                    } else {
                        LazyVGrid(columns: [GridItem(.adaptive(minimum: 260, maximum: 351), spacing: 18)], spacing: 18) {
                            ForEach(Array(zip(pcs, kinds)), id: \.0.id) { pc, kind in
                                PCCard(computer: pc.computer, kind: kind, note: note(pc), pictureWidth: 200, prominent: false,
                                       ready: pc.host != nil) { connect(pc) }
                                    .frame(maxHeight: .infinity)
                            }
                        }
                    }
                }
                .frame(maxWidth: pcs.count == 2 ? 720 : 1090)
                .padding(.top, 30)
                if pcs.contains(where: { pc in pcs.contains(where: pc.isTwin) }) {
                    ConnectText(text: L("Two have the same name. You can change it on either computer."))
                }
            }
            ConnectButtons {
                if let cable { UseCableButton(kind: .secondary, action: cable) }
                Button(action: scan) { Label(L("Scan the code"), systemImage: "qrcode.viewfinder") }
                    .buttonStyle(ConnectButtonStyle(kind: .quiet))
                    .accessibilityIdentifier("connect.qr")
                Button(action: notHere) { Text(L("It isn't here")) }
                    .buttonStyle(ConnectButtonStyle(kind: .quiet))
                    .accessibilityIdentifier("connect.notHere")
            }
            .padding(.top, 20)
        }
    }

    private func note(_ pc: HomePC) -> String? {
        if pc.host == nil && !pc.finding { return L("We can't get its address. Scan the code it shows instead.") }
        return pc.outdated ? L("EternalMonitor on this PC needs an update", on: pc.computer.kind) : nil
    }
}

/// Nothing yet on a device that never reached a computer: the app may not be
/// there. What else to check comes once the user says it is.
struct NotFoundScreen<Notices: View>: View {
    @ViewBuilder let notices: Notices
    let getApp: () -> Void
    let troubleshoot: () -> Void
    /// A cable is in and waits for the user.
    var cable: (() -> Void)?

    var body: some View {
        ConnectPage {
            VStack(spacing: 12) { notices }
                .multilineTextAlignment(.leading)
                .frame(maxWidth: 560)
                .padding(.bottom, DeviceNoun.isPhone ? 8 : 24)
            ConnectTitle(text: L("We don't see your computer yet"))
            ConnectText(text: L("Is EternalMonitor on your computer? It has to be open there."))
            ConnectProgress(text: L("Looking on your Wi-Fi")).padding(.top, 22)
            VStack(spacing: 10) {
                if let cable { UseCableButton(kind: .primary, action: cable) }
                Button(action: getApp) { Text(L("Get it on my computer")).frame(minWidth: 232) }
                    .buttonStyle(ConnectButtonStyle(kind: cable == nil ? .primary : .secondary))
                    .accessibilityIdentifier("connect.getApp")
                Button(action: troubleshoot) { Text(L("It's already open there")).frame(minWidth: 232) }
                    .buttonStyle(ConnectButtonStyle(kind: .secondary))
                    .accessibilityIdentifier("connect.troubleshoot")
            }
            .padding(.top, 28)
        }
    }
}

/// No PC yet: what to check, one thing a row, while the search goes on.
struct NoPCScreen<Notices: View>: View {
    let saved: [HomePC]
    @ViewBuilder let notices: Notices
    let connect: (HomePC) -> Void
    let scan: () -> Void
    let type: () -> Void
    let getApp: () -> Void
    let cable: () -> Void
    /// A cable is in and waits for the user.
    let cableIsIn: Bool
    @ScaledMetric(relativeTo: .body) private var iconSize: CGFloat = 19

    var body: some View {
        ConnectPage {
            VStack(spacing: 12) { notices }
                .multilineTextAlignment(.leading)
                .frame(maxWidth: 560)
                .padding(.bottom, DeviceNoun.isPhone ? 8 : 24)
            ConnectTitle(text: L("Open EternalMonitor on your computer"))
            ConnectText(text: L("We'll keep looking. Your computer shows up here by itself."))
            ConnectProgress(text: L("Looking on your Wi-Fi")).padding(.top, 22)
            // Before the list: under it, a small iPhone wouldn't show it.
            if cableIsIn { UseCableButton(kind: .primary, action: cable).padding(.top, 20) }
            VStack(spacing: 0) {
                // The first thing to rule out. Whoever has used one has the app there.
                if saved.isEmpty {
                    Button(action: getApp) {
                        tip("arrow.down.circle", L("Not on your computer yet?"), L("Here is where to get it, for free"), opens: true)
                    }
                    .buttonStyle(RowButtonStyle())
                    .accessibilityIdentifier("connect.getApp")
                    divider
                }
                // A PC this iPhone used before calls it an iPhone.
                tip("power", L("Is the computer on and awake?"),
                    L("EternalMonitor should be open there"))
                divider
                tip("wifi", L("Is the computer on the same Wi-Fi?"), L("A wired computer on the same router is fine"))
                if !cableIsIn {
                    divider
                    Button(action: cable) {
                        tip("cable.connector", L("In a hurry? Use a cable"), L("Plug this iPad into the computer. No Wi-Fi needed"), opens: true)
                    }
                    .buttonStyle(RowButtonStyle())
                    .accessibilityIdentifier("connect.useCable")
                }
                ForEach(saved) { pc in
                    divider
                    Button { connect(pc) } label: {
                        tip(pc.computer.kind?.symbol ?? "clock.arrow.circlepath", L("Connect to \(pc.computer.inText)"),
                            pc.computer.kindWords.map { L("\($0), used before") } ?? L("You used this computer before"), opens: true)
                    }
                    .buttonStyle(RowButtonStyle())
                    .accessibilityIdentifier("connect.saved")
                }
            }
            .background(Theme.surface)
            .clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).strokeBorder(Theme.border, lineWidth: 1))
            .frame(maxWidth: 540)
            .padding(.top, 24)
            ConnectButtons {
                Button(action: scan) { Label(L("Scan the code"), systemImage: "qrcode.viewfinder") }
                    .buttonStyle(ConnectButtonStyle(kind: .secondary))
                    .accessibilityIdentifier("connect.qr")
                Button(action: type) { Text(L("Type an address")) }
                    .buttonStyle(ConnectButtonStyle(kind: .quiet))
                    .accessibilityIdentifier("connect.type")
            }
            .padding(.top, 20)
        }
    }

    private var divider: some View { Rectangle().fill(Theme.border).frame(height: 1) }

    private func tip(_ symbol: String, _ title: String, _ detail: String, opens: Bool = false) -> some View {
        HStack(spacing: 15) {
            Image(systemName: symbol)
                .font(.system(size: iconSize))
                .foregroundStyle(Theme.accent)
                .frame(width: iconSize + 7)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(title.keptTogether).accessibilityLabel(title).font(.app(17, relativeTo: .body)).foregroundStyle(Theme.text)
                Text(detail.keptTogether).accessibilityLabel(detail).font(.app(15, relativeTo: .callout)).foregroundStyle(Theme.textMuted)
            }
            .multilineTextAlignment(.leading)
            .fixedSize(horizontal: false, vertical: true)
            // Larger, the app's name doesn't fit beside the icon on an iPhone.
            .dynamicTypeSize(...(DeviceNoun.isPhone ? .accessibility2 : .accessibility5))
            Spacer(minLength: 0)
            if opens {
                Image(systemName: "chevron.forward")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(Theme.textFaint)
                    .accessibilityHidden(true)
            }
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 16)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }
}

/// The address as typed, kept while the screens change.
struct AddressEntry: Equatable {
    var host = ""
    var port = "9876"

    var parsed: ManualAddress { ManualAddress(host, port: port) }

    /// A paste is split at once. Typing isn't: the port may still be on its way,
    /// and fast typing can bring several characters in one change.
    static func isPaste(_ new: String, over old: String) -> Bool {
        new.count - old.count > 1 && (old.isEmpty || !new.hasPrefix(old))
    }

    /// The last address that worked, to change rather than type again. A
    /// connection saves it, and `AppSettings` may have read it before that.
    static var last: AddressEntry {
        guard let host = UserDefaults.standard.string(forKey: "lastHost"), !host.isEmpty else { return .init() }
        let port = UInt16(clamping: UserDefaults.standard.integer(forKey: "lastPort"))
        return port == 0 ? .init(host: host) : .init(host: host, port: String(port))
    }
}

/// The last option: type the PC's address, with or without the port after it.
struct AddressScreen: View {
    @Binding var entry: AddressEntry
    let connect: (String, UInt16) -> Void
    let back: () -> Void
    @FocusState private var focused: Field?
    @Environment(\.dynamicTypeSize) private var textSize

    private enum Field { case host, port }

    var body: some View {
        // Side by side, or one under the other when the text is very large.
        let fields = textSize.isAccessibilitySize ? AnyLayout(VStackLayout(spacing: 10)) : AnyLayout(HStackLayout(alignment: .top, spacing: 10))
        // The keyboard leaves a device on its side, a closed iPhone Duo or a small iPhone little room.
        GeometryReader { geometry in
            let tight = geometry.size.height < 450
            let beside = tight && geometry.size.width > 560 && !textSize.isAccessibilitySize
            ConnectPage(margin: tight ? 10 : 54) {
                ConnectTitle(text: L("Type your computer's address"), size: tight ? 26 : 34)
                ConnectText(text: L("On the computer, open Settings, then Advanced. In version 0.3, open Stream instead. Copy the address you see there."))
                fields {
                    field(.host, L("Computer address"), "192.168.1.20", $entry.host, .URL)
                        .onChange(of: entry.host) { old, new in
                            if AddressEntry.isPaste(new, over: old) { split() }
                        }
                    field(.port, L("Port"), "9876", $entry.port, .numberPad)
                        .frame(width: textSize.isAccessibilitySize ? nil : 118)
                    if beside { connectButton }
                }
                .environment(\.layoutDirection, .leftToRight)
                .frame(maxWidth: beside ? 600 : 480)
                .padding(.top, tight ? 12 : 26)
                advice.padding(.top, 14)
                ConnectButtons {
                    Button(action: back) { Text(L("Back")) }
                        .buttonStyle(ConnectButtonStyle(kind: .quiet))
                        .keyboardShortcut(.cancelAction)
                        .accessibilityIdentifier("connect.addressBack")
                    if !beside { connectButton }
                }
                .padding(.top, tight ? 8 : 20)
            }
        }
        .onAppear {
            split()
            focused = .host
        }
    }

    private var connectButton: some View {
        Button(action: submit) { Text(L("Connect")) }
            .buttonStyle(ConnectButtonStyle(kind: .primary))
            .disabled(!isReady)
            .accessibilityLabel(L("Connect to computer"))
            .accessibilityIdentifier("connect.button")
    }

    private var trimmed: String { entry.host.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var isReady: Bool { if case .ready = entry.parsed { return true }; return false }

    /// The port typed after the address goes to its own field.
    private func split() {
        if case let .ready(host, port) = entry.parsed, host != trimmed { use(host, port) }
    }

    private func use(_ host: String, _ port: UInt16) {
        entry.host = host
        entry.port = String(port)
    }

    private func submit() {
        guard case let .ready(host, port) = entry.parsed else { return }
        focused = nil
        use(host, port)
        connect(host, port)
    }

    @ViewBuilder private var advice: some View {
        switch entry.parsed {
        case .choose(let host, let pasted, let current):
            VStack(spacing: 10) {
                note(L("There are two ports here. Which one is right?"))
                ConnectButtons {
                    Button(L("Use \(pasted.formatted(.number.grouping(.never)))")) { use(host, pasted) }
                        .buttonStyle(PillButtonStyle())
                    Button(L("Keep \(current.formatted(.number.grouping(.never)))")) { use(host, current) }
                        .buttonStyle(PillButtonStyle())
                }
            }
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("connect.portChoice")
        case .invalidAddress: note(L("Type just the address, like 192.168.1.20 or 192.168.1.20:9876."))
        case .invalidPort, .invalidPastedPort: note(L("The port is a number from 1 to 65535. The usual one is 9876."))
        case .ready, .empty: EmptyView()
        }
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(.app(15, relativeTo: .callout))
            .foregroundStyle(Theme.warning)
            .fixedSize(horizontal: false, vertical: true)
    }

    private func field(_ field: Field, _ label: String, _ placeholder: String, _ text: Binding<String>,
                       _ keyboard: UIKeyboardType) -> some View {
        let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
        // .URL: names and IPv6 need letters and colons.
        return TextField(placeholder, text: text, prompt: Text(placeholder).foregroundStyle(Theme.textFaint))
            .font(.appMono(22, relativeTo: .title3))
            .multilineTextAlignment(.center)
            .foregroundStyle(Theme.text)
            .padding(.horizontal, 16)
            .frame(minHeight: 60)
            .background(shape.fill(Theme.surface))
            .overlay(shape.strokeBorder(focused == field ? Theme.accent : Color(hex: 0x34343B), lineWidth: focused == field ? 1.5 : 1))
            .keyboardType(keyboard)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .submitLabel(.go)
            .onSubmit(submit)
            .focused($focused, equals: field)
            .accessibilityLabel(label)
            .accessibilityIdentifier(field == .host ? "connect.host" : "connect.port")
    }
}

/// Waiting for a cable, from any screen that offered one.
struct CableScreen: View {
    let status: String
    let back: () -> Void

    var body: some View {
        ConnectPage {
            Image(systemName: "cable.connector")
                .font(.system(size: 52, weight: .light))
                .foregroundStyle(Theme.accent)
                .accessibilityHidden(true)
            ConnectTitle(text: L("Plug this iPad into your computer")).padding(.top, 14)
            Text(status)
                .font(.app(19, relativeTo: .title3))
                .foregroundStyle(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: 560)
                .padding(.top, 12)
                .accessibilityIdentifier("connect.usbStatus")
            ConnectText(text: L("Already plugged in? Unplug the cable and plug it in again."))
            ConnectProgress(text: L("Waiting for the cable")).padding(.top, 22)
            Button(L("Back"), action: back)
                .buttonStyle(ConnectButtonStyle(kind: .quiet))
                .keyboardShortcut(.cancelAction)
                .padding(.top, 28)
                .accessibilityIdentifier("connect.cableBack")
        }
    }
}

/// The app opened again, or came back: the PC as it was left.
struct ReturningScreen: View {
    let pc: Computer?
    let status: String
    let cancel: () -> Void

    var body: some View {
        ConnectPage(glows: true, margin: DeviceNoun.isPhone ? 24 : 54) {
            ConnectTitle(text: L("Welcome back"))
            PCAndWords(kind: pc?.kind) {
                if let pc {
                    VStack(spacing: 4) {
                        ComputerNameText(name: pc.name)
                        KindLine(pc: pc)
                    }
                }
                ConnectProgress(text: status).frame(minHeight: 54)
            }
            .modifier(PCCardBackground())
            .frame(maxWidth: 540)
            .padding(.top, 30)
            CancelButton(action: cancel)
        }
    }
}

/// How far the attempt got, one step a row.
struct ConnectingScreen: View {
    let pc: Computer?
    let found: Bool
    let answered: Bool
    let note: String?
    let cancel: () -> Void

    var body: some View {
        ConnectPage {
            ConnectTitle(text: answered ? L("Almost there") : name.map { L("Connecting to \($0)") } ?? L("Connecting to your computer"))
            KindLine(pc: pc).padding(.top, 10)
            ConnectSteps(steps: steps).padding(.top, 24)
            if let note {
                ConnectText(text: note)
                    .padding(.top, 8)
                    .transition(.opacity)
                    .accessibilityIdentifier("connect.slow")
            }
            CancelButton(action: cancel)
        }
        .animation(Motion.fade, value: found)
        .animation(Motion.fade, value: answered)
        .animation(Motion.fade, value: note)
        .onChange(of: answered) { _, answered in
            if answered { AccessibilityNotification.Announcement(L("Almost there")).post() }
        }
    }

    private var name: String? { pc?.inText }

    private var steps: [ConnectSteps.Step] {
        let found = found || answered
        return [
            .init(id: 0, text: found ? name.map { L("Found \($0)") } ?? L("Found your computer")
                : name.map { L("Looking for \($0)") } ?? L("Looking for your computer"), state: found ? .done : .current),
            .init(id: 1, text: answered ? name.map { L("\($0) answered") } ?? L("Your computer answered")
                : name.map { L("Waiting for \($0) to answer") } ?? L("Waiting for your PC to answer", on: pc?.kind),
                  state: answered ? .done : found ? .current : .waiting),
            .init(id: 2, text: L("Getting your screen ready"), state: answered ? .current : .waiting),
        ]
    }
}

/// The picture stopped. What this iPad is checking, before it says anything.
struct CheckingScreen: View {
    let pc: Computer?
    let lost: LostPC
    let stop: () -> Void

    var body: some View {
        ConnectPage {
            ConnectTitle(text: pc.map { L("Lost \($0.inText). Checking why") } ?? L("Lost your computer. Checking why"))
            KindLine(pc: pc).padding(.top, 10)
            ConnectSteps(steps: [
                .init(id: 0, text: network, state: lost.onNetwork == nil ? .current : lost.onNetwork == true ? .done : .failed),
                .init(id: 1, text: lost.isAtHome ? L("Your PC is on the same Wi-Fi", on: pc?.kind) : L("Waiting for your PC to answer", on: pc?.kind),
                      state: lost.onNetwork == true ? .current : .waiting),
            ])
            .padding(.top, 24)
            Button(L("Stop"), action: stop)
                .buttonStyle(ConnectButtonStyle(kind: .quiet))
                .keyboardShortcut(.cancelAction)
                .padding(.top, 20)
                .accessibilityIdentifier("connect.stop")
        }
        .animation(Motion.fade, value: lost)
    }

    private var network: String {
        switch lost.network {
        case "wifi": return L("This iPad is on Wi-Fi")
        case "wired": return L("This iPad is on your network")
        // Mobile data or a VPN, once that is known.
        default: return lost.onNetwork == true ? L("This iPad is online") : L("This iPad is on Wi-Fi")
        }
    }
}

/// The PC with what is wrong on the corner of its picture.
private struct TroublePicture: View {
    let kind: Computer.Kind?
    let badge: String
    /// Another computer to use is under the buttons.
    var hasOther = false
    @Environment(\.lowScreen) private var low

    var body: some View {
        // There, what can be done comes first.
        if !(low && hasOther) { picture }
    }

    private var picture: some View {
        PCPicture(kind: kind, width: low ? 76 : 170)
            .overlay(alignment: .topTrailing) {
                Image(systemName: badge)
                    .font(.system(size: 17, weight: .medium))
                    .foregroundStyle(Theme.warning)
                    .frame(width: 38, height: 38)
                    .background(Circle().fill(Color(hex: 0x2A2213)))
                    .overlay(Circle().strokeBorder(Theme.warning, lineWidth: 1.5))
                    .offset(x: 13, y: -13)
                    .accessibilityHidden(true)
            }
    }
}

/// What happened, one thing to do, and two other ways on: the cable and help.
struct TroubleScreen: View {
    let trouble: Trouble
    let failedAddress: String?
    /// Another PC that could be used now.
    let other: HomePC?
    let connect: (HomePC) -> Void
    let act: (Trouble.Action) -> Void
    let useCable: () -> Void
    let help: () -> Void
    @Environment(\.dynamicTypeSize) private var textSize

    var body: some View {
        ConnectPage {
            if let pc = trouble.pc {
                TroublePicture(kind: pc.kind, badge: trouble.badge, hasOther: other != nil)
            } else {
                Image(systemName: trouble.symbol)
                    .font(.system(size: 48, weight: .light))
                    .foregroundStyle(Theme.warning)
                    .frame(height: 52)
                    .accessibilityHidden(true)
            }
            ConnectTitle(text: trouble.shownTitle).padding(.top, 14)
            KindLine(pc: trouble.pc, text: failedAddress).padding(.top, 10)
            if let symbol = trouble.stepSymbol {
                VStack(alignment: .leading, spacing: 16) {
                    instruction(symbol, trouble.detail.text, id: "connect.detail")
                    if let next = trouble.nextStep {
                        instruction(symbol == "shield" ? "questionmark.circle" : symbol == "wifi" ? "number" : "wifi", next.text)
                    }
                }
                .frame(maxWidth: 500)
                .padding(.top, 20)
            } else {
                ConnectText(text: trouble.detail.text)
            }
            if let hint = trouble.hint { ConnectText(text: hint.text) }
            if let waiting = trouble.waiting { ConnectProgress(text: waiting.text).padding(.top, 22) }
            ConnectButtons {
                if trouble.download {
                    ShareLink(item: URL(string: "https://\(GetAppScreen.site)")!) {
                        Label(L("Share the download link"), systemImage: "square.and.arrow.up")
                    }
                    .buttonStyle(ConnectButtonStyle(kind: .primary))
                    .accessibilityIdentifier("connect.download")
                }
                if let action = trouble.action {
                    Button { act(action) } label: { Text(title(action)) }
                        .buttonStyle(ConnectButtonStyle(kind: trouble.download ? .secondary : .primary))
                        .accessibilityIdentifier(id(action))
                }
                if let otherwise = trouble.otherwise {
                    Button { act(otherwise) } label: { Text(title(otherwise)) }
                        .buttonStyle(ConnectButtonStyle(kind: .secondary))
                        .accessibilityIdentifier(id(otherwise))
                }
                if trouble.offersCable {
                    Button(action: useCable) { Label(title(.useCable), systemImage: "cable.connector") }
                        .buttonStyle(ConnectButtonStyle(kind: .secondary))
                        .accessibilityIdentifier(id(.useCable))
                }
                Button(action: help) { Text(L("Get help")) }
                    .buttonStyle(ConnectButtonStyle(kind: .quiet))
                    .accessibilityIdentifier("connect.help")
            }
            .padding(.top, 28)
            if let other { otherPC(other).padding(.top, 26) }
        }
        .onAppear { AccessibilityNotification.ScreenChanged().post() }
        .onChange(of: [trouble.shownTitle, trouble.detail.text] + [trouble.nextStep?.text, trouble.hint?.text].compactMap { $0 }) { _, words in
            AccessibilityNotification.Announcement(words.joined(separator: ". ")).post()
        }
    }

    private func instruction(_ symbol: String, _ text: String, id: String = "connect.nextStep") -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 14) {
            Image(systemName: symbol).foregroundStyle(Theme.accent).frame(width: 26).accessibilityHidden(true)
            Text(text.keptTogether)
                .accessibilityIdentifier(id)
                .accessibilityLabel(text)
                .foregroundStyle(Theme.text)
                .multilineTextAlignment(.leading)
                .fixedSize(horizontal: false, vertical: true)
        }
        .font(.app(17, relativeTo: .body))
    }

    private func otherPC(_ pc: HomePC) -> some View {
        let row = textSize.isAccessibilitySize ? AnyLayout(VStackLayout(spacing: 14)) : AnyLayout(HStackLayout(spacing: 14))
        return row {
            HStack(spacing: 14) {
                PCPicture(kind: pc.computer.kind, width: 64)
                VStack(alignment: .leading, spacing: 3) {
                    ComputerNameText(name: pc.computer.name, size: 17)
                    KindLine(pc: pc.computer, text: pc.computer.kindWords.map { L("\($0), is ready") }, size: 14.5)
                }
                .multilineTextAlignment(.leading)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .accessibilityElement(children: .combine)
            Button(L("Connect")) { connect(pc) }
                .buttonStyle(PillButtonStyle())
                .accessibilityLabel(L("Connect to \(pc.computer.fullInText)"))
                .accessibilityIdentifier("connect.other")
        }
        .padding(.leading, 16)
        .padding(.trailing, 14)
        .padding(.vertical, 12)
        .background(RoundedRectangle(cornerRadius: 18, style: .continuous).fill(Theme.surface))
        .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).strokeBorder(Theme.border, lineWidth: 1))
        .frame(maxWidth: 500)
    }

    private func title(_ action: Trouble.Action) -> String {
        switch action {
        case .wake: return trouble.pc.map { L("Wake \($0.inText)") } ?? L("Wake computer")
        case .enableInput: return L("Turn on touch and connect")
        case .retry: return L("Try again")
        case .useCable: return L("Use a cable")
        case .useWiFi: return L("Use Wi-Fi instead")
        case .openSettings: return L("Open Settings")
        case .editAddress: return L("Type the address")
        case .updateThisApp: return IPadUpdate.title
        case .pairAgain: return L("Pair again")
        case .pair: return L("Pair")
        case .connect: return L("Connect")
        case .forgetPC: return L("Forget this PC", on: trouble.kind)
        case .forgetAll: return L("Forget paired computers")
        case .scan: return L("Scan the code")
        }
    }

    private func id(_ action: Trouble.Action) -> String {
        switch action {
        case .wake: return "connect.wake"
        case .enableInput: return "connect.enableInput"
        case .retry: return "connect.retry"
        case .useCable: return "connect.useCable"
        case .useWiFi: return "connect.useWiFi"
        case .openSettings: return "connect.openSettings"
        case .editAddress: return "connect.type"
        case .updateThisApp: return "connect.updateApp"
        case .pairAgain: return "connect.pairAgain"
        case .pair: return "connect.pair"
        case .connect: return "connect.openly"
        case .forgetPC: return "connect.forgetPC"
        case .forgetAll: return "connect.forgetAll"
        case .scan: return "connect.qr"
        }
    }
}

struct CancelButton: View {
    let action: () -> Void

    var body: some View {
        Button(L("Cancel"), action: action)
            .buttonStyle(ConnectButtonStyle(kind: .quiet))
            .keyboardShortcut(.cancelAction)
            .padding(.top, 20)
            .accessibilityIdentifier("connect.cancel")
    }
}
