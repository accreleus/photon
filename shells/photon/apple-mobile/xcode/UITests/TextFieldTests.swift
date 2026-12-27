import XCTest

/// Sign-in's two fields, typed into as a person does. A secure field holds what is typed and keeps
/// no native text: the test checks what it exposes to the system. Run by
/// `scripts/check/check-photon-ios-text-fields.sh`; needs a debug build (`--seed`). Nothing is stored
/// and nothing leaves the process.
final class TextFieldTests: XCTestCase {
    /// Made up; nothing uses them. Lower case letters, which every keyboard shows first.
    private let ordinary = "cobalt"
    private let secure = ["zebra", "quartz"]
    /// What the native text input is called while the password field has focus.
    private let secureField = "Password, secure text field"

    private let app = XCUIApplication()

    override func setUp() {
        continueAfterFailure = false
        app.launchArguments = ["--seed", "sign-in"]
        app.launch()
    }

    func testASecureFieldKeepsNoNativeText() throws {
        XCTAssertTrue(app.wait(for: .runningForeground, timeout: 20), "the app is running")
        // The form is centred: the e-mail field is a little under the middle, and the password field
        // is the next one down. Above the e-mail field there is only text.
        let middle = app.frame.height / 2
        let email = try XCTUnwrap(find("Email", from: middle - 40, to: middle + 60), "e-mail field")
        let password = try XCTUnwrap(
            find(secureField, from: email + 50, to: email + 110), "password field")

        // The control: what an ordinary field holds is found.
        XCTAssertTrue(focus("Email", at: email), "the e-mail field has focus")
        type(ordinary)
        XCTAssertTrue(
            wait { try self.isExposed([self.ordinary]) }, "an ordinary field's text is found")
        XCTAssertEqual(value(of: "Email"), ordinary, "it is the native text input's value")

        var typed = ""
        for part in secure {
            XCTAssertTrue(focus(secureField, at: password), "the password field has focus")
            type(part)
            typed += part
            XCTAssertEqual(value(of: secureField), "", "a secure field's input has no value")
            try assertNotExposed(typed)
            XCTAssertTrue(leaveField(), "no field has focus")
            // One mark for each character: the field has all of them, and no other.
            let count = typed.count
            XCTAssertTrue(
                wait { try self.marks(at: password) == count }, "the field draws \(count) characters")
            try assertNotExposed(typed)
        }

        XCTAssertTrue(focus("Email", at: email), "the e-mail field has focus again")
        try assertNotExposed(typed)
        XCTAssertFalse(try isExposed([ordinary]), "a field starts with an empty native text")
    }

    /// The software keyboard's Return is a key: it sends the form, and no field keeps a line break.
    func testReturnSendsTheForm() throws {
        XCTAssertTrue(app.wait(for: .runningForeground, timeout: 20), "the app is running")
        let middle = app.frame.height / 2
        let email = try XCTUnwrap(find("Email", from: middle - 40, to: middle + 60), "e-mail field")
        let password = try XCTUnwrap(
            find(secureField, from: email + 50, to: email + 110), "password field")
        XCTAssertTrue(focus("Email", at: email), "the e-mail field has focus")
        type(ordinary)
        XCTAssertTrue(focus(secureField, at: password), "the password field has focus")
        type(secure[0])
        let keyboard = app.keyboards.firstMatch
        keyboard.buttons.matching(NSPredicate(format: "label ==[c] 'return'")).firstMatch.tap()
        XCTAssertTrue(wait { !keyboard.exists }, "the keyboard goes with the form")
        // Behind sign-in only: the palette and its field.
        let palette = app.textViews["Search games and pages"].firstMatch
        XCTAssertTrue(
            wait {
                if palette.exists { return true }
                self.app.typeKey("k", modifierFlags: .command)
                return palette.waitForExistence(timeout: 2)
            }, "the form has been sent, and the app is signed in")
    }

    // MARK: Focus

    /// GPUI's fields are not elements yet, so they are found by place: tap down the middle of the
    /// screen from `top` to `bottom` until the field named `label` has focus. Where that was.
    private func find(_ label: String, from top: CGFloat, to bottom: CGFloat) -> CGFloat? {
        for y in stride(from: top, through: bottom, by: 10) {
            guard leaveField() else { return nil }
            tap(at: y)
            // The field's top edge is within the last step.
            if hasFocus(label, timeout: 1.5) { return y + 12 }
        }
        return nil
    }

    private func focus(_ label: String, at y: CGFloat) -> Bool {
        for _ in 0..<3 {
            guard leaveField() else { return false }
            tap(at: y)
            if hasFocus(label, timeout: 5) { return true }
        }
        return false
    }

