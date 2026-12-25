import XCTest

// XCTest looks for the first time after a second, even at what is already
// there, and then once a second. In some parts of the UI tests half the time
// went by between two looks. These look at once and then ten times a second,
// and once more a moment after they found it: the app may put something in its
// place only to see whether it fits. By then it has also finished fading or
// sliding in, and the tests go on to press and measure what came with it.
// Swift prefers a module's own names to the ones it imports, so every test
// here uses them without saying so.

extension XCUIElement {
    /// Whether the element is there within `timeout` seconds, and stays.
    func waitForExistence(timeout: TimeInterval) -> Bool {
        looks(within: timeout) {
            guard self.exists else { return false }
            RunLoop.current.run(until: Date(timeIntervalSinceNow: aMoment))
            return self.exists
        }
    }

    /// Whether the element is gone within `timeout` seconds.
    func waitForNonExistence(timeout: TimeInterval) -> Bool {
        looks(within: timeout) { !self.exists }
    }
}

extension XCUIElement {
    /// A picture of the element once what came with it has faded in.
    func screenshot() -> XCUIScreenshot {
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.5))
        // The protocol leads to XCTest's own.
        return (self as XCUIScreenshotProviding).screenshot()
    }
}

private let aMoment: TimeInterval = 0.3

/// Whether `condition` holds within `timeout` seconds. The last look begins
/// after them, so a slow look before does not make it a failure.
func looks(within timeout: TimeInterval, _ condition: () -> Bool) -> Bool {
    let end = Date(timeIntervalSinceNow: timeout)
    while true {
        let last = Date() >= end
        if condition() { return true }
        if last { return false }
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.1))
    }
}

/// Fulfilled once `predicate` holds for `object`, and still does a moment later.
final class XCTNSPredicateExpectation: XCTestExpectation, @unchecked Sendable {
    private let predicate: NSPredicate
    private let object: Any?

    init(predicate: NSPredicate, object: Any?) {
        self.predicate = predicate
        self.object = object
        super.init(description: "Expect predicate `\(predicate)` for object \(object.map { "\($0)" } ?? "nil")")
        look(after: 0, heldBefore: false)
    }

    /// Looks again only after a look, because a look can run the run loop too.
    private func look(after seconds: TimeInterval, heldBefore: Bool) {
        let timer = Timer(timeInterval: seconds, repeats: false) { [weak self] _ in
            guard let self else { return }
            let holds = self.predicate.evaluate(with: self.object)
            if holds && heldBefore { self.fulfill() } else { self.look(after: holds ? aMoment : 0.1, heldBefore: holds) }
        }
        RunLoop.main.add(timer, forMode: .common)
    }
}
