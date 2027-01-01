//! The game's Settings menu: every row, in the order it shows.
//!
//! `crates/engine/src/menu_rows.rs` hands them to Perihelion, which draws the menu inside the
//! game. The launchers keep only what has to be right before there is a picture.
//!
//! Words a player knows, no console or engine terms in a label; the help says what changes for
//! them, in at most two lines. A setting of `settings.txt` that has no row here is in
//! [`FILE_ONLY`] with the reason.

/// Where a row shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum On {
    All,
    Desktop,
    Mac,
    Android,
    /// Android with a second screen.
    TwoScreens,
}

/// What a row is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Does {
    /// A setting in settings.txt.
    Setting,
    /// One of the game's own options (`acit::options`), kept in the save.
    Game,
    /// Opens the rows whose [`Row::sub`] is this.
    Rows(&'static str),
    Trophies,
    Sync,
    Cheats,
    /// The keys and mouse buttons for something the player does (`APH_BIND_*`), or the
    /// controller's (`APH_PAD_*`).
    Keys,
    Buttons,
    /// Something to do, by its key.
    Run,
    /// Something to read.
    Note,
}

/// `(value, label)`.
pub type Choice = (&'static str, &'static str);
/// `(value, the settings it stands for)`.
pub type Bundle = (&'static str, &'static [(&'static str, &'static str)]);

/// One row.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub page: &'static str,
    /// The page behind the page it is on, "" for none.
    pub sub: &'static str,
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub default: &'static str,
    /// The Mac's default, where it differs.
    pub default_mac: Option<&'static str>,
    pub choices: &'static [Choice],
    /// A bar from the first choice to the last.
    pub bar: bool,
    /// The game has to start again for it.
    pub restart: bool,
    /// Shown only while this setting has this value.
    pub when: Option<(&'static str, &'static str)>,
    pub bundle: &'static [Bundle],
    pub on: On,
    pub does: Does,
    /// For one of the game's own options: its choices, their names and the default were seen in
    /// the running game. A row without this never reaches a build ([`in_build`]).
    pub seen_in_game: bool,
}

const fn row(page: &'static str, key: &'static str, label: &'static str) -> Row {
    Row {
        page,
        sub: "",
        key,
        label,
        help: "",
        default: "",
        default_mac: None,
        choices: &[],
        bar: false,
        restart: false,
        when: None,
        bundle: &[],
        on: On::All,
        does: Does::Setting,
        seen_in_game: false,
    }
}

impl Row {
    const fn help(self, help: &'static str) -> Self {
        Self { help, ..self }
    }
    const fn of(self, default: &'static str, choices: &'static [Choice]) -> Self {
        Self {
            default,
            choices,
            ..self
        }
    }
    const fn bar(self, default: &'static str, choices: &'static [Choice]) -> Self {
        Self {
            default,
            choices,
            bar: true,
            ..self
        }
    }
    const fn mac(self, default: &'static str) -> Self {
        Self {
            default_mac: Some(default),
            ..self
        }
    }
    const fn on(self, on: On) -> Self {
        Self { on, ..self }
    }
    const fn restart(self) -> Self {
        Self {
            restart: true,
            ..self
        }
    }
    const fn when(self, key: &'static str, value: &'static str) -> Self {
        Self {
            when: Some((key, value)),
            ..self
        }
    }
    const fn bundle(self, bundle: &'static [Bundle]) -> Self {
        Self { bundle, ..self }
    }
    const fn does(self, does: Does) -> Self {
        Self { does, ..self }
    }
    /// One of the game's own options, checked against its Options screen.
    const fn game(self) -> Self {
        Self {
            does: Does::Game,
            seen_in_game: true,
            ..self
        }
    }
    const fn sub(self, sub: &'static str) -> Self {
        Self { sub, ..self }
    }
}

const OFF_ON: &[Choice] = &[("0", "Off"), ("1", "On")];
const SHOWN: &[Choice] = &[("0", "Hidden"), ("1", "Shown")];
const HOLD: &[Choice] = &[("hold", "Hold"), ("toggle", "Toggle")];
const VOLUME: &[Choice] = &[
    ("0", "Off"),
    ("0.1", "10%"),
    ("0.2", "20%"),
    ("0.3", "30%"),
    ("0.4", "40%"),
    ("0.5", "50%"),
    ("0.6", "60%"),
    ("0.7", "70%"),
    ("0.8", "80%"),
    ("0.9", "90%"),
    ("1", "100%"),
];

/// [`VOLUME`] for what isn't off at its lowest.
const LEVEL: &[Choice] = &[
    ("0", "0%"),
    ("0.1", "10%"),
    ("0.2", "20%"),
    ("0.3", "30%"),
    ("0.4", "40%"),
    ("0.5", "50%"),
    ("0.6", "60%"),
    ("0.7", "70%"),
    ("0.8", "80%"),
    ("0.9", "90%"),
    ("1", "100%"),
];

const DISPLAY: &str = "Display";
const GRAPHICS: &str = "Graphics";
const SOUND: &str = "Sound";
const CONTROLS: &str = "Controls";
const GAMEPLAY: &str = "Gameplay";
const ACCESS: &str = "Accessibility";
const SAVES: &str = "Saves";
const ADVANCED: &str = "Advanced";

/// The pages behind Controls for the keys and the controller's buttons.
/// Ten to a hundred: a trigger's strength has no off.
const TENTHS: &[Choice] = &[
    ("10", "10%"),
    ("20", "20%"),
    ("30", "30%"),
    ("40", "40%"),
    ("50", "50%"),
    ("60", "60%"),
    ("70", "70%"),
    ("80", "80%"),
    ("90", "90%"),
    ("100", "100%"),
];
const PERCENTS: &[Choice] = &[
    ("0", "Off"),
    ("10", "10%"),
    ("20", "20%"),
    ("30", "30%"),
    ("40", "40%"),
    ("50", "50%"),
    ("60", "60%"),
    ("70", "70%"),
    ("80", "80%"),
    ("90", "90%"),
    ("100", "100%"),
];
/// With the speaker's own middle, 49.
const SPEAKER: &[Choice] = &[
    ("0", "Off"),
    ("10", "10%"),
    ("20", "20%"),
    ("30", "30%"),
    ("40", "40%"),
    ("49", "49%"),
    ("50", "50%"),
    ("60", "60%"),
    ("70", "70%"),
    ("80", "80%"),
    ("90", "90%"),
    ("100", "100%"),
];
const KEYS: &str = "Keys and mouse";
const BUTTONS: &str = "Controller buttons";
const DUALSENSE: &str = "DualSense";
/// The page behind Controls for the on-screen buttons.
pub const TOUCH: &str = "Touch layout";

