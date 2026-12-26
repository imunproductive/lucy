//! The volumes and server placeables build 104319 derives per map
//! (`game_map_areas_174.json`).

use std::collections::BTreeMap;

/// `0FA8`'s team variable v1777 (`0x06F1`) in a placeable's overrides.
const WALL_TEAM: &str = "0x0D800000000006F1";

/// The team walls (server placeables running `0FA8`) are definitions `1C90`
/// and `1C91` only, 263 and 264 of them on 24 map records (13 each on
/// Watchpoint: Gibraltar), each with its model's one mesh, a box of 12
/// triangles: `1C90`'s stops the team 0 mover alone (mask 0x88, team proxy
/// 0x08) and `1C91`'s team 1's (0x90, 0x10), and a wall's `0FA8` override
/// of v1777, where it has one, names that same team. Upstream's
/// `ROOM_BARRIER_TEAMS` (leafall903/ORPHEUS `tools/extract_game_maps.py`)
/// gives the definitions the same teams.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-game <install>)"]
fn team_walls_stop_the_team_their_definition_and_script_name() {
    let table = lucy_testkit::runtime_json("data/game_map_areas_174.json");
    let models = table["models"].as_object().unwrap();
    let mut walls: BTreeMap<&str, usize> = BTreeMap::new();
    let mut maps = 0;
    let mut collisionless_visuals: BTreeMap<&str, usize> = BTreeMap::new();
    for (key, map) in table["maps"].as_object().unwrap() {
        let mut on_map = BTreeMap::new();
        for placeable in map["server_placeables"].as_array().into_iter().flatten() {
            let definition = placeable["definition"].as_str().unwrap();
            let runs_wall_graph = ["overrides", "extra"].iter().any(|list| {
                placeable["script"][list]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|binding| binding["graph"] == 0x0FA8)
            });
            let variant = placeable["model_look"]
                .as_str()
                .map(|look| format!("{definition}/{look}"));
            let collision = models
                .get(variant.as_deref().unwrap_or(definition))
                .and_then(|shapes| shapes.as_array());
            // A state-placed model needs each transform field even with
            // no collision, including Volskaya's two component-39 visuals.
            let needs_transform = collision.is_some() || placeable["state_placed"] == true;
            assert_eq!(
                needs_transform,
                placeable["rotation"].is_array(),
                "{key}: {definition}"
            );
            assert_eq!(
                needs_transform,
                placeable["scale"].is_array(),
                "{key}: {definition}"
            );
            if placeable["posed"] == true && collision.is_none_or(Vec::is_empty) {
                assert_eq!(placeable["state_placed"], true, "{key}: {definition}");
                *collisionless_visuals.entry(definition).or_insert(0) += 1;
            }
            if !runs_wall_graph {
                continue;
            }
            let (team, mask) = match definition {
                "0x0400000000001C90" => (0, 0x88),
                "0x0400000000001C91" => (1, 0x90),
                _ => panic!("{key}: team wall {definition}"),
            };
            *on_map.entry(definition).or_insert(0) += 1;
            let Some([mesh]) = collision.map(Vec::as_slice) else {
                panic!("{key}: {definition}: {collision:?}");
            };
            assert_eq!(mesh["kind"], "mesh");
            assert_eq!(mesh["mask"], mask);
            let triangles = mesh["triangles"].as_array().unwrap();
            assert_eq!(triangles.len(), 12);
            assert!(triangles.iter().all(|triangle| triangle[6] == mask));
            for binding in placeable["script"]["overrides"].as_array().unwrap() {
                for entry in binding["m_1EB5A024"].as_array().into_iter().flatten() {
                    if entry["m_0D09D2D9"] == WALL_TEAM {
                        assert_eq!(entry["m_value"]["m_6CE7A900"], team, "{key}: {definition}");
                    }
                }
            }
        }
        if key == "0x0800000000000184" {
            assert_eq!(on_map.values().collect::<Vec<_>>(), [&13, &13]);
        }
        maps += usize::from(!on_map.is_empty());
        for (definition, count) in on_map {
            *walls.entry(definition).or_insert(0) += count;
        }
    }
    // The build has 97 collision-less component-39 placements across 13
    // definitions; none may lose its create-time placement metadata.
    assert_eq!(collisionless_visuals.values().sum::<usize>(), 97);
    assert_eq!(
        collisionless_visuals,
        BTreeMap::from([
            ("0x0400000000003A1D", 48),
            ("0x04000000000015EE", 18),
            ("0x0400000000000434", 8),
            ("0x04000000000020EE", 4),
            ("0x04000000000022E3", 4),
            ("0x040000000000229D", 4),
            ("0x04000000000002ED", 2),
            ("0x040000000000211B", 2),
            ("0x0400000000001BD4", 2),
            ("0x0400000000002519", 2),
            ("0x0400000000000433", 1),
            ("0x0400000000000A9A", 1),
            ("0x04000000000009BF", 1),
        ])
    );
    assert_eq!(maps, 24);
    assert_eq!(
        walls,
        BTreeMap::from([("0x0400000000001C90", 263), ("0x0400000000001C91", 264)])
    );
}

