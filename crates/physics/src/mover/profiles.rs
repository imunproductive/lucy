//! Whole mover-component overrides (`STU_ED2B22BD`). Native `B4CBA0`
//! chooses the last live entry of the separate +0x8E0 list before scalar mods.

use std::{collections::BTreeMap, error::Error, sync::Arc};

use super::{ground::GroundProbe, modifiers::ModifierKey, settings::MoverSettings};
use crate::contact::gjk::PointSetSize;
use lucy_wire::commands::{FRAME_HALF, frame_distance};

/// A whole mover and the ground probe its settings make. Both are made
/// where the graph is read, so a mover without a valid probe is refused
/// there, never in a match's tick.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    settings: MoverSettings,
    probe: GroundProbe,
}

impl Profile {
    pub fn new(settings: MoverSettings) -> Result<Self, PointSetSize> {
        let probe = GroundProbe::new(&settings)?;
        Ok(Self { settings, probe })
    }

    /// An inline `STUCharacterMoverComponent`
    /// ([`MoverSettings::from_component`]).
    pub fn from_component(value: &serde_json::Value) -> Result<Self, Box<dyn Error>> {
        Ok(Self::new(MoverSettings::from_component(value)?)?)
    }

    pub fn settings(&self) -> &MoverSettings {
        &self.settings
    }

    pub(super) fn probe(&self) -> &GroundProbe {
        &self.probe
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProfileOverride {
    pub profile: Arc<Profile>,
    pub priority: f64,
}

struct Interval {
    entry: ProfileOverride,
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
        for (&key, active) in active {
            match self.intervals.entry(key) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(Interval {
                        entry: active.clone(),
                        start: next,
                        end: None,
                    });
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    let interval = entry.get_mut();
                    if interval.end.take().is_some() {
                        interval.start = next;
                    }
                    interval.entry.priority = active.priority;
                    if !Arc::ptr_eq(&interval.entry.profile, &active.profile) {
                        interval.entry.profile = Arc::clone(&active.profile);
                    }
                }
            }
        }
    }

    pub fn at(&self, frame: u32) -> Option<&Profile> {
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
                let priority = (interval.entry.priority - other.entry.priority).abs();
                if priority > f64::from(0.004_f32) {
                    interval.entry.priority > other.entry.priority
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
        top.map(|(_, interval)| interval.entry.profile.as_ref())
    }
}

fn reached(frame: u32, boundary: u32) -> bool {
    frame_distance(frame, boundary) < FRAME_HALF
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mover::modifiers::{ActiveModifiers, Modifier, Operation};

    fn at_speed(run_forward: f64, priority: f64) -> ProfileOverride {
        let profile = Profile::new(MoverSettings {
            run_forward,
            ..MoverSettings::default()
        });
        ProfileOverride {
            profile: Arc::new(profile.unwrap()),
            priority,
        }
    }

    fn speed(timeline: &ProfileTimeline, frame: u32) -> f64 {
        timeline.at(frame).unwrap().settings().run_forward
    }

    /// 254 rays and the centre are the 255 points a shape can have.
    #[test]
    fn a_mover_without_a_valid_ground_probe_is_refused_where_it_is_read() {
        let with_rays = |ground_circle_rays| {
            let settings = MoverSettings {
                ground_circle_rays,
                ..MoverSettings::default()
            };
            Profile::from_component(&serde_json::to_value(settings).unwrap()).is_ok()
        };
        assert!(with_rays(8));
        assert!(with_rays(254));
        assert!(!with_rays(255));
    }

    #[test]
    fn profiles_restore_lower_entries_and_authored_base_at_exact_boundaries() {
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
        let mut active = BTreeMap::from([(low, at_speed(10.0, 0.0))]);
        let mut timeline = ProfileTimeline::default();
        timeline.track(40, &active);
        assert!(timeline.at(40).is_none());
        assert_eq!(speed(&timeline, 41), 10.0);
        active.insert(high, at_speed(8.0, 1.0));
        timeline.track(41, &active);
        assert_eq!(speed(&timeline, 41), 10.0);
        assert_eq!(speed(&timeline, 42), 8.0);
        // Scalar modifiers act on the selected profile, not its authoring body.
        let scalar = ActiveModifiers::default().with_once(&[Modifier {
            index: 0,
            operation: Operation::Multiply,
            value: 1.5,
            priority: 0.0,
        }]);
        let selected = timeline.at(42).unwrap().settings();
        assert_eq!(scalar.settings(selected).run_forward, 12.0);
        active.remove(&high);
        timeline.track(42, &active);
        assert_eq!(speed(&timeline, 42), 8.0);
        assert_eq!(speed(&timeline, 43), 10.0);
        timeline.track(43, &BTreeMap::new());
        assert_eq!(speed(&timeline, 43), 10.0);
        assert!(timeline.at(44).is_none());
    }

    #[test]
    fn equal_priority_uses_later_start_and_profile_intervals_wrap() {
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
        let mut active = BTreeMap::from([(early, at_speed(10.0, 1.0))]);
        let mut timeline = ProfileTimeline::default();
        timeline.track(u32::MAX - 1, &active);
        assert_eq!(speed(&timeline, u32::MAX), 10.0);
        active.insert(late, at_speed(8.0, 1.003));
        timeline.track(u32::MAX, &active);
        assert_eq!(speed(&timeline, 0), 8.0);
        timeline.track(0, &BTreeMap::new());
        assert_eq!(speed(&timeline, 0), 8.0);
        assert!(timeline.at(1).is_none());
    }
}
