//! The behaviours ported from leafall903/ORPHEUS (MIT), commit c239a84:
//! early ability presses (`docs/MCCREE_ROLL.txt`), state-input joins
//! (`docs/STATE_INPUT_JOIN.txt`), StateElapsed and the indexed action Switch
//! (`src/ow174/game/script/nodes.py`).

use super::*;

/// A plain state (raw `raw`) whose first transition plug leads to `target`.
fn plain(position: u16, raw: u16, target: u16) -> Json {
    node(
        position,
        "STUStatescriptState",
        Some(raw),
        json!({"m_transitionPlug":[plug(&[(target, "m_inPlug")], &[])]}),
    )
}

/// A join waiting for `count` distinct inputs, then checking `states`.
fn join(position: u16, count: i64, states: &[u16], out: &[(u16, &str)]) -> Json {
    node(
        position,
        "STU_1113EBD5",
        None,
        json!({
            "m_B24D1794":count, "m_122DF0CA":states,
            "m_inPlug":{"$":"STUStatescriptInputPlug","links":[]},
            "m_outPlug":plug(out, &[]),
        }),
    )
}

fn active(component: &Component, raw: u16) -> bool {
    component.snapshot().unwrap().instances[&1].states[&raw].active
}

fn marked(component: &Component, id: u32) -> Option<Value> {
    component.snapshot().unwrap().variables.get(&id).cloned()
}

/// The match's result report `STU_F9F42280` (`0C35` rid106: the match's
/// winner #7525) is server-only: the client runs the base action, which
/// succeeds and follows the out plug. The server does the same, with no
/// assumption and no gap.
#[test]
fn the_result_report_follows_its_out_plug() {
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_inPlug")]),
            node(
                1,
                "STU_F9F42280",
                None,
                json!({
                    "m_7AA54C78":{"$":"STUConfigVarBool","m_value":1},
                    "m_433896DB":var(7858, false),
                    "m_F97A13C6":var(7525, false),
                    "m_outPlug":plug(&[(2, "m_inPlug")], &[]),
                }),
            ),
            set_entity(2, 100, json!(true)),
        ],
        json!([]),
        json!([0]),
    )]));
    let component = start(graphs, 100, &mut EmptyWorld);
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.diagnostics.is_empty(),
        "{:?}",
        snapshot.diagnostics
    );
    assert!(
        snapshot.assumptions.is_empty(),
        "{:?}",
        snapshot.assumptions
    );
    assert_eq!(marked(&component, 100), Some(Value::Bool(true)));
}

/// Deadeye's shape (graph `022F`): the six-second state's transition is one
/// input of a two-input join. Its first input is not taken, so the state
/// keeps running; the second distinct input (here a message) follows the out
/// plug and aborts it. Following the out plug at once ended the state as it
/// began.
#[test]
fn a_join_waits_for_its_second_distinct_input_then_aborts_its_states() {
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            plain(1, 0, 2),
            join(2, 2, &[0], &[(3, "m_inPlug")]),
            set_entity(3, 100, json!(true)),
            on_message(4, 1, 2, "m_inPlug"),
        ],
        json!([1]),
        json!([0, 4]),
    )]));
    let mut component = start(graphs, 100, &mut EmptyWorld);
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    assert!(
        snapshot.assumptions.is_empty(),
        "{:?}",
        snapshot.assumptions
    );
    assert!(active(&component, 0));
    assert_eq!(marked(&component, 100), None);
    component.advance_frame(101, &mut EmptyWorld).unwrap();
    assert!(active(&component, 0));
    message(&mut component, 1, &mut EmptyWorld);
    assert_eq!(marked(&component, 100), Some(Value::Bool(true)));
    assert!(!active(&component, 0));
}

