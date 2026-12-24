//! Soldier: 76's mover on the Practice Range as a match starts with it, its
//! breakable desks and monitors whole: `RealMapTests` and `PropTests` of
//! `tests/test_game_mover.py`, the corpus of Python movement records, and
//! Tracer's Blinks as the client solved them (on Hanamura too).
//! They were tests of `lucy_physics` on the map's collision cache, which
//! doesn't have the props that break, nor the surfaces that only other
//! categories meet (Blink's clearance cast asks for 0x40).

use lucy_physics::{
    contact::world::{MOVER_BODIES, StaticGeometry},
    mover::{
        fixtures::{BlinkInput, replay_python_corpus, tracer_blink},
        settings::MoverSettings,
    },
};
use lucy_wire::{commands::Command, entity::movement_record};
use sha2::{Digest, Sha256};

use super::{ported_tests::flat_floor, *};

const TICK: f64 = 0.016;
const STEP: f64 = 1.0 / 1024.0;
/// The movement state's flags word (`ow174/game/mover.py`).
const TOUCHING: u32 = 0x20000;
const IN_AIR: u32 = 0x80_000C;

struct Map(PreparedScene);

impl Map {
    fn practice_range() -> Self {
        Self::prepared(GameMap::practice_range())
    }

    /// Hanamura as an Assault match starts with it.
    fn hanamura() -> Self {
        let data = lucy_testkit::runtime_dir().join("data");
        let catalog = lucy_content::maps::MapCatalog::load(&data)
            .unwrap()
            .with_modes(GameModes::load(data.join(MODES_FILE)).unwrap());
        let mode = crate::match_flow::ASSAULT;
        let map = catalog.game_map(HANAMURA, mode, "Assault", false, &[6, 6]);
        Self::prepared(map.unwrap())
    }

    fn prepared(map: GameMap) -> Self {
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        Self(assets.prepare(map).unwrap())
    }

    fn contacts(&self) -> &Arc<ContactWorld> {
        self.0.contacts.as_ref().unwrap()
    }

    /// `Mover(position, yaw, world, mover_data(SOLDIER_BODY), category)`.
    fn soldier(&self, position: [f64; 3], yaw: i32, category: u16) -> Mover {
        let contacts = Arc::clone(self.contacts());
        Mover::new(MoverSettings::default(), contacts, position, yaw, category).unwrap()
    }

    /// Step `ticks` command frames from `keys.frame` on with the same keys.
    fn walk(&self, body: &mut Mover, ticks: u32, keys: Command) {
        for frame in keys.frame..keys.frame + ticks {
            self.step(body, Command { frame, ..keys });
        }
    }

    fn step(&self, body: &mut Mover, command: Command) {
        body.step(self.0.movement_index(), command, TICK, |_, _| {})
            .unwrap();
    }

    /// The floor between two heights, of the map and what is placed on it.
    fn ground(&self, x: f64, z: f64, top: f64, bottom: f64) -> Option<f64> {
        let map = self.0.movement_index();
        let map = map.ground(x, z, top, bottom, MOVER_CATEGORY);
        let placed = self
            .contacts()
            .ground(x, z, top, bottom, MOVER_CATEGORY)
            .map(|(hit, _)| hit);
        map.into_iter()
            .chain(placed)
            .map(|hit| hit.y)
            .max_by(f64::total_cmp)
    }
}

/// Full throttle ahead from `frame`.
fn run(frame: u32, yaw: i32) -> Command {
    Command {
        frame,
        forward: 127,
        yaw,
        ..Command::default()
    }
}

/// No throttle from `frame`.
fn stand(frame: u32, yaw: i32) -> Command {
    Command {
        frame,
        yaw,
        ..Command::default()
    }
}

fn airborne(body: &Mover) -> bool {
    body.pose().flags & IN_AIR != 0
}

/// The Practice Range's spawn (`PRACTICE_RANGE.spawns[0]` in
/// `ow174/game/content.py`) and its yaw in command units,
/// `round(-170.3434 * 65536 / 360)`.
const SPAWN: [f64; 3] = [54.56507, 1.0, 42.14788];
const SPAWN_YAW: i32 = -31010;

/// `RealMapTests::test_the_practice_range_spawns_stand_on_the_floor`
#[test]
#[ignore = "requires the derived 104319 data"]
fn the_practice_range_spawns_stand_on_the_floor() {
    let map = Map::practice_range();
    let mut body = map.soldier(SPAWN, 0, MOVER_CATEGORY);
    map.walk(&mut body, 20, stand(0, 0));
    let [x, y, z] = body.pose().position;
    let ground = map.ground(x, z, y + 1.0, y - 1.0).unwrap();
    assert!(!airborne(&body));
    assert!((y - ground).abs() <= STEP, "{y} over {ground}");
}

