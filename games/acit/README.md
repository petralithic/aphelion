<h1 align="center">
  <img src="assets/readme/wordmark.svg" alt="Aphelion" width="420">
</h1>

Aphelion plays **Ratchet & Clank Future: A Crack in Time** as a native game on macOS, Windows, Linux and Android. There's an iPhone and iPad build too, but it hasn't run on a real device yet. Aphelion turns the original PS3 code into a program for your machine, using [Perihelion](https://github.com/petralithic/perihelion).

No game files are included, and none ever will be. You need your own dump of the USA disc (`BCUS98124`) with update 1.20. [INSTALL.md](../../docs/INSTALL.md) lists what to dump and how to set it up, and the [release notes](../../docs/RELEASE-NOTES-1.0.md) say what works and what's been tested. To build it from source, see [BUILDING.md](BUILDING.md).

Aphelion is an unofficial project and isn't affiliated with Sony, Insomniac Games or the game's rights holders.

## Settings

The launcher's Settings screen and the in-game menu have the same settings, except Game build (the launcher picks the program before the game starts) and the graphics preset (a shortcut in the menu for settings that are in both). To open the in-game menu, press **F1** (or **Esc** when keyboard and mouse play is off), or **L3+R3** on a controller. On Android, hold Select. Changes made in either place are saved to the same `settings.txt`, so the other one sees them too. Each setting is a `NAME=value` line in that file if you'd rather edit it by hand. The names are in the tables below.

**Quit Game**, at the bottom of every page of the in-game menu, ends the game the same way closing the window does. Pick it twice (the second time confirms). A save the game is writing at that moment finishes first, and no new one starts; progress since your last save is lost, as on the console.

The game's own menus have a **QUIT GAME** row too: the pause menu (START, or Esc with keyboard and mouse) between LOAD and MAIN MENU, and the main menu where you load a save, between OPTIONS and DELETE. Picking it opens the in-game menu on Quit Game to confirm; Back returns to the game's menu. These rows come with the prepared menus that show keyboard keys (on by default everywhere, Android included; `APH_MENU_KEYCAPS=0` turns both off), and the label is English in every language.

**Restart Game**, next to Quit Game in the in-game menu and as a **RESTART GAME** row above QUIT GAME in the pause menu, quits the same way and then starts the game again, with the same settings file and launch options, back to the title screen. It also asks for a second press to confirm, and progress since your last save is lost. On Android the game closes and the launcher starts it again once it has gone.

### Display

| Setting | Name in settings.txt | Default | What it does |
| --- | --- | --- | --- |
| Display mode | `APH_DISPLAY_MODE` | Windowed | Windowed, borderless fullscreen or exclusive fullscreen. On 144 or 165 Hz monitors exclusive fullscreen switches the display to 120 Hz so every frame shows for the same time. Borderless and fullscreen use the chosen monitor's size. F11 or Alt+Enter toggles fullscreen. |
| Window size | `APH_WINDOW_SIZE` | Default | Starting window size, from 1280x720 to 3840x2160. |
| Monitor | `APH_MONITOR` | Main display | Which display the game opens on, listed by name and resolution from SDL (on Android, connected HDMI or USB-C external displays via `DisplayManager`; hidden when no external display is connected). Saved per profile; falls back to the main display if the saved display is disconnected. Takes effect at the next start. |
| Use display's best mode | `APH_BEST_MODE` | Off (`0`) | In borderless or exclusive fullscreen, switches the chosen display to its highest refresh rate at native (largest) resolution (for displays and projectors that advertise 1080p60 as preferred while supporting 3840x2160 at 120 Hz), and restores the previous display mode on exit. On Android, requests the display's highest-resolution highest-refresh `Display.Mode` via `preferredDisplayModeId` and restores it on exit. `0` is off, `1` is on. |
| Presentation | `APH_PRESENT_MODE` | Low latency on a Mac, Newest frame elsewhere | `immediate` (Low latency): each frame as soon as the screen can take it, with the fewest swapchain images; may tear in fullscreen without G-Sync/FreeSync. `vrr` (Variable refresh): VSync with the frame rate held a few frames under the screen's refresh (120 Hz: 116, 144: 139, 240: 232) so a G-Sync, FreeSync, Adaptive-Sync or ProMotion screen follows every frame. `fifo` (VSync): waits for each refresh. `mailbox` (Newest frame): the latest finished frame at each refresh, no tearing; on a Mac (MoltenVK) it works as VSync. In a macOS window every mode is held to the refresh; Low latency there shows frames about 8 ms sooner than VSync or Newest frame. |
| Aspect ratio | `APH_ASPECT` | native | The picture's shape: `native` (the window's or screen's), `16:9`, `16:10`, `21:9`, `32:9`, or `stretch`. The 3D view widens to it (Hor+; narrower than 16:9 adds height instead), so nothing is stretched; `stretch` fills the window with the 16:9 picture. The old `keep` reads as 16:9. Pre-rendered movies keep their 16:9 shape with bars. |
| Cutscene edge lighting | `APH_CUTSCENE_EDGE_LIGHT` | 0 | `1`: on a screen wider than 16:9, the bars beside 16:9 in-game cutscenes glow with the blurred, dimmed colours of the picture's edges (needs Cutscenes in 16:9). |
| Field of view | `APH_FOV` | 100% | 75% to 150% of the game's own field of view. |
| Camera distance | `APH_CAM_DIST` | 100% | 50% to 200% of the game's camera distance. |

### Graphics

| Setting | Name in settings.txt | Default | What it does |
| --- | --- | --- | --- |
| Graphics preset | (sets the ones below) | | In the in-game menu, sets resolution, filtering and texture quality together. Changing any of them shows Custom. |
| Internal resolution | `APH_RES_SCALE` | 1x (960x704, as on the PS3) | 0.5x to 10x; 4x draws every pixel of a 4K screen. Higher is sharper and costs GPU time and memory; a size the GPU can't draw is lowered. |
| Smooth edges | `APH_SMOOTH_EDGES` | Off | Anti-aliasing (`fxaa`) for jagged edges. The HUD stays sharp. Takes effect at the next start. |
| Upscaling | `APH_UPSCALE` | Bilinear | How the image is scaled to the window: bilinear, sharp (bicubic plus sharpening) or nearest (pixelated). |
| Sharpness | `APH_SHARPNESS` | 50% | Sharpening strength, 0 to 10 (0% to 100%). |
| Bloom | `APH_BLOOM` | On | The glow around bright things, `on` or `off`. Changes right away from the F1 menu. |
| Distant detail | `APH_FAR_DETAIL` | Full | `full`, `less` or `least`. Less leaves out things too small to notice far away and draws the game's simpler scenery there. Minimum uses `least`, Low `less`. |
| Hidden triangles | `APH_TRIANGLE_CULL` | Processor | `1` or `0`. Which chip drops triangles that can't be seen; the picture is the same. `0` leaves them to the graphics chip. |
| Texture quality | `APH_TEX_QUALITY` | High (original) | Medium and low use smaller textures, for GPUs low on memory. Takes effect after a restart. |
| Anisotropic filtering | `APH_ANISO` | Off | 2x to 16x, sharper textures at an angle. |
| Trilinear filtering | `APH_TRILINEAR` | Off | Smoother blending between texture sizes. |

### Performance

| Setting | Name in settings.txt | Default | What it does |
| --- | --- | --- | --- |
| Frame pacing | `APH_PRESENT_PACE` | On on Windows, off elsewhere | Holds each finished frame for a moment so frames reach the screen evenly at 60 Hz, which helps when the frame rate is steady but motion looks jumpy. On Windows it's on by default: without it, frames at a steady 60 fps arrive unevenly and motion judders, and it costs no measurable frame rate there. On macOS, Linux and Android it's off by default, because it can cost frame rate when the GPU side is busy (update 1.20 on some Macs drops from about 60 to about 34 with it on); if motion stutters at a steady frame rate there, try turning it on. A notice points at it once if the frame rate stays uneven with it off. `0` is off, `1` is on. |
| Frame rate | `APH_FPS_CAP` | No limit | The game's frame cap: 30, 40, 60, 90, 120, 144, 165, 240, 360 or 480 fps, `display` (the refresh rate of the display the game starts on, ProMotion included; a 59.94 Hz mode paces at 60) or `unlocked` (no cap). Any other number set in settings.txt is kept and shown. Game speed and sound stay at real time at every cap (USA disc and update 1.20); the console's vblank rate follows the cap. When presents wait for the refresh (VSync, Newest frame on a Mac, every mode in a macOS window) the display's refresh rate is the most it can show, and with Variable refresh a few frames under it; the menu says which holds it. Takes effect at the next start. |
| CPU usage | `APH_CPU_MODE` | Efficient | Maximum keeps worker threads spinning on every core instead of sleeping. Can help on some CPUs, uses more power and heat. |
| Game build | `APH_GAME_BUILD` | Automatic | Windows only. Which program Play starts: the standard one (AVX2 processors) or the one for older processors. Automatic picks by your CPU. |

### Controller

| Setting | Name in settings.txt | Default | What it does |
| --- | --- | --- | --- |
| Bumpers and triggers | `APH_SWAP_SHOULDERS` | As on the PS3 | Swaps L1/R1 with L2/R2. |
| Fire button | `APH_DS_SWAP` | R2 / RT | Fire with R2 (R1 and R2 swapped), or `0` for R1 as on the PS3. |
| Rumble | `APH_DS_RUMBLE` | 100% | Rumble strength, 0 (off) to 100. |
| Aim assist | `APH_AIM_ASSIST` | Auto (touch on, controller & mouse off) | How hard the game's own lock-on pulls shots onto enemies, for touch, controller and mouse. Unset/`auto` turns Strong (175%) on for touch controls and leaves controller and mouse on the game's own values; a percent from `100` to `300` applies to every input (and gives manual-aim weapons like the RYNO and crossbow some pull too); `0` turns it off on every input. The old key `APH_TOUCH_AIM_ASSIST` is still read as an alias, and `APH_AIM_ASSIST_TOUCH` / `APH_AIM_ASSIST_CONTROLLER` / `APH_AIM_ASSIST_MOUSE` override one input at a time. |

Buttons can be remapped in the launcher (`APH_PAD_<BUTTON>` lines).

### Keyboard and mouse

| Setting | Name in settings.txt | Default | What it does |
| --- | --- | --- | --- |
| Play with keyboard and mouse | `APH_KBM` | On | Keyboard and mouse controls. Keys are bindable in the launcher (`APH_BIND_<BUTTON>` lines). The camera takes the mouse on a click in the window, when you come back to the window (Cmd-Tab, Alt-Tab) and when this menu closes, once the game is in play; it lets go when the window loses focus or this menu opens. |
| Mouse sensitivity | `APH_MOUSE_SENS` | 100% | 25% to 400%. |
| Invert mouse Y | `APH_MOUSE_INVERT_Y` | Off | |

### Held buttons

For every input: the mouse, keys, a controller (remapped or not) and the touch controls. Useful on a trackpad, where holding right click while clicking to fire is hard.

| Setting | Name in settings.txt | Default | What it does |
| --- | --- | --- | --- |
| Aim (right click / L2) | `APH_AIM_MODE` | Hold | `hold` or `toggle`. With toggle, one press of aim (right click, or whatever L2 is bound to) turns aim and strafe on and the next press turns it off. It turns off by itself when the game pauses or leaves play (pause menu, map, quick select, a cutscene or a level load), when this menu opens and when the window loses focus. |
| L1 | `APH_L1_MODE` | Hold | The same choice for L1. |
| R1 | `APH_R1_MODE` | Hold | The same choice for R1. |
| R2 | `APH_R2_MODE` | Hold | The same choice for R2. All four work on a controller, the touch buttons and keyboard and mouse, and both launchers show them under Controls. |

### Game

These are on the in-game menu's Game page too. The game reads most of them when it starts, so a change made in the menu says "after restart" until the next start. The save list screen changes at once.

| Setting | Name in settings.txt | Default | What it does |
| --- | --- | --- | --- |
| Language | `APH_LANGUAGE` | The system's language | The disc's own translations: `en`, `fr`, `es`, `de`, `it`, `nl`. Unset, the game follows the system's language (the device's on Android) when it is one of these, and English otherwise. |
| Long-range shots | `APH_LONG_RANGE_SHOTS` | On | Raises bullet weapon range and auto-target search distance so the pistol and other bullet weapons hit far enemies, without changing damage. `0` keeps the game's original range. |
| Logos and notices at boot | `APH_SKIP_INTRO` | Show | Skips the startup logos and notices. |
| PRESS START screen | `APH_SKIP_PRESS_START` | Show | Skips the title screen (with logos skipped). |
| Continue at start | `APH_AUTO_CONTINUE` | Off | Goes straight from launch into your latest save, past the logos and menus. Touch any control before it loads to stay on the main menu. With no save yet it stops at the main menu. |
| START skips movies | `APH_START_SKIPS_MOVIES` | Yes | START skips a movie. |
| Every cutscene skippable | `APH_ALL_CUTSCENES_SKIPPABLE` | Yes | Lets you skip cutscenes the game normally doesn't let you skip. |
| Land anywhere in space | `APH_SPACE_FREE_LANDING` | Yes | Every moon and planet in space can be landed on without waiting for the story to unlock it. Off keeps the original story lock. |
| Tools of Destruction discount | `APH_TOD_DISCOUNT` | On | The game's discount for Tools of Destruction owners: five weapons cheaper at the vendor. |
| Power pack (pre-order bonus) | `APH_POWER_PACK` | On | More health, the CryoMine Glove and an outfit variant. Off takes the health and outfit back from a save as it loads (the glove stays). |
| Cheat menu | `APH_CHEATS` | Off | A Cheats page in the in-game menu (bolts, weapon levels, god mode, travel) in place of Trophies. No skill points or trophies while it's on, and never again in a save a cheat was used in. |
| Photo mode | `APH_PHOTO_MODE` | On | Pauses the world for a free camera with looks, lens effects, frames and saved pictures. Open it in a level with F2, Select + R3 or the in-game menu's Game page. Pictures go to `photos` beside the `data` folder, or to `APH_PHOTO_DIR` (settings.txt only). |
| Save list screen | `APH_SAVE_UI` | On | The port's own list of saves when loading and saving. Off skips the list and the save is picked without asking. |
| FPS counter | `APH_FPS` | Off | Frame rate, frame time and the 1% and 0.1% lows over the last 10 seconds at the top left, with a graph of them over the last minute. |
| Discord status | `APH_DISCORD` | On | Shows what you're playing in Discord. |

