# Aphelion 1.0.4

Three rare freezes are fixed, the frame rate has no limit unless you pick one, and Settings speaks the game's languages. **Every platform has the same version again:** Windows, Mac, Linux and Android are all 1.0.4. The 1.0.3 before it was for Android only.

## Fixed

- **The game could freeze on one picture, or drop to about 4 fps,** and stay there until you restarted it.
- **Two more rare freezes.** They were in every version so far. On computers and phones with an ARM chip, a part of the game could fall asleep just as it was being woken, and never wake up. On any computer, a very busy moment could freeze the game for two seconds and then lose some of the picture.
- **A stuck piece of work could keep one processor core busy** until you quit.
- **Wrong shapes.** In rare cases something was drawn with another object's corners.
- **Slow on Windows and Linux PCs.** Some of the game's background work took far longer there than it should. A busy scene went from 48 to 80 fps on a Ryzen 9 5900X with an RTX 3080. That compares two of our test builds, so your gain over 1.0.2 may be smaller.
- **Particles that flew the wrong way.** In some levels, Valkyrie Fleet for one, sparks and other effects left in the wrong direction.
- **Full screen on a scaled Windows screen is sharp.** On a 4K screen at 250% the game was drawn at 1536x864 and stretched.
- **The launcher rests while it is minimised on Windows.** It kept a whole processor core busy.
- **Synced saves keep their date on Windows.** They used to get the date they arrived, so the list showed the wrong time and Continue could load the wrong save.
- **Saves are written to the disk before the old one is replaced.** If the power goes or the disk is full at the wrong moment, you keep the save you had, and a folder that can't be made is reported instead of ignored.

## New

- **Frame rate** has no limit unless you pick one. It stopped at 60 before. You can pick 30 to 240 or Match the screen, and a limit you already picked stays. Phones and fanless Macs run hotter this way, so pick Automatic (cooler) if yours gets too warm.
- **Pair two devices for save sync without a code** when they're on the same network. Open Settings, Saves, on both, pick the other one and check that both show the same three words.
- **Settings in your language.** The Settings menu is in French, Spanish, German, Italian and Dutch, following the game's language. The translations are ours, so tell us when one reads oddly.
- **Bring your own copy of the update.** If you already have update 1.20 as Sony's `.pkg` file, or the folder it installs into, set-up takes either one on computers and Android. Nothing has to be decrypted first, but you still need to be online for a moment, because the keys come from GitHub.
- **The launcher closes** 15 seconds after the game starts, instead of staying open and minimised. Open it again to stop a game that hangs. To keep it open, change `while_playing` to `stay` in `launcher.ini`.
- **Clearer set-up.** If your copy of the game is missing the PS3 system file, set-up now says so, with its name, where it is on the disc and which version it has to be.
- **A quicker first build.** Your computer no longer compiles thousands of pieces of data as if they were code.

## Android

The app gets update 1.20 by itself now, so you only add your own copy of the game and never need a computer to decrypt anything. It installs over any earlier version.

| Your phone | File |
|---|---|
| Not sure, or anything 64-bit. All Helio chips, G99 included | `Aphelion-1.0.4-android-generic.apk` |
| A recent Snapdragon | `Aphelion-1.0.4-android-snapdragon.apk` |
| Dimensity 9000 or newer | `Aphelion-1.0.4-android-mali-armv9.apk` |

Having Mali graphics isn't enough for `mali-armv9`: it needs a newer ARMv9 chip, and closes right away on others. `generic` works on all of them.

## Updating

On a computer, the launcher offers this version by itself, or download it below. It builds the game again once. Your game, saves and settings stay.

## Not tested yet

- **Pairing without a code** passes its own tests, but hasn't been tried between two real devices. Pairing with a code is still there if it doesn't find yours.
- **Windows:** tested on a Mac through Wine, not on a real Windows PC. Set-up, starting the game, loading a save and playing worked. The step where your PC builds the game was run on the Mac instead, so tell us if it stops on yours. The sharper full screen on scaled screens hasn't been seen on a PC either.
- **Linux:** tested from set-up to playing, but in a virtual machine. How fast it is on a real PC isn't measured.
- **Android:** the `generic` file was tested on an emulator, not on a phone. Set-up, loading a save, touch controls, leaving the game and coming back, and saving a log all worked. The other two files are the same game built for those chips, and weren't started. How fast it is on a phone isn't measured.
