//! Logic that calls no Windows function, so its tests can run on any system.

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

/// The lid close action "Do nothing" (Microsoft: LIDACTION, index 0).
const DO_NOTHING: u32 = 0;
/// "Shut down", the last lid close action that Microsoft lists.
const LAST_ACTION: u32 = 3;

/// 100-nanosecond steps from 1601, where FILETIME starts, to 1970.
pub const EPOCH_TICKS: u64 = 116_444_736_000_000_000;
const TICK_NANOSECONDS: u128 = 100;

/// A Unix time as a FILETIME number. It rounds up, so a timer does not end early.
pub fn filetime(time: Duration) -> i64 {
    (u128::from(EPOCH_TICKS) + time.as_nanos().div_ceil(TICK_NANOSECONDS)) as i64
}

/// The lid close actions of one power plan. A plan GUID is kept as a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Saved {
    pub scheme: u128,
    pub ac: u32,
    pub dc: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub text: String,
    /// A group policy forbids the change, so a retry cannot help.
    pub policy: bool,
}

impl<T: Into<String>> From<T> for Failure {
    fn from(text: T) -> Self {
        Self {
            text: text.into(),
            policy: false,
        }
    }
}

/// The part of the Windows power settings that the lid guard needs, and the marker.
pub trait LidStore {
    fn active(&self) -> Result<u128, Failure>;
    /// `None` when the plan does not exist.
    fn read(&self, scheme: u128) -> Result<Option<Saved>, Failure>;
    /// Writes both values. In the active plan, they take effect only after `activate`.
    fn write(&self, values: Saved) -> Result<(), Failure>;
    /// Makes the plan the active one, even if it is that already.
    fn activate(&self, scheme: u128) -> Result<(), Failure>;
    /// What a dead guard left in the marker. Empty when there is no marker.
    fn left_over(&self) -> Result<Vec<Saved>, Failure>;
    /// Adds a plan to the marker, and returns when it is on the disk.
    fn mark(&self, saved: Saved) -> Result<(), Failure>;
    fn delete_marker(&self) -> Result<(), Failure>;
}

/// The plans that keepwake changed and has not restored yet.
#[derive(Debug, Default)]
pub struct Held {
    plans: Vec<Saved>,
    current: Option<u128>,
    /// Set by `restore`, so that a late event cannot hold a plan again.
    ended: bool,
}

impl Held {
    /// Restores what a dead guard left, and starts with nothing held.
    pub fn new(store: &impl LidStore) -> Result<Self, Failure> {
        let mut left = Self {
            plans: store.left_over()?,
            ..Self::default()
        };
        left.restore(store)?;
        Ok(Self::default())
    }

    /// Sets the lid actions of the active plan to "Do nothing". The plan that was held before gets its
    /// values back. After an error, `restore` puts back everything that this changed.
    pub fn follow(&mut self, store: &impl LidStore) -> Result<(), Failure> {
        if self.ended {
            return Ok(());
        }
        let active = store.active()?;
        self.current = self.current.filter(|&current| current == active);
        // A plan that fails here stays in the list, and each later call tries it again.
        let _ = self.restore_plans(store);
        if self.current.is_some() {
            return Ok(());
        }
        if self.plans.iter().all(|plan| plan.scheme != active) {
            let saved = store.read(active)?.ok_or(
                "The active power plan does not exist. Select a power plan in Windows, then try again.",
            )?;
            if saved.ac.max(saved.dc) > LAST_ACTION {
                return Err("The lid setting has a value that keepwake does not know. Select a lid action in the Windows power options, then try again.".into());
            }
            // If Windows refuses this, the guard could change the values but never put them back into effect.
            apply(store, active)?;
            // The marker keeps the lines of restored plans. If the user sets such a plan to "Do nothing"
            // and the guard then dies, the next guard undoes that choice. A shorter marker would risk
            // the old values at a power loss.
            store.mark(saved)?;
            self.plans.push(saved);
        }
        let off = Saved {
            scheme: active,
            ac: DO_NOTHING,
            dc: DO_NOTHING,
        };
        store.write(off)?;
        apply(store, active)?;
        if store.read(active)? != Some(off) {
            return Err("Windows did not keep the new lid setting. A program of the computer maker may control it.".into());
        }
        self.current = Some(active);
        Ok(())
    }

