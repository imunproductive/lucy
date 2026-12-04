//! A player's body moving with its hero's values and its statescript's
//! movement mods, ported from `tests/test_game_mover.py` (`SprintTests`,
//! `MatchMoverTests`; `ow174/game/mover.py`, `ow174/game/match.py`).

use lucy_content::heroes::SOLDIER;
use lucy_physics::{
    collision::{
        cache::{Mesh, Triangle},
        index::SceneTriangle,
    },
    contact::{
        mesh::ContactMesh,
        world::{StaticGeometry, StaticShape},
    },
};
use lucy_wire::commands::{CROUCH, Command};

use super::*;
use crate::{instance::RETAIL_QUANTA, replication::BodyStep, scene::team_bit};

/// Ability 1: Soldier: 76's Sprint.
const SHIFT: u32 = 0x08;
const TRACER: u64 = 0x02e0_0000_0000_0003;
const TICK: f64 = 0.016;

/// An endless floor at y = 1: the stand-in world of a mover without a map
/// (`flat_world` in `ow174/game/collision.py`), as the probe's triangles and
/// the engine's mesh.
fn flat_floor() -> (TriangleIndex, Arc<ContactWorld>) {
    let (low, high, y) = (-5000.0, 5000.0, 1.0);
    let corners = [
        [low, y, low],
        [low, y, high],
        [high, y, high],
        [high, y, low],
    ];
    let faces = [[0, 1, 2], [0, 2, 3]];
    let rays = TriangleIndex::new(faces.map(|face| SceneTriangle {
        vertices: face.map(|corner| corners[corner]),
        mask: MOVER_CATEGORY,
        surface: 0,
    }))
    .unwrap();
    let mesh = Mesh {
        vertices: corners
            .map(|corner| corner.map(|axis| axis as f32))
            .to_vec(),
        triangles: vec![
            Triangle {
                corners: [0, 1, 2],
                wings: [-1, -1, 3],
                mask: MOVER_CATEGORY,
                surface: 0,
            },
            Triangle {
                corners: [0, 2, 3],
                wings: [1, -1, -1],
                mask: MOVER_CATEGORY,
                surface: 0,
            },
        ],
    };
    let mesh = ContactMesh::new(mesh, [1.0; 3], u16::MAX).unwrap();
    let shape = StaticShape::new(StaticGeometry::Mesh(Arc::new(mesh)), None, 0).unwrap();
    (rays, Arc::new(ContactWorld::new(vec![shape]).unwrap()))
}

/// The Practice Range, its players' body scripts treating unknown content
/// so.
fn practice_range(unknowns: Unknowns) -> PreparedScene {
    let mut assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    assets.set_player_unknowns(unknowns);
    assets.prepare(GameMap::practice_range()).unwrap()
}

/// A hero on a flat floor with his stock owner script (`SprintTests.setUp`:
/// `BodyScript(SOLDIER, 0xA0000101, 999)` and 30 still frames).
struct Sprinter {
    mover: Mover,
    rays: TriangleIndex,
    runtime: Box<dyn OwnerBodyRuntime>,
}

impl Sprinter {
    fn new() -> Self {
        Self::of(&practice_range(Unknowns::for_build()), SOLDIER)
    }

    /// `hero`'s body in `scene` (a [`practice_range`]).
    fn of(scene: &PreparedScene, hero: u64) -> Self {
        let hero = scene.heroes().get(hero).unwrap();
        let (rays, contacts) = flat_floor();
        let settings = *scene.movers.for_body(Some(hero.body));
        let mover = Mover::new(settings, contacts, [0.0, 1.0, 0.0], 0, MOVER_CATEGORY).unwrap();
        let spawn = OwnerBodySpawn {
            slot: 0,
            controller: 0xa000_0100,
            entity: 0xa000_0101,
            body_filter: team_bit(0).unwrap(),
            frame: 999,
            pose: mover.pose(),
            quanta: RETAIL_QUANTA,
            mode_random: scene.mode_random(),
            ai: None,
            respawn_held: false,
        };
        let runtime = scene.owner_body_runtime(hero, spawn).unwrap().unwrap();
        let mut sprinter = Self {
            mover,
            rays,
            runtime,
        };
        for frame in 1000..1030 {
            sprinter.frame(frame, 0, 0);
        }
        sprinter
    }

    /// One command frame as the server runs it: the mover, then the
    /// statescript, whose movement mods the mover follows from the next
    /// frame; the horizontal speed.
    fn frame(&mut self, frame: u32, buttons: u32, forward: i8) -> f64 {
        let command = Command {
            frame,
            forward,
            buttons,
            ..Command::default()
        };
        self.mover
            .step(&self.rays, command, TICK, |_, _| {})
            .unwrap();
        self.runtime
            .advance(command, &self.mover, BodyStep::Posed)
            .unwrap();
        let mods = self.runtime.movement_modifiers().unwrap();
        self.mover.track_modifiers(frame, &mods.scalars);
        self.mover.track_vectors(frame, &mods.vectors);
        let [vx, _, vz] = self.mover.pose().velocity;
        vx.hypot(vz)
    }
}

/// `tests/test_game_mover.py::SprintTests::test_sprint_runs_at_one_and_a_half_times_the_run_speed_from_the_next_frame`
#[test]
#[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
fn sprint_runs_at_one_and_a_half_times_the_run_speed_from_the_next_frame() {
    let mut body = Sprinter::new();
    let speeds: Vec<f64> = (1030..1070)
        .map(|frame| {
            let buttons = if matches!(frame, 1050 | 1060) {
                SHIFT
            } else {
                0
            };
            body.frame(frame, buttons, 127)
        })
        .collect();
    // The client's numbers: run 5.5 * 1.5 = 8.25 and acceleration 35 * 8.25
    // m/s^2 against friction 15 * 8.25 (its base speed 6.2 * 1.5); after it,
    // friction 15 * 5.5 + (8.25 - 6.2) * 2 * 5.5.
    assert_eq!(speeds[19..22], [5.5, 5.5, 8.1396484375]); // frames 1049-1051: on in 1050
    assert_eq!(speeds[22..31], [8.25; 9]);
    assert_eq!(speeds[30..33], [8.25, 6.5693359375, 5.5]); // off in 1060
    // A HUD mod adds -0.
    let mods = body.runtime.movement_modifiers().unwrap();
    assert!(
        mods.scalars.values().all(|modifier| modifier.value == 0.0),
        "{mods:?}"
    );
}

