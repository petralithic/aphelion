# Building Aphelion

For forks and mods. Players only need the launcher from the Releases page.

This repository holds source only. No game code or assets are included, and the build
generates its C code from your own legally dumped copy of the game.

## You need

- Windows, Git Bash, git, Rust (https://rustup.rs) for the build tools under `rust/`, and Python 3.12, which setup installs zig, CMake and Ninja with
- About 16 GB of RAM for the default build (`-j6` below, up to 1.6 GB each; lower it on less)
- From your own console and disc (`BCUS98124`), in `input/`:
  - `input/EBOOT.ELF`: the decrypted game executable
  - `input/libsre.prx`: decrypted from `dev_flash/sys/external/libsre.sprx`, for example with RPCS3
- Worktrees: `git config aphelion.acitInput /path/to/your/input` once, and `.githooks/post-checkout` clones that folder into each new worktree's `games/acit/input` (worktrees don't get ignored files).

## Build

Run these from the repository root in Git Bash.

```bash
# 1. The toolchain and libraries, at the versions releases use, into tools/
cargo run -q --release --manifest-path rust/acit-lift/Cargo.toml --bin setup

# 2. Generate the game's C code into game/src/recomp and game/spu
SKIP_DESKTOP=1 cargo run -q --release --manifest-path rust/acit-lift/Cargo.toml --bin pipeline --

# 3. Compile (about 5 minutes from scratch)
export PATH="$PWD/tools/venv/Scripts:$PATH"
cmake -S windows -B game/build-win -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_TOOLCHAIN_FILE="$PWD/windows/toolchain/zig-windows.cmake" \
  -DSDL2_DIR="$PWD/tools/sdl2-win/cmake"
cmake --build game/build-win -j6

# 3b. Optional: the older-CPU build (no AVX2: Sandy/Ivy Bridge, AMD FX), ACIT_compat.exe
cmake -S windows -B game/build-win-compat -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_TOOLCHAIN_FILE="$PWD/windows/toolchain/zig-windows.cmake" \
  -DSDL2_DIR="$PWD/tools/sdl2-win/cmake" \
  -DAPH_CPU_COMPAT=ON
cmake --build game/build-win-compat -j6

# 4. The launcher (Rust, crates/launcher-gui; run from the repository root, needs zig and
#    cargo-zigbuild when cross-building from macOS or Linux)
cargo run --release -p aphelion-launcher-gui --bin bundle-launcher -- windows
```

This gives you `game/build-win/game/ACIT.exe` and `launcher/build/Aphelion Launcher.exe`.

## The European disc (`BCES00511`)

The sources stay written for `BCUS98124`. For the European disc the build makes a converted
copy of them in `build/BCES00511/`, using the address map in `versions/BCES00511/addr_map.tsv`.
Steps 1 to 4 above are not affected, and the two builds do not share generated code.

You need, from your own console and disc, in `input/BCES00511/`:

- `EBOOT.ELF`: the decrypted game executable of `BCES00511`, version 1.00
- `libsre.prx`: the same file as for the USA build

```bash
cargo run -q --release --manifest-path rust/acit-lift/Cargo.toml --bin setup                 # if you have not built yet
cargo run -q --release -p aphelion-guest-addr --features retarget --bin retarget -- BCES00511 --build
```

