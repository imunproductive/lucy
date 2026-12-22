//! Whole Escort and Hybrid matches on their mode graph `0F4A` and the
//! payload's `1225`, exact on the virtual clock: the scene and the mode
//! entity as the room runs them, without a room. The players are bodies the
//! test puts where it wants them each tick, so every time follows from the
//! map's and the graphs' values.

use std::{collections::BTreeMap, sync::Arc};

use lucy_content::{
    heroes::SOLDIER,
    maps::{MapCatalog, ObjectiveKind},
};
use lucy_script::{
    expr::to_float,
    mode::ModePlayer,
    vitals::{PoolKind, Vitals},
    vm::{BodyRole, GameMessage, HealthChange, TargetCandidate},
    wire::{Value as ScriptValue, Variables},
};
use lucy_sim::{
    match_flow::{ESCORT, HYBRID, MatchState, Phase, SET_MATCH_TIME_MESSAGE},
    messages::{Backlog, HeldReach, Recipients, deliver, deliver_held},
    mode_script::{ModeRunner, held},
    scene::body_filter,
    scene_assets::{PreparedScene, SceneAssets},
};

use super::{GAME_MODE_ENTITY, SCENE_SEED};

const GIBRALTAR: u64 = 0x0800_0000_0000_0184;
const KINGS_ROW: u64 = 0x0800_0000_0000_00d4;
/// The server's tick, in seconds.
const TICK: f64 = 0.016;
/// The attackers' team in the first round (`0F4A` rid92).
const ATTACKERS: u8 = 1;
const DEFENDERS: u8 = 0;

/// The payload's variables: its distance along the track (#479e), the best
/// share of the track (#7926e), its speed factor (#7779) and the room's
/// payload speed (#9671).
const DISTANCE: u32 = 479;
const BEST: u32 = 7926;

/// A player of the bench: a body with no script, standing where the test
/// puts it.
struct Actor {
    team: u8,
    feet: [f64; 3],
    /// His health of 200.
    health: f64,
}

/// A match without a room.
struct Bench {
    scene: PreparedScene,
    mode: ModeRunner,
    payload: u32,
    actors: Vec<Actor>,
    tick: u32,
    backlog: Backlog,
    reach: HeldReach,
    /// The messages sent, with their tick.
    sent: Vec<(u32, GameMessage)>,
    /// The health changes the placeables made, with their tick.
    health: Vec<(u32, HealthChange)>,
}

fn controller(slot: usize) -> u32 {
    0xa000_0100 + 0x10 * slot as u32
}

impl Bench {
    /// The map's match started (`Room::begin_mode`), with an actor of each
    /// of `teams`, far off the map.
    fn start(map: u64, mode: u64, teams: &[u8]) -> Self {
        let runtime = lucy_testkit::runtime_dir();
        let assets = SceneAssets::load(&runtime)
            .unwrap()
            .with_seed(SCENE_SEED)
            .with_collision_build(crate::game_service::collision_build(
                lucy_testkit::game_dir(),
            ));
        let map = MapCatalog::load(runtime.join("data"))
            .unwrap()
            .game_map(map, mode, "", false, &[6, 6])
            .unwrap();
        let payload = 0x8000_0000
            | map
                .objectives_of(ObjectiveKind::Payload)
                .next()
                .unwrap()
                .placeable;
        let mut scene = assets.prepare(map).unwrap();
        scene.advance_placed(1, &[]);
        let actors: Vec<_> = teams
            .iter()
            .map(|&team| Actor {
                team,
                feet: [0.0, 1000.0, 0.0],
                health: 200.0,
            })
            .collect();
        let mode = ModeRunner::start(&scene, 1, players(&actors));
        assert!(mode.holds_rooms(), "{:?}", mode.gaps());
        let mut bench = Self {
            scene,
            mode,
            payload,
            actors,
            tick: 1,
            backlog: Backlog::default(),
            reach: HeldReach::default(),
            sent: Vec::new(),
            health: Vec::new(),
        };
        bench.mode.start_match();
        bench
    }

