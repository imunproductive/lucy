//! C1BA7545's native kind16 (B56AC08), not Pharah's kind6 Hover.
//! C3D280 fills one float at block+24, default1. B58A00 claims posture
//! regardless of an earlier handler. B52B70 instead returns false when
//! already handled; otherwise B5A4B0 builds a pitched control frame,
//! B416A0 applies air friction/drag, and air acceleration (+47C) steers in 3D.
//! It returns true, suppressing ordinary steering AND gravity. No flag or
//! nested prediction record belongs to this behavior; its begin/end are empty.

use super::{kinematics::MotionInput, settings::MoverSettings};
use crate::contact::math::{add, cross, dot, scale, sub};

const SMALL: f32 = 1.175_494_4e-36;
const EPSILON: f32 = 1.192_092_9e-7;
const CAP_TINY: f32 = 1.192_092_9e-5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flight {
    /// m_2166C07A: B5A4B0's vertical bias and lateral throttle scale.
    pub control: f32,
}

pub(super) struct Frame<'a> {
    pub input: MotionInput,
    pub jump: bool,
    pub crouch: bool,
    pub settings: &'a MoverSettings,
    pub base_forward: f32,
    pub dt: f32,
}

/// B52B70 uses (3 - estimate² * squared) * (estimate * .5), rather
/// than the differently associated contact-query Newton expression.
fn reciprocal_length(squared: f32) -> f32 {
    let estimate = lucy_simd::reciprocal_sqrt_estimate(squared);
    (3.0 - (estimate * estimate) * squared) * (estimate * 0.5)
}

fn unit_length(value: [f32; 3]) -> ([f32; 3], f32) {
    let squared = dot(value, value);
    if squared < SMALL {
        ([0.0, 0.0, 1.0], -1.0)
    } else {
        let inverse = reciprocal_length(squared);
        (scale(value, inverse), inverse * squared)
    }
}

fn normalize(value: [f32; 3]) -> [f32; 3] {
    scale(value, reciprocal_length(dot(value, value)))
}

