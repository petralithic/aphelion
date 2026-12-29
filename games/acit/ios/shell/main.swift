// Aphelion on iPhone and iPad: the app's entry point.
//
// The game is the player's own build (`aphelion build --ios` on their Mac), so this shell only
// finds the player's game data, points the game at it and starts it. SDL owns the app (its
// UIKit app and scene delegates); it calls `gameEntry` on the main thread once the app has
// launched. When the game data isn't there yet, `gameEntry` shows the set-up screen (SetupScreen.swift)
// in its own window and keeps the run loop turning until the player presses Play, then starts the game.
//
// Layout (crates/game-files/src/ios_api.rs): the app's Documents folder, which the Files app
// shows as "Aphelion", holds the player's copy of the disc's PS3_GAME and dev_hdd0 with update
// 1.20 in game/BCUS98124 and the saves in home/00000001/savedata. Settings, the update VFS and
// the shader caches stay in the app's own Library.

import UIKit

/// Where the game's files are.
struct Paths {
    let documents: URL
    let support: URL
    let caches: URL

    static func app() -> Paths {
        let fm = FileManager.default
        let documents = fm.urls(for: .documentDirectory, in: .userDomainMask)[0]
        let support = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Aphelion", isDirectory: true)
        let caches = fm.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Aphelion", isDirectory: true)
        for dir in [support, caches, documents.appendingPathComponent("dev_hdd0/game", isDirectory: true)] {
            try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        }
        return Paths(documents: documents, support: support, caches: caches)
    }

    var vfs: URL { support.appendingPathComponent("vfs", isDirectory: true) }
    var hdd0: URL { documents.appendingPathComponent("dev_hdd0", isDirectory: true) }
    var disc: URL { documents.appendingPathComponent("PS3_GAME", isDirectory: true) }
    /// The update's download until it is in place (crates/get-update/src/ios_api.rs).
    var getting: URL { support.appendingPathComponent("update-1.20.getting", isDirectory: true) }

    /// The game, its copy under way and the update's download stay out of iCloud's and the Mac's backups:
    /// the player has the disc, and Sony the update. The saves go in.
    func keepOutOfBackups() {
        let names = (try? FileManager.default.contentsOfDirectory(atPath: documents.path)) ?? []
        let copies = names.filter { $0.hasPrefix(".iso-import") }.map { documents.appendingPathComponent($0, isDirectory: true) }
        var out = URLResourceValues()
        out.isExcludedFromBackup = true
        for var folder in [disc, getting] + copies where FileManager.default.fileExists(atPath: folder.path) {
            try? folder.setResourceValues(out)
        }
    }

    /// Puts the update 1.20 this app carries in place when it is needed (crates/get-update). An app
    /// built without it has none; whatever is still missing after this, `prepare` says.
    func placeUpdate() {
        let carried = Bundle.main.bundleURL.appendingPathComponent("update", isDirectory: true)
        var said = [CChar](repeating: 0, count: 4 << 10)
        if aph_update_place(carried.path, documents.path, &said, said.count) != 0 {
            let bytes = said.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }
            print("[ios] update 1.20 not put in place: \(String(decoding: bytes, as: UTF8.self))")
        }
    }

    /// The update's program path when the game data checks out, else what is wrong.
    func prepare() -> Result<String, GameDataError> {
        // Room for any answer in one call: each call does the whole preparation again.
        var out = [CChar](repeating: 0, count: 64 << 10)
        var rc = aph_files_prepare(documents.path, vfs.path, &out, out.count)
        for _ in 0..<2 where rc < 0 {
            // The answer needs -rc bytes: ask again with room for it.
            out = [CChar](repeating: 0, count: Int(-rc))
            rc = aph_files_prepare(documents.path, vfs.path, &out, out.count)
        }
        if rc < 0 {
            return .failure(GameDataError(message: "The game data check gave no answer. Try again."))
        }
        let bytes = out.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }
        let text = String(decoding: bytes, as: UTF8.self)
        return rc == 0 ? .success(text) : .failure(GameDataError(message: text))
    }
}

