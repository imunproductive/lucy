//! Heroes' moves through the player's tick: the body script on the derived
//! Practice Range scene, with its collision. Tracer's Blink and Recall;
//! Pharah's Jump Jet; Echo's ground ray. Tracer's graphs still reach a config class the VM
//! doesn't compute (`STU_038C32E8`) and `StateBlinkEffect`, neither of
//! which decides the moves tested here, so the body tolerates unknowns as
//! release builds do.

use super::*;
use lucy_content::heroes::GENJI;
use lucy_script::{
    snapshot::{ProjectedSnapshot, View},
    stream::{BodyStream, ChangeKey, DeltaKind, OWNER_SETTLE_FRAMES},
    vm::{State, StateKind, Unknowns},
    wire::Value as ScriptValue,
};
use lucy_wire::{
    commands::{Command, JUMP},
    entity::{MOVE_TO, TURNING},
};
use std::collections::BTreeSet;

mod earthshatter;

const TRACER: u64 = 0x02e0_0000_0000_0003;
const PHARAH: u64 = 0x02e0_0000_0000_0008;
const ECHO: u64 = 0x02e0_0000_0000_0206;
/// Shift and E on the command (logical buttons 35 and 36).
const BLINK: u32 = 0x08;
const RECALL: u32 = 0x10;
const DT: f64 = FRAME_MS as f64 / 1000.0;
/// The movement state's flags "fell" (taken off without a jump) and "the
/// last move touched something".
const FELL: u32 = 0x8;
const TOUCHING: u32 = 0x2_0000;

struct Player {
    scene: PreparedScene,
    world: WorldDelivery,
    frame: u32,
    card: PlayerCard,
}

impl Player {
    /// `hero` picked at the Practice Range spawn, standing for a second.
    fn spawn(hero: u64) -> Self {
        Self::spawn_in(hero, WorldDelivery::new(OWNER).unbuffered())
    }

    /// `hero` played by an AI at the Practice Range spawn
    /// ([`WorldDelivery::headless`]): his AI entity possesses the body.
    fn spawn_ai(hero: u64) -> Self {
        let difficulty = crate::ai::Difficulty::Hard.identifier();
        Self::spawn_in(
            hero,
            WorldDelivery::headless(OWNER, Some((0x8000_7001, difficulty))),
        )
    }

    fn spawn_in(hero: u64, world: WorldDelivery) -> Self {
        let mut assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        assets.set_player_unknowns(Unknowns::Tolerate);
        let scene = assets.prepare(GameMap::practice_range()).unwrap();
        Self::spawn_on(hero, scene, world)
    }

    /// `hero` picked on Hanamura's Assault (C32S2's map, the install's
    /// collision), his feet put at `feet` facing `yaw`, standing for a
    /// second.
    fn on_hanamura(hero: u64, feet: [f64; 3], yaw: i32) -> Self {
        const HANAMURA: u64 = 0x0800_0000_0000_0165;
        let runtime = lucy_testkit::runtime_dir();
        let mut assets = SceneAssets::load(&runtime).unwrap().with_collision_build(
            crate::scene_assets::install_collision_build(lucy_testkit::game_dir()),
        );
        assets.set_player_unknowns(Unknowns::Tolerate);
        let map = lucy_content::maps::MapCatalog::load(runtime.join("data"))
            .unwrap()
            .game_map(
                HANAMURA,
                crate::match_flow::ASSAULT,
                "Assault",
                false,
                &[6, 6],
            )
            .unwrap();
        let scene = assets.prepare(map).unwrap();
        let mut player = Self::spawn_on(hero, scene, WorldDelivery::new(OWNER).unbuffered());
        let body = player.scene.heroes().get(hero).unwrap().body;
        player.world.mover = Some(player.scene.player_mover_at(body, 0, feet, yaw).unwrap());
        player.idle(60, yaw);
        player
    }

    fn spawn_on(hero: u64, scene: PreparedScene, world: WorldDelivery) -> Self {
        let mut player = Self {
            scene,
            world,
            frame: FIRST_TICK,
            card: PlayerCard::default(),
        };
        player.world.started = Some(FIRST_TICK);
        let hero = player.scene.heroes().get(hero).unwrap();
        let viewer = PlayerAppearance {
            entity: OWNER,
            slot: 0,
            team: 0,
            spawn: 0,
            room: lucy_content::maps::SpawnChoice::First,
            card: &player.card,
        };
        player
            .world
            .switch(
                &player.scene,
                &viewer,
                FIRST_TICK,
                RETAIL_QUANTA,
                OWNER | 1,
                (hero, SkinTheme::default()),
                true,
            )
            .unwrap();
        assert!(player.world.body_script.is_some(), "the hero's body script");
        player.idle(60, 0);
        player
    }

    fn step(&mut self, command: Command) {
        self.frame += 1;
        let command = Command {
            frame: self.frame,
            ..command
        };
        let viewer = PlayerAppearance {
            entity: OWNER,
            slot: 0,
            team: 0,
            spawn: 0,
            room: lucy_content::maps::SpawnChoice::First,
            card: &self.card,
        };
        self.world.queue_commands(self.frame, &[command]);
        while self.world.has_input_work() {
            self.world
                .advance_input(&self.scene, &viewer, RETAIL_QUANTA, 64, None)
                .unwrap();
        }
        assert!(self.world.body_script.is_some(), "the script kept running");
    }

    fn idle(&mut self, frames: u32, yaw: i32) {
        for _ in 0..frames {
            self.step(Command {
                yaw,
                ..Command::default()
            });
        }
    }

    /// One press and release of `button`, facing `yaw`.
    fn press(&mut self, button: u32, yaw: i32) {
        self.step(Command {
            yaw,
            buttons: button,
            ..Command::default()
        });
        self.step(Command {
            yaw,
            ..Command::default()
        });
    }

    /// An enemy's hit kills him, with its messages.
    fn kill(&mut self) {
        let hit = PlayerHit {
            body: self.world.current_body().unwrap(),
            shooter: Shooter {
                source: 0x1000_0201,
                owner: None,
                team: 1,
                bot: false,
            },
            amount: 10_000.0,
            critical: false,
            loadout: None,
            frame: self.frame,
            world_tick: Some(self.frame),
            heal: false,
            tags: lucy_script::weapons::DamageTags::NONE,
            direction: None,
            environment: false,
            from: None,
            source: None,
            health_pack: false,
            pools: lucy_script::vitals::PoolKinds::ALL,
            kill: true,
        };
        let now = Duration::from_millis(u64::from(self.frame - FIRST_TICK) * 16);
        let damage = self
            .world
            .damage_body(&self.scene, &hit, self.frame, now)
            .unwrap();
        assert!(damage.killed);
    }

    fn position(&self) -> [f64; 3] {
        self.world.mover.as_ref().unwrap().pose().position
    }

    fn snapshot(&self) -> &Snapshot {
        self.world
            .body_script
            .as_ref()
            .unwrap()
            .runtime
            .snapshot()
            .unwrap()
    }

    /// Blink's charges: variable `000B` of graph `0024`.
    fn charges(&self) -> i64 {
        let (_, blink) = self
            .snapshot()
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == 0x0024)
            .unwrap();
        match blink.variables.get(&0x000b) {
            Some(ScriptValue::Integer(value)) => *value,
            Some(ScriptValue::Float(value)) => *value as i64,
            other => panic!("charges {other:?}"),
        }
    }

    /// Recall's rewind (`001A` st0) while it runs.
    fn rewind(&self) -> Option<&State> {
        self.snapshot()
            .instances
            .values()
            .find(|instance| instance.graph == 0x001a)
            .and_then(|instance| instance.states.get(&0))
            .filter(|state| state.active)
    }
}

fn horizontal(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// Native kind4 from the settled spawn: C3C810 schedules one slot16 pose;
/// `.1` is an input threshold, not seven frames of dashing.
fn mover_blink(scene: &PreparedScene, yaw: i32) -> f64 {
    let hero = scene.heroes().get(TRACER).unwrap();
    let mut mover = scene
        .player_spawn_mover(hero.body, 0, 0, lucy_content::maps::SpawnChoice::First)
        .unwrap();
    let rays = scene.movement_index();
    let command = |frame| Command {
        frame,
        yaw,
        ..Command::default()
    };
    for frame in 1..=61 {
        mover.step_pose_to(rays, command(frame), DT, None).unwrap();
    }
    let start = mover.pose().position;
    mover.blink(
        lucy_physics::mover::MoveKey {
            instance: 1,
            raw_state: 0,
            node_rid: 3,
            activation: 62,
        },
        62,
        lucy_physics::mover::blink::Blink {
            values: [7.5, 0.7, 0.1, 1.0, 1.5, 1.0, 1.0, 1.0, 1.0],
            target: None,
            heading: None,
        },
    );
    let mut frame = 62;
    mover.step_pose_to(rays, command(frame), DT, None).unwrap();
    for _ in 0..30 {
        frame += 1;
        mover.step_pose_to(rays, command(frame), DT, None).unwrap();
    }
    horizontal(start, mover.pose().position)
}

/// A yaw (in 1/65536 turns) where a Blink from spawn reaches its 7.5 m
/// and one where a wall stops it short.
fn open_and_walled(scene: &PreparedScene) -> (i32, i32) {
    let reached: Vec<(i32, f64)> = (0..16)
        .map(|eighth| eighth * 4096)
        .map(|yaw| (yaw, mover_blink(scene, yaw)))
        .collect();
    let open = reached
        .iter()
        .find(|(_, distance)| (distance - 7.5).abs() < 0.05)
        .unwrap_or_else(|| panic!("no open direction: {reached:?}"));
    let walled = reached
        .iter()
        .find(|(_, distance)| *distance < 6.0)
        .unwrap_or_else(|| panic!("no wall in reach: {reached:?}"));
    (open.0, walled.0)
}

/// Blink moves Tracer 7.5 m (graph `0024`'s `STU_A807207A`), takes one of
/// her three charges per press, refuses a press with none left and gives
/// one back every 3 s; Recall takes her back to where she was 3 s before.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn tracer_blinks_spends_charges_and_recalls() {
    let mut tracer = Player::spawn(TRACER);
    let (open, _) = open_and_walled(&tracer.scene);
    assert_eq!(tracer.charges(), 3);

    let start = tracer.position();
    let first = tracer.frame + 1;
    tracer.press(BLINK, open);
    tracer.idle(30, open);
    let after = tracer.position();
    assert!(
        (horizontal(start, after) - 7.5).abs() < 0.05,
        "{start:?} -> {after:?}"
    );
    assert_eq!(tracer.charges(), 2);

    for left in [1, 0] {
        tracer.press(BLINK, open);
        tracer.idle(10, open);
        assert_eq!(tracer.charges(), left);
    }
    // The third ends in the air over an edge: she falls and slides off it.
    // Once she stands, a press without a charge doesn't move her.
    tracer.idle(60, open);
    assert_eq!(tracer.velocity(), [0.0; 3]);
    let spent = tracer.position();
    tracer.press(BLINK, open);
    tracer.idle(10, open);
    assert_eq!(tracer.charges(), 0);
    assert!(horizontal(tracer.position(), spent) < 0.01);

    // One charge back every 3 s from the first spend (graph 0024's ChaseVar
    // toward variable 01D8, 3 s): 187.5 frames of 16 ms.
    let until = |tracer: &mut Player, frame: u32| {
        let frames = frame - tracer.frame;
        tracer.idle(frames, open);
    };
    until(&mut tracer, first + 182);
    assert_eq!(tracer.charges(), 0);
    until(&mut tracer, first + 194);
    assert_eq!(tracer.charges(), 1);
    until(&mut tracer, first + 370);
    assert_eq!(tracer.charges(), 1);
    until(&mut tracer, first + 382);
    assert_eq!(tracer.charges(), 2);

    // Walk back for a second, then Recall.
    for _ in 0..60 {
        tracer.step(Command {
            yaw: open,
            forward: -127,
            ..Command::default()
        });
    }
    for _ in 0..140 {
        tracer.idle(1, open);
    }
    let walked = tracer.position();
    tracer.step(Command {
        yaw: open,
        buttons: RECALL,
        ..Command::default()
    });
    let press = tracer.frame;
    // The wind-up ends at once: the rewind starts with the press.
    let (start_ms, kind) = tracer
        .rewind()
        .map(|state| (state.start_ms, state.kind))
        .unwrap();
    let then = {
        let recorder = tracer.world.mover.as_ref().unwrap().recorder().unwrap();
        recorder.samples()[recorder.cursor(3.0).unwrap()]
            .movement
            .position
    };
    // Her client's predicted mover follows the records through all of it.
    while tracer.rewind().is_some() {
        assert!(tracer.pose_waits(), "{}", tracer.frame - press);
        tracer.idle(1, open);
    }
    // 900 ms end within the 56th frame after the press.
    assert_eq!(tracer.frame, press + 56);
    // Zero selects the observed normal owner no-copy path. The real 10 Hz
    // recorder, not a rounded command-frame window, supplies the target.
    assert_eq!(
        kind,
        StateKind::Rewind {
            end_ms: start_ms + 900,
            frames: 0
        }
    );
    // The last playback frame stands at 896 of 900 ms: the sine curve is
    // 5e-5 short of its end there, 0.1 mm for each 2 m of the way, less
    // than half a step of the position grid. The end itself moves nobody
    // (7FE0E0), so afterwards she is free to slide from there.
    let back = tracer.position();
    assert!(horizontal(back, walked) > 1.0);
    let grid = |position: [f64; 3]| [0, 2].map(|axis| (position[axis] * 1024.0).round());
    assert_eq!(grid(back), grid(then));
}

/// Blink stops at the wall the mover meets, short of 7.5 m.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn tracer_blink_stops_at_a_wall() {
    let mut tracer = Player::spawn(TRACER);
    let (_, walled) = open_and_walled(&tracer.scene);
    let expected = mover_blink(&tracer.scene, walled);
    let start = tracer.position();
    tracer.press(BLINK, walled);
    tracer.idle(30, walled);
    let moved = horizontal(start, tracer.position());
    assert!(moved < 6.0, "{moved}");
    assert!((moved - expected).abs() < 0.05, "{moved} vs {expected}");
    assert_eq!(tracer.charges(), 2);
}

/// A Blink out of a jump into the narrow spot by Hanamura's first arch, as
/// played (2026-12-23, frames 14047 to 14059 of
/// `refs/evidence/PharahEmote/tracer-2/12-air-blink-into-a-wall-3`): her
/// feet where her client had them.
#[test]
#[ignore = "requires the derived 104319 data and the Hanamura collision"]
fn tracer_blinks_out_of_a_jump_into_a_narrow_spot_as_her_client_did() {
    let mut tracer = Player::on_hanamura(TRACER, [23.0, 0.0, 5.5], 0);
    let play = |tracer: &mut Player, frames: u32, buttons: u32, forward: i8| {
        for _ in 0..frames {
            tracer.step(Command {
                buttons,
                forward,
                ..Command::default()
            });
        }
        tracer.position()
    };
    play(&mut tracer, 6, JUMP, 0);
    play(&mut tracer, 3, 0, 0);
    assert_eq!(play(&mut tracer, 1, BLINK, 0), [23.0, 0.713_867_187_5, 5.5]);
    assert_eq!(
        play(&mut tracer, 1, BLINK, 127),
        [22.811_523_437_5, 1.400_390_625, 12.979_492_187_5]
    );
    assert_eq!(
        play(&mut tracer, 1, BLINK, 127),
        [22.811_523_437_5, 1.395_507_812_5, 12.990_234_375]
    );
}

/// What the room does after a player's command
/// (`game_service/combat.rs`): his place and his projectiles' actors for
/// every script, then a step of each flight.
struct ProjectileRoom {
    player: Player,
    combat: Combat,
}

impl ProjectileRoom {
    fn new(player: Player) -> Self {
        let combat = Combat::new(&player.scene);
        Self { player, combat }
    }

    fn step(&mut self, command: Command) {
        use crate::combat::{Shooter, ShotContext, deliver_projectiles, show_fired};

        self.player.step(command);
        let Self { player, combat } = self;
        let (scene, world, tick) = (&mut player.scene, &mut player.world, player.frame);
        let mut fired = world.take_fired();
        show_fired(combat, &mut fired, &mut [Some(world)], tick);
        let target = world.combat_target(scene, 0).unwrap();
        combat.record_poses(scene, &[target], tick);
        world.set_target_candidates(&combat.target_candidates(scene));
        let mut variables = combat.spawned_entity_variables();
        variables.extend(world.entity_variables());
        let variables = variables.into();
        combat.set_foreign_variables(&variables);
        world.set_map_variables(&variables);
        let context = ShotContext {
            quanta: RETAIL_QUANTA,
            tick,
            now: Duration::from_millis(u64::from(tick - FIRST_TICK) * 16),
        };
        let mut hits = Vec::new();
        let owner = Some(world.owner);
        world
            .advance_projectiles(tick, |source, actor, flight, runtime| {
                let shooter = Shooter {
                    source,
                    owner,
                    team: 0,
                    bot: false,
                };
                combat.step_projectile(
                    scene,
                    shooter,
                    actor,
                    flight,
                    context,
                    &mut hits,
                    |shot, path, entity| runtime.passes_weapon_filter(shot, path, entity),
                )
            })
            .unwrap();
        deliver_projectiles(scene, combat, &mut [Some(world)], tick);
        // Her messages reach the entities at the tick's end, as the
        // server's router has them (her teleport's `003F` takes the beacon).
        for message in world.take_messages() {
            combat.spawned_mut().receive_message(&message);
        }
    }

    /// Where the entity of the player's one projectile is.
    fn projectile(&mut self) -> Option<[f64; 3]> {
        let body = self.player.world.current_body().unwrap();
        let owned = self.combat.spawned_mut().owned_by(body);
        assert!(owned.len() <= 1, "{owned:?}");
        owned.first().map(|owned| owned.position)
    }
}