/// `tests/test_game_mover.py::SprintTests::test_crouching_waits_for_the_frame_after_sprint_ends`
#[test]
#[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
fn crouching_waits_for_the_frame_after_sprint_ends() {
    let mut body = Sprinter::new();
    for frame in 1030..1050 {
        body.frame(frame, if frame == 1040 { SHIFT } else { 0 }, 127);
    }
    // The crouch ends Sprint in this frame, but its mods act in it.
    body.frame(1050, CROUCH, 127);
    assert!(!body.mover.crouched());
    body.frame(1051, CROUCH, 127);
    assert!(body.mover.crouched());
}

/// `tests/test_game_mover.py::MatchMoverTests::test_a_players_body_walks_on_the_maps_collision_with_its_heros_values`
///
/// The player's body is the scene's spawn mover of the hero's body, as the
/// match makes it at the spawn and again for a hero switch.
#[test]
#[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
fn a_players_body_walks_on_the_maps_collision_with_its_heros_values() {
    let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    let scene = assets.prepare(GameMap::practice_range()).unwrap();
    assert!(scene.movement_ready());
    let walk = |hero: u64, first: u32| {
        let body = scene.heroes().get(hero).unwrap().body;
        let mut mover = scene
            .player_spawn_mover(body, 0, 0, SpawnChoice::First)
            .unwrap();
        let (spawn, yaw) = (mover.pose().position, mover.pose().yaw);
        for frame in first..first + 60 {
            let command = Command {
                frame,
                forward: 127,
                yaw,
                ..Command::default()
            };
            mover
                .step(scene.movement_index(), command, TICK, |_, _| {})
                .unwrap();
        }
        (scene.movers.for_body(Some(body)).run_forward, spawn, mover)
    };
    let (run, spawn, soldier) = walk(SOLDIER, 7000);
    let position = soldier.pose().position;
    assert_eq!((position[1], run), (1.0, 5.5));
    let away = (0..3).map(|axis| (position[axis] - spawn[axis]).powi(2));
    assert!(away.sum::<f64>().sqrt() > 4.0, "{position:?}");
    // Tracer: a new body at the spawn.
    let (run, _, tracer) = walk(TRACER, 7060);
    assert_eq!(run, 6.0);
    let [vx, vy, vz] = tracer.pose().velocity;
    assert_eq!(vy, 0.0);
    assert!((vx.hypot(vz) - 6.0).abs() <= 0.01, "{}", vx.hypot(vz));
}

/// Ana's and Widowmaker's scoped walk, as the Python reference runs it (the
/// same frames and speeds; `BodyScript` and `Mover` of leafall903/ORPHEUS
/// (MIT) `src/ow174/game`, run 2026-11-12). Secondary fire zooms in: `#169`
/// chases 1 (Ana `0B94` st20 at 4 a second, Widowmaker `001B` st19 at 3);
/// once full, `#23184` is 0.65 (`0B94` st77, `001B` st102), and `01C7`
/// st49's MovementMod adds minus that to the speed scalar from the next
/// frame on: 5.5 m/s slows to 1.925 in five frames. Letting go ends it at
/// once.
///
/// The zoom itself is the client's camera: the field of view state
/// (`STU_75D1C308`, Ana `0B94` st23, Widowmaker `001B` st7, both entered
/// with the graph) reads `#168`, which a Stack (`0B94` st35, `001B` st27)
/// sets to `#172` (30) once the zoom is full. The owner frames carry that
/// state, with no link (its payload is a link alone), as the Python
/// reference sent it.
#[test]
#[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
fn ana_and_widowmaker_walk_at_35_percent_once_fully_zoomed() {
    use lucy_content::heroes::ANA;
    use lucy_wire::commands::SECONDARY;
    const WIDOWMAKER: u64 = 0x02e0_0000_0000_000a;
    // Their owner scripts start whole (their zoom-in flag `STU_D1BF5FA6`
    // runs): a gap would refuse them.
    let scene = practice_range(Unknowns::Refuse);
    // The frame the zoom gets full in, after the press in 1050, and where
    // the reference has the body when the button goes up in 1150.
    for (hero, zoomed, released_at, fov) in [
        (ANA, 1065, 5.857421875, (0x0B94, 23, 35)),
        (WIDOWMAKER, 1070, 6.140625, (0x001B, 7, 27)),
    ] {
        let mut body = Sprinter::of(&scene, hero);
        let mut speeds = Vec::new();
        for frame in 1030..1155 {
            let scoped = (1050..1150).contains(&frame);
            speeds.push(body.frame(frame, if scoped { SECONDARY } else { 0 }, 127));
            if frame == 1150 {
                assert_eq!(body.mover.pose().position, [0.0, 1.0, released_at]);
            }
            // Fully zoomed, the owner frame carries `#23184`'s own value
            // (none: kept only for its binding to the stack) for the client
            // to add the stack's 0.65 itself, not the stacked 0.65.
            if frame == 1100 {
                let snapshot = body.runtime.snapshot().unwrap();
                let owner = body
                    .runtime
                    .encoder()
                    .project(snapshot, lucy_script::snapshot::View::Owner)
                    .unwrap();
                assert_eq!(
                    owner.entity_variable(23184),
                    Some(&lucy_script::wire::Value::Null),
                    "{hero:x}"
                );
                let (graph, field_of_view, stack) = fov;
                let (&weapon, script) = snapshot
                    .instances
                    .iter()
                    .find(|(_, instance)| instance.graph == graph)
                    .unwrap();
                assert!(script.states[&field_of_view].active, "{hero:x}");
                assert!(script.states[&stack].active, "{hero:x}");
                assert_eq!(
                    owner.state_payload(weapon, field_of_view),
                    Some(&lucy_script::codecs::StatePayload::new()),
                    "{hero:x}"
                );
                assert_eq!(
                    owner.instance_variable(weapon, 172),
                    Some(&lucy_script::wire::Value::Integer(30)),
                    "{hero:x}"
                );
                // Nothing else sets `#168`: the client adds the stack's 30.
                assert_eq!(
                    owner.instance_variable(weapon, 168),
                    Some(&lucy_script::wire::Value::Null),
                    "{hero:x}"
                );
            }
        }
        let from = |frame: u32| &speeds[(frame - 1030) as usize..];
        assert_eq!(
            from(zoomed)[..6],
            [
                5.5,
                4.4521484375,
                3.5888671875,
                2.876953125,
                2.291015625,
                1.9248046875
            ],
            "{hero:x}"
        );
        assert!(
            from(zoomed + 5)[..=(1150 - zoomed - 5) as usize]
                .iter()
                .all(|&speed| speed == 1.9248046875)
        );
        assert_eq!(from(1151)[..3], [3.6845703125, 5.4443359375, 5.5]);
    }
}

