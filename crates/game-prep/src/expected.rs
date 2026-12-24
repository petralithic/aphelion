//! The exact files the build needs, by SHA-256, recorded on 2026-12-21 from the pinned package
//! and system software 3.01.

pub use aphelion_files::eboot::KNOWN_SHA256 as PROGRAM;

/// What update 1.20 installs in `BCUS98124`, whole.
pub const UPDATE_FILES: [(&str, &str); 4] = [
    (
        "PARAM.SFO",
        "3965b6de3618ccba4d5b638d6019b85d03cbbf02c2b3a3f5aace2b6f8c98e99b",
    ),
    (
        "ICON0.PNG",
        "ba27ef7d2e9b7d4535d385d3823094d5f1f763f2ee749a62af5c5da8cfa0fee0",
    ),
    (
        "PS3LOGO.DAT",
        "e08430957ac3f4ee719dc2ed04d3443c395dd3b997d8f34f68a1b5c37d92f425",
    ),
    (
        "USRDIR/EBOOT.BIN",
        "1e69b44c55a85f4ab3ef548a95676fa39c22d42998f973f5f381153433c4f214",
    ),
];

/// `libsre.prx` of system software 3.01, the one Aphelion's builds are made and played with.
pub const LIBRARY: &str = "3aab67e689a53d56d5a55f1534e4d2be7c5172ecb730aa5eb9cc485684a6dd99";
/// The same file as the system software holds it, `libsre.sprx`.
pub const LIBRARY_LOCKED: &str = "31a7decb7a182462e79af58f4ffaba3cad24ea5c6a9860f7765f1afb2cc3c44d";