/// Every row.
#[rustfmt::skip]
pub const MENU: &[Row] = &[
    // ---- Display ----
    row(DISPLAY, "APH_DISPLAY_MODE", "Display mode").on(On::Desktop)
        .help("Borderless fills the screen and lets you switch to other apps quickly. Exclusive takes the screen over.")
        .of("windowed", &[("windowed", "Window"), ("borderless", "Borderless"), ("fullscreen", "Exclusive")]),
    row(DISPLAY, "APH_WINDOW_SIZE", "Window size").on(On::Desktop).when("APH_DISPLAY_MODE", "windowed")
        .help("You can also drag the window's edge.")
        .of("", &[("", "Automatic"), ("1280x720", "1280 x 720"), ("1600x900", "1600 x 900"), ("1920x1080", "1920 x 1080"), ("2560x1440", "2560 x 1440"), ("3200x1800", "3200 x 1800"), ("3840x2160", "3840 x 2160")]),
    row(DISPLAY, "APH_BEST_MODE", "Screen refresh rate").on(On::Desktop).restart()
        .help("No limit runs the screen at its fastest while you play, and sets it back when you quit.")
        .of("0", &[("0", "As it is set"), ("1", "No limit")]),
    row(DISPLAY, "APH_REFRESH", "Screen refresh rate").on(On::Android).restart()
        .help("No limit asks for the screen's fastest rate while you play, so slow moments look smoother.")
        .of("max", &[("system", "As it is set"), ("max", "No limit")]),
    row(DISPLAY, "APH_PRESENT_MODE", "VSync")
        .help("On never tears. Low latency reacts fastest but can tear. Variable refresh suits G-Sync, FreeSync and ProMotion.")
        .of("mailbox", &[("mailbox", "On, newest frame"), ("fifo", "On, every frame"), ("vrr", "Variable refresh"), ("immediate", "Off, low latency")]).mac("immediate"),
    row(DISPLAY, "APH_FPS_CAP", "Frame rate")
        .help("No limit is fastest. Match the screen stops at your screen's rate. Steady 30 is for slow devices.")
        .of("unlocked", &[("unlocked", "No limit"), ("auto", "Cooler (60, 45 or 30)"), ("30", "Steady 30"), ("40", "40"), ("60", "60"), ("display", "Match the screen"), ("90", "90"), ("120", "120"), ("144", "144"), ("165", "165"), ("240", "240")]),
    row(DISPLAY, "APH_ASPECT", "Picture shape")
        .help("Your screen's shape shows more of the world on a wide screen. The others add bars, or stretch the picture.")
        .of("native", &[("native", "Your screen's"), ("16:9", "16:9"), ("16:10", "16:10"), ("21:9", "21:9"), ("32:9", "32:9"), ("stretch", "Stretched")]),
    row(DISPLAY, "APH_CUTSCENE_EDGE_LIGHT", "Glow beside cutscenes").restart()
        .help("On a wide screen, the bars beside a cutscene glow softly in its colours. Off leaves them black.")
        .of("0", OFF_ON),
    row(DISPLAY, "brightness", "Brightness").game().bar("0.5", LEVEL)
        .help("Lighter or darker, for a very bright or dim room. The middle is how the game was made."),
    row(DISPLAY, "APH_COMPANION", "Second screen").on(On::TwoScreens).restart()
        .help("Weapons, map and status on the lower screen while you play.")
        .of("1", OFF_ON),
    row(DISPLAY, "APH_COMPANION_PAGE", "Second screen opens on").on(On::TwoScreens).when("APH_COMPANION", "1").restart()
        .help("What the lower screen shows first.")
        .of("quick", &[("quick", "Weapons"), ("map", "Map"), ("actions", "Actions"), ("status", "Status"), ("clock", "Clock")]),
    row(DISPLAY, "APH_COMPANION_DIM", "Dim the second screen").on(On::TwoScreens).when("APH_COMPANION", "1").restart()
        .help("Darkens the lower screen when you haven't touched it for a while. A touch wakes it.")
        .of("120", &[("0", "Never"), ("30", "After 30 seconds"), ("60", "After 1 minute"), ("120", "After 2 minutes"), ("300", "After 5 minutes")]),
    row(DISPLAY, "APH_FPS", "FPS counter")
        .help("Frames per second in the corner. Detailed adds graphs and the slowest moments. F3 switches it too.")
        .of("0", &[("0", "Off"), ("2", "Small"), ("1", "Detailed")]),

    // ---- Graphics ----
    row(GRAPHICS, "preset", "Graphics preset")
        .help("Sets resolution, textures, glow and distant detail. Minimum is for older phones. Original looks as it did on the PS3.")
        .of("original", &[("minimum", "Minimum"), ("low", "Low"), ("medium", "Medium"), ("high", "High"), ("ultra", "Ultra"), ("original", "Original")])
        .bundle(&[
            ("minimum", &[("APH_RES_SCALE", "0.5"), ("APH_ANISO", "0"), ("APH_TRILINEAR", "0"), ("APH_TEX_QUALITY", "low"), ("APH_BLOOM", "off"), ("APH_FAR_DETAIL", "least")]),
            ("low", &[("APH_RES_SCALE", "0.75"), ("APH_ANISO", "0"), ("APH_TRILINEAR", "0"), ("APH_TEX_QUALITY", "low"), ("APH_BLOOM", "on"), ("APH_FAR_DETAIL", "less")]),
            ("medium", &[("APH_RES_SCALE", "1"), ("APH_ANISO", "2"), ("APH_TRILINEAR", "1"), ("APH_TEX_QUALITY", "medium"), ("APH_BLOOM", "on"), ("APH_FAR_DETAIL", "full")]),
            ("high", &[("APH_RES_SCALE", "1.5"), ("APH_ANISO", "4"), ("APH_TRILINEAR", "1"), ("APH_TEX_QUALITY", "high"), ("APH_BLOOM", "on"), ("APH_FAR_DETAIL", "full")]),
            ("ultra", &[("APH_RES_SCALE", "2"), ("APH_ANISO", "16"), ("APH_TRILINEAR", "1"), ("APH_TEX_QUALITY", "high"), ("APH_BLOOM", "on"), ("APH_FAR_DETAIL", "full")]),
            ("original", &[("APH_RES_SCALE", "1"), ("APH_ANISO", "0"), ("APH_TRILINEAR", "0"), ("APH_TEX_QUALITY", "high"), ("APH_BLOOM", "on"), ("APH_FAR_DETAIL", "full")]),
        ]),
    // No restart: the limit holds at once (engine `limit`). Battery saver's picture is the start's.
    row(GRAPHICS, "heat", "Heat and battery")
        .help("Stops at 60 (less when hot), 40 or 30. The last two also draw a simpler picture, from the next start.")
        .of("full", &[("full", "Full speed"), ("cool", "Cool (60)"), ("cooler", "Cooler (40)"), ("coolest", "Coolest (30)")])
        .bundle(&[
            ("full", &[("APH_BATTERY_SAVER", "0"), ("APH_FPS_CAP", "unlocked"), ("APH_CPU_MODE", "efficient")]),
            ("cool", &[("APH_BATTERY_SAVER", "0"), ("APH_FPS_CAP", "auto"), ("APH_CPU_MODE", "efficient")]),
            ("cooler", &[("APH_BATTERY_SAVER", "1"), ("APH_FPS_CAP", "40"), ("APH_CPU_MODE", "efficient")]),
            ("coolest", &[("APH_BATTERY_SAVER", "1"), ("APH_FPS_CAP", "30"), ("APH_CPU_MODE", "efficient")]),
        ]),
    row(GRAPHICS, "APH_RES_SCALE", "Resolution").restart()
        .help("How sharp the game is drawn. 100% is the PS3's picture; more needs a faster graphics chip.")
        .of("1", &[("0.5", "50%"), ("0.75", "75%"), ("1", "100%"), ("1.5", "150%"), ("2", "200%"), ("3", "300%"), ("4", "400%"), ("5", "500%"), ("6", "600%"), ("8", "800%"), ("10", "1000%")]),
    row(GRAPHICS, "APH_UPSCALE", "Upscaling")
        .help("How the picture is fitted to your screen. Sharp keeps edges crisp; Pixels leaves them blocky.")
        .of("bilinear", &[("bilinear", "Smooth"), ("sharp", "Sharp"), ("nearest", "Pixels")]),
    row(GRAPHICS, "APH_SHARPNESS", "Sharpness").when("APH_UPSCALE", "sharp")
        .help("How much the sharp upscaling sharpens.")
        .bar("5", &[("0", "0%"), ("1", "10%"), ("2", "20%"), ("3", "30%"), ("4", "40%"), ("5", "50%"), ("6", "60%"), ("7", "70%"), ("8", "80%"), ("9", "90%"), ("10", "100%")]),
    row(GRAPHICS, "APH_SMOOTH_EDGES", "Smooth edges").restart()
        .help("Takes the steps out of slanted edges (FXAA) for very little speed.")
        .of("off", &[("off", "Off"), ("fxaa", "On")]),
    row(GRAPHICS, "APH_TEX_QUALITY", "Texture quality").restart()
        .help("High is everything the game has. Lower uses less memory and looks softer.")
        .of("high", &[("low", "Low"), ("medium", "Medium"), ("high", "High")]),
    row(GRAPHICS, "APH_ANISO", "Distant textures")
        .help("Keeps floors and walls sharp into the distance (anisotropic filtering). 4x costs very little.")
        .of("0", &[("0", "Original"), ("2", "Sharper (2x)"), ("4", "Sharper (4x)"), ("8", "Sharper (8x)"), ("16", "Sharpest (16x)")]),
    row(GRAPHICS, "APH_SHADOW_RES", "Shadow resolution").restart()
        .help("How fine shadows are next to the picture. Higher costs speed and memory.")
        .of("", &[("", "Automatic"), ("1", "Same (1x)"), ("1.5", "Finer (1.5x)"), ("2", "Finer (2x)"), ("3", "Finer (3x)"), ("4", "Finest (4x)")]),
    row(GRAPHICS, "APH_BLOOM", "Glow around lights")
        .help("The soft glow around bright things. Off is a little faster.")
        .of("on", &[("off", "Off"), ("on", "On")]),
    row(GRAPHICS, "APH_FAR_DETAIL", "Distant detail").restart()
        .help("Less skips far things too small to see and simplifies scenery there. Faster in big places.")
        .of("full", &[("full", "Full"), ("less", "Less"), ("least", "Least")]),

    // ---- Sound ----
    row(SOUND, "sfxVolume", "Sound effect volume").game().bar("0.6", VOLUME)
        .help("Weapons, footsteps, the world around you and the menus."),
    row(SOUND, "musicVolume", "Music volume").game().bar("0.8", VOLUME)
        .help("The game's music, outside cutscenes."),
    row(SOUND, "speechVolume", "Speech volume").game().bar("0.9", VOLUME)
        .help("What people say while you play."),
    row(SOUND, "movieVolume", "Movie volume").game().bar("1", VOLUME)
        .help("Everything you hear in cutscenes."),
    row(SOUND, "surroundSound", "Audio mode").game()
        .help("Automatic suits speakers. Headphones places sound around your head.")
        .of("0", &[("0", "Automatic"), ("1", "Headphones")]),

    // ---- Controls ----
    row(CONTROLS, "controlLayout", "Control layout").game()
        .help("The game's own layouts: which stick moves and which looks, and what the shoulders do.")
        .of("1", &[("0", "Classic"), ("1", "Default"), ("2", "Shooter")]),
    row(CONTROLS, "keys", "Keys and mouse buttons").does(Does::Rows(KEYS))
        .help("Pick the key or mouse button for everything you can do."),
    row(CONTROLS, "pad", "Controller buttons").does(Does::Rows(BUTTONS))
        .help("Pick the button for everything you can do."),
    row(CONTROLS, "touch", TOUCH).on(On::Android).does(Does::Rows(TOUCH))
        .help("Which buttons are on the screen, how big they are and where."),
    row(CONTROLS, "APH_FIRE_BUTTON", "Fire button")
        .help("The button that fires. The other one takes the wrench, on every controller.")
        .of("r1", &[("r1", "R1"), ("r2", "R2")]),
    row(CONTROLS, "APH_SWAP_SHOULDERS", "Bumpers and triggers")
        .help("Swapped, the triggers do what L1 and R1 do and the bumpers what L2 and R2 do.")
        .of("0", &[("0", "Standard"), ("1", "Swapped")]),
    row(CONTROLS, "cameraSpeed", "Camera speed").game().bar("0.5", LEVEL)
        .help("How fast the camera turns with the stick."),
    row(CONTROLS, "followCamInvertX", "Look left and right").game()
        .help("Inverted, pushing the stick left turns the camera right.")
        .of("0", &[("0", "Normal"), ("1", "Inverted")]),
    row(CONTROLS, "followCamInvertY", "Look up and down").game()
        .help("Inverted, pushing the stick up tilts the camera down.")
        .of("0", &[("0", "Normal"), ("1", "Inverted")]),
    row(CONTROLS, "lockStrafeCamInvertX", "Left and right on hoverboots").game()
        .help("The game has its own setting for the camera on the hoverboots and while you strafe.")
        .of("0", &[("0", "Normal"), ("1", "Inverted")]),
    row(CONTROLS, "lockStrafeCamInvertY", "Up and down on hoverboots").game()
        .help("The game has its own setting for the camera on the hoverboots and while you strafe.")
        .of("0", &[("0", "Normal"), ("1", "Inverted")]),
    row(CONTROLS, "quickselectPause", "Quick select pause").game()
        .help("The game stands still while the weapon ring is open.")
        .of("1", OFF_ON),
    row(CONTROLS, "APH_DS_RUMBLE", "Vibration")
        .help("How strongly the controller shakes.")
        .bar("100", &[("0", "Off"), ("10", "10%"), ("20", "20%"), ("30", "30%"), ("40", "40%"), ("50", "50%"), ("60", "60%"), ("70", "70%"), ("80", "80%"), ("90", "90%"), ("100", "100%")]),
    row(CONTROLS, "dualsense", "DualSense").does(Does::Rows(DUALSENSE))
        .help("What the PS5 controller can do beyond a normal one: its triggers, speaker and light."),
    row(CONTROLS, "APH_KBM", "Keyboard and mouse")
        .help("Play with a keyboard and mouse. Click in the game to turn the camera with the mouse.")
        .of("1", OFF_ON),
    row(CONTROLS, "APH_MOUSE_SENS", "Mouse sensitivity").when("APH_KBM", "1")
        .help("How far the camera turns when you move the mouse.")
        .bar("1", &[("0.1", "10%"), ("0.25", "25%"), ("0.4", "40%"), ("0.5", "50%"), ("0.6", "60%"), ("0.75", "75%"), ("0.9", "90%"), ("1", "100%"), ("1.25", "125%"), ("1.5", "150%"), ("1.75", "175%"), ("2", "200%"), ("2.5", "250%"), ("3", "300%"), ("4", "400%"), ("5", "500%")]),
    row(CONTROLS, "APH_MOUSE_INVERT_Y", "Mouse up and down").when("APH_KBM", "1")
        .help("Inverted, moving the mouse up tilts the camera down.")
        .of("0", &[("0", "Normal"), ("1", "Inverted")]),
    row(CONTROLS, "APH_KBM_CLICK_ACTIONS", "Click for one shot").when("APH_KBM", "1").restart()
        .help("With an automatic weapon, a click is one aimed shot and holding keeps firing.")
        .of("1", OFF_ON),
    row(CONTROLS, "APH_TRACKPAD", "Force Touch trackpad").on(On::Mac).restart()
        .help("A light click aims or fires once, a deep click fires fully, and the trackpad taps back.")
        .of("1", OFF_ON),


    // ---- Controls: DualSense ----
    row(CONTROLS, "APH_DUALSENSE_PLUS", "DualSense extras").sub(DUALSENSE)
        .help("Turns on everything below. Connect it by USB: sound and haptics start the next time you play.")
        .of("0", OFF_ON),
    row(CONTROLS, "APH_DS_TRIGGERS", "Adaptive triggers").sub(DUALSENSE).when("APH_DUALSENSE_PLUS", "1")
        .help("The triggers push back, differently for each weapon.")
        .of("1", OFF_ON),
    row(CONTROLS, "APH_DS_TRIG_STR", "Trigger strength").sub(DUALSENSE).when("APH_DUALSENSE_PLUS", "1")
        .help("How hard the triggers push back.")
        .bar("100", TENTHS),
    row(CONTROLS, "APH_DS_HALF_PULL", "Half-pull actions").sub(DUALSENSE).when("APH_DUALSENSE_PLUS", "1").restart()
        .help("A shot comes at the trigger's click, and a half pull does something of the weapon's own.")
        .of("1", OFF_ON),
    row(CONTROLS, "APH_DS_SPEAKER", "Controller speaker").sub(DUALSENSE).when("APH_DUALSENSE_PLUS", "1").restart()
        .help("Some of the game's sounds come from the controller.")
        .of("1", OFF_ON),
    row(CONTROLS, "APH_DS_SPK_VOL", "Speaker volume").sub(DUALSENSE).when("APH_DUALSENSE_PLUS", "1")
        .help("How loud the controller's speaker is.")
        .bar("49", SPEAKER),
    row(CONTROLS, "APH_DS_HAPTICS", "Haptic feedback").sub(DUALSENSE).when("APH_DUALSENSE_PLUS", "1").restart()
        .help("You feel the game's sounds in your hands. Off is normal vibration.")
        .of("1", OFF_ON),
    row(CONTROLS, "APH_DS_HAPTIC_VOL", "Haptic strength").sub(DUALSENSE).when("APH_DUALSENSE_PLUS", "1")
        .help("How strong the haptic feedback is.")
        .bar("50", PERCENTS),
    row(CONTROLS, "APH_DS_LIGHT", "Light bar").sub(DUALSENSE).when("APH_DUALSENSE_PLUS", "1")
        .help("The controller lights up in Ratchet's orange.")
        .of("1", OFF_ON),
    row(CONTROLS, "APH_DS_MOTION", "Motion").sub(DUALSENSE).when("APH_DUALSENSE_PLUS", "1")
        .help("The game can use how you tilt the controller.")
        .of("1", OFF_ON),

    // ---- Controls: keys and mouse buttons ----
    row(CONTROLS, "APH_BIND_LS_UP", "Move forward").sub(KEYS).does(Does::Keys),
    row(CONTROLS, "APH_BIND_LS_DOWN", "Move back").sub(KEYS).does(Does::Keys),
    row(CONTROLS, "APH_BIND_LS_LEFT", "Move left").sub(KEYS).does(Does::Keys),
    row(CONTROLS, "APH_BIND_LS_RIGHT", "Move right").sub(KEYS).does(Does::Keys),
    row(CONTROLS, "APH_BIND_WALK", "Walk").sub(KEYS).does(Does::Keys)
        .help("Half speed while you hold it."),
    row(CONTROLS, "APH_BIND_CROSS", "Jump").sub(KEYS).does(Does::Keys)
        .help("Also says yes in the game's menus."),
    row(CONTROLS, "APH_BIND_R1", "Fire").sub(KEYS).does(Does::Keys)
        .help("Fires the weapon in your hand."),
    row(CONTROLS, "APH_BIND_L2", "Aim and strafe").sub(KEYS).does(Does::Keys)
        .help("Keeps facing your target while you move."),
    row(CONTROLS, "APH_BIND_SQUARE", "Swing the wrench").sub(KEYS).does(Does::Keys),
    row(CONTROLS, "APH_BIND_R2", "Throw the wrench").sub(KEYS).does(Does::Keys)
        .help("Boosts and drops on hoverboots too."),
    row(CONTROLS, "APH_BIND_L1", "Look around").sub(KEYS).does(Does::Keys),
    row(CONTROLS, "APH_BIND_TRIANGLE", "Choose a weapon").sub(KEYS).does(Does::Keys)
        .help("Hold it for the weapon ring."),
    row(CONTROLS, "APH_BIND_L3", "Left stick click").sub(KEYS).does(Does::Keys)
        .help("What the game does with L3."),
    row(CONTROLS, "APH_BIND_R3", "Right stick click").sub(KEYS).does(Does::Keys)
        .help("What the game does with R3."),
    row(CONTROLS, "APH_BIND_CIRCLE", "Circle button").sub(KEYS).does(Does::Keys)
        .help("What the game does with Circle. Also goes back in its menus."),
    row(CONTROLS, "APH_BIND_START", "Pause").sub(KEYS).does(Does::Keys),
    row(CONTROLS, "APH_BIND_SELECT", "Map").sub(KEYS).does(Does::Keys),
    row(CONTROLS, "APH_BIND_UP", "D-pad up").sub(KEYS).does(Does::Keys),
    row(CONTROLS, "APH_BIND_DOWN", "D-pad down").sub(KEYS).does(Does::Keys),
    row(CONTROLS, "APH_BIND_LEFT", "D-pad left").sub(KEYS).does(Does::Keys),
    row(CONTROLS, "APH_BIND_RIGHT", "D-pad right").sub(KEYS).does(Does::Keys),
    row(CONTROLS, "APH_BIND_RS_UP", "Camera up").sub(KEYS).does(Does::Keys)
        .help("The mouse turns the camera too."),
    row(CONTROLS, "APH_BIND_RS_DOWN", "Camera down").sub(KEYS).does(Does::Keys)
        .help("The mouse turns the camera too."),
    row(CONTROLS, "APH_BIND_RS_LEFT", "Camera left").sub(KEYS).does(Does::Keys)
        .help("The mouse turns the camera too."),
    row(CONTROLS, "APH_BIND_RS_RIGHT", "Camera right").sub(KEYS).does(Does::Keys)
        .help("The mouse turns the camera too."),
    row(CONTROLS, "APH_BIND_QS_1", "Weapon ring: top").sub(KEYS).does(Does::Keys)
        .help("Only while the weapon ring is open."),
    row(CONTROLS, "APH_BIND_QS_2", "Weapon ring: top right").sub(KEYS).does(Does::Keys)
        .help("Only while the weapon ring is open."),
    row(CONTROLS, "APH_BIND_QS_3", "Weapon ring: right").sub(KEYS).does(Does::Keys)
        .help("Only while the weapon ring is open."),
    row(CONTROLS, "APH_BIND_QS_4", "Weapon ring: bottom right").sub(KEYS).does(Does::Keys)
        .help("Only while the weapon ring is open."),
    row(CONTROLS, "APH_BIND_QS_5", "Weapon ring: bottom").sub(KEYS).does(Does::Keys)
        .help("Only while the weapon ring is open."),
    row(CONTROLS, "APH_BIND_QS_6", "Weapon ring: bottom left").sub(KEYS).does(Does::Keys)
        .help("Only while the weapon ring is open."),
    row(CONTROLS, "APH_BIND_QS_7", "Weapon ring: left").sub(KEYS).does(Does::Keys)
        .help("Only while the weapon ring is open."),
    row(CONTROLS, "APH_BIND_QS_8", "Weapon ring: top left").sub(KEYS).does(Does::Keys)
        .help("Only while the weapon ring is open."),
    row(CONTROLS, "APH_BIND_QS_PREV", "Weapon ring: one back").sub(KEYS).does(Does::Keys)
        .help("Only while the weapon ring is open."),
    row(CONTROLS, "APH_BIND_QS_NEXT", "Weapon ring: one on").sub(KEYS).does(Does::Keys)
        .help("Only while the weapon ring is open."),
    row(CONTROLS, "APH_BIND_QS_PREV_RING", "Weapon ring: page before").sub(KEYS).does(Does::Keys)
        .help("Only while the weapon ring is open."),
    row(CONTROLS, "APH_BIND_QS_NEXT_RING", "Weapon ring: next page").sub(KEYS).does(Does::Keys)
        .help("Only while the weapon ring is open."),

    // ---- Controls: controller buttons ----
    row(CONTROLS, "APH_PAD_CROSS", "Jump").sub(BUTTONS).does(Does::Buttons)
        .help("Also says yes in the game's menus."),
    row(CONTROLS, "APH_PAD_R1", "Fire").sub(BUTTONS).does(Does::Buttons)
        .help("Fires the weapon in your hand."),
    row(CONTROLS, "APH_PAD_L2", "Aim and strafe").sub(BUTTONS).does(Does::Buttons)
        .help("Keeps facing your target while you move."),
    row(CONTROLS, "APH_PAD_SQUARE", "Swing the wrench").sub(BUTTONS).does(Does::Buttons),
    row(CONTROLS, "APH_PAD_R2", "Throw the wrench").sub(BUTTONS).does(Does::Buttons)
        .help("Boosts and drops on hoverboots too."),
    row(CONTROLS, "APH_PAD_L1", "Look around").sub(BUTTONS).does(Does::Buttons),
    row(CONTROLS, "APH_PAD_TRIANGLE", "Choose a weapon").sub(BUTTONS).does(Does::Buttons)
        .help("Hold it for the weapon ring."),
    row(CONTROLS, "APH_PAD_L3", "Left stick click").sub(BUTTONS).does(Does::Buttons)
        .help("What the game does with L3."),
    row(CONTROLS, "APH_PAD_R3", "Right stick click").sub(BUTTONS).does(Does::Buttons)
        .help("What the game does with R3."),
    row(CONTROLS, "APH_PAD_CIRCLE", "Circle button").sub(BUTTONS).does(Does::Buttons)
        .help("What the game does with Circle. Also goes back in its menus."),
    row(CONTROLS, "APH_PAD_START", "Pause").sub(BUTTONS).does(Does::Buttons),
    row(CONTROLS, "APH_PAD_SELECT", "Map").sub(BUTTONS).does(Does::Buttons),
    row(CONTROLS, "APH_PAD_UP", "D-pad up").sub(BUTTONS).does(Does::Buttons),
    row(CONTROLS, "APH_PAD_DOWN", "D-pad down").sub(BUTTONS).does(Does::Buttons),
    row(CONTROLS, "APH_PAD_LEFT", "D-pad left").sub(BUTTONS).does(Does::Buttons),
    row(CONTROLS, "APH_PAD_RIGHT", "D-pad right").sub(BUTTONS).does(Does::Buttons),

    // ---- Controls: the on-screen buttons ----
    row(CONTROLS, "APH_TOUCH", "Touch controls").sub(TOUCH).on(On::Android)
        .help("Automatic hides them while a controller is connected.")
        .of("1", &[("1", "Automatic"), ("2", "Always"), ("0", "Off")]),
    row(CONTROLS, "APH_TOUCH_SIZE", "Button size").sub(TOUCH).on(On::Android)
        .help("Bigger buttons are easier to hit and cover more of the game.")
        .bar("100", &[("70", "70%"), ("85", "85%"), ("100", "100%"), ("115", "115%"), ("130", "130%"), ("145", "145%")]),
    row(CONTROLS, "APH_TOUCH_OPACITY", "Button opacity").sub(TOUCH).on(On::Android)
        .help("How clearly the buttons show over the game.")
        .bar("35", &[("10", "10%"), ("20", "20%"), ("35", "35%"), ("50", "50%"), ("70", "70%"), ("100", "100%")]),
    row(CONTROLS, "APH_TOUCH_INSET", "Move toward the middle").sub(TOUCH).on(On::Android)
        .help("Brings the buttons in from the screen's sides, for a shorter reach.")
        .of("0", &[("0", "At the edges"), ("4", "A little"), ("8", "Halfway"), ("12", "Far in")]),
    row(CONTROLS, "APH_TOUCH_RAISE", "Raise the lower buttons").sub(TOUCH).on(On::Android)
        .help("Lifts the lower buttons and the sticks from the bottom of the screen.")
        .of("0", &[("0", "At the bottom"), ("5", "A little"), ("10", "Higher"), ("15", "Highest")]),
    row(CONTROLS, "APH_TOUCH_CAM_SENS", "Touch camera speed").sub(TOUCH).on(On::Android)
        .help("How far the camera turns when you drag on the right of the screen.")
        .bar("100", &[("50", "50%"), ("75", "75%"), ("100", "100%"), ("125", "125%"), ("150", "150%"), ("200", "200%"), ("250", "250%"), ("300", "300%")]),
    row(CONTROLS, "APH_TOUCH_FIRE", "Fire and aim button").sub(TOUCH).on(On::Android)
        .help("Hold it to fire, and slide the same thumb to aim.")
        .of("0", SHOWN),
    row(CONTROLS, "APH_TOUCH_LSTICK", "Left stick").sub(TOUCH).on(On::Android)
        .help("On the hoverboots, push it all the way to boost.")
        .of("1", SHOWN),
    row(CONTROLS, "APH_TOUCH_BOOTS_PULL", "Hoverboot steering help").sub(TOUCH).on(On::Android).restart()
        .help("Boosting at a ramp or a pad, Ratchet leans toward it. Steer away and it lets go.")
        .of("1", OFF_ON),
    row(CONTROLS, "APH_TOUCH_RSTICK", "Right stick").sub(TOUCH).on(On::Android)
        .help("Hidden, dragging anywhere on the right still turns the camera.")
        .of("1", SHOWN),
    row(CONTROLS, "APH_TOUCH_DPAD", "D-pad").sub(TOUCH).on(On::Android)
        .help("The shortcuts to weapons and gadgets.")
        .of("1", SHOWN),
    row(CONTROLS, "APH_TOUCH_SHOULDERS", "Shoulder buttons").sub(TOUCH).on(On::Android)
        .help("L1, L2, R1 and R2 at the screen's sides.")
        .of("1", SHOWN),
    row(CONTROLS, "APH_TOUCH_TRIGGERS_TOP", "Shoulder button order").sub(TOUCH).on(On::Android)
        .help("Which pair is in the top corners.")
        .of("1", &[("1", "L2 and R2 on top"), ("0", "L1 and R1 on top")]),
    row(CONTROLS, "APH_TOUCH_CLICKS", "Stick clicks").sub(TOUCH).on(On::Android)
        .help("L3 and R3, under the shoulder buttons.")
        .of("1", SHOWN),
    row(CONTROLS, "APH_TOUCH_MENU", "Select and Start").sub(TOUCH).on(On::Android)
        .help("The two small buttons at the top. Hidden, Android's Back button still opens the settings.")
        .of("1", SHOWN),

    // ---- Gameplay ----
    row(GAMEPLAY, "photo", "Photo mode").does(Does::Run)
        .help("Stops time, moves the camera and saves a clean picture. F2 or Select + R3 opens it too."),
    row(GAMEPLAY, "skip-part", "Skip to the next part").does(Does::Run)
        .help("Works on Torren IV, Molonoth's hoverboots and two Great Clock visits. It saves there, without the bolts you pass."),
    row(GAMEPLAY, "difficulty", "Difficulty").game()
        .help("How tough enemies are and how much they hurt. Changing it may affect which trophies you can get.")
        .of("1", &[("0", "Casual"), ("1", "Medium"), ("2", "Hard")]),
    row(GAMEPLAY, "helpTextOn", "Help text").game()
        .help("Reminds you what the buttons do as you play.")
        .of("1", OFF_ON),
    row(GAMEPLAY, "weaponUpgrade", "Weapon upgrade alerts").game()
        .help("Stops to show what a weapon can do when it goes up a level.")
        .of("1", OFF_ON),
    row(GAMEPLAY, "APH_LANGUAGE", "Language").restart()
        .help("What people say and what you read.")
        .of("", &[("", "Your system's"), ("en", "English"), ("fr", "Français"), ("es", "Español"), ("de", "Deutsch"), ("it", "Italiano"), ("nl", "Nederlands")]),
    row(GAMEPLAY, "APH_FOV", "Field of view")
        .help("How wide the camera sees. Wider shows more around Ratchet.")
        .bar("100", &[("75", "75%"), ("80", "80%"), ("85", "85%"), ("90", "90%"), ("95", "95%"), ("100", "100%"), ("105", "105%"), ("110", "110%"), ("115", "115%"), ("120", "120%"), ("125", "125%"), ("130", "130%"), ("135", "135%"), ("140", "140%"), ("145", "145%"), ("150", "150%")]),
    row(GAMEPLAY, "APH_CAM_DIST", "Camera distance")
        .help("How far behind Ratchet the camera stays.")
        .bar("100", &[("50", "50%"), ("60", "60%"), ("70", "70%"), ("80", "80%"), ("90", "90%"), ("100", "100%"), ("110", "110%"), ("120", "120%"), ("130", "130%"), ("140", "140%"), ("150", "150%"), ("160", "160%"), ("170", "170%"), ("180", "180%"), ("190", "190%"), ("200", "200%")]),
    row(GAMEPLAY, "APH_LONG_RANGE_SHOTS", "Long-range shots").restart()
        .help("Bullets reach far enemies. Damage stays the same. Off is the game's own range.")
        .of("1", OFF_ON),
    row(GAMEPLAY, "APH_START_SKIPS_MOVIES", "Skip movies").restart()
        .help("START pauses a movie. On, the pause also offers to skip it.")
        .of("1", OFF_ON),
    row(GAMEPLAY, "APH_EASY_BOOTS", "Easier hoverboot trial").restart()
        .help("On Molonoth: no time limit, and 10 flares to find instead of 23.")
        .of("touch", &[("touch", "With touch"), ("1", "Always"), ("0", "Never")]),
    row(GAMEPLAY, "APH_BOOTS_CAM", "Hoverboot camera turns by itself").restart()
        .help("On hoverboots, the camera swings round behind Ratchet. Turn it yourself and it waits a second.")
        .of("0", &[("touch", "On touch screens"), ("1", "On"), ("0", "Off")]),
    row(GAMEPLAY, "APH_AUTOSAVE_MIN", "Auto save while you play").restart()
        .help("Besides the saves at checkpoints. Loading still starts at the last checkpoint.")
        .of("3", &[("0", "Only at checkpoints"), ("3", "Every 3 minutes"), ("5", "Every 5 minutes"), ("10", "Every 10 minutes")]),
    row(GAMEPLAY, "APH_BOOTS_STEER", "Hoverboots steer by the camera").restart()
        .help("Ratchet rides where you push the stick, also toward the camera. Off, a boost that way goes sideways.")
        .of("0", &[("touch", "On touch screens"), ("1", "On"), ("0", "Off")]),
    row(GAMEPLAY, "APH_ALL_CUTSCENES_SKIPPABLE", "Skip any cutscene").restart()
        .help("Also the ones the game doesn't let you skip.")
        .of("1", OFF_ON),
    row(GAMEPLAY, "start-at", "Start at")
        .help("Where the game takes you when you open it.")
        .of("logos", &[("logos", "Logos"), ("title", "Title screen"), ("menu", "Main menu"), ("save", "Last save")])
        .bundle(&[
            ("logos", &[("APH_SKIP_INTRO", "0"), ("APH_SKIP_PRESS_START", "0"), ("APH_AUTO_CONTINUE", "0")]),
            ("title", &[("APH_SKIP_INTRO", "1"), ("APH_SKIP_PRESS_START", "0"), ("APH_AUTO_CONTINUE", "0")]),
            ("menu", &[("APH_SKIP_INTRO", "1"), ("APH_SKIP_PRESS_START", "1"), ("APH_AUTO_CONTINUE", "0")]),
            ("save", &[("APH_SKIP_INTRO", "1"), ("APH_SKIP_PRESS_START", "1"), ("APH_AUTO_CONTINUE", "1")]),
        ]),
    row(GAMEPLAY, "APH_SPACE_FREE_LANDING", "Land anywhere in space").restart()
        .help("Land on any planet or moon, not only the ones the game marks.")
        .of("1", OFF_ON),
    row(GAMEPLAY, "APH_SHOW_HELMET", "Show helmet").restart()
        .help("Off shows Ratchet's head and ears, whatever armor he wears.")
        .of("1", OFF_ON),
    row(GAMEPLAY, "APH_TOD_DISCOUNT", "Tools of Destruction discount").restart()
        .help("Cheaper weapons, as on a PS3 that had Tools of Destruction.")
        .of("1", OFF_ON),
    row(GAMEPLAY, "APH_POWER_PACK", "Power pack").restart()
        .help("The pre-order bonus: more health, the CryoMine Glove early and an armor look.")
        .of("1", OFF_ON),
    row(GAMEPLAY, "APH_ZURKON_COMPANION", "Zurkon companion").restart()
        .help("Mr. Zurkon comes out by himself in a fight while you have ammo for him.")
        .of("0", OFF_ON),
    row(GAMEPLAY, "APH_ZURKON_LIFETIME", "Zurkon stays").when("APH_ZURKON_COMPANION", "1").restart()
        .help("How long he stays out.")
        .of("game", &[("game", "As in the game"), ("indefinite", "Until the fight ends")]),
    row(GAMEPLAY, "APH_ZURKON_SHOTS", "Zurkon shots").when("APH_ZURKON_COMPANION", "1").restart()
        .help("How much he shoots before he leaves.")
        .of("game", &[("game", "As in the game"), ("unlimited", "While ammo lasts")]),
    row(GAMEPLAY, "APH_ZURKON_COUNT", "Zurkons at once").when("APH_ZURKON_COMPANION", "1").restart()
        .help("Each one uses ammo.")
        .of("1", &[("1", "1"), ("2", "2"), ("3", "3")]),

    // ---- Accessibility: what a new player may need before the first cutscene comes first ----
    row(ACCESS, "subtitlesOn", "Subtitles").game()
        .help("Shows what people say, in play and in cutscenes.")
        .of("0", OFF_ON),
    row(ACCESS, "APH_MENU_TEXT", "Menu text size")
        .help("How big the letters in this menu are.")
        .of("100", &[("100", "Normal"), ("125", "Large"), ("150", "Largest")]),
    row(ACCESS, "APH_AIM_ASSIST", "Aim assist").restart()
        .help("How hard shots are pulled toward enemies. Automatic helps more on a touch screen.")
        .of("", &[("", "Automatic"), ("0", "The game's own"), ("125", "Light"), ("175", "Strong"), ("250", "Very strong")]),
    row(ACCESS, "APH_AIM_MODE", "Aim").help("Hold: aims while you hold the button. Toggle: press once to start and again to stop.").of("hold", HOLD),
    row(ACCESS, "APH_L1_MODE", "Look").help("Hold: looks around while you hold the button. Toggle: press once to start and again to stop.").of("hold", HOLD),
    row(ACCESS, "APH_R1_MODE", "Fire").help("Hold: fires while you hold the button. Toggle: press once to start and again to stop.").of("hold", HOLD),
    row(ACCESS, "APH_R2_MODE", "Wrench").help("Hold: works while you hold the button. Toggle: press once to start and again to stop.").of("hold", HOLD),

    // ---- Saves ----
    row(SAVES, "sync", "Back up and sync").does(Does::Sync)
        .help("Keep your saves on your other devices too."),
    row(SAVES, "trophies", "Trophies").does(Does::Trophies)
        .help("The ones you have and the ones to go."),

    // ---- Advanced ----
    row(ADVANCED, "APH_COMPILE_SHADERS", "Prepare graphics").restart()
        .help("Getting effects ready before you play takes a while the first time and avoids stutter later.")
        .of("startup", &[("startup", "Before playing"), ("background", "While playing")]),
    row(ADVANCED, "prepare", "Prepare graphics now").does(Does::Run)
        .help("Gets everything ready now, while the game goes on."),
    row(ADVANCED, "APH_TRILINEAR", "Smooth texture steps")
        .help("Without it you can see a line on floors and walls where they turn blurry further away.")
        .of("0", OFF_ON),
    row(ADVANCED, "RSX_ENG_TEX_MB", "Texture memory").restart()
        .help("How much memory textures may use. Less can cause stutter.")
        .of("", &[("", "Automatic"), ("128", "128 MB"), ("256", "256 MB"), ("384", "384 MB"), ("512", "512 MB"), ("640", "640 MB"), ("1024", "1 GB"), ("2048", "2 GB")]),
    row(ADVANCED, "APH_PRESENT_PACE", "Even frame pacing")
        .help("Turn it on if movement looks jerky though the FPS counter says 60. Turn it off if the frame rate drops.")
        .of("1", OFF_ON).mac("0"),
    row(ADVANCED, "APH_CPU_MODE", "Processor use")
        .help("Maximum can be a little faster on a desktop. On a phone or laptop it mostly makes heat.")
        .of("efficient", &[("efficient", "Efficient"), ("max", "Maximum")]),
    row(ADVANCED, "APH_SUSTAINED", "Steady speed when hot").on(On::Android).restart()
        .help("Slower at first, but the device doesn't slow down as it heats up.")
        .of("0", OFF_ON),
    row(ADVANCED, "APH_DISCORD", "Discord status").on(On::Desktop)
        .help("Shows your friends on Discord where you are in the game.")
        .of("1", OFF_ON),
    row(ADVANCED, "APH_PERF_LOG", "Performance recording").on(On::TwoScreens).restart()
        .help("Writes frame rates and heat to a file while the second screen is on.")
        .of("0", OFF_ON),
    row(ADVANCED, "APH_CHEATS", "Cheats").restart()
        .help("Bolts, weapons, god mode and travel. No skill points or trophies while they're on.")
        .of("0", OFF_ON),
    row(ADVANCED, "cheats", "Open the cheats").when("APH_CHEATS", "1").does(Does::Cheats)
        .help("Bolts, weapons, god mode and travel."),
    row(ADVANCED, "save-log", "Save the log").does(Does::Run)
        .help("Puts what the game has noted down so far in your Downloads, to send with a report."),
    row(ADVANCED, "APH_PROFILE", "Measure performance").on(On::Android).restart()
        .help("Notes where the time goes, for a report. The game is slower while it's on.")
        .of("0", OFF_ON),
    row(ADVANCED, "file", "More in settings.txt").does(Does::Note)
        .help("A few settings for testing are only in that file, next to your saves. Each one is explained there."),
];

