import XCTest
@testable import EternalMonitor

final class PairingCodeTests: XCTestCase {
    func testOnlyAPrivateCodeCarriesOtherLocalAddresses() throws {
        let hex = String(repeating: "01", count: 16)
        let code = "eternaldisplay://192.168.1.5:9900?t=\(hex)&v=3&h=\(hex)&n=\(hex)&s=\(hex)\(hex)&hv=0.4.1"
        let extra = "&alt=10.0.0.4,10.0.0.4,203.0.113.1,10.0.0.6"
        XCTAssertEqual(try PairingCode.parse(code + extra, privately: true).get().alternatives, ["10.0.0.4"])
        XCTAssertTrue(try PairingCode.parse(code + extra, privately: false).get().alternatives.isEmpty)
        XCTAssertTrue(try PairingCode.parse("eternaldisplay://pc:9876?t=\(hex)" + extra).get().alternatives.isEmpty)
    }

    private func expectSuccess(
        _ value: String, host: String, port: UInt16,
        file: StaticString = #filePath, line: UInt = #line
    ) {
        switch PairingCode.parse(value) {
        case .success(let parsed):
            XCTAssertEqual(parsed.host, host, file: file, line: line)
            XCTAssertEqual(parsed.port, port, file: file, line: line)
        case .failure(let error):
            XCTFail("\(value) failed: \(error)", file: file, line: line)
        }
    }

    func testParsesIPv4() {
        expectSuccess("eternaldisplay://192.168.1.20:9876", host: "192.168.1.20", port: 9876)
    }

    func testParsesBracketedIPv6() {
        expectSuccess("eternaldisplay://[fe80::1]:9876", host: "fe80::1", port: 9876)
    }

    func testParsesHostname() {
        expectSuccess("eternaldisplay://ali-pc.local:9876", host: "ali-pc.local", port: 9876)
    }

    func testToleratesTrailingSlashAndWhitespace() {
        expectSuccess("  eternaldisplay://10.0.0.5:1234/  ", host: "10.0.0.5", port: 1234)
    }

    func testSchemeIsCaseInsensitive() {
        expectSuccess("EternalDisplay://10.0.0.5:9876", host: "10.0.0.5", port: 9876)
    }

    private func expectFailure(
        _ value: String, _ expected: PairingCode.ParseError,
        file: StaticString = #filePath, line: UInt = #line
    ) {
        switch PairingCode.parse(value) {
        case .success(let parsed):
            XCTFail("\(value) unexpectedly parsed as \(parsed)", file: file, line: line)
        case .failure(let error):
            XCTAssertEqual(error, expected, file: file, line: line)
        }
    }

    func testRejectsWrongScheme() {
        expectFailure("https://10.0.0.5:9876", .wrongScheme)
        expectFailure("not a url at all", .wrongScheme)
        expectFailure("https://apps.apple.com/app/id6774838098", .thisApp)
        expectFailure("https://testflight.apple.com/join/ppc9QfXc", .thisApp)
    }

    func testRejectsMissingPort() {
        expectFailure("eternaldisplay://10.0.0.5", .missingOrInvalidPort)
    }

    func testRejectsPortZero() {
        expectFailure("eternaldisplay://10.0.0.5:0", .missingOrInvalidPort)
    }

    func testAlternateAddressesPreserveTheOriginalPairingFields() throws {
        let hex = String(repeating: "01", count: 16)
        let addresses = ["192.168.252.251", "192.168.250.249", "192.168.248.247"]
        let host = "192.168.254.253"
        let invite = "v=3&h=\(hex)&n=\(hex)&s=\(hex)\(hex)&hv=0.4.1"
        for legacy in ["", "t=\(hex)"] {
            for scan in ["", invite] {
                let query = [legacy, scan].filter { !$0.isEmpty }.joined(separator: "&")
                let base = "eternaldisplay://\(host):65535?" + query
                let code = base + (query.isEmpty ? "" : "&") + "alt=" + addresses.joined(separator: ",")
                for enabled in [false, true] {
                    let original = try PairingCode.parse(base, privately: enabled).get()
                    let parsed = try PairingCode.parse(code, privately: enabled).get()
                    XCTAssertEqual(parsed.host, host)
                    XCTAssertEqual(parsed.port, 65535)
                    XCTAssertEqual(parsed.token, original.token)
                    XCTAssertEqual(parsed.scan?.hostId, original.scan?.hostId)
                    XCTAssertEqual(parsed.alternatives, enabled && !scan.isEmpty ? addresses : [])
                    if !enabled || scan.isEmpty {
                        XCTAssertEqual(parsed.token, legacy.isEmpty ? nil : Data(repeating: 1, count: 16))
                    }
                }
            }
        }
    }
}