/// The same input twice counts once; a join of three needs three distinct
/// producers or plugs. A count of 1 never passes: the first input only asks
/// for checks (upstream's native probe).
#[test]
fn a_join_counts_distinct_inputs_and_a_count_of_one_never_passes() {
    for (count, expected) in [(3, Some(Value::Bool(true))), (1, None)] {
        let graphs = Arc::new(store(vec![graph(
            42,
            vec![
                entry(&[(1, "m_beginPlug")]),
                plain(1, 0, 2),
                join(2, count, &[0], &[(3, "m_inPlug")]),
                set_entity(3, 100, json!(true)),
                on_message(4, 1, 2, "m_inPlug"),
                on_message(5, 2, 2, "m_inPlug"),
            ],
            json!([1]),
            json!([0, 4, 5]),
        )]));
        let mut component = start(graphs, 100, &mut EmptyWorld);
        message(&mut component, 1, &mut EmptyWorld);
        message(&mut component, 1, &mut EmptyWorld);
        assert_eq!(marked(&component, 100), None, "count {count}");
        assert!(active(&component, 0));
        message(&mut component, 2, &mut EmptyWorld);
        assert_eq!(marked(&component, 100), expected, "count {count}");
        assert_eq!(active(&component, 0), expected.is_none(), "count {count}");
    }
}

/// A first input from outside the states asks each listed active state to
/// check its transitions; their inputs then complete the join. The calling
/// state is not asked: its own transition is the input.
#[test]
fn a_join_s_first_input_asks_its_other_states_to_check_their_transitions() {
    let gate = |position, target| {
        node(
            position,
            "STU_3387AB5D",
            None,
            json!({
                "m_condition":var(50, true),
                "m_truePlug":plug(&[(target, "m_inPlug")], &[]),
                "m_falsePlug":plug(&[], &[]),
            }),
        )
    };
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug"), (2, "m_beginPlug")]),
            plain(1, 0, 3),
            plain(2, 1, 4),
            gate(3, 5),
            gate(4, 5),
            join(5, 2, &[0, 1], &[(6, "m_inPlug")]),
            set_entity(6, 100, json!(true)),
            on_message(7, 1, 8, "m_inPlug"),
            node(
                8,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(50, true), "m_value":true,
                    "m_outPlug":plug(&[(5, "m_inPlug")], &[]),
                }),
            ),
        ],
        json!([1, 2]),
        json!([0, 7]),
    )]));
    let mut component = start(graphs, 100, &mut EmptyWorld);
    assert!(active(&component, 0) && active(&component, 1));
    message(&mut component, 1, &mut EmptyWorld);
    assert_eq!(marked(&component, 100), Some(Value::Bool(true)));
    assert!(!active(&component, 0) && !active(&component, 1));
}

/// An out plug that takes no link still clears the inputs but aborts
/// nothing; the next input starts a new count.
#[test]
fn a_join_whose_out_plug_takes_nothing_aborts_nothing() {
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            plain(1, 0, 2),
            join(2, 2, &[0], &[]),
            on_message(3, 1, 2, "m_inPlug"),
        ],
        json!([1]),
        json!([0, 3]),
    )]));
    let mut component = start(graphs, 100, &mut EmptyWorld);
    message(&mut component, 1, &mut EmptyWorld);
    component.advance_frame(101, &mut EmptyWorld).unwrap();
    assert!(active(&component, 0));
}

