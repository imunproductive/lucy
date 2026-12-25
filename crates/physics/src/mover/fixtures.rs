//! What the tests of dependent crates need of a mover's inside, for the
//! tests that need a match's scene: a state the client predicted, the
//! replay of the Python corpus beside its two references, and Tracer's Blink
//! from the native solver's inputs.

use std::{collections::BTreeMap, sync::Arc};

use lucy_wire::{
    commands::{CROUCH, Command, JUMP},
    entity::Movement,
};

use super::{
    Mover,
    blink::{self, Blink},
    ground::ProbePose,
    kinematics::{self, Ground, MotionInput, VelocityStep},
    modifiers::{
        BOTH_TEAMS, CAP_TINY, KNOCKBACK_SCALE, Modifier, ModifierKey, Operation, TAKE_OFF, narrow,
    },
    posture::{self, PostureStep},
    settings::MoverSettings,
};
use crate::{
    ai_cells::AiCells,
    collision::index::TriangleIndex,
    contact::{
        body::CharacterBody,
        cache::CapsulePose,
        math::{TINY, Vec3, add, dot, normalize, scale, sub},
        world::ContactWorld,
    },
};

/// What the client's Blink solver (B61930) took in one call: the capsule's
/// centre, the feet, the view's forward, the throttle and the movement
/// flags.
#[derive(Clone, Copy)]
pub struct BlinkInput {
    pub origin: Vec3,
    pub feet: Vec3,
    pub forward: Vec3,
    pub throttle: Vec3,
    pub flags: u32,
}

/// The feet at the end of Tracer's Blink (`0024`'s nine authored numbers)
/// from `input`, as the client's solver returns them.
pub fn tracer_blink(world: &Arc<ContactWorld>, cells: &AiCells, input: BlinkInput) -> Vec3 {
    let body = CharacterBody::new(
        Arc::clone(world),
        CapsulePose {
            position: input.origin,
            radius: 0.5,
            top: 1.0,
        },
        0x08,
    );
    let config = Blink {
        values: [7.5, 0.7, 0.1, 1.0, 1.5, 1.0, 1.0, 1.0, 1.0],
        target: None,
        heading: None,
    };
    let frame = blink::Frame {
        feet: input.feet,
        flags: input.flags,
        query_category: 8,
        forward: input.forward,
        throttle: input.throttle,
        stand_height: 2.0,
        circle_radius: 0.45,
        circle_rays: 8,
        slope_degrees: 45.0,
    };
    blink::solve(&body, Some(cells), config, frame).unwrap()
}

/// The flags of a body at rest whose pitch was held (`0x200000`) and which
/// has jumped before (`0x400`).
const PREDICTED: u32 = 0x20_0400;

impl Mover {
    /// This new body in a state the live client predicted: on the ground,
    /// its spring at rest as that of `rested`, a body that stood still for a
    /// tick (`client_mover` in `tests/test_game_mover.py`).
    pub fn predicted(
        mut self,
        rested: Self,
        velocity: [f64; 3],
        pitch: i32,
        throttles: [i8; 2],
        frame: u32,
    ) -> Self {
        self.posture = rested.posture;
        self.posture.flags = PREDICTED;
        let [x, y, z] = self.pose.position;
        let lift = f64::from(self.lift());
        self.body.teleport([x as f32, (y + lift) as f32, z as f32]);
        self.pose.velocity = velocity;
        self.pose.pitch = pitch;
        self.pose.throttles = throttles;
        self.pose.input_throttles = throttles;
        self.last_input = Some(frame);
        self
    }

    /// This falling body corrected to a record of one that fell a tick
    /// less: its feet and velocity, and the fall without the last tick's.
    pub fn corrected_fall(&mut self, feet: [f64; 3], velocity: [f64; 3]) {
        let lift = f64::from(self.lift());
        let [x, y, z] = feet;
        self.body.teleport([x as f32, (y + lift) as f32, z as f32]);
        self.pose.position = feet;
        self.pose.velocity = velocity;
        self.posture.fall_a_tick_less();
    }
}

