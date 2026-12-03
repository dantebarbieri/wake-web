//! The seam between the web app and the machines. Everything that touches the
//! network (probes, magic packets, SSH) lives behind [`Fleet`], so the wake
//! library can be swapped in without changing the API or the PWA.

use std::collections::HashMap;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, SystemTime};

use serde::Serialize;

/// A machine the app can show, as known to wake.
#[derive(Clone, Debug, Serialize)]
pub struct Machine {
    pub id: String,
    pub name: String,
    pub description: String,
    /// One of `desktop`, `mac`, `server`, `console` or `generic`; the PWA picks the artwork.
    pub icon: String,
    /// Wake-on-LAN (or IPMI) can bring it up.
    pub can_wake: bool,
    /// wake knows how to put it to sleep over SSH.
    pub can_sleep: bool,
    /// The machine serving this API; it can't be asleep and won't be put to sleep.
    pub is_self: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub awake: bool,
    /// How quickly it answered the probe, if it did.
    pub latency: Option<Duration>,
    pub uptime: Option<Uptime>,
}

/// How long an awake machine has been running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Uptime {
    /// Since boot.
    pub total: Duration,
    /// Since the latest boot or resume from sleep; equals `total` when unknown.
    pub awake: Duration,
    /// `None` when the resume time couldn't be read.
    pub woke_from: Option<WokeFrom>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WokeFrom {
    Boot,
    Resume,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Wake,
    Sleep,
}

impl Action {
    pub fn verb(self) -> &'static str {
        match self {
            Action::Wake => "wake",
            Action::Sleep => "sleep",
        }
    }
}

/// Blocking operations, run on tokio's blocking pool. `run` may take minutes:
/// waking waits for the machine's readiness port, sleeping watches it go offline.
pub trait Fleet: Send + Sync + 'static {
    fn machines(&self) -> Vec<Machine>;
    /// Quick reachability check; must return within a few seconds.
    fn status(&self, id: &str) -> Status;
    /// Ok with a one-line summary, or Err with one line explaining why it didn't.
    fn run(&self, id: &str, action: Action) -> Result<String, String>;
}

/// An in-memory stand-in for the house, for trying the PWA without a LAN
/// (`--demo`) and for tests.
pub struct DemoFleet {
    machines: Vec<Machine>,
    power: Mutex<HashMap<String, DemoPower>>,
    delay: Duration,
}

#[derive(Clone, Copy, Default)]
struct DemoPower {
    /// Kept while asleep, so the next wake is a resume.
    booted: Option<SystemTime>,
    /// Set while awake.
    woke: Option<(SystemTime, WokeFrom)>,
}

impl DemoFleet {
    pub fn new(instance: &str, delay: Duration) -> Self {
        let machine =
            |id: &str, name: &str, description: &str, icon: &str, can_sleep: bool| Machine {
                id: id.into(),
                name: name.into(),
                description: description.into(),
                icon: icon.into(),
                can_wake: true,
                can_sleep,
                is_self: id.eq_ignore_ascii_case(instance),
            };
        let machines = vec![
            machine("totoro", "Totoro", "Windows desktop", "desktop", true),
            machine("no-face", "No-Face", "Mac Studio", "mac", false),
            machine("calcifer", "Calcifer", "Home server", "server", false),
            machine("jiji", "Jiji", "Steam Machine", "console", true),
        ];
        let now = SystemTime::now();
        let ago = |hours: u64| {
            now.checked_sub(Duration::from_secs(hours * 3_600))
                .unwrap_or(now)
        };
        let booted = |hours| DemoPower {
            booted: Some(ago(hours)),
            woke: Some((ago(hours), WokeFrom::Boot)),
        };
        let power = machines
            .iter()
            .map(|m| {
                let power = match m.id.as_str() {
                    _ if m.is_self => booted(24),
                    "calcifer" => booted(12 * 24),
                    // Resumed from sleep: shows both awake time and total uptime.
                    "no-face" => DemoPower {
                        booted: Some(ago(6 * 24)),
                        woke: Some((ago(2), WokeFrom::Resume)),
                    },
                    // Asleep, but booted before: waking it resumes.
                    "jiji" => DemoPower {
                        booted: Some(ago(2 * 24)),
                        woke: None,
                    },
                    _ => DemoPower::default(),
                };
                (m.id.clone(), power)
            })
            .collect();
        Self {
            machines,
            power: Mutex::new(power),
            delay,
        }
    }
}

impl Fleet for DemoFleet {
    fn machines(&self) -> Vec<Machine> {
        self.machines.clone()
    }

    fn status(&self, id: &str) -> Status {
        let power = self.power.lock().unwrap().get(id).copied();
        let woke = power.and_then(|p| p.woke);
        let uptime = woke.and_then(|(at, woke_from)| {
            let awake = at.elapsed().ok()?;
            let total = power?.booted?.elapsed().ok()?.max(awake);
            Some(Uptime {
                total,
                awake,
                woke_from: Some(woke_from),
            })
        });
        Status {
            awake: woke.is_some(),
            latency: woke.map(|_| Duration::from_millis(3)),
            uptime,
        }
    }

    fn run(&self, id: &str, action: Action) -> Result<String, String> {
        thread::sleep(self.delay);
        let mut states = self.power.lock().unwrap();
        let state = states.get_mut(id).ok_or("no such machine")?;
        match action {
            Action::Wake => {
                if state.woke.is_none() {
                    let now = SystemTime::now();
                    let from = if state.booted.is_some() {
                        WokeFrom::Resume
                    } else {
                        WokeFrom::Boot
                    };
                    state.booted.get_or_insert(now);
                    state.woke = Some((now, from));
                }
                Ok("awake (demo)".into())
            }
            Action::Sleep => {
                state.woke = None;
                Ok("asleep (demo)".into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_wakes_and_sleeps() {
        let fleet = DemoFleet::new("calcifer", Duration::ZERO);
        assert!(fleet
            .machines()
            .iter()
            .any(|m| m.id == "calcifer" && m.is_self));
        assert!(!fleet.status("totoro").awake);
        fleet.run("totoro", Action::Wake).unwrap();
        let status = fleet.status("totoro");
        assert!(status.awake);
        assert_eq!(status.uptime.unwrap().woke_from, Some(WokeFrom::Boot));
        fleet.run("totoro", Action::Sleep).unwrap();
        assert!(!fleet.status("totoro").awake);
        fleet.run("totoro", Action::Wake).unwrap();
        assert_eq!(
            fleet.status("totoro").uptime.unwrap().woke_from,
            Some(WokeFrom::Resume)
        );
        assert!(fleet.run("toaster", Action::Wake).is_err());
    }
}
