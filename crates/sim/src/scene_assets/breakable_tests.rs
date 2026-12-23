//! Real breakable props before and after their break, for a shot, a
//! projectile and a player's body: one that goes, one whose stand is left
//! over, and one that leaves a kerb which wasn't there before.
//!
//! Where the numbers are from: the distances of shots are where a ray meets
//! the authored vertices and planes (`game_map_breakables_174.json`); what
//! projectiles and bodies do at a whole prop is what they did when the props
//! stood in the map's collision cache; [`RECORDED`] is the client.

use std::cell::Cell;

use lucy_content::{heroes::SOLDIER, maps::MapCatalog};
use lucy_script::weapons::{ActorRadii, DamageTags, HitDefinition, ProjectileBallistics};
use lucy_wire::commands::Command;

use super::*;
use crate::{
    combat::{Combat, Shooter, ShotContext},
    instance::RETAIL_QUANTA,
    projectile_flight::ProjectileFlight,
};

const TICK: f64 = 0.016;
const SHOOTER: Shooter = Shooter {
    source: 0xa000_0101,
    team: 0,
    bot: false,
};
/// What Soldier: 76's rifle (`0254`) authors.
const RIFLE: PhysicalImpact = PhysicalImpact {
    magnitude: 10.0,
    severity: 2,
};
/// How far a projectile of [`Range::projectile`] flies when nothing stops
/// it: 60 m/s for its 0.1 s less the frame it is made in.
const FREE: i64 = 5040;

fn context(tick: u32) -> ShotContext {
    ShotContext {
        quanta: RETAIL_QUANTA,
        tick,
        now: Duration::ZERO,
    }
}

fn hit(physical: PhysicalImpact) -> HitDefinition {
    HitDefinition {
        amount: 19.0,
        physical,
        loadout: None,
        critical: 2.0,
        falloff: None,
        tags: DamageTags::NONE,
        allies: false,
        damage: true,
        filter: None,
        aura: None,
        knockback: None,
    }
}

/// In millimetres.
fn mm(metres: f64) -> i64 {
    (metres * 1000.0).round() as i64
}

/// A player on his feet in front of a prop.
struct Range {
    scene: PreparedScene,
    combat: Combat,
    feet: [f64; 3],
    yaw: i32,
    /// The next command's frame.
    frame: Cell<u32>,
}

impl Range {
    fn new(scene: PreparedScene, feet: [f64; 3], yaw: i32) -> Self {
        Self {
            combat: Combat::new(&scene),
            scene,
            feet,
            yaw,
            frame: Cell::new(1000),
        }
    }

    fn direction(&self) -> [f64; 3] {
        let (x, z) = (f64::from(self.yaw) / 65_536.0 * std::f64::consts::TAU).sin_cos();
        [x, 0.0, z]
    }

    fn origin(&self, height: f64) -> [f64; 3] {
        [self.feet[0], self.feet[1] + height, self.feet[2]]
    }

    fn along(&self, point: [f64; 3]) -> i64 {
        let [x, _, z] = self.direction();
        mm((point[0] - self.feet[0]) * x + (point[2] - self.feet[2]) * z)
    }

    /// What a level shot `height` over his feet meets within 6 m: how far,
    /// whose shape and on which node.
    fn ray(&self, height: f64) -> Option<(i64, u32, u32)> {
        self.scene
            .projectile_wall(
                self.origin(height),
                self.direction(),
                6.0,
                None,
                MapShape::Ray,
            )
            .unwrap()
            .map(|hit| (mm(hit.distance), hit.entity, hit.node))
    }

    /// How far a level projectile that breaks nothing gets.
    fn projectile(&mut self, height: f64) -> i64 {
        let ballistics = ProjectileBallistics {
            speed: 60.0,
            lifetime: 0.1,
            range: None,
            definition: None,
            direct: Some(hit(PhysicalImpact::NONE)),
            blast: None,
            actor_radii: ActorRadii::default(),
            body_continuations: 0,
            map_radius: 0.0,
            gravity: 0.0,
            stick: None,
            bounce: None,
            landing: None,
            unmodelled: Vec::new(),
            ray_profile: None,
        };
        let mut flight = ProjectileFlight::new(
            ballistics,
            self.origin(height),
            self.direction(),
            Some(1000),
        )
        .unwrap();
        let end = (1001..1020)
            .find_map(|tick| {
                self.combat
                    .step_projectile(
                        &mut self.scene,
                        SHOOTER,
                        None,
                        &mut flight,
                        context(tick),
                        &mut Vec::new(),
                        |_, _, _| false,
                    )
                    .unwrap()
            })
            .unwrap();
        self.along(end.point)
    }

