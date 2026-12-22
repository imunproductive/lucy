//! Actor-side action8 pose/wire adapter. Parent placement and inversion use
//! the same native float32 frame as the ordinary body mover.

use std::io;

use lucy_physics::mover::platform::AttachmentFrame;
use lucy_script::{expr::EntityTransform, vm::ModelAttachment};
use lucy_wire::entity::{Movement, MovementParent};

use crate::{map_areas::StatePlace, path_follower::from_axes};

#[derive(Default)]
pub(crate) struct Attachment {
    active: Option<ModelAttachment>,
    posed_at: Option<u64>,
}

pub(super) struct Selected {
    pub action: ModelAttachment,
    pub frame: AttachmentFrame,
    pub parent: MovementParent,
    pub offset: [f32; 3],
}

pub(super) struct Pose {
    pub movement: Movement,
    pub frame: EntityTransform,
    pub rotation: [f32; 4],
}

impl Attachment {
    pub fn validate(action: &ModelAttachment) -> io::Result<()> {
        let unsupported = if action.relative_motion {
            Some("relative movement requires the native movement service")
        } else if action.collision_flag {
            Some("collision requires the native sweep service")
        } else if action.max_distance != -1.0 || action.secondary_offset.is_some() {
            Some("distance/secondary offset requires the native spring service")
        } else if action.preserve_world_position {
            Some("preserve-world-position begin arithmetic is not established")
        } else {
            None
        };
        match unsupported {
            Some(reason) => Err(io::Error::other(format!(
                "actor attachment {:016X}: {reason}",
                action.action_key,
            ))),
            None => Ok(()),
        }
    }

    /// `previous` is the old relationship posed now, before reparenting.
    /// Native B4ADA0 rebases position, but never rewrites stored orientation.
    pub(super) fn solve(
        &mut self,
        mut movement: Movement,
        position: [f64; 3],
        selected: Option<Selected>,
        previous: Option<AttachmentFrame>,
        now_ms: u64,
    ) -> Pose {
        let Some(selected) = selected else {
            movement.parent = None;
            movement.position = if let Some(previous) = previous {
                AttachmentFrame::snap(previous.place(movement.position.map(|v| v as f32)))
                    .map(f64::from)
            } else {
                position
            };
            self.active = None;
            self.posed_at = Some(now_ms);
            return Pose::of(movement, None);
        };
        let parent_rotation = rotation_frame(selected.frame);
        if let Some(angle) = selected
            .action
            .angle
            .filter(|_| self.active != Some(selected.action) || self.posed_at != Some(now_ms))
        {
            let before_reparent = if self.active == Some(selected.action) {
                selected.frame
            } else {
                previous.unwrap_or_else(|| native_frame(EntityTransform::IDENTITY, 0))
            };
            let (yaw, pitch) = before_reparent.authored_facing(angle as f32);
            // B57CB0 authors WORLD yaw/pitch with roll zero. B766B0 then
            // stores inverse(parent) * world for flags0, including LOCAL roll.
            let world = StatePlace {
                position: [0.0; 3],
                yaw,
                pitch: i32::from(pitch),
                roll: 0,
            }
            .frame();
            let world =
                EntityTransform::from_srt(world.rotation.map(f64::from), [1.0; 3], [0.0; 3]);
            let inverse = native_frame(parent_rotation, 0);
            let local_axis =
                |column| inverse.local(std::array::from_fn(|i| world.rows[i][column] as f32));
            let local = StatePlace::new([0.0; 3], from_axes(local_axis(2), local_axis(1)));
            movement.yaw = local.yaw;
            movement.euler_pitch = local.pitch;
            movement.euler_roll = local.roll;
        }
        movement.parent = Some(selected.parent);
        // B4B1D0's tick-end B745E0 -> B746F0 -> B77730 snaps the live
        // local point after action8's raw AD0150 write, before publication.
        movement.position = AttachmentFrame::snap(selected.offset).map(f64::from);
        // B584C0's normal branch zeros stored velocity (+3536 / state+144).
        movement.velocity = [0.0; 3];
        movement.flags &= !0x0008_0000;
        self.active = Some(selected.action);
        self.posed_at = Some(now_ms);
        Pose::of(movement, Some((selected.frame, parent_rotation)))
    }
}

