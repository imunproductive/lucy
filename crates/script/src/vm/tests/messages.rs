//! Receiving states and their held messages (`0F4A`, `0E8E`): computed
//! messages, a held message's changed parameters, collection mode.

use super::*;

/// A receiving state whose message is an expression (`0F4A` st53: `07A1`
/// or `07A2` by the attacking team) takes the message it names now, not
/// another, and its sender's end lets it go.
#[test]
fn a_receiving_state_takes_the_message_its_expression_names() {
    const NAMED: u64 = 0x0240_0000_0000_0007;
    let receiver = graph(
        43,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_beginPlug")],&[])}),
            ),
            node(
                1,
                "STUStatescriptStateGameMessageEntry",
                Some(0),
                json!({
                    "m_gameMessage":var(5,true),
                    "m_33DA5163":plug(&[(2,"m_beginPlug")],&[1]),
                    "m_452862E6":plug(&[(3,"m_beginPlug")],&[2]),
                }),
            ),
            node(2, "STUStatescriptState", Some(1), json!({})),
            node(3, "STUStatescriptState", Some(2), json!({})),
        ],
        json!([1, 2, 3]),
        json!([0]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![receiver])),
        0xd000_0010,
        Variables::from([(5, Value::Asset(NAMED))]),
        vec![Root::new(1, 43)],
        100,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert_eq!(active(component.snapshot().unwrap(), 1), [0, 1]);
    component
        .receive_message(
            0x8000_0332,
            0x0240_0000_0000_0006,
            Variables::new(),
            &mut EmptyWorld,
        )
        .unwrap();
    assert_eq!(active(component.snapshot().unwrap(), 1), [0, 1]);
    component
        .receive_message(0x8000_0332, NAMED, Variables::new(), &mut EmptyWorld)
        .unwrap();
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    assert_eq!(active(snapshot, 1), [0, 2]);
    component
        .end_message(0x8000_0332, NAMED, &mut EmptyWorld)
        .unwrap();
    assert_eq!(active(component.snapshot().unwrap(), 1), [0, 1]);
}