    /// One rifle shot, level, `height` over his feet.
    fn shoot(&mut self, height: f64) {
        let (origin, direction) = (self.origin(height), self.direction());
        self.combat
            .bot_hitscan(
                &mut self.scene,
                SHOOTER,
                origin,
                direction,
                100.0,
                hit(RIFLE),
                ActorRadii::default(),
                0.0,
                None,
                context(2000),
                None,
            )
            .unwrap();
    }

    /// Soldier: 76's body, made now `ahead` of the feet and `up` over them.
    fn body(&self, ahead: f64, up: f64) -> Mover {
        let [x, _, z] = self.direction();
        self.body_at([
            self.feet[0] + ahead * x,
            self.feet[1] + up,
            self.feet[2] + ahead * z,
        ])
    }

    fn body_at(&self, feet: [f64; 3]) -> Mover {
        self.body_in(self.scene.contacts.as_ref().unwrap(), feet)
    }

    fn body_in(&self, contacts: &Arc<ContactWorld>, feet: [f64; 3]) -> Mover {
        let body = self.scene.heroes().get(SOLDIER).unwrap().body;
        let settings = *self.scene.movers.for_body(Some(body));
        Mover::new(settings, Arc::clone(contacts), feet, self.yaw, 0x08).unwrap()
    }

    /// Where a body gets in `frames` on an open floor.
    fn open_run(&self, frames: u32) -> i64 {
        let (rays, contacts) = super::ported_tests::flat_floor();
        let mut body = self.body_in(&contacts, [self.feet[0], 1.02, self.feet[2]]);
        self.run_on(&rays, &mut body, 127, frames).0
    }

    /// `body` gives [`RECORDED`]'s commands `steps` and is where the client
    /// was after each.
    fn replay(&self, body: &mut Mover, steps: &[(u32, i8, [f64; 3])]) {
        for (index, &(frames, forward, feet)) in steps.iter().enumerate() {
            self.run(body, forward, frames);
            let at = body
                .pose()
                .position
                .map(|axis| (axis * 1024.0).round() / 1024.0);
            assert_eq!(at, feet, "step {index}");
        }
    }

    /// `body` runs ahead (or stands) for `frames`: how far from the feet and
    /// how high over them it is then.
    fn run(&self, body: &mut Mover, forward: i8, frames: u32) -> (i64, i64) {
        self.run_on(self.scene.movement_index(), body, forward, frames)
    }

    fn run_on(
        &self,
        rays: &TriangleIndex,
        body: &mut Mover,
        forward: i8,
        frames: u32,
    ) -> (i64, i64) {
        for _ in 0..frames {
            let command = Command {
                frame: self.frame.replace(self.frame.get() + 1),
                forward,
                yaw: self.yaw,
                ..Command::default()
            };
            body.step(rays, command, TICK, |_, _| {}).unwrap();
        }
        let at = body.pose().position;
        (self.along(at), mm(at[1] - self.feet[1]))
    }

    /// Where a new body gets in a second's run.
    fn walk(&self) -> (i64, i64) {
        self.run(&mut self.body(0.0, 0.0), 127, 60)
    }

    fn alive(&self, bit: usize) -> bool {
        let bytes = self.scene.map_bits().unwrap().bytes;
        bytes[bit / 8].value & 1 << (bit % 8) != 0
    }
}

fn practice_range() -> PreparedScene {
    SceneAssets::load(lucy_testkit::runtime_dir())
        .unwrap()
        .prepare(GameMap::practice_range())
        .unwrap()
}