/// The settings with no row, and why.
pub const FILE_ONLY: &[(&str, &str)] = &[
    ("APH_SHADOW_MB", "memory tuning"),
    (
        "APH_TRIANGLE_CULL",
        "for trying on phones; the picture is the same",
    ),
    ("APH_GPU_SUBMIT_DRAWS", "for testing"),
    ("APH_CORE_SWAP", "for testing"),
    ("APH_PERF_HINTS", "for testing"),
    ("APH_GAME_BUILD", "the launcher picks by the processor"),
    ("RSX_ENG_RT_MB", "memory tuning"),
    ("RSX_ENG_Z_MB", "memory tuning"),
    ("RSX_VK_RECYCLE_MB", "memory tuning"),
    ("APH_PROMPT_SWAP", "prompts always follow the buttons"),
    (
        "APH_DS_SWAP",
        "the Fire button is APH_FIRE_BUTTON now: old menus wrote this one unasked",
    ),
    (
        "APH_MONITOR",
        "the launcher's: the game doesn't move its window yet",
    ),
    (
        "APH_PHOTO_MODE",
        "the Photo mode row opens it; off is for testing",
    ),
    ("APH_SAVE_UI", "off is for testing"),
    ("NEXUS_FPS", "Into the Nexus' own"),
    ("NEXUS_SAVE_SLOT", "Into the Nexus' own"),
];