/// The payloads' tracks, their waypoints in order, each segment's stored
/// length (refs `Payloads.md` §4): King's Row's payload 655 has 20 over
/// 185.0 m with the barriers at 8.1 m (its unlock run's end) and 114.7 m
/// (its first checkpoint); Dorado's is 268.38 m with four.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-game <install>)"]
fn payloads_have_their_tracks_and_barriers() {
    let table = lucy_testkit::runtime_json("data/game_map_areas_174.json");
    let track = |map: &str| {
        let tracks: Vec<_> = table["maps"][map]["server_placeables"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|placeable| placeable["posed"] == true)
            .filter_map(|placeable| Some((&placeable["placeable"], placeable["track"].as_array()?)))
            .collect();
        let [(payload, track)] = tracks[..] else {
            panic!("{map}: {tracks:?}");
        };
        let mut distance = 0.0;
        let mut barriers = Vec::new();
        for waypoint in track {
            if waypoint["barrier"] == true {
                barriers.push((distance * 10.0_f64).round() / 10.0);
            }
            distance += waypoint["length"].as_f64().unwrap_or(0.0);
        }
        (payload.as_u64().unwrap(), track.len(), barriers, distance)
    };
    let (payload, waypoints, barriers, length) = track("0x08000000000000D4");
    assert_eq!((payload, waypoints), (655, 20));
    assert_eq!(barriers, [8.1, 114.7]);
    assert!((length - 185.02).abs() < 0.01, "{length}");
    let (_, _, barriers, length) = track("0x08000000000002C3");
    assert_eq!(barriers, [86.3, 182.6, 199.2, 211.5]);
    assert!((length - 268.38).abs() < 0.01, "{length}");
}

/// Every spawn door in use opens: each placed door (graph `0D32` on a
/// definition with component 39) whose model has shapes on animated nodes
/// has its open clip, on every map.
#[test]
#[ignore = "requires the derived 104319 data"]
fn every_placed_door_has_its_open_clip() {
    let areas = lucy_testkit::runtime_json("data/game_map_areas_174.json");
    let mut doors = 0;
    let mut shut = std::collections::BTreeSet::new();
    for (map, map_areas) in areas["maps"].as_object().unwrap() {
        for placed in map_areas["server_placeables"].as_array().unwrap() {
            let runs_door = ["overrides", "extra"]
                .iter()
                .filter_map(|list| placed["script"][list].as_array())
                .flatten()
                .any(|binding| binding["graph"] == 0x0D32);
            if !runs_door || placed["posed"] != true {
                continue;
            }
            let definition = placed["definition"].as_str().unwrap();
            let model = match placed["model_look"].as_str() {
                Some(look) => format!("{definition}/{look}"),
                None => definition.to_owned(),
            };
            let moves = ["models", "query_models"]
                .iter()
                .filter_map(|table| areas[table][&model].as_array())
                .flatten()
                .any(|shape| shape["category"] == 0x1000 && shape["node"].is_number());
            if !moves {
                continue;
            }
            doors += 1;
            let open = areas["door_animations"][definition]["open"]["tracks"].as_array();
            if open.is_none_or(Vec::is_empty) {
                shut.insert((map.clone(), definition.to_owned()));
            }
        }
    }
    assert!(doors > 100, "{doors} doors");
    assert!(shut.is_empty(), "doors without an open clip: {shut:?}");
}