/// The Range's `C0000053` (definition `04D0`, bit 15, durability 15, 1.75 m
/// high) goes whole at the second shot. A body made after the break, as a
/// late joiner's, then runs as on an open floor, past where it stood.
#[test]
#[ignore = "requires the derived 104319 data"]
fn a_prop_that_goes_lets_shots_projectiles_and_players_pass() {
    const PROP: u32 = 0xC000_0053;
    let feet = [45.768_998_420_777_19, 7.02, 33.690_158_569_346_906];
    let mut range = Range::new(practice_range(), feet, 18_142);
    for _ in 0..2 {
        assert!(range.alive(15));
        assert_eq!(range.ray(1.0), Some((1611, PROP, 2)));
        assert_eq!(range.projectile(1.0), 1606);
        assert_eq!(range.walk(), (1066, -20));
        range.shoot(1.0);
    }
    assert!(!range.alive(15));
    assert_eq!(range.ray(1.0), None);
    assert_eq!(range.projectile(1.0), FREE);
    let through = range.run(&mut range.body(0.0, 0.0), 127, 20).0;
    assert!(through > 1611, "{through}");
    assert_eq!(through, range.open_run(20));
}

/// The Range's console `C00001CF` (definition `0572`, bit 88, durability
/// 25): its screen goes at the third shot, and what flies over the stand
/// meets the wall behind; the stand stays, and stops shots and players as
/// before.
#[test]
#[ignore = "requires the derived 104319 data"]
fn a_console_loses_its_screen_and_keeps_its_stand() {
    const CONSOLE: u32 = 0xC000_01CF;
    // 2 m behind it, on its floor.
    let feet = [44.897, 1.02, 33.553];
    let mut range = Range::new(practice_range(), feet, -14_392);
    eprintln!(
        "CONSOLE {:?} {} {:?} {} {:?}",
        range.ray(1.5),
        range.projectile(1.5),
        range.ray(0.5),
        range.projectile(0.5),
        range.walk()
    );
    for shots in 0..4 {
        let whole = shots < 3;
        assert_eq!(range.alive(88), whole);
        let (over, stopped) = if whole {
            ((2367, CONSOLE, 139), 2362)
        } else {
            ((2661, 0, 0), 2656)
        };
        assert_eq!(range.ray(1.5), Some(over));
        assert_eq!(range.projectile(1.5), stopped);
        assert_eq!(range.ray(0.5), Some((2075, CONSOLE, 2)));
        assert_eq!(range.projectile(0.5), 2070);
        eprintln!("CONSOLE walk {shots} {:?}", range.walk());
        range.shoot(1.5);
    }
}

/// The floor of every placed shape is found through the grid of columns as
/// by asking each shape: over the whole Range, every 2 m and around each
/// breakable prop.
#[test]
#[ignore = "requires the derived 104319 data"]
fn the_grid_finds_the_floor_a_scan_of_every_shape_finds() {
    let scene = practice_range();
    let contacts = scene.contacts.as_ref().unwrap();
    let mut columns: Vec<_> = (-75..75)
        .flat_map(|x| (-75..75).map(move |z| [f64::from(x) * 2.0, f64::from(z) * 2.0]))
        .collect();
    for prop in scene.breakables.client_made() {
        let [x, _, z] = prop.frame.translation.map(f64::from);
        columns.extend((-4..=4).flat_map(|dx| {
            (-4..=4).map(move |dz| [x + f64::from(dx) * 0.25, z + f64::from(dz) * 0.25])
        }));
    }
    let mut found = 0;
    for [x, z] in columns {
        for top in [2.5, 5.0, 10.0, 20.0] {
            let floor = contacts.ground(x, z, top, top - 12.0, 0x08);
            let scanned = contacts.ground_by_scan(x, z, top, top - 12.0, 0x08);
            assert_eq!(floor, scanned, "({x}, {z}) under {top}");
            found += u32::from(floor.is_some());
        }
    }
    eprintln!("FLOORS {found}");
    assert!(found > 0);
}

