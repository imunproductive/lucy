use super::*;
use crate::{
    codecs::CodecTable,
    snapshot::{SnapshotEncoder, View},
};
use lucy_physics::mover::recorder::{Recording, RewindConfig};

const BEGIN: u64 = 0x0240_0000_0000_0001;
const STOP_RECORDER: u64 = 0x0240_0000_0000_0002;

fn recall_component() -> Component {
    // The actual 001A native classes, handle #72A3, entry #7125=3,
    // and windup -> rewind edge. No movement samples are synthesized by
    // this VM fixture: the physical mover owns and validates its recorder.
    let mut fixture = graph(
        0x001a,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({
                    "m_outPlug":plug(&[(5,"m_beginPlug"),(6,"m_inPlug")], &[])
                }),
            ),
            node(
                1,
                "STU_41B3FC2B",
                Some(0),
                json!({
                    "m_6B5DA460":var(7125,false), "m_FAF3B2D3":0.9,
                    "m_57EB3097":0.1, "m_001619B6":0.1, "m_9B27B995":0.0,
                    "m_609E2FBF":var(29347,true), "m_DB02E9FF":3
                }),
            ),
            node(2, "STUStatescriptStateStack", Some(1), json!({})),
            node(3, "STUStatescriptStateStack", Some(2), json!({})),
            node(
                4,
                "STU_54FEB21C",
                Some(3),
                json!({
                    "m_C7A42E2A":var(0x18b,false),
                    "m_onEndPlug":plug(&[(1,"m_beginPlug")], &[])
                }),
            ),
            node(
                5,
                "STU_CF950CB5",
                Some(4),
                json!({
                    "m_9943A997":10.0,"m_4EBED643":10.0,"m_1DEF59FA":var(29347,true)
                }),
            ),
            node(
                6,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(7125,false),"m_value":3
                }),
            ),
            node(
                7,
                "STUStatescriptEntryGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":format!("0x{BEGIN:016X}")},
                    "m_outPlug":plug(&[(4,"m_beginPlug")], &[])
                }),
            ),
            node(
                8,
                "STUStatescriptEntryGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":format!("0x{STOP_RECORDER:016X}")},
                    "m_outPlug":plug(&[(5,ABORT_PLUG)], &[])
                }),
            ),
        ],
        json!([1, 2, 3, 4, 5]),
        json!([0, 7, 8]),
    );
    // The remote-sync list contains node positions, not raw state indices:
    // Recall's rewind is node 1 / state 0. The generic helper leaves it empty.
    fixture["remote"] = json!([1]);
    Component::start(
        Arc::new(store(vec![fixture])),
        0xa000_0101,
        Variables::new(),
        vec![Root::new(1, 0x001a)],
        400,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap()
}

#[test]
fn recall_recorder_publishes_a_live_kind_two_handle_and_its_authored_sampling() {
    let mut component = recall_component();
    let identity = match component.take_motions().as_slice() {
        [Motion::Record { key, config }] => {
            assert_eq!(
                *config,
                Recording {
                    seconds: 10.0,
                    rate: 10.0
                }
            );
            assert_eq!(
                (key.instance, key.raw_state, key.node_rid, key.activation),
                (1, 4, 5, 1)
            );
            *key
        }
        motions => panic!("{motions:?}"),
    };
    let handle = |component: &Component| {
        component.resolved_variable(
            1,
            Variable {
                scope: Scope::Entity,
                id: 29347,
            },
        )
    };
    let recorder = Some(Value::Handle {
        kind: 2,
        instance: 1,
        state: 4,
        extra: 0,
    });
    assert_eq!(handle(&component), recorder);
    component
        .queue_message(1, STOP_RECORDER, Variables::new())
        .unwrap();
    component.run_now(&mut EmptyWorld).unwrap();
    // The state's end leaves the recording and its handle alone; the
    // recording goes with its instance.
    assert!(!component.snapshot().unwrap().instances[&1].states[&4].active);
    assert_eq!(handle(&component), recorder);
    assert_eq!(component.take_motions(), []);
    component.destroy_instance(1, &mut EmptyWorld).unwrap();
    assert_eq!(
        component.take_motions(),
        [Motion::EndRecord { key: identity }]
    );
}

#[test]
fn recall_preserves_windup_then_eased_rewind_and_sends_no_guessed_copy_window() {
    let mut component = recall_component();
    component.take_motions();
    component.queue_message(1, BEGIN, Variables::new()).unwrap();
    component.run_now(&mut EmptyWorld).unwrap();
    let motions = component.take_motions();
    let snapshot = component.snapshot().unwrap();
    assert!(!snapshot.instances[&1].states[&3].active);
    assert!(snapshot.instances[&1].states[&0].active);
    assert_eq!(
        snapshot.instances[&1].states[&0].kind,
        StateKind::Rewind {
            end_ms: 7300,
            frames: 0
        }
    );
    assert_eq!(
        component.resolved_variable(
            1,
            Variable {
                scope: Scope::Instance,
                id: 0x18b
            }
        ),
        Some(Value::Bool(true))
    );
    assert!(matches!(motions.as_slice(), [Motion::Rewind { config, .. }]
        if *config == (RewindConfig { seconds:3.0, duration:0.9, blend_in:0.1,
            blend_out:0.1, smoothing:0.0, curve:3 })));
    // Native owner +970=0 retains real samples. Remote sync still carries
    // the same end/copy-window fields, although observers do not execute
    // the possessed-body-only native rewind.
    let codecs = CodecTable::client();
    for view in [View::Owner, View::Observer] {
        let projected = SnapshotEncoder::new(&component.graphs, &codecs)
            .project(snapshot, view)
            .unwrap();
        let payload = projected
            .state_payload(1, 0)
            .expect("the rewind is networked for the owner and remote-synced for observers");
        assert_eq!(payload["end"], Value::Integer(7300));
        assert_eq!(payload["frames"], Value::Integer(0));
    }
    // advance_frame drains through frame_start + 16 - 1, not just its
    // start: frame455 ends7295 < 7300; frame456 includes the7300 timer.
    component.advance_frame(455, &mut EmptyWorld).unwrap();
    assert!(component.snapshot().unwrap().instances[&1].states[&0].active);
    component.advance_frame(456, &mut EmptyWorld).unwrap();
    assert!(!component.snapshot().unwrap().instances[&1].states[&0].active);
    assert_eq!(
        component.take_motions(),
        vec![Motion::EndRewind { seconds: 3.0 }]
    );
}

#[test]
fn recall_end_reevaluates_the_authored_lookback_instead_of_reusing_its_begin_block() {
    let mut component = recall_component();
    component.take_motions();
    component.begin_state(1, 0, &mut EmptyWorld).unwrap();
    assert!(matches!(
        component.take_motions().as_slice(),
        [Motion::Rewind {
            config: RewindConfig { seconds: 3.0, .. },
            ..
        }]
    ));
    component
        .set_instance_variable(1, 7125, Value::Integer(0), &mut EmptyWorld)
        .unwrap();
    component.end_state(1, 0, false, &mut EmptyWorld).unwrap();
    assert_eq!(
        component.take_motions(),
        [Motion::EndRewind { seconds: 0.0 }]
    );
}