    /// Restores every plan, then deletes the marker. After an error, call it again.
    /// Windows writes the power settings to the disk later, so a power loss right after this may leave
    /// "Do nothing" with no marker.
    pub fn restore(&mut self, store: &impl LidStore) -> Result<(), Failure> {
        self.ended = true;
        self.current = None;
        self.restore_plans(store)?;
        store.delete_marker()
    }

    /// Tries every plan except the current one, and keeps those that failed. Returns the first error that
    /// a retry can solve, or else the first one.
    fn restore_plans(&mut self, store: &impl LidStore) -> Result<(), Failure> {
        let mut result = Ok(());
        let current = self.current;
        self.plans.retain(|&plan| {
            if current == Some(plan.scheme) {
                return true;
            }
            let Err(e) = restore_plan(store, plan) else {
                return false;
            };
            if result
                .as_ref()
                .map_or_else(|first: &Failure| first.policy && !e.policy, |()| true)
            {
                result = Err(e);
            }
            true
        });
        result
    }
}

/// Makes written values take effect, if the plan is the active one.
fn apply(store: &impl LidStore, scheme: u128) -> Result<(), Failure> {
    if store.active()? == scheme {
        store.activate(scheme)?;
    }
    Ok(())
}

/// A value that is no longer "Do nothing" was changed by the user, so it stays.
fn restore_plan(store: &impl LidStore, saved: Saved) -> Result<(), Failure> {
    let Some(now) = store.read(saved.scheme)? else {
        return Ok(());
    };
    let pick = |now, saved| if now == DO_NOTHING { saved } else { now };
    let want = Saved {
        ac: pick(now.ac, saved.ac),
        dc: pick(now.dc, saved.dc),
        ..saved
    };
    if want != now {
        store.write(want)?;
        if store.read(saved.scheme)? != Some(want) {
            return Err("Windows did not keep the restored lid setting.".into());
        }
    }
    // Also when the values were right already: an earlier try may have failed just before this.
    apply(store, saved.scheme)
}

/// One line per plan. The GUID has the form that `powercfg` accepts, so a person can restore it by hand.
pub fn marker_line(saved: Saved) -> String {
    let g = saved.scheme;
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x} {} {}\n",
        g >> 96,
        (g >> 80) & 0xffff,
        (g >> 64) & 0xffff,
        (g >> 48) & 0xffff,
        g & 0xffff_ffff_ffff,
        saved.ac,
        saved.dc
    )
}

/// The largest marker in bytes. It has room for more than 10,000 plan switches in one session.
pub const MAX_MARKER: u64 = 1 << 20;

/// `None` = damaged or too large. The last line of a plan replaces the earlier ones. An unfinished last
/// line does not count, because a plan changes only after its line is on the disk.
pub fn parse_marker(text: &[u8]) -> Option<Vec<Saved>> {
    if text.len() as u64 > MAX_MARKER {
        return None;
    }
    let mut plans: Vec<Saved> = Vec::new();
    for line in text.split_inclusive(|&b| b == b'\n') {
        if line.ends_with(b"\n") {
            let saved = parse_line(std::str::from_utf8(line).ok()?)?;
            plans.retain(|plan| plan.scheme != saved.scheme);
            plans.push(saved);
        }
    }
    Some(plans)
}

