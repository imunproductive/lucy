use super::*;
use lucy_content::maps::GameMap;

fn level(y: f64, size: f64, mask: u16) -> SceneTriangle {
    SceneTriangle {
        vertices: [[0.0, y, 0.0], [size, y, 0.0], [0.0, y, size]],
        mask,
        surface: 0,
    }
}

fn room(team: Option<u8>, centre: [f64; 3]) -> SpawnRoom {
    SpawnRoom {
        placeable: 1,
        team,
        boxes: vec![CaptureBox {
            centre,
            half: [5.0, 5.0, 5.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
        }],
    }
}

/// The highest large, level player-clip floor below the spawns is the
/// catch floor; small ledges, other masks, sloped faces and floors above
/// the spawns don't count.
#[test]
fn the_catch_floor_is_the_highest_large_level_clip_floor_below_the_spawns() {
    let mut sloped = level(-3.0, 40.0, WORLD_CLIP);
    sloped.vertices[1][1] = -2.0;
    let triangles = [
        level(-19.8, 200.0, WORLD_CLIP),
        level(-11.0, 30.0, WORLD_CLIP),
        level(-4.0, 5.0, WORLD_CLIP),
        level(-2.0, 40.0, 0x01),
        level(3.0, 40.0, WORLD_CLIP),
        sloped,
    ];
    assert_eq!(kill_height(&triangles, 0.0), Some(-11.0));
    assert_eq!(kill_height(&triangles[2..], 0.0), None);
    // The centre of a standing 2.0 m hero with a 0.5 m pogo: 1.25 m up.
    assert!(caught(-11.0, -9.70, 1.25));
    assert!(caught(-11.0, -10.75, 1.25));
    assert!(!caught(-11.0, -9.60, 1.25));
}

/// A room the map gives the team counts for it alone; a room without a
/// team belongs to the team whose current spawn point stands in it; a team
/// with no room has none to gate.
#[test]
fn spawn_rooms_belong_to_their_team_or_hold_its_spawn_point() {
    let map = GameMap::practice_range();
    let (spawn, _) = map.spawn_point_in(0, 0, SpawnChoice::First).unwrap();
    let away = [spawn[0] + 50.0, spawn[1], spawn[2]];
    let given = [room(Some(0), away)];
    assert_eq!(
        in_spawn_room(&given, &map, 0, SpawnChoice::First, away),
        Some(true)
    );
    assert_eq!(
        in_spawn_room(&given, &map, 0, SpawnChoice::First, spawn),
        Some(false)
    );
    assert_eq!(
        in_spawn_room(&given, &map, 1, SpawnChoice::First, away),
        None
    );
    let open = [room(None, spawn)];
    assert_eq!(
        in_spawn_room(&open, &map, 0, SpawnChoice::First, spawn),
        Some(true)
    );
    assert_eq!(
        in_spawn_room(&open, &map, 0, SpawnChoice::First, away),
        Some(false)
    );
}

/// The derived file: a map's rooms, damage areas, door barriers, the
/// placeables' models, team walls and kill volumes, and a map whose rooms'
/// derivation failed has no rooms. Damage areas of 100 and more kill, an
/// area of 0 doesn't; an area or server placeable with an identifier exists
/// only in the modes that list it; a placeable's model stands where the
/// map turns, scales and puts it, a team wall (graph `0FA8`) among them;
/// kill volumes exist in every mode.
#[test]
fn the_area_file_reads_rooms_damage_areas_placeables_kill_volumes_and_failures() {
    let data = MapAreaData::read(
        br#"{"maps": {
            "0x0800000000000001": {"spawn_rooms": [{"placeable": 126, "team": 0,
                "boxes": [{"centre": [0, 0, 0], "half": [1, 1, 1], "rotation": [0, 0, 0, 1]}]}],
                "placement_kill_plane": -50.0,
                "damage_areas": [
                    {"placeable": 700, "damage": 100.0, "placement_blocker": false,
                     "boxes": [{"centre": [0, -20, 0], "half": [10, 2, 10], "rotation": [0, 0, 0, 1]}]},
                    {"placeable": 701, "damage": 0.0, "placement_blocker": true,
                     "boxes": [{"centre": [0, 0, 0], "half": [1, 1, 1], "rotation": [0, 0, 0, 1]}]},
                    {"placeable": 702, "identifier": "0x0D80000000002962", "damage": 9999.0, "placement_blocker": true,
                     "boxes": [{"centre": [0, -40, 0], "half": [1, 1, 1], "rotation": [0, 0, 0, 1]}]}],
                "server_placeables": [{"placeable": 340, "definition": "0x0400000000001307",
                    "raycast_receiver": "0x0E9000000000002A",
                    "position": [1.5, 2, -3], "rotation": [0, 0, 0, 1], "scale": [2, 2, 2], "moving": true,
                    "idle": {"start": 15, "rate": 2.0},
                    "script": {"overrides": [{"graph": 246,
                    "m_1EB5A024": [], "m_75408640": 0}], "extra": []}},
                    {"placeable": 341, "definition": "0x0400000000001307", "identifier": "0x0D80000000002962",
                     "raycast_receiver": "0x0E9000000000002A",
                     "position": [5.0001, 0, 5], "rotation": [0, 0.7071068, 0, 0.7071068], "scale": [3, 3, 3],
                     "posed": true, "state_placed": true,
                     "script": {"overrides": [{"graph": 3378, "m_1EB5A024": [], "m_75408640": 0}]}},
                    {"placeable": 342, "definition": "0x0400000000001C90", "identifier": "0x0D80000000002962",
                     "position": [10, 0, 0], "rotation": [0, 0.7071068, 0, 0.7071068], "scale": [2, 1, 1],
                     "script": {"overrides": [{"graph": 4008, "m_1EB5A024": [], "m_75408640": 0}]}}],
                "entity_references": [
                    {"placeable": 340, "uuid": "12121212121212121212121212121212"},
                    {"placeable": 341, "identifier": "0x0D80000000002962",
                     "uuid": "d8b7cf602c9d5f47bdd8339f4c31581b"}],
                "kill_volumes": [{"centre": [10, -30, 0], "half": [20, 2, 5],
                    "rotation": [0, 0.7071068, 0, 0.7071068]}]},
            "0x0800000000000002": {"error": "a room's area is not a box"}
        },
        "models": {
            "0x0400000000001C90": [{"kind": "mesh", "category": 1, "mask": 136,
                "vertices": [[0, 0, 0], [1, 0, 0], [0, 2, 0]],
                "triangles": [[0, 1, 2, -1, -1, -1, 136, 0, 0]], "nodes": ""}],
            "0x0400000000001307": [{"kind": "capsule", "category": 128, "mask": 24, "material": 0, "surface_flags": 0,
                "a": [0, 0, 0], "b": [0, 1, 0], "radius": 0.25},
                {"kind": "sphere", "category": 4096, "mask": 24, "material": 0, "surface_flags": 0, "center": [0, 1, 0], "radius": 0.5,
                 "bone": 1}]
        },
        "idle_animations": {"0x0400000000001307": {"frames": 30, "bones": [
            {"id": 1, "parent": null, "rotation": [0, 0, 0, 1], "scale": [1, 1, 1], "translation": [0, 0, 0]},
            {"id": 2, "parent": 0, "rotation": [0, 0, 0, 1], "scale": [1, 1, 1], "translation": [0, 1, 0]}],
            "clip": {"additive": true, "duration": 1.0, "fps": 30, "frames": 31, "tracks": [
                {"bone": 1, "positions": [[0, 0, 0, 0], [30, 0, 3, 0]]}]}}
        },
        "door_animations": {"0x0400000000001307": {"bones": [
            {"id": 1, "parent": null, "rotation": [0, 0, 0, 1], "scale": [1, 1, 1], "translation": [0, 0, 0]},
            {"id": 2, "parent": 0, "rotation": [0, 0, 0, 1], "scale": [1, 1, 1], "translation": [0, 1, 0]}],
            "open": {"duration": 2.0, "fps": 30, "frames": 61, "tracks": [
                {"bone": 1, "positions": [[0, 0, 1, 0], [60, 0, -11, 0]]}]},
            "close": {"duration": 2.0, "fps": 30, "frames": 61, "tracks": [
                {"bone": 1, "positions": [[0, 0, -11, 0], [60, 0, 1, 0]]}]}
        }}}"#,
    )
    .unwrap();
    let mut map = GameMap::practice_range();
    map.map_guid = 0x0800_0000_0000_0001;
    // The blocker flag forbids placement, a damage of 0 included; the damage
    // alone doesn't, and an area with an identifier needs its mode.
    let regions = data.placement_regions(&map, &BTreeSet::new()).unwrap();
    // The box's top is 1. The client's slab divides by the hardware's
    // reciprocal estimate (relative error e, at most 1.5 * 2^-12) after one
    // Newton step, which leaves e^2 = 1.34e-7 of the 1 m to it, and rounds
    // the sum to a float (6e-8 at 1): under 2^-22.
    let [x, top, z] = regions
        .intersect([0.0, 2.0, 0.0], [0.0, -2.0, 0.0])
        .unwrap();
    assert_eq!([x, z], [0.0; 2]);
    assert!((top - 1.0).abs() < 2.0_f32.powi(-22), "{top}");
    assert_eq!(
        regions.intersect([8.0, -16.0, 0.0], [8.0, -24.0, 0.0]),
        None
    );
    assert_eq!(
        regions.intersect([0.0, -60.0, 0.0], [0.0, -56.0, 0.0]),
        Some([0.0, -60.0, 0.0])
    );
    let rooms = data.spawn_rooms(&map);
    assert_eq!(rooms.len(), 1);
    assert_eq!(rooms[0].team, Some(0));
    assert!(rooms[0].contains([0.5, 0.5, 0.5]));
    let none = BTreeSet::new();
    let listed = BTreeSet::from([0x0D80_0000_0000_2962]);
    let always = ([0x12; 16], 0x8000_0154);
    let optional = (
        0xd8b7_cf60_2c9d_5f47_bdd8_339f_4c31_581bu128.to_be_bytes(),
        0x8000_0155,
    );
    assert_eq!(
        data.entity_references(&map, &none),
        EntityReferences::from([always])
    );
    assert_eq!(
        data.entity_references(&map, &listed),
        EntityReferences::from([always, optional])
    );
    let lethal = data.lethal_areas(&map, &none);
    assert_eq!(lethal.len(), 1);
    assert_eq!(lethal[0].placeable, 700);
    assert!(lethal[0].contains([5.0, -21.0, -5.0]));
    assert!(!lethal[0].contains([5.0, -17.0, -5.0]));
    let placeables: Vec<u32> = data
        .lethal_areas(&map, &listed)
        .iter()
        .map(|area| area.placeable)
        .collect();
    assert_eq!(placeables, [700, 702]);
    let placed = |identifiers| -> Vec<u32> {
        data.placed_scripts(&map, identifiers)
            .iter()
            .map(|placed| placed.placeable)
            .collect()
    };
    assert_eq!(placed(&none), [340]);
    assert_eq!(placed(&listed), [340, 341, 342]);
    let bodies = |identifiers| -> Vec<(u32, bool)> {
        data.placeable_bodies(&map, identifiers)
            .iter()
            .map(|body| (body.entity(), body.team_wall))
            .collect()
    };
    assert_eq!(bodies(&none), [(0x8000_0154, false)]);
    assert_eq!(
        bodies(&listed),
        [
            (0x8000_0154, false),
            (0x8000_0155, false),
            (0x8000_0156, true)
        ]
    );
    let listed_bodies = data.placeable_bodies(&map, &listed);
    assert_eq!(listed_bodies[0].raycast_receiver(), 0x0E90_0000_0000_002A);
    assert_eq!(listed_bodies[1].raycast_receiver(), 0x0E90_0000_0000_002A);
    assert_eq!(listed_bodies[2].raycast_receiver(), 0);
    assert_eq!(
        listed_bodies[0].shape_categories().collect::<Vec<_>>(),
        [0x80, 0x1000]
    );
    assert_eq!(
        listed_bodies[1].shape_categories().collect::<Vec<_>>(),
        [0x80, 0x1000]
    );
    assert_eq!(listed_bodies[2].shape_categories().collect::<Vec<_>>(), [1]);
    // The idle-animated door's capsule, 0.5 m round and 2 m long once
    // scaled, stands upright on its position; its animated sphere
    // (category 0x1000) is a moving shape on bone 1 of its idle rig.
    let shapes = listed_bodies[0].shapes().unwrap();
    assert_eq!(shapes.len(), 2);
    assert_eq!(shapes[0].geometry().mask(), 24);
    assert!(!shapes[0].is_moving() && shapes[1].is_moving());
    let bounds = shapes[0].fat_bounds().unwrap();
    assert!((bounds.low[0] - 1.0).abs() < 0.2 && (bounds.high[0] - 2.0).abs() < 0.2);
    assert!((bounds.low[1] - 1.5).abs() < 0.2 && (bounds.high[1] - 4.5).abs() < 0.2);
    // It starts 15 frames in at twice the rate: at 0.125 s, (0.125 + 0.5)
    // s · 30 · 2 = 37.5 frames, 7.5 into its 30-frame loop, a quarter of
    // the 1 s clip, whose delta lifts bone 1 by a quarter of 3 m: the
    // sphere rises 0.75 m, 1.5 m at the placeable's scale 2.
    let idle = listed_bodies[0].moving().unwrap();
    let [(1, frame)] = idle.frames(0.125, 0.125)[..] else {
        panic!("one part, the sphere");
    };
    let expected = [1.5, 3.5, -3.0];
    for (axis, value) in frame.translation.iter().enumerate() {
        assert!((value - expected[axis]).abs() < 1e-5, "{frame:?}");
    }
    assert_eq!(frame.rotation, [0.0, 0.0, 0.0, 1.0]);
    // A whole loop later (0.5 s at twice the rate) it is there again.
    let [(1, again)] = idle.frames(0.625, 0.625)[..] else {
        panic!("one part, the sphere");
    };
    for (axis, value) in again.translation.iter().enumerate() {
        assert!((value - expected[axis]).abs() < 1e-5, "{again:?}");
    }
    // The component-39 model uses the same StatePlace create, snapped to
    // the grid and unscaled. Collision doors need their own mode's gate.
    let door = &data.placed_scripts(&map, &listed)[1];
    assert!(door.mode_door);
    assert!(crate::scene::placeable_movement(door, None, false).is_none());
    assert_eq!(
        crate::scene::placeable_movement(door, None, true)
            .unwrap()
            .position,
        [5.0, 0.0, 5.0]
    );
    assert_eq!(
        door.state_place,
        Some(StatePlace {
            position: [5.0, 0.0, 5.0],
            yaw: 16384,
            pitch: 0,
            roll: 0,
        })
    );
    assert!(listed_bodies[1].moving().is_none());
    let shapes = listed_bodies[1].shapes().unwrap();
    assert_eq!(shapes.len(), 2);
    // The capsule (radius 0.25, 1 m tall) and the sphere (radius 0.5, 1 m
    // up) at x 5, the margins aside.
    let bounds = shapes[0].fat_bounds().unwrap();
    assert!((bounds.low[0] - 4.75).abs() < 0.2 && (bounds.high[0] - 5.25).abs() < 0.2);
    assert!((bounds.low[1] - -0.25).abs() < 0.2 && (bounds.high[1] - 1.25).abs() < 0.2);
    let bounds = shapes[1].fat_bounds().unwrap();
    assert!((bounds.low[0] - 4.5).abs() < 0.2 && (bounds.high[0] - 5.5).abs() < 0.2);
    assert!((bounds.low[1] - 0.5).abs() < 0.2 && (bounds.high[1] - 1.5).abs() < 0.2);
    // The animated part's collision follows the door clip, not the bind
    // pose: shut, half sunk at 1 s, held open, then closed again. The
    // capsule is not animated: it follows only the gated root.
    use lucy_physics::contact::{mesh::ContactBounds, world::ContactWorld};
    let door = listed_bodies[1].door().unwrap();
    assert!(shapes.iter().all(|shape| shape.is_moving()));
    assert!(shapes.iter().all(|shape| shape.platform().is_none()));
    assert!(listed_bodies[1].ray_scene(0x81).unwrap().is_none());
    let parts = listed_bodies[1].moving_ray_parts().unwrap();
    assert_eq!(
        parts
            .iter()
            .map(|(index, category, _)| (*index, *category))
            .collect::<Vec<_>>(),
        [(0, 0x80), (1, 0x1000)]
    );
    let world = Arc::new(
        ContactWorld::new(Vec::new())
            .unwrap()
            .with_switched(vec![shapes])
            .unwrap(),
    );
    let rays = crate::hitscan::PlaceableRays::new(
        Arc::clone(&world),
        Vec::new(),
        parts
            .into_iter()
            .map(|(index, category, scene)| (0, listed_bodies[1].entity(), index, category, scene))
            .collect(),
        Vec::new(),
        listed_bodies[1]
            .shape_categories()
            .enumerate()
            .map(|(index, category)| (index as u32, listed_bodies[1].entity(), category))
            .collect(),
        vec![(
            listed_bodies[1].entity(),
            listed_bodies[1].raycast_receiver(),
        )],
    );
    let empty = CollisionScene::placed_model(
        &[],
        CachePlacement {
            model: 0,
            group: 0,
            translation: [0.0; 3],
            rotation: ContactFrame::IDENTITY.rotation,
            scale: [1.0; 3],
        },
    )
    .unwrap();
    let cast = |origin, body_mask| {
        rays.cast_ray(
            &empty,
            None,
            origin,
            [0.0, 0.0, 1.0],
            10.0,
            0x18,
            body_mask,
            true,
        )
        .unwrap()
    };
    world.switch(0, true);
    let upper = |y| ContactBounds {
        low: [4.95, y - 0.02, 4.95],
        high: [5.05, y + 0.02, 5.05],
    };
    assert_eq!(world.query(upper(1.4)), [1]);
    assert!(cast([5.0, 1.4, 3.0], 0x1081).is_some());
    for (clip, elapsed, height) in [
        (DoorClip::Open, 1.0, -5.0),
        (DoorClip::Open, 5.0, -11.0),
        (DoorClip::Close, 1.0, -5.0),
        (DoorClip::Close, 2.0, 1.0),
    ] {
        let frames = door.frames(
            Some(DoorPlay {
                clip,
                start: 0.0,
                elapsed,
            }),
            true,
        );
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0], (0, listed_bodies[1].frame));
        assert_eq!(frames[1].0, 1);
        assert_eq!(frames[1].1.translation, [5.0, height - 1.0, 5.0]);
        world.place(frames).unwrap();
        assert_eq!(world.query(upper(height + 0.4)), [1]);
        assert_eq!(
            world.query(upper(1.4)),
            if height == 1.0 { vec![1] } else { vec![] }
        );
        assert_eq!(
            cast([5.0, 1.4, 3.0], 0x1081).is_some(),
            height == 1.0,
            "the shot must follow the door clip"
        );
    }
    // World-only category 0x81 misses the animated sphere. The full
    // weapon-profile mask reaches it through the owner's entity query.
    assert!(cast([5.0, 0.5, 3.0], 0x81).is_some());
    assert!(cast([5.0, 1.4, 3.0], 0x81).is_none());
    assert!(cast([5.0, 1.4, 3.0], 0x1081).is_some());
    // With no own mode graph, both fixed and animated parts use the
    // identity root. Existing holders see that change through the same Arc.
    let frames = door.frames(None, false);
    assert_eq!(frames[0], (0, ContactFrame::IDENTITY));
    assert_eq!(frames[1].1.translation, [0.0; 3]);
    world.place(frames).unwrap();
    assert!(world.query(upper(1.4)).is_empty());
    assert_eq!(
        world.query(ContactBounds {
            low: [-0.05, 0.7, -0.05],
            high: [0.05, 0.8, 0.05],
        }),
        [0, 1]
    );
    assert!(cast([5.0, 0.5, 3.0], 0x81).is_none());
    assert!(cast([0.0, 0.5, -2.0], 0x81).is_some());
    assert!(cast([0.0, 1.4, -2.0], 0x81).is_none());
    assert!(cast([0.0, 1.4, -2.0], 0x1081).is_some());
    let shapes = listed_bodies[2].shapes().unwrap();
    assert_eq!(shapes.len(), 1);
    assert_eq!(shapes[0].geometry().mask(), 0x88);
    // Its 1 m edge along x, scaled to 2 m and turned a quarter about y,
    // runs from x 10 along -z.
    let bounds = shapes[0].fat_bounds().unwrap();
    assert!((bounds.low[2] - -2.0).abs() < 0.2 && (bounds.high[2] - 0.0).abs() < 0.2);
    assert!((bounds.low[0] - 10.0).abs() < 0.2 && (bounds.high[0] - 10.0).abs() < 0.2);
    assert!((bounds.high[1] - 2.0).abs() < 0.2);
    let door = &data.placed_scripts(&map, &none)[0];
    assert_eq!(door.entity(), 0x8000_0154);
    assert_eq!(door.definition, 0x0400_0000_0000_1307);
    assert_eq!(door.position, [1.5, 2.0, -3.0]);
    assert_eq!(door.overrides[0].graph, Some(246));
    // Turned a quarter about y: its 20 m half length runs along z.
    let volumes = data.kill_volumes(&map);
    assert_eq!(volumes.len(), 1);
    assert!(volumes[0].contains([14.0, -31.0, 15.0]));
    assert!(!volumes[0].contains([25.0, -30.0, 0.0]));
    assert!(!volumes[0].contains([10.0, -27.0, 0.0]));
    map.map_guid = 0x0800_0000_0000_0002;
    assert!(data.spawn_rooms(&map).is_empty());
    assert!(data.lethal_areas(&map, &listed).is_empty());
    assert!(data.kill_volumes(&map).is_empty());
}