#[test]
fn query_only_native_parts_follow_original_groups_and_model_lifecycle() {
    use lucy_physics::{
        collision::{
            cache::{Placement, Shape},
            scene::CollisionScene,
        },
        contact::{
            math::ContactFrame,
            round::{RoundShape, Sphere},
            world::SceneCast,
        },
    };

    let frame = ContactFrame {
        translation: [0.0, 0.0, 3.0],
        ..ContactFrame::IDENTITY
    };
    let mover = |mask, category| {
        StaticShape::new(
            StaticGeometry::Round {
                shape: RoundShape::Sphere(Sphere {
                    center: [20.0, 0.0, 0.0],
                    radius: 0.5,
                }),
                mask,
            },
            Some(frame),
            0x1234,
        )
        .unwrap()
        .with_body_category(category)
    };
    let mut groups = vec![vec![mover(8, 0x400), mover(16, 0x80)], vec![mover(16, 1)]];
    let mesh = Mesh {
        vertices: vec![[-1.0, -1.0, 0.0], [-1.0, 1.0, 0.0], [1.0, -1.0, 0.0]],
        triangles: vec![Triangle {
            corners: [0, 1, 2],
            wings: [-1; 3],
            mask: 0x40,
            surface: 0x6021,
        }],
    };
    let native = Arc::new(StaticGeometry::Mesh(Arc::new(
        ContactMesh::new(mesh.clone(), [1.0; 3], 0x40).unwrap(),
    )));
    let parts: Vec<_> = [0, 0x100, 0x80, 0x1000]
        .into_iter()
        .enumerate()
        .map(|(part, category)| ModelQueryPart {
            group: 0,
            entity: 0x8000_1234,
            part: part as u32,
            node: 10 + part as u32,
            category,
            frame,
            scene: CollisionScene::placed_model(
                &[Shape::Mesh {
                    mask: 0x40,
                    mesh: mesh.clone(),
                }],
                Placement {
                    model: 0,
                    group: 0,
                    translation: [0.0; 3],
                    scale: [1.0; 3],
                    rotation: ContactFrame::IDENTITY.rotation,
                },
            )
            .unwrap(),
            native: Arc::clone(&native),
            surface_flags: None,
        })
        .collect();
    let bindings = append_query_shapes(&mut groups, &parts).unwrap();
    assert_eq!(bindings, [(0, 2, 2), (0, 3, 3)]);
    let contacts = Arc::new(
        ContactWorld::new(Vec::new())
            .unwrap()
            .with_switched(groups)
            .unwrap(),
    );
    assert_eq!(contacts.group_shapes(0), 0..4);
    assert_eq!(contacts.group_shapes(1), 4..5);
    assert_eq!(
        contacts
            .shapes()
            .iter()
            .map(StaticShape::body_category)
            .collect::<Vec<_>>(),
        [Some(0x400), Some(0x80), Some(0x80), Some(0x1000), Some(1)],
    );
    let StaticGeometry::Mesh(shared) = contacts.shapes()[2].geometry() else {
        panic!("query proxy keeps native mesh geometry");
    };
    let StaticGeometry::Mesh(original) = native.as_ref() else {
        unreachable!()
    };
    assert!(Arc::ptr_eq(shared, original));
    let mut rays = PlaceableRays::new(
        Arc::clone(&contacts),
        Vec::new(),
        Vec::new(),
        parts,
        vec![(2, 0xDEAD, 0x400), (4, 0x8000_5678, 1)],
        Vec::new(),
    );
    rays.bind_query_proxies(bindings);
    assert_eq!(
        rays.query_parts,
        [
            (2, 0x8000_1234, 0x80),
            (3, 0x8000_1234, 0x1000),
            (4, 0x8000_5678, 1)
        ],
        "bound metadata replaces common records, includes appended parts, and retains team walls",
    );
    rays.bind_query_proxies([(0, 2, 2), (0, 3, 3)]);
    assert_eq!(
        rays.query_parts.len(),
        3,
        "rebinding cannot duplicate common records"
    );
    let rays = Arc::new(rays);
    assert!(Arc::ptr_eq(rays.contacts.as_ref().unwrap(), &contacts));
    assert_eq!(rays.part_node(2), Some(12));
    assert_eq!(rays.part_node(3), Some(13));
    let cast = |x, category| {
        contacts
            .scene_cast(SceneCast {
                start: [x, 0.0, 0.0],
                end: [x, 0.0, 6.0],
                radius: 0.0,
                category,
                hit_initial_overlap: false,
            })
            .unwrap()
            .map(|hit| hit.shape)
    };
    assert_eq!(cast(0.0, 0x40), None);
    contacts.switch(0, true);
    // Coincident mesh faces keep the legacy cast's later-proxy tie result;
    // authored candidate ordering is covered separately by scene_candidates.
    assert_eq!(cast(0.0, 0x40), Some(3));
    for category in [8, 16] {
        assert_eq!(
            cast(0.0, category),
            None,
            "query-only geometry cannot stop movers"
        );
    }
    assert_eq!(cast(20.0, 8), Some(0));
    assert_eq!(cast(20.0, 16), Some(1));
    let profiles_dir = tempfile::tempdir().unwrap();
    let profiles_path = profiles_dir.path().join("profiles.json");
    std::fs::write(
        &profiles_path,
        br#"{"profiles": {
        "0x0000000000000001": {"map": 64, "body": 0, "hit_shapes": false}
    }}"#,
    )
    .unwrap();
    let profiles = Arc::new(RayProfiles::load(profiles_path).unwrap());
    let empty_scene = Arc::new(
        CollisionScene::placed_model(
            &[],
            Placement {
                model: 0,
                group: 0,
                translation: [0.0; 3],
                scale: [1.0; 3],
                rotation: ContactFrame::IDENTITY.rotation,
            },
        )
        .unwrap(),
    );
    let map_rays = SceneRays::shared(&empty_scene, &rays, &profiles);
    let placement = |profile, ignore: &[u32]| {
        map_rays
            .placement_cast(&lucy_script::vm::placement::PlacementCast {
                start: [-0.25, -0.25, 0.0],
                end: [-0.25, -0.25, 6.0],
                radius: 0.05,
                profile,
                ignore,
            })
            .unwrap()
    };
    assert_eq!(placement(None, &[]).unwrap().entity, 0x8000_1234);
    assert!(
        placement(None, &[0x8000_1234]).is_none(),
        "appended parts honor caster ignore"
    );
    assert!(
        placement(Some(1), &[]).is_none(),
        "map mask64 alone cannot admit an authored part excluded by the body profile",
    );
    rays.set_model_part_enabled(0, 2, false);
    assert_eq!(cast(0.0, 0x40), Some(3));
    rays.set_model_part_enabled(0, 3, false);
    assert_eq!(cast(0.0, 0x40), None);
    let moved = ContactFrame {
        translation: [4.0, 0.0, 3.0],
        ..frame
    };
    rays.pose_models([(0, 2, moved)]);
    assert_eq!(contacts.shapes()[2].frame(), Some(moved));
    assert_eq!(
        cast(4.0, 0x40),
        None,
        "posing cannot resurrect disabled parts"
    );
    rays.set_model_part_enabled(0, 2, true);
    assert_eq!(cast(4.0, 0x40), Some(2));
    contacts.switch(0, false);
    assert_eq!(
        cast(4.0, 0x40),
        None,
        "removing a placeable removes its appended parts"
    );
    assert_eq!(cast(20.0, 8), None);
    rays.set_model_part_enabled(0, 2, true);
    assert_eq!(
        cast(4.0, 0x40),
        None,
        "part enable cannot override removed group"
    );
    let mut visited = 0;
    rays.for_each_model_part(None, |_, _, _, _, _, _, _, _| visited += 1);
    assert_eq!(visited, 0);
}

