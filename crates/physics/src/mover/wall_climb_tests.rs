use super::*;
use crate::{
    collision::index::{SceneTriangle, TriangleIndex},
    contact::{
        round::{Capsule, RoundShape},
        world::{StaticGeometry, StaticShape},
    },
    mover::{Behaviour, BehaviourRequest, MoveKey, Mover},
};
use lucy_wire::{commands::Command, entity::WALL_CLIMB};
use std::sync::Arc;

const KEY: MoveKey = MoveKey {
    instance: 1,
    raw_state: 3,
    node_rid: 9,
    activation: 1,
};

fn params() -> WallClimb {
    WallClimb {
        wall_cosine: f64::from(45.0 * RADIANS).cos() as f32,
        reach: 0.8,
        outer_reach: 0.8,
        minimum_speed: 1.0,
        facing_cosine: f64::from(90.0 * RADIANS).cos() as f32,
        from_ground: true,
        profile: Profile {
            identifier: 0x4ea,
            direction: normalize_direction([0.0, 1.0, 0.0]),
            acceleration: [0.0, 1.0],
            half_angle: 30.0 * RADIANS,
            start_cosine: f64::from(30.0 * RADIANS).cos() as f32,
            hold_cosine: f64::from(30.0 * RADIANS).cos() as f32,
            minimum_up: 4.5,
            slowdown_inverse: 5.0,
            seconds: 1.0,
            gravity_after: 1.5,
            slowdown_after: 0.5,
            require_input: true,
            allow_initial_opposed: true,
            ..Profile::default()
        },
        ..WallClimb::default()
    }
}

fn wall() -> ContactWorld {
    wall_with_mask(0x18)
}

fn wall_with_mask(mask: u16) -> ContactWorld {
    ContactWorld::new(vec![
        StaticShape::new(
            StaticGeometry::Round {
                shape: RoundShape::Capsule(Capsule {
                    a: [0.0, -10.0, 1.2],
                    b: [0.0, 10.0, 1.2],
                    radius: 0.5,
                }),
                mask,
            },
            None,
            0,
        )
        .unwrap(),
    ])
    .unwrap()
}

fn frame(number: u32) -> Frame {
    let command = Command {
        frame: number,
        forward: 127,
        ..Command::default()
    };
    Frame {
        feet: [0.0; 3],
        velocity: [0.0; 3],
        input: MotionInput::from(&command),
        raw_throttles: [0, 127],
        category: 0x18,
        airborne: false,
        radius: 0.5,
        midpoint: 0.5,
        settings: MoverSettings {
            run_forward: 6.0,
            accel_ground: 100.0,
            ..MoverSettings::default()
        },
        base_forward: 6.0,
        frame: number,
        dt: 0.016,
    }
}

#[test]
fn wall_contact_requires_native_input_ground_and_facing_gates() {
    // B5B3D0 passes ADAA70's owner mask, not the scene flags0x1081.
    // Missing component25 leaves0; team bits select8/16, others select24.
    for (category, wall_mask, admitted) in [
        (0x08, 0x08, true),
        (0x10, 0x10, true),
        (0x18, 0x08, true),
        (0x18, 0x10, true),
        (0x08, 0x10, false),
        (0x10, 0x08, false),
        (0, 0x18, false),
        (0x08, 0x1081, false),
    ] {
        let world = wall_with_mask(wall_mask);
        let mut body = frame(1);
        body.category = category;
        let mut run = Run::start(params());
        let mut record = WallClimbRecord {
            phase: 1,
            ..Default::default()
        };
        assert_eq!(
            run.acquire(&mut record, &world, body).unwrap(),
            admitted,
            "owner mask{category:#x}, wall mask{wall_mask:#x}"
        );
        assert_eq!(record.phase, if admitted { 2 } else { 1 });
    }

    let world = wall();
    let mut body = frame(10);
    let mut run = Run::start(params());
    let mut record = WallClimbRecord {
        phase: 1,
        phase_frame: 10,
        start_frame: 10,
        ..Default::default()
    };
    body.raw_throttles = [0; 2];
    assert!(!run.acquire(&mut record, &world, body).unwrap());
    assert_eq!(record.phase, 1);
    body = frame(11);
    run.params.from_ground = false;
    assert!(!run.acquire(&mut record, &world, body).unwrap());
    body.airborne = true;
    body.input.yaw = 32768;
    assert!(!run.acquire(&mut record, &world, body).unwrap());
    body.input.yaw = 0;
    assert!(run.acquire(&mut record, &world, body).unwrap());
    assert_eq!((record.phase, record.identifier), (2, 0x4ea));
    assert!(record.normal[2] < -0.99);
    assert_eq!(record.normal[1], 0.0);
}

