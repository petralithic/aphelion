//! The build label (`APH_BUILD_LABEL`, android.rs): games/acit/game/build_label.cmake writes
//! it to the file `APH_BUILD_LABEL_FILE` names before cargo runs (Android builds only).

fn main() {
    println!("cargo:rerun-if-env-changed=APH_BUILD_LABEL_FILE");
    if let Some(file) = std::env::var_os("APH_BUILD_LABEL_FILE") {
        let file = std::path::PathBuf::from(file);
        println!("cargo:rerun-if-changed={}", file.display());
        if let Ok(label) = std::fs::read_to_string(&file) {
            println!("cargo:rustc-env=APH_BUILD_LABEL={}", label.trim());
        }
    }
}