/// The rows a build may show: one of the game's own options only once what it stores was checked
/// against the game, never a guess.
pub fn in_build() -> impl Iterator<Item = &'static Row> {
    MENU.iter()
        .filter(|r| r.does != Does::Game || r.seen_in_game)
}

impl Row {
    /// Whether it shows on this device. `screens`: how many it has.
    #[must_use]
    pub const fn here(&self, screens: usize) -> bool {
        let android = cfg!(target_os = "android");
        match self.on {
            On::All => true,
            On::Desktop => !android,
            On::Mac => cfg!(target_os = "macos"),
            On::Android => android,
            On::TwoScreens => android && screens > 1,
        }
    }
}

/// The rows as Perihelion's picture tool reads them (`host_ui/picture.rs`), for `on`.
#[must_use]
pub fn for_pictures(android: bool) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for r in MENU {
        if match r.on {
            On::All => false,
            On::Desktop | On::Mac => android,
            On::Android | On::TwoScreens => !android,
        } {
            continue;
        }
        let mut flags: Vec<String> = Vec::new();
        for (on, f) in [(r.bar, "bar"), (r.restart, "restart")] {
            if on {
                flags.push(f.into());
            }
        }
        match r.does {
            Does::Setting => {}
            Does::Game => flags.push("game".into()),
            Does::Rows(s) => flags.push(format!("open:{}", s.replace(' ', "_"))),
            Does::Trophies => flags.push("open:trophies".into()),
            Does::Sync => flags.push("open:sync".into()),
            Does::Cheats => flags.push("open:cheats".into()),
            Does::Keys => flags.push("keys".into()),
            Does::Buttons => flags.push("buttons".into()),
            Does::Run => flags.push("do".into()),
            Does::Note => flags.push("note".into()),
        }
        let pairs = |p: &[Choice], sep: &str| {
            p.iter()
                .map(|(a, b)| format!("{a}={b}"))
                .collect::<Vec<_>>()
                .join(sep)
        };
        let bundle: Vec<String> = r
            .bundle
            .iter()
            .map(|(v, s)| format!("{v}:{}", pairs(s, ",")))
            .collect();
        let _ = writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            r.page,
            r.sub,
            r.key,
            r.label,
            r.help,
            r.default,
            pairs(r.choices, "|"),
            flags.join(" "),
            r.when.map_or(String::new(), |(k, v)| format!("{k}={v}")),
            bundle.join("|"),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SETTINGS, hidden};
    use std::collections::HashSet;

    /// The settings a row changes.
    fn keys(r: &Row) -> Vec<&'static str> {
        match r.bundle.first() {
            Some(b) => b.1.iter().map(|s| s.0).collect(),
            None if r.does == Does::Setting => vec![r.key],
            None => Vec::new(),
        }
    }

    /// Nothing a player could change is lost: every setting has a row, or a reason not to.
    #[test]
    fn every_setting_has_a_row_or_a_reason() {
        let in_menu: HashSet<&str> = MENU.iter().flat_map(keys).collect();
        for s in SETTINGS {
            let why = FILE_ONLY.iter().any(|(k, _)| *k == s.key) || hidden(s.key);
            assert!(
                in_menu.contains(s.key) != why,
                "{}: in the menu or with a reason, not both",
                s.key
            );
        }
        // Not in the launchers' table: only ever in the menu.
        let only_here = [
            "APH_COMPILE_SHADERS",
            "APH_MENU_TEXT",
            "APH_FIRE_BUTTON",
            // The Android launcher has it under Diagnostics.
            "APH_PROFILE",
        ];
        for k in in_menu {
            assert!(
                SETTINGS.iter().any(|s| s.key == k) || only_here.contains(&k),
                "{k} is no setting"
            );
        }
    }

    /// Fails until every one of the game's own options was checked in the running game, so this
    /// can't land with a guess in it.
    #[test]
    fn nothing_is_a_guess() {
        let left: Vec<&str> = MENU
            .iter()
            .filter(|r| r.does == Does::Game && !r.seen_in_game)
            .map(|r| r.key)
            .collect();
        assert!(left.is_empty(), "not checked in the game yet: {left:?}");
    }

    #[test]
    fn rows_are_whole() {
        let mut seen = HashSet::new();
        for r in MENU {
            // "Move left" says it all.
            let plain = matches!(r.does, Does::Keys | Does::Buttons);
            assert!(
                !r.label.is_empty() && (plain || !r.help.is_empty()),
                "{}",
                r.key
            );
            assert!(seen.insert(r.key), "{} twice", r.key);
            // Two lines, with what is added when it waits for a restart.
            let more = if r.restart { 25 } else { 0 };
            assert!(
                r.help.chars().count() + more <= 125,
                "{}: {} letters",
                r.key,
                r.help.chars().count()
            );
            if matches!(r.does, Does::Setting | Does::Game) {
                assert!(r.choices.len() > 1, "{}", r.key);
                assert!(
                    r.default.is_empty() || r.choices.iter().any(|c| c.0 == r.default),
                    "{}: the default isn't a choice",
                    r.key
                );
                for b in r.bundle {
                    assert!(r.choices.iter().any(|c| c.0 == b.0), "{}: {}", r.key, b.0);
                }
            }
            if let Some((k, v)) = r.when {
                let of = MENU.iter().find(|o| o.key == k).expect("its setting");
                assert!(of.choices.iter().any(|c| c.0 == v), "{}: {k}={v}", r.key);
            }
            if let Does::Rows(s) = r.does {
                assert!(
                    MENU.iter().any(|o| o.sub == s && o.page == r.page),
                    "nothing in {s}"
                );
            }
        }
    }

    /// The menu and the launchers' table give a setting the same default, and the menu has every
    /// value the table has.
    #[test]
    fn defaults_and_values_are_the_launchers() {
        for r in MENU
            .iter()
            .filter(|r| r.does == Does::Setting && r.bundle.is_empty())
        {
            let Some(s) = SETTINGS.iter().find(|s| s.key == r.key) else {
                continue;
            };
            assert_eq!(
                (r.default, r.default_mac),
                (s.default, s.default_macos),
                "{}",
                r.key
            );
            for (v, _) in s.choices {
                let has = |c: &&Choice| {
                    c.0 == *v
                        || matches!((c.0.parse::<f64>(), v.parse::<f64>()), (Ok(a), Ok(b)) if (a - b).abs() < 1e-9)
                };
                assert!(r.choices.iter().any(|c| has(&c)), "{}: {v}", r.key);
            }
        }
    }

    /// 1.0 offered 60 at most, so a 144 Hz screen was held to 60 though the engine goes higher.
    #[test]
    fn frame_rate_goes_above_60() {
        let row = MENU.iter().find(|r| r.key == "APH_FPS_CAP").unwrap();
        let table = crate::SETTINGS
            .iter()
            .find(|s| s.key == "APH_FPS_CAP")
            .unwrap();
        assert_eq!(
            (row.default, table.default),
            ("unlocked", "unlocked"),
            "no cap unless picked"
        );
        for v in ["display", "120", "144", "unlocked"] {
            assert!(table.choices.iter().any(|(c, _)| *c == v), "launchers: {v}");
            assert!(row.choices.iter().any(|c| c.0 == v), "menu: {v}");
        }
    }
}

