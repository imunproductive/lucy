//! The velocity action (`vm/state_kinds.rs` `velocity_action`) in the shape
//! of Pharah's `0027` node 1.

use super::*;

fn float(value: f64) -> Json {
    json!({"$":"STUConfigVarFloat","m_value":value})
}

fn vector([x, y, z]: [f64; 3]) -> Json {
    json!({"$":"STUConfigVarVec3","m_value":{"X":x,"Y":y,"Z":z}})
}

/// Entry → the velocity action with `elements` → a set of #10.
fn velocity(elements: Json) -> Component {
    let graphs = store(vec![graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1, "m_inPlug")], &[])}),
            ),
            node(
                1,
                "STU_FF3471E9",
                None,
                json!({"m_BC5E91CF":elements, "m_outPlug":plug(&[(2, "m_inPlug")], &[])}),
            ),
            node(
                2,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(10, false), "m_value":true}),
            ),
        ],
        json!([]),
        json!([0]),
    )]);
    Component::start(
        Arc::new(graphs),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap()
}

fn followed(component: &Component) -> bool {
    component.snapshot().unwrap().instances[&1]
        .variables
        .get(&10)
        .is_some_and(|value| *value == Value::Bool(true))
}

#[test]
fn a_velocity_action_hands_its_elements_to_the_next_pose_in_order() {
    let mut component = velocity(json!([
        {"$":"STU_9AF0FA80", "m_9B7A63EA":float(0.0), "m_A9561CA0":2},
        {"$":"STU_4635C5E2", "m_9B7A63EA":vector([0.0, 20.0, 10.0]), "m_CFEC5F76":1},
        {"$":"STU_20E18047", "m_8213EB22":float(4.0), "m_A9561CA0":0, "m_priority":float(2.0)},
        // Multiply with no value: by 1, 1, 1. Channel 7 of a scalar does nothing.
        {"$":"STU_D93B3F5E", "m_CFEC5F76":4},
        {"$":"STU_748FC65A", "m_9B7A63EA":float(1.0), "m_A9561CA0":7},
        // Genji 0157 rid2: channel 3 is scalar mod35 (Y/jump_speed).
        {"$":"STU_9AF0FA80", "m_9B7A63EA":float(1.5), "m_A9561CA0":3},
    ]));
    assert!(followed(&component));
    let set = |index, operation, value, priority| {
        Motion::Velocity(VelocityElement::Modifier(Modifier {
            index,
            operation,
            value,
            priority,
        }))
    };
    assert_eq!(
        component.take_motions(),
        [
            set(34, Operation::Set, 0.0, 0.0),
            Motion::Velocity(VelocityElement::Vector {
                channel: 1,
                operation: VectorOperation::Add,
                value: [0.0, 20.0, 10.0],
                priority: 0.0,
            }),
            set(
                32,
                Operation::Clamp { upper: 4.0 },
                f64::from(f32::MIN_POSITIVE),
                2.0
            ),
            Motion::Velocity(VelocityElement::Vector {
                channel: 4,
                operation: VectorOperation::Multiply,
                value: [1.0; 3],
                priority: 0.0,
            }),
            set(35, Operation::Set, 1.5, 0.0),
        ]
    );
    assert!(component.take_motions().is_empty());
}

#[test]
fn a_velocity_action_on_channel_0_is_refused() {
    let component = velocity(json!([
        {"$":"STU_4635C5E2", "m_9B7A63EA":vector([1.0, 0.0, 0.0]), "m_CFEC5F76":0},
    ]));
    assert!(!followed(&component));
    assert!(
        component
            .snapshot()
            .unwrap()
            .diagnostics
            .iter()
            .any(|diagnostic| format!("{diagnostic:?}").contains("velocity channel 0"))
    );
}