/// `RealMapTests::test_walking_out_of_the_practice_range_spawn`
#[test]
#[ignore = "requires the derived 104319 data"]
fn walking_out_of_the_practice_range_spawn() {
    let map = Map::practice_range();
    let mut body = map.soldier(SPAWN, SPAWN_YAW, MOVER_CATEGORY);
    // Out of the spawn room, over a 2.4 cm step.
    for tick in 0..300 {
        map.step(&mut body, run(tick, SPAWN_YAW));
        assert!(!airborne(&body), "tick {tick}");
        let [x, y, z] = body.pose().position;
        let ground = map.ground(x, z, y + 0.6, y - 0.6).unwrap();
        // It stands there from the next tick on.
        assert!((y - ground).abs() < 0.1, "tick {tick}: {y} over {ground}");
    }
    map.walk(&mut body, 10, stand(300, SPAWN_YAW));
    let [x, y, z] = body.pose().position;
    let ground = map.ground(x, z, y + 0.6, y - 0.6).unwrap();
    assert!((y - ground).abs() <= STEP, "{y} over {ground}");
    let away = (0..3).map(|axis| (SPAWN[axis] - body.pose().position[axis]).powi(2));
    assert!(away.sum::<f64>().sqrt() > 20.0);
}

/// `PropTests::test_a_railing_keeps_the_body_on_the_balcony`
#[test]
#[ignore = "requires the derived 104319 data"]
fn a_railing_keeps_the_body_on_the_balcony() {
    // The balcony north of the spawn (its floor at y = 7 up to x = 47.8, then
    // a 6 m drop) has a 0.9 m railing (definition 2600) at x = 47.5; without
    // it the body walks off and falls to the floor.
    let map = Map::practice_range();
    let mut body = map.soldier([46.5, 7.0, 43.3], 16384, MOVER_CATEGORY); // facing +x
    map.walk(&mut body, 90, run(0, 16384));
    let [x, y, _] = body.pose().position;
    assert!(x < 47.5, "{x}");
    assert!((y - 7.0).abs() <= 0.05, "{y}");
    assert!(!airborne(&body));
    assert_ne!(body.pose().flags & TOUCHING, 0);
}

/// `PropTests::test_the_office_chairs_on_wheels_are_not_solid`
#[test]
#[ignore = "requires the derived 104319 data"]
fn the_office_chairs_on_wheels_are_not_solid() {
    // 04AA (a chair on five wheels) is a dynamic body in the client, which
    // the mover does not meet: the one at the desks (44.15, 1.0, 33.47) is no
    // ground (its seat used to be, at 1.72 m) and no shape of the engine.
    let map = Map::practice_range();
    assert_eq!(map.ground(44.15, 33.47, 1.9, 1.2), None);
    let chair = map.contacts().shapes().iter().filter_map(|shape| {
        let low = shape.fat_bounds()?.low;
        ((low[0] - 43.658).abs() < 0.01 && (low[2] - 32.936).abs() < 0.01).then_some(low)
    });
    assert_eq!(chair.count(), 0);
}

/// `PropTests::test_a_body_on_the_desk_stops_at_the_monitor_where_the_client_does`
#[test]
#[ignore = "requires the derived 104319 data"]
fn a_body_on_the_desk_stops_at_the_monitor_where_the_client_does() {
    // The desk 04AB's hull hangs on its model's node 0x8B, 1.62 m up: a box
    // from the desk top to 3 m in front of the wall monitor. The live client
    // stopped at (46.01171875, 31.1826171875) walking along the wall on the
    // desk (session 070300_3A33, frame 50668).
    let map = Map::practice_range();
    let monitor = map.contacts().shapes().iter().any(|shape| {
        let Some(fat) = shape
            .fat_bounds()
            .filter(|_| matches!(shape.geometry(), StaticGeometry::Hull(_)))
        else {
            return false;
        };
        (43.5..43.7).contains(&fat.low[0])
            && (fat.low[1] - 1.805).abs() < 0.01
            && (fat.high[1] - 3.123).abs() < 0.01
    });
    assert!(monitor);
    for z in [31.18, 31.2] {
        let mut body = map.soldier([46.40, 1.9326171875, z], -16384, MOVER_CATEGORY);
        map.walk(&mut body, 60, run(0, -16384));
        let [x, _, z] = body.pose().position;
        assert_eq!([x, z], [46.01171875, 31.1826171875]);
        assert_ne!(body.pose().flags & TOUCHING, 0);
    }
}