This gives you `build/BCES00511/ACIT_BCES00511.exe` and the older-processor
`ACIT_BCES00511_compat.exe` (`NO_COMPAT=1` skips it). Put them in the same `builds\v<number>\`
folder as `ACIT.exe`; the launcher starts the program of the disc it finds.

**Changing the game code:** keep writing `BCUS98124` addresses. Rust code that runs in the game
moves them at run time through `crates/guest-addr` (resolve them once into a struct, never per
frame); `retarget` (in that crate) converts the lifter tools and the C++ when it copies the
sources. With the USA `input/EBOOT.ELF` present it also checks every
converted code address against both executables and stops on a mismatch; without it, it warns
about any address the map does not have. In the copy, `patch-lift` stops the build if a hook
does not land: add a new hook's name to `REQUIRED_HOOKS` in `crates/guest-addr/src/bin/retarget.rs`. Code mods hook US
addresses, so the European build does not load them.

## Run your build

Put the exe in a launcher's `builds\v<number>\` folder, next to a `version.txt` holding that
number (and `ACIT_compat.exe` beside it, if you built one: the launcher starts it on
processors without AVX2, or when Settings > Performance > Game build says so). Play starts the newest build. Settings, saves and `log.txt` live in the launcher's
`data\` folder.

## macOS Apple Silicon build

Use Xcode Command Line Tools, Rust (rustup or Homebrew), CMake with Make or Ninja, SDL2, zlib,
Vulkan headers, the Vulkan loader, MoltenVK and glslang (SPIRV-Cross only for the
`ps-check` tool). The Vulkan SDK and package-manager installations can supply these libraries. Pass their
installation prefixes through `CMAKE_PREFIX_PATH` when CMake needs help finding
them. CMake discovers the loader library and SDL uses that same library.

The ordinary pipeline lifts the NA disc executable and builds the game for the
host architecture. Supply the same private `input/EBOOT.ELF` and
`input/libsre.prx` described above, plus the complete decrypted disc directory
containing `PS3_GAME` for play. The launcher builds for macOS too (below).

```bash
# Fetch the pinned runtime: Perihelion (tools/perihelion), at perihelion.rev.
cargo run -q --release --manifest-path rust/acit-lift/Cargo.toml --bin setup

# Build through the normal pipeline. Two workers limit peak memory use.
CMAKE_BUILD_PARALLEL_LEVEL=2 CMAKE_GENERATOR="Unix Makefiles" \
  cargo run -q --release --manifest-path rust/acit-lift/Cargo.toml --bin pipeline --
```

`BUILD_DIR` selects an external build directory. `CMAKE_GENERATOR` selects Make
or Ninja, whose default is retained when the variable is unset.
`PS3RECOMP_VULKAN_INCLUDE_DIR`
selects Vulkan headers explicitly. `PS3RECOMP_VULKAN_LIBRARY` overrides the
discovered loader at run time. The loader's normal `VK_DRIVER_FILES` setting can
select an installed MoltenVK ICD when needed.

`PS3RECOMP_STRAIGHT_MIN` (default 4000): a function of that many instructions or more
with no branch but its calls is not lifted to C. The engine runs it from its own
instructions instead (`crates/engine/src/ppu.rs`). In A Crack in Time these are the
generated Lua binding tables, one of them 28,000 lines of C that took minutes to compile.
A build without the engine (`-DAPHELION_ENGINE=OFF`) needs a lift with
`PS3RECOMP_STRAIGHT_MIN=0`.

Run from the repository root with the disc directory and a persistent data
directory selected explicitly.

```bash
mkdir -p user-data
export PS3_VFS_ROOT="/path/to/decrypted-disc-directory"
export PS3_HDD0_ROOT="$PWD/user-data/hdd0"
export APH_SETTINGS_FILE="$PWD/user-data/settings.txt"
export RSX_SHADER_CACHE="$PWD/user-data/shaders.bin"
export RSX_PIPELINE_CACHE="$PWD/user-data/pipelines.bin"
export RSX_PIPELINE_LIST="$PWD/user-data/pipeline-list.bin"
game/build/acit "$PWD/input/EBOOT.ELF"
```

The Apple Vulkan entry point starts the window on the process main thread and
runs guest code on its own large-stack thread. It defaults to safe MoltenVK
shader math and synchronous pipelines to preserve complete rendering passes.
`PS3RECOMP_VK_WINDOW=0` selects the existing offscreen mode. Save progress through
the game's normal save/checkpoint system before closing the window.

### Profile-guided build (Clang)

`APH_PGO` builds the game with Clang profile-guided optimization: the compiler lays
out and inlines the lifted PPU and SPU code and the runtime by how often each branch
ran on a real play session. It is off by default (`APH_PGO=off`): on the 1.20 route it is
about 3 FPS faster on average but makes the slowest frames worse, whichever profile is
used. The profile records the game's own code, so it is never
committed: it lives in the lift's output folder (`out/BCUS98124-1.20/pgo/` for update
1.20; `out/pgo/` for the disc), and each lift needs its own.

A profile belongs to the lift it was trained on. `pgo-profile merge` (rust/acit-lift)
records the lift's stamp beside it, and when the lift or the lifter changes the
pipeline stops using it until it is trained again. With `APH_PGO=auto` the ordinary
build (`<lift output>/build`) uses the profile when it is from this lift and builds
without one otherwise, so a fresh checkout builds as before. `APH_PGO=off` never uses
one, and is the default. A build that uses a profile from another lift anyway (CMake directly) gets a
warning at configure time.

```bash
# 1. An instrumented build, in its own tree (<lift output>/build-pgo-gen).
APH_PGO=generate CMAKE_BUILD_PARALLEL_LEVEL=2 CMAKE_GENERATOR="Unix Makefiles" \
  cargo run -q --release --manifest-path rust/acit-lift/Cargo.toml --bin pipeline -- /path/to/EBOOT.ELF