/// StateElapsed in a transition: false while the state is younger than
/// m_AA6E611E, with the state's timer 0 set for when it is old enough; then
/// true, so the transition ends the state. Upstream: "1B75730 compares state
/// age and queues a timer when it is too early".
#[test]
fn state_elapsed_waits_for_the_calling_state_s_age() {
    let elapsed = |seconds: Json| {
        node(
            2,
            "STU_4E2BCAAB",
            None,
            json!({
                "m_AA6E611E":seconds,
                "m_truePlug":plug(&[(3, "m_inPlug")], &[]),
                "m_falsePlug":plug(&[], &[]),
            }),
        )
    };
    for (seconds, due_ms) in [
        (json!({"$":"STUConfigVarFloat","m_value":0.1}), 1700),
        (json!({"$":"STUConfigVarInt","m_value":1}), 2600),
    ] {
        let graphs = Arc::new(store(vec![graph(
            42,
            vec![
                entry(&[(1, "m_beginPlug")]),
                plain(1, 0, 2),
                elapsed(seconds),
                set_entity(3, 100, json!(true)),
            ],
            json!([1]),
            json!([0]),
        )]));
        let mut component = start(graphs, 100, &mut EmptyWorld);
        let snapshot = component.snapshot().unwrap();
        assert!(
            snapshot.assumptions.is_empty(),
            "{:?}",
            snapshot.assumptions
        );
        assert_eq!(
            snapshot.pending_timers[&1],
            [PendingTimer {
                due_ms,
                raw_state: 0,
                finish: false,
                parameter: 0
            }]
        );
        let due_frame = u32::try_from(due_ms / FRAME_MS).unwrap();
        component
            .advance_frame(due_frame - 1, &mut EmptyWorld)
            .unwrap();
        assert!(active(&component, 0));
        assert_eq!(marked(&component, 100), None);
        component.advance_frame(due_frame, &mut EmptyWorld).unwrap();
        assert_eq!(marked(&component, 100), Some(Value::Bool(true)));
        assert!(!active(&component, 0));
    }
}

/// A negative, out-of-range or non-number age is false and sets no timer.
#[test]
fn state_elapsed_with_a_bad_age_is_false_without_a_timer() {
    for seconds in [
        json!({"$":"STUConfigVarFloat","m_value":-0.5}),
        json!({"$":"STUConfigVarFloat","m_value":3_000_000.0}),
        json!({"$":"STUConfigVarBool","m_value":true}),
        Json::Null,
    ] {
        let graphs = Arc::new(store(vec![graph(
            42,
            vec![
                entry(&[(1, "m_beginPlug")]),
                plain(1, 0, 2),
                node(
                    2,
                    "STU_4E2BCAAB",
                    None,
                    json!({
                        "m_AA6E611E":seconds,
                        "m_truePlug":plug(&[(3, "m_inPlug")], &[]),
                        "m_falsePlug":plug(&[(4, "m_inPlug")], &[]),
                    }),
                ),
                set_entity(3, 100, json!(true)),
                set_entity(4, 100, json!(false)),
            ],
            json!([1]),
            json!([0]),
        )]));
        let component = start(graphs, 100, &mut EmptyWorld);
        let snapshot = component.snapshot().unwrap();
        assert_eq!(snapshot.variables[&100], Value::Bool(false), "{seconds}");
        assert!(snapshot.pending_timers.is_empty(), "{seconds}");
        assert!(!active(&component, 0), "{seconds}");
    }
}

/// The indexed Switch (m_F0F0720B = 1) follows the case whose number is the
/// value; a value out of range or not an integer takes the default plug.
#[test]
fn an_indexed_switch_selects_its_case_by_number() {
    for (value, expected) in [
        (Value::Integer(0), 0),
        (Value::Integer(1), 1),
        (Value::Integer(2), -1),
        (Value::Integer(-1), -1),
        (Value::Float(1.0), -1),
    ] {
        let case =
            |target: u16| json!({"$":"STU_F23DE9D7","m_value":null,"links":[[target,"m_inPlug"]]});
        let graphs = Arc::new(store(vec![graph(
            42,
            vec![
                entry(&[(1, "m_inPlug")]),
                node(
                    1,
                    "STUStatescriptActionSwitch",
                    None,
                    json!({
                        "m_F0F0720B":1,
                        "m_262AE982":var(50, true),
                        "m_FDD34C25":[case(2), case(3)],
                        "m_CD38D5DB":plug(&[(4, "m_inPlug")], &[]),
                        "m_outPlug":plug(&[(5, "m_inPlug")], &[]),
                    }),
                ),
                set_entity(2, 100, json!(0)),
                set_entity(3, 100, json!(1)),
                set_entity(4, 100, json!(-1)),
                set_entity(5, 101, json!(true)),
            ],
            json!([]),
            json!([0]),
        )]));
        let component = start_with(
            graphs,
            Variables::from([(50, value.clone())]),
            100,
            &mut EmptyWorld,
        );
        let snapshot = component.snapshot().unwrap();
        assert_eq!(
            snapshot.variables[&100],
            Value::Integer(expected),
            "{value:?}"
        );
        assert_eq!(snapshot.variables[&101], Value::Bool(true));
    }
}

