//! What a phone tells an app about its battery, heat and clocks, for the `[heat]` line. All that
//! asks Android is here.
//!
//! Android defines the battery's current as below zero while it drains, in microamperes. Phones
//! differ: some give it above zero while it drains, some in milliamperes. Unplugged, a running
//! game only ever drains the battery, and by far more than 20 mA, so an unplugged reading shows
//! both. Before the first one (a phone on its charger from the start) the reading is logged as it
//! came, with `ma=unknown`. In the log, below zero always means the battery drains.
//!
//! A phone with two cells may give the current and voltage of one, so its watts read half.

use std::fmt::Write as _;

/// The battery as Android gave it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Battery {
    /// Tenths of a degree Celsius.
    pub temp: Option<i32>,
    pub millivolts: Option<i32>,
    pub percent: Option<i32>,
    /// `BatteryManager.EXTRA_PLUGGED`: 0 on the battery.
    pub plugged: Option<i32>,
    /// `BATTERY_PROPERTY_CURRENT_NOW`, in the phone's own unit and direction.
    pub current: Option<i64>,
}

impl Battery {
    /// `RecompActivity.powerNow`'s `temp=385 mv=4012 percent=71 plugged=0 current=-1530000`; what
    /// Android did not give is left out there.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let get = |k: &str| {
            text.split_ascii_whitespace()
                .find_map(|f| f.strip_prefix(k)?.strip_prefix('=')?.parse::<i64>().ok())
        };
        let small = |k| get(k).and_then(|v| i32::try_from(v).ok());
        Self {
            temp: small("temp"),
            millivolts: small("mv"),
            percent: small("percent"),
            plugged: small("plugged"),
            current: get("current"),
        }
    }
}

/// How this phone gives the current, once an unplugged reading showed it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Way {
    /// Times a reading: milliamperes, below zero while the battery drains.
    times: Option<f64>,
}

impl Way {
    /// ` battery_c=38.5 battery=71 plugged=no ma=-1530 volts=4.01 watts=-6.1 current_sign=android`.
    #[must_use]
    pub fn fields(&mut self, b: &Battery) -> String {
        if let (Some(0), Some(raw)) = (b.plugged, b.current)
            && raw != 0
        {
            let unit = if raw.abs() >= 20_000 { 1e-3 } else { 1.0 };
            self.times = Some(if raw > 0 { -unit } else { unit });
        }
        let text = |v: Option<String>| v.unwrap_or_else(|| "unknown".into());
        let ma = self.times.zip(b.current).map(|(k, raw)| raw as f64 * k);
        let volts = b.millivolts.map(|v| f64::from(v) / 1000.0);
        let mut s = format!(
            " battery_c={} battery={} plugged={} ma={} volts={} watts={}",
            text(b.temp.map(|t| format!("{:.1}", f64::from(t) / 10.0))),
            text(b.percent.map(|p| p.to_string())),
            text(
                b.plugged
                    .map(|p| if p == 0 { "no" } else { "yes" }.to_owned())
            ),
            text(ma.map(|m| format!("{m:.0}"))),
            text(volts.map(|v| format!("{v:.2}"))),
            text(ma.zip(volts).map(|(m, v)| format!("{:.1}", m * v / 1000.0))),
        );
        match (self.times, b.current) {
            (Some(k), _) => {
                s += if k > 0.0 {
                    " current_sign=android"
                } else {
                    " current_sign=reversed"
                };
            }
            (None, Some(raw)) => {
                let _ = write!(s, " current_sign=unknown current_raw={raw}");
            }
            (None, None) => {}
        }
        s
    }
}

/// The mean of a clock over the looks, with the most it may run at now and at all, in MHz. The
/// phone lowering the middle one is it cooling itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clock {
    sum: u64,
    looks: u64,
    may: u64,
    most: u64,
}

impl Clock {
    pub const fn add(&mut self, now: u64, may: u64, most: u64) {
        self.sum += now;
        self.looks += 1;
        self.may = may;
        self.most = most;
    }

    fn text(self) -> Option<String> {
        let mean = self.sum.checked_div(self.looks)?;
        Some(format!("{mean}/{}/{}", self.may, self.most))
    }
}

