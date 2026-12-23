//! Game-install fixtures of Reinhardt's live pose on the derived pose pack,
//! against the 104319 client (`LiveHeroPoseIntegration.md`).

use std::sync::Arc;

use lucy_script::vm::{AnimationEvent, AnimationRequest};

use super::{
    biped,
    body::{BodyPose, NATIVE_SWITCHES, PACK, PoseCatalog, PoseTick},
    eval::{Evaluator, Inputs, RenderRules},
    terrain,
};

const REINHARDT_BODY: u64 = 0x0400_0000_0000_0024;
/// Graph `0095` st26's StateAnim: shield up (`0C8:01B6`, program 383).
const SHIELD_UP: u64 = 0x0C80_0000_0000_01B6;
const SHIELD_PRIORITY: u64 = 0x0C40_0000_0000_008F;

fn reinhardt() -> BodyPose {
    let data = lucy_testkit::runtime_dir().join("data");
    let catalog = Arc::new(PoseCatalog::load(data.join(PACK)).unwrap());
    let pose = catalog.body(REINHARDT_BODY).unwrap();
    let rest = crate::hitboxes::HitboxCatalog::load(data.join("game_hitboxes_174.json"))
        .unwrap()
        .model_frames(REINHARDT_BODY)
        .unwrap();
    BodyPose::new(catalog, pose, &rest, 4, NATIVE_SWITCHES).unwrap()
}

/// Standing still at the origin facing +Z, as the Range spawn stands.
pub(crate) fn standing(frame: u32) -> (biped::MovementInput, terrain::MovementInput) {
    let rotation = [0.0, 0.0, 0.0, 1.0];
    let zero = [0.0; 4];
    (
        biped::MovementInput {
            frame,
            flags: 0,
            time_scale: 1.0,
            encoded_pitch: 0,
            movement_rotation: rotation,
            resolved_rotation: rotation,
            animation_velocity: zero,
            world_velocity: zero,
            position: zero,
            input: [0, 0],
            secondary_input: [0, 0],
            last_input_frame: frame,
            parent_identity: 0,
            platform_transform: None,
            field_208: 0,
            vertical_velocity: 0.0,
            gravity_scale: 1.0,
            surface_type: 0,
        },
        terrain::MovementInput {
            quaternion: rotation,
            position: zero,
            velocity: zero,
            flags: 0,
            time_scale: 1.0,
            parent: 0,
            stored_vertical_velocity: 0.0,
            gravity_scale: 1.0,
            surface_type: 0,
        },
    )
}

fn tick(pose: &mut BodyPose, frame: u32, events: &[AnimationEvent]) {
    let (movement, terrain) = standing(frame);
    pose.tick(PoseTick {
        frame,
        movement,
        terrain,
        scene: None,
        events,
        categories: [0; 3],
    });
}

/// The raise as graph `0095` st26 authors it: 0.2 s, priority `0C4:008F`.
fn raise(at_ms: u64) -> AnimationEvent {
    AnimationEvent::Play {
        instance: 4,
        state: 26,
        at_ms,
        request: AnimationRequest {
            alias: SHIELD_UP,
            category: 0,
            priority: SHIELD_PRIORITY,
            slot: 0,
            speed: 1.0,
            start: 0.0,
            end: 0.0,
            duration: 0.2,
            custom: [0.0; 3],
            no_timer: false,
            start_normalized: false,
            end_normalized: false,
            flag_6eccc859: false,
            stop: false,
            play_mode: 0,
            holds: false,
        },
    }
}

/// The client's own request bank 50 ms into the raise (bank1.json): one
/// request on channel 1 with flags 0x1016 (remove-at-end, timed, 0x10 from
/// the alias metadata, 0x1000), rate 5 (1 / 0.2 s); 300 ms in the channel is
/// empty again. The rows that run the gameplay programs carry it as key 32.
#[test]
#[ignore = "requires the derived 104319 pose pack"]
fn the_shield_raise_runs_on_channel_one_for_its_0_2_seconds() {
    let mut pose = reinhardt();
    tick(&mut pose, 1, &[raise(0)]);
    let rows = pose.request_rows();
    assert_eq!(rows.channels[1].alias, SHIELD_UP);
    assert_eq!(rows.flags, 0x1016);
    for frame in 2..=12 {
        tick(&mut pose, frame, &[]);
    }
    assert_eq!(pose.request_rows().flags, 0x1016);
    tick(&mut pose, 13, &[]);
    assert_eq!(pose.request_rows().flags, 0);
}

