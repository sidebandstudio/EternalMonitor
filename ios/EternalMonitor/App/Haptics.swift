import UIKit

/// What someone feels in the hand: `Haptics.play(.connected)`.
///
/// One moment, one short tap. Played where the finger or the news is, never
/// for typing on the system's keyboard, and not for switches, menus and
/// drags of the system, which have their own. iOS decides whether it is felt:
/// it follows the system's setting and stays quiet in the background.
@MainActor
final class Haptics {
    enum Moment: CaseIterable {
        /// A key goes down. It turns something on, off, or simply does it.
        case key, keyOn, keyOff
        /// One step of a value, and the last one there is.
        case step, end
        /// Another page or another choice.
        case page, choice
        /// The panel over the picture opens.
        case open
        /// Something is picked up, and put where it goes.
        case lift, drop
        /// Held long enough: the right click, or a drag that starts.
        case hold
        /// A digit of a code. A code that was read by the camera.
        case digit, scanned
        case connected, lost
        /// It didn't work: a wrong code, a key the computer didn't press.
        case failed
    }

    enum Kind: Hashable {
        /// Strength in percent.
        case light(Int), medium(Int), rigid(Int), soft(Int)
        case selection, success, warning, error
    }

    static let shared = Haptics(player: SystemHaptics(), isOn: { UserDefaults.standard.flag(forKey: key) })
    /// The switch in Settings.
    static let key = "vibration"

    /// `at` is where the finger or the Pencil is in the window, if known.
    static func play(_ moment: Moment, at point: CGPoint? = nil) { shared.play(moment, at: point) }
    /// Shortly before a moment that must not come late.
    static func prepare(_ moment: Moment) { shared.prepare(moment) }

    private let player: HapticPlayer
    private let isOn: () -> Bool
    private let clock: () -> TimeInterval
    private var last: (kind: Kind, at: TimeInterval)?
    /// Two things that happen at once are felt as one.
    static let together = 0.04

    init(player: HapticPlayer, isOn: @escaping () -> Bool, clock: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }) {
        self.player = player
        self.isOn = isOn
        self.clock = clock
    }

    func play(_ moment: Moment, at point: CGPoint? = nil) {
        guard isOn() else { return }
        let kind = Self.kind(of: moment), now = clock()
        // News is never swallowed by the touch before it.
        if let last, now - last.at < Self.together, !kind.isNews || last.kind.isNews { return }
        last = (kind, now)
        player.play(kind, at: point)
    }

    func prepare(_ moment: Moment) {
        if isOn() { player.prepare(Self.kind(of: moment)) }
    }

    static func kind(of moment: Moment) -> Kind {
        switch moment {
        case .key: .rigid(70)
        case .keyOn: .rigid(100)
        case .keyOff: .soft(80)
        case .step: .light(50)
        case .end: .rigid(90)
        case .page, .choice: .selection
        case .open: .light(70)
        case .lift: .light(80)
        case .drop: .medium(80)
        case .hold: .medium(100)
        case .digit: .light(60)
        case .scanned: .medium(90)
        case .connected: .success
        case .lost: .warning
        case .failed: .error
        }
    }

    /// Every iPhone the app runs on vibrates. An iPad has no motor: there it
    /// is felt in an Apple Pencil Pro or on a keyboard's haptic trackpad, by
    /// the models that take them.
    static let isOffered = isOffered(model: Feedback.Context.modelIdentifier())

    static func isOffered(model: String) -> Bool {
        if DeviceNoun.noun(forModel: model) == "iPhone" { return true }
        let numbers = model.drop { !$0.isNumber }.split(separator: ",").compactMap { Int($0) }
        guard numbers.count == 2 else { return false }
        switch numbers[0] {
        case 14: return (8...11).contains(numbers[1])
        case 15: return (3...6).contains(numbers[1])
        default: return numbers[0] >= 16
        }
    }
}

extension Haptics.Kind {
    /// It tells how something went, not that a finger touched something.
    var isNews: Bool { self == .success || self == .warning || self == .error }
}

/// What makes it felt. Tests write it down instead.
@MainActor
protocol HapticPlayer: AnyObject {
    func play(_ kind: Haptics.Kind, at point: CGPoint?)
    func prepare(_ kind: Haptics.Kind)
}

/// The system's generators, made once and kept ready: after each tap the next
/// one is prepared, so that a second press isn't late.
@MainActor
private final class SystemHaptics: HapticPlayer {
    private var generators: [Haptics.Kind: UIFeedbackGenerator] = [:]
    /// The window they belong to. The Pencil and the trackpad need one.
    private weak var window: UIWindow?

    func play(_ kind: Haptics.Kind, at point: CGPoint?) {
        guard let generator = generator(for: kind) else { return }
        switch generator {
        case let generator as UIImpactFeedbackGenerator:
            if #available(iOS 17.5, *), let point { generator.impactOccurred(intensity: kind.strength, at: point) }
            else { generator.impactOccurred(intensity: kind.strength) }
        case let generator as UISelectionFeedbackGenerator:
            generator.selectionChanged()
        case let generator as UINotificationFeedbackGenerator:
            generator.notificationOccurred(kind == .success ? .success : kind == .warning ? .warning : .error)
        default:
            if #available(iOS 17.5, *), let canvas = generator as? UICanvasFeedbackGenerator, let window {
                canvas.alignmentOccurred(at: point ?? CGPoint(x: window.bounds.midX, y: window.bounds.midY))
            }
        }
        generator.prepare()
    }

    func prepare(_ kind: Haptics.Kind) { generator(for: kind)?.prepare() }

    private func generator(for kind: Haptics.Kind) -> UIFeedbackGenerator? {
        guard let now = UIApplication.shared.connectedScenes.compactMap({ ($0 as? UIWindowScene)?.keyWindow }).first else { return nil }
        if now !== window { (window, generators) = (now, [:]) }
        // An iPad's Pencil and trackpad only play this one for a touch, and
        // nothing plays news there.
        if !DeviceNoun.isPhone {
            guard #available(iOS 17.5, *), !kind.isNews else { return nil }
            let canvas = generators[.selection] ?? UICanvasFeedbackGenerator(view: now)
            generators[.selection] = canvas
            return canvas
        }
        if let made = generators[kind] { return made }
        let made: UIFeedbackGenerator
        switch kind {
        case .light: made = impact(.light, now)
        case .medium: made = impact(.medium, now)
        case .rigid: made = impact(.rigid, now)
        case .soft: made = impact(.soft, now)
        case .selection: made = UISelectionFeedbackGenerator()
        case .success, .warning, .error: made = UINotificationFeedbackGenerator()
        }
        generators[kind] = made
        return made
    }

    private func impact(_ style: UIImpactFeedbackGenerator.FeedbackStyle, _ window: UIWindow) -> UIFeedbackGenerator {
        if #available(iOS 17.5, *) { UIImpactFeedbackGenerator(style: style, view: window) } else { UIImpactFeedbackGenerator(style: style) }
    }
}

private extension Haptics.Kind {
    var strength: CGFloat {
        switch self {
        case .light(let percent), .medium(let percent), .rigid(let percent), .soft(let percent): CGFloat(percent) / 100
        case .selection, .success, .warning, .error: 1
        }
    }
}
