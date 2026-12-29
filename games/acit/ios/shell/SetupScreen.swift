// The set-up screen: update 1.20, then the game, then Play, one step open at a time. The words and
// colours are Android's (SetupScreen.kt, Look.kt).

import UIKit
import UniformTypeIdentifiers

/// The launchers' look: night and cream, and amber only for what to do next or how much is done.
@MainActor
enum Look {
    static let night = color(0x081A20), teal = color(0x17454F), shelf = color(0x0F2E36)
    static let cream = color(0xF3EAD7), mist = color(0xA9BDBB), amber = color(0xF2A33C), coral = color(0xFF8F73)

    private static func color(_ rgb: Int) -> UIColor {
        let part = { (shift: Int) in CGFloat(rgb >> shift & 0xFF) / 255 }
        return UIColor(red: part(16), green: part(8), blue: part(0), alpha: 1)
    }

    /// Condensed and heavy, growing with the player's text size.
    static func title(_ size: CGFloat) -> UIFont {
        UIFontMetrics(forTextStyle: .title1).scaledFont(for: .systemFont(ofSize: size, weight: .bold, width: .condensed))
    }

    static func text(_ words: String, _ color: UIColor = cream, font: UIFont = .preferredFont(forTextStyle: .body)) -> UILabel {
        let label = UILabel()
        label.text = words
        label.textColor = color
        label.font = font
        label.numberOfLines = 0
        label.adjustsFontForContentSizeCategory = true
        return label
    }
}

@MainActor
final class SetupScreen: UIViewController, UIDocumentPickerDelegate {
    private enum Kind { case next, plain, quiet }

    private let setup: Setup
    private var program: String?
    /// What Play said was wrong.
    private var problem: String?
    private var help = false
    private let scroll = UIScrollView()
    private let column = UIStackView()
    private var width = NSLayoutConstraint()
    /// The open step's words and bar, which follow the progress.
    private var line: UILabel?
    private var bar: UIProgressView?