/// What the 1.74 client's own prediction did at Paris's rail: for so many
/// commands he ran ahead (127) or stood, and then his feet were here. He
/// leans on the rail for the first [`WHOLE`] steps; then it breaks, and he
/// runs over the kerb it left and down the drop behind.
const RECORDED: &[(u32, i8, [f64; 3])] = &[
    (30, 0, [-49.4833984375, 13.990234375, -10.78125]),
    (2, 127, [-49.5732421875, 13.990234375, -10.87109375]),
    (9, 127, [-50.1357421875, 13.990234375, -11.43359375]),
    (7, 127, [-50.5244140625, 14.0107421875, -11.822265625]),
    (14, 127, [-50.5322265625, 14.009765625, -11.8310546875]),
    (44, 127, [-50.5322265625, 14.009765625, -11.8310546875]),
    (9, 0, [-50.51953125, 13.990234375, -11.818359375]),
    // The rail breaks here, while he stands in the kerb's place.
    (100, 0, [-50.51953125, 13.990234375, -11.818359375]),
    (5, 127, [-50.796875, 13.990234375, -12.095703125]),
    (1, 127, [-50.85546875, 14.0947265625, -12.154296875]),
    (1, 127, [-50.9140625, 14.1240234375, -12.212890625]),
    (1, 0, [-50.958984375, 14.0859375, -12.2578125]),
    (10, 0, [-51.0078125, 14.0400390625, -12.306640625]),
    (100, 0, [-51.0078125, 14.0400390625, -12.306640625]),
    (4, 127, [-51.220703125, 14.013671875, -12.51953125]),
    (1, 127, [-51.28125, 14.24609375, -12.580078125]),
    (1, 127, [-51.341796875, 14.216796875, -12.640625]),
    (2, 127, [-51.466796875, 14.05078125, -12.765625]),
    (30, 127, [-53.341796875, 11.9951171875, -14.640625]),
    (1, 127, [-53.404296875, 12.0, -14.703125]),
    (36, 127, [-55.654296875, 11.94921875, -16.953125]),
    (4, 0, [-55.75390625, 11.9501953125, -17.052734375]),
];
const WHOLE: usize = 7;

/// Paris's rail `C000004C` (definition `2AB5`, model `8564`, bit 22,
/// durability 25, 0.87 m high) leaves a kerb that wasn't there: 0.13 m high
/// in the rail's middle and 0.1 m deeper than the rail on each side. Shots
/// and projectiles over it pass, those at it stop, and players run over it,
/// where the client's own did ([`RECORDED`]): one who leant on the rail as
/// it broke, whom the kerb doesn't move, and one who joined after. Who stood
/// on the rail comes to rest where one does who drops onto the kerb.
#[test]
#[ignore = "builds Paris's collision; requires an Overwatch 1.74 install (LUCY_GAME_DIR)"]
fn a_broken_rail_leaves_a_kerb() {
    const RAIL: u32 = 0xC000_004C;
    let runtime = lucy_testkit::runtime_dir();
    let folder = tempfile::tempdir().unwrap();
    let assets = SceneAssets::load(&runtime)
        .unwrap()
        .with_collision_folder(folder.path())
        .with_collision_build(install_collision_build(lucy_testkit::game_dir()));
    let map = MapCatalog::load(runtime.join("data"))
        .unwrap()
        .game_map(
            0x0800_0000_0000_0891,
            crate::match_flow::ASSAULT,
            "Assault",
            false,
            &[6, 6],
        )
        .unwrap();
    let feet = [
        -49.483_738_603_704_566,
        14.010_550_994_873_046,
        -10.781_528_446_452_842,
    ];
    let mut range = Range::new(assets.prepare(map).unwrap(), feet, -24_576);
    let mut leaning = range.body(0.0, 0.0);
    range.replay(&mut leaning, &RECORDED[..WHOLE]);
    let mut atop = range.body(2.0, 0.95);
    let stood = range.run(&mut atop, 0, 60);
    eprintln!("ATOP {stood:?}");
    for _ in 0..3 {
        assert!(range.alive(22));
        assert_eq!(range.ray(0.5), Some((1967, RAIL, 1)));
        assert_eq!(range.projectile(0.5), 1962);
        assert_eq!(range.ray(0.05), Some((1848, RAIL, 1)));
        assert_eq!(range.projectile(0.05), 1843);
        assert_eq!(range.walk(), (1484, -1));
        range.shoot(0.5);
    }
    assert!(!range.alive(22));
    assert_eq!(range.ray(0.5), None);
    assert_eq!(range.projectile(0.5), FREE);
    // The kerb's face is where the rail's foot was, on a node of its own.
    assert_eq!(range.ray(0.05), Some((1848, RAIL, 116)));
    assert_eq!(range.projectile(0.05), 1843);
    range.replay(&mut leaning, &RECORDED[WHOLE..]);
    let mut late = range.body_at(RECORDED[WHOLE].2);
    range.replay(&mut late, &RECORDED[WHOLE..]);
    let fallen = range.run(&mut atop, 0, 60);
    let dropped = range.run(&mut range.body(2.0, 0.3), 0, 60);
    eprintln!("ATOP {fallen:?} {dropped:?}");
    assert_eq!(fallen, dropped);
}