/// An ability on button 35 (command bit 0x008) with a 0.1 s early-press
/// window; starting it sets a 0.5 s cooldown and #62, button 36 (0x010)
/// stops it and clears #62.
fn early_press_ability() -> Store {
    let mut fixture = graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(
                1,
                "STUStatescriptStateAbility",
                Some(0),
                json!({
                    "m_out_CooldownVar":var(60, true),
                    "m_A5F1A77B":35,
                    "m_8CBD15DA":36,
                    "m_246438AD":{"$":"STUConfigVarFloat","m_value":0.1},
                    "m_EF3C5C73":[{"m_out_Var":var(60, true), "m_value":0.5},
                                  {"m_out_Var":var(62, true), "m_value":true}],
                    "m_19899EAC":[{"m_out_Var":var(62, true), "m_value":false}],
                }),
            ),
        ],
        json!([1]),
        json!([0]),
    );
    fixture["fields"]["m_680A2CB2"] = json!([0]);
    Arc::new(store(vec![fixture]))
}

/// Runs frames `frames`, holding the command bits `buttons(frame)` gives.
fn drive(
    component: &mut Component,
    frames: std::ops::RangeInclusive<u32>,
    buttons: impl Fn(u32) -> u32,
) {
    for frame in frames {
        component
            .advance_command(
                Command {
                    frame,
                    buttons: buttons(frame),
                    ..Command::default()
                },
                &mut EmptyWorld,
            )
            .unwrap();
    }
}

/// Upstream `docs/MCCREE_ROLL.txt`: a buffered press stays with its own time
/// until the ability can start and is taken only then. A press released
/// long before the cooldown ends expires; one within the early-press window
/// starts the ability when the cooldown ends, once; a held button starts it
/// then too, and a fresh press after the cooldown does. Putting the press
/// back with the current time on every frame of the cooldown started the
/// ability by itself at the end of it.
#[test]
fn an_early_press_starts_the_ability_only_within_its_window() {
    // Frame 1 starts the ability (cooldown from 16 ms to 516 ms, frame 32),
    // frame 2 stops it.
    let opening = |frame| match frame {
        1 => 0x008,
        2 => 0x010,
        _ => 0,
    };
    let running = |component: &Component| marked(component, 62) == Some(Value::Bool(true));
    // Released 356 ms before the cooldown ends: expired.
    let mut component = start(early_press_ability(), 0, &mut EmptyWorld);
    drive(&mut component, 1..=40, |frame| match frame {
        10 => 0x008,
        frame => opening(frame),
    });
    assert!(!running(&component));
    // A fresh press after the cooldown starts it.
    drive(
        &mut component,
        41..=42,
        |frame| {
            if frame == 41 { 0x008 } else { 0 }
        },
    );
    assert!(running(&component));

    // Released 116 ms before: just outside the 100 ms window.
    let mut component = start(early_press_ability(), 0, &mut EmptyWorld);
    drive(&mut component, 1..=40, |frame| match frame {
        25 => 0x008,
        frame => opening(frame),
    });
    assert!(!running(&component));

    // Pressed 52 ms before: it starts when the cooldown ends, and only once.
    let mut component = start(early_press_ability(), 0, &mut EmptyWorld);
    drive(&mut component, 1..=31, |frame| match frame {
        29 => 0x008,
        frame => opening(frame),
    });
    assert!(!running(&component));
    drive(&mut component, 32..=33, |_| 0);
    assert!(running(&component));
    // Stopped; the next cooldown ends at frame 64 with no press left.
    drive(
        &mut component,
        34..=80,
        |frame| {
            if frame == 34 { 0x010 } else { 0 }
        },
    );
    assert!(!running(&component));

    // Held through the cooldown: it starts when the cooldown ends.
    let mut component = start(early_press_ability(), 0, &mut EmptyWorld);
    drive(&mut component, 1..=31, |frame| match frame {
        10.. => 0x008,
        frame => opening(frame),
    });
    assert!(!running(&component));
    drive(&mut component, 32..=33, |_| 0x008);
    assert!(running(&component));
}

