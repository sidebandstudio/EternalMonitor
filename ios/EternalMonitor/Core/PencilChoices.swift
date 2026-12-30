import SwiftUI
import UIKit

/// What a Pencil can do besides drawing.
enum PencilGesture: String, CaseIterable {
    case squeeze, doubleTap

    /// Where this device keeps what it does here.
    var key: String { "pencil.\(rawValue)" }
    /// Apple asks that a double-tap does nothing of an app's own unasked.
    var atFirst: PencilDoes { self == .squeeze ? .menu : .nothing }
    var does: PencilDoes { UserDefaults.standard.string(forKey: key).flatMap(PencilDoes.init) ?? atFirst }

    /// What iPadOS' own setting says. It wins: `.ignore` is off here too, and
    /// of one that runs a shortcut no app hears.
    var system: UIPencilPreferredAction {
        switch self {
        case .doubleTap: UIPencilInteraction.preferredTapAction
        case .squeeze: if #available(iOS 17.5, *) { UIPencilInteraction.preferredSqueezeAction } else { .ignore }
        }
    }

    /// Those a Pencil that fits this device can have, with this version of
    /// its system.
    static let here: Set<PencilGesture> = {
        #if DEBUG && targetEnvironment(simulator)
        // The UI fixture scripts the Pencil and its paired iPad together.
        let environment = ProcessInfo.processInfo.environment
        let paired = environment["EM_UI_PENCIL"] == nil ? nil : environment["EM_UI_PENCIL_MODEL"]
        var all = fitting(model: paired ?? Feedback.Context.modelIdentifier())
        #else
        var all = fitting(model: Feedback.Context.modelIdentifier())
        #endif
        if #unavailable(iOS 17.5) { all.remove(.squeeze) }
        return all
    }()

    /// The Pencil Pro has both, and the second generation only the double-tap.
    /// An iPad from after this version is taken to fit the newest.
    static func fitting(model: String) -> Set<PencilGesture> {
        let numbers = model.dropFirst(4).split(separator: ",").compactMap { Int($0) }
        guard model.hasPrefix("iPad"), numbers.count == 2 else { return [] }
        return switch (numbers[0], numbers[1]) {
        case (...7, _), (11, _), (12, _), (13, 18...), (15, 7...8): []
        case (8, _), (13, _), (14, ...6): [.doubleTap]
        default: [.squeeze, .doubleTap]
        }
    }
}

/// What one of these gestures does here.
enum PencilDoes: Hashable, RawRepresentable {
    case menu, nothing, action(DrawingAction)
    /// Only a squeeze: a double-tap has no end.
    case hold(PencilHold)

    init?(rawValue: String) {
        switch rawValue {
        case "menu": self = .menu
        case "nothing": self = .nothing
        default:
            if let action = DrawingAction(rawValue: rawValue) { self = .action(action) }
            else if let hold = PencilHold(rawValue: rawValue) { self = .hold(hold) }
            else { return nil }
        }
    }

    var rawValue: String {
        switch self {
        case .menu: "menu"
        case .nothing: "nothing"
        case .action(let action): action.rawValue
        case .hold(let hold): hold.rawValue
        }
    }

    @MainActor func name(isMac: Bool = false) -> String {
        switch self {
        case .menu: L("Quick menu")
        case .nothing: L("Nothing")
        case .action(let action): action.name
        case .hold(let hold): hold.name(isMac: isMac)
        }
    }
}

/// The computer's drawing actions, by the names it knows them by. It presses
/// the keys.
enum DrawingAction: String, CaseIterable {
    case undo, redo, brush, eraser, smaller, bigger, rightClick = "right_click"

    @MainActor var name: String {
        switch self {
        case .undo: L("Undo")
        case .redo: L("Redo")
        case .brush: L("Brush")
        case .eraser: L("Eraser")
        case .smaller: L("Smaller brush")
        case .bigger: L("Bigger brush")
        case .rightClick: L("Right-click")
        }
    }
}