/// The client draws the shield up for the whole hold although its bank is
/// empty after 0.2 s: the render rows keep the finished raise at its end
/// until the lower starts on the channel.
#[test]
#[ignore = "requires the derived 104319 pose pack"]
fn the_finished_raise_holds_the_shield_until_another_request() {
    let mut pose = reinhardt();
    tick(&mut pose, 1, &[raise(0)]);
    for frame in 2..=200 {
        tick(&mut pose, frame, &[]);
    }
    let held = pose.request_rows().channels[1];
    assert_eq!(held.alias, SHIELD_UP);
    // Its last phase: it left at its end.
    assert!(held.phase >= 1.0);
    tick(
        &mut pose,
        201,
        &[AnimationEvent::Stop {
            instance: 4,
            state: 26,
            at_ms: 200,
        }],
    );
    assert_eq!(pose.request_rows().channels[1].alias, SHIELD_UP);
}

/// The body's store publishes the composed shield node as the attachment
/// and hardpoint source: the raise moves node 140 off the idle arm.
#[test]
#[ignore = "requires the derived 104319 pose pack"]
fn the_raise_moves_node_140_in_the_one_shared_store() {
    let mut pose = reinhardt();
    tick(&mut pose, 1, &[]);
    let idle = Arc::clone(pose.frames());
    tick(&mut pose, 2, &[raise(16)]);
    let raised = Arc::clone(pose.frames());
    assert!(!Arc::ptr_eq(&idle, &raised));
    let at = |frames: &lucy_script::expr::ModelFrames| {
        frames
            .frame(
                lucy_script::expr::EntityTransform::IDENTITY,
                Some(140),
                None,
            )
            .unwrap()
    };
    assert_ne!(at(&idle).rows, at(&raised).rows);
    let composed = pose.composed()[1];
    let published = at(&raised);
    assert_eq!(
        published.translation,
        [
            f64::from(composed.translation[0]),
            f64::from(composed.translation[1]),
            f64::from(composed.translation[2]),
        ]
    );
}

/// Parameter cells the server published for Reinhardt holding his shield
/// (release Range run, 2026-12-05, `accept3`/`accept4` play logs), by the
/// compiled declarations: key 182 (cell 2) is the leg-turn residual; key 71
/// (cell 6) is 0 in the air.
const HOLD_LEVEL: [u64; 33] = cells(3176906752, 1116269969, 1116269969, 180143985094819849, 0, 0);
/// After a 60° left turn: key 182 = 0.2797 (50°, outside ±0.25).
const HOLD_TURNED: [u64; 33] = cells(1049572352, 1116601319, 1116601319, 180143985094819849, 0, 0);
/// Mid-jump: key 182 = -0.115, key 71 = 0, air category.
const HOLD_AIR: [u64; 33] = cells(
    3186323066,
    1116930572,
    0,
    180143985094819846,
    1053297871,
    1050924810,
);

const fn cells(
    key182: u64,
    key11: u64,
    key71: u64,
    key24: u64,
    key43: u64,
    key163: u64,
) -> [u64; 33] {
    let mut cells = [0; 33];
    cells[2] = key182;
    cells[3] = key11;
    cells[5] = 1065353216;
    cells[6] = key71;
    cells[7] = key24;
    cells[10] = SHIELD_UP;
    cells[14] = 2147483648;
    cells[15] = key43;
    cells[16] = 2147483648;
    cells[18] = 180143985094819944;
    cells[19] = 1065353216;
    cells[24] = 1065688760;
    cells[25] = key163;
    cells
}

fn pack() -> PoseCatalog {
    PoseCatalog::load(lucy_testkit::runtime_dir().join("data").join(PACK)).unwrap()
}

fn evaluate(
    catalog: &PoseCatalog,
    cells: &[u64; 33],
    rules: RenderRules,
) -> (Vec<super::eval::Op>, Vec<super::math::Sqt>) {
    let pose = catalog.body(REINHARDT_BODY).unwrap();
    let compiled = pose.set.compiled.as_ref().unwrap();
    let parameters: Vec<_> = cells.iter().map(|&cell| Some(cell)).collect();
    let mut evaluator = Evaluator::new(compiled.skeleton.bones.len());
    let inputs = Inputs {
        parameters: &parameters,
        catalog: &catalog.catalog,
        history: None,
    };
    let composed = evaluator
        .evaluate_with(&pose.set, &inputs, NATIVE_SWITCHES, rules)
        .unwrap()
        .to_vec();
    (evaluator.stream().ops().to_vec(), composed)
}

fn prefix_copy(ops: &[super::eval::Op]) -> bool {
    matches!(
        ops.last(),
        Some(super::eval::Op::Pop(pop)) if pop.mode == 2 && pop.first == 3
    )
}

