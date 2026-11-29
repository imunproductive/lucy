//! The body and mode values derived from the install equal the values the
//! Python reference hard-coded from the same assets.

use serde_json::{Value, json};

fn derived(path: &str) -> Value {
    lucy_testkit::runtime_json(path)
}

/// combat.py `EYE` and `EYE_CROUCHED`: Soldier: 76's `03CF.003` eyes; every
/// body, each hero's among them, crouches to a lower eye.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-game <install>)"]
fn eyes_match_the_python_reference() {
    let eyes = derived("data/game_eyes_174.json");
    assert_eq!(
        eyes["0x04000000000003CF"],
        json!({"name": "Soldier: 76", "eye": 1.55, "eye_crouched": 1.085})
    );
    // A body without a first-person component: the type's defaults, combat.py
    // `EYE` and `EYE_CROUCHED_DEFAULT`.
    assert_eq!(eyes["0x040000000000143E"]["eye"], json!(1.55));
    assert_eq!(eyes["0x040000000000143E"]["eye_crouched"], json!(1.15));
    for (body, eye) in eyes.as_object().unwrap() {
        let standing = eye["eye"].as_f64().unwrap();
        let crouched = eye["eye_crouched"].as_f64().unwrap();
        assert!(0.0 < crouched && crouched <= standing, "{body} {eye}");
    }
}

/// combat.py `RESPAWN` (`0F4A` and `0EC2` send 06FD.025 {10}) and
/// `PRACTICE_RESPAWN` (`13C0` sends {3}).
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-game <install>)"]
fn respawns_match_the_python_reference() {
    let respawns = derived("data/game_respawns_174.json");
    for (mode, seconds) in [
        // 13C0
        ("0x0230000000000018", 3),
        ("0x023000000000005A", 3),
        // 0F4A's #20680
        ("0x0230000000000014", 10),
        ("0x0230000000000015", 10),
        ("0x0230000000000016", 10),
        // 0EC2
        ("0x0230000000000017", 10),
    ] {
        assert_eq!(respawns[mode], json!(seconds), "{mode}");
    }
}

/// projectiles.py `FIELD_ENTITY` and `FIELD_GRAPH`: the Biotic Field
/// `03DC.003`, which 0257's canister leaves, starts graph `0258`; the
/// entities volleys fly as their projectiles start theirs: Moira's Biotic
/// Orbs (`10E4` rid18 and rid19) `10FF` and `1100`.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-game <install>)"]
fn the_spawned_entities_start_their_graphs() {
    let spawns = derived("data/game_spawns_174.json");
    assert_eq!(spawns["0x04000000000003DC"], json!({"graphs": [0x0258]}));
    assert_eq!(spawns["0x0400000000001E60"], json!({"graphs": [0x10FF]}));
    assert_eq!(spawns["0x0400000000001E61"], json!({"graphs": [0x1100]}));
}

/// Created bodies must use their own components, not Soldier's fallback.
/// Non-physical actors must not acquire an invented mover/eye record.
#[test]
#[ignore = "requires an Overwatch 1.74 install"]
fn referenced_actor_physics_catalogs_match_their_components() {
    use lucy_stu::{Types, Value as StuValue};
    let install = lucy_assets::Install::open(&lucy_testkit::game_dir(), "enUS").unwrap();
    let movers = derived("data/game_movers_174.json");
    let eyes = derived("data/game_eyes_174.json");
    // D.Va's separate mech, Soldier's Biotic Field, and the map actors
    // 1735/19CF are not playable-hero catalog bodies. The map actors were
    // the first two movers added beyond the Python extractor's domain.
    for body in [
        0x0400_0000_0000_0407,
        0x0400_0000_0000_03dc,
        0x0400_0000_0000_1735,
        0x0400_0000_0000_19cf,
    ] {
        let key = format!("0x{body:016X}");
        let asset = install.stu(body).unwrap();
        for (class, table, fields) in [
            (
                0x6efd_bd73,
                &movers,
                &[
                    ("m_1972C687", "stand_height"),
                    ("m_7A70E3E3", "stand_radius"),
                    ("m_CFD3E635", "run_forward"),
                ][..],
            ),
            (
                0x9d28_963f,
                &eyes,
                &[("m_E29993A5", "eye"), ("m_816B830F", "eye_crouched")][..],
            ),
        ] {
            let component = asset
                .instances
                .iter()
                .flatten()
                .find(|component| component.class == class);
            let Some(component) = component else {
                assert!(
                    table.get(&key).is_none(),
                    "{key}: invented {class:X} record"
                );
                continue;
            };
            assert!(table.get(&key).is_some(), "{key}: missing {class:X} record");
            for &(source, output) in fields {
                let value = component
                    .get(source)
                    .or_else(|| {
                        Types::get()
                            .field_named(class, source)
                            .map(|field| &field.default)
                    })
                    .unwrap();
                let StuValue::Float(value) = value else {
                    panic!("{key} {source}: {value:?}");
                };
                // Match DataTool's shortest f32 spelling, not its binary
                // widening to f64 (the catalog's documented format).
                let expected: f64 = (*value as f32).to_string().parse().unwrap();
                assert_eq!(
                    table[key.as_str()][output],
                    json!(expected),
                    "{key} {source}"
                );
            }
        }
    }
}
