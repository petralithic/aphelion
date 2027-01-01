//! The `[about]` lines at a log's start: the device, the system, the build and what the player
//! changed. Models and versions only, never a name, a serial number or a folder.

use aphelion_settings::{SETTINGS, Setting};
use std::fmt::Write as _;

/// `key="value"` for each that is known.
fn fields(all: &[(&str, Option<String>)]) -> String {
    let mut s = String::from("[about]");
    for (k, v) in all {
        let v = v.as_deref().map_or("unknown", str::trim);
        let _ = write!(s, " {k}=\"{}\"", v.replace('"', "'"));
    }
    s
}

/// A setting's value as the log may show it: a folder or an address holds names.
fn shown(v: &str) -> &str {
    if v.contains(['/', '\\', '@']) {
        "(set)"
    } else {
        v.trim()
    }
}

fn default(s: &Setting) -> &'static str {
    s.default_macos
        .filter(|_| cfg!(target_os = "macos"))
        .unwrap_or(s.default)
}

/// The settings that are not at their default, with the values `get` has.
fn changed(settings: &[Setting], get: impl Fn(&str) -> Option<String>) -> String {
    let all: Vec<_> = settings
        .iter()
        .filter_map(|s| {
            let v = get(s.key)?;
            let v = v.trim();
            (!v.is_empty() && v != default(s)).then(|| {
                let d = match default(s) {
                    "" => "unset",
                    d => d,
                };
                format!("{}={} (default {d})", s.key, shown(v))
            })
        })
        .collect();
    format!(
        "[about] settings changed: {}",
        if all.is_empty() {
            "none".into()
        } else {
            all.join(", ")
        }
    )
}

/// What Battery saver put over the player's own values: `(key, before, after)`.
#[must_use]
pub fn preset(all: &[(&str, Option<String>, String)]) -> String {
    let all: Vec<_> = all
        .iter()
        .filter(|(_, was, now)| was.as_ref() != Some(now))
        .map(|(k, was, now)| format!("{k} {}>{now}", was.as_deref().map_or("unset", shown)))
        .collect();
    format!("[about] Battery saver changed: {}", all.join(", "))
}

/// `6x3628,2x4608`: the cores of each group and the most MHz it runs at.
#[cfg(any(target_os = "android", target_os = "linux", test))]
fn groups(all: &[(usize, u64)]) -> Option<String> {
    let all: Vec<_> = all.iter().map(|(n, mhz)| format!("{n}x{mhz}")).collect();
    (!all.is_empty()).then(|| all.join(","))
}

#[cfg(any(target_os = "android", target_os = "linux"))]
fn core_groups() -> Option<String> {
    let all: Vec<_> = (0..64)
        .filter_map(|n| {
            let read = |f: &str| {
                std::fs::read_to_string(format!("/sys/devices/system/cpu/cpufreq/policy{n}/{f}"))
                    .ok()
            };
            let cores = read("related_cpus")?.split_ascii_whitespace().count();
            let khz: u64 = read("cpuinfo_max_freq")?.trim().parse().ok()?;
            Some((cores, khz / 1000))
        })
        .collect();
    groups(&all)
}
#[cfg(not(any(target_os = "android", target_os = "linux")))]
const fn core_groups() -> Option<String> {
    None
}

/// Device, chip and system.
#[cfg(target_os = "android")]
fn device() -> [Option<String>; 3] {
    let prop = |k: &std::ffi::CStr| -> Option<String> {
        // PROP_VALUE_MAX.
        let mut b = [0u8; 92];
        // SAFETY: the buffer holds a property's longest value.
        let n = unsafe { libc::__system_property_get(k.as_ptr(), b.as_mut_ptr().cast()) };
        let n = usize::try_from(n).ok().filter(|n| *n > 0)?;
        Some(String::from_utf8_lossy(b.get(..n)?).into_owned())
    };
    let two = |a, b| match (prop(a), prop(b)) {
        (Some(a), Some(b)) => Some(format!("{a} {b}")),
        (a, b) => a.or(b),
    };
    [
        two(c"ro.product.manufacturer", c"ro.product.model"),
        two(c"ro.soc.manufacturer", c"ro.soc.model").or_else(|| prop(c"ro.board.platform")),
        two(c"ro.build.version.release", c"ro.build.display.id").map(|v| format!("Android {v}")),
    ]
}

#[cfg(target_os = "macos")]
fn device() -> [Option<String>; 3] {
    let get = |k: &std::ffi::CStr| -> Option<String> {
        let mut b = [0u8; 128];
        let mut n = b.len();
        // SAFETY: the buffer and its length; the values asked for are strings.
        let r = unsafe {
            libc::sysctlbyname(
                k.as_ptr(),
                b.as_mut_ptr().cast(),
                &raw mut n,
                std::ptr::null_mut(),
                0,
            )
        };
        let text = b.get(..n).filter(|_| r == 0)?;
        Some(
            String::from_utf8_lossy(text)
                .trim_end_matches('\0')
                .to_owned(),
        )
    };
    [
        get(c"hw.model"),
        get(c"machdep.cpu.brand_string"),
        get(c"kern.osproductversion").map(|v| format!("macOS {v}")),
    ]
}

#[cfg(target_os = "linux")]
fn device() -> [Option<String>; 3] {
    let field = |file: &str, key: &str, by: char| {
        std::fs::read_to_string(file).ok()?.lines().find_map(|l| {
            let (k, v) = l.split_once(by)?;
            (k.trim() == key).then(|| v.trim().trim_matches('"').to_owned())
        })
    };
    [
        std::fs::read_to_string("/sys/class/dmi/id/product_name").ok(),
        field("/proc/cpuinfo", "model name", ':'),
        field("/etc/os-release", "PRETTY_NAME", '='),
    ]
}