#[test]
fn native_startup_ramp_and_exhaustion_keep_their_phase_frames() {
    let world = wall();
    let mut body = frame(100);
    let mut run = Run::start(params());
    let mut record = WallClimbRecord {
        phase: 1,
        phase_frame: 100,
        start_frame: 100,
        ..Default::default()
    };
    assert!(run.acquire(&mut record, &world, body).unwrap());
    let initial = run.velocity(&mut record, body).unwrap();
    assert_eq!(initial[1], 4.5);
    assert_eq!((record.phase, record.phase_frame), (3, 100));
    body.frame = 101;
    body.velocity = initial;
    let ramp = run.velocity(&mut record, body).unwrap();
    assert!((ramp[1] - 6.0).abs() < 0.000_01);
    assert_eq!((record.phase, record.phase_frame), (4, 101));
    // B5FF70 expires >=seconds, not after a rounded-up number of frames.
    body.frame = 164;
    body.velocity = [0.0, 6.0, 0.0];
    assert_eq!(run.velocity(&mut record, body), None);
    assert_eq!(
        (record.phase, record.phase_frame, record.identifier),
        (6, 164, 0)
    );
    // B5B3D0 refuses phase6 before querying contact. B60DB0 cannot
    // release it while any native air bit is present, even after an
    // upward extra jump or several seconds beside the same wall.
    body.airborne = true;
    body.velocity = [0.0, 9.0, 0.0];
    for number in [165, 166, 290] {
        body.frame = number;
        assert!(!run.acquire(&mut record, &world, body).unwrap());
        assert_eq!(run.velocity(&mut record, body), None);
        assert_eq!(
            (
                record.phase,
                record.phase_frame,
                record.start_frame,
                record.identifier
            ),
            (6, 164, 100, 0)
        );
    }
    body.frame = 291;
    body.airborne = false;
    assert_eq!(run.velocity(&mut record, body), None);
    assert_eq!(
        (record.phase, record.phase_frame, record.start_frame),
        (1, 291, 100)
    ); // B60DB0: only a grounded exhausted state rearms.
}

#[test]
fn grounded_wall_friction_preserves_normal_momentum_and_airborne_skips_it() {
    let world = wall();
    let mut body = frame(100);
    let mut run = Run::start(params());
    let mut record = WallClimbRecord {
        phase: 1,
        ..Default::default()
    };
    assert!(run.acquire(&mut record, &world, body).unwrap());
    // Isolate the native wall-plane operations from the fan's normal rounding.
    run.hit.as_mut().unwrap().normal = [0.0, 0.0, -1.0];
    record.normal = [0.0, 0.0, -1.0];
    record.phase = 4;
    record.phase_frame = 100;
    run.gap = 0.0;
    run.params.profile.acceleration = [0.0; 2];
    body.frame = 101;
    body.velocity = [0.0, 6.0, 2.0];
    body.settings.decel_ground_base = 100.0;
    body.settings.decel_ground_per_speed = 0.0;
    // B49FA0: [0,6,2] - dot([0,6,2],[0,0,-1])*[0,0,-1]
    // is [0,6,0]. B43090 damps that tangent, not the normal 2m/s.
    let velocity = run.velocity(&mut record, body).unwrap();
    assert_eq!([velocity[0], velocity[2]], [0.0, 2.0]);
    assert!(velocity[1] < body.velocity[1]);
    record.phase = 5;
    body.airborne = true;
    // B423E0 returns immediately for flags&0x80000C.
    assert_eq!(run.velocity(&mut record, body), Some(body.velocity));
}