/// ` mhz=1804/3628/3628,... gpu_mhz=832 gpu_busy=71`: each group of cores, slowest first by its
/// number, then the graphics chip.
#[must_use]
pub fn clock_fields(cores: &[Clock], gpu_mhz: Option<u64>, gpu_busy: Option<u64>) -> String {
    let cores: Vec<_> = cores.iter().filter_map(|c| c.text()).collect();
    let text = |v: Option<u64>| v.map_or_else(|| "unknown".into(), |v| v.to_string());
    format!(
        " mhz={} gpu_mhz={} gpu_busy={}",
        if cores.is_empty() {
            "unknown".into()
        } else {
            cores.join(",")
        },
        text(gpu_mhz),
        text(gpu_busy)
    )
}

/// ` thermal_status=1 thermal_headroom=0.62`: Android's status (0 none to 6 shutdown) and headroom,
/// where 1.0 is where it starts to slow the phone down and 0.00 is a cool phone.
#[must_use]
pub fn thermal_fields(status: Option<i32>, headroom: Option<f32>) -> String {
    let status = status.map_or_else(|| "unknown".into(), |s| s.to_string());
    let headroom = headroom
        .filter(|h| *h >= 0.0)
        .map_or_else(|| "unknown".into(), |h| format!("{h:.2}"));
    format!(" thermal_status={status} thermal_headroom={headroom}")
}

#[cfg(target_os = "android")]
pub use here::{Clocks, battery, thermal};

#[cfg(target_os = "android")]
mod here {
    use super::{Battery, Clock, clock_fields, thermal_fields};
    use std::ffi::{CStr, c_int, c_void};
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    /// The battery now.
    pub fn battery() -> Battery {
        Battery::parse(&crate::android_restart::power_now().unwrap_or_default())
    }

    type Acquire = unsafe extern "C" fn() -> *mut c_void;
    type Status = unsafe extern "C" fn(*mut c_void) -> c_int;
    type Headroom = unsafe extern "C" fn(*mut c_void, c_int) -> f32;

    struct Thermal {
        /// The manager, kept for the process.
        mgr: usize,
        status: Status,
        headroom: Option<Headroom>,
    }

    fn open() -> Option<Thermal> {
        // SAFETY: dlopen and dlsym by name; each found symbol has the NDK's signature.
        unsafe {
            let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
            if lib.is_null() {
                return None;
            }
            let sym = |n: &CStr| libc::dlsym(lib, n.as_ptr());
            let acquire = sym(c"AThermal_acquireManager");
            let status = sym(c"AThermal_getCurrentThermalStatus");
            let headroom = sym(c"AThermal_getThermalHeadroom");
            if acquire.is_null() || status.is_null() {
                return None;
            }
            let mgr = std::mem::transmute::<*mut c_void, Acquire>(acquire)();
            (!mgr.is_null()).then(|| Thermal {
                mgr: mgr as usize,
                status: std::mem::transmute::<*mut c_void, Status>(status),
                headroom: (!headroom.is_null())
                    .then(|| std::mem::transmute::<*mut c_void, Headroom>(headroom)),
            })
        }
    }

    /// Android's thermal status (API 30) and headroom (API 31), through libandroid where it has
    /// them.
    pub fn thermal() -> String {
        static THERMAL: OnceLock<Option<Thermal>> = OnceLock::new();
        let t = THERMAL.get_or_init(open).as_ref();
        thermal_fields(
            // SAFETY: the manager from AThermal_acquireManager, kept for the process.
            t.map(|t| unsafe { (t.status)(t.mgr as *mut c_void) }),
            // SAFETY: as above.
            t.and_then(|t| Some(unsafe { (t.headroom?)(t.mgr as *mut c_void, 0) })),
        )
    }

    fn number(p: &Path) -> Option<u64> {
        // Some end in "%", some give two numbers.
        let text = std::fs::read_to_string(p).ok()?;
        let digits = text.trim().split(|c: char| !c.is_ascii_digit()).next()?;
        digits.parse().ok()
    }

    /// The files that give the clocks, and what the looks add up to.
    pub struct Clocks {
        cores: Vec<(PathBuf, Clock)>,
        /// The graphics chip's clock file and what a MHz is in it, and its load file.
        gpu_clock: Option<(&'static str, u64)>,
        gpu_load: Option<&'static str>,
        gpu: [(u64, u64); 2],
    }

    /// Where phones keep the graphics chip's clock (Adreno, then Mali and Xclipse).
    const GPU_CLOCK: [(&str, u64); 4] = [
        ("/sys/class/kgsl/kgsl-3d0/gpuclk", 1_000_000),
        ("/sys/class/kgsl/kgsl-3d0/devfreq/cur_freq", 1_000_000),
        ("/sys/kernel/gpu/gpu_clock", 1),
        ("/sys/class/misc/mali0/device/clock", 1),
    ];
    const GPU_LOAD: [&str; 3] = [
        "/sys/class/kgsl/kgsl-3d0/gpu_busy_percentage",
        "/sys/kernel/gpu/gpu_busy",
        "/sys/class/misc/mali0/device/utilization",
    ];

