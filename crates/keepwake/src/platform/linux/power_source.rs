use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use super::Battery;

const POWER_SUPPLY: &str = "/sys/class/power_supply";
const THERMAL: &str = "/sys/class/thermal";
/// Thousandths of a degree Celsius. The kernel shuts down at the limit, so the session must end before it.
const MARGIN: i64 = 5_000;
/// Time between the two readings that must both be too hot.
const SECOND_READING: Duration = Duration::from_secs(1);
/// Thousandths of a degree Celsius. Some firmware reports limits such as -273 or 0 for "not set".
const REAL_LIMITS: std::ops::RangeInclusive<i64> = 1..=150_000;

fn read(path: PathBuf) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
}

fn number(path: PathBuf) -> Option<i64> {
    read(path)?.parse().ok()
}

fn entries(folder: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
}

pub fn battery() -> Option<Battery> {
    battery_in(Path::new(POWER_SUPPLY))
}

pub(super) fn battery_in(folder: &Path) -> Option<Battery> {
    // Percent and size of each battery. The name of a size tells its unit.
    let mut batteries: Vec<(i64, Option<(&'static str, i64)>)> = Vec::new();
    let (mut online, mut discharging, mut charging) = (false, false, false);
    for supply in entries(folder) {
        let text = |file| read(supply.join(file));
        // A mouse or a headset reports its own battery with this scope.
        if text("scope").as_deref() == Some("Device") {
            continue;
        }
        match text("type").as_deref() {
            Some("Mains" | "USB") => {
                online |= number(supply.join("online")).is_some_and(|value| value > 0);
            }
            Some("Battery") if text("present").as_deref() != Some("0") => {
                let Some(percent) = number(supply.join("capacity")) else {
                    continue;
                };
                match text("status").as_deref() {
                    Some("Discharging") => discharging = true,
                    Some("Charging" | "Full" | "Not charging") => charging = true,
                    _ => {}
                }
                let size = ["energy_full", "charge_full"].into_iter().find_map(|name| {
                    let size = number(supply.join(name)).filter(|&size| size > 0)?;
                    Some((name, size))
                });
                batteries.push((percent.clamp(0, 100), size));
            }
            _ => {}
        }
    }
    let unit = |size: Option<(&'static str, i64)>| size.map(|(name, _)| name);
    let first = unit(batteries.first()?.1);
    // Sizes with different units cannot be compared, so all batteries then count the same.
    let comparable = batteries.iter().all(|&(_, size)| unit(size) == first);
    let weight = |size: Option<(&str, i64)>| size.filter(|_| comparable).map_or(1, |(_, n)| n);
    let total: i64 = batteries.iter().map(|&(_, size)| weight(size)).sum();
    let charge: i64 = batteries
        .iter()
        .map(|&(percent, size)| percent * weight(size))
        .sum();
    Some(Battery {
        percent: (charge / total) as u8,
        on_ac: !discharging && (online || charging),
    })
}

pub fn overheating() -> Option<bool> {
    confirmed(|| overheating_in(Path::new(THERMAL)), SECOND_READING)
}

pub(super) fn confirmed(mut read: impl FnMut() -> Option<bool>, pause: Duration) -> Option<bool> {
    let first = read();
    if first != Some(true) {
        return first;
    }
    thread::sleep(pause);
    read()
}

/// True when a zone comes close to its `critical` limit. A long build can reach the other limits, `hot` included.
pub(super) fn overheating_in(folder: &Path) -> Option<bool> {
    let mut result = None;
    for zone in entries(folder) {
        let is_zone = zone
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("thermal_zone"));
        if !is_zone || read(zone.join("mode")).as_deref() == Some("disabled") {
            continue;
        }
        let Some(temperature) = number(zone.join("temp")) else {
            continue;
        };
        for index in 0.. {
            let Some(kind) = read(zone.join(format!("trip_point_{index}_type"))) else {
                break;
            };
            if kind != "critical" {
                continue;
            }
            let limit = number(zone.join(format!("trip_point_{index}_temp")));
            if let Some(limit) = limit.filter(|limit| REAL_LIMITS.contains(limit)) {
                result = Some(result == Some(true) || temperature >= limit - MARGIN);
            }
        }
    }
    result
}
