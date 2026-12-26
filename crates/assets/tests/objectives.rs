//! The objectives' component data derived from the install
//! (`data/game_objectives_174.json`).

use std::sync::LazyLock;

use serde_json::Value;

/// The derivation's output, read once per test.
static DERIVED: LazyLock<Value> =
    LazyLock::new(|| lucy_testkit::runtime_json("data/game_objectives_174.json"));

fn derived() -> &'static Value {
    &DERIVED
}

const ANUBIS: &str = "0x080000000000005B";
const KINGS_ROW: &str = "0x08000000000000D4";
const HANAMURA: &str = "0x0800000000000165";
const NEPAL: &str = "0x08000000000004B7";

fn map(key: &str) -> &'static Value {
    &derived()["maps"][key]
}

/// (placeable, capture s, decay s, boxes) of each point of a map.
fn points(key: &str) -> Vec<(u64, f64, f64, usize)> {
    map(key)["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| {
            (
                point["placeable"].as_u64().unwrap(),
                point["capture"].as_f64().unwrap(),
                point["decay"].as_f64().unwrap(),
                point["boxes"].as_array().unwrap().len(),
            )
        })
        .collect()
}

/// The sided modes' points: their 0E8E base times and box counts (refs
/// `CaptureAreas.md` §2): Anubis and Hanamura A 30 s, B 18 s with a 22 s
/// decay, King's Row's A 32 s.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-game <install>)"]
fn sided_points_have_their_times_and_boxes() {
    assert_eq!(points(ANUBIS), [(818, 30.0, 30.0, 3), (843, 18.0, 22.0, 3)]);
    assert_eq!(
        points(HANAMURA),
        [(487, 30.0, 30.0, 3), (1034, 18.0, 22.0, 3)]
    );
    assert_eq!(points(KINGS_ROW), [(1182, 32.0, 32.0, 1)]);
}

/// Control: Nepal's points keep 0E8E's default times (1 s, scaled by the
/// mode's rates) and have 2, 7 and 1 boxes.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-game <install>)"]
fn control_points_keep_the_default_times() {
    assert_eq!(
        points(NEPAL),
        [
            (1207, 1.0, 1.0, 2),
            (2556, 1.0, 1.0, 7),
            (2887, 1.0, 1.0, 1)
        ]
    );
}

/// Every map's capture points have their data.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-game <install>)"]
fn every_map_has_its_points_data() {
    let failed: Vec<&String> = derived()["maps"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, map)| map.get("error").is_some())
        .map(|(key, _)| key)
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
}
