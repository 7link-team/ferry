// Compiled only in the disposable host-side XcodeGen project, never in the product.
// https://developer.apple.com/documentation/xcuiautomation/xcuiapplication/init(bundleidentifier:)
import XCTest

final class ClientAcceptanceTests: XCTestCase {
    @MainActor
    func testOfflineRestartAllowsAddressChangeAndReconnect() throws {
        continueAfterFailure = false
        executionTimeAllowance = 180
        let env = ProcessInfo.processInfo.environment
        let app = XCUIApplication(bundleIdentifier: try XCTUnwrap(env["CLIENT_ACCEPTANCE_BUNDLE_ID"]))
        let previousURL = try XCTUnwrap(env["CLIENT_ACCEPTANCE_URL_A"])
        let nextURL = try XCTUnwrap(env["CLIENT_ACCEPTANCE_URL_B"])
        defer { attach(app, "offline-reconnect-final") }
        useLaunchedApp(app)
        let address = app.webViews.textFields["Server address"].firstMatch
        let open = app.webViews.buttons["Open workspace"].firstMatch
        XCTAssertTrue(address.waitForExistence(timeout: 45))
        let error = app.webViews.staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", "Cannot connect to the server.")).firstMatch
        XCTAssertTrue(error.waitForExistence(timeout: 40))
        XCTAssertEqual(normalize(address.value as? String ?? ""), normalize(previousURL))
        replaceAddress(app, address: address, with: nextURL)
        assertKeyboardReachability(app, address: address, open: open)
        attach(app, "offline-address-changed-with-keyboard")
        open.tap()
        waitForFixture(app)
        settings(app)
        XCTAssertEqual(normalize(address.value as? String ?? ""), normalize(nextURL))
    }