/// The tagged entities: an entity with an identifier is found only in the
/// modes that list it, each as `0x80000000 | flat` with its tags.
#[test]
fn the_tag_queries_find_the_maps_tagged_entities_of_the_mode() {
    let data = MapAreaData::read(
        br#"{"maps": {"0x0800000000000001": {"tagged": [
            {"placeable": 126, "position": [1, 2, 3], "rotation": [0, 0, 0, 1],
             "tags": ["0x0D6000000000030F", "0x0D60000000000310"]},
            {"placeable": 127, "identifier": "0x0D80000000002962", "position": [0, 0, 0],
             "rotation": [0, 0, 0, 1], "tags": ["0x0D60000000000310"]}
        ]}}}"#,
    )
    .unwrap();
    let graphs =
        GraphStore::from_json(br#"{"version": 1, "graphs": [], "bodies": {}, "missing": []}"#)
            .unwrap();
    let mut map = GameMap::practice_range();
    map.map_guid = 0x0800_0000_0000_0001;
    let none = BTreeSet::new();
    let listed = BTreeSet::from([0x0D80_0000_0000_2962]);
    let tags = data.map_tags(&map, &none, &graphs);
    assert_eq!(
        tags.with_tag(0x0D60_0000_0000_0310),
        Some(vec![0x8000_007E])
    );
    assert_eq!(
        tags.get(0x8000_007E).map(|entity| entity.position),
        Some([1.0, 2.0, 3.0])
    );
    let tags = data.map_tags(&map, &listed, &graphs);
    assert_eq!(
        tags.with_tag(0x0D60_0000_0000_0310),
        Some(vec![0x8000_007E, 0x8000_007F])
    );
    assert_eq!(tags.with_tag(0x0D60_0000_0000_0311), Some(Vec::new()));
    map.map_guid = 0x0800_0000_0000_0002;
    assert_eq!(
        data.map_tags(&map, &listed, &graphs)
            .with_tag(0x0D60_0000_0000_0310),
        Some(Vec::new())
    );
}

