use super::*;
use crate::{
    codecs::{CodecTable, PayloadMode},
    snapshot::{SnapshotEncoder, View},
};

const PULSE: u64 = 0x0240_0000_0000_0001;
const ABORT: u64 = 0x0240_0000_0000_0002;
const BEGIN: u64 = 0x0240_0000_0000_0003;

struct MovementWorld(Option<u32>);

impl World for MovementWorld {
    fn movement_frame(&self, site: Site) -> Option<u32> {
        assert_eq!((site.graph, site.node), (0x0024, Some(9)));
        self.0
    }
}

fn blink_component(world: &mut MovementWorld, begin: bool) -> Component {
    let message = |position, message, input| {
        node(
            position,
            "STUStatescriptEntryGameMessage",
            None,
            json!({
                "m_gameMessage":{"m_gameMessage":format!("0x{message:016X}")},
                "m_outPlug":plug(&[(9,input)], &[]),
            }),
        )
    };
    let mut nodes = vec![node(
        0,
        "STUStatescriptEntry",
        None,
        json!({"m_outPlug":plug(if begin { &[(9,"m_beginPlug")] } else { &[] }, &[])}),
    )];
    for raw in 0..6 {
        nodes.push(node(raw + 1, "STUStatescriptState", Some(raw), json!({})));
    }
    nodes.push(message(7, PULSE, "m_C2440186"));
    nodes.push(message(8, ABORT, ABORT_PLUG));
    let mut blink = node(9, "STUStatescriptStateBlinkEffect", Some(6), json!({}));
    blink["remote"] = json!(4);
    nodes.push(blink);
    nodes.push(message(10, BEGIN, "m_beginPlug"));
    let mut fixture = graph(
        0x0024,
        nodes,
        json!([1, 2, 3, 4, 5, 6, 9]),
        json!([0, 7, 8, 10]),
    );
    // Node.remote alone is not the compiled transport list. Preserve the
    // real distinction between raw state 6 and remote slot 4.
    fixture["remote"] = json!([null, null, null, null, 9]);
    Component::start(
        Arc::new(store(vec![fixture])),
        0xa000_0101,
        Variables::new(),
        vec![Root::new(1, 0x0024)],
        400,
        world,
        MAX_INIT_WORK,
    )
    .unwrap()
}

fn deliver(component: &mut Component, world: &mut MovementWorld, message: u64) {
    component
        .queue_message(1, message, Variables::new())
        .unwrap();
    component.run_now(world).unwrap();
}

fn blink_state(component: &Component) -> &State {
    &component.snapshot().unwrap().instances[&1].states[&6]
}

#[test]
fn blink_uses_the_current_movement_stamp_without_restarting_or_counting_inputs() {
    let mut world = MovementWorld(Some(0x1234_5678));
    let mut component = blink_component(&mut world, true);
    assert_eq!(blink_state(&component).kind, StateKind::Blink { frame: 0 });
    assert!(blink_state(&component).active);
    let activation = blink_state(&component).activation;

    // The VM is at frame 400, and its activation is unrelated to this
    // exact native component-28 stamp. Duplicate pulses retain the stamp.
    for frame in [0x1234_5678, 0x1234_5678, 1009, 1009, 0] {
        world.0 = Some(frame);
        deliver(&mut component, &mut world, PULSE);
        let state = blink_state(&component);
        assert_eq!(state.kind, StateKind::Blink { frame });
        assert_eq!(state.activation, activation);
        assert!(state.active);
    }
    world.0 = Some(2000);
    deliver(&mut component, &mut world, ABORT);
    assert!(!blink_state(&component).active);
    deliver(&mut component, &mut world, PULSE);
    let state = blink_state(&component);
    assert_eq!(state.kind, StateKind::Blink { frame: 2000 });
    assert_eq!(state.activation, activation);
    assert!(!state.active);

    component.advance_frame(401, &mut world).unwrap();
    deliver(&mut component, &mut world, BEGIN);
    let state = blink_state(&component);
    assert_eq!(state.kind, StateKind::Blink { frame: 2000 });
    assert_eq!(state.activation, activation + 1);
    assert!(state.active);
    assert!(component.snapshot().unwrap().initialization_complete());
}

#[test]
fn a_dormant_blink_input_is_consumed_and_a_missing_movement_frame_is_not_guessed() {
    let mut world = MovementWorld(Some(987_654));
    let mut component = blink_component(&mut world, false);
    deliver(&mut component, &mut world, PULSE);
    let state = blink_state(&component);
    assert_eq!(state.kind, StateKind::Blink { frame: 987_654 });
    assert_eq!(state.activation, 0);
    assert!(!state.active);

    world.0 = None;
    deliver(&mut component, &mut world, PULSE);
    let snapshot = component.snapshot().unwrap();
    assert_eq!(
        snapshot.instances[&1].states[&6].kind,
        StateKind::Blink { frame: 987_654 }
    );
    assert!(matches!(
        snapshot.diagnostics.as_slice(),
        [Diagnostic {
            issue: Issue::UnsupportedField("owner movement frame"),
            ..
        }]
    ));
}

fn assert_blink_projection(component: &Component, frame: u32) {
    let codecs = CodecTable::client();
    let codec = codecs.codec("STU_99B885B8").unwrap();
    for unknowns in [Unknowns::Refuse, Unknowns::Tolerate] {
        let encoder = SnapshotEncoder::new(&component.graphs, &codecs).with_unknowns(unknowns);
        for view in [View::Owner, View::Observer] {
            let projected = encoder
                .project(component.snapshot().unwrap(), view)
                .unwrap();
            // Projected snapshots retain raw keys; encoding translates
            // them through the graph's compiled remote transport list.
            let payload = projected.state_payload(1, 6).unwrap();
            assert_eq!(payload["id"], Value::Integer(i64::from(frame)));
            for full in [false, true] {
                let mode = match view {
                    View::Owner => PayloadMode::Owner {
                        full,
                        frame_time: 0,
                        frame_ms: FRAME_MS as u32,
                    },
                    View::Observer => PayloadMode::Remote { full },
                };
                let bits = codec.payload(payload, mode).unwrap();
                match view {
                    View::Owner => assert_eq!(bits.bit_len(), 0),
                    View::Observer => {
                        assert_eq!(bits.bit_len(), 32);
                        assert_eq!(bits.as_bytes(), frame.to_le_bytes());
                    }
                }
            }
        }
    }
}

#[test]
fn blink_projects_the_same_native_stamp_for_strict_and_tolerant_observers_only() {
    let mut world = MovementWorld(Some(0x8765_4321));
    let mut component = blink_component(&mut world, true);
    assert_blink_projection(&component, 0);
    deliver(&mut component, &mut world, PULSE);
    assert_blink_projection(&component, 0x8765_4321);
    let activation = blink_state(&component).activation;
    deliver(&mut component, &mut world, PULSE);
    assert_eq!(blink_state(&component).activation, activation);
    assert_blink_projection(&component, 0x8765_4321);

    deliver(&mut component, &mut world, ABORT);
    assert_eq!(
        blink_state(&component).kind,
        StateKind::Blink { frame: 0x8765_4321 }
    );
    world.0 = Some(0x7654_3210);
    deliver(&mut component, &mut world, PULSE);
    assert!(!blink_state(&component).active);
    assert_eq!(blink_state(&component).activation, activation);
    deliver(&mut component, &mut world, BEGIN);
    assert_eq!(blink_state(&component).activation, activation + 1);
    assert_blink_projection(&component, 0x7654_3210);
}
