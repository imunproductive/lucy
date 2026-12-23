//! Native one-shot movement and the recorder-driven Recall playback.
//! Recorder/cursor/easing evidence is in `recorder` and TracerMovement.md.

use super::{
    MoveKey, Mover,
    recorder::{Playback, Recorder, Recording, RewindConfig},
    snap,
};

pub(super) struct Rewind {
    playback: Playback,
    elapsed_ms: u64,
}

impl Mover {
    /// Install C3C810's independently scheduled native kind4 ACTION.
    pub fn blink(&mut self, key: MoveKey, start_frame: u32, config: super::blink::Blink) {
        self.native.blink(key, start_frame, config);
    }

    /// The recorder whose authored output is a kind-2 state handle begins:
    /// a new one, or the same state's again with what it recorded.
    pub fn start_recording(&mut self, key: MoveKey, config: Recording, quantum: f64) {
        let mut recorder = match self.history.take() {
            Some((begun, mut recorder)) if begun.same_state(key) => {
                recorder.restart(config);
                recorder
            }
            _ => Recorder::new(config),
        };
        recorder.record(self.pose, quantum);
        self.history = Some((key, recorder));
    }

    pub fn recorder(&self) -> Option<&Recorder> {
        self.history.as_ref().map(|(_, recorder)| recorder)
    }

    /// The recorder's instance is gone.
    pub fn end_recording(&mut self, key: MoveKey) {
        if self
            .history
            .as_ref()
            .is_some_and(|(current, _)| *current == key)
        {
            self.history = None;
        }
    }

    /// Select the actual recorder through `001A`'s #72A3 state reference.
    /// An empty or single-sample recorder cannot start a usable rewind.
    pub fn rewind(&mut self, key: MoveKey, config: RewindConfig, quantum: f64) {
        let Some((current, recorder)) = &self.history else {
            return;
        };
        if *current != key {
            return;
        }
        let Some(playback) = Playback::begin(recorder, &self.pose, config, quantum) else {
            return;
        };
        self.motion = Some(Rewind {
            playback,
            elapsed_ms: 0,
        });
    }

    /// 7FE0E0 truncates the recorder. It does not teleport to the target
    /// or clear velocity when a rewind is ended, including an aborted one.
    pub fn end_rewind(&mut self, seconds: f32) {
        if self.motion.take().is_none() {
            return;
        }
        if let Some((_, recorder)) = &mut self.history {
            recorder.rewind_end(seconds);
        }
    }

    /// Put the feet at `position` at rest, facing `yaw` when given: a
    /// graph's teleport (`STU_CFCE55DC`, the Workshop's Teleport). It ends
    /// Recall playback and starts the recorded path over. The
    /// discontinuity counter goes up, so the owner's client takes the next
    /// correction as it is instead of replaying its commands on it
    /// (`correction` module notes).
    pub fn teleport(&mut self, position: [f64; 3], yaw: Option<i32>) {
        let feet = position.map(snap);
        let lift = f64::from(self.lift());
        self.motion = None;
        self.riding = None;
        self.pose.position = feet;
        self.body
            .teleport([feet[0] as f32, (feet[1] + lift) as f32, feet[2] as f32]);
        self.pose.velocity = [0.0; 3];
        self.posture.fall = 0.0;
        if let Some(yaw) = yaw {
            self.pose.yaw = yaw;
        }
        self.pose.discontinuity = self.pose.discontinuity.wrapping_add(1);
    }

    /// Native Recall playback is running.
    pub fn authored_motion(&self) -> bool {
        self.motion.is_some()
    }

    /// Sample only the finalized record, with its advancing command stamp.
    pub(super) fn record_history(&mut self, quantum: f64) {
        if self.motion.is_some() {
            self.pose.flags |= 0x4000;
            // Same native recorder remained at 61 samples from begin
            // through end in the passive first-Recall capture.
            return;
        }
        if let Some((_, recorder)) = &mut self.history {
            recorder.record(self.pose, quantum);
        }
    }