impl Flight {
    /// Slot11: the incoming handled bit is not a reason to remove this row.
    pub(super) fn velocity(
        self,
        handled: bool,
        previous: [f32; 3],
        frame: Frame<'_>,
    ) -> Option<[f32; 3]> {
        if handled {
            return None;
        }
        let data = frame.settings;
        let yaw = f64::from(frame.input.yaw) * (std::f64::consts::TAU / 65536.0);
        let pitch = f64::from(frame.input.pitch) * (std::f64::consts::TAU / 65536.0);
        let (sy, cy) = yaw.sin_cos();
        let (sp, cp) = pitch.sin_cos();
        let look = [(sy * cp) as f32, -sp as f32, (cy * cp) as f32];
        let right = [-cy as f32, 0.0, sy as f32];
        let (mut lateral, mut forward) = frame.input.flight_throttles();
        let mut direction = look;
        if frame.jump != frame.crouch {
            if forward == 0.0 {
                direction = [0.0, if frame.jump { 1.0 } else { -1.0 }, 0.0];
                forward = 1.0;
            } else {
                let bias = if frame.jump == (forward > 0.0) {
                    self.control
                } else {
                    -self.control
                };
                direction[1] += bias;
            }
        }
        let (direction, length) = unit_length(direction);
        let direction = if length < 0.0 { look } else { direction };
        // B5A4B0 and A5FBF00: an orthonormal frame around the adjusted look.
        let up = normalize(cross(direction, scale(right, -1.0)));
        let positive_right = normalize(scale(right, -1.0));
        let ahead = normalize(cross(positive_right, normalize(up)));
        let right = scale(positive_right, -1.0);
        lateral *= self.control;
        let vertical_speed = dot(previous, up);
        let vertical = scale(up, vertical_speed);
        let across = sub(previous, vertical);
        let friction_vector = if data.gravity_scale == 0.0 {
            previous
        } else {
            across
        };
        let (friction_direction, speed) = unit_length(friction_vector);
        let speed = speed.max(0.0);
        let rate = ((speed - data.decel_air_base_speed as f32).max(0.0)
            * data.decel_air_per_speed as f32)
            * frame.base_forward
            + data.decel_air_base as f32 * data.run_forward as f32;
        let braking = speed.min(frame.dt * rate);
        let mut velocity = if dot(friction_vector, friction_vector) >= SMALL {
            add(previous, scale(friction_direction, -braking))
        } else {
            previous
        };
        let terminal = if vertical_speed > 0.0 {
            data.terminal_velocity_up
        } else {
            data.terminal_velocity
        } as f32;
        if terminal > CAP_TINY {
            let coefficient = -(((10.0 * data.gravity_scale as f32) / (terminal * terminal))
                * vertical_speed)
                .abs();
            let mut drag = scale(scale(vertical, coefficient), frame.dt);
            let (_, drag_length) = unit_length(drag);
            let (_, velocity_length) = unit_length(velocity);
            if drag_length.max(0.0) > velocity_length.max(0.0) {
                drag = scale(drag, velocity_length.max(0.0) / drag_length);
            }
            velocity = add(velocity, drag);
        }
        if lateral * lateral + forward * forward >= SMALL {
            let forward_speed = if forward > 0.0 {
                data.run_forward
            } else {
                data.run_backward
            } as f32;
            let wish = add(
                scale(right, lateral * data.run_strafe as f32),
                scale(ahead, forward * forward_speed),
            );
            let (wish_direction, wish_length) = unit_length(wish);
            let cosine = dot(ahead, wish_direction);
            let directional_speed = data.run_strafe as f32
                + cosine.abs()
                    * (if cosine > 0.0 {
                        data.run_forward
                    } else {
                        data.run_backward
                    } as f32
                        - data.run_strafe as f32);
            let wish_speed = wish_length.min(directional_speed);
            let (_, speed) = unit_length(velocity);
            let desired = if wish_speed > 0.0 {
                speed.max(wish_speed)
            } else {
                wish_speed
            };
            let difference = sub(scale(wish_direction, desired), velocity);
            let squared = dot(difference, difference);
            if squared > SMALL && desired > 0.0 {
                let difference_length = squared * reciprocal_length(squared);
                if difference_length > 0.0 {
                    let acceleration = (data.accel_air as f32 * data.run_forward as f32) * frame.dt;
                    let fraction = (acceleration / difference_length).clamp(0.0, 1.0);
                    let mut next = add(scale(difference, fraction), velocity);
                    if speed > EPSILON && dot(wish_direction, velocity) > 0.0 {
                        next = scale(normalize(next), speed + acceleration.min(desired - speed));
                    }
                    velocity = add(sub(next, velocity), velocity);
                }
            }
        }
        // B59820's finite-value clamp is min(s, max(cap, s)) == s.
        // No ordinary gravity is added by kind16.
        Some(velocity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lucy_wire::commands::Command;

    #[test]
    fn handled_flight_returns_default_without_touching_velocity() {
        let settings = MoverSettings::default();
        let input = MotionInput::from(&Command::default());
        assert_eq!(
            Flight { control: 1.0 }.velocity(
                true,
                [1.0, 2.0, 3.0],
                Frame {
                    input,
                    jump: true,
                    crouch: false,
                    settings: &settings,
                    base_forward: 5.5,
                    dt: 0.016,
                }
            ),
            None
        );
    }

    #[test]
    fn unhandled_flight_suppresses_gravity_and_does_not_count_as_hover() {
        let settings = MoverSettings {
            gravity_scale: 0.0,
            decel_air_base: 0.0,
            decel_air_per_speed: 0.0,
            ..MoverSettings::default()
        };
        let input = MotionInput::from(&Command::default());
        assert_eq!(
            Flight { control: 1.0 }.velocity(
                false,
                [1.0, 2.0, 3.0],
                Frame {
                    input,
                    jump: false,
                    crouch: false,
                    settings: &settings,
                    base_forward: 5.5,
                    dt: 0.016,
                }
            ),
            Some([1.0, 2.0, 3.0])
        );
    }

    /// Four frames of Mercy's flight at yaw 3329, on the pose's 1/1024 grid.
    fn fly(settings: MoverSettings, mut velocity: [f32; 3], forward: i8) -> [[f32; 3]; 4] {
        let input = MotionInput::from(&Command {
            yaw: 3329,
            forward,
            ..Command::default()
        });
        [(); 4].map(|()| {
            velocity = Flight { control: 1.0 }
                .velocity(
                    false,
                    velocity,
                    Frame {
                        input,
                        jump: forward == 0,
                        crouch: false,
                        settings: &settings,
                        base_forward: 5.5,
                        dt: 0.016,
                    },
                )
                .unwrap()
                .map(|axis| (axis * 1024.0).round_ties_even() / 1024.0);
            velocity
        })
    }

    /// Mercy's client under Valkyrie (`10DA` st15: air acceleration 8,
    /// speeds times 1.636) in the game check of 2026-12-22: forward held
    /// from rest (frames 5520 to 5523), and jump held out of Guardian Angel
    /// (5451 to 5454), where `006E` st37 adds 1.4444 to the speed scale and
    /// takes a fifth of the acceleration, and nothing brakes her.
    #[test]
    fn valkyrie_flies_as_mercys_client_did() {
        let mover = |scale: f32, accel_air, decel_air_base, decel_air_per_speed| {
            let speed = f64::from(5.5_f32 * scale);
            MoverSettings {
                run_forward: speed,
                run_backward: speed,
                run_strafe: speed,
                accel_air,
                decel_air_base,
                decel_air_base_speed: speed,
                decel_air_per_speed,
                gravity_scale: 0.0,
                ..MoverSettings::default()
            }
        };
        assert_eq!(
            fly(
                mover(1.636 + 1.4444, 1.6, 0.0, 0.0),
                [6.856_445_3, 7.130_859_4, 20.795_898],
                0
            ),
            [
                [6.821_289, 7.467_773_4, 20.689_453],
                [6.784_179_7, 7.804_687_5, 20.577_148],
                [6.745_117, 8.141_602, 20.458_984],
                [6.704_101_6, 8.477_539, 20.334_961],
            ]
        );
        assert_eq!(
            fly(mover(1.636, 8.0, 3.0, 0.35), [0.0; 3], 127),
            [
                [0.361_328_125, 0.0, 1.093_75],
                [0.586_914_06, 0.0, 1.777_343_8],
                [0.812_5, 0.0, 2.460_937_5],
                [1.038_085_9, 0.0, 3.144_531_2],
            ]
        );
    }
}