#[test]
fn held_wall_moves_use_native_grounded_phase_and_drop_the_record_on_end() {
    let world = Arc::new(wall());
    let rays = TriangleIndex::new(vec![]).unwrap();
    let mut mover = Mover::new(frame(1).settings, world, [0.0; 3], 0, 0x18).unwrap();
    let behaviour = Behaviour::WallClimb(params());
    for number in 1..=3 {
        let command = Command {
            frame: number,
            forward: 127,
            ..Command::default()
        };
        mover
            .step_pose_to(&rays, command, 0.016, Some((KEY, &behaviour)))
            .unwrap();
        let record = mover.pose();
        assert_eq!(record.flags & WALL_CLIMB, WALL_CLIMB);
        assert_eq!(
            record.wall_climb.unwrap().phase,
            if number == 1 { 3 } else { 4 }
        );
        assert!(record.position[1] > 0.0);
        if number > 1 {
            assert_eq!(record.flags & super::super::posture::IN_AIR, 0);
            assert_eq!(record.air_ticks, 0);
        }
    }
    mover
        .step_pose_requests(
            &rays,
            Command {
                frame: 4,
                ..Command::default()
            },
            0.016,
            [BehaviourRequest {
                key: KEY,
                priority: 0.0,
                start_frame: None,
                end_frame: Some(4),
                params: &behaviour,
            }]
            .into_iter(),
        )
        .unwrap();
    assert_eq!(mover.pose().flags & WALL_CLIMB, 0);
    assert_eq!(mover.pose().wall_climb, None);
    assert_ne!(mover.pose().flags & super::super::posture::IN_AIR, 0);

    // B60DB0 -> B5FDB0 calls AD0370 even for phase6. The ground
    // transition happens first, but release puts FELL back for this
    // pose; only the following ground transition leaves it grounded.
    let floor = TriangleIndex::new([SceneTriangle {
        vertices: [[-10.0, 0.0, -10.0], [0.0, 0.0, 10.0], [10.0, 0.0, -10.0]],
        // Ground rays use the body's category, as does the fixture wall.
        mask: 0x18,
        surface: 0,
    }])
    .unwrap();
    let mut exhausted = Mover::new(frame(1).settings, Arc::new(wall()), [0.0; 3], 0, 0x18).unwrap();
    exhausted
        .step_pose_to(
            &floor,
            Command {
                frame: 1,
                ..Command::default()
            },
            0.016,
            Some((KEY, &behaviour)),
        )
        .unwrap();
    exhausted.native.wall.phase = 6;
    exhausted.posture.flags |= super::super::posture::FELL;
    exhausted.posture.air_ticks = 23;
    for number in 2..=3 {
        exhausted
            .step_pose_to(
                &floor,
                Command {
                    frame: number,
                    ..Command::default()
                },
                0.016,
                Some((KEY, &behaviour)),
            )
            .unwrap();
        let pose = exhausted.pose();
        assert_eq!(pose.flags & WALL_CLIMB, WALL_CLIMB);
        assert_eq!(
            (
                pose.wall_climb.unwrap().phase,
                pose.wall_climb.unwrap().start_frame
            ),
            (1, 1)
        );
        assert_eq!(pose.air_ticks, 0);
        assert_eq!(
            pose.flags & super::super::posture::IN_AIR,
            if number == 2 {
                super::super::posture::FELL
            } else {
                0
            }
        );
    }
}

