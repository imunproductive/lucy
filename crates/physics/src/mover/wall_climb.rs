//! Continuous wall traversal, kind 3 (`STU_798B41F4`), not kind 2's ledge path.
//! Native vtable B56A618: begin B53E40, posture B58FC0/B5B3D0,
//! velocity B53320, end B53A90. All arithmetic below is scalar SSE order.

use lucy_simd::reciprocal_sqrt_estimate;
use lucy_wire::entity::WallClimbRecord;

use super::{kinematics::MotionInput, settings::MoverSettings};
use crate::contact::{
    gjk::PointSetSize,
    math::{Vec3, add, cross, scale, sub},
    world::{ContactWorld, SceneCast, SceneCastHit, SceneFilter},
};

pub(super) const TINY: f32 = 1.175_494_4e-36;
pub(super) const LIMIT: f32 = 0.004;
pub(super) const RADIANS: f32 = 0.017_453_292;

/// The 80-byte native row built from `STU_D906F79D` by C39EE0.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Profile {
    pub identifier: u32,
    pub direction: Vec3,
    pub acceleration: [f32; 2],
    pub start_cosine: f32,
    pub hold_cosine: f32,
    pub half_angle: f32,
    pub startup: f32,
    pub ramp: f32,
    pub minimum_up: f32,
    pub slowdown_inverse: f32,
    pub seconds: f32,
    pub gravity_after: f32,
    pub slowdown_after: f32,
    pub correction_angle: f32,
    pub curve_distance: f32,
    pub curve_angle: f32,
    pub require_input: bool,
    pub allow_initial_opposed: bool,
    pub lock_side: bool,
    pub tangent: bool,
}

/// C39EE0's block. The retail graphs (010C, 0157 and 0263) each author one row.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WallClimb {
    pub profile: Profile,
    pub wall_cosine: f32,
    pub reach: f32,
    pub outer_reach: f32,
    pub minimum_speed: f32,
    pub facing_cosine: f32,
    pub extra_seconds: f32,
    pub from_ground: bool,
    pub prevent_repeat: bool,
    pub scan_velocity: bool,
    pub input_direction: bool,
    pub previous_normal: Vec3,
    pub previous_point: Vec3,
    pub repeat_distance_squared: f32,
    pub repeat_angle: f32,
}

#[derive(Clone, Copy)]
pub(super) struct Frame {
    pub feet: Vec3,
    pub velocity: Vec3,
    pub input: MotionInput,
    pub raw_throttles: [i8; 2],
    /// ADAA70's owner geometry mask; zero when component25 is absent.
    pub category: u16,
    pub airborne: bool,
    pub radius: f32,
    pub midpoint: f32,
    pub settings: MoverSettings,
    pub base_forward: f32,
    pub frame: u32,
    pub dt: f32,
}

pub(super) struct Run {
    pub params: WallClimb,
    pub hit: Option<SceneCastHit>,
    pub gap: f32,
}

impl Run {
    pub fn start(params: WallClimb) -> Self {
        Self {
            params,
            hit: None,
            gap: 0.0,
        }
    }

    fn phase(&mut self, record: &mut WallClimbRecord, phase: u8, frame: u32) {
        record.phase = phase;
        record.phase_frame = frame;
    }

    pub fn active(&self, record: &WallClimbRecord) -> bool {
        (2..=5).contains(&record.phase)
    }

    fn release(&mut self, record: &mut WallClimbRecord, frame: u32) {
        record.normal = [0.0, 1.0, 0.0];
        record.identifier = 0;
        self.phase(record, 1, frame);
        self.hit = None;
    }