/// Windows says its version on the `[acit] Windows` line.
#[cfg(not(any(target_os = "android", target_os = "linux", target_os = "macos")))]
fn device() -> [Option<String>; 3] {
    let chip = std::env::var("PROCESSOR_IDENTIFIER").ok();
    [None, chip, Some(std::env::consts::OS.to_owned())]
}

/// The processor or phone chip, as the system names it.
#[cfg(target_vendor = "apple")]
pub fn chip() -> Option<String> {
    let [_, chip, _] = device();
    chip
}

/// The memory the system has.
#[cfg(unix)]
pub fn memory_mb() -> Option<u64> {
    // SAFETY: plain queries.
    let (pages, size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    let bytes = u64::try_from(pages).ok()? * u64::try_from(size).ok()?;
    Some(bytes >> 20)
}
#[cfg(windows)]
pub fn memory_mb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data, zero being a value of each field; its size is set before the query.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = u32::try_from(size_of::<MEMORYSTATUSEX>()).ok()?;
    // SAFETY: as above.
    (unsafe { GlobalMemoryStatusEx(&raw mut m) } != 0).then_some(m.ullTotalPhys >> 20)
}

/// The lines, once the settings are in the environment.
#[must_use]
pub fn lines() -> [String; 3] {
    let env = |k: &str| std::env::var(k).ok();
    let [device, chip, os] = device();
    let cores = std::thread::available_parallelism().map_or(0, std::num::NonZero::get);
    [
        fields(&[
            ("device", device),
            ("chip", chip),
            ("os", os),
            (
                "app",
                env("APH_BUILD_LABEL").or_else(|| Some(env!("CARGO_PKG_VERSION").into())),
            ),
        ]),
        fields(&[
            ("cores", Some(cores.to_string())),
            ("core_mhz", core_groups()),
            ("ram_mb", memory_mb().map(|m| m.to_string())),
        ]),
        changed(SETTINGS, env),
    ]
}

/// A little later: the screen and the graphics driver, which the renderer has found by then.
#[must_use]
pub fn screen() -> String {
    let hz = crate::limit::screen_hz();
    let (gpu, driver) = driver().unzip();
    fields(&[
        ("screen_hz", (hz > 0).then(|| hz.to_string())),
        ("render", Some(super::place::render())),
        ("gpu", gpu),
        ("driver", driver),
    ])
}

/// The graphics chip and its driver as Vulkan names them, from an instance of our own: the
/// renderer's says neither. The app brings its own Vulkan on Apple's systems, so the build says it.
#[cfg(not(target_vendor = "apple"))]
fn driver() -> Option<(String, String)> {
    use ash::vk;
    let text = |c: Result<&std::ffi::CStr, std::ffi::FromBytesUntilNulError>| {
        c.map(|c| c.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    // SAFETY: the system's Vulkan loader, which the renderer has loaded too; one instance, its
    // first device's properties, and the instance goes again.
    unsafe {
        let entry = ash::Entry::load().ok()?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_2);
        let i = entry
            .create_instance(
                &vk::InstanceCreateInfo::default().application_info(&app),
                None,
            )
            .ok()?;
        let found = i
            .enumerate_physical_devices()
            .ok()
            .and_then(|d| d.first().copied())
            .map(|d| {
                let p = i.get_physical_device_properties(d);
                let mut more = vk::PhysicalDeviceDriverProperties::default();
                if p.api_version >= vk::API_VERSION_1_2 {
                    let mut all = vk::PhysicalDeviceProperties2::default().push_next(&mut more);
                    i.get_physical_device_properties2(d, &mut all);
                }
                (
                    text(p.device_name_as_c_str()),
                    format!(
                        "{} {} {:#x}",
                        text(more.driver_name_as_c_str()),
                        text(more.driver_info_as_c_str()).replace('\n', " "),
                        p.driver_version
                    ),
                )
            });
        i.destroy_instance(None);
        found
    }
}
#[cfg(target_vendor = "apple")]
const fn driver() -> Option<(String, String)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_the_player_changed_and_no_folder() {
        let line = |key: &str, v: &str| changed(SETTINGS, |k| (k == key).then(|| v.to_owned()));
        assert_eq!(
            line("APH_BATTERY_SAVER", "0"),
            "[about] settings changed: none"
        );
        assert_eq!(
            line("APH_BATTERY_SAVER", "1"),
            "[about] settings changed: APH_BATTERY_SAVER=1 (default 0)"
        );
        assert!(!line("APH_BATTERY_SAVER", "/home/someone/x").contains("someone"));
    }

    #[test]
    fn what_the_preset_changed() {
        let s = |v: &str| v.to_owned();
        assert_eq!(
            preset(&[
                ("APH_RES_SCALE", Some(s("2")), s("1")),
                ("APH_UPSCALE", Some(s("bilinear")), s("bilinear")),
                ("APH_CPU_MODE", None, s("efficient")),
            ]),
            "[about] Battery saver changed: APH_RES_SCALE 2>1, APH_CPU_MODE unset>efficient"
        );
    }

    #[test]
    fn the_device() {
        assert_eq!(
            fields(&[("chip", Some("QTI \"SM8850\"\n".into())), ("os", None)]),
            "[about] chip=\"QTI 'SM8850'\" os=\"unknown\""
        );
        assert_eq!(groups(&[(6, 3628), (2, 4608)]).unwrap(), "6x3628,2x4608");
        let [device, ..] = lines();
        assert!(device.starts_with("[about] device=\""));
    }
}