/// A dead body starts and keeps no ability (the client's start check
/// 0x7FF789BB8D20 and keep check 0x7FF789BB87E0): a running one stops as it
/// always does, and the body can use it again once it lives. `m_E9420655`
/// lets a running one go on, `m_C558D07B` lets one start.
#[test]
fn a_dead_body_starts_and_keeps_only_the_abilities_that_allow_it() {
    let ability = |keeps: bool, starts: bool| {
        let mut fixture = graph(
            42,
            vec![
                entry(&[(1, "m_beginPlug")]),
                node(
                    1,
                    "STUStatescriptStateAbility",
                    Some(0),
                    json!({
                        "m_A5F1A77B":35,
                        "m_8CBD15DA":36,
                        "m_E9420655":{"$":"STUConfigVarBool","m_value":i32::from(keeps)},
                        "m_C558D07B":{"$":"STUConfigVarBool","m_value":i32::from(starts)},
                        "m_6EEEC0AA":plug(&[(2,"m_inPlug")], &[]),
                    }),
                ),
                node(
                    2,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({"m_out_Var":var(63, true), "m_value":true}),
                ),
            ],
            json!([1]),
            json!([0]),
        );
        fixture["fields"]["m_680A2CB2"] = json!([0]);
        start(Arc::new(store(vec![fixture])), 0, &mut EmptyWorld)
    };
    let running = |component: &Component| {
        matches!(
            component.snapshot().unwrap().instances[&1].states[&0].kind,
            StateKind::Ability { flags } if flags & ABILITY_RUNNING != 0
        )
    };
    let press = |at: u32| move |frame: u32| if frame == at { 0x008 } else { 0 };
    for keeps in [false, true] {
        let mut component = ability(keeps, false);
        drive(&mut component, 1..=2, press(1));
        assert!(running(&component), "keeps {keeps}");
        component.set_owner_dead(true);
        drive(&mut component, 3..=4, |_| 0);
        assert_eq!(running(&component), keeps);
        // The stop's own plug ran.
        assert_eq!(marked(&component, 63).is_some(), !keeps);
        // Its stop button still ends one that goes on, and no press starts
        // it again.
        let stop = |frame| if frame == 5 { 0x010 } else { 0 };
        drive(&mut component, 5..=6, stop);
        assert!(!running(&component), "keeps {keeps}");
        drive(&mut component, 7..=8, press(7));
        assert!(!running(&component), "keeps {keeps}");
        component.set_owner_dead(false);
        drive(&mut component, 9..=10, |_| 0);
        assert!(!running(&component), "keeps {keeps}");
        drive(&mut component, 11..=12, press(11));
        assert!(running(&component), "keeps {keeps}");
    }
    // One that may start while dead does, and stops at its next check.
    for starts in [false, true] {
        let mut component = ability(false, starts);
        component.set_owner_dead(true);
        drive(&mut component, 1..=2, press(1));
        assert_eq!(marked(&component, 63).is_some(), starts);
        assert!(!running(&component), "starts {starts}");
    }
}

