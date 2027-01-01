# Credits and sources

Aphelion is GPL-3.0-or-later, so code from these GPL-3, MIT and Apache-2.0 projects can come in. Keep each one's copyright notice in the files that came from it, and add a row here when code from a new project lands.

| Project | License | What we use or study |
| --- | --- | --- |
| [sp00nznet/ps3recomp](https://github.com/sp00nznet/ps3recomp) | MIT | The PS3 runtime and lifter that A Crack in Time's port runs on. Ported to Rust piece by piece. |
| [HighDrexler/RACiT](https://github.com/HighDrexler/RACiT) | MIT | A Crack in Time's game glue, hooks, launcher and our own Mac, perf and 1.20 work. Into the Nexus's mapper base and its list of relocatable SPU modules (`games/nexus/game.toml`) and part of its SPU entry points (`games/nexus/scripts`). The Lua, SPU and GCM facts in `games/tod/game.toml` and `games/qfb/game.toml` come from its `tod/` and `qfb/` (MIT, Tools of Destruction Recompiled contributors), as does cutting out linker stubs (`acit-lift/src/toc_stubs.rs`). Its notes on Tools of Destruction's weapon slots helped map Quest for Booty's save (`docs/save-format-qfb.md`). |
| [Barlow](https://github.com/jpt/barlow) by Jeremy Tribby | SIL Open Font License 1.1 | The launchers' fonts (Barlow and Barlow Condensed), built into the desktop and Android ones; the license is in `crates/launcher-gui/assets/fonts/OFL.txt` and inside the APK. |
| [Re-TeRo17/ratchet-tod-recomp](https://github.com/Re-TeRo17/ratchet-tod-recomp) | MIT | Tools of Destruction's recomp, which RACiT's `tod/` builds on. |
| [vagenam/nexus-recomp](https://github.com/vagenam/nexus-recomp) | MIT | Into the Nexus recomp. The executable hash and the Lua, watchdog, SPU and GCM addresses in `games/nexus/game.toml` are its. |
| [AsobiCodes/rac-rs](https://github.com/AsobiCodes/rac-rs) | GPL-3.0-or-later | Rust PS2 Ratchet & Clank 1 translation: formats, engine and game crates. |
| [AsobiCodes/rac-rs-launcher](https://github.com/AsobiCodes/rac-rs-launcher) | GPL-3.0 | Rust launcher. |
| [sneid1/ratchet3-pc-remaster](https://github.com/sneid1/ratchet3-pc-remaster) | GPL-3.0-or-later | Rust PS2 EE translator, runtime and formats for Up Your Arsenal. |
| [OpenRAC](https://github.com/OpenRAC) rac1, rac2, rac3 decomps | GPL-3.0 | Symbols, structures and behavior for the PS2 games. |
| [ran-j/PS2Recomp](https://github.com/ran-j/PS2Recomp) | GPL-3.0 | PS2 recompiler design and runtime. |
| [chaoticgd/wrench](https://github.com/chaoticgd/wrench) | GPL-3.0 | PS2 asset and level formats. |
| [RoyalAce22/CellGov](https://github.com/RoyalAce22/CellGov) | MIT / Apache-2.0 | Deterministic Rust PPU/SPU interpreter for checking recompiled output. |
| [jorjbarbosa/ferrum-recomp](https://github.com/jorjbarbosa/ferrum-recomp) | Apache-2.0 | PowerPC to Rust translation structure. |
| [encounter/powerpc-rs](https://github.com/encounter/powerpc-rs) | Apache-2.0 | PPC64 decoder. |

RPCS3 (<https://github.com/RPCS3/rpcs3>, GPL-2.0) is where the launcher reads, while setting up, the key values that open the player's own update 1.20 and system software. None of them, and none of its code, is in this repository or a release. What opens the files (`crates/game-prep/src/prepare`) was written from the PS3 developer wiki's format pages.

Can't be copied in: RPCS3 and anything else that's GPL-2.0-only (incompatible with GPL-3). Read for behavior only.