/// Two speed limits (32) on a variable that a chase steps from 30 to 8 in
/// 0.1 s: the one sent each frame (`m_485109CB`) follows it, the other is
/// in force only once the variable rests, in frame 6 (96 to 111 ms). Echo's
/// launch `1BB6` st24 and st25 are the second kind; her chase ends 6 frames
/// after it began on both sides (4387 to 4393, 2026-12-23).
#[test]
fn a_modifier_not_sent_each_frame_waits_for_the_chase_it_reads() {
    let limit = |each_frame: Json| {
        json!({"m_485109CB":each_frame,"m_BC5E91CF":[
            {"$":"STU_C61711C8","m_A9561CA0":32,"m_9B7A63EA":var(502, false)}
        ]})
    };
    let graphs = store(vec![graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(
                    &[(1, "m_beginPlug"), (2, "m_beginPlug"), (3, "m_beginPlug")],
                    &[],
                )}),
            ),
            node(
                1,
                "STUStatescriptStateChaseVar",
                Some(0),
                json!({
                    "m_out_Var":var(502, false),"m_EB0FC261":30,"m_5BEFF040":0.1,
                    "m_destination":var(503, false),"m_CB671004":1,
                }),
            ),
            node(2, "STU_316CFEF2", Some(1), limit(Json::Null)),
            node(
                3,
                "STU_316CFEF2",
                Some(2),
                limit(json!({"$":"STUConfigVarBool","m_value":1})),
            ),
        ],
        json!([1, 2, 3]),
        json!([0]),
    )]);
    let mut component = Component::start(
        Arc::new(graphs),
        42,
        Variables::from([(503, Value::Integer(8))]),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    component
        .set_instance_variable(1, 503, Value::Integer(8), &mut EmptyWorld)
        .unwrap();
    for frame in 1..=6 {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
        let limits: Vec<_> = component
            .movement_modifiers(&mut EmptyWorld)
            .unwrap()
            .unwrap()
            .scalars
            .into_iter()
            .map(|(key, modifier)| (key.state, modifier.value))
            .collect();
        if frame == 6 {
            assert_eq!(limits, [(1, 8.0), (2, 8.0)]);
        } else {
            assert!(
                matches!(limits.as_slice(), [(2, value)] if 8.0 < *value && *value < 30.0),
                "frame {frame}: {limits:?}"
            );
        }
    }
}

#[test]
fn movement_vectors_keep_their_channel_operation_and_full_value() {
    let graphs = store(vec![graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1, "m_beginPlug")], &[])}),
            ),
            node(
                1,
                "STU_316CFEF2",
                Some(0),
                json!({"m_BC5E91CF":[
                    {"$":"STU_56F54BF7","m_CFEC5F76":0,"m_9B7A63EA":vector([1.0,2.0,3.0])},
                    {"$":"STU_09441550","m_CFEC5F76":1,"m_9B7A63EA":float(9.0)},
                    {"$":"STU_09F9B1FE","m_CFEC5F76":2,"m_9B7A63EA":vector([2.0,5.0,0.0]),"m_priority":float(3.0)},
                    // Barrage 002B passes scalar zero to a vector setter:
                    // AA821B0/E75E70 declines conversion and takes default0.
                    {"$":"STU_09F9B1FE","m_CFEC5F76":0,"m_9B7A63EA":float(0.0)}
                ]}),
            ),
        ],
        json!([1]),
        json!([0]),
    )]);
    let mut component = Component::start(
        Arc::new(graphs),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let projection = component
        .movement_modifiers(&mut EmptyWorld)
        .unwrap()
        .unwrap();
    assert!(projection.scalars.is_empty());
    assert_eq!(
        projection
            .vectors
            .values()
            .map(|modifier| (
                modifier.channel,
                modifier.operation,
                modifier.value,
                modifier.priority
            ))
            .collect::<Vec<_>>(),
        [
            (0, VectorOperation::Add, [1.0, 2.0, 3.0], 0.0),
            (1, VectorOperation::Multiply, [1.0; 3], 0.0),
            (2, VectorOperation::Set, [2.0, 5.0, 0.0], 3.0),
            (0, VectorOperation::Set, [0.0; 3], 0.0),
        ]
    );
}