/// `PropTests::test_the_disc_holds_the_feet_1_cm_over_a_ledge_where_the_client_does`
#[test]
#[ignore = "requires the derived 104319 data"]
fn the_disc_holds_the_feet_1_cm_over_a_ledge_where_the_client_does() {
    const TEAM0: u16 = 0x08;
    // Stepping up onto a seat (1.6899) and the desk top (1.9307) the centre
    // ray misses the ledge and the ground disc catches it: the live client's
    // feet stand on the cast's point, 1 cm out of the mesh (session
    // 070300_3A33, its own states and commands: frames 50315..50322 and
    // 51438..51439).
    // (position, velocity, [yaw, pitch], throttles, frame) of the client's
    // state, its next commands as (forward, right, yaw, pitch), the feet.
    type State = ([f64; 3], [f64; 3], [i32; 2], [i8; 2], u32);
    type Keys = (i8, i8, i32, i32);
    let steps: [(State, &[Keys], [f64; 3]); 2] = [
        (
            (
                [45.8525390625, 1.0, 32.9755859375],
                [-3.6005859375, 0.0, -4.1572265625],
                [-25323, 5756],
                [0, 127],
                50314,
            ),
            &[
                (127, 0, -25215, 6008),
                (127, 0, -25143, 6242),
                (127, 0, -25034, 6495),
                (127, 0, -24980, 6657),
                (127, 0, -24890, 6855),
                (127, 0, -24854, 6999),
                (127, 0, -24818, 7107),
                (127, 0, -24782, 7180),
            ],
            [45.54296875, 1.7001953125, 32.548828125],
        ),
        (
            (
                [45.0029296875, 1.7529296875, 32.1494140625],
                [-4.890625, 0.0, 2.5166015625],
                [-27810, 15932],
                [-127, 0],
                51437,
            ),
            &[(0, -127, -27810, 15896), (0, -127, -27810, 15860)],
            [44.84765625, 1.9404296875, 32.2294921875],
        ),
    ];
    let map = Map::practice_range();
    let (rays, floor) = flat_floor();
    for ((position, velocity, [yaw, pitch], throttles, frame), commands, feet) in steps {
        // Its spring at rest: both offsets on step 23406 of 32768.
        let mut rested = Mover::new(
            MoverSettings::default(),
            Arc::clone(&floor),
            [0.0, 1.0, 0.0],
            0,
            MOVER_CATEGORY,
        )
        .unwrap();
        rested.step(&rays, stand(0, 0), TICK, |_, _| {}).unwrap();
        assert_eq!(rested.pose().spring, [23406; 2]);
        let mut body = map
            .soldier(position, yaw, TEAM0)
            .predicted(rested, velocity, pitch, throttles, frame);
        for (frame, &(forward, right, yaw, pitch)) in (frame + 1..).zip(commands) {
            let command = Command {
                frame,
                forward,
                right,
                yaw,
                pitch,
                ..Command::default()
            };
            map.step(&mut body, command);
        }
        assert_eq!(body.pose().position, feet);
    }
}

/// `PropTests::test_the_things_on_the_desk_are_not_ground`
#[test]
#[ignore = "requires the derived 104319 data"]
fn the_things_on_the_desk_are_not_ground() {
    // 04A3 (capsules, a hull and a sphere on the desk) is dynamic in the
    // client; the server's body used to step onto its hull (2.1888 m) at the
    // desk's left end where the client's stood on the desk.
    let map = Map::practice_range();
    let desk = map.ground(43.0745, 32.0777, 2.5, 1.5).unwrap();
    assert!(desk < 1.94, "{desk}"); // the desk top, 1.9328
    // No sphere or capsule on the Range stops a mover.
    let round = map.contacts().shapes().iter().any(|shape| {
        matches!(shape.geometry(), StaticGeometry::Round { mask, .. } if mask & MOVER_CATEGORY != 0)
            && shape.filter().body & MOVER_BODIES != 0
    });
    assert!(!round);
}

