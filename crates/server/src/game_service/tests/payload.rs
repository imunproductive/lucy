//! Escort and Hybrid on their mode graph `0F4A` and the payload's `1225`:
//! on every map a queue card plays them on, and a whole Practice vs AI
//! Escort match on Gibraltar.

use std::collections::BTreeSet;

use super::*;
use lucy_content::{
    heroes::SOLDIER,
    maps::{MapCatalog, ObjectiveKind},
    parameters::PICK_HERO,
};
use lucy_lobby::matchmaker::{load_rules, map_choices};
use lucy_script::{
    vm::{GameMessage, Unknowns},
    wire::{Value as ScriptValue, Variables},
};
use lucy_sim::{
    ai::Difficulty,
    match_flow::{ESCORT, HYBRID, Phase, SET_MATCH_TIME_MESSAGE},
    messages::{Backlog, HeldReach, Recipients, deliver, deliver_held},
    mode_script::{ModeRunner, held},
    scene_assets::SceneAssets,
};

const GIBRALTAR: u64 = 0x0800_0000_0000_0184;
/// `1225`'s push range (v2272, uids 3/5: 7 m) around the payload's origin
/// plus (0, 2, 0) (`m_D59188D5`).
const PUSH_RANGE: f64 = 7.0;

/// The clock parameter of Set Match Time (`017E`).
const SECONDS: u32 = 0x017e;
/// The payload's distance along its track (`01DF`).
const DISTANCE: u32 = 479;
/// An objective's order (`2934`), as its `0F4C` keeps it.
const OBJECTIVE_ORDER: u32 = 10548;

/// `0F4A` starts whole and drives the mode entity for Escort and Hybrid on
/// every map a queue card offers them on (its first ruleset), and the
/// payload's placed script runs whole from its start
/// ([`run_payload_maps`]).
#[test]
#[ignore = "requires the derived 104319 data"]
fn escort_and_hybrid_run_on_their_mode_graph_on_every_map_a_queue_offers() {
    run_payload_maps(Survey::Maps);
}

/// The same on every map and ruleset a queue card offers Escort and Hybrid
/// with (Quick Play, Competitive, Practice vs AI and the others in
/// `game_queues_174.json`).
#[test]
#[ignore = "slow: every Escort and Hybrid map and ruleset pair, ten minutes unoptimised; requires the derived 104319 data"]
fn slow_escort_and_hybrid_run_on_their_mode_graph_with_every_ruleset_a_queue_offers() {
    run_payload_maps(Survey::Rulesets);
}

/// On each Escort and Hybrid map (its first ruleset), the match goes on
/// into its round, Set Match Time (`08D8`, the Workshop's, which `0F4A`
/// rid187 takes) cutting assembly and setup to a second each, and the
/// payload still runs whole there: the mode graph's `0919` starts it on
/// its track, and an attacker beside it pushes it more than half a metre in the
/// round's first second in Escort, and not at all in Hybrid, whose point
/// still stands.
#[test]
#[ignore = "slow: about a second of each map's round with its placeables, minutes unoptimised; requires the derived 104319 data"]
fn slow_escort_and_hybrid_reach_their_round_on_their_mode_graph_on_every_map() {
    run_payload_maps(Survey::Rounds);
}

/// What [`run_payload_maps`] plays.
#[derive(Clone, Copy, PartialEq)]
enum Survey {
    /// Each map's start, on its first ruleset.
    Maps,
    /// Each map's start on every ruleset.
    Rulesets,
    /// Each map into its round, on its first ruleset.
    Rounds,
}