    /// The native text input has the focused field's name.
    private func hasFocus(_ label: String, timeout: TimeInterval) -> Bool {
        let input = app.descendants(matching: .any)
            .matching(NSPredicate(format: "label == %@", label)).firstMatch
        let has = wait(timeout) { self.app.keyboards.firstMatch.exists && input.exists }
        if has { dismissTip() }
        return has
    }

    /// Tap beside the form, which takes focus from a field, and wait for the keyboard to go: the form
    /// is then back in its place.
    private func leaveField() -> Bool {
        let keyboard = app.keyboards.firstMatch
        for _ in 0..<5 where keyboard.exists {
            tap(at: app.frame.height * 0.1)
            _ = wait(3) { !keyboard.exists }
        }
        return !keyboard.exists
    }

    private func tap(at y: CGFloat) {
        app.coordinate(withNormalizedOffset: .zero)
            .withOffset(CGVector(dx: app.frame.width / 2, dy: y)).tap()
    }

    /// A new simulator's keyboard first explains itself, over its keys.
    private func dismissTip() {
        let proceed = app.buttons["Continue"]
        if proceed.exists { proceed.tap() }
    }

    /// On the software keyboard's keys. `typeText` may arrive as a hardware keyboard's, which does
    /// not go through the native text input.
    private func type(_ text: String) {
        for character in text {
            let key = app.keyboards.keys.matching(
                NSPredicate(format: "label ==[c] %@", String(character))
            ).firstMatch
            XCTAssertTrue(key.waitForExistence(timeout: 5), "the keyboard has a letter's key")
            key.tap()
        }
    }

    private func wait(_ timeout: TimeInterval = 10, _ condition: () throws -> Bool) -> Bool {
        let deadline = Date(timeIntervalSinceNow: timeout)
        repeat {
            if (try? condition()) == true { return true }
            RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.1))
        } while Date() < deadline
        return false
    }

    // MARK: What the system is given

    private func assertNotExposed(_ typed: String, line: UInt = #line) throws {
        XCTAssertFalse(
            try isExposed([typed] + secure.filter(typed.contains)), "a secure field's guarantee",
            line: line)
    }

    /// The native text input's value, named `label`: nothing and an empty one are the same here.
    private func value(of label: String) -> String {
        app.textViews[label].firstMatch.value as? String ?? ""
    }

    /// Whether the app or its keyboard gives the system one of `texts`. Single keys are not looked at.
    private func isExposed(_ texts: [String]) throws -> Bool {
        var elements: [XCUIElementSnapshot] = [try app.snapshot()]
        while let element = elements.popLast() {
            elements += element.children
            if element.elementType == .key { continue }
            let given = [
                element.value as? String, element.label, element.title, element.placeholderValue,
            ].compactMap { $0?.lowercased() }
            if texts.contains(where: { text in given.contains { $0.contains(text) } }) {
                return true
            }
        }
        return false
    }

    // MARK: Drawing

    /// How many separate marks there are, left to right, across the text of the field at `y`: what
    /// stands out from the field's own colour as text does, and its border and placeholder do not.
    private func marks(at y: CGFloat) throws -> Int {
        let image = try XCTUnwrap(app.screenshot().image.cgImage)
        let scale = CGFloat(image.width) / app.frame.width
        let band = CGRect(
            x: 0, y: (y - 6) * scale, width: CGFloat(image.width), height: 24 * scale
        ).integral
        return try XCTUnwrap(image.cropping(to: band).flatMap(Band.init)).marks
    }
}

/// A band of the screen, as grey levels.
struct Band {
    private let width: Int
    private let height: Int
    private var grey: [UInt8]

    init?(_ image: CGImage) {
        width = image.width
        height = image.height
        grey = [UInt8](repeating: 0, count: width * height)
        let (width, height) = (width, height)
        let drawn = grey.withUnsafeMutableBytes { bytes -> Bool in
            guard
                let context = CGContext(
                    data: bytes.baseAddress, width: width, height: height, bitsPerComponent: 8,
                    bytesPerRow: width, space: CGColorSpaceCreateDeviceGray(),
                    bitmapInfo: CGImageAlphaInfo.none.rawValue)
            else { return false }
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        guard drawn else { return nil }
    }

    /// Against the field's colour, the middle one of all levels: light or dark, text is far from it.
    var marks: Int {
        let field = Int(grey.sorted()[grey.count / 2])
        var count = 0
        var inMark = false
        for x in 0..<width {
            let marked = (0..<height).contains { y in abs(Int(grey[y * width + x]) - field) > 140 }
            if marked && !inMark { count += 1 }
            inMark = marked
        }
        return count
    }
}