/// The Practice Range's four platforms (`0516`, component 98) walk their
/// path where the client walks them: in the client's physics world
/// (session `D:/Temp/mm/p1`, dump 0, 2026-11-23) all four polytopes stood,
/// to 0.2 mm across the floor, where the path puts each at one time of
/// the path clock, 82.759 s (each 1/4 lap apart: offsets 0.75, 0.99, 0.25,
/// 0.5 of a 143 m loop at 4 m/s). The height and turn differ by
/// millimetres: they bob on the idle clock, which the dump didn't time.
#[test]
#[ignore = "requires the derived 104319 data"]
fn the_range_platforms_walk_their_path_where_the_clients_physics_world_had_them() {
    let data = MapAreaData::load(&lucy_testkit::runtime_dir().join("data")).unwrap();
    let bodies = data.placeable_bodies(&GameMap::practice_range(), &BTreeSet::new());
    let client = [
        (0x81, [50.657_726, -7.009_680_3]),
        (0xC2, [79.549_58, 9.312_379]),
        (0x10F, [86.566_52, -20.054_947]),
        (0x193, [55.161_19, -34.559_75]),
    ];
    for (placeable, [x, z]) in client {
        let body = bodies
            .iter()
            .find(|body| body.placeable.placeable == placeable)
            .unwrap();
        let [(_, frame)] = body.moving().unwrap().frames(82.759, 82.759)[..] else {
            panic!("one polytope");
        };
        let [px, _, pz] = frame.translation;
        assert!(
            (px - x).abs() < 3e-4 && (pz - z).abs() < 3e-4,
            "{placeable:X}: {frame:?}"
        );
    }
}

