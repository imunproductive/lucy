//! Hover Jets (`STU_A9C4FF83`, Pharah `0025` st6), mover behaviour 6.
//!
//! Slot 57 (`0x7FF789C3BDC0`) evaluates a fresh acceleration/damping block
//! each statescript frame through `0x7FF789C4CA20`. There is no begin/end
//! work or movement-record payload. Slot 11 (`0x7FF789B52910`) changes
//! velocity before ordinary friction and gravity, and returns false so
//! those still run. The pogo spring has already advanced at this point.

/// The block filler's absent/failed float default, bits `1259902591`.
pub const UNSET_DAMPING_SPEED: f32 = f32::from_bits(0x4B18_967F);

/// A frame's native kind-6 movement block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hover {
    /// `m_16882D22`, in world-space metres per second squared.
    pub acceleration: [f32; 3],
    /// `m_B74245E8`, the speed used in the along-acceleration damping term.
    pub damping_speed: f32,
}

impl Hover {
    /// Kind 6's slot 11, before the ordinary velocity step. The caller
    /// takes off if the upward velocity increase exceeds `0.0040000002`.
    pub(super) fn advance(self, previous: [f32; 3], dt: f32) -> [f32; 3] {
        let [x, y, z] = self.acceleration;
        let squared = (x * x + y * y) + z * z;
        if squared < 1.175_494_4e-36 {
            return previous;
        }
        // Scalar seed for the client's rsqrtps/Newton normalization, as in
        // the other mover normalizers. Every operation stays in float32.
        let reciprocal = 1.0 / squared.sqrt();
        let factor = (3.0 - (reciprocal * reciprocal) * squared) * (0.5 * reciprocal);
        let length = factor * squared;
        let accelerates = length >= f32::EPSILON && self.damping_speed >= f32::EPSILON;
        if !accelerates {
            return previous;
        }
        let direction = self.acceleration.map(|axis| axis * factor);
        let mut velocity =
            std::array::from_fn(|axis| previous[axis] + self.acceleration[axis] * dt);
        let along =
            (velocity[0] * direction[0] + velocity[1] * direction[1]) + velocity[2] * direction[2];
        if along > 0.0 {
            let damping = -length.min((length / (self.damping_speed * self.damping_speed)) * along);
            for axis in 0..3 {
                velocity[axis] += (damping * direction[axis]) * dt;
            }
        }
        velocity
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Arc};

    use super::*;
    use crate::{
        collision::index::{SceneTriangle, TriangleIndex},
        contact::world::ContactWorld,
        mover::{
            Behaviour, MoveKey, Mover,
            modifiers::{Modifier, ModifierKey, Operation},
            settings::MoverSettings,
        },
    };
    use lucy_wire::commands::Command;

    const HOVER: Hover = Hover {
        acceleration: [0.0, 8.0, 0.0],
        damping_speed: 4.0,
    };
    const KEY: MoveKey = MoveKey {
        instance: 1,
        raw_state: 6,
        node_rid: 6, // This synthetic Hover state uses compiled RID 6.
        activation: 1,
    };

    #[test]
    fn zero_or_sub_epsilon_acceleration_does_nothing() {
        let previous = [1.25, -3.5, 8.0];
        for acceleration in [[0.0; 3], [0.0, f32::EPSILON * 0.5, 0.0], [1e-20; 3]] {
            assert_eq!(
                Hover {
                    acceleration,
                    ..HOVER
                }
                .advance(previous, 0.125),
                previous
            );
        }
    }

    #[test]
    fn positive_acceleration_and_damping_use_float32() {
        // v1.y = 1; damping = min(8, (8 / 16) * 1) = 0.5.
        assert_eq!(HOVER.advance([1.0, 0.0, -2.0], 0.125), [1.0, 0.9375, -2.0]);
        // Normalization and damping follow the acceleration, not world up.
        let sideways = Hover {
            acceleration: [8.0, 0.0, 0.0],
            ..HOVER
        };
        assert_eq!(
            sideways.advance([0.0, -2.0, 1.0], 0.125),
            [0.9375, -2.0, 1.0]
        );
    }