fn parse_line(line: &str) -> Option<Saved> {
    let mut parts = line.trim_end().split(' ');
    let scheme = u128::from_str_radix(&parts.next()?.replace('-', ""), 16).ok()?;
    let mut action = || parts.next()?.parse().ok().filter(|&a| a <= LAST_ACTION);
    let saved = Saved {
        scheme,
        ac: action()?,
        dc: action()?,
    };
    // The round trip refuses every other spelling, and anything after the last value.
    (marker_line(saved) == line).then_some(saved)
}

/// 115 degrees Celsius. Intel lists up to 110 as the normal maximum of laptop processors, and a long
/// build can hold a processor there. Above it, slowing down no longer controls the heat.
const DANGER_KELVIN: u32 = 388;
/// 0 to 150 degrees Celsius. Anything else is a firmware fault.
const PLAUSIBLE_KELVIN: RangeInclusive<u32> = 273..=423;
/// 90 degrees Celsius. Real heat passes through this range, but a faulty sensor jumps over it.
const NEAR_DANGER_KELVIN: u32 = 363;
const HOT_CHECKS: u32 = 3;
/// Checks can come faster than planned, so the count alone is not enough.
const HOT_TIME: Duration = Duration::from_secs(90);

struct Zone {
    first: u32,
    /// Some firmware reports a fixed number, so a zone counts only after its value has changed.
    changed: bool,
    /// The last value below the danger limit was near it.
    near: bool,
    /// The first of the hot checks in a row, and their number.
    hot: Option<(Instant, u32)>,
}

/// Decides from the thermal zone temperatures if the computer is dangerously hot.
#[derive(Default)]
pub struct HeatWatch(HashMap<String, Zone>);

impl HeatWatch {
    /// Takes the name and temperature in kelvin of every zone. `None` = no zone is usable.
    pub fn check(&mut self, readings: &[(String, u32)], now: Instant) -> Option<bool> {
        let mut overheating = None;
        let mut before = std::mem::take(&mut self.0);
        for (name, kelvin) in readings {
            if !PLAUSIBLE_KELVIN.contains(kelvin) {
                continue;
            }
            let mut zone = before.remove(name).unwrap_or(Zone {
                first: *kelvin,
                changed: false,
                near: false,
                hot: None,
            });
            zone.changed |= *kelvin != zone.first;
            let danger = *kelvin >= DANGER_KELVIN;
            if !danger {
                zone.near = *kelvin >= NEAR_DANGER_KELVIN;
            }
            zone.hot = danger.then(|| {
                zone.hot
                    .map_or((now, 1), |(since, checks)| (since, checks + 1))
            });
            if zone.changed && (zone.near || !danger) {
                let too_long = zone.hot.is_some_and(|(since, checks)| {
                    checks >= HOT_CHECKS && now.duration_since(since) >= HOT_TIME
                });
                overheating = Some(overheating == Some(true) || too_long);
            }
            self.0.insert(name.clone(), zone);
        }
        // A zone with no reading this time keeps its history, but its hot checks are not in a row.
        for (name, zone) in before {
            self.0.insert(name, Zone { hot: None, ..zone });
        }
        overheating
    }
}

/// Joins arguments so that the C runtime and Rust split them back into the same list.
pub fn command_line<'a>(args: impl IntoIterator<Item = &'a [u16]>) -> Vec<u16> {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    let mut line = Vec::new();
    for arg in args {
        if !line.is_empty() {
            line.push(b' ' as u16);
        }
        line.push(QUOTE);
        let mut backslashes = 0;
        for &unit in arg {
            if unit == QUOTE {
                // Backslashes before a quote count double, and the quote needs one of its own.
                line.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
            }
            backslashes = if unit == BACKSLASH {
                backslashes + 1
            } else {
                0
            };
            line.push(unit);
        }
        line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
        line.push(QUOTE);
    }
    line.push(0);
    line
}