/// A persistent sender's new parameters reach the receiving state that
/// holds its message (`Component::update_message`): its output takes the
/// new value and its receive subgraph runs on, not begun again (its
/// action, which copies the output, keeps the first value).
#[test]
fn a_held_messages_new_parameters_reach_its_receiver() {
    const MESSAGE: u64 = 0x0240_0000_0000_0724;
    const SENDER: u32 = 0xd000_0010;
    const SECOND: u32 = 0xd000_0011;
    let receiver = graph(
        43,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_beginPlug")],&[])}),
            ),
            node(
                1,
                "STUStatescriptStateGameMessageEntry",
                Some(0),
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000724"},
                    "m_params":[{"m_B5051BCE":"0x0A40000000000473","m_out_Var":var(7,false)}],
                    "m_33DA5163":plug(&[(2,"m_beginPlug")],&[1]),
                    "m_452862E6":plug(&[(3,"m_inPlug")],&[]),
                }),
            ),
            node(2, "STUStatescriptState", Some(1), json!({})),
            node(
                3,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(8,false),"m_value":var(7,false)}),
            ),
        ],
        json!([1, 2]),
        json!([0]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![receiver])),
        0x8000_0416,
        Variables::new(),
        vec![Root::new(1, 43)],
        100,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let variable = |component: &Component, id| {
        component.snapshot().unwrap().instances[&1]
            .variables
            .get(&id)
            .cloned()
    };
    component
        .receive_message(
            SENDER,
            MESSAGE,
            Variables::from([(0x0473, Value::Integer(0))]),
            &mut EmptyWorld,
        )
        .unwrap();
    assert_eq!(variable(&component, 7), Some(Value::Integer(0)));
    // Null priorities choose the earliest registration (CAAD40). A later
    // holder and its refresh must not steal the selected sender's outputs.
    component
        .receive_message(
            SECOND,
            MESSAGE,
            Variables::from([(0x0473, Value::Integer(10))]),
            &mut EmptyWorld,
        )
        .unwrap();
    component
        .update_message(
            SECOND,
            MESSAGE,
            Variables::from([(0x0473, Value::Integer(20))]),
            &mut EmptyWorld,
        )
        .unwrap();
    assert_eq!(variable(&component, 7), Some(Value::Integer(0)));
    assert_eq!(
        component.snapshot().unwrap().instances[&1].states[&0].message_sender,
        Some(SENDER)
    );
    assert_eq!(active(component.snapshot().unwrap(), 1), [0]);
    // The receive subgraph's action copied the output (#8 = #7).
    assert_eq!(variable(&component, 8), Some(Value::Integer(0)));
    component
        .update_message(
            SENDER,
            MESSAGE,
            Variables::from([(0x0473, Value::Integer(1))]),
            &mut EmptyWorld,
        )
        .unwrap();
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    assert_eq!(variable(&component, 7), Some(Value::Integer(1)));
    assert_eq!(variable(&component, 8), Some(Value::Integer(0)));
    assert_eq!(active(component.snapshot().unwrap(), 1), [0]);
    // CAA770 preserves an existing holder's original registration order.
    assert_eq!(
        component.snapshot().unwrap().instances[&1].states[&0].message_sender,
        Some(SENDER)
    );
    component
        .end_message(SENDER, MESSAGE, &mut EmptyWorld)
        .unwrap();
    assert_eq!(variable(&component, 7), Some(Value::Integer(20)));
    assert_eq!(variable(&component, 8), Some(Value::Integer(0)));
    assert_eq!(
        component.snapshot().unwrap().instances[&1].states[&0].message_sender,
        Some(SECOND)
    );
    assert_eq!(active(component.snapshot().unwrap(), 1), [0]);
    component
        .end_message(SECOND, MESSAGE, &mut EmptyWorld)
        .unwrap();
    assert_eq!(variable(&component, 7), Some(Value::Null));
    assert_eq!(
        component.snapshot().unwrap().instances[&1].states[&0].message_sender,
        None
    );
    assert_eq!(active(component.snapshot().unwrap(), 1), [0, 1]);
}

/// `0E8E` st49: a receiving state in collection mode (`m_39B47960` 1)
/// outputs every holder's parameter, in the order they came in, and keeps
/// the others when one lets go; the last one's end takes it back to idle.
#[test]
fn a_collecting_receiver_lists_every_holders_parameter() {
    const MESSAGE: u64 = 0x0240_0000_0000_08ae;
    const FIRST: u32 = 0xa000_0201;
    const SECOND: u32 = 0xa000_0301;
    let receiver = graph(
        43,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_beginPlug")],&[])}),
            ),
            node(
                1,
                "STUStatescriptStateGameMessageEntry",
                Some(0),
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x02400000000008AE"},
                    "m_params":[{"m_B5051BCE":"0x0A400000000004B8","m_out_Var":var(7,false)}],
                    "m_39B47960":1,
                    "m_33DA5163":plug(&[(2,"m_beginPlug")],&[1]),
                }),
            ),
            node(2, "STUStatescriptState", Some(1), json!({})),
        ],
        json!([1, 2]),
        json!([0]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![receiver])),
        0x8000_0332,
        Variables::new(),
        vec![Root::new(1, 43)],
        100,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let listed = |component: &Component| {
        component.snapshot().unwrap().instances[&1]
            .variables
            .get(&7)
            .cloned()
    };
    for body in [FIRST, SECOND] {
        component
            .receive_message(
                body,
                MESSAGE,
                Variables::from([(0x04b8, Value::Entity(body))]),
                &mut EmptyWorld,
            )
            .unwrap();
    }
    assert_eq!(
        listed(&component),
        Some(Value::Array(vec![
            Value::Entity(FIRST),
            Value::Entity(SECOND)
        ]))
    );
    component
        .end_message(FIRST, MESSAGE, &mut EmptyWorld)
        .unwrap();
    assert_eq!(
        listed(&component),
        Some(Value::Array(vec![Value::Entity(SECOND)]))
    );
    assert_eq!(active(component.snapshot().unwrap(), 1), [0]);
    component
        .end_message(SECOND, MESSAGE, &mut EmptyWorld)
        .unwrap();
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    // Back in its idle subgraph, listing no one.
    assert_eq!(active(snapshot, 1), [0, 1]);
    assert_eq!(listed(&component), Some(Value::Array(Vec::new())));
}