/// Two abilities that push themselves on the entity's ability stack #33 at
/// the same priority (`0C4…0001`, not above equal ones), as all of
/// Doomfist's do: one on button 35 (command bit 0x008) that button 29
/// (0x002) stops, setting #62 while it runs; one on button 36 (0x010)
/// setting #63 when it starts. Both have a 0.1 s early-press window.
fn stacked_abilities() -> Store {
    let ability = |position, raw, fields: Json| {
        let mut fields = fields;
        fields["m_out_StackVar"] = var(33, true);
        fields["m_5E561E77"] = json!({"m_priority":"0x0C40000000000001"});
        fields["m_246438AD"] = json!({"$":"STUConfigVarFloat","m_value":0.1});
        node(position, "STUStatescriptStateAbility", Some(raw), fields)
    };
    let mut fixture = graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug"), (2, "m_beginPlug")]),
            ability(
                1,
                0,
                json!({
                    "m_A5F1A77B":35,
                    "m_8CBD15DA":29,
                    "m_EF3C5C73":[{"m_out_Var":var(62, true), "m_value":true}],
                    "m_19899EAC":[{"m_out_Var":var(62, true), "m_value":false}],
                }),
            ),
            ability(
                2,
                1,
                json!({
                    "m_A5F1A77B":36,
                    "m_EF3C5C73":[{"m_out_Var":var(63, true), "m_value":true}],
                }),
            ),
        ],
        json!([1, 2]),
        json!([0]),
    );
    fixture["fields"]["m_680A2CB2"] = json!([0, 1]);
    Arc::new(store(vec![fixture]))
}

/// The client's start check (0x7FF789BB8D20) asks the stack for every
/// priority the ability has, its push's too, before it takes the press,
/// and puts the press back when a gate fails. So a press while another
/// ability holds the stack starts the ability when that one stops, if
/// that is within the press's window or the button is still held:
/// Rocket Punch held through Rising Uppercut, Rising Uppercut pressed in
/// the punch's last frames. The server pushed the ability under the
/// running one, which dropped it at once and spent the press; a held
/// button then stayed latched and never started it.
#[test]
fn a_press_while_another_ability_holds_the_stack_starts_it_when_that_one_stops() {
    // The first ability starts at frame 1 (16 ms); the second is tapped at
    // frame 5 (80 ms).
    let run = |stop: u32, held: bool| {
        let mut component = start(stacked_abilities(), 0, &mut EmptyWorld);
        let mut started = None;
        for frame in 1..=40 {
            let second = if held {
                (5..=30).contains(&frame)
            } else {
                frame == 5
            };
            let first = match frame {
                1 => 0x008,
                frame if frame == stop => 0x002,
                _ => 0,
            };
            drive(&mut component, frame..=frame, |_| {
                first | if second { 0x010 } else { 0 }
            });
            let running = marked(&component, 62) == Some(Value::Bool(true));
            assert_eq!(running, frame < stop, "frame {frame}");
            if started.is_none() && marked(&component, 63) == Some(Value::Bool(true)) {
                started = Some(frame);
            }
        }
        started
    };
    // Stopped 96 ms after the tap: within its 100 ms.
    assert_eq!(run(11, false), Some(11));
    // 112 ms after: the press has expired.
    assert_eq!(run(12, false), None);
    // Held: it starts whenever the first one stops.
    assert_eq!(run(20, true), Some(20));
}

