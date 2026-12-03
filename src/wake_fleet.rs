//! [`Fleet`] backed by the wake library: the real machines on the LAN.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use wake::{IpmiOutcome, Kind, SleepOptions, SshConfig, StatusOptions, WakeError, WakeOptions};

use crate::fleet::{Action, Fleet, Machine, Status, Uptime, WokeFrom};

/// How long fetched boot and wake times are trusted while the machine keeps
/// answering, so polling doesn't open an SSH connection to every machine each time.
const BOOT_TIME_TTL: Duration = Duration::from_secs(300);

/// A machine can sleep and resume between polls nobody made (the app was closed,
/// or someone woke it at the keyboard), which changes its wake time. So cached
/// times only count while probes keep finding it awake at least this often:
/// a bit over the PWA's idle refresh.
const SEEN_AWAKE_GAP: Duration = Duration::from_secs(45);

/// When a machine booted and last woke, as absolute times so cached values keep counting.
#[derive(Clone, Copy)]
struct PowerTimes {
    booted: SystemTime,
    woke: SystemTime,
    woke_from: Option<WokeFrom>,
    fetched: Instant,
    /// The latest probe that found the machine awake.
    seen: Instant,
}

impl PowerTimes {
    fn new(uptime: &wake::Uptime) -> Self {
        let woke_from = uptime.woke_from.map(|w| match w {
            wake::WokeFrom::Resume => WokeFrom::Resume,
            _ => WokeFrom::Boot,
        });
        Self::at(uptime.total, uptime.awake, woke_from)
    }

    fn at(total: Duration, awake: Duration, woke_from: Option<WokeFrom>) -> Self {
        let now = SystemTime::now();
        let ago = |d| now.checked_sub(d).unwrap_or(now);
        Self {
            booted: ago(total),
            woke: ago(awake),
            woke_from,
            fetched: Instant::now(),
            seen: Instant::now(),
        }
    }

    fn fresh(&self) -> bool {
        self.fetched.elapsed() < BOOT_TIME_TTL && self.seen.elapsed() < SEEN_AWAKE_GAP
    }

    fn uptime(&self) -> Option<Uptime> {
        let total = self.booted.elapsed().ok()?;
        Some(Uptime {
            total,
            awake: self.woke.elapsed().map_or(total, |a| a.min(total)),
            woke_from: self.woke_from,
        })
    }
}

pub struct WakeFleet {
    machines: Vec<(wake::Machine, Machine)>,
    status: StatusOptions,
    wake: WakeOptions,
    sleep: SleepOptions,
    /// Boot and wake times per machine id.
    boot_times: Mutex<HashMap<&'static str, PowerTimes>>,
}

pub struct WakeFleetOptions {
    /// Instance name; a machine with this id counts as this one even if wake
    /// doesn't recognize the local MAC addresses (e.g. in a container).
    pub instance: String,
    pub ssh: SshConfig,
    /// How long a wake waits for the machine's readiness port.
    pub wake_wait: Duration,
}

impl WakeFleet {
    pub fn new(options: WakeFleetOptions) -> Self {
        let this = wake::this_machine();
        let machines = wake::machines()
            .map(|m| {
                let is_self = this == Some(m) || m.id().eq_ignore_ascii_case(&options.instance);
                (m, describe(m, is_self))
            })
            .collect();
        Self {
            machines,
            status: StatusOptions {
                probe_timeout: Duration::from_millis(1500),
                uptime: true,
                uptime_timeout: Duration::from_secs(3),
                ssh: options.ssh.clone(),
            },
            wake: WakeOptions {
                wait: Some(options.wake_wait),
                uptime: true,
                ssh: options.ssh.clone(),
                ..WakeOptions::default()
            },
            sleep: SleepOptions {
                verify: true,
                ssh: options.ssh,
            },
            boot_times: Mutex::default(),
        }
    }

    fn find(&self, id: &str) -> Option<&(wake::Machine, Machine)> {
        self.machines.iter().find(|(m, _)| m.id() == id)
    }
}

fn describe(m: wake::Machine, is_self: bool) -> Machine {
    Machine {
        id: m.id().into(),
        name: m.display_name().into(),
        description: m.short_description().into(),
        icon: icon(m.kind()).into(),
        can_wake: !m.macs().is_empty() || m.bmc().is_some(),
        can_sleep: m.can_sleep(),
        is_self,
    }
}

fn icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Desktop => "desktop",
        Kind::Mac => "mac",
        Kind::Server => "server",
        Kind::Console => "console",
        _ => "generic",
    }
}

fn secs(d: Duration) -> String {
    let s = d.as_secs_f64();
    if s < 10.0 {
        format!("{s:.1}s")
    } else {
        format!("{s:.0}s")
    }
}

fn ipmi_note(outcome: &IpmiOutcome) -> Option<String> {
    match outcome {
        IpmiOutcome::Requested => Some("BMC power-on requested".into()),
        IpmiOutcome::Failed(e) => Some(format!("IPMI failed: {e}")),
        IpmiOutcome::MissingPassword => Some("IPMI_PASSWORD isn't set".into()),
        IpmiOutcome::NotInstalled => Some("ipmitool isn't installed".into()),
        IpmiOutcome::NotAttempted | IpmiOutcome::NotConfigured => None,
    }
}

fn with_note(message: String, note: Option<String>) -> String {
    match note {
        Some(note) => format!("{message} · {note}"),
        None => message,
    }
}

impl Fleet for WakeFleet {
    fn machines(&self) -> Vec<Machine> {
        self.machines.iter().map(|(_, m)| m.clone()).collect()
    }