/// A cache proxy projected onto one owner's admitted records. Mesh indices are
/// renumbered in first-use order (corners, then wings), exactly as the movement
/// extractor does, so full-cache feature numbers may differ without hiding a
/// changed record, topology, native order, flag or floating-point bit.
#[derive(Debug, PartialEq)]
struct MovementProjection {
    identifier: Option<u64>,
    frame: Option<([u32; 3], [u32; 4])>,
    flags: u16,
    geometry: Arc<MovementGeometry>,
}

#[derive(Debug, PartialEq)]
enum MovementGeometry {
    Mesh {
        mask: u16,
        scale: [u32; 3],
        vertices: Vec<[u32; 3]>,
        triangles: Vec<Triangle>,
    },
    Hull(lucy_physics::collision::cache::Hull),
    Round {
        shape: lucy_physics::contact::round::RoundShape,
        mask: u16,
    },
}

fn project_movement_mesh(
    mesh: &Mesh,
    mask: u16,
    scale: [f32; 3],
    owner: u16,
) -> Option<MovementGeometry> {
    if mask & owner == 0 {
        return None;
    }
    let mut numbers = HashMap::new();
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for triangle in mesh
        .triangles
        .iter()
        .filter(|triangle| triangle.mask & owner != 0)
    {
        let mut number = |index: i32| {
            if index < 0 {
                return -1;
            }
            *numbers.entry(index).or_insert_with(|| {
                let next = i32::try_from(vertices.len()).unwrap();
                vertices.push(mesh.vertices[index as usize].map(f32::to_bits));
                next
            })
        };
        triangles.push(Triangle {
            corners: triangle.corners.map(&mut number),
            wings: triangle.wings.map(number),
            mask: triangle.mask,
            surface: triangle.surface,
        });
    }
    (!triangles.is_empty()).then_some(MovementGeometry::Mesh {
        mask,
        scale: scale.map(f32::to_bits),
        vertices,
        triangles,
    })
}

fn project_movement_solid(
    shape: &lucy_physics::collision::cache::Shape,
    scale: [f32; 3],
    owner: u16,
) -> Option<MovementGeometry> {
    use lucy_physics::contact::world::scaled_solid;
    match scaled_solid(shape, scale).unwrap() {
        StaticGeometry::Hull(hull) if hull.mask & owner != 0 => {
            Some(MovementGeometry::Hull(Arc::unwrap_or_clone(hull)))
        }
        StaticGeometry::Round { shape, mask } if mask & owner != 0 => {
            Some(MovementGeometry::Round { shape, mask })
        }
        _ => None,
    }
}