/// The payload's checkpoint: the waypoint's `007C` carries a `0009` of its
/// own, the payload that reached it, and `1225` rid66 takes that into its
/// output; a message without one gives its sender. The filter's `0009` is
/// the sender either way.
#[test]
fn an_entry_takes_the_messages_own_0009_and_filters_by_the_sender() {
    const PAYLOAD: u32 = 0x8000_028f;
    const WAYPOINT: u32 = 0x8000_0602;
    let receiver = graph(
        42,
        vec![node(
            0,
            "STUStatescriptEntryGameMessage",
            None,
            json!({
                "m_gameMessage":{"m_gameMessage":"0x024000000000007C"},
                "m_params":[{"m_B5051BCE":"0x0A40000000000009","m_out_Var":var(7,false)}],
                "m_filter":{"m_condition":{
                    "$":"STU_919FD47C",
                    "m_expression":{"$":"STUConfigVarExpressionData",
                        "m_opcodes":[13,0,8,1,37,0],
                        "m_dynamicVars":[var(9,false),var(5,true)]},
                }},
            }),
        )],
        json!([]),
        json!([0]),
    );
    let mut component = start_with(
        store(vec![receiver]).into(),
        Variables::from([(5, Value::Entity(WAYPOINT))]),
        100,
        &mut EmptyWorld,
    );
    let mut taken = |sender, parameters| {
        component
            .receive_message(sender, 0x0240_0000_0000_007c, parameters, &mut EmptyWorld)
            .unwrap();
        component.snapshot().unwrap().instances[&1]
            .variables
            .get(&7)
            .cloned()
    };
    let payload = Variables::from([(9, Value::Entity(PAYLOAD))]);
    assert_eq!(taken(PAYLOAD, payload.clone()), None, "not the waypoint's");
    assert_eq!(taken(WAYPOINT, payload), Some(Value::Entity(PAYLOAD)));
    assert_eq!(
        taken(WAYPOINT, Variables::new()),
        Some(Value::Entity(WAYPOINT))
    );
}

/// `1225` st71 and `0F4A`'s `0919`, sent again for the next objective: a
/// receiver that already holds its sender's message takes the new
/// parameters and runs its receive plug no second time; one whose filter
/// refuses them goes back to idle.
#[test]
fn a_message_sent_again_refreshes_its_holder_or_lets_it_go() {
    const SENDER: u32 = 0x20;
    let receiver = graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(
                1,
                "STUStatescriptStateGameMessageEntry",
                Some(0),
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000919"},
                    "m_params":[{"m_B5051BCE":"0x0A4000000000045E","m_out_Var":var(7,false)}],
                    "m_filter":{"m_condition":{
                        "$":"STU_919FD47C",
                        "m_expression":{"$":"STUConfigVarExpressionData",
                            "m_opcodes":[13,0,6,0,34,0],
                            "m_dynamicVars":[var(0x045e,false)],"m_D99EF254":[3.0]},
                    }},
                    "m_33DA5163":plug(&[(2,"m_beginPlug")],&[1]),
                    "m_452862E6":plug(&[(3,"m_inPlug")],&[]),
                }),
            ),
            node(2, "STUStatescriptState", Some(1), json!({})),
            node(
                3,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(8,false),"m_value":var(7,false)}),
            ),
        ],
        json!([1, 2]),
        json!([0]),
    );
    let mut component = start(store(vec![receiver]).into(), 100, &mut EmptyWorld);
    let mut send = |objective| {
        component
            .receive_message(
                SENDER,
                0x0240_0000_0000_0919,
                Variables::from([(0x045e, Value::Integer(objective))]),
                &mut EmptyWorld,
            )
            .unwrap();
        let snapshot = component.snapshot().unwrap();
        let variables = &snapshot.instances[&1].variables;
        (
            active(snapshot, 1),
            variables.get(&7).cloned(),
            variables.get(&8).cloned(),
        )
    };
    let (first, second) = (Some(Value::Integer(1)), Some(Value::Integer(2)));
    assert_eq!(send(1), (vec![0], first.clone(), first.clone()));
    assert_eq!(send(2), (vec![0], second, first));
    assert_eq!(send(3).0, [0, 1]);
}