/// The client's six moving hull bodies with the Range doors held open
/// (`D:/Temp/sd4/range2/initial_physics.json`, 2026-11-28). The body frame
/// is the part's move composed with its node's rest place in the model.
#[test]
#[ignore = "requires the derived 104319 data"]
fn the_range_doors_open_collision_matches_the_clients_physics_world() {
    let data = MapAreaData::load(&lucy_testkit::runtime_dir().join("data")).unwrap();
    let bodies = data.placeable_bodies(&GameMap::practice_range(), &BTreeSet::new());
    let client = [
        (358, [59.73828125, 36.1953125], [4.341678, -11.642448]),
        (479, [41.5400390625, 31.177734375], [10.341679, -5.642448]),
        (480, [52.07421875, 27.4521484375], [4.048710, -11.935417]),
    ];
    for (placeable, [x, z], [lintel, slab]) in client {
        let body = bodies
            .iter()
            .find(|body| body.placeable.placeable == placeable)
            .unwrap();
        let door = body.door().unwrap();
        let frames = door.frames(
            Some(DoorPlay {
                clip: DoorClip::Open,
                start: 1.0,
                elapsed: 0.0,
            }),
            true,
        );
        let animated: Vec<_> = frames
            .into_iter()
            .filter(|(part, _)| {
                let shape = &body.model[*part as usize];
                shape.category == ANIMATED && shape.bone.is_some()
            })
            .collect();
        assert_eq!(animated.len(), 2);
        for (part, frame) in animated {
            let shape = &body.model[part as usize];
            let expected = match shape.node {
                0x36 => [x, lintel, z],
                0x0D => [x, slab, z],
                node => panic!("unexpected door node {node:X}"),
            };
            let posed = compose(frame, shape.node_place);
            // Compare on the movement state's 1/1024 m position grid:
            // the client's and server's f32 pose compositions differ.
            let grid = |coordinate: f64| (coordinate * 1024.0).round() as i64;
            assert_eq!(
                posed.translation.map(f64::from).map(grid),
                expected.map(grid),
                "{placeable}/{part}: {posed:?}"
            );
        }
    }
}

