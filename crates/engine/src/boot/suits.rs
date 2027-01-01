//! The graphics this device starts on: at the first start with nothing set, the preset its graphics
//! chip, memory, processor and screen suit ([`aphelion_settings::suits`]) is written to
//! settings.txt. From then on it is the player's to change, and nothing here changes it again.

use super::sys::elog;
use aphelion_settings::suits::{Device, lines, preset};
use std::path::PathBuf;

/// Before anything reads the picture's settings. `APH_PICK_GRAPHICS=0` leaves the settings alone
/// (test runs, whose picture must not depend on the computer).
pub fn first_start() {
    let Some(path) = std::env::var_os("APH_SETTINGS_FILE").map(PathBuf::from) else {
        return;
    };
    if ["APH_PICK_GRAPHICS", "APH_BENCHMARK"]
        .iter()
        .zip(["0", "1"])
        .any(|(k, v)| std::env::var(k).is_ok_and(|have| have == v))
    {
        return;
    }
    let text = match std::fs::read(&path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return,
    };
    // Asking the graphics driver takes a moment, so only when there is something to choose.
    let any = aphelion_settings::suits::Preset::Medium;
    if lines(&text, any, "").is_none() {
        return;
    }
    let device = device();
    let Some(pick) = preset(&device) else {
        elog!("[settings] No preset picked: {device:?}");
        return;
    };
    // A mod's or the launcher's own value.
    if pick
        .sets()
        .iter()
        .any(|(k, _)| std::env::var_os(k).is_some())
    {
        return;
    }
    let why = device
        .gpu
        .as_deref()
        .unwrap_or("unknown graphics")
        .replace(['\n', '\r'], " ");
    let Some(add) = lines(&text, pick, &why) else {
        return;
    };
    elog!("[settings] {} suits this device: {device:?}", pick.id());
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
        // For the Android launcher, which can't ask for the graphics chip itself.
        let _ = std::fs::write(dir.join("suits.txt"), pick.id());
    }
    // Whole or not at all: a start cut short must not leave half a settings.txt.
    let new = path.with_extension("txt.new");
    if let Err(e) = std::fs::write(&new, text + &add).and_then(|()| std::fs::rename(&new, &path)) {
        elog!("[settings] {}: {e}", path.display());
        return;
    }
    for (k, v) in pick.sets() {
        super::sys::put_env(k, v);
    }
}

fn device() -> Device {
    let mut d = Device {
        phone: cfg!(any(target_os = "android", target_os = "ios")),
        memory_mb: crate::logs::about::memory_mb(),
        fast_cores: fast_cores(),
        screen: screen(),
        ..Device::default()
    };
    chip(&mut d);
    d
}

/// Apple's chips are named by the processor, and have the one.
#[cfg(target_vendor = "apple")]
fn chip(d: &mut Device) {
    d.gpu = crate::logs::about::chip();
    d.kind = aphelion_settings::suits::Kind::Integrated;
}

/// The strongest graphics chip Vulkan has here.
#[cfg(not(target_vendor = "apple"))]
fn chip(d: &mut Device) {
    use aphelion_settings::suits::Kind;
    use ash::vk;
    // SAFETY: the system's Vulkan loader; an instance of our own, its devices' properties, and the
    // instance goes again.
    let found = unsafe {
        let Ok(entry) = ash::Entry::load() else {
            return;
        };
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
        let info = vk::InstanceCreateInfo::default().application_info(&app);
        let Ok(i) = entry.create_instance(&info, None) else {
            return;
        };
        let found = i
            .enumerate_physical_devices()
            .unwrap_or_default()
            .into_iter()
            .map(|p| {
                let about = i.get_physical_device_properties(p);
                let memory = i.get_physical_device_memory_properties(p);
                let own = memory
                    .memory_heaps_as_slice()
                    .iter()
                    .filter(|h| h.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
                    .map(|h| h.size >> 20)
                    .max();
                let (rank, kind) = match about.device_type {
                    vk::PhysicalDeviceType::DISCRETE_GPU => (3, Kind::Discrete),
                    vk::PhysicalDeviceType::INTEGRATED_GPU => (2, Kind::Integrated),
                    vk::PhysicalDeviceType::CPU => (0, Kind::Software),
                    _ => (1, Kind::Unknown),
                };
                let name = about
                    .device_name_as_c_str()
                    .map(|n| n.to_string_lossy().into_owned())
                    .ok();
                (rank, own, kind, name)
            })
            .max_by_key(|f| (f.0, f.1));
        i.destroy_instance(None);
        found
    };
    if let Some((_, own, kind, name)) = found {
        d.gpu = name;
        d.kind = kind;
        d.video_mb = own.filter(|_| kind == Kind::Discrete);
    }
}

/// Cores at least half as fast as the fastest, where the system says.
#[cfg(any(target_os = "android", target_os = "linux"))]
fn fast_cores() -> Option<usize> {
    let all: Vec<u64> = (0..64)
        .map_while(|n| {
            let f = format!("/sys/devices/system/cpu/cpu{n}/cpu_capacity");
            std::fs::read_to_string(f).ok()?.trim().parse().ok()
        })
        .collect();
    let top = all.iter().max().filter(|t| **t > 0)?;
    Some(all.iter().filter(|c| *c * 2 >= *top).count())
}
#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn fast_cores() -> Option<usize> {
    std::thread::available_parallelism().ok().map(Into::into)
}

/// Linux: the first connected screen's own mode, from the kernel, with no window system asked.
#[cfg(target_os = "linux")]
fn screen() -> Option<(u32, u32)> {
    std::fs::read_dir("/sys/class/drm")
        .ok()?
        .flatten()
        .find_map(|e| {
            let read = |f: &str| std::fs::read_to_string(e.path().join(f)).ok();
            (read("status")?.trim() == "connected").then_some(())?;
            let modes = read("modes")?;
            let height = modes.lines().next()?.split_once('x')?.1;
            Some((height.trim_end_matches('i').parse().ok()?, 0))
        })
}
#[cfg(any(target_os = "macos", windows))]
fn screen() -> Option<(u32, u32)> {
    crate::display::main_mode()
}
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
const fn screen() -> Option<(u32, u32)> {
    None
}

#[cfg(test)]
mod tests {
    /// What this computer says, and that it is enough to pick from.
    #[test]
    fn this_computer_is_known() {
        let d = super::device();
        println!("{d:?} -> {:?}", aphelion_settings::suits::preset(&d));
        assert!(d.memory_mb.is_some_and(|m| m > 500), "{d:?}");
        #[cfg(target_os = "macos")]
        assert!(aphelion_settings::suits::preset(&d).is_some(), "{d:?}");
    }
}