    /// The recorder's pose bypasses collision; its native latest velocity
    /// remains intact. Facing uses eased wall time, not distance progress.
    pub(super) fn step_motion(&mut self, dt: f64) -> bool {
        let lift = f64::from(self.lift());
        let Some(rewind) = &mut self.motion else {
            return false;
        };
        rewind.elapsed_ms += (dt * 1000.0).round() as u64;
        if let Some((_, recorder)) = &self.history
            && let Some((feet, yaw, pitch)) = rewind.playback.pose(recorder, rewind.elapsed_ms)
        {
            self.pose.position = feet;
            self.pose.yaw = yaw;
            self.riding = None;
            self.pose.pitch = pitch;
            self.body
                .teleport([feet[0] as f32, (feet[1] + lift) as f32, feet[2] as f32]);
        }
        true
    }
}

/// Only an authored recorder allocates and retains historical movement.
pub(super) type History = Option<(MoveKey, Recorder)>;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{
        collision::index::TriangleIndex,
        contact::world::{ContactWorld, StaticShape},
        mover::settings::MoverSettings,
    };
    use lucy_wire::commands::Command;

    const DT: f64 = 0.016;

    fn mover_in(shapes: Vec<StaticShape>) -> Mover {
        Mover::new(
            MoverSettings::default(),
            Arc::new(ContactWorld::new(shapes).unwrap()),
            [0.0; 3],
            0,
            0x18,
        )
        .unwrap()
    }

    fn command(frame: u32, right: i8, forward: i8) -> Command {
        Command {
            frame,
            right,
            forward,
            ..Command::default()
        }
    }

    #[test]
    fn recall_overlays_after_the_motor_and_preserves_its_latest_velocity_on_end() {
        use crate::mover::modifiers::{MOVE_TIME_SCALE, Modifier, ModifierKey, Operation};
        let rays = TriangleIndex::new([]).unwrap();
        let mut mover = mover_in(Vec::new());
        let mut ordinary = mover_in(Vec::new());
        let key = MoveKey {
            instance: 1,
            raw_state: 4,
            node_rid: 5,
            activation: 1,
        };
        mover.start_recording(
            key,
            Recording {
                seconds: 10.0,
                rate: 10.0,
            },
            DT,
        );
        for frame in 1..=30 {
            for body in [&mut mover, &mut ordinary] {
                body.step_pose_to(&rays, command(frame, 0, 127), DT, None)
                    .unwrap();
            }
        }
        let before = mover.pose().velocity;
        let stopped = std::collections::BTreeMap::from([(
            ModifierKey {
                instance: 1,
                state: 5,
                slot: 0,
            },
            Modifier {
                index: MOVE_TIME_SCALE,
                operation: Operation::Set,
                value: 0.0,
                priority: 0.0,
            },
        )]);
        for body in [&mut mover, &mut ordinary] {
            body.track_modifiers(30, &stopped);
            body.push([1.25, 5.0, -2.0]);
            body.posture.pin_spring(0.5);
        }
        mover.rewind(
            key,
            RewindConfig {
                seconds: 3.0,
                duration: 0.9,
                blend_in: 0.1,
                blend_out: 0.1,
                smoothing: 0.0,
                curve: 3,
            },
            DT,
        );
        for frame in 31..=40 {
            let Some(rewind) = mover.motion.as_ref() else {
                panic!("active Recall");
            };
            let mut expected_playback = rewind.playback.clone();
            let expected = expected_playback
                .pose(
                    mover.recorder().unwrap(),
                    rewind
                        .elapsed_ms
                        .saturating_add((DT * 1000.0).round() as u64),
                )
                .unwrap()
                .0;
            for body in [&mut mover, &mut ordinary] {
                body.step_pose_to(&rays, command(frame, 0, 0), DT, None)
                    .unwrap();
            }
            // 7FE160 overlays pose only. Authored scalar27=0 does not
            // suppress ordinary velocity, gravity, mods or late impulses.
            assert_eq!(mover.pose().velocity, ordinary.pose().velocity);
            // Native capture5: all62 7FE160 entries follow the owner's
            // B4B1D0 return, after B42100/B4D9C0. A pre-motor overlay
            // would let the spring replace this recorded position.
            assert_eq!(mover.pose().position, expected);
        }
        assert_ne!(mover.pose().velocity, before);
        let interrupted = mover.pose();
        mover.end_rewind(3.0);
        assert_eq!(mover.pose().position, interrupted.position);
        assert_eq!(mover.pose().velocity, interrupted.velocity);
    }
}