/// Lamp's Ability (`1761` st3) keeps at its push priority. An equal-priority
/// Stack begun later goes beneath it, not above it: would-stack returns true
/// for the state already on top (native 0x7FF78AAA5E10).
#[test]
fn a_running_ability_stays_on_top_when_an_equal_priority_stack_is_pushed_beneath_it() {
    let priority = |guid| json!({"m_priority":guid});
    let mut fixture = graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(
                1,
                "STUStatescriptStateAbility",
                Some(0),
                json!({
                    "m_A5F1A77B":35,
                    "m_out_StackVar":var(33, true),
                    "m_5E561E77":priority("0x0C40000000000001"),
                    "m_343E99EE":priority("0x0C40000000000001"),
                    "m_EF3C5C73":[{"m_out_Var":var(62, true), "m_value":true}],
                    "m_19899EAC":[{"m_out_Var":var(62, true), "m_value":false}],
                }),
            ),
            node(
                2,
                "STUStatescriptStateStack",
                Some(1),
                json!({
                    "m_out_Var":var(33, true), "m_value":true,
                    "m_priority":priority("0x0C40000000000001"),
                }),
            ),
            on_message(3, 1, 2, "m_beginPlug"),
            node(
                4,
                "STUStatescriptStateStack",
                Some(2),
                json!({
                    "m_out_Var":var(33, true), "m_value":true,
                    "m_priority":priority("0x0C40000000000003"),
                }),
            ),
            on_message(5, 2, 4, "m_beginPlug"),
        ],
        json!([1, 2, 4]),
        json!([0, 3, 5]),
    );
    fixture["fields"]["m_680A2CB2"] = json!([0]);
    let mut component = start(Arc::new(store(vec![fixture])), 0, &mut EmptyWorld);
    drive(&mut component, 1..=1, |_| 0x008);
    assert_eq!(marked(&component, 62), Some(Value::Bool(true)));
    message(&mut component, 1, &mut EmptyWorld);
    assert!(active(&component, 1));
    drive(&mut component, 2..=3, |_| 0);
    assert_eq!(marked(&component, 62), Some(Value::Bool(true)));
    // A genuinely higher entry still displaces and stops the ability.
    message(&mut component, 2, &mut EmptyWorld);
    assert!(active(&component, 2));
    assert_eq!(marked(&component, 62), Some(Value::Bool(false)));
    assert!(component.snapshot().unwrap().initialization_complete());
}

/// A failed start condition must not hide a later unsupported condition or
/// priority. Native evaluates all of them before deciding whether to start.
#[test]
fn a_failed_ability_gate_does_not_suppress_later_gate_errors() {
    let mut fixture = graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug"), (2, "m_beginPlug")]),
            node(
                1,
                "STUStatescriptStateAbility",
                Some(0),
                json!({
                    "m_A5F1A77B":35,
                    "m_150F0D92":false,
                    "m_F495731F":{"$":"test-unimplemented-continue"},
                    "m_out_StackVar":var(33, true),
                    "m_3C0EB4A6":{"m_priority":"0x0C40000000000001"},
                    "m_5E561E77":{"m_priority":"invalid"},
                    "m_EF3C5C73":[{"m_out_Var":var(62, true), "m_value":true}],
                }),
            ),
            node(
                2,
                "STUStatescriptStateStack",
                Some(1),
                json!({
                    "m_out_Var":var(33, true), "m_value":true,
                    "m_priority":{"m_priority":"0x0C40000000000001"},
                }),
            ),
        ],
        json!([1, 2]),
        json!([0]),
    );
    fixture["fields"]["m_680A2CB2"] = json!([0]);
    let mut component = start(Arc::new(store(vec![fixture])), 0, &mut EmptyWorld);
    assert!(component.snapshot().unwrap().initialization_complete());
    drive(&mut component, 1..=1, |_| 0x008);
    assert_eq!(marked(&component, 62), None);
    let snapshot = component.snapshot().unwrap();
    assert_eq!(snapshot.diagnostics.len(), 2, "{:?}", snapshot.diagnostics);
    assert!(snapshot.diagnostics.iter().any(|diagnostic| matches!(
        &diagnostic.issue,
        Issue::Expression(EvalError::UnsupportedConfig(class))
            if class == "test-unimplemented-continue"
    )));
}