/// Sombra's Translocator (`0C19`): the second press puts her where her
/// beacon is, out of its flight or from the floor it came to rest on, and
/// takes the beacon away. The graph listens for it only 0.25 s (st21) after
/// the beacon is out, which is 0.1 s (st1) after the first press: 22
/// frames; a tap before that does nothing. Her throw from (24, 0, -7) along
/// Hanamura's yard came down at (24, 0.01, 4.985) in the game too
/// (2026-12-24, `refs/evidence/PharahEmote/sombra-1/02-translocator`).
#[test]
#[ignore = "requires the derived 104319 data and the Hanamura collision"]
fn sombras_translocator_takes_her_to_her_beacon_in_flight_and_at_rest() {
    const SOMBRA: u64 = 0x02e0_0000_0000_012e;
    const START: [f64; 3] = [24.0, 0.0, -7.0];
    let press = Command {
        buttons: ABILITY_2,
        ..Command::default()
    };
    for (flight, landed) in [(24, false), (80, true)] {
        let mut room = ProjectileRoom::new(Player::on_hanamura(SOMBRA, START, 0));
        room.step(press);
        for _ in 2..flight {
            room.step(Command::default());
        }
        // The beacon as the last search before the press sees it: a tick
        // lists the places before its flights go on, as the server's does,
        // so a script sees the place of two frames before.
        let searched = room.projectile().expect("the beacon is out");
        room.step(Command::default());
        room.step(Command::default());
        let Some(beacon) = room.projectile() else {
            panic!(
                "no beacon: #5875 {:?}, {} flights, {:?}",
                room.player.graph_variable(0x0c19, 5875),
                room.player
                    .world
                    .body_script
                    .as_ref()
                    .unwrap()
                    .flights
                    .len(),
                room.player.snapshot().diagnostics
            );
        };
        assert_eq!(room.player.position(), START);
        if landed {
            assert!(
                horizontal(beacon, [24.0, 0.01, 4.985]) < 0.001,
                "{beacon:?}"
            );
        }
        let mut command = press;
        let mut path = Vec::new();
        let mut teleport_records = false;
        for _ in 0..60 {
            let beacon = room.projectile();
            room.step(command);
            teleport_records |= room.player.graph_state(0x0c19, 61)
                && room
                    .player
                    .world
                    .body_script
                    .as_ref()
                    .unwrap()
                    .runtime
                    .owner_needs_records();
            command = Command::default();
            path.push((room.player.position(), beacon));
        }
        // The press runs before the frame's search: she goes where the
        // search of the frame before found room, which over a free spot is
        // the beacon's own place (to the position grid).
        let Some(at) = path
            .iter()
            .position(|(feet, _)| horizontal(*feet, START) > 0.1)
        else {
            panic!("landed {landed}: she stays: {path:?}");
        };
        let (there, beacon) = (path[at].0, searched);
        // The floor pushes the search's wider capsule up: her client's own
        // search puts her at (24, 0.130000114, 4.984775066) for the landed
        // beacon (`refs/evidence/PharahEmote/sombra-2`, 08, frame 13151).
        let height = if landed { 0.130_000_114 } else { beacon[1] };
        assert!(
            horizontal(there, beacon) < 1.0 / 1024.0 && (there[1] - height).abs() < 1.0 / 1024.0,
            "landed {landed}, frame {at}: {there:?} for {beacon:?}: {path:?}"
        );
        assert!(teleport_records, "landed {landed}: no records for her");
        // She comes to rest under it, and it is gone.
        let (rest, left) = path.last().unwrap();
        assert!(
            horizontal(*rest, beacon) < 1.0 / 1024.0 && rest[1].abs() < 0.05,
            "landed {landed}: {rest:?} for {beacon:?}"
        );
        assert_eq!(*left, None, "landed {landed}");
    }
}

/// The target of Widowmaker's grapple pull (`005A` st1, a `MoveTo` with
/// `m_EA99616F`) is the free spot of a temporary character at the hook's
/// destination (`0x7FF789C4A8A0`), as her client puts it. Recorded in the
/// game (2026-11-19, owdbg probe of the kind-1 begin `0x7FF789B53CC0`,
/// block `+0x20` target, `+0x30` destination, `+0x50` surface; refs
/// report `Grapple.md` "DayGrapple2"): under the Range spawn's ceiling
/// (the `0x1B9F` player clip at y 11.2633, normal down) the capsule is
/// stopped 0.075 m below the destination, not 2 m (the goal, her height
/// below it); at a wall it ends 0.08 m past the goal. The other three are
/// from a later session (`Grapple.md` "DayGrapple3"): the `0x04C0`
/// ceiling above the spawn, a ledge face, and a wall's top edge, where the
/// capsule stands on the top only 0.06 m out.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn widowmakers_pull_targets_the_free_spot_her_client_finds() {
    use lucy_physics::mover::{Behaviour, MoveKey, MoveTo, Speed};
    const WIDOWMAKER: u64 = 0x02e0_0000_0000_000a;
    let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    let scene = assets.prepare(GameMap::practice_range()).unwrap();
    let body = scene.heroes().get(WIDOWMAKER).unwrap().body;
    // Feet, destination, surface, the client's target (f32 as recorded).
    let recorded: [[[f32; 3]; 4]; 5] = [
        [
            [54.565_43, 1.0, 42.147_46],
            [54.565_43, 11.263_25, 43.692_272],
            [0.0, -1.0, 0.0],
            [54.565_43, 11.188_249, 43.692_272],
        ],
        [
            [44.0, 1.0, 22.0],
            [48.399_193, 2.726_54, 28.485_128],
            [0.167_743, -0.0, 0.985_831],
            [48.535_904, 1.726_54, 29.040_054],
        ],
        [
            [54.565_43, 1.0, 42.147_46],
            [54.565_43, 12.661_688, 43.938_793],
            [0.0, -1.0, 0.0],
            [54.565_43, 11.193_249, 43.938_793],
        ],
        [
            [54.565_43, 2.171_875, 44.095_703],
            [54.565_43, 4.130_847, 45.696_16],
            [-0.167_74, 0.0, -0.985_831],
            [54.479_885, 3.130_847, 45.193_398],
        ],
        [
            [54.479_492, 2.162_109, 45.193_36],
            [54.479_492, 6.476_256, 29.229_56],
            [0.167_743, 0.0, 0.985_831],
            [54.489_937, 6.420_997, 29.290_888],
        ],
    ];
    for [feet, destination, surface, client] in recorded {
        let feet = feet.map(f64::from);
        let mut mover = scene.player_mover_at(body, 0, feet, 0).unwrap();
        let pull = MoveTo {
            destination: destination.map(f64::from),
            surface: surface.map(f64::from),
            free_spot: true,
            speed: Speed::MetresPerSecond(20.0),
            acceleration: 100.0,
            slow_radius: 0.0,
            lateral_seconds: 0.3,
            stuck_distance: 1.0,
            stuck_seconds: 0.3,
            exit_horizontal: 10_000.0,
            exit_vertical: 10_000.0,
            exit_total: 10_000.0,
            exit_on_end: false,
            abort_past: true,
            refresh: false,
        };
        let key = MoveKey {
            instance: 1,
            raw_state: 1,
            node_rid: 2,
            activation: 1,
        };
        let command = Command {
            frame: 1,
            ..Command::default()
        };
        mover
            .step_pose_to(
                scene.movement_index(),
                command,
                DT,
                Some((key, &Behaviour::MoveTo(pull))),
            )
            .unwrap();
        let target = mover.move_target().unwrap();
        // Within a few f32 steps of the recorded values.
        assert!(
            (0..3).all(|axis| (target[axis] - f64::from(client[axis])).abs() < 2e-5),
            "{target:?} vs the client's {client:?}"
        );
    }
}

/// Widowmaker's pull from the Range spawn with the kind-1 block her client
/// began (destination `+0x30`, surface `+0x40`, `005A` st1's numbers), then
/// with `walk` the ledge pull `005A` case 2 hands the mover from the next
/// frame (`STU_1F5ED928` st30: the hook point, 0.2 s) until the mover
/// reports it done, then `after` frames without either: how many frames
/// the pull drove, how it ended, how many the walk took, and the movement
/// state (as a correction carries it) on every frame.
struct Pulled {
    mover: lucy_physics::mover::Mover,
    driven: u32,
    end: lucy_physics::mover::MoveEnd,
    velocity: [f64; 3],
    walked: u32,
    path: Vec<[f64; 3]>,
    poses: Vec<Movement>,
}

fn pull_from_the_spawn(
    destination: [f64; 3],
    surface: [f64; 3],
    walk: Option<[f64; 3]>,
    after: u32,
) -> Pulled {
    use lucy_physics::mover::{Behaviour, BehaviourRequest, MoveKey, MoveTo, PathWalk, Speed};
    const WIDOWMAKER: u64 = 0x02e0_0000_0000_000a;
    let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    let scene = assets.prepare(GameMap::practice_range()).unwrap();
    let body = scene.heroes().get(WIDOWMAKER).unwrap().body;
    let rays = scene.movement_index();
    let mut mover = scene
        .player_mover_at(body, 0, [54.565_43, 1.0, 42.147_46], 0)
        .unwrap();
    let pull = Behaviour::MoveTo(MoveTo {
        destination,
        surface,
        free_spot: true,
        speed: Speed::MetresPerSecond(20.0),
        acceleration: 100.0,
        slow_radius: 0.0,
        lateral_seconds: f64::from(0.3_f32),
        stuck_distance: 1.0,
        stuck_seconds: f64::from(0.3_f32),
        exit_horizontal: 10_000.0,
        exit_vertical: 10_000.0,
        exit_total: 10_000.0,
        exit_on_end: false,
        abort_past: true,
        refresh: false,
    });
    let key = |raw_state, node_rid| MoveKey {
        instance: 1,
        raw_state,
        node_rid,
        activation: 1,
    };
    let command = |frame| Command {
        frame,
        ..Command::default()
    };
    let mut poses = Vec::new();
    let mut frame = 0;
    let mut run = |mover: &mut lucy_physics::mover::Mover,
                   behaviour: Option<(MoveKey, &Behaviour)>,
                   mut ending: Option<BehaviourRequest<'_>>| loop {
        frame += 1;
        let active = behaviour.map(|(key, params)| BehaviourRequest {
            key,
            params,
            priority: 0.0,
            start_frame: None,
            end_frame: None,
        });
        mover
            .step_pose_requests(
                rays,
                command(frame),
                DT,
                active.into_iter().chain(ending.take()),
            )
            .unwrap();
        poses.push(mover.pose());
        if let Some((_, end)) = mover.move_ends().first() {
            break (*end, frame);
        }
    };
    let (end, driven) = run(&mut mover, Some((key(1, 2), &pull)), None);
    let velocity = mover.pose().velocity;
    let walk = walk.map(|point| {
        Behaviour::PathWalk(PathWalk {
            point,
            seconds: f64::from(0.2_f32),
        })
    });
    // These captured ordinary state exits call slot5 on the next pose.
    // Omitting a request means event7 destruction, which is not that exit.
    let ended_pull = BehaviourRequest {
        key: key(1, 2),
        params: &pull,
        priority: 0.0,
        start_frame: Some(1),
        end_frame: Some(driven + 1),
    };
    let walked = walk.as_ref().map_or(0, |walk| {
        run(&mut mover, Some((key(30, 46), walk)), Some(ended_pull)).1 - driven
    });
    let mut frame = driven + walked;
    let ending = walk.as_ref().map_or(ended_pull, |walk| BehaviourRequest {
        key: key(30, 46),
        params: walk,
        priority: 0.0,
        start_frame: Some(driven + 1),
        end_frame: Some(frame + 1),
    });
    for after_frame in 0..after {
        frame += 1;
        mover
            .step_pose_requests(
                rays,
                command(frame),
                DT,
                (after_frame == 0).then_some(ending).into_iter(),
            )
            .unwrap();
        poses.push(mover.pose());
    }
    Pulled {
        mover,
        driven,
        end,
        velocity,
        walked,
        path: poses.iter().map(|pose| pose.position).collect(),
        poses,
    }
}

/// Each of her client's samples (component 4, the feet plus 1 m, as
/// printed) is a frame of `path`.
fn assert_on_path(path: &[[f64; 3]], samples: &[[f64; 3]]) {
    for sample in samples {
        let feet = [sample[0], sample[1] - 1.0, sample[2]];
        assert!(
            path.iter()
                .any(|at| (0..3).all(|axis| (at[axis] - feet[axis]).abs() < 1e-4)),
            "{feet:?} not on {path:?}"
        );
    }
}

/// Widowmaker's pull at a wall face (`005A` st1 from the Range spawn, look
/// 90° and 20° up), as her client ran it (2026-11-19, owdbg session C:
/// the mover's velocity at each tick, `Grapple.md` "DayGrapple5"). The
/// exit limits are unset (10000, nothing held), so the frame that would
/// land on the target keeps the pull's velocity and runs into the wall,
/// which turns it along the face; the feet end past the target, so the
/// grapple's check after the move blocks it on that frame (slot 18
/// `0x7FF789B573C0`). She leaves the wall rising at 8.8 m/s along it, the
/// wall's top lip and the next wall turn her, and she lands 3.6 m along
/// the wall, where her client rested.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn widowmakers_pull_at_a_wall_keeps_its_velocity_and_rests_where_her_client_did() {
    use lucy_physics::mover::MoveEnd;
    let pulled = pull_from_the_spawn(
        [60.397_644, 4.622_823, 42.147_46],
        [-0.985_831, 0.0, 0.167_742],
        None,
        120,
    );
    // Her client's behaviour drove 19 ticks; the velocity its end (slot 5
    // `0x7FF789B539B0`) found, f32 as recorded.
    assert_eq!((pulled.driven, pulled.end), (19, MoveEnd::Blocked));
    assert_eq!(pulled.velocity, [0.554_687_5, 8.826_171_875, 3.257_812_5]);
    // The movement state her client's tick had on each of those frames
    // (flags 0x18 in session C): the begin took her off the ground and set
    // the air ticks to 0, and only the lateral share counts them while the
    // move drives (no transitions: she neither lands nor counts air ticks
    // otherwise); the move's record holds its phase and the checkpoint,
    // which starts at her feet (the first frame's check counts one frame
    // there). A correction that carries these lets her client's replay go
    // on with the same move instead of beginning it again.
    let spawn = [54.565_429_687_5, 1.0, 42.147_460_937_5];
    let driven = &pulled.poses[..19];
    for (frame, pose) in (1..).zip(driven) {
        assert_eq!(pose.flags & !TOUCHING, FELL | MOVE_TO, "frame {frame}");
        assert_eq!(pose.air_ticks, frame, "frame {frame}");
        let record = pose.move_to.unwrap();
        assert_eq!(
            record.phase,
            if frame < 19 { 1 } else { 2 },
            "frame {frame}"
        );
    }
    let first = driven[0].move_to.unwrap();
    assert_eq!((first.checkpoint, first.still), (spawn, 1));
    // The frame after, the state let it go: the end cleared the flag.
    let after = pulled.poses[19];
    assert_eq!((after.flags & MOVE_TO, after.move_to), (0, None));
    // Past the wall's top lip, and past the next wall.
    assert_on_path(
        &pulled.path,
        &[[59.4990, 6.5518, 43.9248], [59.1377, 5.9805, 44.6191]],
    );
    // Where her client rested (component 4 (58.128906, 2.0, 44.796875)).
    assert_eq!(
        pulled.mover.pose().position,
        [58.128_906_25, 1.0, 44.796_875]
    );
}

/// Widowmaker's pull at a wall's top (`005A` st1 from the Range spawn,
/// yaw 180°, pitch16 −2720), as her client ran it (2026-11-19, owdbg
/// sessions `grapple6a` and `grapple6b`, `Grapple.md` "DayGrapple6"). The
/// hook meets the wall's face below its top; the free spot lies behind a
/// solid lip at z 29.2 that her capsule meets on the way, which turns the
/// pull up and along the lip. She rises to the target's height against it
/// and stays within 1 m of her last checkpoint: 0.3 s later (19 frames of
/// 16 ms) and more than 1 m from the target the move blocks, on the 69th
/// driven frame as the server ran it in `grapple6b`, with the velocity her
/// client's mover had there (its end, slot 5 `0x7FF789B539B0`). Her
/// client's path passes the lip and the top, and she rests where it
/// rested.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn widowmakers_pull_at_a_wall_top_holds_against_the_lip_and_rests_where_her_client_did() {
    use lucy_physics::mover::MoveEnd;
    let pulled = pull_from_the_spawn(
        [54.565_43, 6.425_825, 27.435_92],
        [0.167_743, -3.113_021e-7, 0.985_831],
        None,
        240,
    );
    assert_eq!((pulled.driven, pulled.end), (69, MoveEnd::Blocked));
    assert_eq!(
        pulled.velocity,
        [0.030_273_437_5, 0.024_414_062_5, -0.004_882_812_5]
    );
    // At the lip and held at the top.
    assert_on_path(
        &pulled.path,
        &[[54.7559, 7.2910, 29.6943], [54.9424, 7.7344, 29.6631]],
    );
    assert_eq!(
        pulled.mover.pose().position,
        [55.086_914_062_5, 1.0, 30.386_718_75]
    );
}

