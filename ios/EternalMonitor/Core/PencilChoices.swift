import SwiftUI
import UIKit

extension PencilGesture {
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
        var all = fitting(model: DeviceNoun.pencilModel)
        if #unavailable(iOS 17.5) { all.remove(.squeeze) }
        return all
    }()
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