### Advanced (settings.txt only)

These aren't in the menus and are still experimental.

| Name | What it does |
| --- | --- |
| `APH_VBLANK_HZ` | The console's refresh rate the game sees. Unset, it follows the frame cap (60 up to a 60 fps cap). Setting it overrides that, and a cap above it can't be reached. |
| `APH_FAST_LOAD` | On by default for the North American disc 1.00 and update 1.20. While a level loads, the loading screen draws as fast as it can (up to 500 times a second) instead of at the frame cap, which made the Zolar Forest load on update 1.20 about 4 s shorter on a Mac. `0` turns it off. |
| `APH_TOUCH_CAMERA` | How swipes on the touch controls turn the camera. `direct` (the default) turns it as a mouse does: the camera follows your finger and stops when it stops. `stick` moves the right stick instead, harder the faster you swipe, as the touch controls did before. |
| `APH_TOUCH_STICK_TRAVEL` | How far your thumb moves the touch controls' move stick to full speed, in percent of the usual distance (50 to 150, default 100). Lower is quicker to reach full speed, higher gives finer control. |
| `APH_TOUCH_DEADZONE` | How much of the touch move stick's travel does nothing, in percent (0 to 40, default 0), so a resting thumb doesn't walk Ratchet off a ledge. |
| `APH_TOUCH_STICK_RESPONSE` | `fine` makes small moves of the touch move stick slow and full moves full speed, for ledges and puzzles. The default, `linear`, is speed in step with the thumb. |
| `APH_TOUCH_HAPTICS` | On Android phones with a vibrator, a short, firm buzz each time you press a touch button, so you feel the press without looking. `0` turns it off. Off on other systems. |
| `APH_TOUCH_BOOTS_PULL` | Boosting on the hoverboots at a ramp or a pad with the touch stick, Ratchet leans toward it. Steering away lets go. `0` turns it off. |
| `APH_AUTOSAVE_MIN` | Minutes of play between auto saves, besides the game's own at checkpoints: 3 by default, `0` for only at checkpoints. It asks for the save as the levels' scripts do, and a load still starts at the last checkpoint. |
| `APH_BOOTS_CAM` | The camera swings round behind Ratchet as he rides the hoverboots, and waits a second after you turn it yourself. `touch` does so on touch screens, `1` everywhere, `0` (the default) nowhere. |
| `APH_BOOTS_STEER` | On the hoverboots, Ratchet rides where the stick points from the camera, also toward it, where the game holds a boost to a right angle. `touch` does so for the touch stick, `1` for every input, `0` (the default) never: in the one ride so far a push straight back turned wider with it. |
| `APH_BOOTS_TRACE` | `1` logs a `[boots]` line a frame on the hoverboots: the time, his place, speed and heading, the camera's, and the stick and buttons the game read. |
| `APH_TOUCH_LSTICK` | The on-screen left stick's ring in the lower left. `0` hides it: a thumb anywhere on the lower left still works as a floating stick. On the launcher's Controls page as Left stick. |
| `APH_TOUCH_RSTICK` | The on-screen right stick, left of the face buttons. A thumb on it anchors there and pushing moves the camera as the controller's right stick does. `0` hides it: swiping on the right still turns the camera. On the launcher's Controls page as Right stick. |
| `APH_TOUCH_AIM_ASSIST` | Legacy alias for `APH_AIM_ASSIST` (see Controller above). Still read if `APH_AIM_ASSIST` is unset. |
| `APH_TOUCH_FIRE` | A crosshair button by your right thumb: hold it to fire and slide the same thumb to turn the camera. Off by default since circle fires in this game. `1` shows it. On the launcher's Controls page as Fire and aim button. |
| `APH_TOUCH_OPACITY` | How visible the on-screen buttons are, percent (5-100). The default is 35, so the game shows through. On the launcher's Controls page as Touch button opacity. |
| `APH_TOUCH_TRIGGERS_TOP` | Which on-screen shoulder buttons sit in the top corners. `1` (the default) puts L2 and R2 on top with L1 and R1 under them, `0` puts L1 and R1 on top as on the controller. On the launcher's Controls page as Shoulder button order. |
| `APH_BENCHMARK` | `1` runs a benchmark instead of playing: the game goes straight to the main menu, continues your latest save, strafes left and right for two minutes once the level is up, then quits. The result (average FPS, 1% and 0.1% lows) is in `benchmark.txt` next to `settings.txt` (`APH_BENCHMARK_RESULT` names another file, which the launcher does for each run). It plays from a copy of your saves, so they don't change, and controllers and touch controls do nothing while it runs. The launcher's Benchmark button sets it for one run. |
| `APH_UI_FONT` | A font file (.ttf, .otf or .ttc) for the in-game menu and the FPS counter, for example `APH_UI_FONT=/usr/share/fonts/TTF/Inter.ttf`. Without it the menu uses the system font: Segoe UI on Windows, the system font on macOS, your desktop's sans-serif on Linux, Roboto on Android. Not used on Windows or Android. |