/// `0F4A` st101/st100: a collecting receiver lists each holder's list of
/// doors, and a persistent sender with that list of lists as its target
/// holds its message to every door; a holder's new list moves it on.
#[test]
fn a_send_to_collected_lists_reaches_each_entity_in_them() {
    const LISTS: u64 = 0x0240_0000_0000_097b;
    const DOORS: [u32; 3] = [0x8000_0509, 0x8000_0553, 0x8000_0578];
    #[derive(Default)]
    struct Doors {
        sent: Vec<u32>,
        ended: Vec<u32>,
    }
    impl World for Doors {
        fn send_message(&mut self, _: Site, target: u32, _: u64, _: &Variables) -> bool {
            self.sent.push(target);
            true
        }
        fn end_message(&mut self, _: Site, target: u32, _: u64) -> bool {
            self.ended.push(target);
            true
        }
    }
    let mode = graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(
                1,
                "STUStatescriptStateGameMessageEntry",
                Some(0),
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x024000000000097B"},
                    "m_params":[{"m_B5051BCE":"0x0A4000000000054A","m_out_Var":var(7,false)}],
                    "m_39B47960":1,
                    "m_subgraphPlug":plug(&[(2,"m_beginPlug")],&[1]),
                }),
            ),
            node(
                2,
                "STU_38EE1100",
                Some(1),
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000702"},
                    "m_target":{"$":"STU_9B213168","m_targets":var(7,false)},
                }),
            ),
        ],
        json!([1, 2]),
        json!([0]),
    );
    let mut world = Doors::default();
    let mut component = start(store(vec![mode]).into(), 100, &mut world);
    let list = |doors: &[u32]| {
        let doors = doors.iter().map(|&door| Value::Entity(door)).collect();
        Variables::from([(0x054a, Value::Array(doors))])
    };
    component
        .receive_message(1, LISTS, list(&[]), &mut world)
        .unwrap();
    component
        .receive_message(2, LISTS, list(&DOORS[1..]), &mut world)
        .unwrap();
    component.advance_frame(101, &mut world).unwrap();
    assert_eq!(world.sent, DOORS[1..]);
    // The checkpoint: the payload opens its gate, the point closes its own.
    component
        .update_message(1, LISTS, list(&DOORS[..1]), &mut world)
        .unwrap();
    component
        .update_message(2, LISTS, list(&[]), &mut world)
        .unwrap();
    component.advance_frame(102, &mut world).unwrap();
    assert_eq!(world.sent, [DOORS[1], DOORS[2], DOORS[0]]);
    assert_eq!(world.ended, DOORS[1..]);
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
}