    private init(_ setup: Setup) {
        self.setup = setup
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Shows the screen until the player presses Play; returns the program's path.
    static func run(paths: Paths) -> String {
        guard let scene = UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene }).first else {
            fatalError("no window scene for the set-up screen")
        }
        let setup = Setup(paths: paths)
        let screen = SetupScreen(setup)
        let window = UIWindow(windowScene: scene)
        window.rootViewController = screen
        window.windowLevel = .alert
        window.overrideUserInterfaceStyle = .dark
        window.tintColor = Look.amber
        window.makeKeyAndVisible()
        let center = NotificationCenter.default
        let events = [
            center.addObserver(forName: UIScene.didActivateNotification, object: nil, queue: nil) { _ in
                MainActor.assumeIsolated { setup.cameToFront() }
            },
            center.addObserver(forName: UIScene.didEnterBackgroundNotification, object: nil, queue: nil) { _ in
                MainActor.assumeIsolated { setup.wentToBackground() }
            },
        ]
        setup.cameToFront()
        #if targetEnvironment(simulator)
        SetupTest.start(screen)
        #endif
        while screen.program == nil {
            // As SDL's own loop does: a scroll view moves in the tracking mode.
            let moving = screen.scroll.isTracking || screen.scroll.isDecelerating
            _ = RunLoop.main.run(mode: .default, before: moving ? Date(timeIntervalSinceNow: 1.0 / 120) : .distantFuture)
            _ = RunLoop.main.run(mode: .tracking, before: .now)
        }
        events.forEach(center.removeObserver)
        setup.over()
        window.isHidden = true
        return screen.program ?? ""
    }

    override var supportedInterfaceOrientations: UIInterfaceOrientationMask { .landscape }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Look.night
        column.axis = .vertical
        column.spacing = 14
        column.translatesAutoresizingMaskIntoConstraints = false
        scroll.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(column)
        view.addSubview(scroll)
        let safe = view.safeAreaLayoutGuide, content = scroll.contentLayoutGuide, frame = scroll.frameLayoutGuide
        width = column.widthAnchor.constraint(equalToConstant: 0)
        // In the middle of a tall screen; scrolled when it is longer.
        let middle = column.centerYAnchor.constraint(equalTo: content.centerYAnchor)
        let tall = content.heightAnchor.constraint(greaterThanOrEqualTo: frame.heightAnchor)
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: safe.topAnchor), scroll.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            scroll.leadingAnchor.constraint(equalTo: safe.leadingAnchor), scroll.trailingAnchor.constraint(equalTo: safe.trailingAnchor),
            content.widthAnchor.constraint(equalTo: frame.widthAnchor), tall, middle, width,
            column.centerXAnchor.constraint(equalTo: content.centerXAnchor),
            column.topAnchor.constraint(greaterThanOrEqualTo: content.topAnchor, constant: 20),
            content.bottomAnchor.constraint(greaterThanOrEqualTo: column.bottomAnchor, constant: 28),
        ])
        setup.changed = { [weak self] onlyProgress in onlyProgress ? self?.follow() : self?.draw() }
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (screen: SetupScreen, _: UITraitCollection) in
            screen.view.setNeedsLayout()
            screen.draw()
        }
    }

    /// As wide as reads well: more for large text. The buttons are laid out for it, so it is drawn anew.
    override func viewWillLayoutSubviews() {
        super.viewWillLayoutSubviews()
        let most: CGFloat = traitCollection.preferredContentSizeCategory.isAccessibilityCategory ? 900 : 680
        let now = min(most, view.safeAreaLayoutGuide.layoutFrame.width - 48)
        if now <= 0 || now == width.constant { return }
        width.constant = now
        draw()
    }

    // MARK: drawing

    private func draw() {
        column.arrangedSubviews.forEach { $0.removeFromSuperview() }
        (line, bar) = (nil, nil)
        let title = Look.text("Set up", font: Look.title(36))
        title.accessibilityTraits = .header
        column.addArrangedSubview(title)
        var open: UIView?
        if setup.update == .here {
            column.addArrangedSubview(row("Update 1.20", done: true))
            if setup.game == .here {
                column.addArrangedSubview(row("The game", done: true))
                open = panel("Everything is here.") { add in
                    if let problem { add(Look.text(problem, Look.coral)) }
                    add(buttons([("Play", .next, { [weak self] in self?.play() })]))
                }
            } else {
                open = panel("The game", gameStep)
            }
        } else {
            open = panel("Update 1.20", updateStep)
        }
        if let open { column.addArrangedSubview(open) }
        if setup.update != .here { column.addArrangedSubview(row("The game", done: setup.game == .here)) }
        follow()
        UIAccessibility.post(notification: .layoutChanged, argument: open?.subviews.first?.subviews.first)
        #if targetEnvironment(simulator)
        SetupTest.log("update=\(setup.update) job=\(setup.job) game=\(setup.game) copy=\(setup.copy) asking=\(setup.asking) awake=\(UIApplication.shared.isIdleTimerDisabled)")
        #endif
    }

    /// A step that isn't open: done, or still to come.
    private func row(_ name: String, done: Bool) -> UIView {
        let title = Look.text(name, done ? Look.cream : Look.mist, font: Look.title(22))
        let state = Look.text(done ? "✓ Done" : "Next", Look.mist)
        state.setContentHuggingPriority(.required, for: .horizontal)
        let row = UIStackView(arrangedSubviews: [title, state])
        row.isLayoutMarginsRelativeArrangement = true
        row.directionalLayoutMargins = .init(top: 4, leading: 20, bottom: 4, trailing: 20)
        row.isAccessibilityElement = true
        row.accessibilityLabel = name + (done ? ", done" : ", the step after this one")
        return row
    }

    private func panel(_ title: String, _ fill: ((UIView) -> Void) -> Void) -> UIView {
        let name = Look.text(title, font: Look.title(28))
        name.accessibilityTraits = .header
        let stack = UIStackView(arrangedSubviews: [name])
        stack.axis = .vertical
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        let panel = UIView()
        panel.backgroundColor = Look.shelf
        panel.layer.cornerRadius = 22
        panel.layer.cornerCurve = .continuous
        panel.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: panel.topAnchor, constant: 18), stack.bottomAnchor.constraint(equalTo: panel.bottomAnchor, constant: -20),
            stack.leadingAnchor.constraint(equalTo: panel.leadingAnchor, constant: 20), stack.trailingAnchor.constraint(equalTo: panel.trailingAnchor, constant: -20),
        ])
        fill { stack.addArrangedSubview($0) }
        return panel
    }

    /// In a row; one below the other where they don't fit, as with large text.
    private func buttons(_ all: [(String, Kind, () -> Void)]) -> UIView {
        let made = all.map { title, kind, act in
            var config = kind == .quiet ? UIButton.Configuration.plain() : .filled()
            config.cornerStyle = .capsule
            config.baseBackgroundColor = kind == .next ? Look.amber : Look.teal
            config.baseForegroundColor = kind == .next ? Look.night : Look.cream
            config.contentInsets = .init(top: 12, leading: kind == .quiet ? 8 : 22, bottom: 12, trailing: kind == .quiet ? 8 : 22)
            var words = AttributedString(title)
            words.font = UIFont.preferredFont(forTextStyle: .headline)
            config.attributedTitle = words
            config.titleAlignment = .center
            let button = UIButton(configuration: config, primaryAction: UIAction { _ in act() })
            button.accessibilityLabel = title
            return button
        }
        let across = UIStackView(arrangedSubviews: made)
        across.spacing = 12
        let room = width.constant - 40
        // On one line each: a button asked for its smallest size breaks its words.
        let font = UIFont.preferredFont(forTextStyle: .headline)
        let needed = all.map { title, kind, _ in
            ceil((title as NSString).size(withAttributes: [.font: font]).width) + (kind == .quiet ? 16 : 44)
        }.reduce(12 * CGFloat(all.count - 1), +)
        if needed > room {
            across.axis = .vertical
        } else {
            let rest = UIView()
            rest.setContentHuggingPriority(.init(1), for: .horizontal)
            across.addArrangedSubview(rest)
        }
        return across
    }

    private func progress(_ add: (UIView) -> Void) {
        let words = Look.text("")
        words.accessibilityTraits = .updatesFrequently
        let bar = UIProgressView(progressViewStyle: .default)
        bar.progressTintColor = Look.amber
        bar.trackTintColor = Look.teal
        bar.accessibilityLabel = "Progress"
        (line, self.bar) = (words, bar)
        add(words)
        add(bar)
    }

    /// Only how far along it is changed.
    private func follow() {
        guard let line, let bar else { return }
        let (words, part): (String, Double)
        if let talk = setup.talk {
            let (done, total) = talk.state.withLock { ($0.done, $0.total) }
            words = total == 0 ? "Copying the game" : "Copying the game, \(inWords(Int64(done))) of \(inWords(Int64(total)))"
            part = total == 0 ? 0 : Double(done) / Double(total)
        } else {
            (words, part) = (setup.line, setup.part)
        }
        if line.text != words {
            line.text = words
            #if targetEnvironment(simulator)
            SetupTest.log("line: \(words)")
            #endif
        }
        bar.progress = Float(part)
    }

    // MARK: the steps

    private func updateStep(_ add: (UIView) -> Void) {
        func say(_ words: String, _ color: UIColor = Look.mist) { add(Look.text(words, color)) }
        if copying(add) { return }
        if setup.asking {
            say("Use this connection? The update is a download of 14.6 MB, and this connection may cost money, as mobile data does.", Look.cream)
            add(buttons([("Download now", .next, { [setup] in setup.getUpdate(anyNetwork: true) }), ("Not now", .plain, { [setup] in setup.notNow() })]))
            return
        }
        var go = setup.updateBegun ? "Carry on" : "Get the update"
        switch setup.job {
        case .going:
            progress(add)
            say("If you leave Aphelion, it carries on when you come back.")
            add(buttons([("Stop", .plain, { [setup] in setup.stopUpdate() })]))
            return
        case .waiting(let until):
            say("GitHub, where RPCS3's public source code is, asked for a pause. Aphelion carries on by itself \(soon(until)), while it is open.", Look.cream)
            add(buttons([("Stop", .plain, { [setup] in setup.stopUpdate() })]))
            return
        case .stopped:
            say("Stopped. What was downloaded is kept.", Look.cream)
            go = "Carry on"
        case .failed(let said):
            say(said, Look.coral)
            if !setup.updateBegun { go = "Try again" }
        case .byHand(let said):
            say(said, Look.coral)
            go = "Try again"
        case .off, .done:
            if case .wrong(let said) = setup.update { say(said, Look.coral) }
            say("Aphelion plays version 1.20. It downloads the update from Sony's servers, 14.6 MB, and gets it ready here.")
        }
        problems(say)
        if help {
            say("It is the same file a PS3 gets, opened on this device. The keys for that aren't in the app: it reads them from the public source code of RPCS3, the PS3 emulator, on GitHub, and doesn't keep them. Nothing about you is sent.")
            say("If you have the update already, as Sony sends it (a .pkg file of 14.6 MB), choose that: then nothing is downloaded but the keys. The folder it installs into, BCUS98124, or a .zip of it works too.")
            add(buttons([("Choose file", .plain, { [weak self] in self?.choose(folder: false) }), ("Choose folder", .plain, { [weak self] in self?.choose(folder: true) })]))
        }
        add(buttons([(go, .next, { [setup] in setup.getUpdate() }), helpButton("How does this work?")]))
    }

    private func gameStep(_ add: (UIView) -> Void) {
        func say(_ words: String, _ color: UIColor = Look.mist) { add(Look.text(words, color)) }
        if copying(add) { return }
        let file: (Kind) -> (String, Kind, () -> Void) = { [weak self] kind in ("Choose file", kind, { [weak self] in self?.choose(folder: false) }) }
        let folder: (String, Kind, () -> Void) = ("Choose folder", .plain, { [weak self] in self?.choose(folder: true) })
        if case .stopped(let done, let total, let why) = setup.copy {
            if let why { say(why, Look.coral) }
            say((why == nil ? "Stopped. " : "") + "\(inWords(Int64(done))) of \(inWords(Int64(total))) is copied and kept.", Look.cream)
            add(buttons([("Carry on", .next, { [setup] in setup.carryOnWithCopy() }), file(.plain), folder]))
            return
        }
        if case .wrong(let said) = setup.game { say(said, Look.coral) }
        problems(say)
        say("Your own copy of the USA disc: a disc image (.iso), a .zip of the disc, or a folder you dumped. If the .iso has a key (.dkey, or the small .zip it came in), choose both together.")
        let free = Setup.free(at: setup.paths.documents), short = Setup.gameNeeds - free
        say("Copying it in needs about 25 GB, and \(inWords(free)) is free on this device." + (short > 0 ? " Free \(inWords(short)) more." : ""), short > 0 ? Look.coral : Look.mist)
        if help {
            say("Aphelion plays the USA disc of A Crack in Time (BCUS98124). Copy it from your own disc on a computer or a PS3, then choose it from a USB drive, or put it on this device first.")
            say("To save space, put the disc's PS3_GAME folder straight into Aphelion's own folder, in the Files app or in Finder on a Mac. Then it isn't copied a second time.")
            say("Aphelion comes with none of the game's files.")
        }
        add(buttons([file(.next), folder, helpButton("How do I get this?")]))
    }

    private func helpButton(_ title: String) -> (String, Kind, () -> Void) {
        (help ? "Less" : title, .quiet, { [weak self] in
            self?.help.toggle()
            self?.draw()
        })
    }

    /// What was wrong with the last pick.
    private func problems(_ say: (String, UIColor) -> Void) {
        switch setup.copy {
        case .wrong(let said), .stopped(_, _, .some(let said)): say(said, Look.coral)
        default: break
        }
    }

    /// The copy at work, or waiting for its key, for either step: the update's files can be picked too.
    private func copying(_ add: (UIView) -> Void) -> Bool {
        switch setup.copy {
        case .looking:
            let wheel = UIActivityIndicatorView(style: .medium)
            wheel.color = Look.amber
            wheel.startAnimating()
            let row = UIStackView(arrangedSubviews: [wheel, Look.text("Looking at what you chose")])
            row.spacing = 12
            wheel.setContentHuggingPriority(.required, for: .horizontal)
            add(row)
        case .copying:
            progress(add)
            add(Look.text("This takes a while. Keep Aphelion open: the screen stays on, and the copy rests while you are in another app.", Look.mist))
            add(buttons([("Stop", .plain, { [setup] in setup.stopCopy() })]))
        case .needsKey(let said):
            add(Look.text(said))
            add(buttons([("Choose the key", .next, { [weak self] in self?.choose(folder: false, key: true) }), ("Choose another copy", .plain, { [setup] in setup.forgetPick() })]))
        default: return false
        }
        return true
    }

    // MARK: what the buttons do

    private func play() {
        switch setup.paths.prepare() {
        case .success(let path): program = path
        case .failure(let e):
            problem = e.message
            setup.check()
            draw()
        }
    }

    private func choose(folder: Bool, key: Bool = false) {
        setup.addingKey = key
        // In place: a copy made by the picker would take the game's room twice.
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: folder ? [.folder] : [.data], asCopy: false)
        picker.allowsMultipleSelection = !folder
        picker.delegate = self
        present(picker, animated: true)
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        help = false
        setup.bring(urls)
    }
}