/// Native compiled path (`E5DAD0` selected child, push default child 0,
/// pop mode 2; `B19C80` copies bones [0, 3) from the pushed child): with the
/// legs 50° behind the aim, or in the air, the shield node 140 (bone index 1)
/// comes from locomotion; aligned and grounded, from the hold request.
#[test]
#[ignore = "requires a derived 104319 pose pack"]
fn the_native_default_mask_takes_bones_0_to_2_from_locomotion_when_turned_or_airborne() {
    let catalog = pack();
    assert!(!prefix_copy(
        &evaluate(&catalog, &HOLD_LEVEL, RenderRules::NATIVE).0
    ));
    assert!(prefix_copy(
        &evaluate(&catalog, &HOLD_TURNED, RenderRules::NATIVE).0
    ));
    assert!(prefix_copy(
        &evaluate(&catalog, &HOLD_AIR, RenderRules::NATIVE).0
    ));
}

/// The render-path rule keeps the request's prefix and nothing else: the
/// emitted program is the native one, bones 0 to 2 differ, and without a
/// prefix copy the rule changes nothing.
#[test]
#[ignore = "requires a derived 104319 pose pack"]
fn the_render_rule_keeps_the_held_request_s_prefix() {
    let catalog = pack();
    let keep = RenderRules {
        keep_default_mask_prefix: true,
    };
    for cells in [&HOLD_TURNED, &HOLD_AIR] {
        let (native_ops, native) = evaluate(&catalog, cells, RenderRules::NATIVE);
        let (render_ops, render) = evaluate(&catalog, cells, keep);
        assert_eq!(native_ops, render_ops);
        assert_ne!(native[1], render[1]);
    }
    assert_eq!(
        evaluate(&catalog, &HOLD_LEVEL, RenderRules::NATIVE).1,
        evaluate(&catalog, &HOLD_LEVEL, keep).1
    );
}

const BRIGITTE_BODY: u64 = 0x0400_0000_0000_1B1B;

/// Brigitte's pose cells the server published holding her barrier (release
/// Range run, 2026-12-22, frame 4323): key 229 (cell 3) holds `0EE3`'s
/// `#1273` = `00CA`.
const BRIGITTE_HOLD: [u64; 31] = [
    3176906752,
    1065717940,
    2147483648,
    0x0280_0000_0000_00CA,
    0,
    0,
    0,
    0,
    180143985094819849,
    2147483648,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    1116362244,
    0,
    1065353216,
    1116362244,
    0,
    0,
    0,
    0,
    0,
    180143985094819944,
    1065353216,
    0,
    0,
];

fn brigitte_bone_44(catalog: &PoseCatalog, cells: &[u64; 31]) -> super::math::Sqt {
    let pose = catalog.body(BRIGITTE_BODY).unwrap();
    let compiled = pose.set.compiled.as_ref().unwrap();
    let parameters: Vec<_> = cells.iter().map(|&cell| Some(cell)).collect();
    let mut evaluator = Evaluator::new(compiled.skeleton.bones.len());
    let inputs = Inputs {
        parameters: &parameters,
        catalog: &catalog.catalog,
        history: None,
    };
    let composed = evaluator
        .evaluate(&pose.set, &inputs, NATIVE_SWITCHES)
        .unwrap();
    let index = compiled
        .skeleton
        .bones
        .iter()
        .position(|&bone| bone == 44)
        .unwrap();
    composed[index]
}

/// The held category moves Brigitte's shield bone 44 from the idle arm
/// beside her to in front of her chest. In the game (frame 4323, 1 s into
/// the hold) the client's `B71FD0` bone 44 was (54.4298, 2.1817, 41.2953)
/// and the server's, from these cells, (54.4196, 2.2026, 41.2820): 2.7 cm.
/// Without the category the server's arm stayed at the idle pose.
#[test]
#[ignore = "requires a derived 104319 pose pack"]
fn the_held_barrier_category_raises_brigittes_shield_bone() {
    let catalog = pack();
    let held = brigitte_bone_44(&catalog, &BRIGITTE_HOLD);
    let mut idle_cells = BRIGITTE_HOLD;
    idle_cells[3] = 0;
    let idle = brigitte_bone_44(&catalog, &idle_cells);
    assert_eq!(
        held.translation,
        [-0.0014510378, 1.2026314, 0.87765735, 0.0]
    );
    assert_eq!(
        held.rotation,
        [0.00037589713, 0.0032177158, 0.0021728005, 0.9999924]
    );
    assert_eq!(idle.translation, [0.41028455, 1.1058547, 0.33660653, 0.0]);
    assert_eq!(
        idle.rotation,
        [0.101109326, 0.45308018, 0.19735807, 0.8634495]
    );
}
