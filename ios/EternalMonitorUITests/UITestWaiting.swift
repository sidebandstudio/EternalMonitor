import XCTest

// XCTest looks for the first time after a second and then once a second, so
// time goes by between something coming and the test going on. These look as
// late as XCTest the first time, which gives the app the moment to finish
// moving that the tests count on, and then ten times a second. What has only
// just come gets a moment too and has to be there still: the app may put
// something in its place only to see whether it fits.
// Swift prefers a module's own names to the ones it imports, so every test
// here uses them without saying so.

private let firstLook: TimeInterval = 1
private let nextLook: TimeInterval = 0.1
private let aMoment: TimeInterval = 0.3

extension XCUIElement {
    /// Whether the element is there within `timeout` seconds.
    func waitForExistence(timeout: TimeInterval) -> Bool {
        XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in self.exists }, object: nil)],
                         timeout: timeout) == .completed || exists
    }

    /// Whether the element is gone within `timeout` seconds.
    func waitForNonExistence(timeout: TimeInterval) -> Bool {
        XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in !self.exists }, object: nil)],
                         timeout: timeout) == .completed || !exists
    }
}

extension XCUIElement {
    /// A picture of the element once what has come with it has faded in.
    func screenshot() -> XCUIScreenshot {
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.5))
        // The protocol leads to XCTest's own.
        return (self as XCUIScreenshotProviding).screenshot()
    }
}

/// Fulfilled once `predicate` holds for `object`.
final class XCTNSPredicateExpectation: XCTestExpectation, @unchecked Sendable {
    private let predicate: NSPredicate
    private let object: Any?
    private let over = TestsOver.shared.count

    init(predicate: NSPredicate, object: Any?) {
        self.predicate = predicate
        self.object = object
        super.init(description: "Expect predicate `\(predicate)` for object \(object.map { "\($0)" } ?? "nil")")
        look(after: firstLook, held: true)
    }

    /// `held`: whether this look alone is enough. Looks again only after a
    /// look, because a look can run the run loop too.
    private func look(after seconds: TimeInterval, held: Bool) {
        let timer = Timer(timeInterval: seconds, repeats: false) { [weak self] _ in
            guard let self, self.over == TestsOver.shared.count else { return }
            let holds = self.predicate.evaluate(with: self.object)
            if holds && held { self.fulfill() } else { self.look(after: holds ? aMoment : nextLook, held: holds) }
        }
        RunLoop.main.add(timer, forMode: .common)
    }
}

/// Counts the tests that failed or ended. A failure that stops a test leaves its
/// expectation behind, and that one must not look into the next test, which may
/// be the second try of the same one before it has opened the app.
private final class TestsOver: NSObject, XCTestObservation, @unchecked Sendable {
    static let shared: TestsOver = {
        let shared = TestsOver()
        XCTestObservationCenter.shared.addTestObserver(shared)
        return shared
    }()
    private(set) var count = 0

    func testCase(_ testCase: XCTestCase, didRecord issue: XCTIssue) { count += 1 }
    func testCaseDidFinish(_ testCase: XCTestCase) { count += 1 }
}

/// Whether `condition` holds within `timeout` seconds, seen as soon as it does.
func looks(within timeout: TimeInterval, _ condition: () -> Bool) -> Bool {
    let end = Date(timeIntervalSinceNow: timeout)
    while true {
        // The last look begins after the time is up, so a slow one before is no failure.
        let last = Date() >= end
        if condition() { return true }
        if last { return false }
        RunLoop.current.run(until: Date(timeIntervalSinceNow: nextLook))
    }
}