/// Widowmaker's grapple to a ledge's face just under its top (`005A` from
/// the Range spawn, yaw −30°, 14° up), then the ledge pull (`005A` case 2,
/// `STU_1F5ED928` st30, mover behaviour kind 10), as her client ran them
/// (2026-11-19, owdbg session `ledge3`, `Grapple.md` "DayLedgePull2"). The
/// pull stops under the lip; the walk starts from her feet there, and her
/// client's path build (`0x7FF789B5EC50`, set-up `0x7FF789B578B0`) found
/// three points, the last in the air over the ledge; with no component 86
/// on her body it cast no ledge probes. Over 0.2 s she walks up along it,
/// each tick's velocity her client's to the bit; the last tick, without
/// forward input, moves at a quarter of the cap (path length / 0.2 s), so
/// she drifts over the top, lands on it and rests where her client rested.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn widowmakers_ledge_pull_walks_her_onto_the_ledge_where_her_client_did() {
    use lucy_physics::mover::MoveEnd;
    use lucy_wire::entity::NAV_PATH;
    // The hook point (her client's walk block `+0x30`) and its normal.
    let hook = [52.531_166, 3.514_61, 45.671_169];
    let pulled = pull_from_the_spawn(hook, [0.986_533, 0.0, -0.163_562], Some(hook), 60);
    // The velocity her client's kind-1 end (slot 5 `0x7FF789B539B0`)
    // found: the pull blocked under the lip.
    assert_eq!((pulled.driven, pulled.end), (13, MoveEnd::Blocked));
    assert_eq!(pulled.velocity, [0.0, 7.630_859_375, 0.0]);
    // Her feet when the walk began: her client's block `+0x20`.
    let start = pulled.poses[12].position;
    assert_eq!(start, [53.045_898_437_5, 2.596_679_687_5, 45.623_046_875]);
    // The velocity after each tick of the walk (kind 10's slot 11
    // `0x7FF789B53130` read it at the next tick, its end at the last).
    let client = [
        [0.483_398_437_5, 7.932_617_187_5, -2.868_164_062_5],
        [-0.039_062_5, 8.107_421_875, -2.378_906_25],
        [-0.472_656_25, 8.206_054_687_5, -1.954_101_562_5],
        [-0.830_078_125, 8.255_859_375, -1.593_75],
        [-1.119_140_625, 8.273_437_5, -1.294_921_875],
        [-1.362_304_687_5, 8.271_484_375, -1.051_757_812_5],
        [-1.587_890_625, 8.268_554_687_5, -0.700_195_312_5],
        [-1.829_101_562_5, 8.248_046_875, -0.043_945_312_5],
        [-2.019_531_25, 8.188_476_562_5, 0.506_835_937_5],
        [-2.168_945_312_5, 8.110_351_562_5, 0.953_125],
        [-2.279_296_875, 8.030_273_437_5, 1.304_687_5],
        [-2.374_023_437_5, 7.950_195_312_5, 1.594_726_562_5],
        [-0.602_539_062_5, 1.978_515_625, 0.430_664_062_5],
    ];
    assert_eq!(pulled.walked, 13);
    let walk = &pulled.poses[13..26];
    for (tick, (pose, velocity)) in walk.iter().zip(client).enumerate() {
        assert_eq!(pose.velocity, velocity, "tick {tick}");
        assert_eq!(pose.flags & !TOUCHING, FELL | NAV_PATH, "tick {tick}");
        let record = pose.nav_path.unwrap();
        assert_eq!(record.state, if tick < 12 { 1 } else { 2 }, "tick {tick}");
    }
    // Her client's polyline: the lifted start, a turn, and a point in the
    // air over the ledge (no ledge probe point); the cap is the path's
    // length over 0.2 s, 8.448872 on her client (an ulp apart: the
    // `rsqrtss` estimate in the lengths differs between CPUs).
    let record = walk[0].nav_path.unwrap();
    assert_eq!(
        &record.points[..usize::from(record.count)],
        [
            [53.125, 3.152_681_6, 45.375],
            [52.875, 4.023_315_4, 45.375],
            [52.625, 4.723_022_5, 45.625],
        ]
    );
    assert!((record.cap - 8.448_872).abs() <= 1e-6, "{}", record.cap);
    // The frame after, the state let it go: the end cleared the flag.
    let after = pulled.poses[26];
    assert_eq!((after.flags & NAV_PATH, after.nav_path), (0, None));
    // Her client's samples: up the walk, over the top, touching down.
    assert_on_path(
        &pulled.path,
        &[
            [53.0312, 4.1162, 45.4824],
            [52.9053, 4.7764, 45.4414],
            [52.7275, 5.2891, 45.5508],
            [52.6006, 4.9434, 45.6396],
        ],
    );
    // Where her client rested (component 4 (52.6006, 4.9492, 45.6396)).
    assert_eq!(
        pulled.mover.pose().position,
        [52.600_585_937_5, 3.949_218_75, 45.639_648_437_5]
    );
}

/// Jump cancels Widowmaker's pull (`005A` st3, a LogicalButton 11 from
/// 0.02 s into it) and she flies on with its velocity: the state leaves
/// `m_AE1CEDB5` unset, so the behaviour's end (slot 5 `0x7FF789B539B0`)
/// takes nothing off, and the frames after it are ordinary ones in the
/// air: gravity (17.52 m/s²), and her body's air friction on the
/// horizontal speed above 5.5 m/s (0.35 a second for each m/s of it, times
/// her 5.5 m/s run: `decel_air_*`). Upstream's server dropped her there
/// until ORPHEUS 373230ad.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn a_jump_that_cancels_widowmakers_pull_keeps_its_velocity() {
    const WIDOWMAKER: u64 = 0x02e0_0000_0000_000a;
    const HOOK: u32 = 0x08;
    let mut widow = Player::spawn(WIDOWMAKER);
    let look = |buttons| Command {
        yaw: 16_384,
        pitch: -3641,
        buttons,
        ..Command::default()
    };
    let pulling = |widow: &Player| widow.graph_state(0x005a, 1);
    widow.step(look(HOOK));
    let begun = (0..60).any(|_| {
        widow.step(look(0));
        pulling(&widow)
    });
    assert!(begun, "the hook met the wall");
    for _ in 0..8 {
        widow.step(look(0));
    }
    assert!(pulling(&widow) && !widow.grounded());
    // The jump's own frame is still the pull's; its state ends there.
    widow.step(look(JUMP));
    let pulled = widow.velocity();
    assert!(!pulling(&widow));
    assert!((pulled[0].hypot(pulled[1]).hypot(pulled[2]) - 20.0).abs() < 0.01);
    let mut before = pulled;
    for frame in 1..=3 {
        widow.step(look(0));
        let after = widow.velocity();
        let speed = before[0].hypot(before[2]);
        let kept = 1.0 - (speed - 5.5) * 0.35 * 5.5 * 0.016 / speed;
        let expected = [
            before[0] * kept,
            before[1] - 17.52 * 0.016,
            before[2] * kept,
        ];
        for axis in 0..3 {
            // Velocities are on a grid of 1/512 m/s.
            assert!(
                (after[axis] - expected[axis]).abs() < 1.0 / 512.0,
                "frame {frame}: {before:?} to {after:?}, expected {expected:?}"
            );
        }
        before = after;
    }
}

/// Pharah's Jump Jet (graph `0027` node 1, `STU_FF3471E9`): the vertical
/// velocity set to 0 and `(sin yaw, 2, cos yaw) * 10` added for one pose
/// lift her off the ground well above a jump's 1 m, forward along her yaw;
/// she comes down and rests (from the spawn facing +z she lands on a ledge
/// 6 m higher).
fn jump_jet_lifts_her_off_the_ground(mut pharah: Player) {
    let start = pharah.position();
    pharah.press(BLINK, 0);
    let mut top = start[1];
    for _ in 0..60 {
        pharah.idle(1, 0);
        top = top.max(pharah.position()[1]);
    }
    assert!(top - start[1] > 2.0, "{start:?} rose to {top}");
    pharah.idle(300, 0);
    let end = pharah.position();
    assert!(
        end[1] < top && end[2] > start[2],
        "{start:?} -> top {top} -> {end:?}"
    );
    pharah.idle(30, 0);
    assert_eq!(pharah.position(), end);
}

#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn pharahs_jump_jet_lifts_her_off_the_ground() {
    jump_jet_lifts_her_off_the_ground(Player::spawn(PHARAH));
}

#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn pharahs_hover_replays_the_native_uncorrected_ascent() {
    let mut pharah = Player::spawn(PHARAH);
    let feet = [54.5654296875, 1.0, 20.171875];
    let body = pharah.scene.heroes().get(PHARAH).unwrap().body;
    pharah.world.mover = Some(pharah.scene.player_mover_at(body, 0, feet, 0).unwrap());
    pharah.idle(60, 0);
    assert_eq!(pharah.position(), feet);

    // Native run3 command4997 begins the held jump; frames4997..5124 had
    // no accepted movement corrections (the first was5149). These are
    // captured client feet/velocity, not values generated by this mover.
    // The real 0025 graph supplies behaviour6's acceleration/damping and
    // fuel gates; without Hover support the ordinary jump falls instead.
    let samples = [
        (1, 1.091796875, 5.7197265625),
        (2, 1.1787109375, 5.439453125),
        (4, 1.33984375, 4.87890625),
        (8, 1.607421875, 3.7578125),
        (16, 1.970703125, 2.857421875),
        (32, 2.8837890625, 3.9052734375),
        (64, 4.9609375, 4.109375),
        (128, 9.1484375, 4.111328125),
    ];
    let mut elapsed = 0;
    for (frame, height, vertical_speed) in samples {
        while elapsed < frame {
            pharah.step(Command {
                buttons: JUMP,
                ..Command::default()
            });
            elapsed += 1;
        }
        let record = pharah.world.mover.as_ref().unwrap().record();
        assert_eq!(
            record.position,
            [feet[0], height, feet[2]],
            "native Hover feet after {frame} commands"
        );
        assert_eq!(
            record.velocity,
            [0.0, vertical_speed, 0.0],
            "native Hover velocity after {frame} commands"
        );
        assert_eq!(record.frame, Some(pharah.frame));
    }
    assert!(
        pharah
            .snapshot()
            .instances
            .values()
            .find(|instance| instance.graph == 0x0025)
            .unwrap()
            .states[&6]
            .active,
        "the authored Hover state is running"
    );
}

/// An AI hero's body (an AI entity possesses it) takes its graphs'
/// velocity actions through the same mover path as a player's.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn an_ai_pharahs_jump_jet_lifts_her_off_the_ground() {
    let pharah = Player::spawn_ai(PHARAH);
    assert!(pharah.world.is_headless());
    let graphs = pharah.scene.graphs();
    assert!(
        graphs.ai_definitions().definition(PHARAH).is_some(),
        "her AI entity possesses her body"
    );
    jump_jet_lifts_her_off_the_ground(pharah);
}

/// Echo's body graph `1DFC` keeps a RayCast (st10) 2.5 m down from a
/// quarter metre over her feet against the map (ray profile `002C.097`),
/// its hit bound to #2413, which her glide waits to be false: standing at
/// the spawn, it meets the ground.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn echos_ground_ray_meets_the_floor_she_stands_on() {
    let echo = Player::spawn(ECHO);
    let snapshot = echo.snapshot();
    let (&body, _) = snapshot
        .instances
        .iter()
        .find(|(_, instance)| instance.graph == 0x1dfc)
        .unwrap();
    assert_eq!(
        snapshot.resolved_bindings.get(&(body, 2413)),
        Some(&ScriptValue::Bool(true))
    );
    assert!(
        !snapshot
            .assumptions
            .iter()
            .any(|item| item.answer.starts_with("casts nothing")),
        "{:?}",
        snapshot.assumptions
    );
}

const DOOMFIST: u64 = 0x02e0_0000_0000_012f;
const ABILITY_1: u32 = 0x08;
const ABILITY_2: u32 = 0x10;

/// The angle (radians, -π..π) from the heading `yaw` to the flat move
/// (`dx`, `dz`).
fn off_heading(dx: f64, dz: f64, yaw: i32) -> f64 {
    let facing = f64::from(yaw) * std::f64::consts::TAU / 65536.0;
    (dx.atan2(dz) - facing + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU)
        - std::f64::consts::PI
}

impl Player {
    /// Whether a pose of the last frame waits to go to the owner.
    fn pose_waits(&self) -> bool {
        let script = self.world.body_script.as_ref().unwrap();
        let history = script.corrections.as_ref().unwrap();
        history.candidate(self.frame, true).is_some()
    }

    /// Graph `0D06`'s state `raw` (Rocket Punch) is on.
    fn punch_state(&self, raw: u16) -> bool {
        self.graph_state(0x0d06, raw)
    }

    /// State `raw` of an instance of `graph` is on.
    fn graph_state(&self, graph: u32, raw: u16) -> bool {
        self.snapshot()
            .instances
            .values()
            .filter(|instance| instance.graph == graph)
            .any(|instance| instance.states.get(&raw).is_some_and(|state| state.active))
    }

    /// How many times state `raw` of the first instance of `graph` began.
    fn graph_activation(&self, graph: u32, raw: u16) -> u16 {
        self.snapshot()
            .instances
            .values()
            .find(|instance| instance.graph == graph)
            .and_then(|instance| instance.states.get(&raw))
            .map_or(0, |state| state.activation)
    }

    /// Instance variable `var` of the first instance of `graph`.
    fn graph_variable(&self, graph: u32, var: u32) -> Option<&ScriptValue> {
        self.snapshot()
            .instances
            .values()
            .find(|instance| instance.graph == graph)?
            .variables
            .get(&var)
    }

    fn velocity(&self) -> [f64; 3] {
        self.world.mover.as_ref().unwrap().pose().velocity
    }

    fn grounded(&self) -> bool {
        self.world.mover.as_ref().unwrap().pose().flags & FELL == 0
    }

    /// The id of the first instance of `graph`.
    fn instance_of(&self, graph: u32) -> u16 {
        *self
            .snapshot()
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == graph)
            .unwrap()
            .0
    }

    /// His statescript as his owner frames project it now.
    fn owner_projection(&self) -> ProjectedSnapshot {
        let runtime = &self.world.body_script.as_ref().unwrap().runtime;
        runtime
            .encoder()
            .project(runtime.snapshot().unwrap(), View::Owner)
            .unwrap()
    }
}

/// His owner frames as `queue_delta` makes them, each one acknowledged at
/// once.
struct OwnerChunks(BodyStream<ProjectedSnapshot>);

impl OwnerChunks {
    /// The full owner frame and the initial delta, acknowledged.
    fn start(player: &Player) -> Self {
        let runtime = &player.world.body_script.as_ref().unwrap().runtime;
        let encoder = runtime.encoder();
        let mut stream = BodyStream::new(OWNER | 1);
        stream.create_arrived();
        let full = encoder
            .queue_full(&mut stream, &player.owner_projection())
            .unwrap();
        stream.arrived(full.last);
        let mut chunks = Self(stream);
        chunks.queue(player, DeltaKind::InitialOwner(player.frame));
        chunks
    }

    /// The keys of the correction his last frame makes go; none when
    /// nothing his client holds changed.
    fn correction(&mut self, player: &Player) -> Option<BTreeSet<ChangeKey>> {
        self.queue(
            player,
            DeltaKind::Correction(player.frame + OWNER_SETTLE_FRAMES),
        )
    }

    fn queue(&mut self, player: &Player, kind: DeltaKind) -> Option<BTreeSet<ChangeKey>> {
        let runtime = &player.world.body_script.as_ref().unwrap().runtime;
        let chunk = runtime
            .encoder()
            .queue_delta(
                &mut self.0,
                &player.owner_projection(),
                kind,
                runtime.frame_ms(),
            )
            .unwrap()?;
        let keys = self.0.sent(chunk.last).unwrap().changes.clone();
        assert!(self.0.arrived(chunk.last).advanced);
        Some(keys)
    }
}