    impl Default for Clocks {
        fn default() -> Self {
            Self {
                cores: (0..16)
                    .map(|n| PathBuf::from(format!("/sys/devices/system/cpu/cpufreq/policy{n}")))
                    .filter(|p| number(&p.join("scaling_cur_freq")).is_some())
                    .map(|p| (p, Clock::default()))
                    .collect(),
                gpu_clock: GPU_CLOCK
                    .into_iter()
                    .find(|(p, _)| number(Path::new(p)).is_some()),
                gpu_load: GPU_LOAD
                    .into_iter()
                    .find(|p| number(Path::new(p)).is_some()),
                gpu: [(0, 0); 2],
            }
        }
    }

    impl Clocks {
        pub fn look(&mut self) {
            for (p, c) in &mut self.cores {
                let read = |f: &str| number(&p.join(f)).map(|khz| khz / 1000);
                if let Some(now) = read("scaling_cur_freq") {
                    let most = read("cpuinfo_max_freq").unwrap_or(0);
                    c.add(now, read("scaling_max_freq").unwrap_or(most), most);
                }
            }
            let clock = self
                .gpu_clock
                .and_then(|(p, mhz)| Some(number(Path::new(p))? / mhz));
            let load = self.gpu_load.and_then(|p| number(Path::new(p)));
            for (to, v) in self.gpu.iter_mut().zip([clock, load]) {
                if let Some(v) = v {
                    *to = (to.0 + v, to.1 + 1);
                }
            }
        }

        /// The means since the last call.
        pub fn fields(&mut self) -> String {
            let cores: Vec<_> = self
                .cores
                .iter_mut()
                .map(|(_, c)| std::mem::take(c))
                .collect();
            let [clock, load] = std::mem::take(&mut self.gpu).map(|(sum, n)| sum.checked_div(n));
            clock_fields(&cores, clock, load)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_current_reads_the_same_whichever_way_a_phone_gives_it() {
        let want = " battery_c=38.5 battery=71 plugged=no ma=-1530 volts=4.01 watts=-6.1";
        for (raw, sign) in [
            ("-1530000", "android"),
            ("1530000", "reversed"),
            ("-1530", "android"),
            ("1530", "reversed"),
        ] {
            let b = Battery::parse(&format!(
                "temp=385 mv=4012 percent=71 plugged=0 current={raw}"
            ));
            assert_eq!(
                Way::default().fields(&b),
                format!("{want} current_sign={sign}")
            );
        }
    }

    #[test]
    fn on_the_charger_the_current_waits_for_an_unplugged_reading() {
        let on = Battery::parse("temp=300 mv=4200 percent=80 plugged=2 current=900");
        let mut way = Way::default();
        assert_eq!(
            way.fields(&on),
            " battery_c=30.0 battery=80 plugged=yes ma=unknown volts=4.20 watts=unknown current_sign=unknown current_raw=900"
        );
        let _ = way.fields(&Battery::parse("plugged=0 current=1500"));
        assert!(way.fields(&on).contains(" ma=-900 "));
    }

    #[test]
    fn what_android_does_not_give_is_unknown() {
        assert_eq!(
            Way::default().fields(&Battery::parse("")),
            " battery_c=unknown battery=unknown plugged=unknown ma=unknown volts=unknown watts=unknown"
        );
        assert_eq!(
            clock_fields(&[], None, None),
            " mhz=unknown gpu_mhz=unknown gpu_busy=unknown"
        );
        assert_eq!(
            thermal_fields(Some(0), Some(f32::NAN)),
            " thermal_status=0 thermal_headroom=unknown"
        );
        assert_eq!(
            thermal_fields(Some(1), Some(0.0)),
            " thermal_status=1 thermal_headroom=0.00"
        );
    }

    #[test]
    fn clocks_are_the_mean_of_the_looks() {
        let mut c = Clock::default();
        c.add(1000, 3000, 3600);
        c.add(2000, 2400, 3600);
        assert_eq!(
            clock_fields(&[c, Clock::default()], Some(832), Some(71)),
            " mhz=1500/2400/3600 gpu_mhz=832 gpu_busy=71"
        );
    }
}
