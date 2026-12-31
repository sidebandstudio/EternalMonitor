import XCTest
@testable import EternalMonitor

/// XCTest makes one before the first test. The PC in most tests has no private
/// connection, so they start without one; a test that wants it says so.
@objc(TestDefaults)
final class TestDefaults: NSObject, XCTestObservation {
    override init() {
        super.init()
        UserDefaults.standard.register(defaults: ["privateConnection": false])
        XCTestObservationCenter.shared.addTestObserver(self)
    }

    /// The UI tests can come next, in the same app. A PC that a test here saved
    /// would show them the page for someone who comes back.
    func testBundleDidFinish(_ testBundle: Bundle) {
        guard let app = Bundle.main.bundleIdentifier else { return }
        UserDefaults.standard.removePersistentDomain(forName: app)
        UserDefaults.standard.synchronize()
    }
}

final class SwitchedOnTests: XCTestCase {
    /// What an app without any saved setting does.
    func testThePrivateConnectionAndTheCameraAreOnFromTheStart() {
        let defaults = UserDefaults.standard
        let registered = defaults.volatileDomain(forName: UserDefaults.registrationDomain)
        let saved = defaults.object(forKey: "privateConnection")
        addTeardownBlock {
            defaults.setVolatileDomain(registered, forName: UserDefaults.registrationDomain)
            defaults.set(saved, forKey: "privateConnection")
        }
        XCTAssertFalse(PrivateConnection.isOn, "as the other tests expect it")
        defaults.removeObject(forKey: "privateConnection")
        defaults.setVolatileDomain(registered.filter { $0.key != "privateConnection" }, forName: UserDefaults.registrationDomain)
        XCTAssertTrue(PrivateConnection.isOn)
        XCTAssertTrue(CameraModel.isOffered)
    }
}
