# Aphelion 1.0

These notes cover all of 1.0. What changed since: [1.0.1](RELEASE-NOTES-1.0.1.md), [1.0.2](RELEASE-NOTES-1.0.2.md), [1.0.4](RELEASE-NOTES-1.0.4.md), [1.1.0](RELEASE-NOTES-1.1.0.md).

Aphelion plays Ratchet & Clank Future: A Crack in Time (USA, BCUS98124, update 1.20) as a native game on macOS, Windows, Linux, Android and iPhone or iPad. It's built on Perihelion, a static recompiler for PlayStation 3 games: the launcher turns your own copy of the game into a program for your computer, so the release contains no game code or data and no PlayStation keys. While setting up it downloads update 1.20 from Sony's servers, and reads the keys that update and one system file on your disc need from the public source code of the emulator RPCS3 on GitHub. Setup is in [INSTALL.md](INSTALL.md).

## What's in 1.0

- The whole game on update 1.20, played the way it looked on the PS3 (Classic).
- Higher internal resolution, aspect ratios from 16:9 to 32:9 and stretch, field of view, presentation modes (low latency, VSync, newest frame, variable refresh), frame pacing and an FPS counter (F3).
- Controllers on every platform with PlayStation or Xbox button prompts, keyboard and mouse with remappable keys, and touch controls on Android.
- DualSense extras, off until you turn them on in Settings, Controls: adaptive triggers, the controller's speaker, haptic feedback and the light bar.
- Quality-of-life options: skippable intro and cutscenes, quicker starts, sprint, camera distance, the helmet toggle and more, all off unless you turn them on.
- Every setting is in one Settings menu, the game's own options included, in its main menu and pause menu, for a controller, keyboard, mouse or touch, with saves backed up before every start.
- A battery saver for laptops and phones that holds the game at 60 FPS.
- Android: an app with touch controls and controller support. It takes a game file your computer makes with Help > Make the game file for Android, and your own copy of the game.
- iPhone and iPad: built on a Mac with `aphelion build --ios` and installed with your own signing, with touch controls and controller support.

## Not in 1.0 yet

- The Remastered look (new lighting, ray tracing, water, foliage, effects and higher-detail models) isn't ready and is hidden. It's planned for 2.0.
- HDR output is hidden until it has been checked on an HDR display.
- The European disc and the 1.00 version without the update aren't supported.

## Known issues

- The first start of each area builds shaders, which can cause brief stutters the first time through.
- Once in a while the game stops for about a seventh of a second in the middle of play. It's rare, and the cause isn't known yet.
- The settings Aphelion adds are in English only, whatever language the game is in.
- On Android the game has only been played on a phone with an Adreno graphics chip (Qualcomm Snapdragon). On chips without BC texture support, which includes most Mali ones (such as Google Pixel 6 to 9 and many MediaTek phones), 1.0.0 left most of the picture black. 1.0.1 fixes that, checked on a Mac made to behave like such a chip but not yet on a phone with one.
- On Android, sound could crackle when the game ran under 60 FPS; 1.0 includes a fix that still needs more phones to confirm it.
- If your computer is busy with other programs, sound can crackle or slow down for a moment, even when the game itself runs smoothly. Closing heavy programs may help.
- The iPhone and iPad version has never run on a real device, only in simulated environments. Please report what you find.
- On iPhone and iPad the game stops its graphics work while you're in another app and carries on when you come back. That's checked in the iOS Simulator, not yet on a device. iOS can still close any app left in the background to free memory, so save before a long break.
- Building the game on Windows was tested step by step (setup, download, the game conversion, install and play under Wine, with the compile step run from the same kit on a Mac), but not yet in one go on a real Windows PC. If `aphelion build` stops on Windows, please report it.
- Linux was tested from the disc image to playing on Ubuntu 24.04, with the released file, but in an emulated x86-64 machine on a Mac with software graphics, not on a real PC with a graphics card. That machine reports no AVX2, so it made and played the build for older processors; the usual build for newer ones hasn't run on real x86 hardware. If the game says your processor is too old, please report it.
- Builds on Windows and Linux are new: please report anything that goes wrong, with the log (Help > Logs in the launcher) and without game files, keys or saves.

## Thanks

Aphelion builds on RACiT by HighDrexler and the projects listed in [CREDITS.md](../CREDITS.md).