/// The wire records of 38 bodies over 236 frames each, as Python made them.
#[test]
#[ignore = "requires the derived 104319 data"]
fn practice_range_player_movement_records_match_python() {
    let map = Map::practice_range();
    let mut combined = Sha256::new();
    for (number, body) in lucy_testkit::python_mover_records().keys().enumerate() {
        let body = parse_guid(body).unwrap();
        let mut digest = Sha256::new();
        replay_python_corpus(
            number,
            body,
            *map.0.movers.for_body(Some(body)),
            map.contacts(),
            map.0.movement_index(),
            |frame, pose| {
                let record = movement_record(pose, Some(frame + 2)).unwrap();
                digest.update((record.bit_len() as u32).to_le_bytes());
                digest.update(record.as_bytes());
            },
        );
        combined.update(body.to_le_bytes());
        combined.update(digest.finalize());
    }
    assert_eq!(
        format!("{:x}", combined.finalize()),
        "e2fcdb617ec2f5429ea6c54616de11ac20352e46801f0c9f51664818a13b44cf"
    );
}

const HANAMURA: u64 = 0x0800_0000_0000_0165;

/// A Blink of the client's own: B61930's capsule centre, feet, forward,
/// throttle and movement flags, and the feet it returned, as float bits.
type SolvedBlink = ([u32; 3], [u32; 3], [u32; 3], [u32; 3], u32, [u32; 3]);

/// Where the solver ends each, and where the client did.
fn solved_blinks(map: &Map, guid: u64, cases: &[SolvedBlink]) -> [Vec<[f32; 3]>; 2] {
    let cells = AiCells::load(ai_cells::file(&lucy_testkit::runtime_dir(), guid)).unwrap();
    let ends = cases
        .iter()
        .map(|&(origin, feet, forward, throttle, flags, _)| {
            let input = BlinkInput {
                origin: origin.map(f32::from_bits),
                feet: feet.map(f32::from_bits),
                forward: forward.map(f32::from_bits),
                throttle: throttle.map(f32::from_bits),
                flags,
            };
            tracer_blink(map.contacts(), &cells, input)
        })
        .collect();
    let solved = cases.iter().map(|case| case.5.map(f32::from_bits));
    [ends, solved.collect()]
}

/// One with its rollback replay, one in a jump, one against a wall in the
/// air and one diagonal on the ground.
#[test]
#[ignore = "requires the derived 104319 data and AI cells"]
fn tracer_blinks_end_where_the_client_solved_them() {
    let cases = [
        (
            [0x425a4300, 0x3fc00100, 0x42289700],
            [0x425a4300, 0x3f7fffec, 0x42289700],
            [0xbe2bc675, 0x00000000, 0xbf7c5f56],
            [0x00000000, 0x00000000, 0x80000000],
            16777216,
            [0x42553ab0, 0x3f7fffea, 0x420b03d4],
        ),
        (
            [0x425a4300, 0x3fc00100, 0x42289700],
            [0x425a4300, 0x3f7fffec, 0x42289700],
            [0xbe2bc675, 0x00000000, 0xbf7c5f56],
            [0x00000000, 0x00000000, 0x80000000],
            16777216,
            [0x42553ab0, 0x3f7fffea, 0x420b03d4],
        ),
        (
            [0x42553b00, 0x3fcbc100, 0x420b0600],
            [0x42553b00, 0x3f8bc000, 0x420b0600],
            [0x34222169, 0x00000000, 0xbf800000],
            [0x00000000, 0x00000000, 0x00000000],
            16778245,
            [0x42553b00, 0x3f83230e, 0x41da0c00],
        ),
        (
            [0x42553b00, 0x401ec080, 0x41da0a00],
            [0x42553b00, 0x3ffd8000, 0x41da0a00],
            [0x3f800000, 0x00000000, 0xb42eef4c],
            [0x00000000, 0x00000000, 0x00000000],
            16778245,
            [0x425f836a, 0x3ffd7ffe, 0x41ddcc5b],
        ),
        (
            [0x42553b00, 0x3fbf5200, 0x419e0800],
            [0x42553b00, 0x3f80000c, 0x419e0800],
            [0x3f3504f3, 0x00000000, 0x3f3504f4],
            [0x00000000, 0x00000000, 0x00000000],
            16778240,
            [0x426a7194, 0x3f8c0037, 0x41c87529],
        ),
    ];
    let guid = GameMap::practice_range().map_guid;
    let [ends, solved] = solved_blinks(&Map::practice_range(), guid, &cases);
    assert_eq!(ends, solved);
}