// Preserve the historical scalar projection independently of B4F530.
// The full-record corpus below also replays its own historical trajectory:
// neither the historical vertical input nor any record field is borrowed
// from the production/native trajectory.
fn python_projected_fall(fall: f32, input: &posture::FallProjection) -> f32 {
    if fall.abs() <= f32::EPSILON {
        return fall;
    }
    if input.landed {
        return 0.0;
    }
    if input.airborne {
        let gravity = f64::from((-kinematics::WORLD_GRAVITY * input.gravity_scale) as f32);
        if gravity * input.vertical < 0.0 {
            return 0.0;
        }
        if input.vertical * 1.0_f64.copysign(f64::from(fall)) < f64::from(fall.abs()) {
            return input.vertical as f32;
        }
    }
    fall
}

fn native_projected_fall(fall: f32, input: &posture::FallProjection) -> f32 {
    let squared = fall * fall;
    if squared <= TINY {
        return fall;
    }
    #[cfg(target_arch = "x86_64")]
    let estimate = lucy_simd::reciprocal_sqrt_estimate(squared);
    #[cfg(not(target_arch = "x86_64"))]
    let estimate = (1.0 / f64::from(squared).sqrt()) as f32;
    let inverse = (estimate * 0.5) * (3.0 - squared * (estimate * estimate));
    let length = squared * inverse;
    if length.abs() <= f32::EPSILON {
        return fall;
    }
    if input.landed {
        return 0.0;
    }
    if input.airborne {
        let vertical = input.vertical as f32;
        let gravity = (-kinematics::WORLD_GRAVITY * input.gravity_scale) as f32;
        if gravity * vertical < 0.0 {
            return 0.0;
        }
        let unit = fall * inverse;
        let projected = vertical * unit;
        if projected < length {
            return unit * projected;
        }
    }
    fall
}

