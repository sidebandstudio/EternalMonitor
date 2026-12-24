import XCTest
@testable import EternalMonitor

/// XCTest makes one before the first test. The PC in most tests has no private
/// connection, so they start without one; a test that wants it says so.
@objc(TestDefaults)
final class TestDefaults: NSObject {
    override init() {
        super.init()
        UserDefaults.standard.register(defaults: ["privateConnection": false])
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
