//! Whole Escort and Hybrid matches on their mode graph `0F4A` and the
//! payload's `1225`, exact on the virtual clock ([`Played`]: a hosted match
//! with real bodies, whose attacker takes the point and rides the payload),
//! and the payload's own timings without a room ([`Bench`]: bodies that
//! only stand). Every time follows from the map's and the graphs' values.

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
    messages::{Backlog, HeldReach, Recipients, deliver, deliver_held, deliver_updates},
    mode_script::{ModeRunner, held},
    scene::body_filter,
    scene_assets::{PreparedScene, SceneAssets},
};

use super::*;

const GIBRALTAR: u64 = 0x0800_0000_0000_0184;
const KINGS_ROW: u64 = 0x0800_0000_0000_00d4;
/// The server's tick, in seconds.
const TICK: f64 = 0.016;
/// The attackers' team in the first round (`0F4A` rid92).
const ATTACKERS: u8 = 1;
const DEFENDERS: u8 = 0;

/// The payload's variables: its distance along the track (#479e), the best
/// share of the track (#7926e).
const DISTANCE: u32 = 479;
const BEST: u32 = 7926;

/// A player of the bench: a body with no script, standing where the test
/// puts it.
pub(super) struct Actor {
    pub team: u8,
    pub feet: [f64; 3],
    /// His health of 200.
    pub health: f64,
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
        let mut updates = self.scene.take_placed_message_updates();
        updates.extend(self.mode.take_message_updates());
        self.health.extend(
            self.scene
                .take_placed_health_changes()
                .into_iter()
                .map(|change| (tick, change)),
        );
        if let Some(variables) = self.mode.entity_variables() {
            self.scene.set_placed_mode_variables(variables);
        }
        let holding = held(Some(&self.mode));
        let (mut bots, placed) = self.scene.message_recipients(tick);
        let mut recipients: Vec<&mut dyn Recipients> = vec![&mut bots, placed, &mut self.mode];
        deliver_held(&holding, &mut self.reach, &mut recipients);
        deliver(&mut self.backlog, messages, ends, &mut recipients);
        deliver_updates(&mut self.backlog, updates, &mut recipients);
        let payload = self.payload();
        assert!(
            payload.complete(),
            "tick {tick}: the payload has gaps: {:?}, {:#?}",
            payload.fault(),
            payload
                .snapshot()
                .map(|snapshot| (&snapshot.diagnostics, &snapshot.assumptions))
        );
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
    fn reach_round(&mut self) {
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

pub(super) fn candidate(slot: usize, actor: &Actor) -> TargetCandidate {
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

/// The payload's own timings on Watchpoint: Gibraltar, tick by tick, with
/// bodies that only stand (nothing here needs their scripts). `1225` gives
/// each: a lone attacker pushes at 1.5 m/s (rid4) times the map's factor
/// 1.1 (#7779) and the match's draw (0.9 + 0.2 x, #9083 and
/// `STU_B182C5C9`); without him it waits 10 s (#2312, st8), then rolls back
/// at 0.3 m/s (st6); a defender stops it, and for 1 s after he left
/// (#3032, st37); the attackers near it heal 10 a second (st9). Out of
/// time, the attacker on it holds overtime, and once he leaves, `0F4A`'s
/// fuse gives the defenders the match 5 s later. A search finds or loses a
/// body up to [`SEARCH`] ticks after he came or left.
#[test]
#[ignore = "slow: two minutes of an Escort round on the virtual clock; requires the derived 104319 data and the install"]
fn slow_a_payload_waits_rolls_back_heals_and_is_contested() {
    const SEARCH: u32 = 5;
    let mut bench = Bench::start(GIBRALTAR, ESCORT, &[ATTACKERS, DEFENDERS]);
    bench.reach_round();
    assert_eq!(bench.distance(), 0.0, "nobody pushed yet");
    let speed = push_speed(1.1, bench.scene.mode_random());
    // Each tick's end and the payload's step in it.
    let run = |bench: &mut Bench, seconds: f64, attacker: bool, defender: bool| {
        let ticks = (seconds / TICK).round() as u32;
        (0..ticks)
            .map(|_| {
                for (slot, on) in [(0, attacker), (1, defender)] {
                    if on {
                        bench.beside_payload(slot);
                    } else {
                        bench.away(slot);
                    }
                }
                let before = bench.distance();
                bench.step();
                (bench.tick, bench.distance() - before)
            })
            .collect::<Vec<_>>()
    };
    let is = |step: f64, speed: f64| (step - speed * TICK).abs() < 1e-7;
    let first = |steps: &[(u32, f64)], speed: f64| {
        let index = steps.iter().position(|&(_, step)| is(step, speed));
        index.unwrap_or_else(|| panic!("never at {speed} m/s: {steps:?}"))
    };
    let settled = |steps: &[(u32, f64)], speed: f64, what: &str| {
        for &(tick, step) in steps {
            assert!(is(step, speed), "{what}, tick {tick}: {} m/s", step / TICK);
        }
    };
    let search = SEARCH as usize;

    let steps = run(&mut bench, 20.0, true, false);
    let began = first(&steps, speed);
    assert!(began <= search, "pushed after {began} ticks");
    settled(&steps[began..], speed, "pushed");

    let steps = run(&mut bench, 20.0, false, false);
    let stopped = first(&steps, 0.0);
    assert!(stopped <= search, "stopped after {stopped} ticks");
    let back = first(&steps, -0.3);
    assert_eq!(back - stopped, 625, "10 s in ticks");
    settled(&steps[stopped..back], 0.0, "waiting");
    settled(&steps[back..], -0.3, "rolling back");
    let best = bench.payload_value(BEST);

    let steps = run(&mut bench, 5.0, true, false);
    let began = first(&steps, speed);
    assert!(began <= search, "pushed again after {began} ticks");
    settled(&steps[began..], speed, "pushed again");
    assert!(bench.payload_value(BEST) > best);

    let steps = run(&mut bench, 5.0, true, true);
    let stopped = first(&steps, 0.0);
    assert!(stopped <= search, "contested after {stopped} ticks");
    settled(&steps[stopped..], 0.0, "contested");

    bench.health.clear();
    let steps = run(&mut bench, 5.0, true, false);
    let began = first(&steps, speed);
    // 1 s is 62.5 ticks.
    assert!(
        (63..=63 + search).contains(&began),
        "released after {began} ticks"
    );
    settled(&steps[began..], speed, "released");
    let mut healed = BTreeMap::new();
    for (tick, change) in &bench.health {
        assert!(change.heal);
        assert_eq!(change.target, controller(0) + 1, "the attacker alone");
        *healed.entry(*tick).or_insert(0.0) += change.amount;
    }
    assert!(healed.len() + search >= steps.len(), "{}", healed.len());
    for (tick, amount) in healed {
        assert!((amount - 10.0 * TICK).abs() < 1e-7, "tick {tick}: {amount}");
    }

    bench.set_match_time(2.0);
    let set = bench.tick;
    run(&mut bench, 10.0, true, false);
    assert!(bench.state().overtime && bench.state().phase == Phase::Round);
    assert_eq!(bench.state().clock, 0.0);
    assert!(bench.tick > set + 125);
    let best = bench.payload_value(BEST);
    let left = bench.tick;
    let fuse = bench.until("the fuse", 10.0, |bench| {
        bench.away(0);
        bench.state().phase != Phase::Round
    });
    assert!(
        (5.0..5.0 + f64::from(SEARCH) * TICK).contains(&fuse),
        "{fuse} s from tick {left}"
    );
    let state = bench.state();
    assert_eq!((state.objective, state.winner), (0, Some(DEFENDERS)));
    assert!((bench.payload_value(BEST) - best).abs() < 1e-3);
}

/// TEMPORARY: the gap at tick 3675 of the old bench run, past checkpoint 1.
#[test]
#[ignore = "temporary"]
fn slow_an_escort_match_temporary_gap() {
    let mut bench = Bench::start(GIBRALTAR, ESCORT, &[ATTACKERS, DEFENDERS]);
    bench.reach_round();
    let took = bench.until("past checkpoint 1", 120.0, |bench| {
        bench.beside_payload(0);
        bench.distance() > 92.0
    });
    println!("past checkpoint 1 in {took} s, tick {}", bench.tick);
}

/// A lone attacker's push along a map's track whose factor is `factor`, in
/// a match that drew `random` (`1225` rid4: `#7779 · min(2, 1.5 + 0.25
/// (attackers - 1)) · ((1 - 0.1) + 2 · 0.1 · draw) · #9671`).
fn push_speed(factor: f64, random: f32) -> f64 {
    factor * 1.5 * (0.9 + 0.2 * f64::from(random))
}

/// A hosted match of two players, the defender idle in his spawn room and
/// the attacker, who goes to the next of the match's places each time he
/// presses Interact (Workshop rules teleport him), with a sample of the
/// payload and the match each tick.
struct Played {
    server: Lockstep,
    schemas: Arc<Schemas>,
    /// The defender (team 0), then the attacker (team 1).
    watchers: Vec<Watcher>,
    next: Vec<u32>,
    payload: u32,
    track: Arc<lucy_script::track::Track>,
    /// The draw of the match's payload speed.
    random: f32,
    samples: Vec<Sample>,
}

/// The payload and the match at a time (seconds).
struct Sample {
    time: f64,
    payload: PayloadSample,
    state: MatchState,
    /// The attacker's living feet.
    feet: Option<[f64; 3]>,
}

const INTERACT_BUTTON: u32 = 0x4;

impl Played {
    /// The match on `map`, up to both players' bodies in its round (the
    /// rules cut assembly and setup to a second each). `places` gives the
    /// attacker's places from the payload's track.
    fn start(
        map: u64,
        mode: u64,
        places: impl Fn(&GameMap, &lucy_script::track::Track) -> Vec<[f64; 3]>,
    ) -> Self {
        let runtime = lucy_testkit::runtime_dir();
        let data = runtime.join("data");
        let assets = Arc::new(
            SceneAssets::load(&runtime)
                .unwrap()
                .with_seed(SCENE_SEED)
                .with_collision_build(collision_build(lucy_testkit::game_dir())),
        );
        let map = MapCatalog::load(&data)
            .unwrap()
            .game_map(map, mode, "", false, &[1, 1])
            .unwrap();
        let scene = assets.prepare(map.clone()).unwrap();
        let (payload, track) = {
            let payload = map.objectives_of(ObjectiveKind::Payload).next().unwrap();
            let entity = 0x8000_0000 | payload.placeable;
            let tracks = lucy_sim::map_areas::tracks(&map, scene.server_placeables());
            (entity, Arc::clone(&tracks[&entity]))
        };
        let random = scene.mode_random();
        drop(scene);

        let mut rules = MATCH_TIME.to_owned();
        for (index, [x, y, z]) in places(&map, &track).into_iter().enumerate() {
            rules.push_str(&format!(
                r#"
rule("Place {index}")
{{
	event
	{{
		Ongoing - Each Player;
		Team 2;
		All;
	}}
	conditions
	{{
		Global Variable(A) == {};
	}}
	actions
	{{
		Teleport(Event Player, Vector({x:.3}, {y:.3}, {z:.3}));
	}}
}}
"#,
                index + 1
            ));
        }
        let catalog = Arc::new(lucy_workshop::Catalog::load(&data).unwrap());
        let logic = Arc::new(lucy_workshop::parse(&rules, &catalog).unwrap().logic);

        let schemas = Arc::new(Schemas::game(&runtime).unwrap());
        let server = Lockstep::new(Arc::clone(&schemas)).unwrap();
        let prepare = {
            let (assets, map) = (Arc::clone(&assets), map.clone());
            Box::new(move || assets.prepare(map))
        };
        let players = ["defender#1111", "attacker#2222"]
            .iter()
            .enumerate()
            .map(|(team, tag)| WorldPlayer {
                player: MatchPlayer {
                    name: (*tag).into(),
                    team: team as u8,
                    tournament: false,
                    ranked: false,
                },
                card: PlayerCard {
                    account: [7 + team as u64, 0x0100_0000_0000_0000],
                    battle_tag: (*tag).into(),
                    record: Fields::from([(0x40, Value::String((*tag).into()))]),
                    ..PlayerCard::default()
                },
                hero: 0,
            })
            .collect();
        let tickets = server
            .open_world(MATCH, map, players, None, prepare)
            .unwrap();
        assert!(server.attach_workshop(MATCH, logic, catalog).unwrap());
        server.await_scenes();
        let mut watchers: Vec<Watcher> = tickets
            .iter()
            .enumerate()
            .map(|(slot, ticket)| {
                let mut client = Client::new(&server, ticket);
                client.handshake();
                Watcher {
                    client,
                    owner: player_entity(slot),
                    tick: 0,
                    sequences: HashSet::new(),
                    datagrams: Vec::new(),
                    ticks: Vec::new(),
                    alive: BTreeMap::new(),
                }
            })
            .collect();
        let mut both: Vec<&mut Watcher> = watchers.iter_mut().collect();
        pump_until(&mut both, &schemas, "the instance", |watchers| {
            watchers.iter().all(|watcher| received(watcher, 20300))
        });
        for watcher in &mut both {
            let loaded = encode(&schemas, 21602, &Fields::new()).unwrap();
            let mut payload = BitWriter::new();
            write_channel(&mut payload, &[(0, loaded)], &[]).unwrap();
            watcher.client.send(ACK, payload.into_bytes());
        }
        pump_until(&mut both, &schemas, "the world", |watchers| {
            watchers.iter().all(|watcher| {
                watcher.created(GAME_MODE_ENTITY).is_some()
                    && watcher
                        .find(0, |record| {
                            record.entity == watcher.owner && record.script.is_some()
                        })
                        .is_some()
            })
        });
        for watcher in &mut both {
            let owner = watcher.owner;
            send_player_message(
                &mut watcher.client,
                &schemas,
                owner,
                1,
                lucy_content::parameters::PICK_HERO,
                SOLDIER.to_le_bytes().to_vec(),
            );
        }
        let next = watchers.iter().map(|watcher| watcher.tick + 1).collect();
        let mut played = Self {
            server,
            schemas,
            watchers,
            next,
            payload,
            track,
            random,
            samples: Vec::new(),
        };
        played.until("the round and the bodies", 20.0, |played| {
            played
                .last()
                .is_some_and(|sample| sample.state.phase == Phase::Round && sample.feet.is_some())
        });
        played
    }

    fn last(&self) -> Option<&Sample> {
        self.samples.last()
    }

    /// Both players' commands of the next frames, the attacker holding
    /// `buttons`, what they receive, and a sample.
    fn step(&mut self, buttons: u32) {
        for (slot, watcher) in self.watchers.iter_mut().enumerate() {
            let buttons = if slot == 1 { buttons } else { 0 };
            send_input(watcher, &mut self.next[slot], 0, 0, buttons, false);
            watcher.pump(&self.schemas);
        }
        let Some(payload) = self.server.payload(MATCH).unwrap() else {
            return;
        };
        let Some(state) = payload.state else {
            return;
        };
        assert!(
            payload.complete,
            "at {} m, {state:?}: the payload has gaps and sends no frames: {:?}",
            payload.distance, payload.gaps
        );
        let feet = self.server.bodies(MATCH).unwrap()[1].position;
        self.samples.push(Sample {
            time: self.server.now().as_secs_f64(),
            payload,
            state,
            feet,
        });
    }

    fn until(&mut self, what: &str, seconds: f64, done: impl Fn(&Self) -> bool) {
        let deadline = self.server.now() + Duration::from_secs_f64(seconds);
        while !done(self) {
            assert!(
                self.server.now() < deadline,
                "waiting for {what}: {:?}",
                self.last()
                    .map(|sample| (sample.payload.distance, sample.state, sample.feet))
            );
            self.step(0);
        }
    }

    /// The attacker goes to his next place.
    fn press(&mut self) {
        for _ in 0..6 {
            self.step(INTERACT_BUTTON);
        }
        for _ in 0..6 {
            self.step(0);
        }
    }

    /// Plays on until the match's end goes home, and checks its result: the
    /// attacker won by the delivery.
    fn finish(&mut self, seconds: f64) {
        self.until("the way home", seconds, |played| {
            played
                .watchers
                .iter()
                .all(|watcher| received(watcher, 20304))
        });
        let results = self.server.take_results().unwrap();
        assert_eq!(results.len(), 1);
        let outcomes: Vec<_> = results[0]
            .players
            .iter()
            .map(|player| (player.name.as_str(), player.outcome, player.finished))
            .collect();
        assert_eq!(
            outcomes,
            [
                ("defender#1111", Outcome::Loss, true),
                ("attacker#2222", Outcome::Win, true),
            ]
        );
        let end = self
            .samples
            .iter()
            .find(|sample| sample.state.phase == Phase::MatchEnd)
            .expect("the match's end");
        assert_eq!(end.state.winner, Some(ATTACKERS));
        assert!((end.payload.best - 1.0).abs() < 1e-9, "{:?}", end.payload);
        assert!((end.payload.distance - self.track.length()).abs() < 1e-3);
        assert!(!end.state.overtime);
    }

    /// The times at which the payload first stood at or past `distance`.
    fn reached(&self, distance: f64) -> &Sample {
        self.samples
            .iter()
            .find(|sample| sample.payload.distance >= distance - 1e-6)
            .unwrap_or_else(|| panic!("the payload never came to {distance} m"))
    }

    /// Where and how long the payload stood still for more than a quarter
    /// of a second between two distances: (distance, seconds).
    fn stops(&self, from: f64, to: f64) -> Vec<(f64, f64)> {
        let mut stops: Vec<(f64, f64, f64)> = Vec::new();
        for sample in &self.samples {
            let at = sample.payload.distance;
            if at < from || at > to {
                continue;
            }
            match stops.last_mut() {
                Some((distance, _, until)) if *distance == at => *until = sample.time,
                _ => stops.push((at, sample.time, sample.time)),
            }
        }
        stops
            .into_iter()
            .map(|(distance, since, until)| (distance, until - since))
            .filter(|&(_, seconds)| seconds > 0.25)
            .collect()
    }

    /// The payload's steps from `from` to `to` metres never go backwards or
    /// faster than `speed`, and it covers them at `speed` but for `stops`
    /// seconds.
    fn moved_at(&self, speed: f64, from: f64, to: f64, stops: f64) {
        for pair in self.samples.windows(2) {
            let (before, after) = (pair[0].payload.distance, pair[1].payload.distance);
            if before < from || after > to {
                continue;
            }
            let seconds = pair[1].time - pair[0].time;
            assert!(
                (-1e-9..=speed * seconds + 1e-6).contains(&(after - before)),
                "{} m in {seconds} s at {before} m",
                after - before
            );
        }
        let (start, end) = (self.reached(from + 0.1), self.reached(to));
        let took = end.time - start.time;
        let expected = (end.payload.distance - start.payload.distance) / speed + stops;
        assert!(
            (took - expected).abs() < 0.2,
            "{from} to {to} m took {took} s, not {expected}"
        );
    }

    /// The objective of order `order` fell as the payload came to
    /// `distance`, and added `seconds` to the clock.
    fn checkpoint(&self, order: u32, distance: f64, seconds: f64) {
        let index = self
            .samples
            .iter()
            .position(|sample| sample.state.objective > order)
            .unwrap_or_else(|| panic!("objective {order} never fell"));
        let (before, after) = (&self.samples[index - 1], &self.samples[index]);
        assert!(
            (after.payload.distance - distance).abs() < 0.1,
            "objective {order} fell at {} m",
            after.payload.distance
        );
        let added = after.state.clock - before.state.clock;
        assert!((added - seconds).abs() < 0.1, "{added} s added");
    }

    /// The attacker rode the payload from `from` to `to` metres: his feet
    /// stayed on its deck.
    fn rode(&self, from: f64, to: f64) {
        for sample in &self.samples {
            let at = sample.payload.distance;
            if at < from || at > to || sample.state.phase != Phase::Round {
                continue;
            }
            let feet = sample.feet.expect("a living attacker");
            let [x, y, z] = std::array::from_fn(|axis| feet[axis] - sample.payload.position[axis]);
            assert!(
                x.hypot(z) < 4.0 && (0.0..5.0).contains(&y),
                "at {at} m he stood {:?} from the payload",
                [x, y, z]
            );
        }
    }

    /// The payload's records in the attacker's datagrams while it moved
    /// from `from` to `to` metres: the longest time without a movement
    /// record and without a frame of its script, in server ticks.
    fn longest_gaps(&self, from: f64, to: f64) -> [u32; 2] {
        let watcher = &self.watchers[1];
        let (start, end) = (self.reached(from).time, self.reached(to).time);
        let tick = |time: f64| tick_at(Duration::from_secs_f64(time));
        let (first, last) = (tick(start), tick(end));
        let mut gaps = [0; 2];
        let mut seen = [first; 2];
        for (index, &tick) in watcher.ticks.iter().enumerate() {
            if !(first..=last).contains(&tick) {
                continue;
            }
            for record in &watcher.datagrams[index].1 {
                if record.entity != self.payload {
                    continue;
                }
                for (kind, here) in [(0, record.movement), (1, record.script.is_some())] {
                    if here {
                        gaps[kind] = gaps[kind].max(tick.saturating_sub(seen[kind]));
                        seen[kind] = tick;
                    }
                }
            }
        }
        for kind in 0..2 {
            gaps[kind] = gaps[kind].max(last.saturating_sub(seen[kind]));
        }
        // TEMPORARY
        for (index, &tick) in watcher.ticks.iter().enumerate() {
            let records = &watcher.datagrams[index].1;
            if (first..=last).contains(&tick)
                && !records
                    .iter()
                    .any(|record| record.entity == self.payload && record.movement)
            {
                let at = self
                    .samples
                    .iter()
                    .find(|sample| tick_at(Duration::from_secs_f64(sample.time)) >= tick)
                    .map_or(0.0, |sample| sample.payload.distance);
                println!(
                    "no movement at tick {tick}, {at} m: {:?}, messages {:?}",
                    records
                        .iter()
                        .map(|record| format!(
                            "{:08X}{}{}{}",
                            record.entity,
                            if record.is_create() { " create" } else { "" },
                            if record.script.is_some() {
                                " script"
                            } else {
                                ""
                            },
                            if record.movement { " movement" } else { "" }
                        ))
                        .collect::<Vec<_>>(),
                    watcher.datagrams[index]
                        .0
                        .iter()
                        .map(|message| message.id)
                        .collect::<Vec<_>>()
                );
            }
        }
        gaps
    }
}

fn received(watcher: &Watcher, id: u32) -> bool {
    watcher
        .datagrams
        .iter()
        .any(|(messages, _)| messages.iter().any(|message| message.id == id))
}

/// The rules of [`Played`]: assembly and setup last a second each, and each
/// press of the attacker's Interact is his next place.
const MATCH_TIME: &str = r#"
rule("Match time")
{
	event
	{
		Ongoing - Global;
	}
	actions
	{
		Wait(0.250, Ignore Condition);
		Set Match Time(1);
		Wait(1.100, Ignore Condition);
		Set Match Time(1);
	}
}

rule("The next place")
{
	event
	{
		Ongoing - Each Player;
		Team 2;
		All;
	}
	conditions
	{
		Is Button Held(Event Player, Interact) == True;
	}
	actions
	{
		Modify Global Variable(A, Add, 1);
	}
}
"#;

/// Above the payload's deck where its track has it at `distance`.
fn above(track: &lucy_script::track::Track, distance: f64) -> [f64; 3] {
    let [x, y, z] = track.position(distance);
    [x, y + 4.0, z]
}

/// A Quick Play Escort round on Watchpoint: Gibraltar: the attacker stands
/// on the payload and rides it to its goal. It pushes at the lone
/// attacker's speed ([`push_speed`], the map's factor 1.1), stops at the
/// two checkpoints for their waypoints' 7.5 s (`121E` #955) and nowhere
/// else, each checkpoint adds its objective's time (3:00, 2:00) as the
/// payload comes to it, and the delivery wins the attackers the match.
/// His game gets the payload's movement and frames all the way.
#[test]
#[ignore = "slow: a whole Escort match on the virtual clock with two bodies; requires an Overwatch 1.74 install (LUCY_GAME_DIR)"]
fn slow_an_escort_match_runs_to_the_delivery_on_its_graphs() {
    let mut played = Played::start(GIBRALTAR, ESCORT, |_, track| vec![above(track, 0.0)]);
    assert_eq!(played.last().unwrap().payload.distance, 0.0);
    played.press();
    played.finish(400.0);

    let goal = played.track.length();
    let checkpoint = |order| played.track.checkpoint(order).unwrap().distance;
    let (first, second) = (checkpoint(0), checkpoint(1));
    assert!((first - 86.08).abs() < 0.01 && (second - 168.37).abs() < 0.01);
    let speed = push_speed(1.1, played.random);
    played.moved_at(speed, 0.0, goal, 15.0);
    let stops = played.stops(1.0, goal - 0.1);
    println!("stops {stops:?}, gaps {:?}", played.longest_gaps(1.0, goal));
    assert_eq!(stops.len(), 2, "{stops:?}");
    for ((at, seconds), distance) in stops.into_iter().zip([first, second]) {
        assert!((at - distance).abs() < 0.1, "stopped at {at} m");
        assert!((seconds - 7.5).abs() < 0.1, "for {seconds} s");
    }
    played.checkpoint(0, first, 180.0);
    played.checkpoint(1, second, 120.0);
    played.rode(1.0, goal);
    // Over the first checkpoint: a movement record every tick, a frame of
    // its script whenever it changes (its distance does while it moves).
    let [movement, _] = played.longest_gaps(first - 5.0, first + 5.0);
    assert!(movement <= 2, "{movement} ticks without a movement record");
    let [_, before] = played.longest_gaps(first - 5.0, first - 0.1);
    let [_, after] = played.longest_gaps(first + 0.5, first + 5.0);
    assert!(
        before.max(after) <= 30,
        "{before}, {after} ticks without a frame"
    );
}

/// A Quick Play Hybrid round on King's Row: the attacker takes point A
/// alone in its 32 s (`0E8E` #12395 at the lone attacker's rate 1), which
/// adds 3:00; the payload unlocks for 4 + 5 s (`1225` #2102, #2118), goes
/// by itself at 2 m/s (st13) to the barrier at 8.1 m and waits there; the
/// attacker rides it from there at the lone attacker's speed, over the
/// checkpoint at 114.7 m (6 s, 2:00 more) to its goal, and wins.
#[test]
#[ignore = "slow: a whole Hybrid match on the virtual clock with two bodies; requires an Overwatch 1.74 install (LUCY_GAME_DIR)"]
fn slow_a_hybrid_match_runs_to_the_delivery_on_its_graphs() {
    const BARRIER: f64 = 8.1;
    const AWAY: f64 = 60.0;
    let mut played = Played::start(KINGS_ROW, HYBRID, |map, track| {
        let point = map.objectives_of(ObjectiveKind::Point).next().unwrap();
        let [x, y, z] = point.position;
        // Off the payload's 7 m while it drives itself, then onto it.
        vec![[x, y + 0.3, z], above(track, AWAY), above(track, BARRIER)]
    });
    played.press();
    let on_point = played.server.now().as_secs_f64();
    played.until("point A", 60.0, |played| {
        played.last().unwrap().state.objective == 1
    });
    let captured = played.server.now().as_secs_f64();
    println!("captured {} s after the press", captured - on_point);
    assert!(
        (captured - on_point - 32.0).abs() < 0.5,
        "captured in {} s",
        captured - on_point
    );
    played.checkpoint(0, 0.0, 180.0);
    played.press();
    played.until("the barrier", 30.0, |played| {
        let samples = &played.samples;
        let at = samples.last().unwrap().payload.distance;
        at > 1.0 && samples[samples.len() - 30].payload.distance == at
    });
    let waited = played.reached(0.01).time - captured;
    assert!((waited - 9.0).abs() < 0.2, "unlocked in {waited} s");
    let barrier = played.last().unwrap().payload.distance;
    assert!((barrier - BARRIER).abs() < 0.1, "waits at {barrier} m");
    played.moved_at(2.0, 0.0, barrier, 0.0);
    played.press();
    played.finish(400.0);

    let goal = played.track.length();
    let checkpoint = played.track.checkpoint(1).unwrap().distance;
    assert!((checkpoint - 114.7).abs() < 0.1, "{checkpoint}");
    let speed = push_speed(1.0, played.random);
    played.moved_at(speed, barrier + 0.1, goal, 6.0);
    let stops = played.stops(barrier + 0.1, goal - 0.1);
    println!("stops {stops:?}, gaps {:?}", played.longest_gaps(9.0, goal));
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert!((stops[0].0 - checkpoint).abs() < 0.1, "{stops:?}");
    assert!((stops[0].1 - 6.0).abs() < 0.1, "{stops:?}");
    played.checkpoint(1, checkpoint, 120.0);
    played.rode(barrier + 1.0, goal);
}
