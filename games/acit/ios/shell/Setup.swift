// Set up: what is still missing, the update's job and the copy of the game. SetupScreen.swift shows it.
//
// SDL calls the game's entry from the main run loop, and set-up keeps that loop turning from inside
// the call (SetupScreen.run). Work for the main thread goes through `onMain`, which the loop runs
// wherever it is turned from; the main queue would wait if the entry ever came from a block of it.

import Network
import UIKit
import os

func onMain(_ work: @escaping @MainActor @Sendable () -> Void) {
    RunLoop.main.perform(inModes: [.common]) { MainActor.assumeIsolated(work) }
    CFRunLoopWakeUp(CFRunLoopGetMain())
}

/// Calls a C function with paths as C strings.
func withCStrings<T>(_ strings: [String], _ body: ([UnsafePointer<CChar>?]) -> T) -> T {
    let copies = strings.map { strdup($0) }
    defer { copies.forEach { free($0) } }
    return body(copies.map { UnsafePointer($0) })
}

/// The connection, watched from the app's start: the update's job asks from its own threads.
final class Connection: Sendable {
    static let shared = Connection()
    private let monitor = NWPathMonitor()
    private let now = OSAllocatedUnfairLock<Int32?>(initialState: nil)
    private let first = DispatchSemaphore(value: 0)

    func watch() {
        monitor.pathUpdateHandler = { [now, first] path in
            let kind = path.status != .satisfied ? APH_NETWORK_NONE
                : path.isExpensive || path.isConstrained ? APH_NETWORK_COSTLY : APH_NETWORK_FREE
            let was = now.withLock { old in
                defer { old = Int32(kind) }
                return old
            }
            if was == nil { first.signal() }
        }
        monitor.start(queue: DispatchQueue(label: "connection"))
    }

    /// Waits a moment for the first answer, which comes within milliseconds.
    func ready() {
        if now.withLock({ $0 }) == nil { _ = first.wait(timeout: .now() + 1) }
    }

    var kind: Int32 {
        #if targetEnvironment(simulator)
        if let pretend = SetupTest.connection.withLock({ $0 }) { return pretend }
        #endif
        return now.withLock { $0 } ?? Int32(APH_NETWORK_NONE)
    }
}

/// What one call to the Rust side hears and answers, from the thread it runs on.
final class Talk: Sendable {
    struct State {
        var said = ""
        var done: UInt64 = 0
        var total: UInt64 = 0
        var stop = false
        var told = false
    }
    let state = OSAllocatedUnfairLock(initialState: State())
    /// Called on the main thread when there is progress, never more than one behind.
    let moved: @MainActor @Sendable () -> Void

    init(moved: @escaping @MainActor @Sendable () -> Void = {}) { self.moved = moved }

    var said: String { state.withLock { $0.said } }

    /// Runs `body` with this as the C side's app.
    func with<T>(_ body: (UnsafePointer<aph_pick_told>) -> T) -> T {
        var told = aph_pick_told(
            context: Unmanaged.passUnretained(self).toOpaque(),
            progress: { context, done, total in
                let talk = Unmanaged<Talk>.fromOpaque(context!).takeUnretainedValue()
                let (go, tell) = talk.state.withLock { s in
                    (s.done, s.total) = (done, total)
                    defer { s.told = true }
                    return (!s.stop, !s.told)
                }
                if tell {
                    onMain {
                        talk.state.withLock { $0.told = false }
                        talk.moved()
                    }
                }
                #if targetEnvironment(simulator)
                SetupTest.slowDown()
                #endif
                return go
            },
            said: { context, words in
                let words = words.map { String(cString: $0) } ?? ""
                Unmanaged<Talk>.fromOpaque(context!).takeUnretainedValue().state.withLock { $0.said = words }
            })
        return withExtendedLifetime(self) { body(&told) }
    }
}

/// Whether a part is in the app.
enum Part: Equatable {
    case here, notYet
    case wrong(String)
}

/// Update 1.20's job, as aph_update_state tells it.
enum UpdateState: Equatable {
    case off, going, stopped, done
    case waiting(Date)
    case failed(String)
    case byHand(String)
}

/// The copy of the player's game.
enum CopyState: Equatable {
    case none, looking, copying
    case needsKey(String)
    case wrong(String)
    /// `why`: what went wrong, when the player didn't stop it.
    case stopped(done: UInt64, total: UInt64, why: String? = nil)

    var busy: Bool { self == .looking || self == .copying }
}

@MainActor
final class Setup {
    /// The disc's files (24.2 GB), and the half a gigabyte an import leaves free.
    static let gameNeeds: Int64 = 24_163_130_338 + spare
    private nonisolated static let spare: Int64 = 512 << 20

