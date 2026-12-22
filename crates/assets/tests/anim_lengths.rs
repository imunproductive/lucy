//! The animation lengths derived from the install
//! (`data/game_anim_lengths_174.json`).

use std::collections::BTreeSet;

use serde_json::{Value, json};

fn derived() -> Value {
    assert_eq!(
        lucy_testkit::derived_outputs("game_anim_lengths"),
        ["data/game_anim_lengths_174.json"]
    );
    lucy_testkit::runtime_json("data/game_anim_lengths_174.json")
}

/// Every hero and bot body, and every body a graph creates that has a
/// model with one, names one blend tree set, whose every alias is listed
/// (empty when its length can't be read). The common graph `02C5`
/// (node 51) plays alias `0C8:043C` with no authored length: on Reaper
/// (`0022.003`, set `0007.021`) a leaf of 4.77 s for every category, while
/// Soldier: 76's set (`011C.021`) doesn't list the alias.
/// The Training Bot's alias `0451` (graph `0BA8`'s reset) is 2.67 s
/// through a selector that inherits, so it is listed for no category and
/// for each category of the install, without `any`. The hero and bot
/// bodies' eight authored scalar tracks are constant 0; absent tracks mean
/// native 0.
/// The 292 emotes' sets are listed too (none is a
/// body's): Soldier: 76's default emote (`0250.0904`) plays `045C` from
/// `06AD.021` for 5 s.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-game <install>)"]
fn the_bodies_aliases_have_their_lengths() {
    let file = derived();
    let bodies = file["bodies"].as_object().unwrap();
    // The 38 hero and bot bodies and the 51 created definitions with a set:
    // the 50 `game_model_pose_174.json` lists with the same one, and `2903`
    // (Torbjörn's Molten Core on the ground), which it doesn't list.
    assert_eq!(bodies.len(), 38 + 51);
    let sets = file["sets"].as_object().unwrap();
    assert_eq!(sets.len(), 77 + 292);
    let set = |body: &str| &sets[bodies[body].as_str().unwrap()];
    assert_eq!(bodies["0x04000000000003CF"], json!("0x004000000000011C"));
    let soldier = set("0x04000000000003CF").as_object().unwrap();
    assert_eq!(soldier.len(), 67);
    assert!(soldier.get("0x0C8000000000043C").is_none());
    assert!(soldier.get("0x0C8000000000045C").is_none());
    assert_eq!(
        sets["0x00400000000006AD"]["0x0C8000000000045C"],
        json!({
            "lengths": {"any": 5.0000005},
            "samples": {"any": {"looping": false, "named": null}}
        })
    );
    assert_eq!(bodies["0x0400000000000022"], json!("0x0040000000000007"));
    assert_eq!(
        set("0x0400000000000022")["0x0C8000000000043C"]["lengths"],
        json!({"any": 4.766667})
    );
    // Ball's roll-entry state 1203/25 selects category006E through a
    // pass-through node below the compiled selector, then starts its
    // untimed closed-pose state24 when this native0.6s clip finishes.
    assert_eq!(
        set("0x040000000000200B")["0x0C800000000005A5"]["lengths"]["0x028000000000006E"],
        json!(0.6)
    );
    let reset = set("0x0400000000001403")["0x0C80000000000451"]["lengths"]
        .as_object()
        .unwrap();
    assert!(reset.len() > 100, "{}", reset.len());
    assert!(!reset.contains_key("any"));
    assert!(reset.values().all(|seconds| *seconds == json!(2.6666667)));
    assert_eq!(reset["0x0000000000000000"], json!(2.6666667));
    // D.Va's mech has a set of its own, not her pilot's (048A).
    assert_eq!(bodies["0x0400000000000407"], json!("0x0040000000000282"));
    let heroes = lucy_testkit::runtime_json("data/game_heroes_174.json");
    let bots = lucy_testkit::runtime_json("data/ai_spawners_174.json");
    let own: BTreeSet<_> = heroes
        .as_object()
        .unwrap()
        .values()
        .chain(bots["heroes"].as_object().unwrap().values())
        .map(|body| body["body"].as_str().unwrap())
        .collect();
    assert_eq!(own.len(), 38);
    let samples: Vec<_> = own
        .iter()
        .map(|body| &bodies[*body])
        .flat_map(|set| sets[set.as_str().unwrap()].as_object().unwrap().values())
        .filter_map(|alias| alias.get("samples"))
        .flat_map(|samples| samples.as_object().unwrap().values())
        .collect();
    // 6 of them through a selector's pass-through node: Ball's `05A5` for
    // category 006E, and body `2593`'s `0700` for four and any.
    assert_eq!(samples.len(), 21_776 + 6);
    let zero_scalar = json!({"times": [0.0], "values": [0.0]});
    let mut scalar_tracks = 0;
    for sample in samples {
        let fields = sample.as_object().expect("compiled body sample");
        if let Some(scalar) = fields.get("scalar") {
            assert_eq!(scalar, &zero_scalar);
            scalar_tracks += 1;
        }
    }
    assert_eq!(scalar_tracks, 8);
}