fn project_movement_cache(
    cache: &lucy_physics::collision::cache::CollisionCache,
    owner: u16,
) -> Vec<MovementProjection> {
    use lucy_physics::collision::cache::Shape;
    let mut projected = Vec::new();
    let mut push = |identifier, frame, flags, geometry| {
        projected.push(MovementProjection {
            identifier,
            frame,
            flags,
            geometry,
        });
    };
    for hull in cache.hulls.iter().filter(|hull| hull.mask & owner != 0) {
        push(
            None,
            None,
            hull.surface_flags,
            Arc::new(MovementGeometry::Hull(hull.clone())),
        );
    }
    for mesh in &cache.meshes {
        if let Some(geometry) = project_movement_mesh(mesh, u16::MAX, [1.0; 3], owner) {
            push(None, None, 0, Arc::new(geometry));
        }
    }
    let mut models = HashMap::new();
    for placement in &cache.placements {
        let identifier = (placement.group != 0)
            .then(|| cache.header.identifiers[usize::from(placement.group) - 1]);
        let frame = Some((
            placement.translation.map(f32::to_bits),
            placement.rotation.map(f32::to_bits),
        ));
        for (part, shape) in cache.models[placement.model as usize].iter().enumerate() {
            let key = (placement.model, part, placement.scale.map(f32::to_bits));
            let geometry = models.entry(key).or_insert_with(|| {
                match shape {
                    Shape::Mesh { mask, mesh } => {
                        project_movement_mesh(mesh, *mask, placement.scale, owner)
                    }
                    _ => project_movement_solid(shape, placement.scale, owner),
                }
                .map(Arc::new)
            });
            if let Some(geometry) = geometry {
                push(
                    identifier,
                    frame,
                    shape.surface_flags().unwrap_or(0),
                    Arc::clone(geometry),
                );
            }
        }
    }
    projected
}

/// Check every native admitted feature against the independent source record
/// projection, including raw/scaled vertices, native normal/wing normals and
/// highword flags. Mesh::query is used, so feature traversal is checked too.
fn assert_native_movement_projection(
    world: &ContactWorld,
    expected: &[MovementProjection],
    owner: u16,
) {
    use lucy_physics::contact::triangle::ContactTriangle;
    let mut expected = expected.iter();
    for shape in world.shapes() {
        assert_eq!(shape.body_category(), None);
        if shape.geometry().mask() & owner == 0 {
            continue;
        }
        let features = match shape.geometry() {
            StaticGeometry::Mesh(mesh) => {
                let Some(bounds) = mesh.bounds() else {
                    continue;
                };
                let features = mesh.query(bounds.low, bounds.high, owner);
                if features.is_empty() {
                    continue;
                }
                features
            }
            _ => Vec::new(),
        };
        let source = expected
            .next()
            .expect("no extra owner-admitted native proxy");
        assert_eq!(shape.surface_flags(), source.flags);
        assert_eq!(
            shape.frame().map(|frame| (
                frame.translation.map(f32::to_bits),
                frame.rotation.map(f32::to_bits),
            )),
            source.frame,
        );
        match (shape.geometry(), source.geometry.as_ref()) {
            (
                StaticGeometry::Mesh(actual),
                MovementGeometry::Mesh {
                    mask,
                    scale,
                    vertices,
                    triangles,
                },
            ) => {
                assert_eq!(actual.mask, *mask);
                assert_eq!(actual.scale().map(f32::to_bits), *scale);
                assert_eq!(features.len(), triangles.len());
                assert!(features.windows(2).all(|pair| pair[0] < pair[1]));
                let raw = Mesh {
                    vertices: vertices
                        .iter()
                        .map(|point| point.map(f32::from_bits))
                        .collect(),
                    triangles: triangles.clone(),
                };
                for (ordinal, feature) in features.into_iter().enumerate() {
                    let projected =
                        ContactTriangle::from_mesh(&raw, ordinal, scale.map(f32::from_bits))
                            .unwrap();
                    let native = actual.triangle(feature).unwrap();
                    assert_eq!(native.index, feature);
                    assert_eq!(
                        (native.mask, native.surface),
                        (projected.mask, projected.surface)
                    );
                    assert_eq!(
                        actual
                            .raw_corners(feature)
                            .unwrap()
                            .map(|point| point.map(f32::to_bits)),
                        raw.triangles[ordinal]
                            .corners
                            .map(|index| raw.vertices[index as usize].map(f32::to_bits)),
                    );
                    assert_eq!(
                        native.corners().map(|point| point.map(f32::to_bits)),
                        projected.corners().map(|point| point.map(f32::to_bits)),
                    );
                    assert_eq!(
                        native.normal().map(f32::to_bits),
                        projected.normal().map(f32::to_bits)
                    );
                    assert_eq!(
                        native
                            .neighbor_normals()
                            .map(|point| point.map(f32::to_bits)),
                        projected
                            .neighbor_normals()
                            .map(|point| point.map(f32::to_bits)),
                    );
                }
            }
            (StaticGeometry::Hull(actual), MovementGeometry::Hull(source)) => {
                assert_eq!(actual.as_ref(), source)
            }
            (
                StaticGeometry::Round { shape, mask },
                MovementGeometry::Round {
                    shape: source_shape,
                    mask: source_mask,
                },
            ) => assert_eq!((shape, mask), (source_shape, source_mask)),
            _ => panic!("owner-admitted native proxy changed geometry kind or traversal order"),
        }
    }
    assert!(
        expected.next().is_none(),
        "every old movement proxy must remain admitted"
    );
}