    fn status(&self, id: &str) -> Status {
        let Some((machine, _)) = self.find(id) else {
            return Status {
                awake: false,
                latency: None,
                uptime: None,
            };
        };
        let id = machine.id();
        let cached = self
            .boot_times
            .lock()
            .unwrap()
            .get(id)
            .filter(|t| t.fresh())
            .copied();
        let options = StatusOptions {
            uptime: machine.has_uptime() && cached.is_none(),
            ..self.status.clone()
        };
        let status = wake::status(*machine, &options);
        let awake = status.awake();
        let mut boot_times = self.boot_times.lock().unwrap();
        let uptime = if !awake {
            boot_times.remove(id);
            None
        } else if let Some(Ok(uptime)) = &status.uptime {
            let times = PowerTimes::new(uptime);
            boot_times.insert(id, times);
            times.uptime()
        } else {
            if let Some(Err(e)) = &status.uptime {
                tracing::debug!(machine = id, "uptime unavailable: {e}");
            }
            if cached.is_some() {
                if let Some(times) = boot_times.get_mut(id) {
                    times.seen = Instant::now();
                }
            }
            cached.and_then(|t| t.uptime())
        };
        Status {
            awake,
            latency: status.latency,
            uptime,
        }
    }

    fn run(&self, id: &str, action: Action) -> Result<String, String> {
        let (machine, _) = self.find(id).ok_or("no such machine")?;
        self.boot_times.lock().unwrap().remove(machine.id());
        match action {
            Action::Wake => match wake::wake(*machine, &self.wake) {
                Ok(report) if report.already_awake => {
                    if let Some(Ok(uptime)) = &report.uptime {
                        self.boot_times
                            .lock()
                            .unwrap()
                            .insert(machine.id(), PowerTimes::new(uptime));
                    }
                    Ok("already awake".into())
                }
                Ok(report) => {
                    let message = match report.awake_after {
                        Some(after) => format!("awake after {}", secs(after)),
                        None => "magic packet sent".into(),
                    };
                    Ok(with_note(message, ipmi_note(&report.ipmi)))
                }
                Err(WakeError::ThisMachine(_)) => Ok("already awake (this server)".into()),
                Err(e) => {
                    let note = match &e {
                        WakeError::NoAnswer { ipmi, .. } => ipmi_note(ipmi),
                        _ => None,
                    };
                    let hint = machine.hint();
                    let message = with_note(e.to_string(), note);
                    Err(if hint.is_empty() {
                        message
                    } else {
                        format!("{message} · {hint}")
                    })
                }
            },
            Action::Sleep => match wake::sleep(*machine, &self.sleep) {
                Ok(report) if report.confirmed => Ok(format!("{} confirmed", report.mode.noun())),
                Ok(report) => Ok(format!("{} requested", report.mode.noun())),
                Err(e) => Err(e.to_string()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fleet(instance: &str) -> WakeFleet {
        WakeFleet::new(WakeFleetOptions {
            instance: instance.into(),
            ssh: SshConfig::default(),
            wake_wait: Duration::from_secs(1),
        })
    }

    #[test]
    fn maps_wake_presets_to_cards() {
        let machines = fleet("calcifer").machines();
        let card = |id: &str| machines.iter().find(|m| m.id == id).unwrap().clone();
        let icons: Vec<_> = ["totoro", "no-face", "calcifer", "jiji"]
            .iter()
            .map(|id| card(id).icon)
            .collect();
        assert_eq!(icons, ["desktop", "mac", "server", "console"]);
        assert!(card("calcifer").is_self);
        assert!(!card("totoro").is_self);
        assert!(card("totoro").can_sleep && card("jiji").can_sleep);
        assert!(!card("no-face").can_sleep && !card("calcifer").can_sleep);
        assert!(machines.iter().all(|m| m.can_wake));
        let descriptions: Vec<_> = ["totoro", "no-face", "calcifer", "jiji"]
            .iter()
            .map(|id| card(id).description)
            .collect();
        assert_eq!(
            descriptions,
            [
                "Windows desktop",
                "Mac Studio",
                "Home server",
                "Steam Machine"
            ]
        );
    }

    #[test]
    fn cached_times_expire_when_the_machine_went_unobserved() {
        let hour = Duration::from_secs(3_600);
        let mut times = PowerTimes::at(48 * hour, hour, Some(WokeFrom::Resume));
        assert!(times.fresh());
        let uptime = times.uptime().unwrap();
        assert!(uptime.awake < uptime.total);
        let Some(earlier) = Instant::now().checked_sub(SEEN_AWAKE_GAP) else {
            return;
        };
        times.seen = earlier;
        assert!(!times.fresh());
    }

    #[test]
    fn every_ssh_use_gets_the_configured_key() {
        let ssh = SshConfig::default().with_identity_file("/var/lib/wake-web/id_ed25519");
        let fleet = WakeFleet::new(WakeFleetOptions {
            instance: "calcifer".into(),
            ssh: ssh.clone(),
            wake_wait: Duration::from_secs(1),
        });
        assert_eq!(fleet.status.ssh, ssh);
        assert_eq!(fleet.wake.ssh, ssh);
        assert_eq!(fleet.sleep.ssh, ssh);
    }

    #[test]
    fn unknown_machines_are_rejected() {
        let fleet = fleet("nowhere");
        assert!(fleet.run("toaster", Action::Wake).is_err());
        assert!(!fleet.status("toaster").awake);
    }
}
