//! Whole mover-component overrides (`STU_ED2B22BD`). Native `B4CBA0`
//! chooses the last live entry of the separate +0x8E0 list before scalar mods.

use std::{collections::BTreeMap, sync::Arc};

use super::{modifiers::ModifierKey, settings::MoverSettings};
use lucy_wire::commands::{FRAME_HALF, frame_distance};

#[derive(Clone, Debug, PartialEq)]
pub struct ProfileOverride {
    pub settings: Arc<MoverSettings>,
    pub priority: f64,
}

struct Interval {
    profile: ProfileOverride,
    start: u32,
    end: Option<u32>,
}

#[derive(Default)]
pub struct ProfileTimeline {
    intervals: BTreeMap<ModifierKey, Interval>,
}

impl ProfileTimeline {
    /// As with scalar modifiers, starts and ends affect frame F+1.
    pub fn track(&mut self, frame: u32, active: &BTreeMap<ModifierKey, ProfileOverride>) {
        let next = frame.wrapping_add(1);
        self.intervals.retain(|key, interval| {
            if interval.end.is_some_and(|end| reached(frame, end)) {
                return false;
            }
            if !active.contains_key(key) {
                interval.end.get_or_insert(next);
            }
            true
        });
        for (&key, profile) in active {
            match self.intervals.entry(key) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(Interval {
                        profile: profile.clone(),
                        start: next,
                        end: None,
                    });
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    let interval = entry.get_mut();
                    if interval.end.take().is_some() {
                        interval.start = next;
                    }
                    interval.profile.priority = profile.priority;
                    if !Arc::ptr_eq(&interval.profile.settings, &profile.settings) {
                        interval.profile.settings = Arc::clone(&profile.settings);
                    }
                }
            }
        }
    }

    pub fn at(&self, frame: u32) -> Option<&MoverSettings> {
        let mut top: Option<(&ModifierKey, &Interval)> = None;
        for (key, interval) in &self.intervals {
            if !reached(frame, interval.start)
                || interval.end.is_some_and(|end| reached(frame, end))
            {
                continue;
            }
            let wins = top.is_none_or(|(other_key, other)| {
                // Native insertion B3F870: priorities within .004 compare
                // by start frame, then source identity. Iteration supplies
                // the instance/state/slot identity tie-break.
                let priority = (interval.profile.priority - other.profile.priority).abs();
                if priority > f64::from(0.004_f32) {
                    interval.profile.priority > other.profile.priority
                } else {
                    let age = frame_distance(frame, interval.start);
                    let other_age = frame_distance(frame, other.start);
                    age < other_age || (age == other_age && key > other_key)
                }
            });
            if wins {
                top = Some((key, interval));
            }
        }
        top.map(|(_, interval)| interval.profile.settings.as_ref())
    }
}

fn reached(frame: u32, boundary: u32) -> bool {
    frame_distance(frame, boundary) < FRAME_HALF
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mover::modifiers::{ActiveModifiers, Modifier, Operation};

    #[test]
    fn profiles_restore_lower_entries_and_authored_base_at_exact_boundaries() {
        let base = MoverSettings::default();
        let profile = |speed, priority| ProfileOverride {
            settings: Arc::new(MoverSettings {
                run_forward: speed,
                ..base
            }),
            priority,
        };
        let low = ModifierKey {
            instance: 1,
            state: 2,
            slot: 0,
        };
        let high = ModifierKey {
            instance: 1,
            state: 3,
            slot: 0,
        };
        let mut active = BTreeMap::from([(low, profile(10.0, 0.0))]);
        let mut timeline = ProfileTimeline::default();
        timeline.track(40, &active);
        assert!(timeline.at(40).is_none());
        assert_eq!(timeline.at(41).unwrap().run_forward, 10.0);
        active.insert(high, profile(8.0, 1.0));
        timeline.track(41, &active);
        assert_eq!(timeline.at(41).unwrap().run_forward, 10.0);
        assert_eq!(timeline.at(42).unwrap().run_forward, 8.0);
        // Scalar modifiers act on the selected profile, not its authoring body.
        let scalar = ActiveModifiers::default().with_once(&[Modifier {
            index: 0,
            operation: Operation::Multiply,
            value: 1.5,
            priority: 0.0,
        }]);
        assert_eq!(scalar.settings(timeline.at(42).unwrap()).run_forward, 12.0);
        active.remove(&high);
        timeline.track(42, &active);
        assert_eq!(timeline.at(42).unwrap().run_forward, 8.0);
        assert_eq!(timeline.at(43).unwrap().run_forward, 10.0);
        timeline.track(43, &BTreeMap::new());
        assert_eq!(timeline.at(43).unwrap().run_forward, 10.0);
        assert_eq!(timeline.at(44).unwrap_or(&base), &base);
    }

    #[test]
    fn equal_priority_uses_later_start_and_profile_intervals_wrap() {
        let base = MoverSettings::default();
        let early = ModifierKey {
            instance: 3,
            state: 1,
            slot: 0,
        };
        let late = ModifierKey {
            instance: 1,
            state: 1,
            slot: 0,
        };
        let make = |speed, priority| ProfileOverride {
            settings: Arc::new(MoverSettings {
                run_forward: speed,
                ..base
            }),
            priority,
        };
        let mut active = BTreeMap::from([(early, make(10.0, 1.0))]);
        let mut timeline = ProfileTimeline::default();
        timeline.track(u32::MAX - 1, &active);
        assert_eq!(timeline.at(u32::MAX).unwrap().run_forward, 10.0);
        active.insert(late, make(8.0, 1.003));
        timeline.track(u32::MAX, &active);
        assert_eq!(timeline.at(0).unwrap().run_forward, 8.0);
        timeline.track(0, &BTreeMap::new());
        assert_eq!(timeline.at(0).unwrap().run_forward, 8.0);
        assert!(timeline.at(1).is_none());
    }
}