impl Pose {
    pub fn of(movement: Movement, parent: Option<(AttachmentFrame, EntityTransform)>) -> Self {
        let local = StatePlace {
            position: [0.0; 3],
            yaw: movement.yaw,
            pitch: movement.euler_pitch,
            roll: movement.euler_roll,
        }
        .frame();
        let local = EntityTransform::from_srt(local.rotation.map(f64::from), [1.0; 3], [0.0; 3]);
        let mut frame = if let Some((parent, rotation)) = parent {
            let mut frame = rotation.then(&local);
            frame.translation = parent
                .place(movement.position.map(|v| v as f32))
                .map(f64::from);
            frame
        } else {
            local
        };
        if parent.is_none() {
            frame.translation = movement.position.map(|v| f64::from(v as f32));
        }
        let rotation = from_axes(
            std::array::from_fn(|i| frame.rows[i][2] as f32),
            std::array::from_fn(|i| frame.rows[i][1] as f32),
        );
        let frame = EntityTransform::from_srt(rotation.map(f64::from), [1.0; 3], frame.translation);
        Self {
            movement,
            frame,
            rotation,
        }
    }
}

pub(crate) fn native_frame(frame: EntityTransform, node: u32) -> AttachmentFrame {
    AttachmentFrame::new(
        frame.rows.map(|row| row.map(|v| v as f32)),
        frame.translation.map(|v| v as f32),
        node,
    )
}