/// Global source/native parity, not a hand-picked ray or map sample. Every
/// authored map and every mode's conditional prop subset is covered, including
/// identifiers not selected by any current mode. One Install and one pair of
/// authored cache inputs per map avoid reopening CASC or rebuilding per mode.
#[test]
#[ignore = "slow: requires an Overwatch 1.74 install; checks every authored map's native collision"]
fn slow_every_authored_map_preserves_owner_movement_native_records() {
    let install = lucy_assets::Install::open(&lucy_testkit::game_dir(), "enUS").unwrap();
    let runtime = lucy_testkit::runtime_dir();
    let maps = lucy_testkit::runtime_json("data/game_maps_174.json");
    let maps = maps.as_object().unwrap();
    assert!(!maps.is_empty());
    let mode_props = read_mode_props(&runtime.join("data/collision_props_174.json")).unwrap();
    let model_areas = MapAreaData::load(&runtime.join("data")).unwrap();
    let mut covered = BTreeSet::new();
    for (map, authored) in maps {
        let guid = parse_guid(map).unwrap();
        let name = authored["name"].as_str().expect("authored map name");
        let movement = lucy_assets::collision_cache(&install, guid, name)
            .unwrap_or_else(|error| panic!("{map} {name}: movement cache: {error}"));
        let rays = lucy_assets::ray_cache(&install, guid, name)
            .unwrap_or_else(|error| panic!("{map} {name}: full ray cache: {error}"));
        let movement = read_movement_cache(movement.bytes.as_slice()).unwrap();
        let ckey = movement.header.source["ckey"].as_str().unwrap().to_owned();
        let identity = RayCacheIdentity {
            map_guid: guid,
            collision_ckey: &ckey,
            placement_ckey: None,
            prop_records_sha256: None,
        };
        let rays = read_ray_cache(rays.bytes.as_slice(), identity).unwrap();
        let old = [8, 16].map(|owner| project_movement_cache(&movement, owner));
        let full = [8, 16].map(|owner| project_movement_cache(&rays, owner));
        for (owner, (old, full)) in [8, 16].into_iter().zip(old.iter().zip(&full)) {
            assert_eq!(
                old, full,
                "{map} {name}: owner {owner}: complete source records/order"
            );
            let modes = authored["modes"].as_array().expect("authored map modes");
            assert!(
                !modes.is_empty(),
                "{map} {name}: every authored map has mode coverage"
            );
            for mode in modes {
                let mode = parse_guid(mode.as_str().unwrap()).unwrap();
                let empty = BTreeSet::new();
                let identifiers = mode_props.get(&mode).unwrap_or(&empty);
                let selected = |proxy: &&MovementProjection| {
                    proxy
                        .identifier
                        .is_none_or(|identifier| identifiers.contains(&identifier))
                };
                assert_eq!(
                    old.iter().filter(selected).collect::<Vec<_>>(),
                    full.iter().filter(selected).collect::<Vec<_>>(),
                    "{map} {name}: mode {mode:016X}, owner {owner}",
                );
                // Different cache catalogs can number the same prop group
                // differently; selection is checked by authored identifier.
                for cache in [&movement, &rays] {
                    let groups = cache.header.placement_groups(identifiers);
                    for placement in &cache.placements {
                        let included = placement.group == 0
                            || identifiers.contains(
                                &cache.header.identifiers[usize::from(placement.group) - 1],
                            );
                        assert_eq!(groups.contains(&placement.group), included);
                    }
                }
            }
        }
        let all: BTreeSet<_> = movement
            .header
            .identifiers
            .iter()
            .chain(&rays.header.identifiers)
            .copied()
            .collect();
        let old_world = ContactWorld::from_movement_cache(movement, &all).unwrap();
        let full_world = ContactWorld::from_full_ray_cache(rays, &all, identity).unwrap();
        for (index, owner) in [8, 16].into_iter().enumerate() {
            assert_native_movement_projection(&old_world, &old[index], owner);
            assert_native_movement_projection(&full_world, &full[index], owner);
        }
        drop((old_world, full_world, old, full));
        assert!(
            covered.insert(guid),
            "map catalog identities must be unique"
        );
        assert_model_movement_parity(&model_areas, guid, authored, &mode_props);
    }
    assert_eq!(
        covered,
        maps.keys()
            .map(|map| parse_guid(map).unwrap())
            .collect::<BTreeSet<_>>()
    );
}

