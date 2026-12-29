# Installing and playing Aphelion 1.0

Aphelion plays Ratchet & Clank Future: A Crack in Time (USA disc, BCUS98124) with its 1.20 update, rebuilt as a native game for your computer. The download is only the launcher: it builds the game on your own machine from your own copy, so you need your own copy of the game.

## What you need

- **The game**: your own copy of the USA disc, as an `.iso` (a Redump image also needs its key: a small `.dkey` file, or the zip it came in), a `.zip` of the disc folder, or the folder itself. The European disc isn't supported.
- **An internet connection**, once, for the files set up gets and the build tools.
- **Free space**: about 6 GB for the build, and 22 GB more when the game is copied in from an `.iso` or `.zip`. A dumped folder is used where it is.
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

It contacts two places, and only after you press it or add the update yourself:

- **Sony's servers**, for update 1.20, the file a PS3 downloads for this game. Not when you have added that file yourself.
- **GitHub**, for two files of the public source code of [RPCS3](https://github.com/RPCS3/rpcs3), the PS3 emulator. The update and the system file are locked, and Aphelion has no PlayStation keys in it. It reads the ones these two files need from there. They are kept in memory only, never saved or logged.

Aphelion sends nothing about you. As with any download, those servers see your internet address. The PS3 system file, `libsre.prx`, comes from the system software on your own disc (`PS3_UPDATE/PS3UPDAT.PUP`, version 3.01). Some copies are made without that folder: set up then asks for `PS3UPDAT.PUP` or the disc's `.iso`. Your own files are only read, never changed.

### Adding the files yourself

Press **Add them yourself** in Set up, or drop the files on the window at any time. A file you add is used instead of a downloaded one.

Files go in as Sony sends them. Nothing has to be installed or decrypted in RPCS3 first, but Aphelion still reads the keys from GitHub, so it needs a connection for a moment.

- **Update 1.20**: the `.pkg` file (14.6 MB, its name ends in `A0120-V0101-PE.pkg`), or the `BCUS98124` folder it installs into (`dev_hdd0/game/` on the PS3 and in RPCS3).
- **The PS3 system file**: `PS3UPDAT.PUP` from the `PS3_UPDATE` folder of your disc, or the disc's `.iso`. It has to be version 3.01, the disc's own.

Files you have decrypted already work too: the update's `EBOOT.elf`, and `libsre.prx`.

## Android

Aphelion plays on 64-bit phones and tablets with Android 10 or later. Every way needs your own copy of the game.

### With only your phone (versions after 1.0.3)

Apps newer than 1.0.3 get update 1.20 themselves, so nothing has to be decrypted on a computer. In 1.0.3 and older, add the update's files as described [below](#with-the-games-program-built-in-103).

You need Android 10 or later on a 64-bit phone, your own copy of the game on the phone or its card, an internet connection once, and space: the game takes about 25 GB in the app. An `.iso` or `.zip` stays as it is while it is copied in, so it needs room for both. A game folder can be used where it is, with no copy.

1. Install the app from the [latest release](https://github.com/petralithic/aphelion/releases/latest): `snapdragon` for a recent Snapdragon, `mali-armv9` for a Dimensity 9000 or newer, `generic` for everything else, Helio chips like the G99 included. Android asks once to allow installing it.
2. Open Aphelion and press **Set up**.
3. Press **Get the update**. It downloads 14.6 MB from Sony's servers and gets it ready, with keys it reads from RPCS3's public source code and doesn't keep, as on a computer (see [What Get the files does](#what-get-the-files-does)). On mobile data it asks first. You can leave the app meanwhile, and if it is cut short it carries on from where it was. If the download doesn't work where you are, press **Add the files yourself** and choose the update's `.pkg` file: then only the keys are fetched.
4. Open **The game** and add your copy:
   - an `.iso`: press **Choose file**. If it is locked, Aphelion then asks for its `.dkey`, or the `.zip` the key came in. An `.iso` that isn't locked needs no key.
   - a `.zip` of the disc: press **Choose file**.
   - a folder: press **Choose folder** and pick the one with `PS3_GAME` in it, or press **Use it where it is**.
   - a `.7z`: unpack it first, with an app that opens .7z files.
5. When every step is done, press **Play**.

Android doesn't let an app open the Download folder itself. An `.iso` or `.zip` in it can be chosen. Move a game folder into a folder of its own first, then choose that one.

What a phone can't do:

- **Read the disc.** Your copy has to be made on a computer or a PS3, then put on the phone.
- **Make the game file**, in the app without the game's program in it (`Aphelion-...-android.apk`). That app asks for the file in Set up, and a computer makes it: see [With a game file from your computer](#with-a-game-file-from-your-computer-102).

### With the game's program built in (1.0.3)

Nothing has to be built on a computer. The app has the game's program in it, translated for phones, and none of the game's own files: you add those.

1. Install one app from the [Android 1.0.3 page](https://github.com/petralithic/aphelion/releases/tag/android-v1.0.3). If you aren't sure which, take `generic`.
   - `generic`: any 64-bit phone.
   - `snapdragon`: recent Snapdragon phones.
   - `mali-armv9`: phones with a newer ARMv9 chip and Mali graphics, such as a Dimensity 9000. It crashes on Snapdragon and on older Mali phones, Helio G99 included.
2. Copy these to the phone or its card:
   - your game: an `.iso` (with its `.dkey` if it is encrypted), a `.zip` or the folder
   - update 1.20: the `BCUS98124` folder from `dev_hdd0/game` on your PS3 or in RPCS3
   - `EBOOT.elf`: the update's `EBOOT.BIN`, decrypted on a computer with RPCS3 (Utilities > Decrypt PS3 Binaries). Only 1.0.3 and older need this and the update folder: later versions [get the update themselves](#with-only-your-phone-versions-after-103)
3. Open Aphelion, press **Set up** and add them. Adding the game copies about 25 GB into the app; **Use it where it is** reads it from where you put it instead.
4. Press **Play**.

It installs over the 1.0.2 app, and your game, saves and settings stay.

### With a game file from your computer (1.0.2)

You need two things on the phone: the Aphelion app, and a **game file** your computer makes from your own copy of the game. The app has nothing of the game in it. The game file holds the game's program made for phones, which is why each player makes their own.

**On your computer** (Windows, Mac or Linux):

1. Set up Aphelion and build the game, as above.
2. Press **Help > Make the game file for Android**. The first time, it asks you to accept Google's Android SDK License and downloads Google's compiler (about 1 GB). Making the file takes from a few minutes to an hour, depending on the computer.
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

An iPhone can't build the game either, and the App Store can't carry it, so the iPhone and iPad version is built on a Mac and you install it yourself. You need an Apple Silicon Mac with Xcode (from the App Store, opened once), an iPhone or iPad on iOS 17 or later, and about 25 GB free on it for the game. The game hasn't been run on a device yet; expect to need 8 GB of memory (iPhone 15 Pro and later, M-series iPads).

1. On the Mac, set up and build the game as above once (the iOS build reuses its lift), then run `aphelion build --ios`. It downloads SDL and MoltenVK (about 50 MB, once) and leaves `Aphelion.app` and `Aphelion.ipa` in the data folder's `ios/`. Your update 1.20 goes in the app, so there is less to add on the phone. **Keep an app with the update in it to yourself**: it holds Sony's files from your copy. `--without-update` leaves the update out, and the app then gets it itself.
2. Install it with your own Apple ID, one of these ways:
   - **SideStore or AltStore**: add `Aphelion.ipa`. They sign it with your Apple ID; a free Apple ID has to refresh it every 7 days. Turn on the increased memory limit for the app (SideStore: GetMoreRam), or the game may be closed for using too much memory.
   - **Xcode**: sign it yourself with `aphelion build --ios --sign "Apple Development: you@example.com (TEAMID)" --profile Aphelion.mobileprovision`, then `xcrun devicectl device install app --device DEVICE Aphelion.app`. The profile needs the app ID `dev.aphelion.acit` (or pass `--bundle-id`) with the Extended Virtual Addressing and Increased Memory Limit capabilities.
3. Open Aphelion. It shows one step at a time:
   - **Update 1.20** is done already when it came with the app. If not, press **Get the update**: it downloads 14.6 MB from Sony's servers and gets it ready, as on a computer (see [What Get the files does](#what-get-the-files-does)). On mobile data it asks first. Stop keeps what was downloaded, and it carries on by itself when you come back to the app or the connection does.
   - **The game**: press **Choose file** for an `.iso` or a `.zip` of the disc, or **Choose folder** for the one with `PS3_GAME` in it, on the phone or on a USB drive. If the `.iso` is locked, choose it and its key together (the `.dkey`, or the small `.zip` the key came in). The screen stays on while it copies about 25 GB in. Keep the app open; if it is stopped, **Carry on** copies the files that are left.
4. Press **Play**. From then on the game starts by itself when you open the app. Touch controls appear when no controller is connected; a paired controller works too. Saves are in `dev_hdd0/home/00000001/savedata` in the app's folder, where the Files app can back them up.

An `.iso` or `.zip` that is already on the phone needs room for both it and the copy. To need the room only once, choose it on a USB drive, or put the disc's `PS3_GAME` folder straight into Aphelion's own folder: in the Files app under **On My iPhone > Aphelion**, or from a Mac in Finder (your iPhone > Files > Aphelion). An update folder `BCUS98124` with its decrypted `EBOOT.elf` in `USRDIR` can go in `dev_hdd0/game/` there too. Aphelion sees them when you open it again.

The iOS Simulator build (`aphelion build --ios-simulator`) is for development: it starts and loads saves on the Mac without a device, but the Simulator's GPU can't draw the game's scenes (no base-vertex draws), so play needs a real iPhone or iPad.

## Settings and controls

- The game's settings are in the game: choose Settings in its main menu or pause menu, where the PS3 game had Options (F1 opens them too). The rest is in the launcher's Settings: window mode, sprint, the helmet, Mr. Zurkon, aim assist, keys and controller buttons.
- F3 cycles the FPS counter.
- Controllers work on every platform; touch controls appear on Android when no controller is connected.

## Where your files are

Everything lives in the folder the launcher sits in: `data/` (your game files and saves), `builds/`, `mods/` and `backups/`. Keep the launcher in a folder of its own (not Downloads) and move the whole folder if you move it.

## Known issues

See the release notes. Report problems on the project's issue tracker with the log (Help > Logs in the launcher). Never attach game files, keys or saves.