fn rotation_frame(parent: AttachmentFrame) -> EntityTransform {
    // Parent position retains the native affine map (node0 can carry scale),
    // but B72760 composes quaternions: actor orientation inherits no scale.
    let unit = |axis: [f32; 3]| {
        let length = axis.iter().map(|v| v * v).sum::<f32>().sqrt();
        axis.map(|v| v / length)
    };
    let rotation = from_axes(
        unit(parent.turn([0.0, 0.0, 1.0])),
        unit(parent.turn([0.0, 1.0, 0.0])),
    );
    EntityTransform::from_srt(rotation.map(f64::from), [1.0; 3], [0.0; 3])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(bone: u32) -> ModelAttachment {
        ModelAttachment {
            parent: 0xa000_0101,
            bone,
            hardpoint: None,
            offset: [0.0, 0.0, 0.2],
            secondary_offset: None,
            max_distance: -1.0,
            collision_flag: false,
            relative_motion: false,
            preserve_world_position: false,
            angle: None,
            priority: 0.0,
            action_key: 1,
        }
    }

    fn frame(position: [f64; 3], yaw: i32, pitch: i32, roll: i32) -> EntityTransform {
        let pose = StatePlace {
            position,
            yaw,
            pitch,
            roll,
        }
        .frame();
        EntityTransform::from_srt(pose.rotation.map(f64::from), [1.0; 3], position)
    }

    fn selected(action: ModelAttachment, frame: EntityTransform) -> Selected {
        Selected {
            frame: native_frame(frame, action.bone),
            parent: MovementParent {
                entity: action.parent,
                node: action.bone,
            },
            offset: action.offset.map(|v| v as f32),
            action,
        }
    }

    fn close(actual: EntityTransform, expected: EntityTransform) {
        for (actual, expected) in actual
            .rows
            .into_iter()
            .flatten()
            .chain(actual.translation)
            .zip(
                expected
                    .rows
                    .into_iter()
                    .flatten()
                    .chain(expected.translation),
            )
        {
            assert!((actual - expected).abs() < 0.0003, "{actual} != {expected}");
        }
    }

    #[test]
    fn actor_follows_full_rotated_bone_and_releases_local_wire_orientation() {
        let mut attachment = Attachment::default();
        let action = action(0x8c);
        let movement = Movement {
            yaw: 2048,
            euler_pitch: 1024,
            euler_roll: -1536,
            ..Movement::default()
        };
        let parent = frame([12.0, 3.0, -7.0], 12000, -4096, 8192);
        let first = attachment.solve(movement, [0.0; 3], Some(selected(action, parent)), None, 0);
        assert_eq!(first.movement.flags, 0);
        assert_eq!(first.movement.parent.unwrap().node, 0x8c);
        assert_eq!(
            (
                first.movement.yaw,
                first.movement.euler_pitch,
                first.movement.euler_roll
            ),
            (2048, 1024, -1536)
        );
        let local = Pose::of(
            Movement {
                position: AttachmentFrame::snap(action.offset.map(|v| v as f32)).map(f64::from),
                ..movement
            },
            None,
        );
        close(first.frame, parent.then(&local.frame));
        let parent = frame([-4.0, 8.0, 9.0], -6000, 8192, -4096);
        let next = attachment.solve(
            first.movement,
            first.frame.translation,
            Some(selected(action, parent)),
            None,
            16,
        );
        close(next.frame, parent.then(&local.frame));
        let release_parent = frame([20.0, 8.0, 9.0], -6000, 8192, -4096);
        let released = attachment.solve(
            next.movement,
            next.frame.translation,
            None,
            Some(native_frame(release_parent, action.bone)),
            32,
        );
        assert_eq!(released.movement.parent, None);
        let release_position = AttachmentFrame::snap(
            native_frame(release_parent, action.bone)
                .place(next.movement.position.map(|v| v as f32)),
        )
        .map(f64::from);
        assert_eq!(released.frame.translation, release_position);
        close(
            released.frame,
            EntityTransform {
                translation: release_position,
                ..local.frame
            },
        );
    }

    #[test]
    fn node_zero_angle_uses_previous_parent_then_converts_full_local_rotation() {
        let mut attachment = Attachment::default();
        let mut action = action(0);
        action.angle = Some(0.25);
        let parent = frame([4.0, 5.0, 6.0], 13000, 4000, 6000);
        let first = attachment.solve(
            Movement::default(),
            [0.0; 3],
            Some(selected(action, parent)),
            None,
            0,
        );
        assert_eq!(first.movement.parent.unwrap().node, 0);
        assert_eq!(first.movement.flags, 0);
        assert_ne!(first.movement.euler_roll, 0);
        let expected_position =
            parent.place(AttachmentFrame::snap(action.offset.map(|v| v as f32)).map(f64::from));
        for (actual, expected) in first.frame.translation.into_iter().zip(expected_position) {
            assert!((actual - expected).abs() < 0.00001);
        }
        let expected = StatePlace {
            position: [0.0; 3],
            yaw: (0.25 * 65536.0 / std::f64::consts::TAU).round() as i32,
            pitch: 0,
            roll: 0,
        }
        .frame();
        close(
            first.frame,
            EntityTransform::from_srt(
                expected.rotation.map(f64::from),
                [1.0; 3],
                first.frame.translation,
            ),
        );
        let repeated = attachment.solve(
            first.movement,
            first.frame.translation,
            Some(selected(action, parent)),
            Some(native_frame(parent, 0)),
            0,
        );
        assert_eq!(first.movement, repeated.movement);
        let next = attachment.solve(
            first.movement,
            first.frame.translation,
            Some(selected(action, parent)),
            None,
            16,
        );
        let (yaw, pitch) = native_frame(parent, 0).authored_facing(0.25);
        let expected = frame(next.frame.translation, yaw, i32::from(pitch), 0);
        close(next.frame, expected);
        assert_ne!(first.frame.rows, next.frame.rows);
    }

    #[test]
    fn unsupported_services_are_not_treated_as_rigid_attachments() {
        let normal = action(0);
        assert!(Attachment::validate(&normal).is_ok());
        for action in [
            ModelAttachment {
                relative_motion: true,
                ..normal
            },
            ModelAttachment {
                collision_flag: true,
                ..normal
            },
            ModelAttachment {
                max_distance: 1.0,
                ..normal
            },
            ModelAttachment {
                secondary_offset: Some([0.0; 3]),
                ..normal
            },
            ModelAttachment {
                preserve_world_position: true,
                ..normal
            },
        ] {
            assert!(Attachment::validate(&action).is_err());
        }
    }
}
