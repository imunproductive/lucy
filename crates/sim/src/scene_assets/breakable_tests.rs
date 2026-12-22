//! Real breakable props, before and after their break, for a shot, a
//! projectile and a player's body: one that goes, one whose stand is left
//! over, and one that leaves a stump that wasn't there.

use std::cell::Cell;

use lucy_content::{heroes::SOLDIER, maps::MapCatalog};
use lucy_script::weapons::{ActorRadii, DamageTags, HitDefinition, ProjectileBallistics};
use lucy_wire::commands::Command;

use super::*;
use crate::{
    combat::{Combat, ShotContext, Shooter},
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

    /// What a level ray `height` over his feet meets within 6 m: how far,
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

    /// How far a level projectile that breaks nothing gets, of 6 m.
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

    fn body(&self) -> Mover {
        let body = self.scene.heroes().get(SOLDIER).unwrap().body;
        Mover::new(
            *self.scene.movers.for_body(Some(body)),
            Arc::clone(self.scene.contacts.as_ref().unwrap()),
            self.feet,
            self.yaw,
            0x08,
        )
        .unwrap()
    }

    /// `body` runs ahead (or stands) for `frames`; how far it is then, and
    /// how high over the start, now and at most.
    fn run(&self, body: &mut Mover, forward: i8, frames: u32) -> (i64, i64, i64) {
        let mut top = f64::MIN;
        for _ in 0..frames {
            let command = Command {
                frame: self.frame.replace(self.frame.get() + 1),
                forward,
                yaw: self.yaw,
                ..Command::default()
            };
            body.step(self.scene.movement_index(), command, TICK, |_, _| {})
                .unwrap();
            top = top.max(body.pose().position[1]);
        }
        let at = body.pose().position;
        (
            self.along(at),
            mm(at[1] - self.feet[1]),
            mm(top - self.feet[1]),
        )
    }

    fn alive(&self, bit: usize) -> bool {
        let bytes = self.scene.map_bits().unwrap().bytes;
        bytes[bit / 8].value & 1 << (bit % 8) != 0
    }
}

fn range(scene: PreparedScene, entity: u32, offset: f64) -> Option<Range> {
    let combat = Combat::new(&scene);
    let mut range = Range {
        scene,
        combat,
        feet: [0.0; 3],
        yaw: 0,
        frame: Cell::new(1000),
    };
    let (at, turn) = {
        let prop = range
            .scene
            .breakables
            .client_made()
            .find(|prop| prop.entity == entity)
            .unwrap();
        (
            prop.frame.translation.map(f64::from),
            prop.frame.rotation.map(f64::from),
        )
    };
    let x = crate::bot_animation::rotate(turn, [1.0, 0.0, 0.0]);
    let base = (x[0].atan2(x[2]) / std::f64::consts::TAU * 65_536.0).round() as i32;
    let mut found = Vec::new();
    for quarter in 0..4 {
        range.yaw = (base + quarter * 16_384) as i16 as i32;
        let [dx, _, dz] = range.direction();
        range.feet = [
            at[0] + offset * x[0] - 2.0 * dx,
            at[1] + 0.02,
            at[2] + offset * x[2] - 2.0 * dz,
        ];
        let mut body = range.body();
        let still = range.run(&mut body, 0, 20);
        let walked = range.run(&mut body, 127, 60);
        eprintln!(
            "FOUND {entity:08X} quarter {quarter} yaw {} feet {:?} still {still:?} walked {walked:?} rays {:?} {:?} {:?}",
            range.yaw,
            range.feet,
            range.ray(0.12),
            range.ray(0.5),
            range.ray(1.5),
        );
        if still.0.abs() < 20 && still.1.abs() < 60 && walked.0 < 2000 && walked.1.abs() < 60 {
            found.push((range.feet, range.yaw));
        }
    }
    (range.feet, range.yaw) = *found.first()?;
    Some(range)
}

fn practice_range() -> PreparedScene {
    SceneAssets::load(lucy_testkit::runtime_dir())
        .unwrap()
        .prepare(GameMap::practice_range())
        .unwrap()
}

/// The Range's `C0000053` (definition `04D0`, bit 15, durability 15): it
/// goes whole at the second shot.
#[test]
#[ignore = "requires the derived 104319 data"]
fn a_prop_that_goes_lets_shots_projectiles_and_players_pass() {
    let mut range = range(practice_range(), 0xC000_0053, 0.0).unwrap();
    for shots in 0..4 {
        eprintln!(
            "GOES {shots} alive {} ray {:?} projectile {} walk {:?}",
            range.alive(15),
            range.ray(1.0),
            range.projectile(1.0),
            range.run(&mut range.body(), 127, 60),
        );
        range.shoot(1.0);
    }
    panic!("pin");
}

/// The Range's console `C0000099` (definition `04AB`, bit 31, durability
/// 25): its screen goes at the third shot, its stand stays.
#[test]
#[ignore = "requires the derived 104319 data"]
fn a_console_loses_its_screen_and_keeps_its_stand() {
    let mut range = range(practice_range(), 0xC000_0099, 0.0).unwrap();
    for shots in 0..5 {
        eprintln!(
            "STAND {shots} alive {} screen {:?} {} stand {:?} {} walk {:?}",
            range.alive(31),
            range.ray(1.5),
            range.projectile(1.5),
            range.ray(0.5),
            range.projectile(0.5),
            range.run(&mut range.body(), 127, 60),
        );
        range.shoot(1.5);
    }
    panic!("pin");
}

/// Paris's rail (model `8564`, durability 25) leaves a 0.24 m stump, which
/// is 0.1 m deeper than the rail on each side.
#[test]
#[ignore = "builds Paris's collision; requires an Overwatch 1.74 install (LUCY_GAME_DIR)"]
fn a_broken_rail_leaves_a_stump() {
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
    let scene = assets.prepare(map.clone()).unwrap();
    let rails: Vec<_> = scene
        .breakables
        .client_made()
        .filter(|prop| {
            prop.parts().len() == 3
                && prop
                    .parts()
                    .iter()
                    .any(|part| part.stands == Stands::OnceBroken && part.node == 116)
        })
        .map(|prop| prop.entity)
        .collect();
    eprintln!("RAILS {rails:08X?}");
    let mut done = 0;
    for rail in rails.into_iter().take(16) {
        if done == 3 {
            break;
        }
        let started = std::time::Instant::now();
        let scene = assets.prepare(map.clone()).unwrap();
        eprintln!("PREPARED {:?}", started.elapsed());
        let Some(mut range) = range(scene, rail, 1.0) else {
            continue;
        };
        done += 1;
        let mut leaning = range.body();
        eprintln!("LEAN {:?}", range.run(&mut leaning, 127, 60));
        for shots in 0..5 {
            eprintln!(
                "RAIL {rail:08X} {shots} high {:?} {} low {:?} {} walk {:?} leaning {:?}",
                range.ray(0.5),
                range.projectile(0.5),
                range.ray(0.12),
                range.projectile(0.12),
                range.run(&mut range.body(), 127, 60),
                (0..5)
                    .map(|_| range.run(&mut leaning, 0, 1))
                    .collect::<Vec<_>>(),
            );
            if let Some((_, entity, _)) = range.ray(0.5) {
                if entity == rail {
                    range.shoot(0.5);
                }
            }
        }
        eprintln!("ON {:?}", range.run(&mut leaning, 127, 60));
    }
    panic!("pin");
}
