//! C1BA7545's native kind16 (B56AC08), not Pharah's kind6 Hover.
//! C3D280 fills one float at block+24, default1. B58A00 claims posture
//! regardless of an earlier handler. B52B70 instead returns false when
//! already handled; otherwise B5A4B0 builds a pitched control frame,
//! B416A0 applies air friction/drag, and ground acceleration steers in 3D.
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
                    let acceleration =
                        (data.accel_ground as f32 * data.run_forward as f32) * frame.dt;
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
}