# 2. Play it: two idle-gated benchmark routes (boot, menu, the Zolar Forest load and
#    the 150 s route) through aph-route (docs/replay-benchmarks.md), with the binary copied to
#    STACK/bin. It runs much slower instrumented. The counters go to
#    <lift output>/pgo/raw/ as the game runs, one file per process.
target/release/aph-route train u120 pgo-gen-120
# 3. Merge them with the llvm-profdata of the compiler that built step 1 (its configure
#    records which), and record which lift the profile is for.
games/acit/rust/acit-lift/target/release/pgo-profile merge games/acit/out/BCUS98124-1.20 --sparse
# 4. Build. APH_PGO=auto uses it in the ordinary tree; APH_PGO=use builds in
#    <lift output>/build-pgo and stops if the profile isn't from this lift.
APH_PGO=auto cargo run -q --release --manifest-path rust/acit-lift/Cargo.toml --bin pipeline -- /path/to/EBOOT.ELF
```

`--sparse` leaves functions that never ran out of the profile, so they are built as
unprofiled rather than optimized for size as cold, which keeps the binary near its usual
size and most of the average gain; it does not fix the slow frames.
`APH_PGO` needs Clang; Windows builds from `windows/` don't take it. The Rust engine
kernels (crates/engine) are built by cargo and are not in the profile; Rust PGO would
need rustc's own `llvm-profdata` and a second profile for a handful of SPU job
kernels, so it is left out until those kernels show up in a profile as hot.

### macOS launcher and release

The launcher is one Rust program for macOS, Windows and Linux (`crates/launcher-gui`): a
winit window drawn on the CPU with tiny-skia and ab_glyph, with the Barlow fonts built in and
nothing to bundle beside it. `aphelion-launcher --snapshot DIR` draws every screen to PNGs with no
window. The game build needs the Xcode command line tools and Homebrew's `vulkan-loader` and
`molten-vk`.

```bash
# Aphelion.app -> launcher/build/ (icon, Info.plist, ad-hoc signed, --self-test);
# run from the repository root
cargo run --release -p aphelion-launcher-gui --bin bundle-launcher -- macos
# A release folder and zip -> out/macos/: the .app, the `aphelion` command, README.txt,
# mods/ and kit/, what `aphelion build` compiles the game from (the build's sources, the
# acit-lift tools, the prebuilt engine library, the SDK of SDL2/SDL3, the Vulkan
# loader and headers, MoltenVK, glslang and SPIRV-Tools, and the HLE NID table). No game
# build: a release can't carry the game's code, so players build it from their own game data.
cargo run --release --manifest-path rust/acit-lift/Cargo.toml --bin package-macos -- --root .
# Windows (x86_64), cross-built from macOS or Linux with zig and cargo-zigbuild after
# (after setup) -> out/windows/: Aphelion Launcher.exe, aphelion.exe, README.txt, mods/
# and kit/ (as above, with the pinned glslang, Vulkan-Headers and zlib sources and the prebuilt
# SDL3 and sdl2-compat DLLs in kit/source/games/acit/tools; the engine for
# x86_64-pc-windows-gnullvm). Players' builds compile windows/ with the kit's zig.
cargo run --release --manifest-path rust/acit-lift/Cargo.toml --bin package-pc -- --root . --target windows
# Linux (x86_64), natively on an x86_64 Linux machine (OrbStack works), on the oldest
# distribution it supports, since its glibc is the release's floor -> out/linux/ and a .tar.gz.
# Players' builds compile linux/: glslang and the Vulkan headers from the kit, SDL2 (or
# sdl2-compat), SDL3 and the Vulkan loader from the system.
cargo run --release --manifest-path rust/acit-lift/Cargo.toml --bin package-pc -- --root . --target linux
# All three from one commit, in a detached worktree (.worktrees/release-<short>), Linux in the
# OrbStack x86_64 machine, Rust paths remapped to ~; then SHA256SUMS and the release-file checks
# (no PS3 files, console binaries, disc keys or personal details) on every archive. --dry-run
# prints the steps. See the tool's header for its options.
cargo run --release --manifest-path rust/acit-lift/Cargo.toml --bin release-artifacts -- COMMIT
```

### The player's build (`aphelion build`)

`aphelion build` (crates/launcher/src/build) does on the player's Mac what this page does by
hand: it checks the game data (update 1.20's decrypted EBOOT.ELF, by SHA-256, and a decrypted
`libsre.prx`, by default `GAME_DATA/libsre.prx`), fetches pinned CMake and Ninja (and zig on
Linux and Windows) into `~/Library/Application Support/Aphelion/toolchain` with SHA-256
checks and resumable downloads, lifts into `work/BCUS98124-1.20` exactly as
the pipeline (`pipeline` in rust/acit-lift) lifts update 1.20, compiles with the release's kit, bundles the
libraries beside the binary, runs it once (it prints its usage and exits) and installs it as
`builds/latest`. macOS compiles with the Command Line Tools' clang (`xcode-select --install`):
Apple's SDK comes only with them, and the Release link uses ld64's ThinLTO cache. A second run
redoes only what changed. `--progress-json` prints one JSON object per line (stage, progress,
log, skipped, done, error) for the launcher to show. The PPU lifter is Perihelion's Rust
lifter, run inside `aphelion build`. Nothing in it runs Python except `--web`, whose Emscripten
uses a pinned standalone CPython fetched with it. In a checkout, `aphelion build --kit .` (or running it from the checkout)
uses the checkout's sources and builds the tools and engine with cargo.

Players open the `.app` once with System Settings > Privacy & Security > Open Anyway
(the Mac counterpart of SmartScreen's "Run anyway"); the launcher then sets up the game
exactly as on Windows. Play passes the build the same environment the Windows launcher
does, plus `PS3_VFS_ROOT`, `PS3RECOMP_VULKAN_LIBRARY` and `VK_DRIVER_FILES` for the
bundled loader and MoltenVK, and writes its output to `data/log.txt`. Homebrew's
libraries carry the macOS version they were built on as their minimum (the script lists
them); build SDL, MoltenVK and the loader with `MACOSX_DEPLOYMENT_TARGET` set for a
release that runs on older macOS. The launcher's binary
(`Aphelion.app/Contents/MacOS/Aphelion`) with `--snapshot <dir>`, and
optionally `--root <folder>`, draws every screen to PNGs with no window.

## Android build

Players run `aphelion build --android` (add `--usb` to install on a phone connected with USB debugging on, `--accept-android-sdk-license` the first time). It checks the game data and lifts as the desktop build does, fetches Eclipse Temurin's JDK 21 and Google's NDK r30, build-tools 36.0.0, the android-36 platform and platform-tools into the data home (pinned, SHA-256 checked, resumable), runs `android-build build` on the lift, and saves the APK under `DATA_HOME/android`, signed with the player's own key (`DATA_HOME/android/aphelion.keystore`) so later builds install over it. A release kit built with `package-macos --android-ndk NDK` carries the Android sources and the Android engine and libaphelion_files.so, so players need no git or Rust; in a checkout it runs `android-build setup` and builds those with cargo.

By hand, from a checkout:

An arm64 APK of update 1.20, the only version Aphelion plays, built on macOS, Linux or Windows from the same lift as the desktop game: run `SKIP_DESKTOP=1 cargo run -q --release --manifest-path rust/acit-lift/Cargo.toml --bin pipeline -- /path/to/update120/EBOOT.ELF` first (it writes `out/BCUS98124-1.20/`: `recomp/`, `spu/`, `prx/`, `host/`). On the phone the launcher asks for three things: the disc dump (PS3_GAME), the BCUS98124 folder the PS3 installed update 1.20 to (PARAM.SFO and USRDIR, copied into the app's `dev_hdd0/game/BCUS98124`), and the update's decrypted EBOOT.elf (SHA-256 `dd304912f85c…`). Before each launch it builds the game's VFS in app-internal storage, the disc linked and PARAM.SFO from the update, as the desktop launcher does. Saves stay in `dev_hdd0/home`. You also need the Android SDK with build-tools, an NDK (the newest one installed is used), CMake, Ninja, Python 3 and JDK 17 or newer.

```bash
cargo build --release --manifest-path rust/acit-lift/Cargo.toml --bin android-build
# The Android runtime (tools/perihelion-android: the desktop pin with
# patches/ps3recomp-android.patch on its ps3recomp/), SDL3 with patches/sdl3-android.patch and sdl2-compat with patches/sdl2-compat-android.patch, glslang,
# Vulkan-Headers and zlib, into tools/.
rust/acit-lift/target/release/android-build setup
# libmain.so, the APK, its signature and checks -> build-android/artifacts/
rust/acit-lift/target/release/android-build build --jobs 4 -DAPH_ELF=/path/to/update120/EBOOT.ELF   # the hook check re-patches the 1.20 lift from it
```

The options are listed at the top of `rust/acit-lift/src/bin/android-build.rs`: `--lift DIR` takes the lift from another checkout, `--app-id ID` builds a copy that installs beside another instead of over it, `--keystore FILE` signs with your own key. The first build makes `android/acit-independent.keystore` (never committed). An APK installs over another only when both carry the same key.

There are two kinds of APK, and the build prints which one it made. `aphelion build --android` puts the player's own update 1.20 files in, so the phone doesn't ask for them; its name ends in `-personal-do-not-share`. Any APK that is uploaded (Google Drive included) or given to someone is made without them: `aphelion build --android --without-update`, or `android-build build` without `--update`.

The Android runtime is kept as a patch over the desktop one, so a desktop build never sees it. To change it, edit `tools/perihelion-android/ps3recomp`, then `android-build patch` writes `patches/ps3recomp-android.patch` again (everything there that differs from the pin). When `perihelion.rev` changes, `android-build setup --reset` moves the checkout and puts the patch in afresh, and an Android patch that no longer applies says so there. `android-build check` asks the same question in a few seconds without the NDK or a checkout, and the pre-push hook runs it whenever a push changes `perihelion.rev` or the patch, so a pin bump that moves code the patch touches has to bring a refreshed patch with it.

## Linux windowed Vulkan startup

For a Linux build configured with Vulkan, launch with `PS3RECOMP_VK_WINDOW=1` to request a window. A failed windowed launch exits with the renderer error in the terminal. Share the `[RSX vulkan]` lines and the output of `vulkaninfo --summary` from the same session. Driver enumeration can succeed even when the game cannot open a window in the current session.

If the GPU lacks a usable Vulkan driver, Mesa Lavapipe provides a CPU Vulkan device. To try it, install the matching Mesa Vulkan driver for your distribution and point `VK_DRIVER_FILES` at its Lavapipe manifest for that invocation. The game still needs a working Vulkan loader and a graphical session for a window. CPU rendering may be too slow for gameplay.

## Where things are

| Path | What it is |
| --- | --- |
| `game/` | The port: startup, hooks into the game's code, Discord, button prompts |
| `perihelion.rev` | The [Perihelion](https://github.com/petralithic/perihelion) commit the build uses. Its `ps3recomp/` is the [ps3recomp](https://github.com/sp00nznet/ps3recomp) runtime and lifter with this port's changes: renderer, audio, SPU, input |
| `patches/ps3recomp-android.patch` | The Android runtime, on top of Perihelion's ps3recomp (`android-build patch` writes it) |
| `android/` | The Android app: Kotlin launcher and SDL glue, Gradle project, and the native build that makes `libmain.so` |
| `launcher/` | The launcher, with built-in mods in `launcher/mods/` |
| `scripts/` | The lifting pipeline and its fixes to the generated code |
| `windows/` | The Windows build and the zig toolchain files |
| `mac/` | Everything macOS-only: setup, the launcher's Mac parts and build, the release packaging, the link order file |
| `versions/` | Per-version data: profiles, and update 1.20's hooks, addresses and SPU payloads |

**Changing the runtime or the lifter:** they live in Perihelion (`tools/perihelion/ps3recomp`). Make the change there as a Perihelion pull request, try it in the checkout setup made (a checkout with edits isn't moved by setup), and once it's merged put its commit in `perihelion.rev`. A change that needs both sides (the runtime and a hook here) lands in Perihelion first, then here with the new `perihelion.rev`.

**Runtime tests:** they are Perihelion's (`crates/ctests` there). Run them after every runtime change.

**Hot code lists:** `game/hot_*` and `mac/macos.order` only group frequently used code together in the exe for speed.
They can go stale after big changes without breaking anything, but they must be made from the version the build is for: function addresses differ between versions. On a Mac, take `sample PID 15 1 -mayDie -file REPORT` of an unstripped build in several levels, then run `cargo run --release --manifest-path rust/acit-lift/Cargo.toml --bin hot-funcs -- EXE . REPORT...` in this folder.

**Mods:** see `launcher/mods/dualsense_plus/mod.json` for the format.

## Game versions and updates

Generation fingerprints the decrypted `EBOOT.ELF` before creating output or applying address-specific hooks. `versions/profiles.json` identifies a region and executable version separately. A title ID alone does not identify the update's address layout.

```bash
# Identify and validate the input without generating code.
cargo run -q --release --manifest-path rust/acit-lift/Cargo.toml --bin patch-lift -- --check-profile input/EBOOT.ELF
# Optionally require an exact version during the normal pipeline.
APH_GAME_PROFILE=BCUS98124-1.00 SKIP_DESKTOP=1 cargo run -q --release --manifest-path rust/acit-lift/Cargo.toml --bin pipeline --
```

The repository root builds the **BCUS98124 disc 1.00** layout. **BCES00511 disc 1.00** is built from a converted copy (see "The European disc" above): given to the root pipeline, it stops and says so. **BCUS98124 update 1.20** builds into its own tree (below). Unknown executables and explicit profile mismatches stop before generation. There is no force option that applies another version's hooks.

The European disc fingerprint was checked against a decrypted original executable, as were both NA ones. Enabling another version needs its own complete hook/data/SPU mappings, separate generated/build outputs, launcher selection, and runtime/save checks. Do not infer an address offset from a neighbouring function: updates can change function bodies and data layouts.

### Update 1.20 (`BCUS98124` 1.20, public PRs #37, #59, #67)

Give the pipeline the decrypted update executable (`USRDIR/EBOOT.BIN` of the installed update):

```bash
LIBSRE="$PWD/input/libsre.prx" cargo run -q --release --manifest-path rust/acit-lift/Cargo.toml --bin pipeline -- /path/to/update120/EBOOT.ELF
```

The update gets a tree of its own, `out/BCUS98124-1.20/` (`recomp/`, `spu/`, `prx/`, `host/`,
`build/`), so it never overwrites the disc's `game/src/recomp` and `game/spu`. Its hooks,
function and data addresses and SPU payloads are in `versions/` (see `versions/README.md`);
each hook checks the function's fingerprint before it edits it.

On Windows, generate the update with `SKIP_DESKTOP=1`, then configure from `windows/`
using the release toolchain. Use a fresh build directory for each game version and CPU target.

```bash
update_elf="/path/to/update120/EBOOT.ELF"
export PATH="$PWD/tools/venv/Scripts:$PATH"
SKIP_DESKTOP=1 cargo run -q --release --manifest-path rust/acit-lift/Cargo.toml --bin pipeline -- "$update_elf"
cmake -S windows -B game/build-win-u120 -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_TOOLCHAIN_FILE="$PWD/windows/toolchain/zig-windows.cmake" \
  -DAPH_GAME_PROFILE=BCUS98124-1.20 -DAPH_ELF="$update_elf"
