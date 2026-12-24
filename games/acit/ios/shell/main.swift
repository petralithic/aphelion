// Aphelion on iPhone and iPad: the app's entry point.
//
// The game is the player's own build (`aphelion build --ios` on their Mac), so this shell only
// finds the player's game data, points the game at it and starts it. SDL owns the app (its
// UIKit app and scene delegates); it calls `gameEntry` on the main thread once the app has
// launched. When the game data isn't there yet, `gameEntry` shows the import screen in its own
// window and keeps the run loop turning until the data checks out, then starts the game.
//
// Layout (crates/game-files/src/ios_api.rs): the app's Documents folder, which the Files app
// shows as "Aphelion", holds the player's copy of the disc's PS3_GAME and dev_hdd0 with update
// 1.20 in game/BCUS98124 and the saves in home/00000001/savedata. Settings, the update VFS and
// the shader caches stay in the app's own Library.

import UIKit
import UniformTypeIdentifiers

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
    var update: URL { hdd0.appendingPathComponent("game/BCUS98124", isDirectory: true) }
    var disc: URL { documents.appendingPathComponent("PS3_GAME", isDirectory: true) }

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

/// The program path for the game's argv, kept for the life of the process.
nonisolated(unsafe) var gameArgv: [UnsafeMutablePointer<CChar>?] = []

/// Called by SDL on the main thread once the app has launched.
func gameEntry(_ argc: Int32, _ argv: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?) -> Int32 {
    let exe = argc > 0 ? argv?[0].map { String(cString: $0) } ?? "Aphelion" : "Aphelion"
    MainActor.assumeIsolated {
        let paths = Paths.app()
        let program: String
        switch paths.prepare() {
        case .success(let p):
            program = p
        case .failure(let e):
            program = ImportScreen.run(paths: paths, problem: e.message)
        }
        configureGame(paths: paths, program: program)
        watchLifecycle()
        gameArgv = [strdup(exe), strdup(program), nil]
    }
    return gameArgv.withUnsafeMutableBufferPointer { aph_game_main(2, $0.baseAddress) }
}

/// The import screen: what is missing, and pickers that copy the player's folders in.
@MainActor
final class ImportScreen: UIViewController, UIDocumentPickerDelegate {
    private let paths: Paths
    private var problem: String
    private var ready: String?
    private var picking: URL?
    private let label = UILabel()
    private let busy = UIActivityIndicatorView(style: .large)
    private var buttons: [UIButton] = []

    init(paths: Paths, problem: String) {
        self.paths = paths
        self.problem = problem
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Shows the screen until the game data checks out; returns the program path.
    static func run(paths: Paths, problem: String) -> String {
        guard let scene = UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene }).first else {
            fatalError("no window scene for the import screen")
        }
        let screen = ImportScreen(paths: paths, problem: problem)
        let window = UIWindow(windowScene: scene)
        window.rootViewController = screen
        window.windowLevel = .alert
        window.makeKeyAndVisible()
        while screen.ready == nil {
            _ = RunLoop.main.run(mode: .default, before: .distantFuture)
        }
        window.isHidden = true
        return screen.ready ?? ""
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        label.numberOfLines = 0
        label.textAlignment = .center
        label.font = .preferredFont(forTextStyle: .body)
        label.adjustsFontForContentSizeCategory = true
        let game = button("Import the game folder", #selector(pickGame))
        let update = button("Import update 1.20 (BCUS98124)", #selector(pickUpdate))
        let check = button("Check again", #selector(checkAgain))
        buttons = [game, update, check]
        busy.hidesWhenStopped = true
        let stack = UIStackView(arrangedSubviews: [label, game, update, check, busy])
        stack.axis = .vertical
        stack.spacing = 16
        stack.alignment = .center
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.centerXAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerXAnchor),
            stack.centerYAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerYAnchor),
            stack.widthAnchor.constraint(lessThanOrEqualTo: view.safeAreaLayoutGuide.widthAnchor, constant: -48),
        ])
        show()
    }

    private func button(_ title: String, _ action: Selector) -> UIButton {
        var config = UIButton.Configuration.filled()
        config.title = title
        let b = UIButton(configuration: config)
        b.addTarget(self, action: action, for: .touchUpInside)
        return b
    }

    private func show() {
        label.text = """
        Aphelion needs your own copy of A Crack in Time.

        \(problem)

        Copy your disc's PS3_GAME folder and update 1.20's BCUS98124 folder (with its \
        decrypted USRDIR/EBOOT.ELF) into Aphelion in the Files app, or import them here.
        """
    }

    @objc private func pickGame() { pick(into: paths.disc) }
    @objc private func pickUpdate() { pick(into: paths.update) }

    private func pick(into target: URL) {
        picking = target
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.folder])
        picker.delegate = self
        present(picker, animated: true)
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        guard let source = urls.first, let target = picking else { return }
        // A folder holding PS3_GAME counts as the game folder too.
        let from = target == paths.disc && FileManager.default.fileExists(atPath: source.appendingPathComponent("PS3_GAME").path)
            ? source.appendingPathComponent("PS3_GAME") : source
        // Picking the app's own copy (or a folder around it or inside it) would copy a folder
        // onto itself: say so instead of touching it.
        if overlaps(from, target) {
            problem = "That folder is already the app's own copy. Pick the folder on your other storage instead."
            show()
            return
        }
        busy.startAnimating()
        buttons.forEach { $0.isEnabled = false }
        label.text = "Copying \(from.lastPathComponent)…"
        Task.detached {
            let scoped = source.startAccessingSecurityScopedResource()
            defer { if scoped { source.stopAccessingSecurityScopedResource() } }
            var failure: String?
            do {
                // Copy beside the target first and swap it in only once the copy is whole, so a
                // failed copy (full storage, files still in iCloud) leaves the old one as it was.
                let fm = FileManager.default
                let parent = target.deletingLastPathComponent()
                try fm.createDirectory(at: parent, withIntermediateDirectories: true)
                let temp = parent.appendingPathComponent(".\(target.lastPathComponent).importing-\(UUID().uuidString)")
                do {
                    try fm.copyItem(at: from, to: temp)
                    if fm.fileExists(atPath: target.path) {
                        _ = try fm.replaceItemAt(target, withItemAt: temp)
                    } else {
                        try fm.moveItem(at: temp, to: target)
                    }
                } catch {
                    try? fm.removeItem(at: temp)
                    throw error
                }
            } catch {
                failure = error.localizedDescription
            }
            await MainActor.run { [failure] in
                self.busy.stopAnimating()
                self.buttons.forEach { $0.isEnabled = true }
                if let failure { self.problem = failure; self.show() } else { self.checkAgain() }
            }
        }
    }

    /// Whether `a` and `b` are the same folder or one holds the other.
    private nonisolated func overlaps(_ a: URL, _ b: URL) -> Bool {
        let pa = a.standardizedFileURL.resolvingSymlinksInPath().pathComponents
        let pb = b.standardizedFileURL.resolvingSymlinksInPath().pathComponents
        let n = min(pa.count, pb.count)
        return Array(pa.prefix(n)) == Array(pb.prefix(n))
    }

    @objc private func checkAgain() {
        switch paths.prepare() {
        case .success(let program): ready = program
        case .failure(let e): problem = e.message; show()
        }
    }
}

// The game runs inside SDL's UIKit app; SDL calls gameEntry once the app has launched.
let status = SDL_UIKitRunApp(CommandLine.argc, CommandLine.unsafeArgv) { argc, argv in
    gameEntry(argc, argv)
}
exit(status)