/// "at 21:04", "tomorrow at 9:12": within a day from now.
private func soon(_ date: Date) -> String {
    (Calendar.current.isDateInToday(date) ? "at " : "tomorrow at ") + date.formatted(date: .omitted, time: .shortened)
}

#if targetEnvironment(simulator)
import os

/// For checks in the Simulator, which has no way to tap: with APH_SETUP_TEST=FILE in the app's
/// environment, the lines written to FILE press buttons and pick files. Not in a device's app.
enum SetupTest {
    static let connection = OSAllocatedUnfairLock<Int32?>(initialState: nil)
    static let free = OSAllocatedUnfairLock<Int64?>(initialState: nil)
    private static let pause = OSAllocatedUnfairLock<UInt32>(initialState: 0)
    private static let file = ProcessInfo.processInfo.environment["APH_SETUP_TEST"]

    static func slowDown() {
        let time = pause.withLock { $0 }
        if time > 0 { usleep(time) }
    }

    /// While there is pretended to be no connection, none lasts: what is open is broken off.
    private static func stayCut() {
        while connection.withLock({ $0 }) == 0 {
            for socket in Int32(3)..<1024 {
                var peer = sockaddr_in6()
                var size = socklen_t(MemoryLayout<sockaddr_in6>.size)
                let known = withUnsafeMutablePointer(to: &peer) {
                    $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getpeername(socket, $0, &size) }
                }
                if known == 0, [AF_INET, AF_INET6].contains(Int32(peer.sin6_family)) { shutdown(socket, SHUT_RDWR) }
            }
            usleep(2_000)
        }
    }

    static func log(_ words: String) {
        if file != nil { FileHandle.standardError.write(Data("[setup] \(words)\n".utf8)) }
    }

    @MainActor
    static func start(_ screen: SetupScreen) {
        guard let file else { return }
        DispatchQueue.main.async { log("the main queue runs") }
        Task { @MainActor in log("main actor tasks run") }
        let timer = Timer(timeInterval: 0.2, repeats: true) { _ in
            guard let lines = try? String(contentsOfFile: file, encoding: .utf8) else { return }
            try? FileManager.default.removeItem(atPath: file)
            MainActor.assumeIsolated { lines.split(separator: "\n").forEach { run(String($0), screen) } }
        }
        RunLoop.main.add(timer, forMode: .common)
    }

    @MainActor
    private static func run(_ line: String, _ screen: SetupScreen) {
        let parts = line.split(separator: " ", maxSplits: 1).map(String.init)
        let rest = parts.count > 1 ? parts[1] : ""
        switch parts.first {
        case "tap":
            let button = buttons(in: screen.view).first { $0.accessibilityLabel == rest }
            log(button == nil ? "no button \(rest)" : "tap \(rest)")
            button?.sendActions(for: .primaryActionTriggered)
        case "pick":
            let urls = rest.split(separator: "|").map { URL(fileURLWithPath: String($0)) }
            screen.documentPicker(UIDocumentPickerViewController(forOpeningContentTypes: [.data]), didPickDocumentsAt: urls)
        case "connection":
            connection.withLock { $0 = Int32(rest) }
            if rest == "0" { Thread.detachNewThread(stayCut) }
        case "free": free.withLock { $0 = Int64(rest) }
        case "slow": pause.withLock { $0 = UInt32(rest) ?? 0 }
        case "close": screen.dismiss(animated: false)
        case "read": log("reads: " + spoken(in: screen.view).joined(separator: " | "))
        case "scroll":
            let views = screen.view.subviews.compactMap { $0 as? UIScrollView }
            views.forEach { $0.contentOffset.y = max(0, $0.contentSize.height - $0.bounds.height) }
        default: log("unknown: \(line)")
        }
    }

    @MainActor
    private static func buttons(in view: UIView) -> [UIButton] {
        view.subviews.flatMap { ($0 as? UIButton).map { [$0] } ?? buttons(in: $0) }
    }

    /// What VoiceOver reads, in order.
    @MainActor
    private static func spoken(in view: UIView) -> [String] {
        view.subviews.flatMap { v -> [String] in
            if v.isAccessibilityElement || v is UIButton {
                return [(v.accessibilityLabel ?? "?") + (v.accessibilityValue.map { " = \($0)" } ?? "")]
            }
            return spoken(in: v)
        }
    }
}
#endif