/// Cassidy's Deadeye (graph `022F`): its six-second window (ChaseVar st18,
/// node 27) feeds two joins through its transitions. It keeps running when it
/// begins (it used to end at once) until secondary fire (button 29, command
/// bit 0x002) gives join 8 its second input, or until its six seconds run
/// out. The world tolerates the graph's other unknown content, as release
/// builds do.
#[test]
#[ignore = "requires a derived 1.74 graph bundle"]
fn authored_deadeye_window_runs_until_cancelled_or_six_seconds_pass() {
    struct Tolerant;
    impl World for Tolerant {
        fn unknowns(&self) -> Unknowns {
            Unknowns::Tolerate
        }
    }

    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
    let window = |component: &Component| {
        component.snapshot().unwrap().instances[&5]
            .states
            .get(&18)
            .is_some_and(|state| state.active)
    };
    for cancel in [true, false] {
        let mut world = Tolerant;
        let mut root = Root::new(5, 0x022f);
        // The window's length in seconds, which the ChaseVar counts down.
        root.variables.insert(567, Value::Float(6.0));
        let mut component = Component::start(
            Arc::clone(&graphs),
            0xa000_0101,
            Variables::new(),
            vec![root],
            1000,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        assert!(component.begin_state(5, 18, &mut world).unwrap());
        assert!(window(&component));
        for frame in 1001..=1062 {
            component
                .advance_command(
                    Command {
                        frame,
                        ..Command::default()
                    },
                    &mut world,
                )
                .unwrap();
            assert!(window(&component), "frame {frame}");
        }
        if cancel {
            component
                .advance_command(
                    Command {
                        frame: 1063,
                        buttons: 0x002,
                        ..Command::default()
                    },
                    &mut world,
                )
                .unwrap();
            assert!(!window(&component));
            continue;
        }
        // Begun at 16 000 ms: it still runs 5.9 s later (frame 1370) and has
        // ended at 6 s (22 000 ms), by frame 1375 (the ChaseVar's own tick
        // sets the exact frame).
        for frame in 1063..=1375 {
            component
                .advance_command(
                    Command {
                        frame,
                        ..Command::default()
                    },
                    &mut world,
                )
                .unwrap();
            if frame <= 1370 {
                assert!(window(&component), "frame {frame}");
            }
        }
        assert!(!window(&component));
    }
}

/// A state Switch (`STU_DEBD057B`) takes a case without `m_value` as its
/// row number when indexed (m_F0F0720B = 1), else as 0 (the client's pick
/// 0x7FF78AAAB3C0): Seismic Slam's `0B27` st11 leaps (row 1) on #59 = 1.0.
#[test]
fn a_state_switchs_cases_without_values_stand_for_their_rows_when_indexed() {
    for (indexed, value, expected) in [
        (1, Value::Float(1.0), 1),
        (1, Value::Integer(0), 0),
        (0, Value::Integer(1), -1),
        (0, Value::Integer(0), 0),
    ] {
        let case = |target: u16| json!({"$":"Plug","links":[[target,"m_inPlug"]]});
        let graphs = Arc::new(store(vec![graph(
            42,
            vec![
                entry(&[(1, "m_beginPlug")]),
                node(
                    1,
                    "STU_DEBD057B",
                    Some(0),
                    json!({
                        "m_F0F0720B":indexed,
                        "m_262AE982":var(50, true),
                        "m_05706D1C":[case(2), case(3)],
                        "m_A5EF385D":plug(&[(4, "m_inPlug")], &[]),
                    }),
                ),
                set_entity(2, 100, json!(0)),
                set_entity(3, 100, json!(1)),
                set_entity(4, 100, json!(-1)),
            ],
            json!([1]),
            json!([0]),
        )]));
        let component = start_with(
            graphs,
            Variables::from([(50, value.clone())]),
            100,
            &mut EmptyWorld,
        );
        assert_eq!(
            component.snapshot().unwrap().variables[&100],
            Value::Integer(expected),
            "{indexed} {value:?}"
        );
    }
}
