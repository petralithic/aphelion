# Installing and playing Aphelion 1.0

Aphelion plays Ratchet & Clank Future: A Crack in Time (USA disc, BCUS98124) with its 1.20 update, rebuilt as a native game for your computer. The download is only the launcher: it builds the game on your own machine from your own copy, so you need your own copy of the game.

## What you need

- **The game**: your own copy of the USA disc, as an `.iso` (a Redump image also needs its key: a small `.dkey` file, or the zip it came in), a `.zip` of the disc folder, or the folder itself. The European disc isn't supported.
- **An internet connection**, once, for the files set up gets and the build tools.
- **Free space**: about 12 GB for the build, and 22 GB more when the game is copied in from an `.iso` or `.zip`. A dumped folder is used where it is.
- **A computer** with a Vulkan graphics card (Windows, Linux) or any Apple Silicon Mac with macOS 14 or later.

## Set up

1. Download Aphelion for your system from the release page, unpack it into a folder of its own, and open the launcher.
   - **macOS**: open `Aphelion.app`. The first time, macOS blocks it. Close the warning, open System Settings > Privacy & Security and press Open Anyway. Building also needs Apple's free Command Line Tools: when they are missing, the launcher says so and opens Apple's installer.
   - **Windows**: open `Aphelion Launcher.exe`. If SmartScreen stops it, press More info > Run anyway.
   - **Linux** (x86-64, glibc 2.35 or newer, such as Ubuntu 22.04 or Debian 12): run `aphelion-launcher`. You need your GPU's Vulkan driver (Mesa or NVIDIA) and the Vulkan loader, SDL2 with its development files, libudev and libxkbcommon with its X11 part. On Debian and Ubuntu: `sudo apt install libvulkan1 mesa-vulkan-drivers libsdl2-dev libudev1 libxkbcommon0 libxkbcommon-x11-0`. The compiler comes with the build.
2. Press **Set up** and drop your disc on the window. Aphelion works out what it is and says if something is missing.
3. Press **Get the files**. Aphelion downloads update 1.20 from Sony's servers (15 MB), takes one PS3 system file from your disc, and prepares both. See [What Get the files does](#what-get-the-files-does).
4. Press **Build the game**. The first build downloads its tools (about 100 MB, once). You can stop it and carry on later.
5. Press **Play**. The first start prepares the game's graphics at the title screen, so give it a few minutes. Your saves are backed up before every start.

### What Get the files does

It contacts two places, and only after you press it:

- **Sony's servers**, for update 1.20, the file a PS3 downloads for this game.
- **GitHub**, for two files of the public source code of [RPCS3](https://github.com/RPCS3/rpcs3), the PS3 emulator. The update and the system file are locked, and Aphelion has no PlayStation keys in it. It reads the ones these two files need from there. They are kept in memory only, never saved or logged.

Aphelion sends nothing about you. As with any download, those servers see your internet address. The PS3 system file, `libsre.prx`, comes from the system software on your own disc (`PS3_UPDATE/PS3UPDAT.PUP`, version 3.01). Some copies are made without that folder: set up then asks for `PS3UPDAT.PUP` or the disc's `.iso`. Your own files are only read, never changed.

### Adding the files yourself

Press **Add them yourself** in Set up, or drop the files on the window at any time. A file you add is used instead of a downloaded one.

- **Update 1.20**: the `BCUS98124` folder the update installs into (`dev_hdd0/game/` on the PS3 and in RPCS3).
- **The update's `EBOOT.elf`**: the update's `EBOOT.BIN`, decrypted. RPCS3 does this: Utilities > Decrypt PS3 Binaries.
- **`libsre.prx`**: from the PS3 system software (`dev_flash/sys/external/libsre.sprx`), decrypted the same way.

## Android

There are two ways to play on a phone or tablet (64-bit, Android 10 or later). Both need your own copy of the game.

### With the game's program built in (1.0.3)

Nothing has to be built on a computer. The app has the game's program in it, translated for phones, and none of the game's own files: you add those.

1. Install one app from the [Android 1.0.3 page](https://github.com/petralithic/aphelion/releases/tag/android-v1.0.3). If you aren't sure which, take `generic`.
   - `generic`: any 64-bit phone.
   - `snapdragon`: recent Snapdragon phones.
   - `mali-armv9`: recent phones with an ARMv9 chip and Mali graphics. It crashes on Snapdragon.
2. Copy these to the phone or its card:
   - your game: an `.iso` (with its `.dkey` if it is encrypted), a `.zip` or the folder
   - update 1.20: the `BCUS98124` folder from `dev_hdd0/game` on your PS3 or in RPCS3
   - `EBOOT.elf`: the update's `EBOOT.BIN`, decrypted on a computer with RPCS3 (Utilities > Decrypt PS3 Binaries)
3. Open Aphelion, press **Set up** and add them. Adding the game copies about 25 GB into the app; **Use it where it is** reads it from where you put it instead.
4. Press **Play**.

It installs over the 1.0.2 app, and your game, saves and settings stay.

### With a game file from your computer (1.0.2)

You need two things on the phone: the Aphelion app, and a **game file** your computer makes from your own copy of the game. The app has nothing of the game in it. The game file holds the game's program made for phones, which is why each player makes their own.

**On your computer** (Windows, Mac or Linux):

1. Set up Aphelion and build the game, as above.
2. Press **Help > Make the game file for Android**. The first time, it asks you to accept Google's Android SDK License and downloads Google's compiler (about 1 GB). Making the file takes from ten minutes to a few hours, depending on the computer.
3. Copy the file, whose name ends in `personal-do-not-share.aphgame`, to your phone. Keep it to yourself, and only ever add one you made: it is a program the app runs.

**On your phone** (64-bit, Android 10 or later):

1. Install `Aphelion-...-android.apk` from the [download page](https://github.com/petralithic/aphelion/releases). Android asks once to allow installing it.
2. Copy your game to the phone or its card: an `.iso`, a `.zip` or the folder. Update 1.20 comes with the game file, so you don't add it again.
3. Open Aphelion, press **Set up**, choose the game file, then the game. Adding the game copies about 25 GB into the app; **Use it where it is** reads it from where you put it instead.
4. Press **Play**. Your saves are backed up before every start.

Play shows the starting screen at once and says what it is doing. Aphelion checks the files and asks your other devices for their saves while its home screen is open, so Play has little left to do. It waits at most a second for another device; if that one is off, the game starts anyway and the saves sync the next time both are on.

To update, install the newer app over the old one. Your game, saves and settings stay. If the app then says your game file doesn't fit, update Aphelion on your computer and make the file again.

If you built your own app with an earlier version (its name ends in `personal-do-not-share.apk`), it is signed with your own key, so the app from the download page can't install over it. Export your saves first (**Saves > Export**), uninstall the old one, install the new one and import them. You can also go on making your own app: `aphelion build --android`.

## iPhone and iPad

An iPhone can't build the game either, and the App Store can't carry it, so the iPhone and iPad version is built on a Mac and you install it yourself. You need an Apple Silicon Mac with Xcode (from the App Store, opened once) and an iPhone or iPad on iOS 17 or later. The game hasn't been run on a device yet; expect to need 8 GB of memory (iPhone 15 Pro and later, M-series iPads).

1. On the Mac, set up and build the game as above once (the iOS build reuses its lift), then run `aphelion build --ios`. It downloads SDL and MoltenVK (about 50 MB, once) and leaves `Aphelion.app` and `Aphelion.ipa` in the data folder's `ios/`.
2. Install it with your own Apple ID, one of these ways:
   - **SideStore or AltStore**: add `Aphelion.ipa`. They sign it with your Apple ID; a free Apple ID has to refresh it every 7 days. Turn on the increased memory limit for the app (SideStore: GetMoreRam), or the game may be closed for using too much memory.
   - **Xcode**: sign it yourself with `aphelion build --ios --sign "Apple Development: you@example.com (TEAMID)" --profile Aphelion.mobileprovision`, then `xcrun devicectl device install app --device DEVICE Aphelion.app`. The profile needs the app ID `dev.aphelion.acit` (or pass `--bundle-id`) with the Extended Virtual Addressing and Increased Memory Limit capabilities.
3. Copy your game into the app: in the Files app, open **On My iPhone > Aphelion** and put your disc's `PS3_GAME` folder there, and update 1.20's `BCUS98124` folder (with the decrypted `EBOOT.ELF` in its `USRDIR`) in `dev_hdd0/game/`. Or open Aphelion and use its import buttons, which copy the folders in for you.
4. Open Aphelion. It checks the files and starts the game. Touch controls appear when no controller is connected; a paired controller works too. Saves are in `dev_hdd0/home/00000001/savedata`, where the Files app can back them up.

The iOS Simulator build (`aphelion build --ios-simulator`) is for development: it starts and loads saves on the Mac without a device, but the Simulator's GPU can't draw the game's scenes (no base-vertex draws), so play needs a real iPhone or iPad.

## Settings and controls

- The game's settings are in the game: choose Settings in its main menu or pause menu, where the PS3 game had Options (F1 opens them too). The rest is in the launcher's Settings: window mode, sprint, the helmet, Mr. Zurkon, aim assist, keys and controller buttons.
- F3 cycles the FPS counter.
- Controllers work on every platform; touch controls appear on Android when no controller is connected.

## Where your files are

Everything lives in the folder the launcher sits in: `data/` (your game files and saves), `builds/`, `mods/` and `backups/`. Keep the launcher in a folder of its own (not Downloads) and move the whole folder if you move it.

## Known issues

See the release notes. Report problems on the project's issue tracker with the log (Help > Logs in the launcher). Never attach game files, keys or saves.