struct GameDataError: Error {
    let message: String
}

/// The game's environment, as the desktop launcher (crates/launcher/src/play.rs) and the
/// Android launcher set it. The player's own settings.txt values win: the game reads it.
func configureGame(paths: Paths, program: String) {
    let settings = paths.support.appendingPathComponent("settings.txt")
    if !FileManager.default.fileExists(atPath: settings.path) {
        try? Data("APH_FPS=1\n".utf8).write(to: settings)
    }
    var env: [(String, String)] = [
        ("PS3_VFS_ROOT", paths.vfs.path),
        ("PS3_HDD0_ROOT", paths.hdd0.path),
        ("APH_SETTINGS_FILE", settings.path),
        ("APH_HLE_SPURS", "1"),
        ("APH_AUTOSKIP_MOVIES", "1"),
        ("APH_SKIP_INTRO", "1"),
        ("APH_SKIP_PRESS_START", "1"),
        ("APH_STALL_PROBE", "0"),
        ("PS3RECOMP_VK_WINDOW", "1"),
        // SDL shows the status bar (time, battery) over a window that isn't full screen.
        ("PS3RECOMP_VK_FULLSCREEN", "1"),
        ("PS3RECOMP_VK_GUEST_PROGRAMS", "1"),
        ("RSX_SHADER_CACHE", paths.caches.appendingPathComponent("shaders.bin").path),
        ("RSX_PIPELINE_CACHE", paths.caches.appendingPathComponent("pipelines.bin").path),
        ("RSX_PIPELINE_LIST", paths.caches.appendingPathComponent("pipeline-list.bin").path),
        ("MVK_CONFIG_LOG_LEVEL", "1"),
        ("MVK_CONFIG_FAST_MATH_ENABLED", "0"),
        ("APH_SAVESYNC_SAVEDATA", paths.hdd0.appendingPathComponent("home/00000001/savedata").path),
        ("APH_SAVESYNC_BACKUPS", paths.support.appendingPathComponent("save-backups").path),
    ]
    // The Vulkan loader in the app's Frameworks, with MoltenVK as its driver
    // (vulkan/icd.d/MoltenVK_icd.json in the app). The renderer and SDL load Vulkan from the
    // app's own executable, whose vkGetInstanceProcAddr forwards to that loader and holds GPU
    // work while the app is inactive (crates/engine/src/ios_gpu_gate.rs).
    if let frameworks = Bundle.main.privateFrameworksPath, let exe = Bundle.main.executablePath {
        env.append(("APH_VULKAN_LOADER", frameworks + "/libvulkan.1.dylib"))
        env.append(("PS3RECOMP_VULKAN_LIBRARY", exe))
        env.append(("SDL_VULKAN_LIBRARY", exe))
    }
    env.append(("VK_DRIVER_FILES", Bundle.main.bundlePath + "/vulkan/icd.d/MoltenVK_icd.json"))
    for (key, value) in env {
        setenv(key, value, 0)
    }
    FileManager.default.changeCurrentDirectoryPath(paths.support.path)
    print("[ios] documents: \(paths.documents.path)\n[ios] EBOOT: \(program)")
}

/// Holds (true) or releases GPU work: Rust, crates/engine/src/ios_gpu_gate.rs.
@_silgen_name("aph_ios_gpu_pause")
func aphIosGpuPause(_ paused: Bool)