/// Windows file names ignore case, and people leave out ".exe".
pub fn name_matches(file_name: &str, wanted: &str) -> bool {
    let (file_name, wanted) = (file_name.to_lowercase(), wanted.to_lowercase());
    file_name == wanted || file_name.strip_suffix(".exe") == Some(&wanted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const BALANCED: u128 = 0x381b4222_f694_41f0_9685_ff5bb260df2e;
    const OTHER: u128 = 0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c;

    #[test]
    fn a_unix_time_becomes_a_file_time() {
        // 2000-01-01 00:00 UTC is 0x01BF53EB256D4000 as a FILETIME.
        let y2k = Duration::from_secs(946_684_800);
        assert_eq!(filetime(y2k), 0x01BF_53EB_256D_4000);
        assert_eq!(filetime(y2k + Duration::from_nanos(1)), filetime(y2k) + 1);
    }

    /// A copy of the power settings. BALANCED is active, with the given values. OTHER has 2 and 3.
    struct Fake {
        active: Cell<u128>,
        /// The written values. Only `activate` puts those of a plan into effect.
        schemes: RefCell<HashMap<u128, (u32, u32)>>,
        in_effect: Cell<(u32, u32)>,
        /// Fails the next `activate`, for this reason.
        deny_activate: RefCell<Option<Failure>>,
        never_activate: Cell<bool>,
        deny_active: Cell<bool>,
        marker: RefCell<Vec<Saved>>,
        /// Fails this write after the AC value is in place. 0 = none, 1 = the next one.
        deny_dc: Cell<u32>,
        deny_mark: Cell<bool>,
    }
    impl Fake {
        fn new(ac: u32, dc: u32) -> Self {
            Self {
                active: Cell::new(BALANCED),
                schemes: RefCell::new(HashMap::from([(BALANCED, (ac, dc)), (OTHER, (2, 3))])),
                in_effect: Cell::new((ac, dc)),
                deny_activate: RefCell::default(),
                never_activate: Cell::new(false),
                deny_active: Cell::new(false),
                marker: RefCell::default(),
                deny_dc: Cell::new(0),
                deny_mark: Cell::new(false),
            }
        }
        fn hold(&self) -> Held {
            let mut held = Held::new(self).unwrap();
            held.follow(self).unwrap();
            held
        }
        fn get(&self, scheme: u128) -> (u32, u32) {
            self.schemes.borrow()[&scheme]
        }
        fn set(&self, scheme: u128, ac: u32, dc: u32) {
            self.schemes.borrow_mut().insert(scheme, (ac, dc));
        }
        fn marked(&self) -> usize {
            self.marker.borrow().len()
        }
    }
    impl LidStore for Fake {
        fn active(&self) -> Result<u128, Failure> {
            if self.deny_active.replace(false) {
                return Err("no answer".into());
            }
            Ok(self.active.get())
        }
        fn read(&self, scheme: u128) -> Result<Option<Saved>, Failure> {
            let schemes = self.schemes.borrow();
            Ok(schemes
                .get(&scheme)
                .map(|&(ac, dc)| Saved { scheme, ac, dc }))
        }
        fn write(&self, v: Saved) -> Result<(), Failure> {
            let deny = self.deny_dc.get();
            self.deny_dc.set(deny.saturating_sub(1));
            let dc = if deny == 1 {
                self.get(v.scheme).1
            } else {
                v.dc
            };
            self.set(v.scheme, v.ac, dc);
            if deny == 1 {
                return Err("denied".into());
            }
            Ok(())
        }
        fn activate(&self, scheme: u128) -> Result<(), Failure> {
            if self.never_activate.get() {
                return Err("refused".into());
            }
            if let Some(e) = self.deny_activate.take() {
                return Err(e);
            }
            self.active.set(scheme);
            self.in_effect.set(self.get(scheme));
            Ok(())
        }
        fn left_over(&self) -> Result<Vec<Saved>, Failure> {
            let text: String = self
                .marker
                .borrow()
                .iter()
                .copied()
                .map(marker_line)
                .collect();
            parse_marker(text.as_bytes()).ok_or_else(|| "damaged".into())
        }
        fn mark(&self, saved: Saved) -> Result<(), Failure> {
            if self.deny_mark.get() {
                return Err("disk full".into());
            }
            self.marker.borrow_mut().push(saved);
            Ok(())
        }
        fn delete_marker(&self) -> Result<(), Failure> {
            let written = self.schemes.borrow().get(&self.active.get()).copied();
            assert!(written.is_none_or(|values| values == self.in_effect.get()));
            self.marker.borrow_mut().clear();
            Ok(())
        }
    }

    #[test]
    fn lid_values_come_back_and_the_marker_goes() {
        let store = Fake::new(1, 2);
        let mut held = store.hold();
        assert_eq!((store.get(BALANCED), store.marked()), ((0, 0), 1));
        held.restore(&store).unwrap();
        assert_eq!((store.get(BALANCED), store.marked()), ((1, 2), 0));
        // A power event during sign-out comes after the restore.
        store.activate(OTHER).unwrap();
        held.follow(&store).unwrap();
        assert_eq!((store.get(OTHER), store.marked()), ((2, 3), 0));
    }

    #[test]
    fn a_plan_switch_moves_the_hold() {
        let store = Fake::new(1, 2);
        let mut held = store.hold();
        store.activate(OTHER).unwrap();
        held.follow(&store).unwrap();
        assert_eq!((store.get(BALANCED), store.get(OTHER)), ((1, 2), (0, 0)));
        // The user may change a plan while it is not held.
        store.set(BALANCED, 3, 3);
        store.activate(BALANCED).unwrap();
        held.follow(&store).unwrap();
        assert_eq!((store.get(BALANCED), store.get(OTHER)), ((0, 0), (2, 3)));
        held.restore(&store).unwrap();
        assert_eq!((store.get(BALANCED), store.get(OTHER)), ((3, 3), (2, 3)));
    }

    #[test]
    fn a_guard_that_dies_after_a_plan_switch_leaves_enough_to_restore() {
        let store = Fake::new(1, 2);
        let mut held = store.hold();
        for scheme in [OTHER, BALANCED, OTHER] {
            store.activate(scheme).unwrap();
            held.follow(&store).unwrap();
        }
        drop(held);
        Held::new(&store).unwrap();
        assert_eq!((store.get(BALANCED), store.get(OTHER)), ((1, 2), (2, 3)));
        assert_eq!(store.marked(), 0);
    }

    #[test]
    fn a_plan_that_failed_to_restore_keeps_its_old_values() {
        let store = Fake::new(1, 2);
        let mut held = store.hold();
        store.activate(OTHER).unwrap();
        store.deny_dc.set(1);
        held.follow(&store).unwrap();
        assert_eq!((store.get(BALANCED), store.get(OTHER)), ((1, 0), (0, 0)));
        // Back in the failed plan, its present 0 must not count as the old value.
        store.deny_dc.set(1);
        store.activate(BALANCED).unwrap();
        held.follow(&store).unwrap();
        assert_eq!((store.get(BALANCED), store.get(OTHER)), ((0, 0), (2, 3)));
        let first = Saved {
            scheme: BALANCED,
            ac: 1,
            dc: 2,
        };
        assert!(store.left_over().unwrap().contains(&first));
        held.restore(&store).unwrap();
        assert_eq!((store.get(BALANCED), store.get(OTHER)), ((1, 2), (2, 3)));
    }

    #[test]
    fn a_plan_that_failed_to_restore_is_tried_again_while_another_one_is_held() {
        let store = Fake::new(1, 2);
        let mut held = store.hold();
        store.activate(OTHER).unwrap();
        store.deny_dc.set(1);
        held.follow(&store).unwrap();
        assert_eq!(store.get(BALANCED), (1, 0));
        // The timer calls this while the same plan stays active.
        held.follow(&store).unwrap();
        assert_eq!((store.get(BALANCED), store.get(OTHER)), ((1, 2), (0, 0)));
        assert_eq!(store.in_effect.get(), (0, 0));
        held.restore(&store).unwrap();
        assert_eq!((store.get(OTHER), store.marked()), ((2, 3), 0));
    }

    #[test]
    fn a_failed_restore_works_when_it_is_repeated() {
        let store = Fake::new(1, 2);
        let mut held = store.hold();
        store.deny_dc.set(1);
        assert_eq!(held.restore(&store), Err("denied".into()));
        assert_eq!((store.get(BALANCED), store.marked()), ((1, 0), 1));
        held.restore(&store).unwrap();
        assert_eq!((store.get(BALANCED), store.marked()), ((1, 2), 0));
    }

    #[test]
    fn a_restore_ends_only_when_the_values_are_in_effect() {
        let store = Fake::new(1, 2);
        let mut held = store.hold();
        assert_eq!(store.in_effect.get(), (0, 0));
        store.deny_activate.replace(Some("busy".into()));
        assert_eq!(held.restore(&store), Err("busy".into()));
        assert_eq!((store.get(BALANCED), store.marked()), ((1, 2), 1));
        held.restore(&store).unwrap();
        assert_eq!((store.in_effect.get(), store.marked()), ((1, 2), 0));

        let mut held = store.hold();
        store.deny_active.set(true);
        assert_eq!(held.restore(&store), Err("no answer".into()));
        held.restore(&store).unwrap();
        assert_eq!((store.in_effect.get(), store.marked()), ((1, 2), 0));
    }

    #[test]
    fn a_guard_that_dies_before_the_activation_is_repaired() {
        let store = Fake::new(1, 2);
        let mut held = store.hold();
        store.deny_activate.replace(Some("killed".into()));
        held.restore(&store).unwrap_err();
        drop(held);
        Held::new(&store).unwrap();
        assert_eq!((store.in_effect.get(), store.marked()), ((1, 2), 0));
    }

    #[test]
    fn a_policy_ends_the_retries_only_when_nothing_else_failed() {
        let policy = Failure {
            text: "policy".into(),
            policy: true,
        };
        let store = Fake::new(1, 2);
        let mut held = store.hold();
        store.deny_activate.replace(Some(policy.clone()));
        assert_eq!(held.restore(&store), Err(policy.clone()));
        assert_eq!(store.marked(), 1);

        // The first plan fails for good. The second one can still be restored.
        let store = Fake::new(1, 2);
        let mut held = store.hold();
        store.deny_dc.set(1);
        store.activate(OTHER).unwrap();
        held.follow(&store).unwrap();
        store.activate(BALANCED).unwrap();
        store.deny_activate.replace(Some(policy));
        store.deny_dc.set(2);
        assert_eq!(held.restore(&store), Err("denied".into()));
    }

    #[test]
    fn nothing_changes_when_windows_never_activates_a_plan() {
        let store = Fake::new(1, 2);
        store.never_activate.set(true);
        for _ in 0..2 {
            let mut held = Held::new(&store).unwrap();
            assert_eq!(held.follow(&store), Err("refused".into()));
            assert_eq!((store.get(BALANCED), store.marked()), ((1, 2), 0));
            held.restore(&store).unwrap();
        }
    }

    #[test]
    fn nothing_changes_without_a_marker() {
        let store = Fake::new(1, 2);
        store.deny_mark.set(true);
        let mut held = Held::new(&store).unwrap();
        assert_eq!(held.follow(&store), Err("disk full".into()));
        assert_eq!(store.get(BALANCED), (1, 2));
    }

    #[test]
    fn lid_values_that_were_already_off_stay_off() {
        let store = Fake::new(0, 1);
        store.hold().restore(&store).unwrap();
        assert_eq!(store.get(BALANCED), (0, 1));
    }

    #[test]
    fn a_lid_value_that_the_user_changed_stays() {
        let store = Fake::new(1, 2);
        let mut held = store.hold();
        store.set(BALANCED, 3, 0);
        held.follow(&store).unwrap();
        held.restore(&store).unwrap();
        assert_eq!(store.get(BALANCED), (3, 2));
    }

    #[test]
    fn a_left_over_marker_is_restored_before_the_next_hold() {
        let store = Fake::new(1, 2);
        drop(store.hold());
        store.hold().restore(&store).unwrap();
        assert_eq!(store.get(BALANCED), (1, 2));
    }

    #[test]
    fn half_written_lid_values_are_undone() {
        let store = Fake::new(1, 2);
        store.deny_dc.set(1);
        let mut held = Held::new(&store).unwrap();
        assert_eq!(held.follow(&store), Err("denied".into()));
        held.restore(&store).unwrap();
        assert_eq!((store.get(BALANCED), store.marked()), ((1, 2), 0));
    }

    #[test]
    fn a_deleted_plan_needs_no_restore() {
        let store = Fake::new(1, 2);
        let mut held = store.hold();
        store.schemes.borrow_mut().remove(&BALANCED);
        held.restore(&store).unwrap();
        assert_eq!(store.marked(), 0);
    }

    #[test]
    fn an_unknown_lid_action_is_refused() {
        let store = Fake::new(1, 4);
        assert!(Held::new(&store).unwrap().follow(&store).is_err());
        assert_eq!((store.get(BALANCED), store.marked()), ((1, 4), 0));
    }

    #[test]
    fn marker_text_is_what_powercfg_prints() {
        let saved = |scheme, ac, dc| Saved { scheme, ac, dc };
        let line = "381b4222-f694-41f0-9685-ff5bb260df2e 1 2\n";
        assert_eq!(marker_line(saved(BALANCED, 1, 2)), line);
        let parse = |text: &str| parse_marker(text.as_bytes());
        assert_eq!(parse(line), Some(vec![saved(BALANCED, 1, 2)]));
        assert_eq!(parse(""), Some(vec![]));
        let more = [
            line,
            &marker_line(saved(OTHER, 2, 3)),
            "381b4222-f694-41f0-9685-ff5bb260df2e 3 3\n",
        ]
        .concat();
        let both = Some(vec![saved(OTHER, 2, 3), saved(BALANCED, 3, 3)]);
        assert_eq!(parse(&more), both);
        assert_eq!(parse(&(more + "381b4222-f694")), both);
        for bad in [
            "x\n",
            "\n",
            "381b4222-f694-41f0-9685-ff5bb260df2e 1\n",
            "381b4222-f694-41f0-9685-ff5bb260df2e 1 2 3\n",
            "381b4222-f694-41f0-9685-ff5bb260df2e 1 4\n",
            "381b4222f69441f09685ff5bb260df2e 1 2\n",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
        // The part that fits would be valid, but the lines after it would be lost.
        let lines = |count| line.repeat(count);
        let room = MAX_MARKER as usize / line.len();
        assert_eq!(parse(&lines(room)), Some(vec![saved(BALANCED, 1, 2)]));
        assert_eq!(parse(&lines(room + 1)), None);
    }

    const MINUTE: Duration = Duration::from_secs(60);

    /// Checks one zone once per minute and returns the last answer.
    fn minutes(kelvins: &[u32]) -> Option<bool> {
        let (mut watch, start) = (HeatWatch::default(), Instant::now());
        let mut answer = None;
        for (minute, &kelvin) in (0..).zip(kelvins) {
            answer = watch.check(&[("zone".into(), kelvin)], start + MINUTE * minute);
        }
        answer
    }

    #[test]
    fn heat_must_stay_for_several_checks() {
        assert_eq!(minutes(&[320, 363, 388, 388]), Some(false));
        assert_eq!(minutes(&[320, 363, 388, 388, 388]), Some(true));
        assert_eq!(minutes(&[363, 390, 395, 387, 390, 395]), Some(false));
        assert_eq!(minutes(&[363, 390, 395, 390, 387]), Some(false));
    }

    #[test]
    fn a_jump_from_normal_to_danger_is_a_faulty_sensor() {
        assert_eq!(minutes(&[325, 326, 400, 400, 400, 400]), None);
        assert_eq!(minutes(&[325, 362, 400, 401, 400, 401]), None);
        assert_eq!(minutes(&[400, 401, 400, 401, 400]), None);
        assert_eq!(minutes(&[325, 400, 400, 380, 400, 400, 400]), Some(true));
    }

    #[test]
    fn a_long_build_at_the_normal_maximum_goes_on() {
        let mut build = vec![320];
        build.extend([383; 600]);
        assert_eq!(minutes(&build), Some(false));
    }

    #[test]
    fn fixed_and_impossible_values_are_no_signal() {
        assert_eq!(minutes(&[]), None);
        assert_eq!(minutes(&[301; 9]), None);
        assert_eq!(minutes(&[400; 9]), None);
        assert_eq!(minutes(&[320, 0, 0, 0]), None);
        assert_eq!(minutes(&[320, 529, 529, 529, 529]), None);
        assert_eq!(minutes(&[370, 390, 390, 529, 390]), Some(false));
    }

    #[test]
    fn fast_checks_do_not_count_as_a_long_time() {
        let (mut watch, start) = (HeatWatch::default(), Instant::now());
        watch.check(&[("zone".into(), 370)], start);
        for second in 0..60 {
            let kelvin = 390 + second % 2;
            let now = start + Duration::from_secs(second.into());
            assert_ne!(watch.check(&[("zone".into(), kelvin)], now), Some(true));
        }
    }

    #[test]
    fn two_checks_with_a_sleep_between_them_are_not_enough() {
        let (mut watch, start) = (HeatWatch::default(), Instant::now());
        let mut check =
            |minute, kelvin| watch.check(&[("zone".into(), kelvin)], start + MINUTE * minute);
        check(0, 370);
        check(1, 390);
        assert_eq!(check(600, 391), Some(false));
        assert_eq!(check(601, 391), Some(true));
    }

    #[test]
    fn zones_are_judged_one_by_one() {
        let (mut watch, start) = (HeatWatch::default(), Instant::now());
        let mut check = |minute, a, b| {
            watch.check(&[("a".into(), a), ("b".into(), b)], start + MINUTE * minute)
        };
        assert_eq!(check(0, 370, 370), None);
        assert_eq!(check(1, 390, 370), Some(false));
        assert_eq!(check(2, 370, 390), Some(false));
        assert_eq!(check(3, 390, 390), Some(false));
        assert_eq!(check(4, 370, 390), Some(true));
    }

    fn joined(args: &[&str]) -> String {
        let wide: Vec<Vec<u16>> = args.iter().map(|a| a.encode_utf16().collect()).collect();
        let line = command_line(wide.iter().map(Vec::as_slice));
        String::from_utf16(line.strip_suffix(&[0]).unwrap()).unwrap()
    }

    #[test]
    fn command_line_quotes_every_argument() {
        assert_eq!(joined(&["a", ""]), r#""a" """#);
        assert_eq!(
            joined(&[r"C:\Users\José 日本\x.exe", "b c"]),
            r#""C:\Users\José 日本\x.exe" "b c""#
        );
        assert_eq!(
            joined(&[r#"a"b"#, r#"a\"b"#, r"end\", r"a\b"]),
            r#""a\"b" "a\\\"b" "end\\" "a\b""#
        );
    }

    #[test]
    fn names_ignore_case_and_exe() {
        assert!(name_matches("Cargo.exe", "cargo"));
        assert!(name_matches("cargo.exe", "CARGO.EXE"));
        assert!(!name_matches("cargo.exe", "carg"));
        assert!(!name_matches("cargo.exe", "cargo.ex"));
        assert!(!name_matches("rust-cargo.exe", "cargo"));
    }
}