/// C32S2's checkpoint 10 on Hanamura as game session s3 played it
/// (`D:/Temp/df7/s3/cp10_slam`, `refs/reports/Doomfist.md` §14-15): from his
/// feet at (5.106, 7.810, 7.769) facing 80.7° (view 14692) and looking 15°
/// down (2731), a jump walking forward for 19 frames (7512-7530), 13
/// frames of nothing, then E for one frame (7544). His ground ray (`0B27`
/// st8) misses from 7534, so st7 begins the landing search st6 (with st5
/// and st66, the preview). The press (st63 sets `#1321`) opens the search's
/// gate; it finds the point and the transition `#1627 && #1321` begins the
/// flight (st31, st9) in the press's own frame, and st31's begin aborts the
/// button state st64 before the release (7545) can stop the ability. His
/// owner frames carry the ray and the search: left out, his client never
/// ran them, waited a round trip for the server's point, and its st64
/// stopped the tapped slam (its flight showed 3 frames late, after the
/// server's chunk rolled it back). The flight's chase of `#10472e` (st17,
/// toward the variable `#10471e`, so it steps each frame on both sides)
/// makes no correction go: in s3 one went every frame of the flight.
#[test]
#[ignore = "requires the derived 104319 data and the install (Hanamura's collision)"]
fn doomfists_tapped_airborne_slam_flies_from_the_press_frame() {
    const FEET: [f64; 3] = [5.106_445_312_5, 7.809_570_312_5, 7.768_554_687_5];
    let view = Command {
        yaw: 14692,
        pitch: 2731,
        ..Command::default()
    };
    let mut doomfist = Player::on_hanamura(DOOMFIST, FEET, view.yaw);
    assert_eq!(doomfist.position(), FEET);
    // s3's server poses (`lucy::pose`, frames 7512 on); his client's
    // own prediction matched them to the millimetre until the press.
    for frame in 7512..=7531 {
        doomfist.step(Command {
            forward: if frame > 7512 { 127 } else { 0 },
            buttons: if frame < 7531 { JUMP } else { 0 },
            ..view
        });
    }
    let mut preview = None;
    for frame in 7532..=7543 {
        doomfist.step(view);
        if preview.is_none() && doomfist.graph_state(0x0b27, 6) {
            preview = Some(frame);
        }
    }
    assert_eq!(preview, Some(7534));
    assert_eq!(
        doomfist.position(),
        [7.032_226_562_5, 8.515_625, 8.083_007_812_5]
    );
    let slam = doomfist.instance_of(0x0b27);
    let owner = doomfist.owner_projection();
    assert!(
        owner.state(slam, 6).is_some(),
        "the landing search goes out"
    );
    assert!(owner.state(slam, 8).is_some(), "the ground ray goes out");
    let mut chunks = OwnerChunks::start(&doomfist);
    // 7544: the press begins the flight.
    doomfist.step(Command {
        buttons: ABILITY_2,
        ..view
    });
    assert!(doomfist.graph_state(0x0b27, 9), "the flight begins");
    assert!(!doomfist.graph_state(0x0b27, 64), "st31 aborted st64");
    assert!(doomfist.graph_state(0x0b27, 17), "the chase runs");
    // The point his client's own search found in df8 s1 (#431 at its
    // press frame 7088, `D:/Temp/df8/s1/cp10_slam.jsonl`; the same jump and
    // view), to its f32 step (9.5e-7 at 10): the server's was 1.7 m short,
    // (18.556, 4.143, 9.973), before it searched as the client does.
    let Some(ScriptValue::Vector(point)) = doomfist.graph_variable(0x0b27, 431) else {
        panic!("no landing point");
    };
    let client = [
        20.236_936_569_213_867,
        4.176_490_306_854_248,
        10.249_571_800_231_934,
    ];
    assert!(
        point
            .iter()
            .zip(client)
            .all(|(a, b)| (a - b).abs() <= 9.6e-7),
        "{point:?}"
    );
    let flight = chunks.correction(&doomfist).expect("the press's chunk");
    assert!(flight.contains(&ChangeKey::State(slam, 9)), "{flight:?}");
    // 7545: his first move toward the point, as his client made it (7089).
    doomfist.step(view);
    assert_eq!(
        doomfist.velocity(),
        [23.479_492_187_5, -7.672_851_562_5, 3.852_539_062_5]
    );
    assert_eq!(
        doomfist.position(),
        [7.493_164_062_5, 8.340_820_312_5, 8.158_203_125]
    );
    // The flight's other changes: 0.15 s after the search ended (st65,
    // 120 704 + 150 ms, in frame 7553) the preview's entity st5 ends (his
    // client's st5/st65 ended at 7097, the same frame), and at 7558 the
    // ground ray (3 m down from 0.25 m above his feet) meets the ground
    // (#2413) on the way to his client's point. The ray's hit is bound to
    // the ray (slot 0) as his client binds it, so his client casts it
    // itself and no correction goes for it: one that listed #2413 without
    // the binding unbound it there, and from then on only the server's
    // frames changed it, as restores that wake no watcher (df10 s2
    // cp4_bufslam: `0B27` st7 never watched `#10473e`, so a slam pressed
    // during Rising Uppercut flew 2 frames late on his client).
    let ray_hit = |doomfist: &Player| {
        doomfist
            .snapshot()
            .resolved_bindings
            .get(&(slam, 2413))
            .cloned()
    };
    let bound: Vec<_> = doomfist.snapshot().bindings[&(slam, 2413)]
        .iter()
        .map(|binding| (binding.raw_state, binding.slot))
        .collect();
    assert_eq!(bound, [(8, 0)]);
    let mut corrections = Vec::new();
    let mut hit = None;
    for frame in 7545..7560 {
        assert!(doomfist.graph_state(0x0b27, 17), "frame {frame}");
        if let Some(keys) = chunks.correction(&doomfist) {
            corrections.push((frame, keys));
        }
        if hit.is_none() && ray_hit(&doomfist) == Some(ScriptValue::Bool(true)) {
            hit = Some(frame);
        }
        doomfist.step(view);
    }
    let [(7553, ended)] = &corrections[..] else {
        panic!("{corrections:?}");
    };
    assert!(
        ended.contains(&ChangeKey::State(slam, 5)) && ended.contains(&ChangeKey::State(slam, 65)),
        "{ended:?}"
    );
    assert_eq!(hit, Some(7558));
}

/// C32S2 on Hanamura, game session car4 (`D:/Temp/ma/car4`, refs
/// `MapEntities.md` "MapAnim"): Doomfist stands 2 m from the car 80000380
/// (`03B7`, idle-animated: its body bobs on bone 1 of clip `11B3`) and
/// walks into it (3481-3574), then stands against it. The car's 0x1000
/// hulls stop him where his client did (3505; without them he walked on
/// through the car) and push him on as they bob. Each command poses the
/// car at its view time (the logged `extra`; the client's comp27 clock
/// matched it to within a frame). This replay equals the live server's
/// poses on all 242 frames; the client's own samples equal them on 69 of
/// 95, the others one 1/1024 m step apart (3516-3583, 3611-3664, the same
/// with the car posed 8-24 ms later or earlier; not traced), listed here
/// where they are equal.
#[test]
#[ignore = "requires the derived 104319 data and the install (Hanamura's collision)"]
fn doomfist_walks_into_a_hanamura_car_and_stops_where_his_client_did() {
    const FEET: [f64; 3] = [38.228_515_625, 0.095_703_125, -7.752_929_687_5];
    const YAW: i32 = -20857;
    // (first frame, the command's extra) in the server's log.
    const EXTRA: &[(u32, u16)] = &[
        (3450, 202),
        (3456, 203),
        (3484, 202),
        (3486, 203),
        (3488, 194),
        (3493, 193),
        (3519, 192),
        (3526, 189),
        (3528, 185),
        (3530, 181),
        (3534, 178),
        (3537, 177),
        (3548, 176),
        (3554, 175),
        (3562, 174),
        (3568, 173),
        (3578, 172),
        (3597, 171),
        (3605, 170),
        (3621, 169),
        (3624, 166),
        (3628, 161),
        (3633, 158),
        (3637, 157),
        (3646, 156),
        (3653, 155),
        (3655, 154),
        (3658, 153),
        (3662, 151),
        (3675, 152),
        (3678, 155),
        (3687, 156),
    ];
    let mut doomfist = Player::on_hanamura(DOOMFIST, FEET, YAW);
    let view = Command {
        yaw: YAW,
        ..Command::default()
    };
    while doomfist.frame < 3449 {
        doomfist.step(view);
    }
    assert_eq!(doomfist.position(), FEET);
    let mut feet = std::collections::BTreeMap::new();
    for frame in 3450..=3691 {
        let extra = EXTRA
            .iter()
            .rev()
            .find(|(first, _)| *first <= frame)
            .unwrap()
            .1;
        doomfist.step(Command {
            forward: if (3481..3575).contains(&frame) {
                127
            } else {
                0
            },
            extra,
            ..view
        });
        feet.insert(frame, doomfist.position());
    }
    let client = [
        (3487, [37.712_890_625, -0.064_453_125, -7.986_328_125]),
        (3505, [36.293_945_312_5, -0.027_343_75, -8.627_929_687_5]),
        (3507, [36.293_945_312_5, -0.024_414_062_5, -8.629_882_812_5]),
        (3514, [36.296_875, -0.024_414_062_5, -8.636_718_75]),
        (3520, [36.298_828_125, -0.023_437_5, -8.642_578_125]),
        (3540, [36.306_640_625, -0.023_437_5, -8.662_109_375]),
        (3574, [36.316_406_25, -0.021_484_375, -8.695_312_5]),
        (3627, [36.320_312_5, -0.030_273_437_5, -8.693_359_375]),
        (3650, [36.321_289_062_5, -0.030_273_437_5, -8.693_359_375]),
        (3686, [36.322_265_625, -0.030_273_437_5, -8.693_359_375]),
    ];
    for (frame, client) in client {
        assert_eq!(feet[&frame], client, "frame {frame}");
    }
}

/// Rocket Punch (graph `0D06`) on the server: the charge (st11) while
/// secondary fire is held, then at the release the dash, a server-only
/// MovementMod (st42: forward throttle 1 at 8.18 times the run speed,
/// 45 m/s) along the facing at the release (`STU_09F9B1FE`, #2083) however
/// the view turns, with the registration st67 (`STU_4773DA56`) on. His
/// client predicts none of the dash and draws his view from the records
/// meanwhile; Doomfist is corrected (`CORRECTED_HEROES`), so his owner gets
/// his body's pose at every frame: before the charge, through the charge
/// and the dash, and after the punch.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfists_rocket_punch_dashes_along_its_release_facing_with_each_pose_to_its_owner() {
    let mut doomfist = Player::spawn(DOOMFIST);
    let (open, _) = open_and_walled(&doomfist.scene);
    assert!(doomfist.pose_waits());
    let hold = |doomfist: &mut Player, buttons, yaw| {
        doomfist.step(Command {
            yaw,
            buttons,
            ..Command::default()
        });
    };
    // Half a second of charge (more than its least 0.2 s, #9273).
    for _ in 0..32 {
        hold(&mut doomfist, lucy_wire::commands::SECONDARY, open);
        assert!(doomfist.punch_state(11), "charging");
        assert!(doomfist.pose_waits());
    }
    let start = doomfist.position();
    // Released, then the view turns a quarter turn at once.
    let turned = open + 16384;
    hold(&mut doomfist, 0, open);
    assert!(
        doomfist.punch_state(42) && doomfist.punch_state(67),
        "dashing"
    );
    // The dash's view limits (st45, `STU_9935FBC8`): ±60° of yaw and ±30°
    // of pitch around his facing at the release (#501, #502, degrees),
    // each × 0.017453292 as his client's `0x7FF789BBC810` keeps them.
    let punch = doomfist.instance_of(0x0d06);
    let degrees = |var| match doomfist.graph_variable(0x0d06, var) {
        Some(ScriptValue::Float(value)) => *value as f32,
        other => panic!("#{var}: {other:?}"),
    };
    let facing = [degrees(501), degrees(502), -60.0, -30.0, 60.0, 30.0];
    let expected: Vec<_> = facing
        .iter()
        .map(|degrees| ScriptValue::Float((degrees * 0.017_453_292).into()))
        .chain([ScriptValue::Float(0.0)])
        .collect();
    assert_eq!(
        doomfist
            .owner_projection()
            .state_payload(punch, 45)
            .map(|payload| &payload["values"]),
        Some(&ScriptValue::Array(expected))
    );
    for _ in 0..6 {
        hold(&mut doomfist, 0, turned);
        assert!(doomfist.pose_waits());
    }
    let moved = horizontal(start, doomfist.position());
    // Game session s3 (D:/Temp/df5, `refs/reports/Doomfist.md` §12), the
    // punch released at frame 11967: its first dash frame moved 0.4033 m
    // ((-4.246, -24.840) m/s), each later one 0.7202 m (45.0 m/s, the
    // (-0.1211, -0.7100) m steps of the 1/1024 m grid): 4.0044 m in all
    // after 6 frames. Here the heading differs, and each frame's feet snap
    // to the grid on each axis (up to 0.49 mm), so 6 frames may differ by
    // up to 6 × 0.69 mm.
    assert!((moved - 4.0044).abs() < 0.0042, "{moved}");
    let [dx, _, dz] = std::array::from_fn(|axis| doomfist.position()[axis] - start[axis]);
    let off = off_heading(dx, dz, open);
    assert!(off.abs() < 0.01, "the dash turned by {off} rad");
    for _ in 0..90 {
        hold(&mut doomfist, 0, turned);
        assert!(doomfist.pose_waits());
    }
    assert!(
        !doomfist.punch_state(42) && !doomfist.punch_state(11),
        "the punch ended"
    );
}

/// A Rocket Punch into a wall ends there: the wall check (`0D06` st7,
/// `STU_FBFF5DE7`) finds the trial move ahead stopped once the dash meets
/// the wall, its server-only rays (st79/st80) hit, and the dash (st42)
/// gives way to the impact (st9) at the frame the body stopped, where it
/// stays.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfists_rocket_punch_ends_at_a_wall_with_the_impact() {
    let mut doomfist = Player::spawn(DOOMFIST);
    let (_, walled) = open_and_walled(&doomfist.scene);
    let hold = |doomfist: &mut Player, buttons| {
        doomfist.step(Command {
            yaw: walled,
            buttons,
            ..Command::default()
        });
    };
    // A full charge (1.4 s): the dash would go well past the wall.
    for _ in 0..90 {
        hold(&mut doomfist, lucy_wire::commands::SECONDARY);
    }
    let start = doomfist.position();
    hold(&mut doomfist, 0);
    assert!(doomfist.punch_state(42), "dashing");
    let mut stopped = None;
    let mut impact = None;
    let mut last = doomfist.position();
    for frame in 0..60 {
        hold(&mut doomfist, 0);
        let now = doomfist.position();
        if stopped.is_none() && frame > 0 && horizontal(last, now) < 0.3 {
            stopped = Some(frame);
        }
        if impact.is_none() && doomfist.punch_state(9) {
            impact = Some(frame);
            assert!(!doomfist.punch_state(42), "the dash ended with the impact");
        }
        last = now;
    }
    let (stopped, impact) = (
        stopped.expect("the wall stops him"),
        impact.expect("an impact"),
    );
    assert!(
        impact <= stopped + 1,
        "impact at {impact}, stopped at {stopped}"
    );
    let moved = horizontal(start, doomfist.position());
    assert!(moved < 6.0, "{moved}");
}

/// Reinhardt's Charge (graph `007D`) crashes into the wall ahead where his
/// client's does: the wall check st3 (`STU_FBFF5DE7` in its velocity form,
/// 4 steps, 45°) writes #559 once the trial move ahead is stopped, and the
/// crash (st4) ends the 16.5 m/s charge. Game session r1 (Practice Range
/// spawn, `refs/reports/Doomfist.md` §23), his client's feet equal to the
/// server's at every frame: Shift for 3 frames at 4492, the charge (st2)
/// from 4529, at yaw 0 the crash at 4534 with his feet at z 43.2197265625,
/// resting at 43.283203125 after one slower frame; then at yaw 90 from
/// there, Shift at 5260, the charge at 5297, the crash at 5314 at x
/// 58.8017578125, resting at 58.865234375.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn reinhardts_charge_crashes_into_the_wall_where_his_client_did() {
    const REINHARDT: u64 = 0x02e0_0000_0000_0007;
    let mut reinhardt = Player::spawn(REINHARDT);
    assert_eq!(reinhardt.position(), [54.5654296875, 1.0, 42.1474609375]);
    // From the press: the charge 37 frames later, the crash `crash` after it.
    let charge = |reinhardt: &mut Player, yaw: i32, crash: u32| {
        for _ in 0..3 {
            reinhardt.step(Command {
                yaw,
                buttons: ABILITY_1,
                ..Command::default()
            });
        }
        reinhardt.idle(34, yaw);
        assert!(!reinhardt.graph_state(0x007d, 2), "the charge's wind-up");
        reinhardt.idle(1, yaw);
        assert!(reinhardt.graph_state(0x007d, 2), "charging");
        reinhardt.idle(crash - 1, yaw);
        assert!(!reinhardt.graph_state(0x007d, 4), "no crash yet");
        reinhardt.idle(1, yaw);
        assert!(reinhardt.graph_state(0x007d, 4), "the crash");
        let crashed = reinhardt.position();
        reinhardt.idle(2, yaw);
        (crashed, reinhardt.position())
    };
    let (crashed, rest) = charge(&mut reinhardt, 0, 5);
    assert_eq!(crashed, [54.5654296875, 1.0, 43.2197265625]);
    assert_eq!(rest, [54.5654296875, 1.0, 43.283203125]);
    // His Charge's cooldown runs out before the next press (12 s apart).
    reinhardt.idle(720, 16384);
    let (crashed, rest) = charge(&mut reinhardt, 16384, 17);
    assert_eq!(crashed, [58.8017578125, 1.0, 43.283203125]);
    assert_eq!(rest, [58.865234375, 1.0, 43.283203125]);
}

/// Reinhardt's Charge steers with the side keys: its turn (`007D` st6,
/// `STU_C168636D`, mover behaviour kind 7) turns the body by a rate the
/// right throttle drives (240°/s², at most 30°/s) instead of the view, and
/// the movement state carries flag 0x40 and the rate. Game session r2
/// (2026-11-22, release of this change, Practice Range, refs report
/// `ReinhardtCharge.md`): from rest at (50.396, 0.548, 14.942) facing
/// 157.5°, Shift at 7753-7755, the right key from 7778, the charge from
/// 7790 down the slope to the pit, the crash (st4) at 7836; his client's
/// feet, yaw (16-bit units from his movement state's rotation) and rate
/// equal to the server's at every frame sampled in the charge.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn reinhardts_charge_turns_with_the_side_key_as_his_client_did() {
    const REINHARDT: u64 = 0x02e0_0000_0000_0007;
    const PRESS: u32 = 7753;
    let mut reinhardt = Player::spawn(REINHARDT);
    let body = reinhardt.scene.heroes().get(REINHARDT).unwrap().body;
    let start = [50.396484375, 0.5478515625, 14.9423828125];
    reinhardt.world.mover = Some(
        reinhardt
            .scene
            .player_mover_at(body, 0, start, 28672)
            .unwrap(),
    );
    reinhardt.idle(60, 28672);
    assert_eq!(reinhardt.position(), start);
    // His client's frames: (yaw units, rate in radians a second, feet). The
    // greatest rate, 30°/s as float32, is π/6's float32.
    const RIGHT: f32 = -std::f32::consts::FRAC_PI_6;
    let client: BTreeMap<u32, (i32, f32, [f64; 3])> = [
        (7790, (28672, 0.0, start)),
        (
            7794,
            (
                28560,
                -0.268_082_6,
                [50.83984375, 0.205078125, 14.412109375],
            ),
        ),
        (
            7797,
            (
                28359,
                -0.469_144_55,
                [51.28515625, -0.1005859375, 13.880859375],
            ),
        ),
        (7799, (28185, RIGHT, [51.5654296875, -0.3125, 13.5])),
        (
            7810,
            (27228, RIGHT, [53.078125, -1.525390625, 11.3662109375]),
        ),
        (
            7820,
            (26358, RIGHT, [54.6298828125, -1.89453125, 9.3603515625]),
        ),
        (
            7834,
            (25140, RIGHT, [56.9091796875, -1.767578125, 6.51953125]),
        ),
        (
            7836,
            (24966, RIGHT, [57.2587890625, -1.8603515625, 6.1435546875]),
        ),
    ]
    .into();
    for frame in PRESS..=7836 {
        reinhardt.step(Command {
            yaw: 28672,
            buttons: if frame < PRESS + 3 { ABILITY_1 } else { 0 },
            right: if frame >= 7778 { 127 } else { 0 },
            ..Command::default()
        });
        let pose = reinhardt.world.mover.as_ref().unwrap().pose();
        assert_eq!(
            reinhardt.graph_state(0x007d, 6),
            (7790..7836).contains(&frame),
            "the turn at {frame}"
        );
        if let Some(&(yaw, rate, feet)) = client.get(&frame) {
            assert_eq!(pose.position, feet, "feet at {frame}");
            assert_eq!(pose.yaw, yaw, "yaw at {frame}");
            if frame > 7790 {
                assert_eq!(pose.flags & TURNING, TURNING, "flags at {frame}");
                assert_eq!(pose.turn_rate, Some(rate), "rate at {frame}");
            }
        }
    }
    assert!(reinhardt.graph_state(0x007d, 4), "the crash");
}