#[test]
fn hover_blocks_distinguish_absent_damping_from_an_empty_value() {
    use lucy_physics::mover::{Behaviour, Hover, hover::UNSET_DAMPING_SPEED};
    for (damping, expected) in [
        (Json::Null, UNSET_DAMPING_SPEED),
        (var(999, false), 0.0),
        (float(2.75), 2.75),
    ] {
        let graphs = store(vec![graph(
            42,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":plug(&[(1,"m_beginPlug")], &[])}),
                ),
                node(
                    1,
                    "STU_A9C4FF83",
                    Some(0),
                    json!({
                        "m_16882D22":vector([0.0,50.0,0.0]),
                        "m_B74245E8":damping
                    }),
                ),
            ],
            json!([1]),
            json!([0]),
        )]);
        let mut component = Component::start(
            Arc::new(graphs),
            42,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            &mut EmptyWorld,
            MAX_INIT_WORK,
        )
        .unwrap();
        for frame in 0..3 {
            component.advance_frame(frame, &mut EmptyWorld).unwrap();
            let requests = component.take_move_requests(frame);
            assert_eq!(requests.len(), 1);
            assert_eq!(
                requests[0].params,
                Behaviour::Hover(Hover {
                    acceleration: [0.0, 50.0, 0.0],
                    damping_speed: expected,
                })
            );
        }
        let baked = component.take_move_requests(2)[0];
        component.end_state(1, 0, true, &mut EmptyWorld).unwrap();
        component.advance_frame(3, &mut EmptyWorld).unwrap();
        assert_eq!(
            component.take_move_requests(3),
            [MoveRequest {
                end_frame: Some(3),
                ..baked
            }]
        );
        assert!(component.take_move_requests(3).is_empty());
        component.advance_frame(4, &mut EmptyWorld).unwrap();
        assert!(component.take_move_requests(4).is_empty());
    }
}

#[test]
fn blink_action_bakes_all_configs_and_uses_the_full_owner_frame_without_a_retired_state_row() {
    let graphs = store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_inPlug")]),
            node(
                1,
                "STU_A807207A",
                None,
                json!({
                    "m_6A79BD98":float(7.5), "m_CAE7FC6F":float(0.7),
                    "m_162A28FA":float(0.1), "m_98CE4314":float(1.0),
                    "m_497165F8":float(1.5), "m_F2FDABB5":float(2.0),
                    "m_C4B960C1":float(3.0), "m_2F9E2B3B":float(4.0),
                    "m_8428D2D5":float(5.0), "m_3562DEDE":vector([3.0,4.0,5.0]),
                    "m_49FEF066":float(90.0),
                }),
            ),
        ],
        json!([]),
        json!([0]),
    )]);
    let mut component = start(Arc::new(graphs), 0x1234_5678, &mut EmptyWorld);
    assert_eq!(
        component.take_motions(),
        [Motion::Blink {
            key: lucy_physics::mover::MoveKey {
                instance: 1,
                raw_state: 0,
                node_rid: 1,
                activation: 0x1234_5679,
            },
            start_frame: 0x1234_5679,
            config: lucy_physics::mover::blink::Blink {
                values: [7.5, 0.7, 0.1, 1.0, 1.5, 2.0, 3.0, 4.0, 5.0],
                target: Some([3.0, 4.0, 5.0]),
                heading: Some(90.0_f32 * 0.017_453_292),
            },
        }]
    );
    assert!(component.take_motions().is_empty());
    assert!(component.take_move_requests(0x1234_5678).is_empty());
    for frame in [0x1234_5679, 0x1234_567a] {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
        assert!(component.take_motions().is_empty());
        assert!(component.take_move_requests(frame).is_empty());
    }
    assert!(component.snapshot().unwrap().diagnostics.is_empty());
}