/// The room's start of a match, without players (`Room::begin_mode`,
/// `route_messages`): the placeables' first tick, the mode graph with
/// their reports and `0789`, then each tick the mode graph, the
/// placeables and the messages between them, for three ticks, or into a
/// second of the round ([`Survey`]).
fn run_payload_maps(survey: Survey) {
    const FIRST_TICK: u32 = 1;
    let rounds = survey == Survey::Rounds;
    let runtime = lucy_testkit::runtime_dir();
    let data = runtime.join("data");
    let catalog = MapCatalog::load(&data).unwrap();
    let queues = load_rules(&data.join("game_queues_174.json")).unwrap();
    let assets = SceneAssets::load(&runtime).unwrap().with_collision_build(
        crate::game_service::collision_build(lucy_testkit::game_dir()),
    );
    let set_match_time = GameMessage {
        sender: 0,
        target: GAME_MODE_ENTITY,
        message: SET_MATCH_TIME_MESSAGE,
        parameters: Variables::from([(SECONDS, ScriptValue::Float(1.0))]),
    };
    let mut seen = BTreeSet::new();
    let mut played = Vec::new();
    let mut gaps = Vec::new();
    let mut orders = Vec::new();
    for rules in queues.values() {
        for (map, _) in map_choices(&catalog, &rules.maps, &rules.rulesets) {
            let ruleset = if survey == Survey::Rulesets {
                map.ruleset
            } else {
                0
            };
            let key = (map.map_guid, ruleset);
            if ![ESCORT, HYBRID].contains(&map.mode_guid) || !seen.insert(key) {
                continue;
            }
            let mut scene = assets
                .prepare(map.clone())
                .unwrap_or_else(|error| panic!("{} {:X}: {error}", map.name, map.map_guid));
            let payload = 0x8000_0000
                | map
                    .objectives_of(ObjectiveKind::Payload)
                    .next()
                    .unwrap_or_else(|| panic!("{}: no payload", map.name))
                    .placeable;
            scene.advance_placed(FIRST_TICK, &[]);
            let mut mode = ModeRunner::start(&scene, FIRST_TICK, Vec::new());
            let mut phase = None;
            if mode.holds_rooms() {
                mode.start_match();
                let (mut backlog, mut reach) = (Backlog::default(), HeldReach::default());
                let mut in_round = 0;
                for tick in FIRST_TICK + 1..FIRST_TICK + 600 {
                    let now = mode.match_state().map(|state| state.phase);
                    if now != phase && matches!(now, Some(Phase::Assemble | Phase::Setup)) {
                        mode.receive_message(&set_match_time);
                    }
                    phase = now;
                    if phase == Some(Phase::Round) {
                        in_round += 1;
                    }
                    if (!rounds && tick > FIRST_TICK + 3) || in_round > 60 {
                        break;
                    }
                    mode.set_map_variables(&scene.placed_scripts().entity_variables().into());
                    let mut messages = mode.advance(tick, &Variables::new(), Vec::new());
                    let position = scene
                        .placed_scripts()
                        .world()
                        .and_then(|world| world.entity(payload))
                        .map(|payload| payload.position)
                        .expect("the payload");
                    let pusher = super::payload_match::Actor {
                        team: 1,
                        feet: [position[0] + 2.0, position[1] + 0.5, position[2]],
                        health: 200.0,
                    };
                    scene.set_placed_target_candidates(&[super::payload_match::candidate(
                        0, &pusher,
                    )]);
                    scene.advance_placed(tick, &[]);
                    let (placed, mut ends) = scene.take_placed_messages();
                    messages.extend(placed);
                    ends.extend(mode.take_message_ends());
                    if let Some(variables) = mode.entity_variables() {
                        scene.set_placed_mode_variables(variables);
                    }
                    let holding = held(Some(&mode));
                    let (mut bots, placed) = scene.message_recipients(tick);
                    let mut recipients: Vec<&mut dyn Recipients> =
                        vec![&mut bots, placed, &mut mode];
                    deliver_held(&holding, &mut reach, &mut recipients);
                    deliver(&mut backlog, messages, ends, &mut recipients);
                }
            }
            let world = scene.placed_scripts().world().expect("the placeables ran");
            let running = world
                .entity(payload)
                .is_some_and(|payload| payload.complete());
            // An attacker beside it pushes an Escort's payload from the
            // round's start; a Hybrid's waits until its point falls.
            let distance = world
                .entity(payload)
                .and_then(|payload| payload.entity_variables().get(&DISTANCE).cloned())
                .map_or(0.0, |distance| lucy_script::expr::to_float(&distance));
            if rounds {
                let pushed = map.mode_guid == ESCORT;
                assert_eq!(distance > 0.5, pushed, "{}: {distance} m", map.name);
                assert!(pushed || distance == 0.0, "{}: {distance} m", map.name);
            }
            // Each checkpoint knows its objective order (#10548e, which its
            // `0F4C` takes from its binding, or the schema's 0 on a first
            // checkpoint bound with none), which its `121E` reports (`007C`)
            // as the payload reaches it.
            for checkpoint in map.objectives_of(ObjectiveKind::Checkpoint) {
                let order = world
                    .entity(0x8000_0000 | checkpoint.placeable)
                    .and_then(|entity| entity.entity_variables().get(&OBJECTIVE_ORDER).cloned());
                if order != Some(ScriptValue::Integer(i64::from(checkpoint.order))) {
                    orders.push((map.name.clone(), checkpoint.placeable, order));
                }
            }
            played.push((map.name.clone(), map.mode_guid, map.ruleset));
            if !mode.holds_rooms() || (rounds && phase != Some(Phase::Round)) || !running {
                gaps.push((
                    map.name,
                    map.ruleset,
                    phase,
                    // The payload's fault, or its diagnostics.
                    world.entity(payload).map(|payload| {
                        let diagnostics = payload.snapshot().map(|snapshot| {
                            snapshot
                                .diagnostics
                                .iter()
                                .map(|diagnostic| format!("{diagnostic:?}"))
                                .collect::<Vec<_>>()
                        });
                        (payload.fault().map(str::to_owned), diagnostics)
                    }),
                    mode.gaps().cloned(),
                    world.gaps(),
                ));
            }
        }
    }
    assert!(gaps.is_empty(), "{gaps:#?}");
    assert!(
        orders.is_empty(),
        "checkpoints without their order: {orders:?}"
    );
    let names: BTreeSet<&str> = played.iter().map(|(name, ..)| name.as_str()).collect();
    assert_eq!(
        names,
        BTreeSet::from([
            "Blizzard World",
            "Dorado",
            "Eichenwalde",
            "Havana",
            "Hollywood",
            "Junkertown",
            "King's Row",
            "Numbani",
            "Rialto",
            "Route 66",
            "Watchpoint: Gibraltar",
        ]),
        "{played:?}"
    );
}

