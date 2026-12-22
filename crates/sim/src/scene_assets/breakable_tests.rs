//! Real breakable props before and after their break, for a shot, a
//! projectile and a player's body: one that goes, one whose stand is left
//! over, and one that leaves a stump which wasn't there before.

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
        let body = self.scene.heroes().get(SOLDIER).unwrap().body;
        let [x, _, z] = self.direction();
        Mover::new(
            *self.scene.movers.for_body(Some(body)),
            Arc::clone(self.scene.contacts.as_ref().unwrap()),
            [
                self.feet[0] + ahead * x,
                self.feet[1] + up,
                self.feet[2] + ahead * z,
            ],
            self.yaw,
            0x08,
        )
        .unwrap()
    }

    /// `body` runs ahead (or stands) for `frames`: how far from the feet and
    /// how high over them it is then.
    fn run(&self, body: &mut Mover, forward: i8, frames: u32) -> (i64, i64) {
        for _ in 0..frames {
            let command = Command {
                frame: self.frame.replace(self.frame.get() + 1),
                forward,
                yaw: self.yaw,
                ..Command::default()
            };
            body.step(self.scene.movement_index(), command, TICK, |_, _| {})
                .unwrap();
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
/// late joiner's, meets what the others meet.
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
    // Through where it stood, up to the player clip behind it.
    assert_eq!(range.walk(), (2234, -4));
}

/// The Range's console (definition `04AB`, durability 25): its screen goes
/// at the third shot, its stand stays.
#[test]
#[ignore = "requires the derived 104319 data"]
fn a_console_loses_its_screen_and_keeps_its_stand() {
    let mut range = Range::new(practice_range(), [0.0; 3], 0);
    let props: Vec<_> = range
        .scene
        .breakables
        .client_made()
        .filter(|prop| {
            prop.parts()
                .iter()
                .any(|part| part.stands == Stands::Always)
                && prop
                    .parts()
                    .iter()
                    .any(|part| part.stands == Stands::UntilBroken)
        })
        .map(|prop| {
            (
                prop.entity,
                prop.frame.translation.map(f64::from),
                prop.frame.rotation.map(f64::from),
            )
        })
        .collect();
    let mut found = Vec::new();
    for (entity, at, turn) in props {
        let x = crate::bot_animation::rotate(turn, [1.0, 0.0, 0.0]);
        let base = (x[0].atan2(x[2]) / std::f64::consts::TAU * 65_536.0).round() as i32;
        for quarter in 0..4 {
            for (away, offset) in [2.0, 1.6, 1.3]
                .into_iter()
                .flat_map(|away| [0.0, 0.4, -0.4].map(|offset| (away, offset)))
            {
                range.yaw = (base + quarter * 16_384) as i16 as i32;
                let [dx, _, dz] = range.direction();
                range.feet = [
                    at[0] - away * dx + offset * dz,
                    at[1] + 0.02,
                    at[2] - away * dz - offset * dx,
                ];
                let mut body = range.body(0.0, 0.0);
                let still = range.run(&mut body, 0, 20);
                let walked = range.run(&mut body, 127, 60);
                let (low, high) = (range.ray(0.5), range.ray(1.5));
                if still.0.abs() < 20
                    && still.1.abs() < 60
                    && low.is_some_and(|hit| hit.1 == entity)
                    && high.is_some_and(|hit| hit.1 == entity)
                {
                    eprintln!(
                        "FOUND {entity:08X} yaw {} feet {:?} away {away} offset {offset} walked {walked:?} {low:?} {high:?}",
                        range.yaw, range.feet
                    );
                    if walked.0 < 2000 {
                        found.push((range.feet, range.yaw));
                    }
                }
            }
        }
    }
    (range.feet, range.yaw) = found[0];
    for shots in 0..5 {
        eprintln!(
            "STAND {shots} screen {:?} {} stand {:?} {} walk {:?}",
            range.ray(1.5),
            range.projectile(1.5),
            range.ray(0.5),
            range.projectile(0.5),
            range.walk(),
        );
        range.shoot(1.5);
    }
    panic!("pin");
}

/// Paris's rail `C000004C` (definition model `8564`, bit 22, durability 25,
/// 0.87 m high) leaves a kerb that wasn't there: 0.13 m high in the rail's
/// middle and 0.1 m deeper than the rail on each side. Shots and
/// projectiles over it pass, those at it stop, and a player runs over it.
/// Whoever leans on the rail as it breaks stays where he is, and whoever
/// stands on it falls onto the kerb.
#[test]
#[ignore = "builds Paris's collision; requires an Overwatch 1.74 install (LUCY_GAME_DIR)"]
fn a_broken_rail_leaves_a_kerb() {
    const RAIL: u32 = 0xC000_004C;
    let runtime = lucy_testkit::runtime_dir();
    let folder = tempfile::tempdir().unwrap();
    let assets = SceneAssets::load(&runtime)
        .unwrap()
        .with_collision_folder(folder.path())
        .with_collision_build(Arc::new(|map, name| {
            let install = lucy_assets::Install::open(&lucy_testkit::game_dir(), "enUS").unwrap();
            Ok(CollisionFiles {
                movement: lucy_assets::collision_cache(&install, map, name)
                    .unwrap()
                    .bytes,
                rays: lucy_assets::ray_cache(&install, map, name).unwrap().bytes,
            })
        }));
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
    assert_eq!(range.run(&mut leaning, 127, 60), (1484, -1));
    eprintln!("LEANS {:?}", range.run(&mut leaning, 0, 30));
    let started = std::time::Instant::now();
    (0..10).for_each(|_| drop(range.walk()));
    let walked = started.elapsed() / 600;
    let started = std::time::Instant::now();
    (0..1000).for_each(|_| drop(range.ray(0.5)));
    eprintln!(
        "TIMES a command {walked:?} a shot {:?}",
        started.elapsed() / 1000
    );
    let mut atop = range.body(2.0, 0.95);
    eprintln!("ATOP {:?}", range.run(&mut atop, 0, 60));
    for _ in 0..3 {
        assert!(range.alive(22));
        assert_eq!(range.ray(0.5), Some((1967, RAIL, 1)));
        assert_eq!(range.projectile(0.5), 1962);
        assert_eq!(range.walk(), (1484, -1));
        eprintln!("LOW {:?} {}", range.ray(0.05), range.projectile(0.05));
        range.shoot(0.5);
    }
    assert!(!range.alive(22));
    assert_eq!(range.ray(0.5), None);
    assert_eq!(range.projectile(0.5), FREE);
    eprintln!("KERB {:?} {}", range.ray(0.05), range.projectile(0.05));
    assert_eq!(range.walk(), (5223, -1636));
    for frame in [1, 1, 1, 60] {
        eprintln!(
            "LEANING {:?} ATOP {:?}",
            range.run(&mut leaning, 0, frame),
            range.run(&mut atop, 0, frame)
        );
    }
    for _ in 0..6 {
        eprintln!(
            "ON LEANING {:?} ATOP {:?}",
            range.run(&mut leaning, 127, 10),
            range.run(&mut atop, 127, 10)
        );
    }
    panic!("pin");
}