/// Seismic Slam on the ground (graph `0B27`, ABILITY_2): the leap (`rid67`
/// on channel 1: `STU_0762B33A` of the facing, here the flat facing raised
/// by 0.3, times 19 m/s) under 1.5 × gravity (st1), the landing (#59 = 3,
/// st58) and 0.1 s after it the end of st37 (`STU_54FEB21C`, a wait the
/// server ends) that brings the shockwave (st44) and the end of the ability,
/// so Rising Uppercut lifts him after it (before, the slam never ended and
/// blocked his other abilities).
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfists_grounded_slam_leaps_lands_and_ends() {
    let mut doomfist = Player::spawn(DOOMFIST);
    let (open, _) = open_and_walled(&doomfist.scene);
    let start = doomfist.position();
    // The press, then the leap's first frame.
    doomfist.press(ABILITY_2, open);
    let [vx, vy, vz] = doomfist.velocity();
    let flat = vx.hypot(vz);
    assert!((flat.hypot(vy) - 19.0).abs() < 0.01, "{vx} {vy} {vz}");
    assert!((vy / flat - 0.3).abs() < 1e-3, "{vx} {vy} {vz}");
    assert!(off_heading(vx, vz, open).abs() < 0.01, "{vx} {vz}");
    let mut landed = None;
    let mut shockwave = None;
    let mut moved = 0.0;
    for frame in 1..=64 {
        doomfist.idle(1, open);
        if landed.is_none() && doomfist.grounded() {
            landed = Some(frame);
            moved = horizontal(start, doomfist.position());
        }
        if shockwave.is_none() && doomfist.graph_activation(0x0b27, 44) > 0 {
            // It finishes in the frame it begins in, as on his client.
            assert!(!doomfist.graph_state(0x0b27, 44));
            shockwave = Some(frame);
        }
    }
    // Game session s4 (D:/Temp/df5, `refs/reports/Doomfist.md` §12; the
    // client's state after each command tick, equal to the server's to the
    // millimetre): the press at frame 7819 from (54.580, 1.0, 42.235)
    // facing 157.5°, the leap's first frame 7820 (`press` runs both, so the
    // loop's frame k is 7820 + k), the landing at 7847 at (57.292, 1.010,
    // 35.683), 7.0918 m away on the same flat floor, and the shockwave
    // (st44) begun at 7855 (by the server; his client never shows st44 at
    // the end of a frame: s4's slams, df10 s1 cp10_slam).
    let landed = landed.expect("he lands");
    assert_eq!(landed, 27);
    assert!((moved - 7.0918).abs() < 0.002, "{moved}");
    assert_eq!(shockwave, Some(landed + 8));
    doomfist.press(ABILITY_1, open);
    let rises: Vec<f64> = (0..20)
        .map(|_| {
            doomfist.idle(1, open);
            doomfist.velocity()[1]
        })
        .collect();
    // The game (s4, frames 9790-9796): 40 m/s up (`rid8`), less 0.28 m/s of
    // gravity a frame for the 0.1 s of st11, then a fifth of it (`rid14`).
    let rise = rises
        .iter()
        .position(|&vy| vy == 40.0)
        .unwrap_or_else(|| panic!("Rising Uppercut after the slam: {rises:?}"));
    let expected = [40.0, 39.72, 39.44, 39.16, 38.88, 38.60, 7.66];
    for (got, want) in rises[rise..].iter().zip(expected) {
        assert!((got - want).abs() < 0.005, "{:?}", &rises[rise..]);
    }
}

/// Seismic Slam onto the crates by the Range's Training Bot lands where his
/// client did. Game session u2 (`refs/reports/Doomfist.md` §23; the run
/// DoomfistMoves14 saw end 1.26 m off had a 0.8 s client stall in its
/// leap): from (48.9921875, 1.0, 20.1044921875) facing -30183, E at 4678,
/// the leap's first frame at (48.9208984375, 1.0869140625, 19.822265625)
/// moving (-4.4638671875, 5.4599609375, -17.642578125), over a crate's
/// edge onto the crate top, at rest at (45.630859375, 2.0, 12.806640625)
/// on both sides (his client one frame behind from 4694 to the landing,
/// a frame his client skipped, then equal).
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfists_slam_onto_the_range_crates_rests_where_his_client_did() {
    const YAW: i32 = -30183;
    let mut doomfist = Player::spawn(DOOMFIST);
    let body = doomfist.scene.heroes().get(DOOMFIST).unwrap().body;
    let feet = [48.9921875, 1.0, 20.1044921875];
    doomfist.world.mover = Some(doomfist.scene.player_mover_at(body, 0, feet, YAW).unwrap());
    doomfist.idle(60, YAW);
    let slam = |doomfist: &mut Player| {
        doomfist.step(Command {
            yaw: YAW,
            buttons: ABILITY_2,
            ..Command::default()
        });
    };
    slam(&mut doomfist);
    assert_eq!(doomfist.position(), feet);
    slam(&mut doomfist);
    assert_eq!(
        doomfist.position(),
        [48.9208984375, 1.0869140625, 19.822265625]
    );
    assert_eq!(
        doomfist.velocity(),
        [-4.4638671875, 5.4599609375, -17.642578125]
    );
    slam(&mut doomfist);
    doomfist.idle(60, YAW);
    assert_eq!(doomfist.position(), [45.630859375, 2.0, 12.806640625]);
}

/// Seismic Slam's shockwave (`0B27` st44, `vm/shockwave.rs`): at the
/// landing the wave hits, once, the enemies within its 8 m (`#422`) in the
/// 60° cone along his heading (`#501`) that its sight line from 1.8 m over
/// the landing sees and its walk over the ground reaches; the hits go to
/// `#375` and st42's ModifyHealth strikes them for `#476` from Doomfist.
/// An enemy behind him, one out of reach and an ally ahead are not hit.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfists_slam_shockwave_strikes_the_enemies_ahead_of_its_landing() {
    use crate::combat::PosedShot;
    use lucy_script::vm::TargetCandidate;

    const ENEMY: u32 = 0xa000_0201;
    let mut doomfist = Player::spawn(DOOMFIST);
    let (open, _) = open_and_walled(&doomfist.scene);
    let start = doomfist.position();
    let heading = f64::from(open) * std::f64::consts::TAU / 65536.0;
    let (ahead, side) = (
        [heading.sin(), heading.cos()],
        [heading.cos(), -heading.sin()],
    );
    // The leap lands 7.0918 m along the heading on this floor
    // (`doomfists_grounded_slam_leaps_lands_and_ends`).
    let at = |forward: f64, across: f64| {
        let along = 7.0918 + forward;
        [
            start[0] + ahead[0] * along + side[0] * across,
            start[1],
            start[2] + ahead[1] * along + side[1] * across,
        ]
    };
    let body = |entity, team, feet| TargetCandidate {
        published_hero: None,
        entity,
        velocity: None,
        possession: lucy_script::expr::BodyPossession::same(Some(entity)),
        team: Some(team),
        dead: false,
        filter: crate::scene::body_filter(
            lucy_script::vm::BodyRole::Hero,
            0x80_0000 << team,
            false,
        ),
        controller: None,
        player: None,
        ai: false,
        ai_control: None,
        feet,
        eye_position: None,
        height: 1.8,
        radius: 0.4,
        yaw: 0.0,
        tags: None,
        health: None,
        spawned: Vec::new(),
        movement_parent: None,
        hardpoints: None,
        transform: None,
        model_frames: None,
    };
    let candidates = [
        body(OWNER | 1, 0, start),
        // 4 m ahead and 1 m aside: in the cone.
        body(ENEMY, 1, at(4.0, 1.0)),
        // Behind and aside, away from the leap's path.
        body(ENEMY + 1, 1, at(-3.0, 3.0)),
        // Ahead, past the 8 m.
        body(ENEMY + 2, 1, at(9.0, 0.0)),
        body(ENEMY + 3, 0, at(3.0, -1.0)),
    ];
    doomfist.world.set_target_candidates(&candidates);
    doomfist.press(ABILITY_2, open);
    let mut struck = Vec::new();
    let mut damage = None;
    for _ in 0..64 {
        doomfist.idle(1, open);
        for shot in doomfist.world.take_shots() {
            if let PosedShot::Health(change) = shot {
                struck.push((change.target, change.instigator, change.amount, change.heal));
            }
        }
        if doomfist.graph_activation(0x0b27, 44) > 0 && damage.is_none() {
            damage = doomfist.graph_variable(0x0b27, 476).cloned();
        }
    }
    let Some(ScriptValue::Float(damage)) = damage else {
        panic!("the slam's damage #476: {damage:?}");
    };
    assert!(damage > 0.0, "{damage}");
    assert_eq!(struck, [(ENEMY, OWNER | 1, damage, false)]);
}

/// The punch jump: a jump pressed at least 0.1 s into Rocket Punch's dash
/// (st63, then the jump button st62 sets #11432) ends the dash (st5) and
/// launches him (`rid112` adds the facing × 25 and 5 up on channel 1 to
/// what the dash leaves him). All of it is server-only (st42's end plug),
/// so his client shows it from the records.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfists_punch_jump_launches_him_out_of_the_dash() {
    let mut doomfist = Player::spawn(DOOMFIST);
    let (open, _) = open_and_walled(&doomfist.scene);
    let hold = |doomfist: &mut Player, buttons| {
        doomfist.step(Command {
            yaw: open,
            buttons,
            ..Command::default()
        });
    };
    // Game session s3 (D:/Temp/df5, `refs/reports/Doomfist.md` §12): a
    // 0.6 s charge (37 frames), the release at frame 11967 (here the first
    // frame without the button), the jump 9 frames later at 11976.
    for _ in 0..37 {
        hold(&mut doomfist, lucy_wire::commands::SECONDARY);
    }
    for _ in 0..9 {
        hold(&mut doomfist, 0);
        assert!(doomfist.punch_state(42), "dashing");
    }
    hold(&mut doomfist, lucy_wire::commands::JUMP);
    assert!(!doomfist.punch_state(42), "the jump ends the dash");
    // 11976: the jump's own frame still dashes at 45 m/s, 3.2 m/s up.
    let [vx, vy, vz] = doomfist.velocity();
    assert!((vx.hypot(vz) - 45.0).abs() < 0.01, "{vx} {vy} {vz}");
    assert!((vy - 3.2002).abs() < 0.001, "{vx} {vy} {vz}");
    // 11977: (-5.2217, 5.3994, -30.5439) m/s, 30.987 m/s along the facing.
    hold(&mut doomfist, 0);
    let [vx, vy, vz] = doomfist.velocity();
    assert!((vx.hypot(vz) - 30.987).abs() < 0.002, "{vx} {vy} {vz}");
    assert!((vy - 5.3994).abs() < 0.001, "{vx} {vy} {vz}");
    assert!(off_heading(vx, vz, open).abs() < 0.01, "{vx} {vz}");
}

/// Seismic Slam in the air (`0B27`): while he is more than 3 m above the
/// ground (st8's ray finds none) st7 runs the selector st6
/// (`STU_4C96470A`), the slam's target preview. The press (`#59` = 2, st63
/// sets `#1321`) makes it search the ground along his view from his eye
/// and write the point (`#431`) and its validity (`#1627`); the transition
/// `#1627 && #1321` then begins the `MoveTo` st9, which flies him at the
/// point. Rising Uppercut lifts him first; the slam is pressed as soon as
/// it is allowed, looking 33° down at the open floor ahead. The point is
/// at the edge of a step, and the straight flight to it meets the edge:
/// the move stops there (`m_725EB364`'s 0.1 s without 0.5 m of progress,
/// farther than 0.5 m from the point) and aborts (st54), as both his
/// client's flight and the server's did at a step edge in game session s4
/// (`refs/reports/Doomfist.md` §12: the server's blocked 0.68 m from the
/// point at frame 8851, his client's own flight touched the same edge at
/// 8852; st54 began on both).
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfists_airborne_slam_flies_at_the_ground_ahead_and_stops_at_a_step_edge() {
    let mut doomfist = Player::spawn(DOOMFIST);
    let (open, _) = open_and_walled(&doomfist.scene);
    let start = doomfist.position();
    let down = Command {
        yaw: open,
        pitch: 6000,
        ..Command::default()
    };
    doomfist.press(ABILITY_1, open);
    let mut previewing = None;
    for frame in 0..60 {
        doomfist.step(down);
        if doomfist.graph_state(0x0b27, 6) {
            previewing = Some((frame, doomfist.position()));
            break;
        }
    }
    let (shown, above) = previewing.expect("the airborne slam's preview began");
    assert!(above[1] > start[1] + 2.5, "preview at {shown}, {above:?}");
    let mut flying = None;
    let mut aborted = false;
    for frame in 1..=90 {
        let buttons = if flying.is_none() && frame % 2 == 1 {
            ABILITY_2
        } else {
            0
        };
        doomfist.step(Command { buttons, ..down });
        if flying.is_none() && doomfist.graph_state(0x0b27, 9) {
            flying = Some(frame);
        }
        aborted |= doomfist.graph_state(0x0b27, 54);
    }
    let Some(ScriptValue::Vector(point)) = doomfist.graph_variable(0x0b27, 431).cloned() else {
        panic!(
            "no landing point: {:?} #1627 {:?} #1321 {:?} {:?}",
            doomfist.graph_variable(0x0b27, 431),
            doomfist.graph_variable(0x0b27, 1627),
            doomfist.graph_variable(0x0b27, 1321),
            doomfist
                .snapshot()
                .assumptions
                .iter()
                .filter(|assumption| format!("{assumption:?}").contains("4C96470A"))
                .collect::<Vec<_>>()
        );
    };
    // The first press (frame 1) opens the search's gate, and its point
    // begins the flight in that frame (the game's frames:
    // `doomfists_tapped_airborne_slam_flies_from_the_press_frame`).
    assert_eq!(flying, Some(1), "the flight begins in the press's frame");
    // The point is ground below where he pressed and ahead of the spawn.
    assert!(point[1] < above[1] - 1.0, "{above:?} -> {point:?}");
    assert!(horizontal(start, point) > 3.0, "{start:?} -> {point:?}");
    assert!(aborted, "the flight stops at the step's edge");
}

/// The airborne slam's flight (`0B27` st9's `MoveTo`: 25 m/s, acceleration
/// 100, lateral time 0, 0.5 m in 0.1 s or stuck, exit limit 0 held at the
/// end) as Doomfist's client flew it in game session s4
/// (`refs/reports/Doomfist.md` §12; the client's movement state after each
/// command tick, mover `+0x10B0`): from his feet at frame 8830 toward the
/// point his landing search picked, 0.5269 m a move along the line, until
/// the capsule met the edge of the step beside the point (8852, its 21st
/// move: his states labelled 8840 and 8842 are one move apart) and came to
/// rest in the corner at 8853, 0.68 m from the point (the server's flight
/// stopped at the same spot to the millimetre).
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfists_airborne_slam_flight_stops_at_the_step_edge_where_his_client_did() {
    use lucy_physics::mover::{Behaviour, MoveEnd, MoveKey, MoveTo, Speed};
    let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    let scene = assets.prepare(GameMap::practice_range()).unwrap();
    let body = scene.heroes().get(DOOMFIST).unwrap().body;
    let rays = scene.movement_index();
    let mut mover = scene
        .player_mover_at(body, 0, [55.400_390_625, 6.972_656_25, 38.931_640_625], 0)
        .unwrap();
    let flight = Behaviour::MoveTo(MoveTo {
        destination: [
            58.414_775_848_388_67,
            1.944_159_269_332_885_7,
            31.884_201_049_804_688,
        ],
        surface: [0.0; 3],
        free_spot: false,
        speed: Speed::MetresPerSecond(25.0),
        acceleration: 100.0,
        slow_radius: 0.0,
        lateral_seconds: 0.0,
        stuck_distance: 0.5,
        stuck_seconds: f64::from(0.1_f32),
        exit_horizontal: 10_000.0,
        exit_vertical: 10_000.0,
        exit_total: 0.0,
        exit_on_end: true,
        abort_past: false,
        refresh: false,
    });
    let key = MoveKey {
        instance: 1,
        raw_state: 9,
        node_rid: 18,
        activation: 1,
    };
    // The client's feet after his first, 8th, 15th, 20th and 21st move
    // (frames 8831, 8838, 8846, 8851 and 8852).
    let client: [(usize, [f64; 3]); 5] = [
        (0, [55.532_226_562_5, 6.752_929_687_5, 38.624_023_437_5]),
        (7, [56.455_078_125, 5.214_843_75, 36.470_703_125]),
        (14, [57.375_976_562_5, 3.677_734_375, 34.317_382_812_5]),
        (19, [58.033_203_125, 2.582_031_25, 32.779_296_875]),
        (20, [58.037_109_375, 2.461_914_062_5, 32.481_445_312_5]),
    ];
    // Where it came to rest (8853 on).
    let corner = [57.996_093_75, 2.364_257_812_5, 32.235_351_562_5];
    let mut feet = Vec::new();
    let mut end = None;
    for frame in 1..=40 {
        let command = Command {
            frame,
            ..Command::default()
        };
        end = mover
            .step_pose_to(rays, command, DT, Some((key, &flight)))
            .unwrap();
        feet.push(mover.pose().position);
        if end.is_some() {
            break;
        }
    }
    for (index, at) in client {
        let distance = (0..3)
            .map(|axis| (feet[index][axis] - at[axis]).powi(2))
            .sum::<f64>()
            .sqrt();
        assert!(
            distance < 0.01,
            "frame {index}: {:?} vs {at:?}",
            feet[index]
        );
    }
    assert_eq!(end, Some(MoveEnd::Blocked), "{feet:?}");
    let rest = *feet.last().unwrap();
    assert!(
        (0..3).all(|axis| (rest[axis] - corner[axis]).abs() < 0.01),
        "{rest:?} vs {corner:?}"
    );
}