/// Both leaves of Anubis's tilted front door, closed and held open, from
/// `D:/Temp/sd4/anubis4/{initial,round}_physics.json` (2026-11-28).
/// Body 1088 is node 107 (+X at rest); body 1093 is node 106 (-X).
#[test]
#[ignore = "requires the derived 104319 data"]
fn the_anubis_doors_closed_and_open_collision_matches_the_clients_physics_world() {
    let runtime = lucy_testkit::runtime_dir();
    let data = MapAreaData::load(&runtime.join("data")).unwrap();
    let catalog = lucy_content::maps::MapCatalog::load(runtime.join("data")).unwrap();
    let map = catalog
        .game_map(
            0x0800_0000_0000_005B,
            crate::match_flow::ASSAULT,
            "Assault",
            false,
            &[6, 6],
        )
        .unwrap();
    let bodies = data.placeable_bodies(&map, &BTreeSet::new());
    let body = bodies
        .iter()
        .find(|body| body.placeable.placeable == 1011)
        .unwrap();
    let door = body.door().unwrap();
    let captured_turn = StatePlace::new(
        [0.0; 3],
        [-0.089_772_01, 0.910_224_56, 0.284_722_45, 0.286_993_62],
    );
    for (clip, left, right) in [
        (
            DoorClip::Close,
            [2.8609166145324707, 2.7656257152557373, -20.87371253967285],
            [3.68009877204895, 2.7656240463256836, -20.30011558532715],
        ),
        (
            DoorClip::Open,
            [0.4034914970397949, 2.7656307220458984, -22.594425201416016],
            [6.137523651123047, 2.7656192779541016, -18.579402923583984],
        ),
    ] {
        let frames = door.frames(
            Some(DoorPlay {
                clip,
                start: 1.0,
                elapsed: 0.0,
            }),
            true,
        );
        assert_eq!(frames.len(), 10);
        for (part, frame) in frames {
            let shape = &body.model[part as usize];
            let expected = match shape.node {
                107 => left,
                106 => right,
                node => panic!("unexpected door node {node:X}"),
            };
            let posed = compose(frame, shape.node_place);
            // Position and angle words use the create's quantization.
            let grid = |coordinate: f64| (coordinate * 1024.0).round() as i64;
            assert_eq!(
                posed.translation.map(f64::from).map(grid),
                expected.map(grid),
                "{clip:?}, part {part}"
            );
            let turn = StatePlace::new([0.0; 3], posed.rotation);
            assert_eq!(
                (turn.yaw, turn.pitch, turn.roll),
                (captured_turn.yaw, captured_turn.pitch, captured_turn.roll),
                "{clip:?}, part {part}"
            );
        }
    }
}

/// A placeable whose transform comes from a movement state (Volskaya's lift
/// `3CD8`, component 28 by component 34) stands where its create puts it:
/// on the 1/1024 m grid, turned by its angle words, unscaled.
#[test]
fn a_state_placed_placeable_stands_where_its_create_puts_it() {
    let lift = StatePlace::new(
        [-64.685_005, -1.961_539_3, 53.190_575],
        [0.0, 0.269_654_36, 0.0, -0.962_957_14],
    );
    assert_eq!(
        lift,
        StatePlace {
            position: [-64.684_570_312_5, -1.961_914_062_5, 53.190_429_687_5],
            yaw: -5696,
            pitch: 0,
            roll: 0,
        }
    );
    // A quarter turn about z (tilted doors also need the Euler words).
    let tilted = StatePlace::new([0.0; 3], [0.0, 0.0, 0.707_106_77, 0.707_106_77]);
    assert_eq!((tilted.pitch, tilted.roll), (0, 16384));
    let data = MapAreaData::read(
        br#"{"maps": {
            "0x0800000000000001": {"server_placeables": [{"placeable": 341,
                "definition": "0x0400000000001307", "model_look": "0x0980000000000001", "position": [5.0001, 0, 5],
                "rotation": [0, 0.7071068, 0, 0.7071068], "scale": [3, 3, 3], "state_placed": true}]}
        },
        "models": {
            "0x0400000000001307": [{"kind": "capsule", "category": 1, "mask": 24, "material": 0, "surface_flags": 48879,
                "a": [0, 0, 0], "b": [1, 0, 0], "radius": 0.25}],
            "0x0400000000001307/0x0980000000000001": [{"kind": "capsule", "category": 1, "mask": 24, "material": 0, "surface_flags": 4660,
                "a": [0, 0, 0], "b": [1, 0, 0], "radius": 0.25}]
        }}"#,
    )
    .unwrap();
    let mut map = GameMap::practice_range();
    map.map_guid = 0x0800_0000_0000_0001;
    let none = BTreeSet::new();
    let placed = &data.placed_scripts(&map, &none)[0];
    assert_eq!(
        placed.state_place,
        Some(StatePlace {
            position: [5.0, 0.0, 5.0],
            yaw: 16384,
            pitch: 0,
            roll: 0,
        })
    );
    // The capsule's 1 m along x, unscaled, turned a quarter about y: it
    // runs from (5, 0, 5) along -z.
    let shapes = data.placeable_bodies(&map, &none)[0].shapes().unwrap();
    assert_eq!(shapes[0].surface_flags(), 0x1234);
    let bounds = shapes[0].fat_bounds().unwrap();
    assert!((bounds.low[0] - 4.75).abs() < 0.2 && (bounds.high[0] - 5.25).abs() < 0.2);
    assert!((bounds.low[2] - 3.75).abs() < 0.2 && (bounds.high[2] - 5.25).abs() < 0.2);
}