    /// B5B3D0: acquire the wall before ground transitions. Failure releases
    /// the native phase but keeps the behaviour installed, able to try again.
    pub fn acquire(
        &mut self,
        record: &mut WallClimbRecord,
        world: &ContactWorld,
        body: Frame,
    ) -> Result<bool, PointSetSize> {
        self.hit = None;
        self.gap = 0.0;
        let p = self.params;
        let profile = p.profile;
        if record.phase == 6 || profile.identifier == 0 || profile.half_angle < LIMIT {
            return Ok(false);
        }
        if !p.from_ground && record.phase == 1 && !body.airborne {
            return Ok(false);
        }
        let active = self.active(record);
        let holding = (4..=5).contains(&record.phase);
        let facing = forward(body.input.yaw);
        let right = f32::from(body.raw_throttles[0]) * 0.007_874_016;
        let ahead = f32::from(body.raw_throttles[1]) * 0.007_874_016;
        let speed = if ahead < 0.0 {
            body.settings.run_backward
        } else {
            body.settings.run_forward
        } as f32;
        let wish = add(
            scale(
                [-facing[2], 0.0, facing[0]],
                right * body.settings.run_strafe as f32,
            ),
            scale(facing, ahead * speed),
        );
        let wish_squared = squared(wish);
        if profile.require_input && wish_squared < LIMIT {
            self.release(record, body.frame);
            return Ok(false);
        }
        if holding
            && seconds(body.frame, record.phase_frame) > 0.5
            && length(body.velocity) < p.minimum_speed
        {
            self.release(record, body.frame);
            return Ok(false);
        }
        let wish_direction = unit(wish).unwrap_or(facing);
        let mut direction = if p.scan_velocity {
            unit(body.velocity)
                .filter(|_| squared(body.velocity) >= 1.0)
                .unwrap_or_else(|| {
                    if p.input_direction && active {
                        scale(record.normal, -1.0)
                    } else {
                        wish_direction
                    }
                })
        } else {
            facing
        };
        self.update_side(record, body.velocity, wish_direction);
        let radius = body.radius.max(0.1);
        let near = radius + p.reach;
        let reach = near.max(radius + p.outer_reach);
        let near_share = near / reach;
        let origin = add(body.feet, [0.0, body.midpoint, 0.0]);
        let samples = if active { 4 } else { 8 };
        let increment = ((profile.half_angle + profile.half_angle) / samples as f32) * 0.5;
        let mut sum = [0.0; 3];
        let mut count = 0;
        let mut first = None;
        let mut nearest_squared = 1_000_000.0f32;
        let rise = if active {
            0.5
        } else {
            let vy = body.velocity[1];
            let gravity = -(10.0 * body.settings.gravity_scale as f32);
            if vy > LIMIT && gravity.abs() > LIMIT {
                ((vy / -gravity) * -gravity) * (vy / -gravity) * 0.5
            } else {
                0.5
            }
        };
        for sample in 0..=samples {
            let share = if !active || dot(record.normal, direction) > 0.0 || record.phase == 5 {
                near_share
            } else {
                1.0
            };
            let cast_radius = if active && sample == 0 && record.phase != 5 {
                radius * 0.95
            } else {
                0.0
            };
            let end = add(origin, scale(direction, reach));
            if let Some(hit) = cast(world, origin, end, cast_radius, body.category, true)? {
                if hit.normal[1] < p.wall_cosine {
                    if let Some(normal) = unit([hit.normal[0], 0.0, hit.normal[2]]) {
                        let elevated = active
                            || cast(
                                world,
                                add(origin, [0.0, rise, 0.0]),
                                add(end, [0.0, rise, 0.0]),
                                0.0,
                                body.category,
                                true,
                            )?
                            .is_some_and(|above| above.normal[1] < p.wall_cosine);
                        if elevated {
                            if count == 0 {
                                first = Some((hit, normal));
                            }
                            sum = add(sum, normal);
                            if hit.fraction <= share {
                                count += 1;
                            }
                            nearest_squared =
                                nearest_squared.min(squared(sub(origin, hit.point)).max(0.0));
                        }
                    }
                }
            }
            let sign = if sample & 1 == 0 { 1.0 } else { -1.0 };
            direction = yaw_rotate(direction, (sign * increment) * (sample + 1) as f32);
        }
        let Some((hit, first_normal)) = first.filter(|_| count != 0) else {
            self.release(record, body.frame);
            return Ok(false);
        };
        let previous = [record.normal[0], 0.0, record.normal[2]];
        // B5B3D0 weights the previous normal by 0.5, then DIVPS by
        // count+1 before normalizing. It does not multiply by a reciprocal.
        let average = add(scale(previous, 0.5), sum).map(|axis| axis / (count as f32 + 1.0));
        let normal = unit(average).unwrap_or(first_normal);
        if active {
            if dot(normal, wish_direction) < -p.facing_cosine {
                record.facing_frame = body.frame;
            }
        } else if p.prevent_repeat && squared(p.previous_normal) >= TINY {
            let current = unit([normal[0], 0.0, normal[2]]);
            let previous = unit([p.previous_normal[0], 0.0, p.previous_normal[2]]);
            if current
                .zip(previous)
                .is_some_and(|(a, b)| dot(a, b).acos() < p.repeat_angle)
                && squared(sub(body.feet, p.previous_point)) < p.repeat_distance_squared
            {
                self.release(record, body.frame);
                return Ok(false);
            }
        }
        let threshold = if holding && active {
            profile.hold_cosine
        } else {
            profile.start_cosine
        };
        if dot(scale(facing, -1.0), normal) <= threshold {
            self.release(record, body.frame);
            return Ok(false);
        }
        // B5B3D0 validates the average normal with a sphere, not a padded ray.
        if cast(
            world,
            origin,
            sub(origin, scale(normal, near + near)),
            radius,
            body.category,
            true,
        )?
        .is_none()
        {
            self.release(record, body.frame);
            return Ok(false);
        }
        if !active && !profile.allow_initial_opposed {
            let horizontal = [body.velocity[0], 0.0, body.velocity[2]];
            if squared(horizontal) < TINY {
                return Ok(false);
            }
            if dot(
                cross(horizontal, scale(normal, -1.0)),
                cross(facing, scale(normal, -1.0)),
            ) < 0.0
            {
                self.release(record, body.frame);
                return Ok(false);
            }
        }
        if !active {
            self.phase(record, 2, body.frame);
        }
        record.identifier = profile.identifier;
        record.normal = unit(normal).unwrap_or(record.normal);
        // B5D10B -> 674460: hardware rsqrt + Newton, not sqrtss.
        let distance = if nearest_squared > TINY {
            nearest_squared * inverse_root(nearest_squared)
        } else {
            0.0
        };
        self.gap = (distance - radius).max(0.0);
        // B5B3D0 -> B4A250 stores this average in the contact scratch;
        // B49FA0 uses it as the friction plane, before the second
        // normalization used by the prediction record above.
        self.hit = Some(SceneCastHit { normal, ..hit });
        Ok(true)
    }

