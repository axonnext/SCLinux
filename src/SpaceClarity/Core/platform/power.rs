//! What the computer can spare right now: its power, its processors, and
//! whether somebody is using it.
use std::{
    fs, io, mem,
    path::Path,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

/// How the computer is powered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Mains,
    Battery,
    /// The computer is set to save power.
    Saver,
}

/// Processor time since the computer started, added up over every processor,
/// in millionths of a second.
#[derive(Clone, Copy, Debug)]
pub struct ProcessorTime {
    pub total: u64,
    pub idle: u64,
    /// The part of it that went to this program.
    pub own: u64,
}

/// A file with one short word in it, as the kernel has them for devices.
fn word(path: impl AsRef<Path>) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    Some(text.trim().to_owned())
}

/// Whether the computer runs on its battery. `supplies` has a folder for each
/// battery and each plug.
fn on_battery(supplies: &Path) -> bool {
    let (mut plugged, mut battery) = (false, false);
    for entry in fs::read_dir(supplies).into_iter().flatten().flatten() {
        let supply = entry.path();
        match word(supply.join("type")).as_deref() {
            Some("Mains" | "USB" | "Wireless") => {
                plugged |= word(supply.join("online")).is_some_and(|online| online != "0");
            }
            // A mouse or a headset has one too.
            Some("Battery") if word(supply.join("scope")).as_deref() != Some("Device") => {
                battery |= word(supply.join("status")).as_deref() == Some("Discharging");
            }
            _ => {}
        }
    }
    battery && !plugged
}

/// Whether the desktop's choice between speed and saving power is on saving.
/// Where the computer's maker has no such setting, it is made in the
/// processor.
fn saving(firmware: &Path, processor: &Path) -> bool {
    match word(firmware) {
        Some(profile) => matches!(profile.as_str(), "low-power" | "quiet"),
        None => word(processor).as_deref() == Some("power"),
    }
}

pub fn power() -> Power {
    /// The work that is shared between threads asks several times a second.
    const VALID: Duration = Duration::from_secs(5);
    static LAST: Mutex<Option<(Instant, Power)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((read, power)) = *last
        && read.elapsed() < VALID
    {
        return power;
    }
    let saver = saving(
        Path::new("/sys/firmware/acpi/platform_profile"),
        Path::new("/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference"),
    );
    let power = if saver {
        Power::Saver
    } else if on_battery(Path::new("/sys/class/power_supply")) {
        Power::Battery
    } else {
        Power::Mains
    };
    *last = Some((Instant::now(), power));
    power
}

pub fn on_ac_power() -> bool {
    !on_battery(Path::new("/sys/class/power_supply"))
}

const SECOND: u64 = 1_000_000;

/// The time of all processors, and the part without anything to do, from the
/// first line of `/proc/stat`.
fn processors(stat: &str, ticks: u64) -> Option<(u64, u64)> {
    let mut times = stat
        .lines()
        .next()?
        .strip_prefix("cpu ")?
        .split_whitespace();
    // The time of guests, at the end, is part of the others already.
    let mut next = || {
        times
            .next()
            .map_or(Some(0), |time| time.parse::<u64>().ok())
    };
    let (user, nice, system, idle) = (next()?, next()?, next()?, next()?);
    let (waiting, interrupts, soft, stolen) = (next()?, next()?, next()?, next()?);
    let idle = idle + waiting;
    let total = user + nice + system + idle + interrupts + soft + stolen;
    let time = |count: u64| count.saturating_mul(SECOND / ticks.clamp(1, SECOND));
    Some((time(total), time(idle)))
}

fn own_time() -> Option<u64> {
    // SAFETY: every field of this struct may be zero, and it outlives the call.
    let used = unsafe {
        let mut used: libc::rusage = mem::zeroed();
        (libc::getrusage(libc::RUSAGE_SELF, &mut used) == 0).then_some(used)?
    };
    let time = |time: libc::timeval| time.tv_sec as u64 * SECOND + time.tv_usec as u64;
    Some(time(used.ru_utime) + time(used.ru_stime))
}

pub fn processor_time() -> Option<ProcessorTime> {
    // SAFETY: this only asks for a number.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let stat = fs::read_to_string("/proc/stat").ok()?;
    let (total, idle) = processors(&stat, u64::try_from(ticks).ok()?)?;
    Some(ProcessorTime {
        total,
        idle,
        own: own_time()?,
    })
}

/// Have this thread wait for everybody else, both for a processor and for a
/// drive. It stays like that until the thread ends.
pub fn work_in_background() {
    /// For this thread only, and only when nobody else uses the drive.
    const PROCESS: libc::c_int = 1;
    const IDLE: libc::c_int = 3 << 13;
    // SAFETY: these calls only change how important this thread is. Linux
    // takes each thread for a process here.
    unsafe {
        let thread = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, thread, 15);
        libc::syscall(libc::SYS_ioprio_set, PROCESS, 0, IDLE);
    }
}