    let paths: Paths
    private(set) var update = Part.notYet
    private(set) var game = Part.notYet
    private(set) var job = UpdateState.off
    private(set) var copy = CopyState.none
    /// The update's line and how far along it is; the copy's are in `talk`.
    private(set) var line = ""
    private(set) var part = 0.0
    private(set) var talk: Talk?
    /// The player is asked whether to use a connection that may cost money.
    private(set) var asking = false
    private(set) var picked: [URL] = []
    /// What the player picks next is the key of the image in `picked`.
    var addingKey = false
    /// What was picked waits for the update's job to end: both put files in the same place.
    private var pickWaits = false
    /// Where the half copy came from.
    private var stoppedPick: [URL] = []
    /// `true`: only how far along it is changed.
    var changed: (_ onlyProgress: Bool) -> Void = { _ in }
    private var again: Timer?
    private var background = UIBackgroundTaskIdentifier.invalid
    private let idleTimer = UIApplication.shared.isIdleTimerDisabled

    private static weak var shared: Setup?
    private nonisolated static let remembered = "picked-game"

    init(paths: Paths) {
        self.paths = paths
        Self.shared = self
        check()
        findStopped()
    }

    var ready: Bool { update == .here && game == .here }

    /// Bytes free, with what iOS clears away by itself for something the player asked for.
    nonisolated static func free(at url: URL) -> Int64 {
        #if targetEnvironment(simulator)
        if let pretend = SetupTest.free.withLock({ $0 }) { return pretend }
        #endif
        let keys: Set<URLResourceKey> = [.volumeAvailableCapacityForImportantUsageKey, .volumeAvailableCapacityKey]
        let v = try? url.resourceValues(forKeys: keys)
        return max(v?.volumeAvailableCapacityForImportantUsage ?? 0, Int64(v?.volumeAvailableCapacity ?? 0))
    }

    /// Looks at the files again, also for ones that came through the Files app.
    func check() {
        func look(_ part: Int) -> Part {
            let talk = Talk()
            switch Int(talk.with { aph_files_check(Int32(part), paths.documents.path, $0) }) {
            case APH_FILES_HERE: return .here
            case APH_FILES_NOT_YET: return .notYet
            default: return .wrong(talk.said)
            }
        }
        if copy.busy { return }
        if job != .going {
            let had = update
            update = look(APH_FILES_UPDATE)
            if update == .here && had != .here { aph_update_tidy(paths.support.path) }
        }
        game = look(APH_FILES_GAME)
        paths.keepOutOfBackups()
    }

    /// The app was opened, or is on screen again.
    func cameToFront() {
        endBackground()
        check()
        carryOnWithUpdate()
        changed(false)
    }

    // MARK: update 1.20

    /// The job's calls come from its own threads: they only have the main thread look.
    private static let app = aph_update_app(
        context: nil,
        network: { _ in
            #if targetEnvironment(simulator)
            // Asked at every piece of the download.
            SetupTest.slowDown()
            #endif
            return Connection.shared.kind
        },
        free_bytes: { _ in UInt64(max(0, Setup.free(at: URL.applicationSupportDirectory))) },
        progress: { _, _, _ in onMain { Setup.shared?.updateChanged() } },
        ended: { _, _, _, _ in onMain { Setup.shared?.updateChanged() } })

    func getUpdate(anyNetwork: Bool = false) {
        if !anyNetwork && Connection.shared.kind == Int32(APH_NETWORK_COSTLY) {
            asking = true
            changed(false)
            return
        }
        asking = false
        var app = Self.app
        _ = aph_update_start(paths.documents.path, paths.support.path, anyNetwork, &app)
        updateChanged()
    }

    func notNow() {
        asking = false
        changed(false)
    }

    func stopUpdate() {
        aph_update_cancel()
        updateChanged()
    }

    /// Something of it is downloaded already.
    var updateBegun: Bool {
        let names = (try? FileManager.default.contentsOfDirectory(atPath: paths.getting.path)) ?? []
        return names.contains { $0.contains(".pkg") }
    }

    private func carryOnWithUpdate() {
        again?.invalidate()
        if update == .here || copy.busy { return }
        Connection.shared.ready()
        var app = Self.app
        var until = 0.0
        if aph_update_carry_on(paths.documents.path, paths.support.path, &app, &until) == 2 {
            let timer = Timer(timeInterval: max(1, until - Date().timeIntervalSince1970), repeats: false) { _ in
                onMain { Setup.shared?.carryOnWithUpdate() }
            }
            RunLoop.main.add(timer, forMode: .common)
            again = timer
        }
        updateChanged()
    }

