//! The mover's vector list (+0x7D0), build 104319. `0x7FF789B43960`
//! applies channel 2 to the heading after throttle mods; `0x7FF789B41870`
//! applies channel 1 to horizontal velocity relative to the parent, channel
//! 0 to velocity, then channels 3/4 as minimum split/full velocities.

use std::collections::BTreeMap;

use lucy_wire::commands::{FRAME_HALF, frame_distance};

use super::{ModifierKey, VectorOperation, VelocityChange, at_least, heading, narrow};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VectorModifier {
    pub channel: u8,
    pub operation: VectorOperation,
    pub value: [f64; 3],
    pub priority: f64,
}

#[derive(Debug)]
struct Interval {
    modifier: VectorModifier,
    start: u32,
    end: Option<u32>,
}

#[derive(Debug, Default)]
pub struct VectorModifierTimeline {
    intervals: BTreeMap<ModifierKey, Interval>,
}

impl VectorModifierTimeline {
    /// Like scalar mods, a state starts and ends on the next command frame.
    pub fn track(&mut self, frame: u32, active: &BTreeMap<ModifierKey, VectorModifier>) {
        let next = frame.wrapping_add(1);
        self.intervals.retain(|key, interval| {
            if interval
                .end
                .is_some_and(|end| frame_distance(frame, end) < FRAME_HALF)
            {
                return false;
            }
            if !active.contains_key(key) {
                interval.end.get_or_insert(next);
            }
            true
        });
        for (&key, &modifier) in active {
            let interval = self.intervals.entry(key).or_insert(Interval {
                modifier,
                start: next,
                end: None,
            });
            if interval.end.take().is_some() {
                interval.start = next;
            }
            interval.modifier = modifier;
        }
    }

    pub fn at(&self, frame: u32) -> ActiveVectorModifiers {
        let mut entries: Vec<_> = self
            .intervals
            .values()
            .filter_map(|interval| {
                let age = frame_distance(frame, interval.start);
                (age < FRAME_HALF
                    && interval
                        .end
                        .is_none_or(|end| frame_distance(frame, end) >= FRAME_HALF))
                .then_some((age, interval.modifier))
            })
            .collect();
        entries.sort_by(|(left_age, left), (right_age, right)| {
            left.priority
                .total_cmp(&right.priority)
                .then_with(|| right_age.cmp(left_age))
        });
        ActiveVectorModifiers(entries)
    }
}

#[derive(Default)]
pub struct ActiveVectorModifiers(Vec<(u32, VectorModifier)>);

#[derive(Clone, Copy)]
enum Entry {
    Modifier(VectorModifier),
    Action(VelocityChange),
}

impl ActiveVectorModifiers {
    /// Preserve the full direction until all add/multiply/set operations
    /// have run. Normalizing each operand first changes additive headings.
    pub fn directed(&self, right: f64, forward: f64, yaw: f32) -> (f64, f64) {
        if !self.0.iter().any(|(_, modifier)| modifier.channel == 2) {
            return (right, forward);
        }
        let facing = [f64::from(yaw.sin()), 0.0, f64::from(yaw.cos())];
        let mut direction = facing;
        for (_, modifier) in &self.0 {
            if modifier.channel == 2 {
                direction = modifier.operation.apply(direction, modifier.value);
            }
        }
        if direction == facing {
            return (right, forward);
        }
        let length = narrow(right.hypot(forward));
        let throttle = if right != 0.0 || forward != 0.0 {
            narrow(right.atan2(forward))
        } else {
            0.0
        };
        let angle = narrow(throttle - narrow(heading(direction) - heading(facing)));
        (narrow(angle.sin() * length), narrow(angle.cos() * length))
    }