/// Doomfist's slam cooldown `#61` (`0B27` st0's `m_out_CooldownVar`) as his
/// client keeps it (the Ability's update `0x7FF789B95560`): unlinked at 0
/// until the slam's end writes the cooldown (`rid70`, `#61 = #472`, 6 s),
/// linked from that write's frame (restart `0x7FF789BBB110`: the write's
/// event 2 runs the update's cooldown check at once) and unlinked at 0 again by the update its
/// timer runs 6 s later; then he slams again. Kept linked at its own 6.0,
/// his client used each ability once (df10 s1).
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfists_slam_cooldown_links_for_its_fall_and_he_slams_again() {
    let mut doomfist = Player::spawn(DOOMFIST);
    let (open, _) = open_and_walled(&doomfist.scene);
    let id = doomfist.instance_of(0x0b27);
    let cooldown = |player: &Player| {
        let snapshot = player.snapshot();
        let instance = &snapshot.instances[&id];
        (
            instance.variables.get(&61).cloned(),
            snapshot.bindings.contains_key(&(id, 61)),
            instance.states[&0]
                .ability_cooldown
                .map(|cooldown| cooldown.last_ms),
            snapshot.now_ms,
        )
    };
    let (value, bound, ..) = cooldown(&doomfist);
    assert_eq!((value, bound), (Some(ScriptValue::Float(0.0)), false));
    doomfist.press(ABILITY_2, open);
    let mut frames = Vec::new();
    for _ in 0..500 {
        doomfist.idle(1, open);
        frames.push(cooldown(&doomfist));
    }
    let first = frames.iter().position(|frame| frame.1).expect("linked");
    let last = first + frames[first..].iter().position(|frame| !frame.1).unwrap() - 1;
    let restart = frames[first].2.unwrap();
    // The write's frame: the restart happened in it.
    assert!(frames[first - 1].3 < restart && restart <= frames[first].3);
    for frame in &frames[first..=last] {
        assert_eq!(frame.0, Some(ScriptValue::Float(6.0)));
        assert_eq!(frame.2, Some(restart));
    }
    // Unlinked at 0 in the frame its 6 s end in.
    let end = restart + 6000;
    assert!(frames[last].3 < end && end <= frames[last + 1].3);
    assert!(
        frames[last + 1..]
            .iter()
            .all(|frame| (frame.0.clone(), frame.1) == (Some(ScriptValue::Float(0.0)), false))
    );
    doomfist.press(ABILITY_2, open);
    let [vx, vy, vz] = doomfist.velocity();
    assert!(
        (vx.hypot(vz).hypot(vy) - 19.0).abs() < 0.01,
        "{vx} {vy} {vz}"
    );
}

/// Rocket Punch held through Rising Uppercut, and Rising Uppercut pressed
/// in the punch's last frame, start when the other stops (the user's check
/// of 2026-11-21, issues 3 and 5; `refs/reports/Doomfist.md` §20). Each of
/// his abilities pushes itself on #33e at one priority (`0C4…0001`), and
/// his client's start check (0x7FF789BB8D20) asks the stack for that
/// priority before it takes a press, puts the press back when the stack
/// refuses, and runs again when the stack changes. The server took the
/// press, pushed the ability under the running one, which dropped it, and
/// latched the button (flag 4), which its frames gave his client too: the
/// punch never started while secondary fire was held, and the uppercut
/// his client began at the punch's end was rolled back. The inputs are
/// game session `before`'s (Practice Range, `D:/Temp/dfc`), frames counted
/// from the first press: there the uppercut ran 11481-11517 and the punch
/// 15584-15639 on both sides.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfists_ability_pressed_while_another_runs_starts_when_it_stops() {
    use lucy_wire::commands::SECONDARY;
    // Rising Uppercut's subgraph state (`0DD8` st6) and Rocket Punch's
    // (`0D06` st3) each frame, and the frames where they change.
    let run = |buttons: fn(u32) -> u32, frames: u32| {
        let mut doomfist = Player::spawn(DOOMFIST);
        let (open, _) = open_and_walled(&doomfist.scene);
        let mut changes = Vec::new();
        let mut last = (false, false);
        for frame in 0..frames {
            doomfist.step(Command {
                yaw: open,
                buttons: buttons(frame),
                ..Command::default()
            });
            let now = (doomfist.graph_state(0x0dd8, 6), doomfist.punch_state(3));
            if now != last {
                changes.push((frame, now));
                last = now;
            }
        }
        changes
    };
    // Issue 3 (session `up_hold200`): Shift for 3 frames, secondary fire
    // held from frame 15 (inside the uppercut) to 103. The uppercut stops
    // at 37 (st21, 0.35 s after its rise) and the punch begins that frame,
    // as his client's did (`after`, the frame its own uppercut stopped).
    let uppercut_then_punch = run(
        |frame| match frame {
            0..=2 => ABILITY_1,
            15..=103 => SECONDARY,
            _ => 0,
        },
        110,
    );
    assert_eq!(
        uppercut_then_punch,
        [(0, (true, false)), (37, (false, true))]
    );
    // Issue 5 (session `punch_up528`): secondary fire for 20 frames, Shift
    // from 55, one frame before the punch stops (its ability ended at 56 on
    // both sides); his client began the uppercut at 56.
    let punch_then_uppercut = run(
        |frame| match frame {
            0..=19 => SECONDARY,
            55..=58 => ABILITY_1,
            _ => 0,
        },
        70,
    );
    assert_eq!(
        punch_then_uppercut,
        [(0, (false, true)), (56, (true, false))]
    );
}

/// Doomfist walks into the Practice Range's Training Partner console (a
/// server placeable, definition `3963`: one 0x80 mesh at its placement)
/// and slides round it instead of walking through, frame for frame as his
/// client did. Game session c2 (2026-11-22, `refs/reports/MapEntities.md`
/// "MapCollision", "Console slide divergence (MapAnim)"): standing by the
/// console at (37.060546875, 2.0, 20.140625) facing -25406, he held the
/// walk while his client stalled. The server's poses (`lucy::pose`)
/// give the input it ran: the walk at 5664-5680, 5699-5702, 5725-5727 and
/// 5731-5759, none at 5681-5698, 5703-5724 and 5728-5730 (each of those
/// frames slows him as with the keys up: 0.91 m/s at 5729, at rest at 5730
/// with `02C5`'s idle state, walking again at 5731). With that input this
/// mover equals the server's on every frame: he touches the console at
/// 5728 (flag 0x20000), slides along it to 5753 and comes to rest at 5763
/// at (35.2373046875, 2.0, 16.77734375), and his client's feet equalled
/// these from 5751 to the rest, touching on the same frames (no correction
/// after them). His client's own predictions, with the walk held where the
/// server ran none, equal this mover's too: from the server's 5729 record
/// (5730 walking), its 5747 and 5749; after the server's frames to 5720
/// (walking from 5721 on), its 5739.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfist_slides_round_the_range_console_instead_of_walking_through() {
    const YAW: i32 = -25406;
    /// The frames the server ran without his walk.
    const STILL: [std::ops::RangeInclusive<u32>; 3] = [5681..=5698, 5703..=5724, 5728..=5730];
    /// His feet and whether he touched something each frame from 5664 to
    /// `last`, from the stand, walking on the frames `walks` keeps.
    fn run(
        doomfist: &mut Player,
        last: u32,
        walks: impl Fn(u32) -> bool,
    ) -> BTreeMap<u32, ([f64; 3], bool)> {
        let body = doomfist.scene.heroes().get(DOOMFIST).unwrap().body;
        let feet = [37.060546875, 2.0, 20.140625];
        doomfist.world.mover = Some(doomfist.scene.player_mover_at(body, 0, feet, YAW).unwrap());
        doomfist.idle(60, YAW);
        assert_eq!(doomfist.position(), feet);
        let mut poses = BTreeMap::new();
        for frame in 5664..=last {
            doomfist.step(Command {
                yaw: YAW,
                forward: if walks(frame) { 127 } else { 0 },
                ..Command::default()
            });
            let pose = doomfist.world.mover.as_ref().unwrap().pose();
            poses.insert(frame, (pose.position, pose.flags & TOUCHING != 0));
        }
        poses
    }
    let server = |frame: u32| {
        (5664..=5759).contains(&frame) && !STILL.iter().any(|still| still.contains(&frame))
    };
    let mut doomfist = Player::spawn(DOOMFIST);
    let poses = run(&mut doomfist, 5766, server);
    assert_eq!(poses[&5706], ([35.75390625, 2.0, 18.5888671875], false));
    assert_eq!(poses[&5727], ([35.615234375, 2.0, 18.42578125], false));
    // The server's feet from 5728, his client's from 5751.
    let slide = [
        [35.619140625, 2.021484375, 18.3974609375],
        [35.6259765625, 2.001953125, 18.384765625],
        [35.6279296875, 2.0009765625, 18.3857421875],
        [35.6328125, 2.0166015625, 18.36328125],
        [35.638671875, 2.01953125, 18.3330078125],
        [35.6455078125, 2.021484375, 18.2939453125],
        [35.65234375, 2.0244140625, 18.2451171875],
        [35.6572265625, 2.02734375, 18.1845703125],
        [35.6728515625, 2.0185546875, 18.1552734375],
        [35.6875, 2.0185546875, 18.1279296875],
        [35.7021484375, 2.0185546875, 18.1025390625],
        [35.71484375, 2.0185546875, 18.076171875],
        [35.7275390625, 2.01953125, 18.0498046875],
        [35.740234375, 2.0205078125, 18.0224609375],
        [35.7529296875, 2.0224609375, 17.994140625],
        [35.765625, 2.0224609375, 17.9619140625],
        [35.7783203125, 2.0234375, 17.923828125],
        [35.791015625, 2.0234375, 17.876953125],
        [35.8017578125, 2.0244140625, 17.8193359375],
        [35.80859375, 2.0244140625, 17.7509765625],
        [35.80859375, 2.0224609375, 17.677734375],
        [35.7998046875, 2.0205078125, 17.6015625],
        [35.783203125, 2.0166015625, 17.521484375],
        [35.7548828125, 2.0126953125, 17.44140625],
        [35.7158203125, 2.0078125, 17.3623046875],
        [35.6669921875, 2.00390625, 17.2890625],
        [35.6103515625, 2.0, 17.2216796875],
        [35.5537109375, 2.0, 17.154296875],
        [35.4970703125, 2.0, 17.0869140625],
        [35.4404296875, 2.0, 17.01953125],
        [35.3837890625, 2.0, 16.9521484375],
        [35.3271484375, 2.0, 16.884765625],
        [35.2841796875, 2.0, 16.833984375],
        [35.2548828125, 2.0, 16.798828125],
        [35.2392578125, 2.0, 16.7802734375],
        [35.2373046875, 2.0, 16.77734375],
    ];
    for (frame, feet) in (5728..).zip(slide) {
        assert_eq!(poses[&frame], (feet, frame <= 5753), "frame {frame}");
    }
    assert_eq!(poses[&5766].0, [35.2373046875, 2.0, 16.77734375]);
    assert_eq!(
        doomfist.world.mover.as_ref().unwrap().pose().velocity,
        [0.0; 3]
    );
    // His client's prediction from the server's 5729 record.
    let poses = run(&mut doomfist, 5749, |frame| frame >= 5730 || server(frame));
    assert_eq!(
        poses[&5747],
        ([35.8076171875, 2.0224609375, 17.669921875], true)
    );
    assert_eq!(
        poses[&5749],
        ([35.7802734375, 2.0166015625, 17.513671875], true)
    );
    // And after the server's frames to 5720.
    let poses = run(&mut doomfist, 5739, |frame| frame >= 5721 || server(frame));
    assert_eq!(poses[&5739], ([35.8056640625, 2.025390625, 17.78125], true));
}

/// Doomfist on top of the Training Partner console (game session u1,
/// 2026-11-23, the user playing; refs `MapEntities.md` "RangeConsole").
/// The console's top is uneven: faces at 2.95-3.2 m round a block whose
/// top is 3.53-3.75 m. The mover's ground probe casts a ray down from the
/// capsule's lower sphere and sweeps a disc only when the ray finds no
/// walkable ground. The client's ray meets the console's mesh; the
/// server's met only the map's triangles (the movement cache's index), so
/// its disc caught the upper block's rim: standing still by the block,
/// his client stood on the face under his feet and the server held him
/// 0.46 m up on the block (the camera pulled up and down), and landing,
/// his client stood on a face where the server's body still fell. Each
/// replay runs the live server's commands; before the fix it equalled the
/// live server on every frame, now it leaves it on the frame where his
/// client did, as his client did.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfist_stands_on_the_range_consoles_top_where_his_client_did() {
    /// A command: frame, forward, right, yaw, pitch, buttons, extra.
    type Input = (u32, i8, i8, i32, i32, u32, u16);
    /// His feet each frame of `input`, from `feet` at rest.
    fn replay(doomfist: &mut Player, feet: [f64; 3], input: &[Input]) -> BTreeMap<u32, [f64; 3]> {
        let body = doomfist.scene.heroes().get(DOOMFIST).unwrap().body;
        let yaw = input[0].3;
        doomfist.world.mover = Some(doomfist.scene.player_mover_at(body, 0, feet, yaw).unwrap());
        doomfist.idle(60, yaw);
        // His client's frame numbers modulo 5 (a frame's search heights).
        doomfist.idle((input[0].0 % 5 + 5 - (doomfist.frame + 1) % 5) % 5, yaw);
        assert_eq!(doomfist.position(), feet);
        let mut poses = BTreeMap::new();
        for &(frame, forward, right, yaw, pitch, buttons, extra) in input {
            doomfist.step(Command {
                forward,
                right,
                yaw,
                pitch,
                buttons,
                extra,
                ..Command::default()
            });
            poses.insert(frame, doomfist.position());
        }
        poses
    }
    let mut doomfist = Player::spawn(DOOMFIST);
    // From the floor south of it, a held jump at the console. The live
    // server's body was still in the air at 50332 at (34.9736328125,
    // 2.943359375, 17.6650390625) and slid along the console's side until
    // it stood at 3.127 m beside the block (50352).
    #[rustfmt::skip]
    let jump: [Input; 31] = [
        (50308, 127, 0, -6427, 4650, 0x40, 161),
        (50309, 127, 0, -6427, 4650, 0x40, 161), (50310, 127, 0, -6427, 4650, 0x40, 161),
        (50311, 127, 0, -6409, 4794, 0x40, 161), (50312, 127, 0, -6409, 4794, 0x40040, 162),
        (50313, 127, 0, -6337, 4956, 0x40040, 162), (50314, 127, 0, -6319, 4974, 0x40, 163),
        (50315, 127, 0, -6301, 5064, 0x40, 163), (50316, 127, 0, -6283, 5136, 0x40, 163),
        (50317, 127, 0, -6247, 5208, 0x40, 163), (50318, 127, 0, -6175, 5407, 0x40, 163),
        (50319, 127, 0, -6175, 5407, 0x40000, 166), (50320, 127, 0, -6121, 5515, 0x40000, 166),
        (50321, 127, 0, -6085, 5623, 0x40000, 166), (50322, 127, 0, -6031, 5731, 0x40000, 166),
        (50323, 127, 0, -6031, 5731, 0x40000, 166), (50324, 127, 0, -6031, 5731, 0x40000, 166),
        (50325, 127, 0, -6031, 5731, 0x40000, 166), (50326, 127, 0, -6031, 5731, 0x40000, 166),
        (50327, 127, 0, -6031, 5731, 0x40000, 166), (50328, 127, 0, -5905, 6200, 0x0, 170),
        (50329, 127, 0, -5869, 6290, 0x0, 170), (50330, 127, 0, -5851, 6344, 0x0, 170),
        (50331, 127, 0, -5815, 6488, 0x40000, 175), (50332, 127, 0, -5815, 6632, 0x40000, 175),
        (50333, 127, 0, -5797, 6722, 0x40000, 175), (50334, 127, 0, -5797, 6830, 0x40000, 175),
        (50335, 127, 0, -5779, 6975, 0x40000, 175), (50336, 127, 0, -5779, 7137, 0x40000, 175),
        (50337, 127, 0, -5779, 7245, 0x40000, 175), (50338, 127, 0, -5797, 7443, 0x40000, 175),
    ];
    let poses = replay(&mut doomfist, [35.08203125, 2.0, 16.8271484375], &jump);
    // The live server's last frame in the air before the face, then his
    // client's own prediction: on the face, then up onto the block.
    assert_eq!(poses[&50331], [34.9853515625, 2.958984375, 17.60546875]);
    let client = [
        [34.962890625, 3.03515625, 17.6767578125],
        [34.9345703125, 3.068359375, 17.751953125],
        [34.90234375, 3.1025390625, 17.82421875],
        [34.8720703125, 3.146484375, 17.8916015625],
        [34.8359375, 3.6337890625, 17.9609375],
        [34.794921875, 3.6669921875, 18.02734375],
        [34.75390625, 3.7001953125, 18.09375],
    ];
    for (frame, feet) in (50332..).zip(client) {
        assert_eq!(poses[&frame], feet, "frame {frame}");
    }
    // Standing on the face by the block, a step forward, then still. Both
    // his client and the live server stepped up onto the block's rim at
    // 50403 (the ray finds nothing under feet in the air, so the disc
    // does); at 50404 his client's ray found the face under him and he
    // stood there again, the live server kept him on the rim at
    // 3.5810546875 m.
    #[rustfmt::skip]
    let stand: [Input; 13] = [
        (50392, 127, 0, -15601, 10507, 0x40000, 172), (50393, 127, 0, -15583, 10507, 0x0, 171),
        (50394, 127, 0, -15493, 10561, 0x0, 171), (50395, 127, 0, -15421, 10615, 0x40000, 171),
        (50396, 127, 0, -15421, 10615, 0x40000, 170), (50397, 127, 0, -15421, 10615, 0x0, 169),
        (50398, 127, 0, -15421, 10615, 0x0, 169), (50399, 127, 0, -15421, 10615, 0x40000, 168),
        (50400, 0, 0, -15421, 10615, 0x40000, 167), (50401, 0, 0, -15421, 10615, 0x0, 167),
        (50402, 0, 0, -15421, 10615, 0x40000, 167), (50403, 0, 0, -15421, 10615, 0x40000, 166),
        (50404, 0, 0, -15421, 10615, 0x0, 165),
    ];
    let poses = replay(
        &mut doomfist,
        [35.3994140625, 3.1279296875, 17.9140625],
        &stand,
    );
    assert_eq!(poses[&50400], [34.896484375, 3.119140625, 17.869140625]);
    assert_eq!(poses[&50402], [34.884765625, 3.1240234375, 17.8642578125]);
    assert_eq!(poses[&50403], [34.884765625, 3.5810546875, 17.8642578125]);
    assert_eq!(poses[&50404], [34.884765625, 3.1181640625, 17.8642578125]);
}

