import XCTest
@testable import EternalMonitor

/// Which screen shows for what the app knows.
final class ConnectFactsTests: XCTestCase {
    private let problems: [ConnectionProblem?] = [nil] + TroubleTests.problems.map(Optional.some)
    /// Every way a lost session can stand: none, being looked into, nothing
    /// found and nothing running, and with a reason.
    private let lost: [LostPC?] = {
        var checking = LostPC()
        checking.isChecking = true
        return [nil, checking, LostPC(), LostPC(reason: .lost(.pcStoppedResponding)), LostPC(reason: .otherNetwork)]
    }()

    /// Every problem and every refusal, with and without a lost PC.
    private func everyCase(_ check: (ConnectFacts, String) -> Void) {
        for problem in problems {
            for refused in [false, true] {
                for lost in lost {
                    for reconnecting in [false, true] {
                        for state in [ConnectionState.disconnected, .connecting] {
                            var facts = ConnectFacts()
                            facts.state = state
                            facts.problem = problem
                            facts.refused = refused
                            facts.lost = lost
                            facts.reconnecting = reconnecting
                            check(facts, "\(problem.map { "\($0)" } ?? "no problem"), refused \(refused), lost \(String(describing: lost)), "
                                + "reconnecting \(reconnecting), \(state)")
                        }
                    }
                }
            }
        }
    }

    func testCheckingOnlyShowsWhileSomethingIsChecked() {
        everyCase { facts, name in
            guard facts.screen == .checking else { return }
            XCTAssertTrue(facts.lost?.isChecking == true || facts.reconnecting, name)
            XCTAssertNil(facts.lost?.reason, name)
            XCTAssertFalse(facts.refused, name)
            XCTAssertNotEqual(facts.problem?.isAnswer, true, name)
        }
    }

    /// Between attempts, or once they are over, a known problem is on screen.
    func testWhatIsKnownIsShown() {
        everyCase { facts, name in
            guard facts.state == .disconnected || facts.lost != nil else { return }
            if facts.refused || facts.problem?.isAnswer == true || facts.lost?.reason != nil {
                XCTAssertEqual(facts.screen, .trouble, name)
            }
            if facts.problem != nil && facts.lost == nil { XCTAssertEqual(facts.screen, .trouble, name) }
            if facts.screen == .trouble { XCTAssertNotNil(facts.obstacle, name) }
        }
    }

    func testAnAnswerFromThePCReplacesAnOlderGuess() {
        for problem in TroubleTests.problems where problem.isAnswer {
            var facts = ConnectFacts()
            facts.lost = LostPC(reason: .lost(.pcStoppedResponding))
            facts.reconnecting = true
            facts.problem = problem
            XCTAssertEqual(facts.obstacle, .problem(problem))
        }
        var facts = ConnectFacts()
        facts.lost = LostPC(reason: .otherNetwork)
        facts.refused = true
        XCTAssertEqual(facts.obstacle, .refusal)
        // The attempts themselves say nothing new.
        facts.refused = false
        facts.problem = .reconnecting(attempt: 2, of: 6)
        XCTAssertEqual(facts.obstacle, .problem(.otherNetwork))
    }

    func testTheRestingScreens() {
        let table: [(ConnectScreen, (inout ConnectFacts) -> Void)] = [
            (.welcome, { $0.welcomed = false; $0.hasPCs = true }),
            // The first start has no list of PCs to lose this to.
            (.getApp, { $0.getsApp = true; $0.welcomed = false; $0.hasPCs = true }),
            (.getApp, { $0.getsApp = true; $0.foundNone = true }),
            (.pcs, { $0.getsApp = true; $0.hasPCs = true }),
            (.looking, { _ in }),
            (.pcs, { $0.hasPCs = true; $0.foundNone = true }),
            (.none, { $0.foundNone = true }),
            // Without a computer so far, its app may be missing. The list of what to check waits to be asked for.
            (.welcome, { $0.settingUp = true; $0.welcomed = false; $0.foundNone = true }),
            (.looking, { $0.settingUp = true }),
            (.notFound, { $0.settingUp = true; $0.foundNone = true }),
            (.none, { $0.settingUp = true; $0.foundNone = true; $0.troubleshoots = true }),
            (.getApp, { $0.settingUp = true; $0.foundNone = true; $0.getsApp = true }),
            (.getApp, { $0.settingUp = true; $0.getsApp = true; $0.hasPCs = true }),
            (.pcs, { $0.settingUp = true; $0.hasPCs = true }),
            (.blocked, { $0.settingUp = true; $0.searchBlocked = true }),
            (.connecting, { $0.settingUp = true; $0.welcomed = false; $0.state = .connecting }),
            (.blocked, { $0.searchBlocked = true; $0.hasPCs = true }),
            (.address, { $0.typesAddress = true; $0.problem = .badAddress("studio") }),
            (.cable, { $0.waitsForCable = true; $0.hasPCs = true }),
            (.pairing, { $0.pairing = true; $0.lost = LostPC() }),
            (.connecting, { $0.state = .connecting }),
            (.returning, { $0.state = .connecting; $0.returning = true }),
            (.trouble, { $0.state = .connecting; $0.problem = .pcNotStreaming(.stopped) }),
            // The PC took the session again: its picture is on the way.
            (.connecting, { $0.state = .connecting; $0.lost = LostPC(); $0.answered = true }),
        ]
        for (screen, change) in table {
            var facts = ConnectFacts()
            change(&facts)
            XCTAssertEqual(facts.screen, screen, "\(facts)")
        }
    }
}