/// The settings Perihelion answers by itself, whichever game runs. The others are read by A Crack in Time's own
/// code, or nobody has seen what they do in another game: a row there would change nothing.
const ANY_GAME: &[&str] = &[
    "APH_DISPLAY_MODE",
    "APH_WINDOW_SIZE",
    "APH_BEST_MODE",
    "APH_PRESENT_MODE",
    "APH_FPS",
    "APH_RES_SCALE",
    "APH_UPSCALE",
    "APH_SHARPNESS",
    "APH_TEX_QUALITY",
    "APH_ANISO",
    "APH_SWAP_SHOULDERS",
    "APH_DS_RUMBLE",
    "APH_MENU_TEXT",
    "trophies",
    "APH_TRILINEAR",
    "RSX_ENG_TEX_MB",
    "APH_PRESENT_PACE",
    "APH_CPU_MODE",
    "save-log",
    "file",
];

/// Whether the row is for every game.
#[must_use]
pub fn any_game(r: &Row) -> bool {
    ANY_GAME.contains(&r.key)
}

#[cfg(test)]
mod any_game_tests {
    use super::*;

    #[test]
    fn every_games_rows_are_rows_and_need_no_other() {
        for k in ANY_GAME {
            let r = MENU.iter().find(|r| r.key == *k);
            let r = r.unwrap_or_else(|| panic!("{k} has no row"));
            assert!(r.does != Does::Game && r.sub.is_empty(), "{k}");
            assert!(r.when.is_none_or(|(on, _)| ANY_GAME.contains(&on)), "{k}");
        }
    }
}