#[test]
fn native_scene_order_restores_authored_parts_without_changing_mover_order() {
    use lucy_physics::contact::{
        math::ContactFrame,
        mesh::ContactBounds,
        round::{RoundShape, Sphere},
        world::{SceneCast, scene_category_admitted},
    };
    let proxy = |mask, category, part| {
        StaticShape::new(
            StaticGeometry::Round {
                shape: RoundShape::Sphere(Sphere {
                    center: [0.0; 3],
                    radius: 0.5,
                }),
                mask,
            },
            Some(ContactFrame {
                translation: [0.0, 0.0, 3.0],
                ..ContactFrame::IDENTITY
            }),
            0,
        )
        .unwrap()
        .with_body_category(category)
        .with_scene_order(part)
    };
    // Original mover subset: authored parts 0,3 (and category400 part4).
    // Query-only part1 is appended, not inserted into those stable IDs.
    let world = ContactWorld::new(Vec::new())
        .unwrap()
        .with_switched(vec![vec![
            proxy(0x58, 1, 0),
            proxy(0x58, 0x80, 3),
            proxy(0x40, 0x1000, 1),
            proxy(0x58, 0x400, 4),
        ]])
        .unwrap();
    world.switch(0, true);
    let bounds = ContactBounds {
        low: [-1.0, -1.0, 0.0],
        high: [1.0, 1.0, 6.0],
    };
    let movers = || {
        world
            .query(bounds)
            .into_iter()
            .filter(|&id| world.shapes()[id as usize].geometry().mask() & 8 != 0)
            .collect::<Vec<_>>()
    };
    let scene = |flags, mask| {
        world
            .scene_candidates(
                bounds.low.map(f64::from),
                bounds.high.map(f64::from),
                flags,
                mask,
            )
            .collect::<Vec<_>>()
    };
    assert_eq!(movers(), [0, 1, 3]);
    // These IDs denote authored parts0,1,3, not appended proxy order0,3,1.
    assert_eq!(scene(0x1081, 0x40), [0, 2, 1]);
    assert_eq!(scene(0x1001, 0x40), [0, 2]);
    assert_eq!(scene(0x1081, 8), [0, 1]);
    assert_eq!(scene(0x1481, 8), [0, 1, 3]);
    for flags in [0x1001, 0x1081] {
        assert!(
            scene_category_admitted(None, flags),
            "explicit static-world scope"
        );
        assert!(!scene_category_admitted(Some(0x400), flags));
    }
    assert!(!scene_category_admitted(Some(0x80), 0x1001));
    assert!(scene_category_admitted(Some(0x80), 0x1081));
    assert!(scene_category_admitted(Some(0x400), 0x1481));
    assert!(!scene_category_admitted(Some(0), u16::MAX));
    // Identical geometry yields exact ties. With authored part0 disabled,
    // scene order deterministically selects appended part1 before mover part3.
    world.set_shape_enabled(0, false).unwrap();
    assert_eq!(scene(0x1081, 0x40), [2, 1]);
    assert_eq!(scene(0x1081, 0x40).into_iter().next(), Some(2));
    assert_eq!(movers(), [1, 3]);
    world.set_shape_enabled(1, false).unwrap();
    assert_eq!(
        world
            .scene_cast(SceneCast {
                start: [0.0; 3],
                end: [0.0, 0.0, 6.0],
                radius: 0.0,
                category: 8,
                hit_initial_overlap: false,
            })
            .unwrap()
            .map(|hit| hit.shape),
        Some(3),
        "category400 remains a real mover blocker in the shared world",
    );
}

#[test]
fn mover_ordinals_match_full_native_sources_not_just_nodes_or_categories() {
    use serde_json::json;
    let mover = |x, mask| {
        json!({
            "kind": "mesh", "category": 128, "mask": 88, "node": 17,
            "vertices": [[x, 0, 0], [x, 1, 0], [x + 1, 0, 0], [x + 1, 1, 0]],
            "triangles": [[0, 1, 2, -1, 3, -1, mask, 24609]],
        })
    };
    let first = mover(0, 8);
    let last = mover(5, 16);
    let full_first = json!({
        "kind": "mesh", "category": 128, "mask": 88, "node": 17,
        "vertices": [[10, 0, 0], [10, 1, 0], [11, 0, 0],
                     [0, 0, 0], [0, 1, 0], [1, 0, 0], [1, 1, 0]],
        "triangles": [[0, 1, 2, -1, -1, -1, 64, 1],
                      [3, 4, 5, -1, 6, -1, 8, 24609]],
    });
    let mut query_only = mover(10, 64);
    query_only["mask"] = json!(64);
    let mut model_only = mover(5, 16);
    model_only["category"] = json!(0);
    let data = json!({
        "maps": {"0x0800000000000688": {"server_placeables": [{
            "placeable": 1, "definition": "0x0400000000001307",
            "position": [0, 0, 3], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1],
        }]}},
        "models": {"0x0400000000001307": [first, last.clone()]},
        "query_models": {"0x0400000000001307":
            [full_first, query_only, model_only, last]},
    });
    let data = MapAreaData::read(serde_json::to_vec(&data).unwrap().as_slice()).unwrap();
    let bodies = data.placeable_bodies(&GameMap::practice_range(), &BTreeSet::new());
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0].shape_query_ordinals().collect::<Vec<_>>(), [0, 3]);
    assert_eq!(
        bodies[0].shape_categories().collect::<Vec<_>>(),
        [0x80, 0x80]
    );
    let queries = bodies[0].query_parts(0).unwrap();
    let mut groups = vec![bodies[0].shapes_with_queries(&queries).unwrap()];
    assert_eq!(
        append_query_shapes(&mut groups, &queries).unwrap(),
        [(0, 1, 2)]
    );
    let (StaticGeometry::Mesh(shared), StaticGeometry::Mesh(source)) =
        (groups[0][0].geometry(), queries[0].native.as_ref())
    else {
        panic!("matched mover keeps the full native mesh");
    };
    assert!(Arc::ptr_eq(shared, source));
    assert_eq!(shared.query([-20.0; 3], [20.0; 3], 64), [0]);
    assert_eq!(shared.query([-20.0; 3], [20.0; 3], 8), [1]);
    let old = ContactWorld::new(Vec::new())
        .unwrap()
        .with_switched(vec![bodies[0].shapes().unwrap()])
        .unwrap();
    let contacts = Arc::new(
        ContactWorld::new(Vec::new())
            .unwrap()
            .with_switched(groups)
            .unwrap(),
    );
    assert_eq!(
        native_mover_records(&old, 8),
        native_mover_records(&contacts, 8)
    );
    assert_eq!(
        native_mover_records(&old, 16),
        native_mover_records(&contacts, 16)
    );
    let mut rays = PlaceableRays::new(
        Arc::clone(&contacts),
        Vec::new(),
        Vec::new(),
        queries,
        Vec::new(),
        Vec::new(),
    );
    rays.bind_query_proxies([(0, 0, 0), (0, 3, 1), (0, 1, 2)]);
    contacts.switch(0, true);
    rays.set_model_part_enabled(0, 0, false);
    assert!(
        !contacts.shape_enabled(0),
        "existing mover shares its model enable slot"
    );
    assert!(contacts.shape_enabled(1) && contacts.shape_enabled(2));
    rays.set_model_part_enabled(0, 1, false);
    assert!(
        !contacts.shape_enabled(2),
        "appended query part shares its model enable slot"
    );
    contacts.switch(0, false);
    rays.set_model_part_enabled(0, 0, true);
    assert!(
        !contacts.shape_enabled(0),
        "removal still owns every model slot"
    );
}