// Test-only ordinary-mover replay for this corpus. Contact resolution,
// posture and unchanged modifiers stay shared; velocity arithmetic and
// fall projection are independent oracles. No production legacy switch.
fn reference_pose(
    mover: &mut Mover,
    rays: &TriangleIndex,
    command: Command,
    dt: f64,
    velocity_step: fn(&VelocityStep<'_>, [f64; 3]) -> [f64; 3],
    project_fall: fn(f32, &posture::FallProjection) -> f32,
) {
    assert!(mover.native.rows.is_empty() && mover.motion.is_none());
    assert!(mover.push.is_none());
    assert!(mover.once.is_empty() && mover.velocity_changes.is_empty());
    let active = mover.modifiers.at(command.frame);
    let active_vectors = mover.vector_modifiers.at(command.frame);
    let settings = active.settings(&mover.base);
    mover.speed_scale = active.speed_scale();
    mover.knockback_scale = active.intent(KNOCKBACK_SCALE, 1.0).max(0.0);
    mover.both_teams = active.intent(BOTH_TEAMS, 0.0) > CAP_TINY;
    let input = MotionInput::new(&command, &active, &active_vectors);
    let start = mover.ride_in_world(dt as f32);
    let probe = mover
        .probe
        .probe_in(
            rays,
            mover.body.query_world(),
            &settings,
            ProbePose {
                feet: mover.pose.position,
                shift: start.shift.map(f64::from),
                velocity: mover.pose.velocity,
                spring: mover.posture.spring_offset(),
                crouched: mover.posture.crouched(),
                airborne: mover.posture.ground() != Ground::Standing,
            },
            dt,
            mover.category,
        )
        .unwrap();
    let carry = mover.reparent(probe.ground.and(probe.shape), start, dt as f32);
    let anchor = mover
        .posture
        .spring_anchor(mover.pose.position[1], &mover.base);
    mover
        .posture
        .advance(
            PostureStep {
                command: &command,
                base: &mover.base,
                values: &settings,
                mods: &active,
                probe,
                dt,
                aim_held: input.aim_held,
                driven: false,
            },
            &mut mover.pose.position,
            &mut mover.pose.velocity,
            |radius, top| mover.body.try_resize(radius, top),
        )
        .unwrap();
    mover.posture.settle_spring(
        anchor,
        mover.pose.position[1],
        &mover.base,
        &settings,
        dt as f32,
    );
    let normal = probe.ground.map_or([0.0, 1.0, 0.0], |hit| hit.normal);
    let ground = mover.posture.ground();
    let before = velocity_step(
        &VelocityStep {
            base: &mover.base,
            settings: &settings,
            input,
            ground,
            crouched: mover.posture.crouched(),
            dt,
        },
        mover.pose.velocity,
    );
    let parent_velocity = mover
        .riding
        .map_or([0.0; 3], |riding| riding.carry.map(f64::from));
    let velocity = active_vectors.velocity(
        active.limit_velocity(before, settings.jump_speed),
        parent_velocity,
        &[],
    );
    if ground != Ground::Standing {
        mover.posture.apply_fall(settings.gravity_scale, dt);
    }
    if narrow(velocity[1] - before[1]) > TAKE_OFF {
        mover.posture.take_off();
    }
    let grounded = mover.posture.ground() == Ground::Standing;
    let vertical = mover
        .move_body(rays, velocity, normal, grounded, dt, carry)
        .unwrap();
    let accumulated = mover.posture.fall;
    mover
        .posture
        .finish_fall(settings.gravity_scale, vertical, posture::project_fall);
    let projection = mover.posture.fall_projection.as_ref().unwrap();
    assert_eq!(projection.vertical, vertical);
    assert_eq!(projection.accumulated.to_bits(), accumulated.to_bits());
    mover.posture.fall = project_fall(accumulated, projection);

    if input.throttles != [0; 2] {
        mover.last_input = Some(command.frame);
        mover.pose.input_throttles = input.throttles;
    }
    mover.pose.frame = Some(command.frame);
    mover.pose.input_frame = match mover.last_input {
        Some(frame) if frame == command.frame => None,
        frame => Some(frame.unwrap_or(super::NO_INPUT)),
    };
    mover.pose.throttles = input.throttles;
    mover.pose.yaw = input.yaw;
    mover.pose.pitch = i32::from(input.pitch);
    mover.pose.flags = mover.posture.flags;
    mover.pose.air_ticks = mover.posture.air_ticks;
    mover.pose.crouch_frame = mover.posture.crouch_end;
    mover.pose.gravity = settings.gravity_scale;
    mover.pose.spring = mover.posture.spring_steps().map(i32::from);
    mover.pose.spring_speed = f64::from(mover.posture.spring_speed());
    mover.pose.fall = mover.posture.fall;
}

/// The corpus's sole non-fall wire difference: 040000000000200B,
/// F19604 velocity.X. Reconstruct its recorded search direction through
/// CD9967's native witness normal, triangle normalization, three-normal
/// manifold sum, single-plane clip and grounded speed preservation.
/// The hardware estimate is evaluated on this CPU, not a captured CPU's.
fn native_gjk_corpus_velocity_x() -> f64 {
    let vector = [1048855296, 1057356584, 3200942592].map(f32::from_bits);
    let squared = dot(vector, vector);
    let estimate = lucy_simd::reciprocal_sqrt_estimate(squared);
    let half = (squared * 0.5) * (estimate * estimate);
    let inverse = (0.5 - half) * estimate + estimate;
    let triangle = normalize(scale(vector, inverse));
    let plane = normalize(add(add(triangle, triangle), triangle));
    let velocity = [3238031734, 2147483648, 1072921761].map(f32::from_bits);
    let projected = sub(velocity, scale(plane, dot(plane, velocity)));
    let [x, y, z] = projected.map(f64::from);
    let factor = (((x * x + y * y) + z * z) / (x * x + z * z)).sqrt();
    (x * factor * 1024.0).round() / 1024.0
}

/// The Python corpus's 236 poses of its `number`-th body: the mover beside
/// the native and the Python reference, each on its own trajectory. `each`
/// gets the frame and the pose Python recorded there.
pub fn replay_python_corpus(
    number: usize,
    body: u64,
    settings: MoverSettings,
    world: &Arc<ContactWorld>,
    rays: &TriangleIndex,
    mut each: impl FnMut(u32, &Movement),
) {
    let sprint = BTreeMap::from([(
        ModifierKey {
            instance: 1,
            state: 1,
            slot: 0,
        },
        Modifier {
            index: 0,
            operation: Operation::Multiply,
            value: 1.5,
            priority: 0.0,
        },
    )]);
    let released = BTreeMap::new();
    let spawn = if number % 3 == 2 {
        [45.5, 2.5, 34.75]
    } else {
        [54.56507, 1.0, 42.14788]
    };
    let category = [0x08, 0x10, 0x18][number % 3];
    let new_mover = || Mover::new(settings, Arc::clone(world), spawn, -31010, category).unwrap();
    let mut mover = new_mover();
    let mut python_mover = new_mover();
    let mut native_mover = new_mover();
    let first = 4000 + number as u32 * 500;
    let mut native_fall = 0.0_f32;
    let mut visited = 0;
    for n in 0..304 {
        if (20..24).contains(&n) || (80..118).contains(&n) || (210..278).contains(&n) {
            continue;
        }
        let jump = (24..29).contains(&n) || (138..153).contains(&n);
        let crouch = (45..75).contains(&n) || (121..136).contains(&n);
        let command = Command {
            frame: first + n,
            forward: [127, -127, 58, 0][(n as usize / 16) % 4],
            right: [0, 0, -127, 111][(n as usize / 20) % 4],
            yaw: (n as i32 / 12) * 4096 - 31010,
            pitch: (n as i32 % 28) * 2500 - 32000,
            buttons: (u32::from(jump) * JUMP) | (u32::from(crouch) * CROUCH),
            ..Command::default()
        };
        mover
            .step(rays, command, 0.016, |mover, pose| {
                visited += 1;
                let input = mover.posture.fall_projection.as_ref().unwrap();
                assert_eq!(input.gravity_scale, mover.base.gravity_scale);
                if let Some(added) = input.added {
                    assert_eq!(
                        added.to_bits(),
                        ((-kinematics::WORLD_GRAVITY * input.gravity_scale) as f32 * 0.016_f32)
                            .to_bits()
                    );
                    native_fall += added;
                }
                assert_eq!(
                    input.accumulated.to_bits(),
                    native_fall.to_bits(),
                    "native accumulator {body:016X} frame {}",
                    pose.frame
                );
                native_fall = native_projected_fall(native_fall, input);
                assert_eq!(
                    mover.pose().fall.to_bits(),
                    native_fall.to_bits(),
                    "native projection {body:016X} frame {}",
                    pose.frame
                );
                reference_pose(
                    &mut native_mover,
                    rays,
                    pose,
                    0.016,
                    kinematics::reference::native,
                    native_projected_fall,
                );
                assert_eq!(
                    mover.pose(),
                    native_mover.pose(),
                    "native full pose {body:016X} frame {}",
                    pose.frame,
                );
                // A separate body, posture, velocity, contacts and
                // fall accumulator preserve the historical trajectory,
                // even when float32 integration crosses a grid cell.
                reference_pose(
                    &mut python_mover,
                    rays,
                    pose,
                    0.016,
                    kinematics::reference::python,
                    python_projected_fall,
                );
                let mut python_reference = python_mover.pose();
                // Native distance-GJK RSQRTPS at 0x7FF789CD9967
                // changes only this field of this record. Check its
                // native kernel and wire rounding on this CPU, then
                // retain the Python field for the original full SHA.
                if body == 0x0400_0000_0000_200b && pose.frame == 19604 {
                    assert_eq!(
                        python_reference.velocity[0],
                        native_gjk_corpus_velocity_x(),
                        "native distance-GJK witness velocity"
                    );
                    python_reference.velocity[0] = -7.200_195_312_5;
                }
                each(pose.frame, &python_reference);
                let active = if (12..35).contains(&((pose.frame - first) % 72)) {
                    &sprint
                } else {
                    &released
                };
                mover.track_modifiers(pose.frame, active);
                native_mover.track_modifiers(pose.frame, active);
                python_mover.track_modifiers(pose.frame, active);
            })
            .unwrap();
    }
    assert_eq!(visited, 236);
}
