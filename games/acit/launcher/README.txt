Aphelion 1.0
============

Aphelion plays Ratchet & Clank Future: A Crack in Time (USA disc, update 1.20)
on Windows, macOS and Linux, from your own copy of the game. This download has
no game in it. The launcher builds the game on your computer from your files,
once.

Keep everything in this folder together, in a folder of its own. Your game,
saves and settings are kept here too.

OPEN IT
  Windows   Open "Aphelion Launcher.exe". If Windows warns about an unknown
            app, press More info, then Run anyway.
  macOS     Open Aphelion.app. macOS stops it the first time: close the
            warning, open System Settings > Privacy & Security, and press Open
            Anyway. It needs an Apple Silicon Mac with macOS 14 or later.
  Linux     Run ./aphelion-launcher. It needs SDL2 with its development files,
            a Vulkan driver, libudev and libxkbcommon-x11.

WHAT YOU NEED
  Your own copy of the USA disc: a disc image (.iso) with its key (a small .dkey
  file, or the zip it came in), a .zip, or the folder you dumped. And an internet connection, once.

THEN
  1. Press Set up and drop your disc on the window.
  2. Press Get the files. Aphelion downloads update 1.20 from Sony's servers
     (15 MB) and takes one PS3 system file from your disc. Both are locked.
     Aphelion has no PlayStation keys in it: it reads the ones these two files
     need from the public source code of RPCS3, the PS3 emulator, on GitHub.
     They are kept in memory only, and Aphelion sends nothing about you.
  3. Press Build the game, then Play. A build can be stopped and carried on
     later.

BY HAND
  You can add the files yourself instead, with Add them yourself in Set up:
  update 1.20 (the folder BCUS98124 it installs into), EBOOT.elf (the update's
  EBOOT.BIN, decrypted with RPCS3) and libsre.prx (from the PS3's system
  software, decrypted with RPCS3). "How do I get this?" explains each one.

IN THE GAME
  F1, or Settings in the pause menu, has every setting. F3 shows the frame rate.

SOMETHING IS WRONG?
  Help in the launcher has the common problems and the logs. Reports go to
  github.com/petralithic/aphelion/issues. Never attach game files, keys or
  saves.

Aphelion is free software (GNU GPL, version 3 or later), built on RACiT by
HighDrexler and other projects: see CREDITS.md on the project's page. It is not
made or endorsed by Sony or Insomniac Games.