/// Practice vs AI, Easy, Escort on Watchpoint: Gibraltar, on the mode
/// graph `0F4A` and the payload's `1225` in their own time: one player on
/// the blue team and eleven AI heroes, the same match each run (the AI's
/// and the scene's fixed seeds). The payload's script runs whole all match
/// (it sends frames). The AI attackers walk to the payload and push it: it
/// moves along its track while an attacker stands in its range, it reaches
/// its checkpoints (the mode graph's objective counts on), and the mode
/// graph ends the match by its rules (the attackers win with the payload
/// delivered, else the defenders once the clock ran out): the result has
/// the player only, and his game goes home. His game gets the payload's
/// frames and movement records.
#[test]
#[ignore = "slow: simulates a whole Escort match on the mode graph's clocks with twelve bodies, several minutes optimised; requires an Overwatch 1.74 install (LUCY_GAME_DIR)"]
fn slow_a_practice_vs_ai_escort_match_pushes_the_payload_to_the_end() {
    const SCALE: f64 = 0.25;

    let runtime = lucy_testkit::runtime_dir();
    let mut assets = SceneAssets::load(&runtime)
        .unwrap()
        .with_seed(SCENE_SEED)
        .with_collision_build(collision_build(lucy_testkit::game_dir()));
    // The roster heroes' graphs still have gaps: the bodies run them as a
    // release build does (`slow_a_practice_vs_ai_match_plays_its_ai_heroes_to_the_end`).
    assets.set_player_unknowns(Unknowns::Tolerate);
    let assets = Arc::new(assets);
    let catalog = MapCatalog::load(runtime.join("data")).unwrap();
    let map = catalog
        .game_map(GIBRALTAR, ESCORT, "Escort", false, &[6, 6])
        .expect("Watchpoint: Gibraltar in Escort");
    let payload_entity = 0x8000_0000
        | map
            .objectives_of(ObjectiveKind::Payload)
            .next()
            .expect("the payload")
            .placeable;

    let schemas = Arc::new(Schemas::game(&runtime).unwrap());
    let mut server = Lockstep::new(Arc::clone(&schemas)).unwrap();
    server
        .set_match_timers(lucy_sim::match_flow::Timers { scale: SCALE })
        .unwrap();
    let player = WorldPlayer {
        player: MatchPlayer {
            name: "player#1111".into(),
            team: 0,
            tournament: false,
            ranked: false,
        },
        card: PlayerCard {
            account: [7, 0x0100_0000_0000_0000],
            battle_tag: "player#1111".into(),
            record: Fields::from([(0x40, Value::String("player#1111".into()))]),
            ..PlayerCard::default()
        },
        hero: 0,
    };
    let prepare = {
        let (assets, map) = (Arc::clone(&assets), map.clone());
        Box::new(move || assets.prepare(map))
    };
    let tickets = server
        .open_world(
            MATCH,
            map.clone(),
            vec![player],
            Some(Difficulty::Easy),
            prepare,
        )
        .unwrap();
    server.await_scenes();
    let mut watcher = Watcher {
        client: Client::new(&server, &tickets[0]),
        owner: player_entity(0),
        tick: 0,
        sequences: HashSet::new(),
        datagrams: Vec::new(),
        ticks: Vec::new(),
        alive: BTreeMap::new(),
    };
    watcher.client.handshake();
    pump_until(&mut [&mut watcher], &schemas, "the instance", |watchers| {
        watchers[0]
            .datagrams
            .iter()
            .any(|(messages, _)| messages.iter().any(|message| message.id == 20300))
    });
    let loaded = encode(&schemas, 21602, &Fields::new()).unwrap();
    let mut payload = BitWriter::new();
    write_channel(&mut payload, &[(0, loaded)], &[]).unwrap();
    watcher.client.send(ACK, payload.into_bytes());
    pump_until(
        &mut [&mut watcher],
        &schemas,
        "the player in the world",
        |watchers| {
            let watcher = &watchers[0];
            watcher.created(GAME_MODE_ENTITY).is_some()
                && watcher
                    .find(0, |record| {
                        record.entity == watcher.owner && record.script.is_some()
                    })
                    .is_some()
        },
    );
    let owner = watcher.owner;
    send_player_message(
        &mut watcher.client,
        &schemas,
        owner,
        1,
        PICK_HERO,
        SOLDIER.to_le_bytes().to_vec(),
    );

    // The match: the payload and the bodies every half second until the
    // player's game goes home.
    let deadline = server.now() + Duration::from_secs(1500);
    let mut samples = Vec::new();
    let mut next_sample = server.now();
    let mut home = false;
    while !home {
        watcher.pump(&schemas);
        home = watcher
            .datagrams
            .last()
            .is_some_and(|(messages, _)| messages.iter().any(|message| message.id == 20304));
        // A script with a gap sends no more frames: checked every tick.
        if let Some(payload) = server.payload(MATCH).unwrap() {
            assert!(
                payload.complete,
                "at {} m, {:?}: {:?}",
                payload.distance, payload.state, payload.gaps
            );
        }
        if server.now() >= next_sample {
            if let Some(payload) = server.payload(MATCH).unwrap() {
                samples.push((payload, server.bodies(MATCH).unwrap()));
            }
            next_sample += Duration::from_millis(500);
        }
        if server.now() >= deadline {
            let trace: Vec<_> = samples
                .iter()
                .step_by(60)
                .map(|(payload, _)| {
                    let state = payload
                        .state
                        .map(|state| (state.phase, state.objective, state.overtime));
                    (payload.distance, state)
                })
                .collect();
            // Who stands where in the last samples, from the payload.
            let last: Vec<_> = samples
                .iter()
                .rev()
                .step_by(60)
                .take(5)
                .map(|(payload, bodies)| {
                    let bodies: Vec<_> = bodies
                        .iter()
                        .map(|body| {
                            let from = body.position.map(|feet| {
                                [0, 1, 2].map(|axis| (feet[axis] - payload.position[axis]).round())
                            });
                            (body.team, &body.name, from, body.health)
                        })
                        .collect();
                    (payload.position, bodies)
                })
                .collect();
            panic!("waiting for the end of the match: {trace:?}\nlast: {last:#?}");
        }
    }
    assert!(!samples.is_empty());

    let states: Vec<_> = samples
        .iter()
        .filter_map(|(payload, _)| payload.state)
        .collect();
    // It moved forward along its track while an attacker stood in its
    // range.
    let pushed = samples.windows(2).any(|pair| {
        let [(before, bodies), (after, _)] = pair else {
            unreachable!()
        };
        let Some(attackers) = before.state.and_then(|state| state.attackers) else {
            return false;
        };
        let centre = [
            before.position[0],
            before.position[1] + 2.0,
            before.position[2],
        ];
        let near = bodies.iter().any(|body| {
            body.team == attackers
                && body.position.is_some_and(|feet| {
                    (0..3)
                        .map(|axis| (feet[axis] - centre[axis]).powi(2))
                        .sum::<f64>()
                        .sqrt()
                        <= PUSH_RANGE
                })
        });
        near && after.distance > before.distance
    });
    assert!(pushed, "the payload never moved with an attacker near");
    // It reached a checkpoint: the mode graph's objective counted on.
    let objectives: BTreeSet<u32> = states.iter().map(|state| state.objective).collect();
    let trace: Vec<_> = samples
        .iter()
        .step_by(20)
        .map(|(payload, _)| {
            let state = payload.state.map(|state| (state.phase, state.objective));
            (payload.distance, payload.best, state)
        })
        .collect();
    assert!(objectives.len() > 1, "{objectives:?} {trace:?}");
    // The match ended on the graph: the payload delivered wins it for the
    // attackers; else the round's clock ran out (overtime or not: it
    // starts only with an attacker on the payload) and the defenders win.
    let last = samples.last().map(|(payload, _)| payload).unwrap();
    let end = states
        .iter()
        .find(|state| state.phase == Phase::MatchEnd)
        .expect("the match's end");
    let attackers = end.attackers.expect("the attacking team");
    if last.best >= 1.0 {
        assert_eq!(end.winner, Some(attackers), "delivered");
    } else {
        // The last sample of the round came at most a sample's time (0.5
        // s) before the clock ran out.
        let round_left = states
            .iter()
            .rfind(|state| state.phase == Phase::Round)
            .map(|state| state.clock);
        assert!(
            round_left.is_some_and(|left| left <= 0.5),
            "the round's clock didn't run out ({round_left:?} s left), best {}",
            last.best
        );
        assert_eq!(end.winner, Some(1 - attackers), "best {}", last.best);
    }
    // His game got the payload's frames, and its movement records: where
    // its track put it (`WorldDelivery::movement`).
    assert!(
        watcher
            .find(0, |record| record.entity == payload_entity
                && record.script.is_some())
            .is_some(),
        "no frame of the payload"
    );
    assert!(
        watcher
            .find(0, |record| record.entity == payload_entity
                && record.movement)
            .is_some(),
        "no movement record of the payload"
    );

    let results = server.take_results().unwrap();
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(
        (result.id, result.map, result.mode),
        (MATCH, GIBRALTAR, ESCORT)
    );
    assert_eq!(result.players.len(), 1);
    assert!(result.players[0].finished);
    server.stop().unwrap();
}