    fn update_side(&mut self, record: &mut WallClimbRecord, velocity: Vec3, wish: Vec3) {
        if !self.active(record) {
            return;
        }
        let moving = squared(velocity) >= 4.0;
        let direction = if moving {
            unit(velocity).unwrap_or(wish)
        } else {
            wish
        };
        let Some(inward) = unit(scale(record.normal, -1.0)) else {
            return;
        };
        if squared(direction) < TINY {
            return;
        }
        let side = if cross(inward, direction)[1] > 0.0 {
            2
        } else {
            1
        };
        if record.side == 0 || (!moving && record.phase <= 3 && dot(direction, inward) < 0.939_7) {
            record.side = side;
        }
    }

    /// B60B80/B608E0/B5FF70: `None` yields to the next behaviour's slot11.
    /// The caller supplies native landing before phases3/4 and ordinary
    /// mover friction/caps afterwards, as required by those phases.
    pub fn velocity(&mut self, record: &mut WallClimbRecord, body: Frame) -> Option<Vec3> {
        if record.phase == 6 {
            if !body.airborne {
                self.release(record, body.frame);
            }
            return None;
        }
        if self.hit.is_none() || !self.active(record) {
            return None;
        }
        let p = self.params.profile;
        let mut elapsed = seconds(body.frame, record.phase_frame);
        if record.phase >= 4 && elapsed <= p.gravity_after && elapsed >= p.slowdown_after {
            let mut share =
                (length(body.velocity) / body.settings.run_forward as f32).clamp(0.0, 1.0);
            if p.require_input && body.input.magnitude_squared() < LIMIT {
                share = 0.0;
            }
            // B5FF70 truncates the phase-start adjustment in frame units.
            let ticks =
                ((((1.0 - share) * p.slowdown_inverse) * body.dt) / 16_000.0 * 1_000_000.0) as u32;
            // B60204 compares the unsigned adjustment to the phase frame,
            // clearing it to zero instead of wrapping on underflow.
            record.phase_frame = record.phase_frame.saturating_sub(ticks);
            elapsed = seconds(body.frame, record.phase_frame);
        }
        let mut velocity = body.velocity;
        match record.phase {
            2 => {
                velocity = add(
                    velocity,
                    scale(scale(scale(record.normal, -self.gap), 35.0), body.dt),
                );
                velocity[1] = velocity[1].max(p.minimum_up);
                if elapsed >= p.startup || velocity[1] < 0.0 {
                    self.phase(record, 3, body.frame);
                }
            }
            3..=5 => {
                if record.phase >= 4 && elapsed >= p.seconds {
                    record.normal = [0.0, 1.0, 0.0];
                    record.identifier = 0;
                    self.phase(record, 6, body.frame);
                    return None;
                }
                if !body.airborne && elapsed <= p.gravity_after {
                    // B5AA00 -> B49FA0 builds a2+48 by removing the
                    // wall-normal velocity, not the world's vertical part.
                    // B423E0 then applies grounded B43090 friction to that
                    // tangent, preserving momentum toward/away from the wall.
                    let normal = self.hit.expect("an active wall has contact scratch").normal;
                    let tangent = sub(velocity, scale(normal, dot(body.velocity, normal)));
                    let speed = length(tangent);
                    let base =
                        body.settings.decel_ground_base as f32 * body.settings.run_forward as f32;
                    let excess = (speed - body.settings.decel_ground_base_speed as f32).max(0.0)
                        * body.settings.decel_ground_per_speed as f32
                        * body.base_forward;
                    let slow = speed.min((excess + base) * body.dt);
                    if squared(tangent) >= TINY {
                        let direction = unit(scale(tangent, -1.0)).unwrap_or([0.0; 3]);
                        velocity = add(velocity, scale(direction, slow));
                    }
                }
                let amount = if record.phase == 3 {
                    crate::contact::math::maxps(
                        crate::contact::math::minps(elapsed / p.ramp, 1.0),
                        0.2,
                    )
                } else {
                    1.0
                };
                let basis = unit(sub(
                    p.direction,
                    scale(record.normal, dot(record.normal, p.direction)),
                ))
                .unwrap_or([0.0; 3]);
                let forward = body.settings.run_forward as f32;
                let wish_vector = scale(basis, forward * amount);
                let wish = length(wish_vector);
                let wish_direction = unit(wish_vector).unwrap_or([0.0; 3]);
                let along = dot(velocity, wish_direction);
                let delta = (wish - along)
                    .max(0.0)
                    .min((body.settings.accel_ground as f32 * forward) * body.dt);
                let added = scale(wish_direction, delta);
                velocity = add(
                    velocity,
                    [
                        added[0] * p.acceleration[0],
                        added[1] * p.acceleration[1],
                        added[2] * p.acceleration[0],
                    ],
                );
                if elapsed > p.gravity_after && record.phase >= 4 {
                    let share = (elapsed - p.gravity_after) / (p.seconds - p.gravity_after);
                    velocity[1] +=
                        ((body.dt * -(10.0 * body.settings.gravity_scale as f32)) * share) * share;
                }
                velocity = add(
                    velocity,
                    scale(scale(scale(record.normal, -self.gap), 35.0), body.dt),
                );
                if record.phase == 3 {
                    velocity[1] = velocity[1].max(p.minimum_up);
                    if elapsed >= p.ramp {
                        self.phase(record, 4, body.frame);
                    }
                }
            }
            _ => return None,
        }
        Some(velocity)
    }
}

