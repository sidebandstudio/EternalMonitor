import XCTest

extension XCUIApplication {
    /// Scrolls up until `element` is on screen. Settings rows load lazily, so
    /// a row further down may not exist at all until it is scrolled near;
    /// a fixed number of swipes breaks whenever a section is added above.
    /// Each step drags a third of the list from just left of its rows, clear
    /// of any switch or segmented control, and holds before lifting so the
    /// list can't fling past a row a busy runner is still slow to report. A
    /// row that exists gets time to become hittable, and one scrolled past is
    /// brought back down.
    /// Returns once the list has stopped moving: a tap while it still
    /// decelerates only stops the scroll, and the element is never pressed.
    /// `cover` lies over the list's lower end, as the camera's bar does.
    @discardableResult
    func swipeUp(toReveal element: XCUIElement, above cover: XCUIElement? = nil, maxSwipes: Int = 12) -> Bool {
        for _ in 0..<maxSwipes {
            let list = collectionViews.allElementsBoundByIndex.last(where: { $0.isHittable })
                ?? scrollViews.allElementsBoundByIndex.last(where: { $0.isHittable }) ?? self
            // While a page slides in, the list of the one before is still
            // there, and gone a moment later.
            guard let shown = try? list.snapshot() else {
                Thread.sleep(forTimeInterval: 0.3)
                continue
            }
            let frame = shown.frame, row = Self.frame(of: element)
            // The list goes on under the title.
            let top = max(frame.minY, navigationBars.allElementsBoundByIndex.last.flatMap(Self.frame(of:))?.maxY ?? 0)
            // The middle of a row that is half off the sheet can count as
            // hittable, and a tap there closes the sheet or presses Done. The
            // panel's lower edge takes no taps.
            let edge: CGFloat = controlPanel.exists ? 32 : 22
            let end = min(frame.maxY, cover.flatMap(Self.frame(of:))?.minY ?? frame.maxY)
            if let row, row.midY - 22 >= top, row.midY + edge <= end, Self.settled(element, timeout: 3) { return true }
            // Not in what scrolls: it stays below the panel's list.
            if let row, row.minY >= frame.maxY, controlPanel.exists, element.isHittable, Self.settled(element, timeout: 3) { return true }
            // It can also go while the row was given its time.
            guard list.exists else { continue }
            let back = row.map { $0.midY - 22 < top } ?? false
            let start = list.coordinate(withNormalizedOffset: .zero)
                .withOffset(CGVector(dx: Self.margin(of: shown), dy: frame.height * (back ? 0.35 : 0.65)))
            start.press(forDuration: 0.05,
                        thenDragTo: start.withOffset(CGVector(dx: 0, dy: frame.height * (back ? 0.3 : -0.3))),
                        withVelocity: .slow, thenHoldForDuration: 0.3)
        }
        return element.exists && Self.settled(element)
    }

    /// Unfolds Advanced in Settings and scrolls to `element` in it. With the
    /// other settings on the PC, what is left isn't folded.
    func openAdvanced(toReveal element: XCUIElement? = nil) -> Bool {
        if let element, buttons["settings.done"].waitForExistence(timeout: 15),
           descendants(matching: .any)["settings.moved"].exists { return swipeUp(toReveal: element) }
        let advanced = buttons["settings.advanced"], first = buttons["settings.targetFPS"]
        // Once, and at most twice more: on a busy simulator a drag that starts
        // beside the row can press it, and Advanced is folded again.
        for _ in 0..<3 {
            guard swipeUp(toReveal: advanced) else { return false }
            // A busy simulator can lose a tap.
            for _ in 0..<3 where !first.exists {
                advanced.tap()
                _ = first.waitForExistence(timeout: 5)
            }
            if swipeUp(toReveal: element ?? first) { return true }
            if first.exists { return false }
        }
        return false
    }

    /// Back to the first page of Settings. On a closed iPhone Duo iOS puts the
    /// button under the camera, outside the bar and without the page's name.
    var backToSettings: XCUIElement { EMHingeAvailable() ? buttons["BackButton"] : navigationBars.buttons["Settings"] }

    /// With Settings open: forgets every paired PC and says yes to the question.
    func forgetPairedPCs() {
        let forget = buttons["settings.forgetPairings"]
        XCTAssertTrue(openAdvanced(toReveal: forget))
        forget.tap()
        let sure = alerts.buttons["Forget"]
        XCTAssertTrue(sure.waitForExistence(timeout: 5))
        sure.tap()
        let forgotten = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "Forgotten"), object: forget)
        XCTAssertEqual(XCTWaiter().wait(for: [forgotten], timeout: 5), .completed)
    }

    /// Taps the button `label` in the menu just opened. Until the menu has
    /// slid in (from the left in Arabic) its items exist with an infinite
    /// frame, and reading `hittable` of one then fails the test at once
    /// ("Activation point invalid"), so a predicate wait on it can't wait.
    /// A snapshot reports the frame without that check: the item is tapped
    /// at its centre once it lies inside the window and holds still for two
    /// polls. Tapped once only: a second tap on a closing menu would land on
    /// the row under it. Over a live stream CI's polls never saw the item
    /// hold still, so it is for screens with nothing streaming.
    func chooseMenuItem(_ label: String, timeout: TimeInterval = 10) -> Bool {
        let item = buttons[label]
        let window = frame
        let deadline = Date().addingTimeInterval(timeout)
        var last: CGRect?
        while Date() < deadline {
            let landed = Self.frame(of: item).flatMap { !$0.isEmpty && window.contains($0) ? $0 : nil }
            if let landed, landed == last {
                // Frames are in screen points; the app's .zero is at window's origin.
                coordinate(withNormalizedOffset: .zero)
                    .withOffset(CGVector(dx: landed.midX - window.minX, dy: landed.midY - window.minY)).tap()
                return true
            }
            last = landed
            Thread.sleep(forTimeInterval: 0.15)
        }
        return false
    }

    /// Where `element` is, or `nil` while it is gone. A row can leave the
    /// list between two reads (in a review run the diagnostics row did, a
    /// second after the list stopped), and reading `frame` of an element
    /// that is gone fails the test; a snapshot reports it instead.
    private static func frame(of element: XCUIElement) -> CGRect? {
        (try? element.snapshot())?.frame
    }

    /// How far in from the left edge of `list` a drag scrolls it without
    /// touching a row. On its side an iPhone has the camera there: the list
    /// reaches under it, but takes no touch beside it.
    private static func margin(of list: XCUIElementSnapshot) -> CGFloat {
        func rows(in view: XCUIElementSnapshot) -> [CGRect] {
            view.children.flatMap { [.button, .switch, .staticText, .cell].contains($0.elementType) ? [$0.frame] : rows(in: $0) }
        }
        let left = rows(in: list).filter { !$0.isEmpty && $0.minX >= list.frame.minX && $0.intersects(list.frame) }.map(\.minX).min()
        return max(6, (left ?? 0) - list.frame.minX - 16)
    }

    /// Whether `element` keeps the same frame across two polls and can be
    /// tapped, within `timeout`. A row that briefly leaves the list is waited
    /// for, not swiped past.
    private static func settled(_ element: XCUIElement, timeout: TimeInterval = 5) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        var last: CGRect?
        while Date() < deadline {
            guard let frame = frame(of: element) else {
                last = nil
                Thread.sleep(forTimeInterval: 0.15)
                continue
            }
            if frame == last && element.isHittable { return true }
            last = frame
            Thread.sleep(forTimeInterval: 0.15)
        }
        return false
    }
}