    private func updateChanged() {
        var words = [CChar](repeating: 0, count: 4 << 10)
        var number = 0.0
        let state = aph_update_state(&words, words.count, &number)
        let said = String(decoding: words.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }, as: UTF8.self)
        let was = job
        switch Int(state) {
        case APH_UPDATE_GOING:
            job = .going
            (line, part) = (said, number)
        case APH_UPDATE_WAITING: job = .waiting(Date(timeIntervalSince1970: number))
        case APH_UPDATE_STOPPED: job = .stopped
        case APH_UPDATE_FAILED: job = .failed(said)
        case APH_UPDATE_BY_HAND: job = .byHand(said)
        case APH_UPDATE_DONE: job = .done
        default: job = .off
        }
        if job == was {
            if job == .going { changed(true) }
            return
        }
        if job == .going {
            // The job's thread may not have made it yet.
            try? FileManager.default.createDirectory(at: paths.getting, withIntermediateDirectories: true)
            paths.keepOutOfBackups()
        }
        if case .waiting = job, was == .going { carryOnWithUpdate() }
        if job == .done { check() }
        if pickWaits && job != .going { startCopy() }
        stayAwake()
        changed(false)
    }

    // MARK: the game

    /// Files or a folder the player chose; the key of the image chosen before when `addingKey`.
    func bring(_ urls: [URL]) {
        if copy.busy || urls.isEmpty { return }
        if case .needsKey = copy, addingKey { picked += urls.filter { !picked.contains($0) } } else { picked = urls }
        addingKey = false
        copy = .looking
        if job == .going {
            pickWaits = true
            stopUpdate()
            changed(false)
        } else {
            startCopy()
        }
    }

    private func startCopy() {
        pickWaits = false
        let talk = Talk { Setup.shared?.changed(true) }
        self.talk = talk
        stayAwake()
        changed(false)
        let (picked, documents, support) = (picked, paths.documents, paths.support)
        // A thread of its own: it runs for minutes.
        Thread.detachNewThread {
            // The player's files stay open to the app until the copy is over.
            let open = picked.filter { $0.startAccessingSecurityScopedResource() }
            let (state, holds) = Self.lookAndCopy(picked, into: documents, support, talk)
            open.forEach { $0.stopAccessingSecurityScopedResource() }
            let (gameToo, updateToo, packageToo) = (holds.game, holds.update, holds.package)
            onMain { Setup.shared?.brought(state, gameToo: gameToo, updateToo: updateToo, packageToo: packageToo) }
        }
    }

    func stopCopy() { talk?.state.withLock { $0.stop = true } }

    /// The player has another copy instead.
    func forgetPick() {
        (picked, copy) = ([], .none)
        offerStopped(why: nil)
        changed(false)
    }

    /// Goes on with the copy that was stopped.
    func carryOnWithCopy() {
        guard case .stopped = copy else { return }
        // A drive plugged in again may be open to the app only through what iOS kept of it.
        let again = Self.rememberedPick()
        bring(again.isEmpty ? stoppedPick : again)
    }

    private nonisolated static func lookAndCopy(_ picked: [URL], into documents: URL, _ support: URL, _ talk: Talk) -> (CopyState, aph_pick_holds) {
        var holds = aph_pick_holds()
        let before = UserDefaults.standard.array(forKey: remembered)
        let count = picked.count
        let code = withCStrings(picked.map(\.path)) { names in
            var code = talk.with { aph_pick_look(names, count, documents.path, $0, &holds) }
            if code != Int32(APH_PICK_FINE) { return code }
            // First: the game's copy takes long.
            if holds.package {
                var out = [CChar](repeating: 0, count: 1 << 10)
                if aph_update_give(names, count, documents.path, support.path, &out, out.count) != 0 {
                    let said = String(decoding: out.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }, as: UTF8.self)
                    talk.state.withLock { $0.said = said }
                    holds.package = false
                    return Int32(APH_PICK_WRONG)
                }
            }
            let free = free(at: documents)
            let needs = Int64(holds.left) + spare
            if holds.game && holds.left > 0 && needs > free {
                talk.state.withLock {
                    $0.said = "Copying it in needs \(inWords(needs)), and \(inWords(free)) is free here. Free \(inWords(needs - free)) more, then choose it again."
                }
                return Int32(APH_PICK_WRONG)
            }
            if holds.game { remember(picked) }
            onMain { Setup.shared?.copying() }
            code = talk.with { aph_pick_bring(names, count, documents.path, UInt64(max(0, free)), $0) }
            return code
        }
        switch Int(code) {
        case APH_PICK_FINE: return (.none, holds)
        case APH_PICK_KEY: return (.needsKey(talk.said), holds)
        case APH_PICK_STOPPED, APH_PICK_BROKE_OFF:
            // What is kept, not how far it got: a file cut short is copied again.
            var (done, total): (UInt64, UInt64) = (0, 0)
            _ = aph_pick_pending(documents.path, &done, &total)
            // Stopped before the game's first byte.
            if total == 0 { return (.none, aph_pick_holds()) }
            return (.stopped(done: done, total: total, why: Int(code) == APH_PICK_BROKE_OFF ? talk.said : nil), holds)
        default:
            // A half copy there still is came from the pick before.
            UserDefaults.standard.set(before, forKey: remembered)
            return (.wrong(talk.said), holds)
        }
    }

    private func copying() {
        copy = .copying
        changed(false)
    }

    private func brought(_ state: CopyState, gameToo: Bool, updateToo: Bool, packageToo: Bool) {
        copy = state
        talk = nil
        if case .stopped = state, gameToo { stoppedPick = picked }
        if state == .none {
            picked = []
            if gameToo {
                stoppedPick = []
                UserDefaults.standard.removeObject(forKey: Self.remembered)
            }
            if updateToo { aph_update_tidy(paths.support.path) }
        }
        check()
        if state == .none { offerStopped(why: nil) }
        if case .wrong(let said) = state { offerStopped(why: said) }
        updateChanged()
        // Only its keys are fetched: a few hundred KB, whatever the connection.
        if packageToo, update != .here { getUpdate(anyNetwork: true) }
        stayAwake()
        changed(false)
    }

    /// Where the game is copied from, so that a closed app can carry on: iOS opens the player's file to
    /// it again through these.
    private nonisolated static func remember(_ urls: [URL]) {
        UserDefaults.standard.set(urls.compactMap { try? $0.bookmarkData() }, forKey: remembered)
    }

    /// Empty when one of them can't be found.
    private static func rememberedPick() -> [URL] {
        let kept = UserDefaults.standard.array(forKey: remembered) as? [Data] ?? []
        var stale = false
        let urls = kept.compactMap { try? URL(resolvingBookmarkData: $0, bookmarkDataIsStale: &stale) }
        return urls.count == kept.count ? urls : []
    }

    /// After a pick that didn't end the half copy there is: that can still be carried on. `why`: what was
    /// wrong with the pick, or why it can't go on yet (its drive is still out, or there is no room).
    private func offerStopped(why: String?) {
        if game == .here || (stoppedPick.isEmpty && Self.rememberedPick().isEmpty) { return }
        var (done, total): (UInt64, UInt64) = (0, 0)
        _ = aph_pick_pending(paths.documents.path, &done, &total)
        if total > 0 { copy = .stopped(done: done, total: total, why: why) }
    }

    /// The copy a closed app left half done, if its file can still be opened.
    private func findStopped() {
        if game == .here { return }
        let urls = Self.rememberedPick()
        if urls.isEmpty { return }
        let open = urls.filter { $0.startAccessingSecurityScopedResource() }
        defer { open.forEach { $0.stopAccessingSecurityScopedResource() } }
        var (done, total): (UInt64, UInt64) = (0, 0)
        if aph_pick_pending(paths.documents.path, &done, &total) == 1 {
            stoppedPick = urls
            copy = .stopped(done: done, total: total)
        }
    }

    // MARK: while something is at work

    private var working: Bool { copy.busy || job == .going }

    private func stayAwake() {
        UIApplication.shared.isIdleTimerDisabled = working || idleTimer
        if copy.busy { paths.keepOutOfBackups() }
        if !working { endBackground() }
    }

    /// Asks iOS for the time it gives an app that has just been left; then the work rests until the app
    /// is back.
    func wentToBackground() {
        if !working || background != .invalid { return }
        background = UIApplication.shared.beginBackgroundTask(withName: "set up") {
            MainActor.assumeIsolated { Setup.shared?.endBackground() }
        }
    }

    private func endBackground() {
        if background == .invalid { return }
        UIApplication.shared.endBackgroundTask(background)
        background = .invalid
    }

    func over() {
        again?.invalidate()
        endBackground()
        UIApplication.shared.isIdleTimerDisabled = idleTimer
    }
}

/// "24.2 GB", as the Settings app counts.
func inWords(_ bytes: Int64) -> String { ByteCountFormatter.string(fromByteCount: max(0, bytes), countStyle: .file) }