    @MainActor
    func testFirstConfigurationKeyboardAndServerChange() throws {
        continueAfterFailure = false
        executionTimeAllowance = 180
        let env = ProcessInfo.processInfo.environment
        let identifier = try XCTUnwrap(env["CLIENT_ACCEPTANCE_BUNDLE_ID"])
        let firstURL = try XCTUnwrap(env["CLIENT_ACCEPTANCE_URL_A"])
        let secondURL = try XCTUnwrap(env["CLIENT_ACCEPTANCE_URL_B"])
        // The simctl smoke check already launched the installed client into fresh settings.
        let app = XCUIApplication(bundleIdentifier: identifier)
        useLaunchedApp(app)
        let address = app.webViews.textFields["Server address"].firstMatch
        let open = app.webViews.buttons["Open workspace"].firstMatch
        XCTAssertTrue(address.waitForExistence(timeout: 30))
        let initial = address.value as? String ?? ""
        XCTAssertTrue(initial.isEmpty || initial == "https://", "Fresh input has a configured server: \(initial)")
        XCTAssertFalse(app.buttons["Start service"].exists)
        address.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 10), "Actual software keyboard must be shown")
        dismissKeyboardIntroduction(app)
        address.typeText(firstURL)
        assertTypedAddress(app, address: address, expected: firstURL)
        assertKeyboardReachability(app, address: address, open: open)
        attach(app, "first-address-keyboard")
        open.tap()
        // A cold WebKit process on the hosted simulator can receive the fixture
        // page before it is ready to run its script or expose its content to XCTest.
        waitForFixture(app, pageTimeout: 60)
        settings(app)
        XCTAssertEqual(normalize(address.value as? String ?? ""), normalize(firstURL))
        replaceAddress(app, address: address, with: secondURL)
        assertKeyboardReachability(app, address: address, open: open)
        attach(app, "changed-address-keyboard")
        open.tap()
        waitForFixture(app)
        attach(app, "final-native-ui")
        let tree = XCTAttachment(string: app.debugDescription)
        tree.name = "final-accessibility-tree"
        tree.lifetime = .keepAlways
        add(tree)
        app.terminate()
    }

    @MainActor
    func testRestoresChangedAddressAfterProcessRestart() throws {
        continueAfterFailure = false
        executionTimeAllowance = 180
        let env = ProcessInfo.processInfo.environment
        let app = XCUIApplication(bundleIdentifier: try XCTUnwrap(env["CLIENT_ACCEPTANCE_BUNDLE_ID"]))
        let secondURL = try XCTUnwrap(env["CLIENT_ACCEPTANCE_URL_B"])
        app.launchArguments = ["-AppleLanguages", "(en)", "-AppleLocale", "en_US"]
        app.launch()
        waitForFixture(app)
        settings(app)
        let address = app.webViews.textFields["Server address"].firstMatch
        XCTAssertEqual(normalize(address.value as? String ?? ""), normalize(secondURL), "User's changed URL did not survive process restart")
        XCTAssertTrue(address.isHittable)
        attach(app, "changed-address-restored")
    }

    private func normalize(_ url: String) -> String {
        url.hasSuffix("/") ? String(url.dropLast()) : url
    }

    @MainActor
    private func useLaunchedApp(_ app: XCUIApplication) {
        // The harness starts Ferry with simctl before each test. XCTest can time
        // out trying to activate it again while it is already in the foreground.
        if !app.wait(for: .runningForeground, timeout: 5) {
            app.activate()
        }
    }

    @MainActor
    private func settings(_ app: XCUIApplication) {
        let link = app.webViews.links["Connection settings"].firstMatch
        XCTAssertTrue(link.waitForExistence(timeout: 30))
        link.tap()
        XCTAssertTrue(app.webViews.textFields["Server address"].firstMatch.waitForExistence(timeout: 30))
    }

    @MainActor
    private func waitForFixture(_ app: XCUIApplication, pageTimeout: TimeInterval = 40) {
        XCTAssertTrue(app.webViews.staticTexts["NATIVE FIXTURE READY"].firstMatch.waitForExistence(timeout: pageTimeout),
                      "The workspace page was not exposed to XCTest within \(pageTimeout) seconds")
        XCTAssertTrue(app.webViews.staticTexts["COOKIE VERIFIED"].firstMatch.waitForExistence(timeout: 15))
    }

    @MainActor
    private func replaceAddress(_ app: XCUIApplication, address: XCUIElement, with value: String) {
        let keyboard = app.keyboards.firstMatch
        let addressText = address.coordinate(withNormalizedOffset: CGVector(dx: 0.33, dy: 0.5))
        XCTAssertTrue(address.isHittable)
        address.tap()
        if !keyboard.waitForExistence(timeout: 5) {
            // The offline screen can report a focused field before the keyboard appears.
            addressText.tap()
        }
        XCTAssertTrue(keyboard.waitForExistence(timeout: 10), "Actual software keyboard must be shown")
        dismissKeyboardIntroduction(app)
        let original = address.value as? String ?? ""
        XCTAssertFalse(original.isEmpty || original == "https://", "Expected an address to replace")
        // The fixture URL fits well before this point, which stays inside the editable area.
        address.coordinate(withNormalizedOffset: CGVector(dx: 0.78, dy: 0.5)).tap()
        let delete = keyboard.keys["delete"].firstMatch
        XCTAssertTrue(delete.isHittable, "The native software keyboard Delete key must be tappable")
        delete.press(forDuration: 3)
        let changed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value != %@", original), object: address)
        let deletion = XCTWaiter.wait(for: [changed], timeout: 5)
        if deletion != .completed {
            attach(app, "address-delete-made-no-progress")
            let tree = XCTAttachment(string: "address=\(address.debugDescription)\nkeyboard=\(keyboard.debugDescription)\n\(app.debugDescription)")
            tree.name = "address-delete-focus-and-selection"
            tree.lifetime = .keepAlways
            add(tree)
        }
        XCTAssertEqual(deletion, .completed, "Holding the native Delete key did not change the server address")
        let remaining = address.value as? String ?? ""
        if !remaining.isEmpty && remaining != "https://" {
            XCTAssertTrue(delete.isHittable, "The native Delete key must remain tappable")
            delete.press(forDuration: 3)
        }
        // A hosted simulator can stop repeating Delete with a short prefix still
        // in the field. Finish with actual key taps and verify each tap makes progress.
        let tail = address.value as? String ?? ""
        for _ in 0..<tail.count {
            let before = address.value as? String ?? ""
            if before.isEmpty || before == "https://" { break }
            XCTAssertTrue(delete.isHittable, "The native Delete key must remain tappable")
            delete.tap()
            let progress = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value != %@", before), object: address)
            XCTAssertEqual(XCTWaiter.wait(for: [progress], timeout: 3), .completed,
                           "Tapping the native Delete key did not change the remaining address")
            let after = address.value as? String ?? ""
            XCTAssertTrue(after == "https://" || (before.hasPrefix(after) && after.count < before.count),
                          "The native Delete key did not shorten the remaining address")
        }
        let cleared = XCTNSPredicateExpectation(
            predicate: NSPredicate(format: "value == %@ OR value == %@", "", "https://"),
            object: address
        )
        XCTAssertEqual(
            XCTWaiter.wait(for: [cleared], timeout: 25),
            .completed,
            "The native Delete key did not clear the server address"
        )
        address.typeText(value)
        assertTypedAddress(app, address: address, expected: value)
    }

    @MainActor
    private func dismissKeyboardIntroduction(_ app: XCUIApplication) {
        let introduction = app.otherElements["UIContinuousPathIntroductionView"].firstMatch
        if introduction.exists {
            let next = introduction.buttons["Continue"].firstMatch
            XCTAssertTrue(next.waitForExistence(timeout: 5))
            next.tap()
            let dismissed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false"), object: introduction)
            XCTAssertEqual(XCTWaiter.wait(for: [dismissed], timeout: 5), .completed)
        }
    }

    @MainActor
    private func assertTypedAddress(_ app: XCUIApplication, address: XCUIElement, expected: String) {
        let committed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", expected), object: address)
        let result = XCTWaiter.wait(for: [committed], timeout: 10)
        if result != .completed {
            attach(app, "address-input-not-committed")
            let actual = address.value as? String ?? ""
            let diagnostics = XCTAttachment(string: "expected=\(expected)\nactual=\(actual)\nexpectedLength=\(expected.count) actualLength=\(actual.count)\nexpectedScalars=\(expected.unicodeScalars.map { $0.value })\nactualScalars=\(actual.unicodeScalars.map { $0.value })\n\(app.debugDescription)")
            diagnostics.name = "full-address-input-diagnostics"
            diagnostics.lifetime = .keepAlways
            add(diagnostics)
        }
        XCTAssertEqual(result, .completed, "Actual keyboard input must commit the exact server address before Open")
    }

    @MainActor
    private func assertKeyboardReachability(_ app: XCUIApplication, address: XCUIElement, open: XCUIElement) {
        let keyboard = app.keyboards.firstMatch
        print("Keyboard reachability: app=\(app.frame) address=\(address.frame) open=\(open.frame) keyboard=\(keyboard.frame)")
        XCTAssertTrue(keyboard.exists)
        XCTAssertTrue(address.isHittable)
        XCTAssertTrue(open.isHittable, "Core action must remain hittable with the software keyboard open")
        XCTAssertGreaterThan(address.frame.width, 0)
        XCTAssertGreaterThan(open.frame.height, 0)
        XCTAssertGreaterThanOrEqual(address.frame.minX, app.frame.minX)
        XCTAssertLessThanOrEqual(address.frame.maxX, app.frame.maxX)
        XCTAssertGreaterThanOrEqual(open.frame.minX, app.frame.minX)
        XCTAssertLessThanOrEqual(open.frame.maxX, app.frame.maxX)
        XCTAssertLessThanOrEqual(address.frame.maxY, keyboard.frame.minY + 1)
        XCTAssertLessThanOrEqual(open.frame.maxY, keyboard.frame.minY + 1, "Open workspace overlaps the keyboard")
    }

    @MainActor
    private func attach(_ app: XCUIApplication, _ name: String) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