pub(super) fn seconds(frame: u32, start: u32) -> f32 {
    frame.wrapping_sub(start) as i32 as f32 / 62.5
}
pub(super) fn dot(a: Vec3, b: Vec3) -> f32 {
    (a[1] * b[1] + a[0] * b[0]) + a[2] * b[2]
}
pub(super) fn squared(v: Vec3) -> f32 {
    dot(v, v)
}
pub(super) fn inverse_root(squared: f32) -> f32 {
    let r = reciprocal_sqrt_estimate(squared);
    (3.0 - (r * r) * squared) * (r * 0.5)
}
pub(super) fn unit(v: Vec3) -> Option<Vec3> {
    let squared = squared(v);
    if squared < TINY {
        return None;
    }
    let inverse = inverse_root(squared);
    (inverse * squared > 0.0).then(|| scale(v, inverse))
}

/// C39EE0's authored vector normalization; a zero direction stays zero.
pub fn normalize_direction(vector: Vec3) -> Vec3 {
    unit(vector).unwrap_or([0.0; 3])
}
pub(super) fn length(v: Vec3) -> f32 {
    let squared = squared(v);
    if squared > TINY {
        // 4F3520 uses the correctly rounded reciprocal sqrt, unlike the
        // RSQRTPS estimate used by vector normalization and 674460.
        let inverse = 1.0 / squared.sqrt();
        squared * ((3.0 - squared * (inverse * inverse)) * (inverse * 0.5))
    } else {
        0.0
    }
}
pub(super) fn forward(yaw: i32) -> Vec3 {
    let angle = yaw as i16 as f32 * 0.000_095_873_8;
    [
        f64::from(angle).sin() as f32,
        0.0,
        f64::from(angle).cos() as f32,
    ]
}
pub(super) fn yaw_rotate(v: Vec3, angle: f32) -> Vec3 {
    let sine = f64::from(angle).sin() as f32;
    let cosine = f64::from(angle).cos() as f32;
    [
        v[0] * cosine + v[2] * sine,
        v[1],
        v[2] * cosine - v[0] * sine,
    ]
}
pub(super) fn cast(
    world: &ContactWorld,
    start: Vec3,
    end: Vec3,
    radius: f32,
    category: u16,
    hit_initial_overlap: bool,
) -> Result<Option<SceneCastHit>, PointSetSize> {
    // B575C0/B57730 both use scene flags0x1081. That header word is
    // independent of this geometry mask (fixed24 for ledge; owner mask
    // from ADAA70 for wall acquisition).
    world.scene_cast(SceneCast {
        start,
        end,
        radius,
        filter: SceneFilter {
            mask: category,
            bodies: 0x1081,
            group: 0,
            skip_mask: false,
        },
        hit_initial_overlap,
    })
}

#[cfg(test)]
#[path = "wall_climb_tests.rs"]
mod tests;