/// The real map positions of Volskaya's two collision-less component-39
/// visuals reach the same frame-0 movement create as component-28 lifts.
#[test]
fn collisionless_component_39_visuals_carry_their_create_place() {
    let data = MapAreaData::read(
        br#"{"maps": {"0x08000000000001DB": {"server_placeables": [
            {"placeable": 1474, "definition": "0x04000000000009BF",
             "position": [-94.298996, -2.3613443, 49.23698],
             "rotation": [0, 0.96295714, 0, 0.2696546], "scale": [1, 1, 1],
             "posed": true, "state_placed": true},
            {"placeable": 437, "definition": "0x0400000000000A9A",
             "position": [-147.37305, -4.9962263, 16.999985],
             "rotation": [0, 0.5, 0, 0.8660254], "scale": [1, 1, 1],
             "posed": true, "state_placed": true}
        ]}}}"#,
    )
    .unwrap();
    let mut map = GameMap::practice_range();
    map.map_guid = 0x0800_0000_0000_01DB;
    let none = BTreeSet::new();
    assert!(data.placeable_bodies(&map, &none).is_empty());
    let placed = data.placed_scripts(&map, &none);
    assert_eq!(placed.len(), 2);
    for (placed, position) in placed.iter().zip([
        [-94.298_828_125, -2.361_328_125, 49.237_304_687_5],
        [-147.373_046_875, -4.996_093_75, 17.0],
    ]) {
        let movement = crate::scene::placeable_movement(placed, None, false).unwrap();
        assert_eq!(movement.position, position);
        assert_eq!(movement.input_frame, Some(lucy_wire::entity::NO_INPUT));
        assert_eq!((movement.euler_pitch, movement.euler_roll), (0, 0));
    }
}

/// A rider sees the same grid places the movement records carry at its
/// delayed view time; the previous frame also supplies exit velocity.
#[test]
fn a_track_platform_interpolates_its_sent_places_at_view_time() {
    let at = |x: f32, y: f32, z: f32| ContactFrame {
        translation: [x, y, z],
        ..ContactFrame::IDENTITY
    };
    let mut motion = TrackMotion::new(at(1.0, 2.0, 3.0));
    motion.record(1.0, at(1.0, 4.0, 3.0));
    motion.record(2.0, at(1.0, 8.0, 3.0));
    assert_eq!(motion.at(-1.0), at(1.0, 2.0, 3.0));
    assert_eq!(motion.at(0.5), at(1.0, 3.0, 3.0));
    assert_eq!(motion.at(1.5), at(1.0, 6.0, 3.0));
    assert_eq!(motion.at(3.0), at(1.0, 8.0, 3.0));
    for frame in 3..=300 {
        motion.record(f64::from(frame), at(1.0, frame as f32, 3.0));
    }
    assert_eq!(motion.places.len(), TrackMotion::CAPACITY);
    assert_eq!(motion.at(299.5), at(1.0, 299.5, 3.0));
    // A turning payload: halfway between a quarter turn about y and none.
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let turned = ContactFrame {
        rotation: [0.0, half, 0.0, half],
        ..ContactFrame::IDENTITY
    };
    let mut motion = TrackMotion::new(ContactFrame::IDENTITY);
    motion.record(1.0, turned);
    let [x, y, z, w] = motion.at(0.5).rotation;
    let eighth = std::f32::consts::FRAC_PI_8;
    assert_eq!([x, z], [0.0; 2]);
    assert!((y - eighth.sin()).abs() < 1e-6 && (w - eighth.cos()).abs() < 1e-6);
}

/// A payload on its track goes as a bot's record with no input: on the
/// grid, facing along the track (yaw 0 along +z, a quarter turn along +x),
/// its nose up the slope (a negative pitch), the record's frame the
/// packet's.
#[test]
fn a_placeable_on_its_track_stands_where_its_movement_record_puts_it() {
    let slope = std::f64::consts::FRAC_1_SQRT_2;
    let place = StatePlace::along([1.0, 2.0001, 3.0], [slope, slope, 0.0]);
    let movement = place.movement();
    assert_eq!(movement.position, [1.0, 2.0, 3.0]);
    assert_eq!(
        (movement.yaw, movement.euler_pitch, movement.euler_roll),
        (16384, -8192, 0)
    );
    assert_eq!(movement.input_frame, Some(NO_INPUT));
    assert_eq!(movement.frame, None);
    assert_eq!(StatePlace::along([0.0; 3], [0.0, 0.0, -1.0]).yaw, -32768);
    // Its frame turns the model's forward (+z) along the track.
    let [x, y, z, w] = place.frame().rotation.map(f64::from);
    let forward = [
        2.0 * (x * z + w * y),
        2.0 * (y * z - w * x),
        1.0 - 2.0 * (x * x + y * y),
    ];
    for (found, expected) in forward.into_iter().zip([slope, slope, 0.0]) {
        assert!((found - expected).abs() < 1e-4, "{forward:?}");
    }
}

