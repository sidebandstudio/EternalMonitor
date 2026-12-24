import Foundation

/// The screen before the PC's picture.
enum ConnectScreen: Equatable {
    case welcome, getApp, looking, pcs, none, blocked, address, cable
    case pairing, returning, connecting, checking, trouble
}

/// What the connect screens know, and which one that calls for.
struct ConnectFacts {
    var state = ConnectionState.disconnected
    /// The PC asked for its code.
    var pairing = false
    /// The PC accepted the session. Its picture isn't here yet.
    var answered = false
    /// The attempt puts back what was there before.
    var returning = false
    /// A running session stopped, and what this iPad knows about it.
    var lost: LostPC?
    /// Attempts that start by themselves are running.
    var reconnecting = false
    var problem: ConnectionProblem?
    /// The connection ended with a sentence of its own, such as versions
    /// that don't fit.
    var refused = false
    var typesAddress = false
    /// The person has nothing on the computer yet.
    var getsApp = false
    var waitsForCable = false
    var welcomed = true
    var searchBlocked = false
    /// PCs to choose from.
    var hasPCs = false
    /// The search ended without one, or the user said theirs isn't there.
    var foundNone = false

    /// What is in the way, if anything. What the PC said comes before what
    /// this iPad found out by itself.
    var obstacle: Obstacle? {
        if let problem, problem.isAnswer { return .problem(problem) }
        if refused { return .refusal }
        if let lost {
            if let reason = lost.reason { return .problem(reason) }
            if lost.isChecking || reconnecting { return nil }
            return .problem(problem ?? .lost(.pcStoppedResponding))
        }
        return problem.map(Obstacle.problem)
    }

    enum Obstacle: Equatable {
        case problem(ConnectionProblem), refusal
    }

    var screen: ConnectScreen {
        if pairing { return .pairing }
        let lost = lost != nil && !answered
        if state != .disconnected && !lost {
            switch problem {
            case .pcNotStreaming, .pcGraphicsCard: return .trouble
            default: return returning ? .returning : .connecting
            }
        }
        if typesAddress { return .address }
        if waitsForCable { return .cable }
        if obstacle != nil { return .trouble }
        if lost { return .checking }
        // A computer that shows up has the app by now.
        if getsApp && !(welcomed && hasPCs) { return .getApp }
        if !welcomed { return .welcome }
        if searchBlocked { return .blocked }
        if hasPCs { return .pcs }
        return foundNone ? .none : .looking
    }

    /// Whether the update offer may come up: over the resting screens, and
    /// once a session is over for good. Never while the PC may come back.
    var offersUpdate: Bool {
        guard state == .disconnected, !reconnecting, lost == nil, !refused else { return false }
        switch screen {
        case .looking, .pcs, .none, .blocked: return problem == nil
        case .trouble: return problem == .pcEndedSession
        default: return false
        }
    }
}

extension ConnectFacts {
    @MainActor init(_ manager: ConnectionManager) {
        self.init(state: manager.state, pairing: manager.pairingPrompt != nil, answered: manager.hostInfo != nil,
                  returning: manager.isReturning, lost: manager.lostPC, reconnecting: manager.reconnectAttempt > 0,
                  problem: manager.problem, refused: manager.connectionError != nil, waitsForCable: manager.cableWait != nil)
    }
}
