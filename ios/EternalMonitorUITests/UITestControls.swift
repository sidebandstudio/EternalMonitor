import XCTest

/// Every iPad takes an Apple Pencil, and of the iPhones only the Duo.
var deviceTakesPencil: Bool { MainActor.assumeIsolated { UIDevice.current.userInterfaceIdiom == .pad } || EMHingeAvailable() }

extension XCUIApplication {
    /// The bar at the top edge that opens the panel. It shows exactly while
    /// there is a session and the panel is closed.
    var controlsHandle: XCUIElement { buttons["display.handle"] }
    var controlPanel: XCUIElement { scrollViews["display.panel"] }

    /// Opens the panel, unless it is open.
    func openControls(file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(triedOpeningControls(), "The handle did not open the panel", file: file, line: line)
    }

    /// `openControls` without the failure: whether the panel is open.
    func triedOpeningControls() -> Bool {
        for _ in 0..<3 where !controlPanel.exists {
            guard Self.appears(controlsHandle, within: 15), touch(controlsHandle) else { continue }
            if Self.appears(controlPanel, within: 5) { return true }
        }
        return controlPanel.exists
    }

    /// Taps beside the panel, which closes it.
    func closeControls(file: StaticString = #filePath, line: UInt = #line) {
        if controlPanel.exists {
            // On an iPhone it can reach down to there, but not to the sides.
            let below = controlPanel.frame.maxY < frame.height * 0.96
            coordinate(withNormalizedOffset: below ? CGVector(dx: 0.5, dy: 0.97) : CGVector(dx: 0.01, dy: 0.5)).tap()
        }
        XCTAssertTrue(controlPanel.waitForNonExistence(timeout: 5), "A tap beside it did not close the panel", file: file, line: line)
    }

    /// Taps `identifier` in the panel, opened first if it isn't, until
    /// `result` appears.
    func tapControl(_ identifier: String, until result: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(triedControl(identifier, until: result), "\(identifier) did not open \(result)", file: file, line: line)
    }

    /// `tapControl` without the failure: whether `result` appeared.
    func triedControl(_ identifier: String, until result: XCUIElement) -> Bool {
        for _ in 0..<3 where !result.exists {
            guard triedOpeningControls() else { continue }
            let button = buttons[identifier]
            // A small iPhone shows it only after some scrolling.
            if let row = try? button.snapshot().frame, row.midY + 32 > controlPanel.frame.maxY { _ = swipeUp(toReveal: button) }
            guard touch(button) else { continue }
            if Self.appears(result, within: 5) { return true }
        }
        return result.exists
    }

    /// Touches `element` where a snapshot found it. False if it was gone: an
    /// element tap would fail the test outright.
    @discardableResult
    func touch(_ element: XCUIElement) -> Bool {
        guard let frame = try? element.snapshot().frame, !frame.isEmpty else { return false }
        coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: frame.midX, dy: frame.midY)).tap()
        return true
    }

    /// How often the signal was lost, from an app launched with
    /// `-uiTestProbe YES` (debug builds). A starved runner can miss one while
    /// it lasts.
    var signalLosses: Int { probe("signalLosses") ?? 0 }

    /// How often a stream started, and how often a lost one was given up,
    /// from the same probe.
    var connects: Int? { probe("connects") }
    var reconnects: Int? { probe("reconnects") }

    /// How often something was typed or touched for the PC, from the same
    /// probe.
    var inputs: Int? { probe("inputs") }

    /// Types on the hardware keyboard. The iPhone Duo's simulator passes on
    /// none of its keys, so there the text goes in as from the screen.
    func typeKeys(_ keys: String, into field: XCUIElement) {
        if EMHingeAvailable() { return field.typeText(keys) }
        for key in keys { typeKey(String(key), modifierFlags: []) }
    }

    /// How often the graphics tablet was pressed, from the same probe.
    var tabletPresses: Int? { probe("tabletPresses") }

    private func probe(_ name: String) -> Int? {
        let value = (try? descendants(matching: .any)["debug.probe"].firstMatch.snapshot())?.value as? String ?? ""
        return value.split(separator: " ").first { $0.hasPrefix(name + "=") }.flatMap { Int($0.dropFirst(name.count + 1)) }
    }

    private static func appears(_ element: XCUIElement, within timeout: TimeInterval) -> Bool {
        let expectation = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == true"), object: element)
        return XCTWaiter().wait(for: [expectation], timeout: timeout) == .completed
    }
}

extension UIImage {
    /// How much green is at `point`, up to 255. Portrait only.
    func green(at point: CGPoint) -> Int {
        guard let cgImage else { return -1 }
        let scale = CGFloat(cgImage.width) / size.width
        var pixel = [UInt8](repeating: 0, count: 4)
        let drawn = pixel.withUnsafeMutableBytes { bytes -> Bool in
            guard let context = CGContext(data: bytes.baseAddress, width: 1, height: 1, bitsPerComponent: 8,
                                          bytesPerRow: 4, space: CGColorSpaceCreateDeviceRGB(),
                                          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return false }
            // Shift the image so the sampled pixel lands on the context's
            // only pixel (Core Graphics counts rows from the bottom).
            context.draw(cgImage, in: CGRect(x: -(point.x * scale).rounded(.down),
                                             y: -(CGFloat(cgImage.height) - 1 - (point.y * scale).rounded(.down)),
                                             width: CGFloat(cgImage.width), height: CGFloat(cgImage.height)))
            return true
        }
        return drawn ? Int(pixel[1]) : -1
    }
}
