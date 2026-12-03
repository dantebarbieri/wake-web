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
    pub uptime: Option<Duration>,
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
    awake_since: Mutex<HashMap<String, Option<SystemTime>>>,
    delay: Duration,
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
            machine("calcifer", "Calcifer", "Homeserver", "server", false),
            machine("jiji", "Jiji", "SteamOS Steam Machine", "console", true),
        ];
        let now = SystemTime::now();
        let days_ago = |d: u64| {
            now.checked_sub(Duration::from_secs(d * 86_400))
                .unwrap_or(now)
        };
        let awake_since = machines
            .iter()
            .map(|m| {
                let since = match m.id.as_str() {
                    _ if m.is_self => Some(days_ago(1)),
                    "calcifer" => Some(days_ago(12)),
                    "no-face" => Some(days_ago(3)),
                    _ => None,
                };
                (m.id.clone(), since)
            })
            .collect();
        Self {
            machines,
            awake_since: Mutex::new(awake_since),
            delay,
        }
    }
}

impl Fleet for DemoFleet {
    fn machines(&self) -> Vec<Machine> {
        self.machines.clone()
    }

    fn status(&self, id: &str) -> Status {
        let since = self.awake_since.lock().unwrap().get(id).copied().flatten();
        Status {
            awake: since.is_some(),
            uptime: since.and_then(|s| s.elapsed().ok()),
        }
    }

    fn run(&self, id: &str, action: Action) -> Result<String, String> {
        thread::sleep(self.delay);
        let mut states = self.awake_since.lock().unwrap();
        let state = states.get_mut(id).ok_or("no such machine")?;
        match action {
            Action::Wake => {
                state.get_or_insert_with(SystemTime::now);
                Ok("awake (demo)".into())
            }
            Action::Sleep => {
                *state = None;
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
        assert!(fleet.status("totoro").awake);
        fleet.run("totoro", Action::Sleep).unwrap();
        assert!(!fleet.status("totoro").awake);
        assert!(fleet.run("toaster", Action::Wake).is_err());
    }
}