    #[test]
    fn ascent_is_damped_without_exceeding_acceleration() {
        assert_eq!(HOVER.advance([0.0, 4.0, 0.0], 0.125), [0.0, 4.6875, 0.0]);
        // At high speed, damping is capped at acceleration: no extra braking.
        assert_eq!(HOVER.advance([0.0, 20.0, 0.0], 0.125), [0.0, 20.0, 0.0]);
    }

    #[test]
    fn falling_is_not_damped_until_acceleration_reverses_it() {
        assert_eq!(HOVER.advance([0.0, -4.0, 0.0], 0.125), [0.0, -3.0, 0.0]);
        assert_eq!(HOVER.advance([0.0, -0.5, 0.0], 0.125), [0.0, 0.46875, 0.0]);
    }

    #[test]
    fn zero_or_sub_epsilon_speed_disables_acceleration_too() {
        let previous = [1.0, -4.0, 2.0];
        for damping_speed in [0.0, -1.0, f32::EPSILON * 0.5, f32::NAN] {
            assert_eq!(
                Hover {
                    damping_speed,
                    ..HOVER
                }
                .advance(previous, 0.125),
                previous
            );
        }
    }

    /// The take-off must precede default gravity even when starting on the
    /// floor. Mod 27 scales displacement only, not Hover or gravity, and
    /// dropping the behaviour stops its acceleration on the next pose.
    #[test]
    fn hover_takes_off_before_gravity_and_move_time_scales_only_displacement() {
        let rays = TriangleIndex::new([
            SceneTriangle {
                vertices: [[-10.0, 0.0, -10.0], [10.0, 0.0, 10.0], [10.0, 0.0, -10.0]],
                mask: 0x18,
                surface: 0,
            },
            SceneTriangle {
                vertices: [[-10.0, 0.0, -10.0], [-10.0, 0.0, 10.0], [10.0, 0.0, 10.0]],
                mask: 0x18,
                surface: 0,
            },
        ])
        .unwrap();
        for scale in [0.0, 1.0, 2.0] {
            let settings = MoverSettings {
                gravity_scale: 0.5,
                terminal_velocity_up: 0.0,
                ..MoverSettings::default()
            };
            let mut mover = Mover::new(
                settings,
                Arc::new(ContactWorld::new(Vec::new()).unwrap()),
                [0.0; 3],
                0,
                0x18,
            )
            .unwrap();
            mover.track_modifiers(
                0,
                &BTreeMap::from([(
                    ModifierKey {
                        instance: 1,
                        state: 7,
                        slot: 0,
                    },
                    Modifier {
                        index: 27,
                        operation: Operation::Set,
                        value: scale,
                        priority: 0.0,
                    },
                )]),
            );
            mover
                .step_pose_to(
                    &rays,
                    Command {
                        frame: 1,
                        ..Command::default()
                    },
                    0.125,
                    Some((KEY, &Behaviour::Hover(HOVER))),
                )
                .unwrap();
            // Hover gives 0.9375; ordinary gravity subtracts 10 * 0.5 * 0.125.
            assert_eq!(mover.pose().velocity, [0.0, 0.3125, 0.0]);
            assert!(!mover.on_ground());
            assert_eq!(mover.pose().air_ticks, 0);
            assert_eq!(mover.pose().position, [0.0, 0.0390625 * scale, 0.0]);
            if scale == 1.0 {
                mover
                    .step_pose_to(
                        &rays,
                        Command {
                            frame: 2,
                            ..Command::default()
                        },
                        0.125,
                        None,
                    )
                    .unwrap();
                assert_eq!(mover.pose().velocity, [0.0, -0.3125, 0.0]);
            }
        }
    }
}