    /// One tick in the room's order (`Room::update_flows`, then the
    /// placeables with the bodies where they stand, then the messages).
    fn step(&mut self) {
        self.tick += 1;
        let tick = self.tick;
        let variables = self.scene.placed_scripts().entity_variables();
        self.mode.update_placeable_variables(&variables);
        self.mode.set_map_variables(&variables.into());
        let candidates: Vec<_> = self
            .actors
            .iter()
            .enumerate()
            .map(|(slot, actor)| candidate(slot, actor))
            .collect();
        self.scene.set_placed_target_candidates(&candidates);
        let mut messages = self
            .mode
            .advance(tick, &Variables::new(), players(&self.actors));
        self.scene.advance_placed(tick, &[]);
        let (placed, mut ends) = self.scene.take_placed_messages();
        messages.extend(placed);
        ends.extend(self.mode.take_message_ends());
        self.health.extend(
            self.scene
                .take_placed_health_changes()
                .into_iter()
                .map(|change| (tick, change)),
        );
        self.sent
            .extend(messages.iter().map(|message| (tick, message.clone())));
        if let Some(variables) = self.mode.entity_variables() {
            self.scene.set_placed_mode_variables(variables);
        }
        let holding = held(Some(&self.mode));
        let (mut bots, placed) = self.scene.message_recipients(tick);
        let mut recipients: Vec<&mut dyn Recipients> = vec![&mut bots, placed, &mut self.mode];
        deliver_held(&holding, &mut self.reach, &mut recipients);
        deliver(&mut self.backlog, messages, ends, &mut recipients);
        let payload = self.payload().complete();
        assert!(payload, "tick {tick}: the payload has gaps");
        assert!(
            self.mode.holds_rooms(),
            "tick {tick}: {:?}",
            self.mode.gaps()
        );
    }

    /// Steps until `done`, at most `seconds`; the seconds it took.
    fn until(&mut self, what: &str, seconds: f64, mut done: impl FnMut(&mut Self) -> bool) -> f64 {
        let start = self.tick;
        while !done(self) {
            let took = f64::from(self.tick - start) * TICK;
            assert!(
                took < seconds,
                "{what}: not after {took} s: {:?}, {} m, clock {}",
                self.state(),
                self.distance(),
                self.state().clock
            );
            self.step();
        }
        f64::from(self.tick - start) * TICK
    }

    /// The match into its round, assembly and setup cut to a second each by
    /// Set Match Time.
    fn into_round(&mut self) {
        let mut cut = None;
        self.until("the round", 10.0, |bench| {
            let phase = bench.state().phase;
            if cut != Some(phase) && matches!(phase, Phase::Assemble | Phase::Setup) {
                bench.set_match_time(1.0);
                cut = Some(phase);
            }
            phase == Phase::Round
        });
    }

    fn set_match_time(&mut self, seconds: f64) {
        self.mode.receive_message(&GameMessage {
            sender: 0,
            target: GAME_MODE_ENTITY,
            message: SET_MATCH_TIME_MESSAGE,
            parameters: Variables::from([(0x017e, ScriptValue::Float(seconds))]),
        });
    }

    fn payload(&self) -> &lucy_script::placed::PlacedEntity {
        self.scene
            .placed_scripts()
            .world()
            .unwrap()
            .entity(self.payload)
            .unwrap()
    }

    fn payload_value(&self, variable: u32) -> f64 {
        self.payload()
            .entity_variables()
            .get(&variable)
            .map_or(0.0, to_float)
    }

    fn distance(&self) -> f64 {
        self.payload_value(DISTANCE)
    }

    fn state(&self) -> MatchState {
        self.mode.match_state().unwrap_or(MatchState {
            phase: Phase::Waiting,
            clock: 0.0,
            winner: None,
            attackers: None,
            objective: 0,
            overtime: false,
            over: false,
        })
    }

    /// Puts an actor beside the payload, where it stands now.
    fn beside_payload(&mut self, slot: usize) {
        let [x, y, z] = self.payload().position;
        self.actors[slot].feet = [x + 2.0, y + 0.5, z];
    }

    fn away(&mut self, slot: usize) {
        self.actors[slot].feet = [0.0, 1000.0, 0.0];
    }

    /// What happened, second by second, for a failing test's reader.
    fn trace(&self) -> BTreeMap<(u32, u64), usize> {
        let mut out = BTreeMap::new();
        for (tick, message) in &self.sent {
            *out.entry((*tick, message.message & 0xffff_ffff))
                .or_default() += 1;
        }
        out
    }
}

fn players(actors: &[Actor]) -> Vec<ModePlayer> {
    actors
        .iter()
        .enumerate()
        .map(|(slot, actor)| ModePlayer {
            controller: controller(slot),
            body: Some(controller(slot) + 1),
            hero: Some(SOLDIER),
            team: i64::from(actor.team),
        })
        .collect()
}

fn candidate(slot: usize, actor: &Actor) -> TargetCandidate {
    let mut vitals = Vitals::empty();
    vitals.add_pool(PoolKind::Health, 200.0, actor.health);
    TargetCandidate {
        published_hero: None,
        entity: controller(slot) + 1,
        velocity: None,
        team: Some(actor.team),
        dead: false,
        filter: body_filter(BodyRole::Hero, 0x80_0000 << actor.team, false),
        controller: Some(controller(slot)),
        player: Some(controller(slot)),
        ai: false,
        ai_control: None,
        feet: actor.feet,
        eye_position: None,
        height: 1.8,
        radius: 0.4,
        yaw: 0.0,
        tags: Some(Arc::default()),
        health: Some(vitals.health_snapshot()),
        hardpoints: None,
        transform: None,
        model_frames: None,
        spawned: Vec::new(),
        movement_parent: None,
    }
}