/// Meteor Strike (`0C51`) through his client's own run (game m1, release of
/// day/doomfist16; Doomfist.md §24): from the Range spawn facing -30183
/// with a full meter, Q (3 frames), forward from 91 frames after it to 210
/// (16.5 m/s: the aim's speed scale 3), FIRE at 235 (4 frames). The flight
/// (`STU_6154B909`, kind 13) keeps him on the ground under the aim: still
/// through the 1 s leap (`#670`; mod 34's 40 m/s up moves nothing), then
/// along the floor and over the crate step by the bots, and at rest on its
/// top; every frame below is his client's mover, which the server's poses
/// equalled on all 395 frames. The landing (st9, st10 a frame later) 1 s
/// after FIRE strikes the bodies within 8 m in sight (`m_47AB1887`):
/// within 2 m 300 (`#2577`), then down to 15 at 8 m (`#2305`, `#2306`
/// over `#1657`..`#6252`), each from its distance (`#9326`, `m_CEE20F6F`),
/// and knocks each back: `#9275` (10 near, 1 at 8 m) away and 5 up.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn doomfists_meteor_strike_flies_over_the_range_and_lands_where_his_client_did() {
    use crate::combat::PosedShot;
    use lucy_script::vm::TargetCandidate;

    const YAW: i32 = -30183;
    const ULTIMATE: u32 = 0x20;
    const FIRE: u32 = 0x01;
    /// His client's frame for the press.
    const PRESS: u32 = 4689;
    let mut assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    assets.set_player_unknowns(Unknowns::Tolerate);
    // The ruleset key `32E0` (#13024e): a full meter at spawn.
    assets.set_ult_generation(lucy_script::wire::Variables::from([(
        13024,
        ScriptValue::Bool(true),
    )]));
    let mut scene = assets.prepare(GameMap::practice_range()).unwrap();
    // This replay crosses the spawn doorway. As in the real Range, run
    // 13C0's startup holds into the placed scripts so 0D32 opens the doors;
    // a bare PreparedScene otherwise correctly has their closed hulls.
    scene.advance_placed(0, &[]);
    let mut mode = crate::mode_script::ModeRunner::start(&scene, 0, Vec::new());
    mode.advance(1, &Variables::new(), Vec::new());
    assert!(mode.graph_driven(), "{:?}", mode.gaps());
    assert!(
        mode.held()
            .iter()
            .any(|message| message.message == 0x0240_0000_0000_0702)
    );
    {
        let (_, placed) = scene.message_recipients(1);
        crate::messages::deliver_held(
            mode.held(),
            &mut crate::messages::HeldReach::default(),
            &mut [placed],
        );
    }
    scene.advance_placed(FIRST_TICK, &[]);
    let mut doomfist = Player::spawn_on(DOOMFIST, scene, WorldDelivery::new(OWNER).unbuffered());
    let landing = [46.5439453125, 2.0, 12.05859375];
    let body = |entity, team, feet| TargetCandidate {
        published_hero: None,
        entity,
        velocity: None,
        possession: lucy_script::expr::BodyPossession::same(Some(entity)),
        team: Some(team),
        dead: false,
        filter: crate::scene::body_filter(
            lucy_script::vm::BodyRole::Hero,
            0x80_0000 << team,
            false,
        ),
        controller: None,
        player: None,
        ai: false,
        ai_control: None,
        feet,
        eye_position: None,
        height: 1.8,
        radius: 0.4,
        yaw: 0.0,
        tags: None,
        health: None,
        spawned: Vec::new(),
        movement_parent: None,
        hardpoints: None,
        transform: None,
        model_frames: None,
    };
    // The two Training Bots by the landing in m1 (`0x80008805`, `0x80008802`:
    // their component 4, 1 m over the feet, was at y 3.00003), one past the
    // 8 m and an ally.
    let off = |dz: f64| [landing[0], landing[1], landing[2] + dz];
    let enemies = [0xa000_0201, 0xa000_0202, 0xa000_0203];
    doomfist.world.set_target_candidates(&[
        body(OWNER | 1, 0, doomfist.position()),
        body(enemies[0], 1, [46.478515625, 2.0, 10.189453125]),
        body(enemies[1], 1, [43.2236328125, 2.0, 7.865234375]),
        body(enemies[2], 1, off(-9.0)),
        body(0xa000_0205, 0, off(-1.0)),
    ]);
    // Each frame's search tries the heights of its frame's fifth: start on
    // his client's.
    doomfist.idle((PRESS % 5 + 5 - (doomfist.frame + 1) % 5) % 5, YAW);
    assert_eq!((doomfist.frame + 1) % 5, PRESS % 5);
    let start = doomfist.frame + 1;
    let mut poses = BTreeMap::new();
    let mut struck = Vec::new();
    for at in 0..300 {
        let buttons = match at {
            0..3 => ULTIMATE,
            235..239 => FIRE,
            _ => 0,
        };
        let forward = if (91..211).contains(&at) { 127 } else { 0 };
        doomfist.step(Command {
            yaw: YAW,
            buttons,
            forward,
            ..Command::default()
        });
        let pose = doomfist.world.mover.as_ref().unwrap().pose();
        poses.insert(PRESS + at, (pose.position, pose.velocity, pose.flags));
        for shot in doomfist.world.take_shots() {
            if let PosedShot::Health(change) = shot {
                struck.push((change.target, change.amount, change.knockback));
            }
        }
    }
    assert_eq!(doomfist.frame, start + 299);
    let client = [
        (
            4707,
            [54.5654296875, 1.0, 42.1474609375],
            [0.0, 0.0, 0.0],
            0,
        ),
        (
            4708,
            [54.5654296875, 1.0, 42.1474609375],
            [0.0, 40.0, 0.0],
            FELL,
        ),
        (
            4721,
            [54.5654296875, 1.0, 42.1474609375],
            [0.0, 0.0, 0.0],
            FELL,
        ),
        (
            4780,
            [54.5009765625, 1.0, 41.8916015625],
            [-4.0478515625, 0.0, -15.99609375],
            FELL,
        ),
        (
            4800,
            [53.2119140625, 1.0, 36.7744140625],
            [-4.0478515625, 0.0, -15.99609375],
            FELL,
        ),
        (
            4868,
            [48.8466796875, 1.0361328125, 19.3916015625],
            [-4.0478515625, 0.0, -15.99609375],
            FELL,
        ),
        (
            4870,
            [48.7529296875, 1.53125, 18.904296875],
            [-4.0478515625, 0.0, -15.99609375],
            FELL,
        ),
        (
            4872,
            [48.6240234375, 2.1240234375, 18.392578125],
            [-4.0478515625, 0.0, -15.99609375],
            FELL,
        ),
        (
            4876,
            [48.4970703125, 2.423828125, 17.4697265625],
            [-4.0478515625, 0.0, -15.99609375],
            FELL,
        ),
        (
            4879,
            [48.3037109375, 1.96484375, 16.7021484375],
            [-4.0478515625, 0.0, -15.99609375],
            FELL,
        ),
        (
            4880,
            [48.240234375, 1.998046875, 16.447265625],
            [-4.0478515625, 0.0, -15.99609375],
            FELL,
        ),
        (
            4899,
            [46.556640625, 2.0, 12.109375],
            [-4.0478515625, 0.0, -15.99609375],
            FELL,
        ),
        (4900, landing, [-0.80859375, 0.0, -3.1953125], FELL),
        (4901, landing, [0.0, 0.0, 0.0], FELL),
        (
            4925,
            [46.5439453125, 2.009765625, 12.05859375],
            [0.0, 0.0, 0.0],
            0,
        ),
        (4987, landing, [0.0, 0.0, 0.0], 0),
    ];
    for (frame, position, velocity, flags) in client {
        assert_eq!(poses[&frame], (position, velocity, flags), "frame {frame}");
    }
    let distances = match doomfist.graph_variable(0x0c51, 9326) {
        Some(ScriptValue::Array(items)) => items.clone(),
        other => panic!("#9326 {other:?}"),
    };
    let damage = |distance: f64| {
        if distance <= 2.0 {
            300.0
        } else {
            15.0 + (200.0 - 15.0) * (8.0 - distance) / (8.0 - 2.0)
        }
    };
    let away = |distance: f64| {
        if distance <= 2.0 {
            10.0
        } else {
            1.0 + (10.0 - 1.0) * (8.0 - distance) / (8.0 - 2.0)
        }
    };
    assert_eq!(struck.len(), 2, "{struck:?}");
    for ((target, amount, knockback), (enemy, distance)) in
        struck.iter().zip(enemies.iter().zip(&distances))
    {
        let ScriptValue::Float(distance) = *distance else {
            panic!("{distances:?}");
        };
        assert_eq!(target, enemy);
        assert!(
            (amount - damage(distance)).abs() < 1e-3,
            "{amount} at {distance}"
        );
        let [x, up, z] = knockback.unwrap();
        assert!(
            (x.hypot(z) - away(distance)).abs() < 1e-3,
            "{knockback:?} at {distance}"
        );
        assert_eq!(up, 5.0);
    }
}

/// Soldier: 76 rides a Practice Range platform (`800000C2`, path follower
/// `0516`, node 1), jumps on it and walks off it as his client did (game
/// session `D:/Temp/pe/fix_range1`, 2026-11-24, the server's records with
/// movement flag 0x1000000, `lucy_physics::mover::platform::WORLD_AXES`).
/// `fixtures/range_platform_jump.txt`: each line the live server's command
/// (frame, forward, right, yaw, pitch, buttons, extra), then his client's
/// mover after it (`+0x10B0`: the parent's entity, 0 for none; feet and
/// velocity, in the platform's frame and relative to it while he rides),
/// `-` for a frame the sampler missed. A scratch server put him 1 m above
/// the platform's origin at frame 4627; he lands on it at 4645 and stands
/// (velocity 0 relative to it), jumps at 4782 and leaves it with its
/// velocity (3.35, 2.37 m/s in the air), lands on it again at 4825, walks
/// off its edge at 4938-4960 and falls to the floor. The replay equals his
/// client's parent, feet and velocity on every sampled frame but these,
/// where the live server didn't either: his client took the teleport three
/// frames late (4627-4629); the first frames on the platform after each
/// landing (4645-4647, 4825-4826: his client's feet 2-3 cm along it);
/// 4771 (the feet one 1/1024 step apart in the bob) and the first two in
/// the air after the jump (4783, 4784: 2 mm, the platform velocity's
/// precision); 4958-4963, where the live server corrected him: that server
/// put the probe's disc a tick of the platform's motion ahead (2026-12-23,
/// `lucy_physics::mover::ground`), so it had him step down the edge at 4957
/// and leave the ground at 4961, a frame after his client's own 4956 and
/// 4960. The replay equals his client's own first two frames down the edge,
/// is corrected at 4963 as he was, and equals him again until the floor.
/// Before the flag his client turned the stored
/// velocity by the platform's rotation and dropped its velocity on the
/// jump: refs `MapEntities.md` "PlatformExit".
#[test]
#[ignore = "requires the derived 104319 data and the install"]
fn soldier_jumps_and_walks_off_a_range_platform_as_his_client_did() {
    const PLATFORM: u32 = 0x8000_00C2;
    const UNEQUAL: [u32; 16] = [
        4627, 4628, 4629, 4645, 4646, 4647, 4771, 4783, 4784, 4825, 4826, 4958, 4959, 4960, 4961,
        4962,
    ];
    /// The frame from which his client has the live server's fall.
    const CORRECTED: u32 = 4963;
    let lines: Vec<Vec<&str>> = include_str!("../../../fixtures/range_platform_jump.txt")
        .lines()
        .map(|line| line.split_whitespace().collect())
        .collect();
    let mut player = Player::spawn(SOLDIER);
    while player.frame < 4626 {
        player.step(Command {
            yaw: -31010,
            extra: 65,
            ..Command::default()
        });
    }
    // The scratch server's teleport: 1 m above the platform's origin as
    // it stood for command 4627.
    player
        .world
        .mover
        .as_mut()
        .unwrap()
        .teleport([50.046875, 7.53515625, -7.4453125], None);
    let mut compared = 0;
    for line in &lines {
        let number = |at: usize| line[at].parse::<i64>().unwrap();
        let frame = number(0) as u32;
        assert_eq!(frame, player.frame + 1);
        player.step(Command {
            forward: number(1) as i8,
            right: number(2) as i8,
            yaw: number(3) as i32,
            pitch: number(4) as i32,
            buttons: number(5) as u32,
            extra: number(6) as u16,
            ..Command::default()
        });
        if line[7] == "-" || UNEQUAL.contains(&frame) {
            continue;
        }
        let value = |at: usize| line[at].parse::<f64>().unwrap();
        if frame == CORRECTED {
            player.world.mover.as_mut().unwrap().corrected_fall(
                [value(8), value(9), value(10)],
                [value(11), value(12), value(13)],
            );
            continue;
        }
        let record = player.world.mover.as_ref().unwrap().record();
        let riding = record.parent.map(|parent| (parent.entity, parent.node));
        let expected = match number(7) {
            0 => None,
            entity => Some((entity as u32, 1)),
        };
        assert_eq!(riding, expected, "frame {frame}");
        assert!(expected.is_none_or(|(entity, _)| entity == PLATFORM));
        assert_eq!(
            record.position,
            [value(8), value(9), value(10)],
            "frame {frame}"
        );
        assert_eq!(
            record.velocity,
            [value(11), value(12), value(13)],
            "frame {frame}"
        );
        compared += 1;
    }
    assert_eq!(compared, 380);
}