cmake --build game/build-win-u120 --parallel 2
```

For Windows packaging, put the update's `ACIT.exe` and `ACIT_compat.exe` in
`builds/vN-u120` alongside the disc's `builds/vN`. Build the compat executable in its own
directory with `-DAPH_CPU_COMPAT=ON`. macOS releases carry no game build: players build it with `aphelion build`.
The launcher selects 1.20 when the USA disc, matching update files, and update build are present.

On Linux the game runs directly from its build. Build both versions through the pipeline (`pipeline` in rust/acit-lift)
with their respective EBOOTs and the same pinned, patched runtime. Provide SDL2, zlib, Vulkan
headers and loader, and glslang from your distribution. For 1.00, point `PS3_VFS_ROOT` at the
folder containing the disc's `PS3_GAME`, and set `PS3_HDD0_ROOT` to its writable installed-data
folder. For 1.20, use the same disc root and a separate writable installed-data folder containing
`game/BCUS98124/PARAM.SFO` and `game/BCUS98124/USRDIR` from your installed update. Set
`PS3_UPDATE_PARAM_SFO` to that installed metadata file and `PS3_HDD0_HOME_ROOT` to the 1.00
HDD folder's `home` directory to share saves. Pass the respective decrypted EBOOT to each binary.

Both Linux versions load and save in-game settings in `$XDG_CONFIG_HOME/acit/settings.txt`
(`~/.config/acit/settings.txt` by default). Set `APH_SETTINGS_FILE` to use a different
file, or set it to an empty value to disable settings persistence for that run. The file
loads `APH_` settings, including key bindings and mouse sensitivity. Explicit
environment values take precedence.

## Keyboard menu artwork

The game prepares the keyboard menu archive itself, which it does by default on every platform, Android included (`APH_MENU_KEYCAPS=0` in the environment or the settings file turns it off): with no `APH_MENU_ARCHIVE`, the game prepares the same archive the first time it opens `global_cached.psarc` and keeps it in a `menu-keycaps` folder next to the settings file, reusing it while the original's size and time are unchanged. It takes about half a second and needs as much free space as the original (about 220 MB).

Set `APH_MENU_ARCHIVE` to the prepared file when running the player through its usual entry point. The player validates the archive header before booting the guest and redirects read-only opens of `packed/game/global_cached.psarc`. Original stat, installation and write paths retain the owner's game files. Leave the variable unset to use the original archive.

The menu hooks support BCUS98124 NA disc 1.00 and update 1.20. The bundled action payload contains only the adjacent owned AS2 source compiled into AVM1 actions. Game artwork and movies are supplied by the owner's archive.