/// iOS stops an app that uses the GPU in the background: hold GPU work from the moment the scene
/// stops being active (the app switcher, a call, the Home gesture) until it is active again. The
/// notifications come on the main thread, which the game's frame loop keeps turning, also while
/// it waits for the GPU to be released. Audio follows SDL's own background events (Perihelion's
/// audio output parks on its null clock).
@MainActor
func watchLifecycle() {
    let center = NotificationCenter.default
    let events: [(Notification.Name, Bool)] = [
        (UIScene.willDeactivateNotification, true),
        (UIScene.didEnterBackgroundNotification, true),
        (UIScene.willEnterForegroundNotification, false),
        (UIScene.didActivateNotification, false),
    ]
    for (name, pause) in events {
        center.addObserver(forName: name, object: nil, queue: nil) { _ in
            FileHandle.standardError.write(Data("[ios] scene: \(name.rawValue)\n".utf8))
            aphIosGpuPause(pause)
        }
    }
}

/// Tells the touch controls where the camera cutout is, now and each time the phone is turned the
/// other way up.
@MainActor
enum CameraCutout {
    private static var turns: NSKeyValueObservation?

    /// The game's window comes up later than the scene, and is turned to landscape once it is active.
    static func watch() {
        for name in [UIScene.didActivateNotification, UIWindow.didBecomeKeyNotification] {
            NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { _ in
                MainActor.assumeIsolated { look() }
            }
        }
        look()
    }

    private static func look() {
        guard let scene = UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene }).first else { return }
        turns = scene.observe(\.effectiveGeometry) { scene, _ in
            // After the turn: the insets follow the geometry.
            DispatchQueue.main.async { tell(scene) }
        }
        DispatchQueue.main.async { tell(scene) }
    }

    /// iOS says how far in the cutout reaches, at both sides alike whichever it is at, and not how
    /// tall it is. It is at the phone's top, which is on the left while the interface is
    /// `landscapeRight`, and in the middle of that edge. An iPad and a phone without one have no
    /// insets at the sides.
    private static func tell(_ scene: UIWindowScene) {
        guard let window = scene.windows.first(where: { $0.bounds.width > $0.bounds.height }) else { return }
        let (size, safe) = (window.bounds.size, window.safeAreaInsets)
        let left = safe.left == safe.right ? scene.effectiveGeometry.interfaceOrientation == .landscapeRight : safe.left > safe.right
        let inset = max(safe.left, safe.right)
        // Points from its middle to its end, with some to spare: a Dynamic Island is up to 126 long
        // and has an inset of 59 or more; the notches before it are up to 209 long, with less.
        let half: CGFloat = inset >= 59 ? 70 : 110
        let depth = Float(inset / size.width)
        let top = Float(0.5 - half / size.height), bottom = Float(0.5 + half / size.height)
        aph_touch_cutouts(left ? depth : 0, top, bottom, left ? 0 : depth, top, bottom)
    }
}

/// The program path for the game's argv, kept for the life of the process.
nonisolated(unsafe) var gameArgv: [UnsafeMutablePointer<CChar>?] = []

/// Called by SDL on the main thread once the app has launched.
func gameEntry(_ argc: Int32, _ argv: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?) -> Int32 {
    let exe = argc > 0 ? argv?[0].map { String(cString: $0) } ?? "Aphelion" : "Aphelion"
    MainActor.assumeIsolated {
        Connection.shared.watch()
        let paths = Paths.app()
        paths.placeUpdate()
        let program: String
        switch paths.prepare() {
        case .success(let p):
            program = p
        case .failure(let e):
            print("[ios] set up: \(e.message)")
            program = SetupScreen.run(paths: paths)
        }
        configureGame(paths: paths, program: program)
        watchLifecycle()
        CameraCutout.watch()
        gameArgv = [strdup(exe), strdup(program), nil]
    }
    return gameArgv.withUnsafeMutableBufferPointer { aph_game_main(2, $0.baseAddress) }
}

// The game runs inside SDL's UIKit app; SDL calls gameEntry once the app has launched.
let status = SDL_UIKitRunApp(CommandLine.argc, CommandLine.unsafeArgv) { argc, argv in
    gameEntry(argc, argv)
}
exit(status)