/// C614B0 re-enters the receive plug on a non-null sender replacement
/// only when the authored m_586B4905 flag says so.
#[test]
fn a_receivers_sender_change_reenters_only_when_declared() {
    const MESSAGE: u64 = 0x0240_0000_0000_0724;
    const FIRST: u32 = 0xa000_0100;
    const SECOND: u32 = 0xa000_0200;
    for reenter in [false, true] {
        let receiver = graph(
            43,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":plug(&[(1,"m_beginPlug")],&[])}),
                ),
                node(
                    1,
                    "STUStatescriptStateGameMessageEntry",
                    Some(0),
                    json!({
                        "m_gameMessage":{"m_gameMessage":"0x0240000000000724"},
                        "m_params":[{"m_B5051BCE":"0x0A40000000000473","m_out_Var":var(7,false)}],
                        "m_B60ABDA4":var(9,false),
                        "m_586B4905":u8::from(reenter),
                        "m_452862E6":plug(&[(2,"m_inPlug")],&[])
                    }),
                ),
                node(
                    2,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({"m_out_Var":var(8,false),"m_value":var(7,false)}),
                ),
            ],
            json!([1]),
            json!([0]),
        );
        let mut component = Component::start(
            Arc::new(store(vec![receiver])),
            0x8000_0416,
            Variables::new(),
            vec![Root::new(1, 43)],
            100,
            &mut EmptyWorld,
            MAX_INIT_WORK,
        )
        .unwrap();
        for (sender, value) in [(FIRST, 10), (SECOND, 20)] {
            component
                .receive_message(
                    sender,
                    MESSAGE,
                    Variables::from([(0x0473, Value::Integer(value))]),
                    &mut EmptyWorld,
                )
                .unwrap();
        }
        let values = &component.snapshot().unwrap().instances[&1].variables;
        assert_eq!(values.get(&7), Some(&Value::Integer(10)));
        assert_eq!(values.get(&8), Some(&Value::Integer(10)));
        assert_eq!(values.get(&9), Some(&Value::Entity(FIRST)));
        component
            .end_message(FIRST, MESSAGE, &mut EmptyWorld)
            .unwrap();
        let values = &component.snapshot().unwrap().instances[&1].variables;
        assert_eq!(values.get(&7), Some(&Value::Integer(20)));
        assert_eq!(
            values.get(&8),
            Some(&Value::Integer(if reenter { 20 } else { 10 }))
        );
        assert_eq!(values.get(&9), Some(&Value::Entity(SECOND)));
        component
            .end_message(SECOND, MESSAGE, &mut EmptyWorld)
            .unwrap();
        let values = &component.snapshot().unwrap().instances[&1].variables;
        assert_eq!(values.get(&7), Some(&Value::Null));
        assert_eq!(values.get(&9), Some(&Value::Entity(0)));
    }
}

/// `1225` st71 and `0F4A`'s `0919`, sent again for the next objective: a
/// receiver that already holds its sender's message takes the new
/// parameters and runs its receive plug no second time; one whose filter
/// refuses them goes back to idle.
#[test]
fn a_message_sent_again_refreshes_its_holder_or_lets_it_go() {
    const SENDER: u32 = 0x20;
    let receiver = graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(
                1,
                "STUStatescriptStateGameMessageEntry",
                Some(0),
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000919"},
                    "m_params":[{"m_B5051BCE":"0x0A4000000000045E","m_out_Var":var(7,false)}],
                    "m_filter":{"m_condition":{
                        "$":"STU_919FD47C",
                        "m_expression":{"$":"STUConfigVarExpressionData",
                            "m_opcodes":[13,0,6,0,34,0],
                            "m_dynamicVars":[var(0x045e,false)],"m_D99EF254":[3.0]},
                    }},
                    "m_33DA5163":plug(&[(2,"m_beginPlug")],&[1]),
                    "m_452862E6":plug(&[(3,"m_inPlug")],&[]),
                }),
            ),
            node(2, "STUStatescriptState", Some(1), json!({})),
            node(
                3,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(8,false),"m_value":var(7,false)}),
            ),
        ],
        json!([1, 2]),
        json!([0]),
    );
    let mut component = start(store(vec![receiver]).into(), 100, &mut EmptyWorld);
    let mut send = |objective| {
        component
            .receive_message(
                SENDER,
                0x0240_0000_0000_0919,
                Variables::from([(0x045e, Value::Integer(objective))]),
                &mut EmptyWorld,
            )
            .unwrap();
        let snapshot = component.snapshot().unwrap();
        let variables = &snapshot.instances[&1].variables;
        (
            active(snapshot, 1),
            variables.get(&7).cloned(),
            variables.get(&8).cloned(),
        )
    };
    let (first, second) = (Some(Value::Integer(1)), Some(Value::Integer(2)));
    assert_eq!(send(1), (vec![0], first.clone(), first.clone()));
    assert_eq!(send(2), (vec![0], second, first));
    assert_eq!(send(3).0, [0, 1]);
}