#[test]
fn profile_vector_uses_native_float32_newton_step_and_zero_stays_zero() {
    assert_eq!(normalize_direction([0.0; 3]), [0.0; 3]);
    let r = reciprocal_sqrt_estimate(25.0);
    let inverse = (3.0 - (r * r) * 25.0) * (r * 0.5);
    assert_eq!(
        normalize_direction([3.0, 4.0, 0.0]),
        [3.0 * inverse, 4.0 * inverse, 0.0]
    );
}

#[test]
fn modifier_22_disables_installed_character_peers_for_ordinary_movement_too() {
    use crate::mover::modifiers::{Modifier, ModifierKey, Operation};
    use std::collections::BTreeMap;
    let world = Arc::new(ContactWorld::new(vec![]).unwrap());
    let rays = TriangleIndex::new(vec![]).unwrap();
    let settings = MoverSettings {
        run_forward: 6.0,
        accel_air: 100.0,
        ..Default::default()
    };
    let peer = Mover::new(settings, world.clone(), [0.0, 0.0, 0.8], 0, 0x18)
        .unwrap()
        .capsule();
    let mut positions = Vec::new();
    for disabled in [false, true] {
        let mut mover = Mover::new(settings, world.clone(), [0.0; 3], 0, 0x18).unwrap();
        mover.set_peers(&[peer]);
        if disabled {
            mover.track_modifiers(
                1,
                &BTreeMap::from([(
                    ModifierKey {
                        instance: 1,
                        state: 0,
                        slot: 0,
                    },
                    Modifier {
                        index: 22,
                        operation: Operation::Set,
                        value: 0.0,
                        priority: 0.0,
                    },
                )]),
            );
        }
        for frame in 1..=12 {
            mover
                .step_pose_to(
                    &rays,
                    Command {
                        frame,
                        forward: 127,
                        ..Default::default()
                    },
                    0.016,
                    None,
                )
                .unwrap();
        }
        positions.push(mover.pose().position[2]);
    }
    assert!(
        positions[1] > positions[0] + 0.2,
        "peer contact must consume scalar22 even without a climb state"
    );
}

#[test]
fn wall_rows_handoff_the_same_phase_and_normal_without_private_prediction() {
    let world = wall();
    let mut body = frame(100);
    let mut record = WallClimbRecord {
        phase: 1,
        phase_frame: 100,
        start_frame: 100,
        ..Default::default()
    };
    let mut first = Run::start(params());
    assert!(first.acquire(&mut record, &world, body).unwrap());
    body.velocity = first.velocity(&mut record, body).unwrap();
    assert_eq!(record.phase, 3);
    body.frame = 101;
    let mut second = Run::start(params());
    assert!(second.acquire(&mut record, &world, body).unwrap());
    assert_eq!(
        record.phase, 3,
        "a different row must not restart the common climb"
    );
    second.velocity(&mut record, body).unwrap();
    assert_eq!(
        (record.phase, record.phase_frame, record.start_frame),
        (4, 101, 100)
    );
    assert!(first.active(&record));
}

#[test]
fn phase_start_adjustment_saturates_before_zero_like_native_b60204() {
    let world = wall();
    let mut body = frame(1);
    let mut record = WallClimbRecord {
        phase: 1,
        phase_frame: 1,
        start_frame: 1,
        ..Default::default()
    };
    let mut run = Run::start(params());
    assert!(run.acquire(&mut record, &world, body).unwrap());
    record.phase = 4;
    body.frame = 40;
    body.velocity = [0.0, 6.0, 0.0];
    // Native throttle modifiers can remove wish input without removing the
    // raw command's input used by the contact eligibility gate.
    body.input = MotionInput::from(&Command::default());
    assert!(run.acquire(&mut record, &world, body).unwrap());
    run.velocity(&mut record, body).unwrap();
    assert_eq!(record.phase_frame, 0);
    assert_eq!(record.phase, 4);
}