    // The native list is shared with one-pose velocity actions. Both
    // inputs are priority-sorted; an action starts this frame, after a
    // persistent mod of equal priority. Merge without another allocation.
    fn entries<'a>(
        &'a self,
        changes: &'a [(f64, VelocityChange)],
    ) -> impl Iterator<Item = Entry> + 'a {
        let mut modifiers = self.0.iter().peekable();
        let mut actions = changes.iter().peekable();
        std::iter::from_fn(move || match (modifiers.peek(), actions.peek()) {
            (Some((_, modifier)), Some((priority, _))) if modifier.priority <= *priority => {
                modifiers
                    .next()
                    .map(|(_, modifier)| Entry::Modifier(*modifier))
            }
            (_, Some(_)) => actions.next().map(|(_, change)| Entry::Action(*change)),
            (Some(_), None) => modifiers
                .next()
                .map(|(_, modifier)| Entry::Modifier(*modifier)),
            (None, None) => None,
        })
    }

    /// After scalar velocity mods 32..35. The caller compares the final
    /// vertical velocity against its previous value for native takeoff.
    pub fn velocity(
        &self,
        mut velocity: [f64; 3],
        parent_velocity: [f64; 3],
        changes: &[(f64, VelocityChange)],
    ) -> [f64; 3] {
        if self.0.is_empty() && changes.is_empty() {
            return velocity;
        }
        let mut relative =
            std::array::from_fn(|axis| narrow(velocity[axis] - parent_velocity[axis]));
        let vertical = relative[1];
        let mut changed = false;
        for (_, modifier) in &self.0 {
            if modifier.channel == 1 {
                relative = modifier.operation.apply(relative, modifier.value);
                relative[1] = vertical;
                changed = true;
            }
        }
        if changed {
            velocity = std::array::from_fn(|axis| narrow(relative[axis] + parent_velocity[axis]));
        }
        for entry in self.entries(changes) {
            match entry {
                Entry::Modifier(modifier) if modifier.channel == 0 => {
                    velocity = modifier.operation.apply(velocity, modifier.value);
                }
                Entry::Action(VelocityChange::Add(value)) => {
                    velocity = VectorOperation::Add.apply(velocity, value)
                }
                Entry::Action(VelocityChange::Set(value)) => velocity = value,
                _ => {}
            }
        }
        for entry in self.entries(changes) {
            let change = match entry {
                Entry::Modifier(modifier) if modifier.channel == 3 => {
                    VelocityChange::AtLeastSplit(modifier.operation.apply([0.0; 3], modifier.value))
                }
                Entry::Modifier(modifier) if modifier.channel == 4 => {
                    VelocityChange::AtLeast(modifier.operation.apply([0.0; 3], modifier.value))
                }
                Entry::Action(change) => change,
                _ => continue,
            };
            match change {
                VelocityChange::AtLeastSplit([x, y, z]) => {
                    velocity = at_least(velocity, [0.0, y, 0.0]);
                    velocity = at_least(velocity, [x, 0.0, z]);
                }
                VelocityChange::AtLeast(value) => velocity = at_least(velocity, value),
                _ => {}
            }
        }
        velocity
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(slot: usize) -> ModifierKey {
        ModifierKey {
            instance: 1,
            state: 1,
            slot,
        }
    }

    fn modifier(
        channel: u8,
        operation: VectorOperation,
        value: [f64; 3],
        priority: f64,
    ) -> VectorModifier {
        VectorModifier {
            channel,
            operation,
            value,
            priority,
        }
    }

    #[test]
    fn vectors_start_and_end_on_the_next_frame_across_wrap() {
        let mut timeline = VectorModifierTimeline::default();
        let active = BTreeMap::from([(key(0), modifier(0, VectorOperation::Set, [0.0; 3], 0.0))]);
        timeline.track(u32::MAX, &active);
        assert_eq!(
            timeline.at(u32::MAX).velocity([1.0; 3], [0.0; 3], &[]),
            [1.0; 3]
        );
        assert_eq!(timeline.at(0).velocity([1.0; 3], [0.0; 3], &[]), [0.0; 3]);
        timeline.track(0, &BTreeMap::new());
        assert_eq!(timeline.at(0).velocity([1.0; 3], [0.0; 3], &[]), [0.0; 3]);
        assert_eq!(timeline.at(1).velocity([1.0; 3], [0.0; 3], &[]), [1.0; 3]);
    }

    #[test]
    fn vectors_and_actions_share_priority_and_group_order() {
        let vectors = ActiveVectorModifiers(vec![
            (2, modifier(0, VectorOperation::Add, [1.0; 3], -1.0)),
            (1, modifier(0, VectorOperation::Multiply, [2.0; 3], 1.0)),
            (1, modifier(0, VectorOperation::Set, [4.0; 3], 3.0)),
        ]);
        // (1 + 1 + 2) * 2 + 3, then set4, then equal-priority action+5.
        let changes = [
            (0.0, VelocityChange::Add([2.0; 3])),
            (2.0, VelocityChange::Add([3.0; 3])),
            (3.0, VelocityChange::Add([5.0; 3])),
        ];
        assert_eq!(vectors.velocity([1.0; 3], [0.0; 3], &changes), [9.0; 3]);
        let split = ActiveVectorModifiers(vec![(
            0,
            modifier(3, VectorOperation::Add, [3.0, 4.0, 0.0], 0.0),
        )]);
        assert_eq!(
            split.velocity([0.0; 3], [0.0; 3], &[(9.0, VelocityChange::Set([0.0; 3]))]),
            [3.0, 4.0, 0.0]
        );
    }

    #[test]
    fn channel_one_changes_only_horizontal_velocity_relative_to_parent() {
        let vectors = ActiveVectorModifiers(vec![(
            0,
            modifier(1, VectorOperation::Set, [2.0, 99.0, 4.0], 0.0),
        )]);
        assert_eq!(
            vectors.velocity([8.0, -3.0, 9.0], [1.0, 2.0, 3.0], &[]),
            [3.0, -3.0, 7.0]
        );
    }

    #[test]
    fn direction_add_keeps_operand_magnitude_until_all_ops_finish() {
        let vectors = ActiveVectorModifiers(vec![
            (1, modifier(2, VectorOperation::Set, [2.0, 5.0, 0.0], 0.0)),
            (1, modifier(2, VectorOperation::Add, [0.0, 0.0, 2.0], 0.0)),
        ]);
        let (right, forward) = vectors.directed(0.0, 1.0, 0.0);
        assert!((right + std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        assert!((forward - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    }
}