/// Native movement records in proxy/feature traversal order. Absolute proxy
/// and feature numbers are intentionally not compared: the complete cache
/// retains original native indices, whereas the old cache compacted them.
/// Every geometry/metadata float is compared by bits.
fn native_mover_records(world: &ContactWorld, owner: u16) -> Vec<Vec<u32>> {
    use lucy_physics::contact::round::RoundShape;
    let mut records = Vec::new();
    for proxy in world.shapes() {
        if proxy.geometry().mask() & owner == 0 {
            continue;
        }
        let mut record = vec![
            u32::from(proxy.geometry().mask()),
            u32::from(proxy.surface_flags()),
            proxy.body_category().map_or(u32::MAX, u32::from),
        ];
        if let Some(frame) = proxy.frame() {
            record.push(1);
            record.extend(frame.translation.map(f32::to_bits));
            record.extend(frame.rotation.map(f32::to_bits));
        } else {
            record.push(0);
        }
        match proxy.geometry() {
            StaticGeometry::Mesh(mesh) => {
                let Some(bounds) = mesh.bounds() else {
                    continue;
                };
                let features = mesh.query(bounds.low, bounds.high, owner);
                if features.is_empty() {
                    continue;
                }
                record.push(0);
                record.extend(mesh.scale().map(f32::to_bits));
                for feature in features {
                    let triangle = mesh.triangle(feature).unwrap();
                    record.extend([u32::from(triangle.mask), u32::from(triangle.surface)]);
                    for points in [
                        mesh.raw_corners(feature).unwrap(),
                        *triangle.corners(),
                        *triangle.neighbor_normals(),
                    ] {
                        record.extend(points.into_iter().flat_map(|point| point.map(f32::to_bits)));
                    }
                    record.extend(triangle.normal().map(f32::to_bits));
                }
            }
            StaticGeometry::Hull(hull) => {
                record.push(1);
                record.extend(hull.centroid.map(f32::to_bits));
                record.push(hull.vertices.len() as u32);
                record.extend(
                    hull.vertices
                        .iter()
                        .flat_map(|point| point.map(f32::to_bits)),
                );
                record.push(hull.planes.len() as u32);
                record.extend(hull.planes.iter().flat_map(|plane| plane.map(f32::to_bits)));
                record.push(hull.faces.len() as u32);
                record.extend(hull.faces.iter().copied().map(u32::from));
                record.extend(hull.half_edges.iter().flat_map(|edge| {
                    [
                        edge.twin as i32 as u32,
                        u32::from(edge.origin),
                        u32::from(edge.face),
                        u32::from(edge.next),
                    ]
                }));
            }
            StaticGeometry::Round { shape, .. } => match shape {
                RoundShape::Sphere(sphere) => {
                    record.push(2);
                    record.extend(sphere.center.map(f32::to_bits));
                    record.push(sphere.radius.to_bits());
                }
                RoundShape::Capsule(capsule) => {
                    record.push(3);
                    record.extend(capsule.a.map(f32::to_bits));
                    record.extend(capsule.b.map(f32::to_bits));
                    record.push(capsule.radius.to_bits());
                }
            },
        }
        records.push(record);
    }
    records
}

fn assert_model_movement_parity(
    areas: &MapAreaData,
    map_guid: u64,
    authored: &serde_json::Value,
    mode_props: &BTreeMap<u64, BTreeSet<u64>>,
) {
    let mut map = GameMap::practice_range();
    map.map_guid = map_guid;
    let mut covered_groups = BTreeSet::new();
    for mode in authored["modes"].as_array().unwrap() {
        map.mode_guid = parse_guid(mode.as_str().unwrap()).unwrap();
        let empty = BTreeSet::new();
        let identifiers = mode_props.get(&map.mode_guid).unwrap_or(&empty);
        let bodies = areas.placeable_bodies(&map, identifiers);
        // Modes selecting identical authored groups need only one geometry
        // comparison; every mode still goes through its real selection.
        if !covered_groups.insert(bodies.iter().map(|body| body.entity()).collect::<Vec<_>>()) {
            continue;
        }
        let old_groups = bodies.iter().map(|body| body.shapes().unwrap()).collect();
        let old = ContactWorld::new(Vec::new())
            .unwrap()
            .with_switched(old_groups)
            .unwrap();
        let mut groups = Vec::new();
        let mut queries = Vec::new();
        for (group, body) in bodies.iter().enumerate() {
            let parts = body.query_parts(group).unwrap();
            groups.push(body.shapes_with_queries(&parts).unwrap());
            queries.extend(parts);
        }
        append_query_shapes(&mut groups, &queries).unwrap();
        let full = ContactWorld::new(Vec::new())
            .unwrap()
            .with_switched(groups)
            .unwrap();
        for group in 0..bodies.len() {
            old.switch(group, true);
            full.switch(group, true);
            let old_ids = old.group_shapes(group);
            let new_ids = full.group_shapes(group);
            for (old_id, new_id) in old_ids.zip(new_ids) {
                let old_shape = &old.shapes()[old_id as usize];
                let new_shape = &full.shapes()[new_id as usize];
                assert_eq!(old_shape.platform(), new_shape.platform());
                assert_eq!(old_shape.is_moving(), new_shape.is_moving());
                assert_eq!(old_shape.frame(), new_shape.frame());
            }
        }
        for owner in [8, 16] {
            assert_eq!(
                native_mover_records(&old, owner),
                native_mover_records(&full, owner),
                "map {map_guid:016X}, mode {:016X}, owner {owner}: switched source/native parity",
                map.mode_guid,
            );
        }
    }
    assert!(!covered_groups.is_empty());
}