/// A lone attacker pushes Watchpoint: Gibraltar's payload from the round's
/// start to its goal.
#[test]
#[ignore = "slow: a whole Escort round on the virtual clock; requires the derived 104319 data and the install"]
fn slow_an_escort_match_runs_to_the_delivery_on_its_graphs() {
    let mut bench = Bench::start(GIBRALTAR, ESCORT, &[ATTACKERS, DEFENDERS]);
    bench.into_round();
    let mut log = Log::new(&bench);
    bench.until("the end", 900.0, |bench| {
        bench.beside_payload(0);
        log.note(bench);
        bench.state().over
    });
    println!("{:?}", bench.trace());
    println!("health changes: {}", bench.health.len());
}

/// A lone attacker takes King's Row's point A and pushes the payload to its
/// goal.
#[test]
#[ignore = "slow: a whole Hybrid round on the virtual clock; requires the derived 104319 data and the install"]
fn slow_a_hybrid_match_runs_to_the_delivery_on_its_graphs() {
    let mut bench = Bench::start(KINGS_ROW, HYBRID, &[ATTACKERS, DEFENDERS]);
    bench.into_round();
    let point = bench
        .scene
        .map()
        .objectives_of(ObjectiveKind::Point)
        .next()
        .unwrap()
        .position;
    let mut log = Log::new(&bench);
    bench.until("the end", 900.0, |bench| {
        if bench.state().objective == 0 {
            bench.actors[0].feet = point;
        } else {
            bench.beside_payload(0);
        }
        log.note(bench);
        bench.state().over
    });
    println!("{:?}", bench.trace());
}

/// Watchpoint: Gibraltar's payload without its attacker, with a defender,
/// with a hurt attacker, and out of time.
#[test]
#[ignore = "slow: two minutes of an Escort round on the virtual clock; requires the derived 104319 data and the install"]
fn slow_a_payload_waits_rolls_back_heals_and_is_contested() {
    let mut bench = Bench::start(GIBRALTAR, ESCORT, &[ATTACKERS, DEFENDERS]);
    bench.into_round();
    let mut log = Log::new(&bench);
    let mut run = |bench: &mut Bench, what: &str, seconds: f64, attacker: bool, defender: bool| {
        println!("-- {what}, tick {}", bench.tick);
        let ticks = (seconds / TICK).round() as u32;
        for _ in 0..ticks {
            for (slot, on) in [(0, attacker), (1, defender)] {
                if on {
                    bench.beside_payload(slot);
                } else {
                    bench.away(slot);
                }
            }
            bench.step();
            log.note(bench);
        }
    };
    run(&mut bench, "pushed", 20.0, true, false);
    run(&mut bench, "left", 20.0, false, false);
    run(&mut bench, "pushed again", 5.0, true, false);
    run(&mut bench, "contested", 5.0, true, true);
    bench.actors[0].health = 100.0;
    bench.health.clear();
    run(
        &mut bench,
        "the defender left; the attacker is hurt",
        5.0,
        true,
        false,
    );
    for (tick, change) in &bench.health {
        println!(
            "{tick}: heal {} of {} to {:X}",
            change.heal, change.amount, change.target
        );
    }
    bench.set_match_time(2.0);
    run(&mut bench, "out of time, pushed", 10.0, true, false);
    run(&mut bench, "out of time, left", 10.0, false, false);
}

/// Prints the payload's speed changes and the match's.
struct Log {
    start: u32,
    distance: f64,
    speed: f64,
    last: MatchState,
}

impl Log {
    fn new(bench: &Bench) -> Self {
        Self {
            start: bench.tick,
            distance: bench.distance(),
            speed: 0.0,
            last: bench.state(),
        }
    }

    fn note(&mut self, bench: &Bench) {
        let state = bench.state();
        let at = bench.distance();
        let speed = (at - self.distance) / TICK;
        let changed = MatchState {
            clock: self.last.clock,
            ..state
        } != self.last
            || (state.clock - self.last.clock).abs() > 0.5;
        if (speed - self.speed).abs() > 1e-6 || changed {
            println!(
                "tick {} ({:.3} s): {at:.6} m, {speed:.6} m/s, best {:.4}, {state:?}",
                bench.tick,
                f64::from(bench.tick - self.start) * TICK,
                bench.payload_value(BEST)
            );
        }
        self.speed = speed;
        self.distance = at;
        self.last = state;
    }
}
