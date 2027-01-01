# Aphelion 1.1.0

Your saves now follow you between devices, older phones have a graphics preset of their own, and the game takes less work to run. On a Mac with an M1 Pro, two levels went from 135 to 146 and from 73 to 83 frames a second between two builds of 1.1.

## New

- **Tools of Destruction, Quest for Booty and Into the Nexus** are in the launcher on computers, next to A Crack in Time. Add your own disc, press Build, then Play. They are marked **Early version**: they start, load, save and play, but nobody has finished one with Aphelion yet.
  - The discs: Tools of Destruction BCUS98127 (USA), Quest for Booty BCES00301 (Europe), Into the Nexus BCUS99245 (USA). Other regions aren't supported yet.
  - The Android app plays A Crack in Time.
- **Your saves follow you between devices by themselves.**
  - Open Aphelion on two devices on the same Wi-Fi and they pair, with no code. If both have saves, each asks once whether the other is yours.
  - A new device is always announced. Saves lists them, and can remove one or turn this off. Anyone on the network with Aphelion open could be paired this way, so turn it off on a network you share with strangers.
  - On a computer, a small helper keeps saves in step while the game is closed. It starts with the computer once a device is paired, and Sync in the background turns it off. On Android, saves are sent after you play.
  - Home says before Play whether you have the latest saves.
  - If your other devices are usually off, Aphelion can also keep a copy in your own Google Drive, iCloud Drive or Dropbox.
  - Codes still work, for guest Wi-Fi that keeps devices apart.
- **Auto save while you play,** every 3 minutes besides the game's own saves at checkpoints. Loading still starts at the last checkpoint, with what you had collected. Settings > Gameplay changes how often.
- **Delete saves,** one or several at once, and they stay deleted on your other devices.
- **Graphics picked for your device** the first time you play, from its graphics chip, memory, processor and screen. If you never changed the graphics settings, that happens once after this update too. Anything you set yourself stays, and Settings > Graphics > Graphics preset > Original is the PS3's picture as before.
- **Minimum graphics** for older phones, and a Distant detail setting for how much far scenery is drawn.
- **Heat and battery** is one setting: full speed, or cooler in steps.
- **Hoverboots on touch:** boost by pushing the stick all the way, jumps lean a little toward ramps and pads, and jumping keeps your speed. The camera can turn by itself and the stick can steer by the camera; both are off unless you choose them.
- **Save and load lists on touch** have Back, Delete and Load, and scroll like the rest of your phone.
- **Buttons you hold** can be a toggle instead.
- **Start the game from a shortcut or Steam,** without the launcher's window.
- **Resolution up to 1000%.**
- **Restart Game** takes the settings you changed since you started.
- **Logs** say how warm the device is and where in the game you were, and a phone can send them to your own paired computers.

## Fixed

- **A save could go back to an earlier planet** while keeping newer armor, after syncing.
- **Every second boost on the hoverboots did nothing** when a shoulder button was set to toggle.
- **Timers ran by frames in places.** Cooldowns, effects and waits now last as long at any frame rate.
- **The decrypter's board** tilts properly above 100 fps.
- **The picture could show an old texture or shadow for a moment** when the game changed something between two things it drew.
- **Load with no saves** opens an empty list. On Windows it left the menu dimmed for good.
- **Shaders kept after a crash.** One that was cut off no longer hides the ones after it, so less is prepared again at the next start.
- **Two saves within the same moment,** or a save after the clock went back, could go missing from save sync's shared list.

## Under the hood

Much less of the game runs as imitated PlayStation 3 code. Physics groups, animation, moving parts, cloth, dust, effects, creatures finding their way, the sea and the game's job manager are now written in Rust for your own processor. So is the sound, on every platform. The renderer, and what stands in for the console's extra processors, have no C or C++ of ours left.

## Android

There is one app for every phone now: `Aphelion-1.1.0-android.apk`. It installs over any earlier version.

## Updating

On a computer, the launcher offers this version by itself, or download it below. It builds the game again once. Your game, saves and settings stay. If you unpack the download over an older Aphelion folder yourself, delete the `kit` folder in it first, or the build fails.

## Not tested yet

- **Phones:** how fast it runs, how warm a phone gets and how long a battery lasts haven't been measured. Older phones such as those with a Helio G99 should do better than before, but we can't promise 60 frames a second on them.
- **Graphics picked for your device** was tried on a Mac and on a Windows PC with an RTX 3080. For other chips it goes by their names and memory, so tell us if it picked too much or too little for yours.
- **Save sync** between two devices was tried on computers, not yet between a phone and a computer, or through Google Drive, iCloud Drive or Dropbox.
- **Hoverboots steered by the camera** haven't been shown to help yet, which is why it's off.
- **Speed on Windows and Linux PCs** isn't measured against 1.0.4.
- **Linux** was tried without a real graphics card: it sets up, builds, loads a save and plays, but how fast it runs and how it looks on your card is untested.
- **A long hang in Axiom City,** at the Rendezvous at the plaza checkpoint, was reported once on a phone and we have not been able to repeat it. If you get it, send the log: Settings > Diagnostics > Last game log.