/// How long nobody has used the keyboard or the mouse. Desktops answer this in
/// different ways, and a few don't at all.
pub fn idle_seconds() -> u64 {
    let Ok(session) = zbus::blocking::Connection::session() else {
        return 0;
    };
    let gnome = session.call_method(
        Some("org.gnome.Mutter.IdleMonitor"),
        "/org/gnome/Mutter/IdleMonitor/Core",
        Some("org.gnome.Mutter.IdleMonitor"),
        "GetIdletime",
        &(),
    );
    if let Ok(reply) = gnome
        && let Ok(time) = reply.body().deserialize::<u64>()
    {
        return time / 1000;
    }
    session_idle().unwrap_or(0)
}

/// What the desktop told the system about the session of this account.
fn session_idle() -> Option<u64> {
    let system = zbus::blocking::Connection::system().ok()?;
    let property = |name: &str| {
        let reply = system.call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1/session/auto",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.login1.Session", name),
        );
        let body = reply.ok()?.body();
        body.deserialize::<zbus::zvariant::OwnedValue>().ok()
    };
    if !bool::try_from(property("IdleHint")?).ok()? {
        return Some(0);
    }
    let since = u64::try_from(property("IdleSinceHint")?).ok()?;
    Some(crate::Core::now().saturating_sub(since / SECOND))
}

/// How many files this program may have open at once.
fn open_files() -> io::Result<libc::rlimit> {
    // SAFETY: every field of this struct may be zero, and it outlives the call.
    unsafe {
        let mut limit: libc::rlimit = mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 {
            Ok(limit)
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

/// The usual limit, which programs that SpaceClarity starts get back. Some
/// old ones can't handle more.
static USUAL: Mutex<Option<libc::rlim_t>> = Mutex::new(None);

/// A scan keeps the folders open that it is in. Linux starts every program
/// with a low limit, and lets it ask for more.
pub(crate) fn allow_many_open_files() {
    let Ok(mut limit) = open_files() else { return };
    let usual = limit.rlim_cur;
    limit.rlim_cur = limit.rlim_max.min(1 << 20);
    // SAFETY: the struct is complete.
    if usual < limit.rlim_cur && unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) } == 0 {
        *USUAL.lock().unwrap_or_else(PoisonError::into_inner) = Some(usual);
    }
}

/// The limit to give back to a program that is about to start.
pub(super) fn usual_limit() -> Option<libc::rlimit> {
    let usual = (*USUAL.lock().unwrap_or_else(PoisonError::into_inner))?;
    let mut limit = open_files().ok()?;
    limit.rlim_cur = usual;
    Some(limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let path =
                crate::Core::tests_folder().join(format!("sc-power-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn supply(&self, name: &str, files: &[(&str, &str)]) {
            let folder = self.0.join(name);
            fs::create_dir_all(&folder).unwrap();
            for (file, text) in files {
                fs::write(folder.join(file), format!("{text}\n")).unwrap();
            }
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_a_laptop_without_its_plug_is_on_battery() {
        let scratch = Scratch::new("supply");
        assert!(!on_battery(&scratch.0) && !on_battery(&scratch.0.join("missing")));
        scratch.supply(
            "mouse",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("status", "Discharging"),
            ],
        );
        assert!(!on_battery(&scratch.0));
        scratch.supply("BAT0", &[("type", "Battery"), ("status", "Discharging")]);
        assert!(on_battery(&scratch.0));
        scratch.supply("AC", &[("type", "Mains"), ("online", "0")]);
        assert!(on_battery(&scratch.0));
        scratch.supply("AC", &[("type", "Mains"), ("online", "1")]);
        assert!(!on_battery(&scratch.0));
    }

    #[test]
    fn the_makers_setting_comes_before_the_processors() {
        let scratch = Scratch::new("saver");
        let (firmware, processor) = (scratch.0.join("profile"), scratch.0.join("preference"));
        assert!(!saving(&firmware, &processor));
        fs::write(&processor, "power\n").unwrap();
        assert!(saving(&firmware, &processor));
        fs::write(&firmware, "balanced\n").unwrap();
        assert!(!saving(&firmware, &processor));
        fs::write(&firmware, "low-power\n").unwrap();
        assert!(saving(&firmware, &processor));
    }

    #[test]
    fn the_time_of_the_processors_adds_up() {
        let stat = "cpu  100 10 50 800 40 5 5 10 30 0\ncpu0 1 2 3 4\n";
        assert_eq!(processors(stat, 100), Some((10_200_000, 8_400_000)));
        assert_eq!(processors("cpu0 1 2 3 4", 100), None);
        // Old kernels have fewer numbers.
        assert_eq!(processors("cpu  1 1 1 1", 100), Some((40_000, 10_000)));
        let now = processor_time().unwrap();
        assert!(now.total >= now.idle && now.total > 0);
    }

    #[test]
    fn a_thread_in_the_background_lets_others_go_first() {
        std::thread::spawn(|| {
            work_in_background();
            // SAFETY: this only asks for numbers.
            unsafe {
                let thread = libc::syscall(libc::SYS_gettid) as libc::id_t;
                assert_eq!(libc::getpriority(libc::PRIO_PROCESS, thread), 15);
                let drive = libc::syscall(libc::SYS_ioprio_get, 1, 0);
                assert_eq!(drive >> 13, 3);
            }
        })
        .join()
        .unwrap();
    }
}