/// A collision door without a clip still has a movable root. Other
/// component-39 models and models without collision keep their placement.
#[test]
fn only_collision_doors_need_the_selected_modes_placement() {
    let data = MapAreaData::read(
        br#"{"maps": {
            "0x0800000000000001": {"server_placeables": [
                {"placeable": 1, "definition": "0x0400000000001307",
                 "position": [5, 0, 7], "rotation": [0, 0, 0, 1], "scale": [3, 3, 3],
                 "posed": true, "state_placed": true,
                 "script": {"extra": [{"graph": 3378, "m_1EB5A024": [], "m_75408640": 0}]}},
                {"placeable": 2, "definition": "0x0400000000001307",
                 "position": [5, 0, 7], "rotation": [0, 0, 0, 1], "scale": [3, 3, 3],
                 "posed": true, "state_placed": true},
                {"placeable": 3, "definition": "0x0400000000001307",
                 "position": [5, 0, 7], "rotation": [0, 0, 0, 1], "scale": [3, 3, 3],
                 "state_placed": true,
                 "script": {"extra": [{"graph": 3378, "m_1EB5A024": [], "m_75408640": 0}]}},
                {"placeable": 4, "definition": "0x0400000000001308",
                 "position": [5, 0, 7], "rotation": [0, 0, 0, 1], "scale": [3, 3, 3],
                 "posed": true, "state_placed": true,
                 "script": {"extra": [{"graph": 3378, "m_1EB5A024": [], "m_75408640": 0}]}}
            ]}
        }, "models": {
            "0x0400000000001307": [{"kind": "sphere", "category": 1, "mask": 24, "material": 0,
                "surface_flags": 0, "center": [0, 0, 0], "radius": 0.25}],
            "0x0400000000001308": []
        }}"#,
    )
    .unwrap();
    let mut map = GameMap::practice_range();
    map.map_guid = 0x0800_0000_0000_0001;
    let none = BTreeSet::new();
    let scripts = data.placed_scripts(&map, &none);
    assert!(scripts[0].mode_door);
    assert!(crate::scene::placeable_movement(&scripts[0], None, false).is_none());
    assert!(crate::scene::placeable_movement(&scripts[0], None, true).is_some());
    for script in &scripts[1..] {
        assert!(!script.mode_door);
        assert!(crate::scene::placeable_movement(script, None, false).is_some());
    }
    let bodies = data.placeable_bodies(&map, &none);
    let door = bodies[0].door().unwrap();
    let shapes = bodies[0].shapes().unwrap();
    assert!(shapes[0].is_moving());
    assert!(shapes[0].platform().is_none());
    let origin = door.frames(None, false);
    assert_eq!(origin, [(0, ContactFrame::IDENTITY)]);
    let placed = door.frames(None, true);
    assert_eq!(placed[0].1.translation, [5.0, 0.0, 7.0]);
    // Neither root applies the map's scale of three.
    assert_eq!(bodies[0].scale, [1.0; 3]);
    assert!(bodies[0].ray_scene(0x81).unwrap().is_none());
    assert_eq!(bodies[0].moving_ray_parts().unwrap()[0].1, 1);
    assert!(!bodies[1].shapes().unwrap()[0].is_moving());
    assert!(bodies[1].door().is_none());
}

#[test]
fn model_query_parts_share_door_poses_but_publish_actual_affine_node_frames() {
    use crate::hitscan::PlaceableRays;
    use lucy_physics::contact::world::{ContactWorld, StaticGeometry};

    let data = MapAreaData::read(
        br#"{"maps": {
            "0x0800000000000001": {"server_placeables": [
                {"placeable": 1, "definition": "0x0400000000001307",
                 "position": [5, 0, 7], "rotation": [0, 0, 0, 1], "scale": [2, 3, 4],
                 "posed": true, "state_placed": true,
                 "script": {"extra": [{"graph": 3378, "m_1EB5A024": [], "m_75408640": 0}]}},
                {"placeable": 2, "definition": "0x0400000000001308",
                 "position": [11, 12, 13], "rotation": [0, 0, 0, 1], "scale": [2, 3, 4]}
            ]}
        }, "models": {
            "0x0400000000001307": [{"kind": "sphere", "category": 4096, "mask": 152, "material": 3, "surface_flags": 65,
                "center": [2, 1, 0], "radius": 0.25, "bone": 1, "node": 17}],
            "0x0400000000001308": []
        }, "query_models": {
            "0x0400000000001307": [
                {"kind": "mesh", "category": 0, "mask": 152, "bone": 1, "node": 17,
                 "node_place": {"translation": [2, 1, 0], "rotation": [0, 0, 0, 1]},
                 "vertices": [[1, 0, 0], [3, 0, 0], [2, 2, 0]],
                 "triangles": [[0, 1, 2, -1, -1, -1, 152, 24609, 5]], "nodes": ""},
                {"kind": "sphere", "category": 4096, "mask": 152, "material": 3, "surface_flags": 65,
                 "bone": 1, "node": 17,
                 "node_place": {"translation": [2, 1, 0], "rotation": [0, 0, 0, 1]},
                 "center": [2, 1, 0], "radius": 0.25}
            ],
            "0x0400000000001308": [
                {"kind": "mesh", "category": 0, "mask": 152, "node": 18,
                 "node_place": {"translation": [2, 1, 0], "rotation": [0, 0, 0, 1]},
                 "vertices": [[1, 0, 0], [3, 0, 0], [2, 2, 0]],
                 "triangles": [[0, 1, 2, -1, -1, -1, 152, 0, 0]], "nodes": ""}
            ]
        }, "door_animations": {
            "0x0400000000001307": {"bones": [
                {"id": 1, "parent": null, "rotation": [0, 0, 0, 1],
                 "scale": [1, 1, 1], "translation": [0, 0, 0]},
                {"id": 2, "parent": 0, "rotation": [0, 0, 0, 1],
                 "scale": [1, 1, 1], "translation": [2, 1, 0]}],
                "open": {"duration": 2.0, "fps": 30, "frames": 61, "tracks": [
                    {"bone": 1, "positions": [[0, 2, 1, 0], [60, 2, -5, 0]]}]},
                "close": {"duration": 2.0, "fps": 30, "frames": 61, "tracks": [
                    {"bone": 1, "positions": [[0, 2, -5, 0], [60, 2, 1, 0]]}]}
            }
        }}"#,
    )
    .unwrap();
    let mut map = GameMap::practice_range();
    map.map_guid = 0x0800_0000_0000_0001;
    let bodies = data.placeable_bodies(&map, &BTreeSet::new());
    assert_eq!(bodies.len(), 2);
    let door = bodies[0].door().unwrap();
    let entity = bodies[0].entity();
    let scaled_entity = bodies[1].entity();
    let mut parts = bodies[0].query_parts(0).unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(
        (parts[0].group, parts[0].entity, parts[0].part),
        (0, entity, 0)
    );
    assert_eq!((parts[0].node, parts[0].category), (17, 0));
    assert!(matches!(parts[0].native.as_ref(), StaticGeometry::Mesh(_)));
    assert_eq!(parts[0].properties, None);
    let StaticGeometry::Mesh(mesh) = parts[0].native.as_ref() else {
        panic!("the model-only part is a native mesh");
    };
    assert_eq!(mesh.properties(0), Some(0x6021_0005));
    assert_eq!((parts[1].node, parts[1].category), (17, 0x1000));
    assert_eq!(parts[1].properties, Some(0x0041_0003));
    parts.extend(bodies[1].query_parts(1).unwrap());
    let world = Arc::new(
        ContactWorld::new(Vec::new())
            .unwrap()
            .with_switched(vec![bodies[0].shapes().unwrap(), Vec::new()])
            .unwrap(),
    );
    let rays = PlaceableRays::new(
        Arc::clone(&world),
        Vec::new(),
        Vec::new(),
        parts,
        Vec::new(),
        Vec::new(),
    );
    let publish = |entity, group, pose: &BodyPose<'_>| {
        rays.pose_models(pose.queries().map(|(part, frame)| (group, part, frame)));
        rays.pose_frame(entity, None, pose.root());
        for (node, actual) in pose.nodes() {
            rays.pose_frame(entity, Some(node), actual);
        }
    };
    let closed = door.pose(None, true);
    publish(entity, 0, &closed);
    let scaled = bodies[1].root_pose();
    publish(scaled_entity, 1, &scaled);
    let empty = CollisionScene::placed_model(
        &[],
        CachePlacement {
            model: 0,
            group: 0,
            translation: [0.0; 3],
            rotation: ContactFrame::IDENTITY.rotation,
            scale: [1.0; 3],
        },
    )
    .unwrap();
    let cast = |origin, body_mask, hit_shapes| {
        rays.cast_ray(
            &empty,
            None,
            origin,
            [0.0, 0.0, 1.0],
            20.0,
            0x40,
            body_mask,
            hit_shapes,
        )
        .unwrap()
    };
    assert!(cast([7.0, 1.0, 0.0], 0, true).is_none());
    world.switch(0, true);
    rays.for_each_model_part(None, |_, owner, part, _, _, _, _, surface_flags| {
        assert_eq!(owner, entity);
        assert_eq!(surface_flags, if part == 0 { None } else { Some(65) });
    });
    // The authored 0x98 mesh omits the shot bit, just like its physics
    // sibling. Only the independent hit-shapes branch meets that mesh.
    assert!(cast([7.0, 1.0, 0.0], 0x1000, false).is_none());
    let hit = cast([7.0, 1.0, 0.0], 0, true).unwrap();
    assert_eq!((hit.distance, hit.point), (7.0, [7.0, 1.0, 7.0]));
    assert_eq!(
        closed.queries().next().unwrap().1.translation,
        [5.0, 0.0, 7.0]
    );
    assert_eq!(
        rays.entity_frame(entity, None).unwrap().translation,
        [5.0, 0.0, 7.0]
    );
    assert_eq!(
        rays.entity_frame(entity, Some(17)).unwrap().translation,
        [7.0, 1.0, 7.0]
    );

    // At half of the two-second clip the bone has moved down 3 m. The
    // query frame is that delta; native node getters include its rest
    // translation (2, 1, 0), while component 1 remains at the root.
    let open = door.pose(
        Some(DoorPlay {
            clip: DoorClip::Open,
            start: 0.0,
            elapsed: 1.0,
        }),
        true,
    );
    publish(entity, 0, &open);
    world.place(open.physical()).unwrap();
    assert_eq!(
        open.queries().next().unwrap().1.translation,
        [5.0, -3.0, 7.0]
    );
    assert_eq!(
        rays.entity_frame(entity, None).unwrap().translation,
        [5.0, 0.0, 7.0]
    );
    assert_eq!(
        rays.entity_frame(entity, Some(17)).unwrap().translation,
        [7.0, -2.0, 7.0]
    );
    assert!(cast([7.0, 1.0, 0.0], 0, true).is_none());
    let hit = cast([7.0, -2.0, 0.0], 0, true).unwrap();
    assert_eq!((hit.distance, hit.point), (7.0, [7.0, -2.0, 7.0]));
    assert_eq!(rays.entity_frame(entity, Some(999)), None);

    // Scaled geometry is queried in a rigid delta frame. The published
    // component-1/node frames still carry their complete affine scale,
    // whose inverse converts a world point back to model space once.
    world.switch(1, true);
    let root = rays.entity_frame(scaled_entity, None).unwrap();
    assert_eq!(
        root.rows,
        [[2.0, 0.0, 0.0], [0.0, 3.0, 0.0], [0.0, 0.0, 4.0]]
    );
    let node = rays.entity_frame(scaled_entity, Some(18)).unwrap();
    assert_eq!(node.translation, [15.0, 15.0, 13.0]);
    assert_eq!(node.rows, root.rows);
    assert_eq!(root.inverse_point(node.translation), Some([2.0, 1.0, 0.0]));
    assert_eq!(
        node.inverse_point([17.0, 12.0, 15.0]),
        Some([1.0, -1.0, 0.5])
    );
    let hit = cast([15.0, 15.0, 0.0], 0, true).unwrap();
    assert_eq!((hit.distance, hit.point), (13.0, [15.0, 15.0, 13.0]));
}

