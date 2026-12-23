//! `VoiceStimulus` states (`STU_40E05F6B`): when their line starts and when
//! they finish (the client's `0x7FF789C53F70` and `0x7FF789C54090`).

use super::*;

const STIMULUS: u64 = 0x0ee0_0000_0000_08d6;

/// Answers every line with the same length and keeps what was asked.
struct Voices {
    seconds: Option<f64>,
    asked: Vec<VoiceRequest>,
}

impl World for Voices {
    fn voice_stimulus(&mut self, _site: Site, request: VoiceRequest) -> Option<f64> {
        self.asked.push(request);
        self.seconds
    }
}

/// A state that starts its line 0.1 s after its begin, with a margin of
/// 0.25 s. Entity variables: 100 when the line starts, 101 when the state
/// finishes; instance variable 102 takes the line's length.
fn speaker(networked: bool) -> Store {
    let mut state = node(
        1,
        "STU_40E05F6B",
        Some(0),
        json!({
            "m_stimulus": {"$": "STUConfigVarVoiceStimulus",
                "m_voiceStimulus": "0x0EE00000000008D6"},
            "m_targets": {"$": "STU_B5A0CAF0"},
            "m_B0263D2D": 0.1,
            "m_E0E02BD4": 0.25,
            "m_73F1803C": var(102, false),
            "m_0687866A": plug(&[(2, "m_inPlug")], &[]),
            "m_onFinishedPlug": plug(&[(3, "m_inPlug")], &[]),
        }),
    );
    state["server_only"] = json!(!networked);
    Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            state,
            set_entity(2, 100, json!(1)),
            set_entity(3, 101, json!(1)),
        ],
        json!([1]),
        json!([0]),
    )]))
}

/// The frames after the begin at which the line was asked for, `100` and
/// `101` were set and the state went off.
fn run(networked: bool, seconds: Option<f64>) -> (Voices, [Option<u32>; 4], Component) {
    let mut world = Voices {
        seconds,
        asked: Vec::new(),
    };
    let mut component = start(speaker(networked), 1000, &mut world);
    let mut frames = [None; 4];
    for frame in 0..100 {
        if frame > 0 {
            component.advance_frame(1000 + frame, &mut world).unwrap();
        }
        let snapshot = component.snapshot().unwrap();
        let now = [
            !world.asked.is_empty(),
            snapshot.variables.contains_key(&100),
            snapshot.variables.contains_key(&101),
            active(snapshot, 1).is_empty(),
        ];
        for (first, now) in frames.iter_mut().zip(now) {
            if now && first.is_none() {
                *first = Some(frame);
            }
        }
    }
    (world, frames, component)
}

/// The line starts when the delay is up (0.1 s: in the 6th frame, 96 to
/// 111 ms), and the state finishes once the line (0.53 s) and the margin
/// (0.25 s) are over: at 880 ms, in the 55th. A networked state is timed as
/// a server-only one is.
#[test]
fn a_voice_state_finishes_when_its_line_and_the_margin_are_over() {
    for networked in [false, true] {
        let (world, frames, component) = run(networked, Some(0.53));
        assert_eq!(frames, [Some(6), Some(6), Some(55), Some(55)]);
        assert_eq!(
            world.asked,
            [VoiceRequest {
                stimulus: STIMULUS,
                targets: vec![0xa000_0101],
                audience: None,
                tick: 1006,
                server_only: !networked,
            }]
        );
        assert_eq!(
            component.snapshot().unwrap().instances[&1].variables[&102],
            Value::Float(0.78)
        );
    }
}

/// With no line the state finishes when more than the margin has passed:
/// at 351 ms, in the 21st frame. Nothing says that a line started.
#[test]
fn a_voice_state_without_a_line_finishes_after_the_margin() {
    let (world, frames, _) = run(true, None);
    assert_eq!(frames, [Some(6), None, Some(21), Some(21)]);
    assert_eq!(world.asked.len(), 1);
}

/// A state that ends before its delay is up asks for no line.
#[test]
fn a_voice_state_ended_in_its_delay_starts_no_line() {
    let mut world = Voices {
        seconds: Some(0.53),
        asked: Vec::new(),
    };
    let mut component = start(speaker(true), 1000, &mut world);
    component.advance_frame(1005, &mut world).unwrap();
    assert!(component.end_state(1, 0, false, &mut world).unwrap());
    for frame in 1006..1100 {
        component.advance_frame(frame, &mut world).unwrap();
    }
    assert_eq!(world.asked, []);
}