/// Recorded on Hanamura (`refs/evidence/PharahEmote/tracer-1/blinks.json`,
/// with every point of the paths the client tried): ahead, left, back onto
/// a ledge, right in the air, into a wall, into the wall from the air
/// twice, into a narrow place from the air, left in the air, and along a
/// slanted wall.
#[test]
#[ignore = "requires the derived 104319 data and AI cells"]
fn tracer_blinks_end_where_the_client_solved_them_on_hanamura() {
    let cases = [
        (
            [0x41c00000, 0x3f000200, 0xc0b6d000],
            [0x41c00000, 0x00000000, 0xc0b6d000],
            [0x00000000, 0x00000000, 0x3f800000],
            [0x00000000, 0x00000000, 0x3f800000],
            0x1000000,
            [0x41c00000, 0x00000000, 0x3fe4c004],
        ),
        (
            [0x41b67800, 0x3f000200, 0xc0e00000],
            [0x41b67800, 0x00000000, 0xc0e00000],
            [0x00000000, 0x00000000, 0x3f800000],
            [0xbf800000, 0x00000000, 0x00000000],
            0x1000000,
            [0x4174f000, 0xbf73889c, 0xc0e00000],
        ),
        (
            [0x416fa800, 0xbef9fc00, 0xc1096800],
            [0x416fa800, 0xbf7d0000, 0xc1096800],
            [0x00000000, 0x00000000, 0x3f800000],
            [0x80000000, 0x00000000, 0xbf800000],
            0x1000000,
            [0x416fa800, 0x3d712b20, 0xc180b400],
        ),
        (
            [0x4180bc00, 0x3fb6a100, 0xc182be00],
            [0x4180bc00, 0x3f6d4000, 0xc182be00],
            [0x00000000, 0x00000000, 0x3f800000],
            [0x3f800000, 0x00000000, 0x00000000],
            0x1000405,
            [0x41930f47, 0x3f6d4000, 0xc182be00],
        ),
        (
            [0x41c00000, 0x3f000200, 0x4093c000],
            [0x41c00000, 0x00000000, 0x4093c000],
            [0x00000000, 0x00000000, 0x3f800000],
            [0x00000000, 0x00000000, 0x3f800000],
            0x1000400,
            [0x41c130f4, 0x00000000, 0x4105e9f3],
        ),
        (
            [0x41c00000, 0x3fb38100, 0x40800000],
            [0x41c00000, 0x3f670000, 0x40800000],
            [0x00000000, 0x00000000, 0x3f800000],
            [0x00000000, 0x00000000, 0x3f800000],
            0x1000405,
            [0x41c1038b, 0x3f670000, 0x4105e646],
        ),
        (
            [0x41c00000, 0x3fbc8100, 0x40000000],
            [0x41c00000, 0x3f790000, 0x40000000],
            [0x00000000, 0x00000000, 0x3f800000],
            [0x00000000, 0x00000000, 0x3f800000],
            0x1000405,
            [0x41c05e0a, 0x3f790000, 0x4105d8e0],
        ),
        (
            [0x41b80000, 0x3fafe100, 0x40b00000],
            [0x41b80000, 0x3f5fc000, 0x40b00000],
            [0x00000000, 0x00000000, 0x3f800000],
            [0x00000000, 0x00000000, 0x00000000],
            0x1000405,
            [0x41b688f3, 0x3fb3f41e, 0x414fdb0b],
        ),
        (
            [0x41b80000, 0x3f9b6100, 0x40b00000],
            [0x41b80000, 0x3f36c000, 0x40b00000],
            [0x00000000, 0x00000000, 0x3f800000],
            [0x00000000, 0x00000000, 0x3f800000],
            0x1000405,
            [0x41b67eb8, 0x3fb341a6, 0x414fac88],
        ),
        (
            [0x41c00000, 0x3fb38100, 0x40800000],
            [0x41c00000, 0x3f670000, 0x40800000],
            [0x00000000, 0x00000000, 0x3f800000],
            [0xbf800000, 0x00000000, 0x00000000],
            0x1000405,
            [0x41840000, 0x3f670000, 0x40800000],
        ),
        (
            [0x41c44800, 0x3f000200, 0xc0e9e000],
            [0x41c44800, 0x00000000, 0xc0e9e000],
            [0x3f5db4e5, 0x00000000, 0xbefffc5a],
            [0x3f5db4e5, 0x00000000, 0xbefffc5a],
            0x1000400,
            [0x41d7eff5, 0x00000000, 0xc104a455],
        ),
    ];
    let [mut ends, mut solved] = solved_blinks(&Map::hanamura(), HANAMURA, &cases);
    // Along the slanted wall x is one float step off the client's (2e-6 m):
    // a round with several contacts rounds differently. The mover puts it
    // on the same step of the position grid.
    let grid = |feet: [f32; 3]| feet.map(|axis| (f64::from(axis) / STEP).round());
    let slanted = [ends.pop().unwrap(), solved.pop().unwrap()].map(grid);
    assert_eq!(slanted[0], slanted[1]);
    assert_eq!(ends, solved);
}