/// King's Row's track: its stored length (185.0 m) and its curve
/// (191.6 m, 1.0355 times longer: `Payloads.md` §2), from the payload's
/// place through the checkpoints' entities, each with its objective
/// order (Hybrid's are 1 and 2; point A is 0).
#[test]
#[ignore = "requires the 1.74 game data (LUCY_GAME_DIR)"]
fn the_payload_follows_its_track_through_its_checkpoints() {
    let runtime = lucy_testkit::runtime_dir();
    let data = MapAreaData::load(&runtime.join("data")).unwrap();
    let game = lucy_content::maps::MapCatalog::load(runtime.join("data"))
        .unwrap()
        .game_map(
            0x0800_0000_0000_00d4,
            crate::match_flow::HYBRID,
            "Hybrid",
            false,
            &[6, 6],
        )
        .unwrap();
    let payload = game.objectives_of(ObjectiveKind::Payload).next().unwrap();
    let tracks = tracks(&game, &data.placed_scripts(&game, &BTreeSet::new()));
    assert_eq!(tracks.len(), 1);
    let track = &tracks[&(0x8000_0000 | payload.placeable)];
    assert!((track.length() - 185.02).abs() < 0.01);
    let distance = |a: [f64; 3], b: [f64; 3]| -> f64 {
        (0..3)
            .map(|axis| (a[axis] - b[axis]).powi(2))
            .sum::<f64>()
            .sqrt()
    };
    let mut arc = 0.0;
    let mut previous = track.position(0.0);
    let mut at = 0.0;
    while at < track.length() {
        at = (at + 0.05).min(track.length());
        let point = track.position(at);
        arc += distance(previous, point);
        previous = point;
    }
    assert!((arc - 191.6).abs() < 0.2, "{arc}");
    assert!(distance(track.position(0.0), payload.position) < 0.15);
    let mut orders = Vec::new();
    for checkpoint in game.objectives_of(ObjectiveKind::Checkpoint) {
        let waypoint = track
            .checkpoint(i64::from(checkpoint.order))
            .expect("the checkpoint on the track");
        assert_eq!(waypoint.entity, 0x8000_0000 | checkpoint.placeable);
        assert!(distance(track.position(waypoint.distance), checkpoint.position) < 0.01);
        orders.push(checkpoint.order);
    }
    assert_eq!(orders, [1, 2]);
}