/// `0157` owns the one extra jump: its LogicalButton11 press runs a
/// channel3 set1.5 velocity action, then sets #1843 so another press
/// cannot repeat it. The action applies to the next pose, not this one.
#[test]
#[ignore = "needs the Overwatch 1.74 install"]
fn genjis_double_jump_runs_the_authored_single_pose_velocity_action() {
    let mut genji = Player::spawn(GENJI);
    assert!(
        genji.pose_waits(),
        "Genji receives every owner movement record"
    );
    genji.step(Command {
        buttons: JUMP,
        ..Command::default()
    });
    // The graph waits 100 ms after becoming airborne before listening
    // for the second jump. Ten 16 ms poses are beyond that exact delay.
    genji.idle(10, 0);
    assert!(genji.graph_state(0x0157, 1), "the graph listens for jump");
    let before = genji.world.mover.as_ref().unwrap().pose();
    genji.step(Command {
        buttons: JUMP,
        ..Command::default()
    });
    assert_eq!(
        genji.graph_variable(0x0157, 1843),
        Some(&ScriptValue::Bool(true)),
        "the graph consumes its extra jump"
    );
    assert!(
        genji.velocity()[1] < before.velocity[1],
        "the press cannot apply a next-pose action early"
    );
    genji.step(Command::default());
    // Genji's installed jump speed is6: mod35 set1.5 gives exactly9.
    assert_eq!(genji.velocity()[1], 9.0);
    assert_eq!(
        genji.world.mover.as_ref().unwrap().pose().air_ticks,
        before.air_ticks + 2,
        "AD0370 does not restart an already airborne body's air ticks"
    );
    genji.step(Command {
        buttons: JUMP,
        ..Command::default()
    });
    // One native gravity step: f32(9 - f32(17.5 * 0.016)), snapped
    // to the movement record's 1/1024 grid. The third press adds none.
    assert_eq!(genji.velocity()[1], 8.719_726_562_5);
    genji.step(Command::default());
    assert_eq!(genji.velocity()[1], 8.439_453_125);
    // Owner records must not disappear when a short server-motion window
    // would expire. The history's 250ms tail is 16 poses at16ms; exercise
    // one pose beyond it, without inventing an ability-specific window.
    for _ in 0..=u64::from(RECORD_TAIL_MS).div_ceil(FRAME_MS) {
        genji.step(Command::default());
        assert!(genji.pose_waits(), "the owner gets the airborne pose");
    }

    genji.idle(120, 0);
    assert_eq!(
        genji.world.mover.as_ref().unwrap().pose().flags & 0x80000c,
        0
    );
    assert_eq!(
        genji.graph_variable(0x0157, 1843),
        Some(&ScriptValue::Bool(false))
    );

    // Begin a long ordinary fall above the same map. 0157 must not rearm
    // its extra jump on a timer: only landing (or its priority gate) does.
    let [x, _, z] = genji.position();
    genji
        .world
        .mover
        .as_mut()
        .unwrap()
        .teleport([x, 150.0, z], None);
    genji.idle(10, 0);
    genji.press(JUMP, 0);
    assert_eq!(genji.velocity()[1], 9.0);
    for _ in 0..200 {
        genji.step(Command::default());
        assert_ne!(
            genji.world.mover.as_ref().unwrap().pose().flags & 0x80000c,
            0
        );
        assert_eq!(
            genji.graph_variable(0x0157, 1843),
            Some(&ScriptValue::Bool(true))
        );
        assert!(genji.pose_waits());
    }
    // B416A0 applies quadratic drag before B42100 gravity; terminal30 is
    // not a hard cap. Starting at9, iterate200 times with dt=.016:
    // d= y<0 ? -17.5*abs(y)/900*y*.016 :0;
    // y=grid(f32(y+min(abs(d),abs(y))-.28)), grid(v)=floor(v*1024+.5)/1024.
    // This gives-27.537109375. A rejected press still advances two poses
    // (press then release), giving-27.6240234375, not a second jump.
    assert_eq!(genji.velocity()[1], -27.537_109_375);
    genji.press(JUMP, 0);
    assert_eq!(genji.velocity()[1], -27.624_023_437_5);
    assert_eq!(
        genji.graph_variable(0x0157, 1843),
        Some(&ScriptValue::Bool(true))
    );
    genji.idle(240, 0);
    assert_eq!(
        genji.world.mover.as_ref().unwrap().pose().flags & 0x80000c,
        0
    );
    assert_eq!(
        genji.graph_variable(0x0157, 1843),
        Some(&ScriptValue::Bool(false))
    );
    assert!(genji.pose_waits());
}

/// `01DB` rid66 sets character-collision modifier22 to0 while Swift
/// Strike runs. A peer that stops ordinary movement must then be passed;
/// making the dash stop at the peer would reverse the authored rule.
#[test]
#[ignore = "needs the Overwatch 1.74 install"]
fn genjis_swift_strike_passes_the_peer_its_graph_disables() {
    const YAW: i32 = -31010;
    let mut genji = Player::spawn(GENJI);
    genji.idle(1, YAW);
    let start = genji.position();
    let angle = f64::from(YAW) * std::f64::consts::TAU / 65536.0;
    let direction = [angle.sin(), 0.0, angle.cos()];
    let mut capsule = genji.world.body_capsule().unwrap();
    for (axis, part) in direction.iter().enumerate() {
        capsule.position[axis] += (*part * 2.0) as f32;
    }
    genji
        .world
        .set_blockers(vec![Blocker { capsule, bot: None }]);
    let progress = |position: [f64; 3]| {
        (0..3)
            .map(|axis| (position[axis] - start[axis]) * direction[axis])
            .sum::<f64>()
    };
    for _ in 0..30 {
        genji.step(Command {
            yaw: YAW,
            forward: 127,
            ..Command::default()
        });
    }
    // Identical installed radius0.5 capsules: the native 5mm contact
    // slop plus half a grid step on each horizontal axis bounds the
    // record's projection beyond the one-meter separation.
    let grid_projection = (direction[0].abs() + direction[2].abs()) / 2048.0;
    assert!(progress(genji.position()) <= 1.005 + grid_projection);
    genji.step(Command {
        yaw: YAW,
        buttons: BLINK,
        ..Command::default()
    });
    assert!(
        genji.graph_state(0x01db, 32),
        "the authored character-collision modifier runs"
    );
    genji.idle(4, YAW);
    assert_ne!(
        genji.world.mover.as_ref().unwrap().pose().flags & MOVE_TO,
        0,
        "the graph's MoveTo drives the dash"
    );
    // Four poses at50m/s can cross both the peer's center (2m) and
    // its far radius. This is a geometric passage assertion, not a
    // weakened trajectory comparison or a hero-specific bypass.
    assert!(progress(genji.position()) > 2.5);
}

/// Junkrat's Total Mayhem: his death message `003E` (`022A` rid1) drops six
/// bombs (rid9, 10, 12-15, each `m_58631C73`), one each, from his dead
/// body. A Soldier: 76 killed with the trigger held fires no more, though
/// his client goes on holding it.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn a_dead_body_drops_its_bombs_but_does_not_hold_the_trigger() {
    const JUNKRAT: u64 = 0x02e0_0000_0000_0065;
    const BOMB: u64 = 0x0400_0000_0000_0515;
    const FIRE: u32 = 0x01;
    let mut junkrat = Player::spawn(JUNKRAT);
    let flights = |player: &Player| {
        let script = player.world.body_script.as_ref().unwrap();
        let graphs = script.flights.iter().map(|flight| flight.shot.graph);
        graphs.collect::<Vec<_>>()
    };
    let body = junkrat.world.current_body().unwrap();
    junkrat.kill();
    assert!(flights(&junkrat).is_empty());
    junkrat.idle(3, 0);
    assert_eq!(flights(&junkrat), [0x022a; 6]);
    assert!(
        junkrat
            .world
            .body_script
            .as_ref()
            .unwrap()
            .flights
            .iter()
            .all(|flight| flight.shot.entity == body)
    );
    let fired = junkrat.world.body_script.as_ref().unwrap().fired.iter();
    assert!(fired.clone().all(|shot| shot.definition == BOMB));
    junkrat.idle(30, 0);
    assert_eq!(flights(&junkrat).len(), 6, "once");

    let mut soldier = Player::spawn(lucy_content::heroes::SOLDIER);
    let hold = |soldier: &mut Player, frames| {
        soldier.world.shots.clear();
        for _ in 0..frames {
            soldier.step(Command {
                buttons: FIRE,
                ..Command::default()
            });
        }
        soldier.world.shots.len()
    };
    assert!(hold(&mut soldier, 40) > 0);
    soldier.kill();
    assert_eq!(hold(&mut soldier, 60), 0);
}

#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn echo_flight_runs_the_authored_native_request_and_ends_with_its_graph() {
    use lucy_physics::mover::{Behaviour, flight::Flight};
    let mut echo = Player::spawn(ECHO);
    echo.press(BLINK, 0);
    let mut observed = false;
    // 1BB6's authored duration is6 seconds; include its .2-second entry
    // wait and the final frame boundary, without replacing its fuel logic.
    for _ in 0..389 {
        let requests = echo
            .world
            .body_script
            .as_mut()
            .unwrap()
            .runtime
            .take_move_requests(echo.frame);
        for request in requests {
            if request.node_rid == 29 && echo.graph_state(0x1bb6, 15) {
                assert_eq!(request.params, Behaviour::Flight(Flight { control: 1.0 }));
                observed = true;
            }
        }
        echo.step(Command {
            forward: 127,
            buttons: JUMP,
            ..Command::default()
        });
    }
    assert!(observed, "1BB6 rid29/st15 must actually activate");
    assert!(
        !echo.graph_state(0x1bb6, 15),
        "the authored six-second flight ended"
    );
    assert!(
        !echo
            .world
            .body_script
            .as_mut()
            .unwrap()
            .runtime
            .take_move_requests(echo.frame)
            .iter()
            .any(|request| matches!(request.params, Behaviour::Flight(_)))
    );
}

/// Gravitic Flux `1E41`: Sigma's flight (rid30/st14) holds his flying mover
/// (rid29/st13) in its subgraph: no gravity (mod 11 set to 0) and 7.15 m/s
/// each way, where he walks at 5.5.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn sigmas_gravitic_flux_flies_with_its_authored_mover() {
    use lucy_physics::mover::{Behaviour, flight::Flight, modifiers::Operation};
    const SIGMA: u64 = 0x02e0_0000_0000_023b;
    let mut assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    assets.set_player_unknowns(Unknowns::Tolerate);
    assets.set_ult_generation(lucy_script::wire::Variables::from([(
        13024,
        ScriptValue::Bool(true),
    )]));
    let scene = assets.prepare(GameMap::practice_range()).unwrap();
    let mut sigma = Player::spawn_on(SIGMA, scene, WorldDelivery::new(OWNER).unbuffered());
    sigma.idle(1, 0);
    sigma.press(0x20, 0);
    for _ in 0..125 {
        if sigma.graph_state(0x1e41, 14) {
            break;
        }
        sigma.idle(1, 0);
    }
    assert!(sigma.graph_state(0x1e41, 14), "Gravitic Flux's flight");
    assert!(sigma.graph_state(0x1e41, 13), "Gravitic Flux's mover");
    let runtime = &mut sigma.world.body_script.as_mut().unwrap().runtime;
    let modifiers = runtime.movement_modifiers().unwrap();
    let gravity: Vec<_> = modifiers
        .scalars
        .iter()
        .filter(|(key, modifier)| key.state == 13 && modifier.index == 11)
        .map(|(_, modifier)| (modifier.operation, modifier.value))
        .collect();
    assert_eq!(gravity, [(Operation::Set, 0.0)]);
    assert_eq!(modifiers.profiles.len(), 1);
    let settings = modifiers
        .profiles
        .values()
        .next()
        .unwrap()
        .profile
        .settings();
    assert_eq!(
        [
            settings.run_forward,
            settings.run_backward,
            settings.run_strafe
        ],
        [7.15; 3]
    );
    assert!(
        runtime
            .take_move_requests(sigma.frame)
            .iter()
            .any(|request| request.node_rid == 30
                && request.params == Behaviour::Flight(Flight { control: 1.0 }))
    );
}

#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn mercy_valkyrie_and_guardian_angel_keep_both_authored_flight_rows() {
    use lucy_physics::mover::{Behaviour, flight::Flight};
    use lucy_script::vm::TargetCandidate;
    const MERCY: u64 = 0x02e0_0000_0000_0004;
    const ALLY: u32 = 0xa000_0201;
    let mut assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    assets.set_player_unknowns(Unknowns::Tolerate);
    assets.set_ult_generation(lucy_script::wire::Variables::from([(
        13024,
        ScriptValue::Bool(true),
    )]));
    let scene = assets.prepare(GameMap::practice_range()).unwrap();
    let mut mercy = Player::spawn_on(MERCY, scene, WorldDelivery::new(OWNER).unbuffered());
    let body = mercy.scene.heroes().get(MERCY).unwrap().body;
    mercy.world.mover = Some(
        mercy
            .scene
            .player_mover_at(body, 0, [54.565_429_687_5, 1.0, 20.171_875], 32768)
            .unwrap(),
    );
    mercy.idle(1, 32768);
    mercy.press(0x20, 32768);
    for _ in 0..63 {
        if mercy.graph_state(0x10da, 33) {
            break;
        }
        mercy.idle(1, 32768);
    }
    assert!(
        mercy.graph_state(0x10da, 33),
        "Valkyrie must activate, not merely receive Q"
    );
    assert!(
        mercy
            .world
            .body_script
            .as_mut()
            .unwrap()
            .runtime
            .take_move_requests(mercy.frame)
            .iter()
            .any(|request| request.node_rid == 51
                && request.params == Behaviour::Flight(Flight { control: 1.0 }))
    );
    let [x, y, z] = mercy.position();
    let candidate = |entity, feet| TargetCandidate {
        entity,
        movement_parent: None,
        team: Some(0),
        dead: false,
        controller: Some(entity & !1),
        possession: lucy_script::expr::BodyPossession::same(Some(entity)),
        player: Some(entity & !1),
        ai: false,
        ai_control: None,
        feet,
        height: 2.0,
        radius: 0.5,
        yaw: 0.0,
        tags: None,
        health: Some(lucy_script::vitals::Vitals::new(200.0, 0.0, 0.0).health_snapshot()),
        spawned: Vec::new(),
        hardpoints: None,
        published_hero: None,
        velocity: Some(lucy_script::vm::BodyVelocity::unparented([0.0; 3])),
        filter: crate::scene::body_filter(
            lucy_script::vm::BodyRole::Hero,
            crate::scene::team_bit(0).unwrap(),
            false,
        ),
        eye_position: None,
        transform: Some(lucy_script::expr::EntityTransform {
            rows: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            translation: feet,
        }),
        model_frames: None,
    };
    mercy.world.set_target_candidates(&[
        candidate(OWNER | 1, [x, y, z]),
        candidate(ALLY, [x, y, z - 10.0]),
    ]);
    // The cast's 0.5 s Wait (10DA rid18) holds the ability slot #33 (rid19),
    // so no ability starts before 0.5 / 0.016 = 31.25 frames.
    mercy.idle(32, 32768);
    mercy.press(BLINK, 32768);
    let mut pulled = false;
    let mut coexisted = false;
    let mut jump_cancelled = false;
    for _ in 0..125 {
        let requests = mercy
            .world
            .body_script
            .as_mut()
            .unwrap()
            .runtime
            .take_move_requests(mercy.frame);
        let moving = requests
            .iter()
            .any(|request| matches!(request.params, Behaviour::MoveTo(_)));
        pulled |= moving;
        if mercy.graph_state(0x006e, 49) {
            let rows: Vec<_> = requests
                .iter()
                .filter(|request| matches!(request.params, Behaviour::Flight(_)))
                .collect();
            assert_eq!(
                rows.len(),
                2,
                "006E's Valkyrie-only .5-second row must coexist with 10DA"
            );
            assert!(
                rows.iter()
                    .any(|request| request.node_rid == 91 && request.priority == -1.0)
            );
            assert!(
                rows.iter()
                    .any(|request| request.node_rid == 51 && request.priority == 0.0)
            );
            coexisted = true;
        }
        // rid63/st34's logical Jump sets#87 and aborts the pull through
        // rid62; only that authored cancellation takes the slingshot branch.
        if moving && !jump_cancelled && mercy.graph_state(0x006e, 34) {
            mercy.step(Command {
                yaw: 32768,
                buttons: JUMP,
                ..Command::default()
            });
            jump_cancelled = true;
        }
        mercy.idle(1, 32768);
    }
    assert!(
        pulled,
        "Guardian Angel must acquire the ally and submit its authored #431 MoveTo"
    );
    assert!(
        jump_cancelled,
        "Guardian Angel's authored jump-cancel listener ran"
    );
    assert!(
        coexisted,
        "006E rid91/st49 must actually activate under Valkyrie"
    );
    assert!(
        !mercy.graph_state(0x006e, 49),
        "the authored .5-second extra flight row ended"
    );
    assert!(
        mercy.graph_state(0x10da, 33),
        "Valkyrie remains active after Guardian Angel"
    );
}

#[test]
#[ignore = "requires the derived 104319 game graphs and Practice Range movement collision"]
fn tracer_recall_restores_authoritative_health_and_the_authored_pre_post_variables_observe_it() {
    let mut tracer = Player::spawn(TRACER);
    tracer.idle(200, 0);
    let frame = tracer.frame;
    let script = tracer.world.body_script.as_mut().unwrap();
    let vitals = script.runtime.vitals_mut().unwrap();
    assert_eq!(vitals.total(), 150.0);
    vitals.damage(
        70.0,
        lucy_script::vitals::Death {
            time: f64::from(frame) * DT,
            frame,
            killer: 0xA000_0301,
        },
    );
    assert_eq!(vitals.total(), 80.0);
    tracer.press(RECALL, 0);
    assert!(tracer.rewind().is_some());
    assert_eq!(
        tracer
            .world
            .body_script
            .as_ref()
            .unwrap()
            .runtime
            .vitals()
            .unwrap()
            .total(),
        150.0
    );
    let variables = &tracer
        .snapshot()
        .instances
        .values()
        .find(|instance| instance.graph == 0x001a)
        .unwrap()
        .variables;
    // Authored node47 executes before native restore; node48 executes on
    // rewind end. These IDs are decimal m_identifier values, not stat GUIDs.
    assert_eq!(variables.get(&1932), Some(&ScriptValue::Float(80.0)));
    // 0.9 s / .016 s = 56.25 commands, so the timer ends at the57th.
    tracer.idle(57, 0);
    assert!(tracer.rewind().is_none());
    let variables = &tracer
        .snapshot()
        .instances
        .values()
        .find(|instance| instance.graph == 0x001a)
        .unwrap()
        .variables;
    assert_eq!(variables.get(&7109), Some(&ScriptValue::Float(150.0)));
    assert_eq!(
        tracer
            .world
            .body_script
            .as_ref()
            .unwrap()
            .runtime
            .vitals()
            .unwrap()
            .total(),
        150.0
    );
}
