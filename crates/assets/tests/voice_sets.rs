//! The voice sets derived from the install: the bots' pain lines and Soldier:
//! 76's communication wheel lines, as read from their `05F` and `078` assets.

use serde_json::{Value, json};

fn derived() -> Value {
    lucy_testkit::runtime_json("data/game_voice_sets_174.json")
}

/// Roadhog's `000D` line `7538`, which he once said alone at a match's
/// start, is a reply: one of his four alternatives for turn 2 of
/// conversation `02F0`, which Junkrat opens. A conversation names its lines
/// and each of those lines names the conversation, all 953 of them; of
/// `000D`'s 1,124 lines 770 belong to one, of `002C`'s 271 (respawn) and
/// `0013`'s 101 none.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-game <install>)"]
fn conversations_and_their_lines_name_each_other() {
    use std::collections::BTreeSet;

    let voice = derived();
    let line = |key: u64, turn: u64| json!({"key": format!("0x{key:016X}"), "turn": turn});
    assert_eq!(
        voice["conversations"]["0x0F300000000002F0"],
        json!({
            "stimulus": "0x0EE000000000000D",
            "lines": [
                line(0x0760_0000_0000_7517, 1),
                line(0x0760_0000_0000_764d, 1),
                line(0x0760_0000_0000_7728, 1),
                line(0x0760_0000_0000_7538, 2),
                line(0x0760_0000_0000_7539, 2),
                line(0x0760_0000_0000_76a2, 2),
                line(0x0760_0000_0000_76a3, 2),
            ],
        })
    );
    let roadhog = &voice["sets"]["0x07A0000000000053"]["0x0EE000000000000D"]["lines"];
    assert_eq!(
        roadhog[0],
        json!({"key": "0x0760000000007538", "ms": 1365, "conversations": ["0x0F300000000002F0"]})
    );
    assert!(
        roadhog
            .as_array()
            .unwrap()
            .contains(&json!({"key": "0x07600000000075E4", "ms": 2129, "weight": 0.3}))
    );

    let (mut keys, mut from_lines) = (BTreeSet::new(), BTreeSet::new());
    let mut counts = [(0, 0); 3];
    for stimuli in voice["sets"].as_object().unwrap().values() {
        for (stimulus, record) in stimuli.as_object().unwrap() {
            for line in record["lines"].as_array().unwrap() {
                let key = line["key"].as_str().unwrap();
                keys.insert(key);
                let conversations = line["conversations"].as_array();
                for conversation in conversations.into_iter().flatten() {
                    from_lines.insert((conversation.as_str().unwrap(), key));
                }
                let counted = ["000D", "002C", "0013"]
                    .iter()
                    .position(|index| stimulus.ends_with(index));
                if let Some(counted) = counted {
                    counts[counted].0 += 1;
                    counts[counted].1 += u32::from(conversations.is_some());
                }
            }
        }
    }
    assert_eq!(counts, [(1124, 770), (271, 0), (101, 0)]);
    let conversations = voice["conversations"].as_object().unwrap();
    assert_eq!(conversations.len(), 953);
    let from_conversations: BTreeSet<_> = conversations
        .iter()
        .flat_map(|(guid, conversation)| {
            let lines = conversation["lines"].as_array().unwrap();
            lines
                .iter()
                .map(move |line| (guid.as_str(), line["key"].as_str().unwrap()))
        })
        .filter(|(_, key)| keys.contains(key))
        .collect();
    assert_eq!(from_lines, from_conversations);
}

/// The Practice Range bots share voice set `011D`, whose stimulus `0004`
/// ("PnSvr") answers criteria `0609` with ten lines, each "not `191E`";
/// Soldier: 76's `0056` answers the wheel's Hello (`0AEB`) with three lines,
/// heard within 35 m and with no cooldown. The entity Moira's Fade makes
/// (`1ED3`) has her voice, the mode entity (`16B2`) the announcer's.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-game <install>)"]
fn bodies_name_their_voice_sets_and_the_sets_their_lines() {
    let sets = derived();
    let bots = "0x07A000000000011D";
    for body in [
        "0x0400000000001403",
        "0x040000000000143E",
        "0x04000000000014ED",
    ] {
        assert_eq!(sets["bodies"][body], json!(bots), "{body}");
    }
    assert_eq!(
        sets["bodies"]["0x04000000000003CF"],
        json!("0x07A0000000000056")
    );
    assert_eq!(
        sets["bodies"]["0x0400000000001ED3"],
        sets["bodies"]["0x0400000000001C46"]
    );
    assert_eq!(
        sets["bodies"]["0x04000000000016B2"],
        json!("0x07A000000000001D")
    );
    let severe = &sets["sets"][bots]["0x0EE0000000000004"];
    assert_eq!(
        severe["criteria"],
        json!({"statescript": "0x0D80000000000609", "not": false})
    );
    assert_eq!(
        (
            &severe["cooldown"],
            &severe["cooldown_max"],
            &severe["radius"]
        ),
        (&json!(0.5), &json!(1.0), &json!(35.0))
    );
    let keys: Vec<&str> = severe["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| {
            assert_eq!(
                line["criteria"],
                json!({"statescript": "0x0D8000000000191E", "not": true})
            );
            line["key"].as_str().unwrap()
        })
        .collect();
    assert_eq!(
        keys,
        [
            "0x076000000000000B",
            "0x076000000000000C",
            "0x076000000000000D",
            "0x076000000000000E",
            "0x076000000000000F",
            "0x0760000000000059",
            "0x076000000000005A",
            "0x076000000000005B",
            "0x076000000000005C",
            "0x076000000000005D",
        ]
    );
    let hello = &sets["sets"]["0x07A0000000000056"]["0x0EE00000000001CF"];
    assert_eq!(
        hello,
        &json!({
            "criteria": {"statescript": "0x0D80000000000AEB", "not": false},
            "cooldown": 0.0,
            "cooldown_max": 0.0,
            "radius": 35.0,
            "lines": [
                {"key": "0x0760000000006F78", "ms": 746},
                {"key": "0x0760000000007F02", "ms": 872},
                {"key": "0x0760000000007F03", "ms": 947},
            ],
        })
    );
}
