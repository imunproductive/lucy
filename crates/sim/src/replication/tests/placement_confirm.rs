//! Real placement input through the hero graphs and the spawned-actor service.
//! No selector messages, created entities, or actor graphs are synthesized here.

use super::*;
use crate::{
    combat::Combat,
    match_flow::ASSAULT,
    messages::{Backlog, Players, Recipients, deliver, deliver_updates},
};
use lucy_content::maps::MapCatalog;
use lucy_script::{
    expr::Value as ScriptValue,
    player::EntityChange,
    vm::{Snapshot, StateKind, Unknowns, placement::PlacementCast, player_roots},
    wire::Variables as ScriptVariables,
};
use lucy_wire::commands::{Command, FIRE};
use std::collections::BTreeSet;

const REAPER: u64 = 0x02e0_0000_0000_0002;
const SYMMETRA: u64 = 0x02e0_0000_0000_0016;
const MEI: u64 = 0x02e0_0000_0000_00dd;
const SIGMA: u64 = 0x02e0_0000_0000_023b;
const BAPTISTE: u64 = 0x02e0_0000_0000_0221;
const HANAMURA: u64 = 0x0800_0000_0000_0165;
const ABILITY_2: u32 = 0x10;
const ULTIMATE: u32 = 0x20;
/// The view, yaw and pitch, of a player who has no captured pose.
const VIEW: (i32, i32) = (0, 6000);

type ExpectedActor = (u64, u16, usize);

struct PlacementPlayer {
    scene: PreparedScene,
    world: WorldDelivery,
    combat: Combat,
    frame: u32,
    view: (i32, i32),
    card: PlayerCard,
    backlog: Backlog,
    created: Vec<(u32, u64)>,
    shots: usize,
}

impl PlacementPlayer {
    fn spawn(hero: u64) -> Self {
        Self::spawn_at(hero, None)
    }

    /// `pose`: the feet and view of a real client's cast, else open floor.
    fn spawn_at(hero: u64, pose: Option<([f64; 3], (i32, i32))>) -> Self {
        Self::spawn_on(GameMap::practice_range(), hero, pose)
    }

    /// Hanamura, where `tools/owprobe/scenarios/placement.workshop` puts the
    /// real client: its feet at (5.5, 0, -3.078), looking 18 degrees down
    /// along +z (`refs/evidence/SameBody/placement/sessions`).
    fn spawn_as_the_client_stood(hero: u64) -> Self {
        let map = MapCatalog::load(lucy_testkit::runtime_dir().join("data"))
            .unwrap()
            .game_map(HANAMURA, ASSAULT, "Assault", false, &[6, 6])
            .unwrap();
        Self::spawn_on(map, hero, Some(([5.5, 0.0, -3.078_125], (0, 3277))))
    }

    /// The point a graph's confirmed prompt wrote to its variable.
    fn placed_at(&self, graph: u32, variable: u32) -> [f64; 3] {
        let snapshot = self.snapshot();
        let instance = snapshot
            .instances
            .values()
            .find(|instance| instance.graph == graph)
            .unwrap();
        match instance.variables.get(&variable) {
            Some(&ScriptValue::Vector(point)) => point,
            other => panic!("no confirmed point: {other:?}"),
        }
    }

    fn spawn_on(map: GameMap, hero: u64, pose: Option<([f64; 3], (i32, i32))>) -> Self {
        let mut assets = SceneAssets::load(lucy_testkit::runtime_dir())
            .unwrap()
            .with_collision_build(crate::scene_assets::install_collision_build(
                lucy_testkit::game_dir(),
            ));
        assets.set_player_unknowns(Unknowns::Tolerate);
        let scene = assets.prepare(map).unwrap();
        let combat = Combat::new(&scene);
        let mut player = Self {
            scene,
            world: WorldDelivery::new(OWNER).unbuffered(),
            combat,
            frame: FIRST_TICK,
            view: VIEW,
            card: PlayerCard::default(),
            backlog: Backlog::default(),
            created: Vec::new(),
            shots: 0,
        };
        player.world.started = Some(FIRST_TICK);
        let viewer = PlayerAppearance {
            entity: OWNER,
            slot: 0,
            team: 0,
            spawn: 0,
            room: lucy_content::maps::SpawnChoice::First,
            card: &player.card,
        };
        let definition = player.scene.heroes().get(hero).unwrap();
        player
            .world
            .switch(
                &player.scene,
                &viewer,
                FIRST_TICK,
                RETAIL_QUANTA,
                OWNER | 1,
                (definition, SkinTheme::default()),
                true,
            )
            .unwrap();
        player.idle(60);
        let body = player.scene.heroes().get(hero).unwrap().body;
        let (feet, view) = pose.unwrap_or_else(|| (open_floor(&player.scene, body), VIEW));
        player.view = view;
        player.world.mover = Some(player.scene.player_mover_at(body, 0, feet, view.0).unwrap());
        player.idle(60);
        assert_eq!(player.world.current_hero(), Some(hero));
        player
    }

    fn step(&mut self, buttons: u32) {
        self.frame += 1;
        self.publish();
        let viewer = PlayerAppearance {
            entity: OWNER,
            slot: 0,
            team: 0,
            spawn: 0,
            room: lucy_content::maps::SpawnChoice::First,
            card: &self.card,
        };
        self.world.queue_commands(
            self.frame,
            &[Command {
                frame: self.frame,
                yaw: self.view.0,
                pitch: self.view.1,
                buttons,
                ..Command::default()
            }],
        );
        while self.world.has_input_work() {
            self.world
                .advance_input(&self.scene, &viewer, RETAIL_QUANTA, 64, None)
                .unwrap();
        }
        assert!(
            self.world.body_script.is_some(),
            "the body graph kept running"
        );
        self.shots += self.world.take_shots().len() + self.world.take_fired().len();
        self.admit();
        let candidates = self.combat.target_candidates(&self.scene);
        self.combat
            .spawned_mut()
            .advance(self.frame, candidates, std::iter::empty(), &[]);
        self.route();
        self.admit();
        self.publish();
    }

    fn idle(&mut self, frames: u32) {
        for _ in 0..frames {
            self.step(0);
        }
    }

    fn press(&mut self, button: u32) {
        self.step(button);
        self.step(0);
    }

    fn publish(&mut self) {
        let targets: Vec<_> = self
            .world
            .combat_target(&self.scene, 0)
            .into_iter()
            .collect();
        self.combat.record_poses(&self.scene, &targets, self.frame);
        let candidates = self.combat.target_candidates(&self.scene);
        self.scene.set_bot_target_candidates(&candidates);
        self.scene.set_placed_target_candidates(&candidates);
        self.world.set_target_candidates(&candidates);
        let mut variables = self.scene.entity_variables();
        variables.extend(self.combat.spawned_entity_variables());
        variables.extend(self.world.entity_variables());
        let variables = Arc::from(variables);
        self.scene.set_foreign_variables(&variables);
        self.combat.set_foreign_variables(&variables);
        self.world.set_map_variables(&variables);
    }

    fn admit(&mut self) {
        let changes = self.world.take_entity_changes();
        self.created
            .extend(changes.iter().filter_map(|change| match change {
                EntityChange::Create {
                    entity, creation, ..
                } => Some((*entity, creation.definition)),
                EntityChange::Destroy(_) => None,
            }));
        self.combat
            .spawned_mut()
            .change_entities(self.frame, changes);
    }

    fn route(&mut self) {
        {
            let mut worlds = [&mut self.world];
            let mut players = Players::new(&mut worlds, self.frame);
            let mut messages = players.take_messages();
            let mut ends = players.take_message_ends();
            let updates = players.take_message_updates();
            let (placed, placed_ends) = self.scene.take_placed_messages();
            messages.extend(placed);
            ends.extend(placed_ends);
            let spawned = self.combat.spawned_mut();
            let (sent, ended) = spawned.take_messages();
            messages.extend(sent);
            ends.extend(ended);
            let (mut bots, placed) = self.scene.message_recipients(self.frame);
            let mut recipients: [&mut dyn Recipients; 4] =
                [&mut players, &mut bots, placed, spawned];
            deliver(&mut self.backlog, messages, ends, &mut recipients);
            deliver_updates(&mut self.backlog, updates, &mut recipients);
        }
        let mut played = self.world.take_body_play_requests();
        played.extend(self.combat.spawned_mut().take_play_requests());
        for request in played {
            if self.combat.spawned_mut().play_script(&request, self.frame) {
                continue;
            }
            if self.world.play_on_body(&request) {
                continue;
            }
            self.scene.play_on_bot(&request, self.frame);
        }
        for body_move in self.world.take_body_moves() {
            self.world.apply_body_move(&body_move);
        }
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

    fn position(&self) -> [f64; 3] {
        self.world.mover.as_ref().unwrap().pose().position
    }

    fn selecting(&self, graph: u32, raw: u16) -> bool {
        self.snapshot().instances.values().any(|instance| {
            instance.graph == graph
                && instance.states.get(&raw).is_some_and(|state| {
                    state.active && matches!(state.kind, StateKind::PlacementPrompt { frozen: 0 })
                })
        })
    }

    fn open(&mut self, graph: u32, raw: u16, button: u32) {
        if button == ULTIMATE {
            let body = self.world.current_body().unwrap();
            let variables = self.world.entity_variables();
            let values = &variables
                .iter()
                .find(|(entity, _)| *entity == body)
                .unwrap()
                .1;
            let cost = match values.get(&338).unwrap() {
                ScriptValue::Float(value) => *value,
                ScriptValue::Integer(value) => *value as f64,
                other => panic!("ultimate cost {other:?}"),
            };
            assert!(cost > 0.0);
            self.world
                .body_script
                .as_mut()
                .unwrap()
                .runtime
                .set_entity_variables(&ScriptVariables::from([(
                    lucy_script::ultimate::ULT_CHARGE,
                    ScriptValue::Float(cost),
                )]))
                .unwrap();
        }
        self.press(button);
        // The longest fixed lead-in here is Photon Barrier's authored
        // 0.25 s wait (156B st0); allow its input/frame boundary too.
        for _ in 0..64 {
            if self.selecting(graph, raw) {
                break;
            }
            self.step(0);
        }
        assert!(
            self.selecting(graph, raw),
            "{graph:04X} st{raw} is selecting: {}",
            self.describe(graph)
        );
        // Nobody clicks in the frame the preview opens (1571's own lead-in,
        // st7, is 0.2 s).
        self.idle(16);
    }

    /// What `graph` is doing, for a failure's message.
    fn describe(&self, graph: u32) -> String {
        let snapshot = self.snapshot();
        let mut text = String::new();
        for (id, instance) in &snapshot.instances {
            if instance.graph != graph {
                continue;
            }
            let active: Vec<_> = instance
                .states
                .iter()
                .filter(|(_, state)| state.active)
                .map(|(raw, _)| raw)
                .collect();
            text += &format!(
                "\ninstance {id}: active states {active:?}\nvariables {:?}",
                instance.variables
            );
        }
        let here: Vec<_> = snapshot
            .diagnostics
            .iter()
            .filter(|item| item.site.graph == graph)
            .collect();
        let assumed: Vec<_> = snapshot
            .assumptions
            .iter()
            .filter(|item| item.site.graph == graph)
            .map(|item| (item.site.node, &item.class, item.answer))
            .collect();
        text + &format!(
            "\ndiagnostics {here:?}\nassumptions {assumed:?}\ncreated {:X?}",
            self.created
        )
    }

    fn actor_ids(&mut self, definition: u64) -> BTreeSet<u32> {
        self.combat
            .spawned_mut()
            .actors()
            .filter(|actor| actor.creation.definition == definition)
            .map(|actor| actor.entity)
            .collect()
    }

    fn actors_ready(&mut self, expected: &[ExpectedActor]) -> bool {
        let graphs = self.scene.shared_graphs();
        let spawned = self.combat.spawned_mut();
        expected.iter().all(|&(definition, graph, count)| {
            let actors: Vec<_> = spawned
                .actors()
                .filter(|actor| actor.creation.definition == definition)
                .collect();
            actors.len() == count
                && actors.iter().all(|actor| {
                    actor.frame().is_some_and(|frame| {
                        let head =
                            lucy_script::wire::read_full_head(frame.bits.as_bytes(), |graph| {
                                graphs
                                    .graph(u32::from(graph))
                                    .map(|graph| graph.header.states_bits)
                            })
                            .unwrap();
                        head.instances
                            .iter()
                            .any(|&(_, actual, _, _)| actual == graph)
                    })
                })
        })
    }

    fn confirm_actors(&mut self, graph: u32, raw: u16, button: u32, expected: &[ExpectedActor]) {
        let body = self.world.current_body().unwrap();
        for &(definition, _, _) in expected {
            assert!(self.actor_ids(definition).is_empty());
        }
        self.open(graph, raw, button);
        for &(definition, _, _) in expected {
            assert!(
                self.actor_ids(definition).is_empty(),
                "preview creates no pets"
            );
        }
        let shots = self.shots;
        self.press(FIRE);
        // Cast lead-outs include 0.1/0.25/0.35 s waits. This is a bounded
        // tick wait, never real time, and never another confirmation.
        for _ in 0..180 {
            if self.actors_ready(expected) {
                break;
            }
            self.step(0);
        }
        assert!(
            self.actors_ready(expected),
            "the confirmed actors run their authored graphs: {}",
            self.describe(graph)
        );
        assert_eq!(
            self.shots, shots,
            "confirmation must not also fire the ordinary weapon"
        );
        assert!(!self.selecting(graph, raw));
        assert_eq!(self.world.current_body(), Some(body));
        let graphs = self.scene.shared_graphs();
        for &(definition, _, count) in expected {
            let ids = self.actor_ids(definition);
            assert_eq!(ids.len(), count);
            let queued: BTreeSet<_> = self
                .created
                .iter()
                .filter(|&&(_, actual)| actual == definition)
                .map(|&(entity, _)| entity)
                .collect();
            assert_eq!(
                queued, ids,
                "native queued handles are the replicated actor handles"
            );
            for actor in self
                .combat
                .spawned_mut()
                .actors()
                .filter(|actor| actor.creation.definition == definition)
            {
                assert_eq!(actor.source.entity, body);
                assert_eq!(actor.source.graph, graph);
                let position = actor
                    .creation
                    .position
                    .expect("the authored creation has a position");
                assert!(position.into_iter().all(f64::is_finite));
                let roots = player_roots(graphs.entity_body(definition).unwrap(), &graphs).unwrap();
                let frame = actor.frame().unwrap();
                let head = lucy_script::wire::read_full_head(frame.bits.as_bytes(), |graph| {
                    graphs
                        .graph(u32::from(graph))
                        .map(|graph| graph.header.states_bits)
                })
                .unwrap();
                for root in roots {
                    assert!(
                        head.instances
                            .iter()
                            .any(|&(_, actual, _, _)| u32::from(actual) == root.graph)
                    );
                }
            }
            self.idle(16);
            assert_eq!(
                self.actor_ids(definition),
                ids,
                "creation is not replayed each tick"
            );
            assert_eq!(
                self.created
                    .iter()
                    .filter(|&&(_, actual)| actual == definition)
                    .count(),
                count
            );
        }
        assert_eq!(self.shots, shots);
        assert_eq!(self.world.current_body(), Some(body));
    }
}

/// Like hero_moves' open-direction fixture, choose actual clear map
/// geometry, not a fabricated floor or a retry of the ability. The three
/// rows cover a 10 m wide, 5 m deep walkable rectangle outside spawn;
/// Mei's five pillar probes must all see real floor there.
fn open_floor(scene: &PreparedScene, body: u64) -> [f64; 3] {
    let origin = scene.bots().first().unwrap().position;
    let rays = scene.map_rays();
    let walk = scene.walk_test(Some(body), 0);
    for z in [0.0, -4.0, 4.0, -8.0, 8.0] {
        for x in [0.0, -4.0, 4.0, -8.0, 8.0] {
            let start = [
                origin[0] as f32 + x,
                origin[1] as f32 + 2.0,
                origin[2] as f32 + z,
            ];
            let end = [start[0], start[1] - 4.0, start[2]];
            let Some(Some(hit)) = rays.placement_cast(&PlacementCast {
                start,
                end,
                radius: 0.0,
                profile: Some(0x0960_0000_0000_0107),
                ignore: &[],
            }) else {
                continue;
            };
            if hit.normal[1] < 0.999 {
                continue;
            }
            let feet = hit.point.map(f64::from);
            if [0.0, 2.5, 5.0].into_iter().all(|forward| {
                walk(
                    [feet[0] - 5.0, feet[1], feet[2] + forward],
                    [feet[0] + 5.0, feet[1], feet[2] + forward],
                )
            }) && walk(feet, [feet[0], feet[1], feet[2] + 5.0])
            {
                return feet;
            }
        }
    }
    panic!("no real open placement floor near the Practice Range bots");
}

#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn reaper_shadow_step_confirmation_moves_the_existing_body() {
    let mut player = PlacementPlayer::spawn(REAPER);
    let body = player.world.current_body().unwrap();
    player.open(0x00f2, 0, ABILITY_2);
    let from = player.position();
    let shots = player.shots;
    player.press(FIRE);
    // 00F2 node75 converts the confirmed #985 into world coordinates
    // before its native anchor is created. Check the real mover against
    // that authored destination, not just against the disappearing prompt.
    let destination = match player
        .snapshot()
        .instances
        .values()
        .find(|instance| instance.graph == 0x00f2)
        .unwrap()
        .variables
        .get(&985)
    {
        Some(ScriptValue::Vector(point)) => *point,
        other => panic!("Shadow Step's confirmed world destination {other:?}"),
    };
    // Reaper's graph owns the wind-up (#1723), direct move (00F2 node7),
    // and remaining cast time (#1722). Only observe the body mover here.
    for _ in 0..240 {
        if (player.position()[0] - from[0]).hypot(player.position()[2] - from[2]) > 1.0 {
            break;
        }
        player.step(0);
    }
    let to = player.position();
    assert!(
        (to[0] - from[0]).hypot(to[2] - from[2]) > 1.0,
        "Shadow Step moved {from:?} -> {to:?}: {}",
        player.describe(0x00f2)
    );
    assert!(
        (to[0] - destination[0]).hypot(to[2] - destination[2]) < 0.01,
        "the body reached the authored destination {destination:?}, not {to:?}"
    );
    assert_eq!(player.world.current_body(), Some(body));
    assert_eq!(player.world.current_hero(), Some(REAPER));
    assert_eq!(
        player.shots, shots,
        "the confirmation did not shoot Hellfire Shotguns"
    );
    player.idle(16);
    assert!((player.position()[0] - to[0]).hypot(player.position()[2] - to[2]) < 0.01);
    assert_eq!(player.world.current_body(), Some(body));
}

#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn symmetra_teleporter_confirmation_creates_both_real_endpoints() {
    let mut player = PlacementPlayer::spawn(SYMMETRA);
    // 1571 nodes3/70 create 272D/26F2; nodes13/71 play 158E/157D.
    player.confirm_actors(
        0x1571,
        39,
        ABILITY_2,
        &[
            (0x0400_0000_0000_272d, 0x158e, 1),
            (0x0400_0000_0000_26f2, 0x157d, 1),
        ],
    );
    let feet = player.position();
    let snapshot = player.snapshot();
    let prompt = snapshot
        .instances
        .values()
        .find(|instance| instance.graph == 0x1571)
        .and_then(|instance| instance.variables.get(&1626));
    let Some(&ScriptValue::Vector([x, y, z])) = prompt else {
        panic!("no confirmed far end: {prompt:?}");
    };
    // The far end stands 0.05 m over the prompt's point (node3), on the map
    // straight ahead. The near one (node70) is the selector's: the floor
    // 1.5 m ahead of her feet (node72's ray: feet + 1.5 up + 1.5 forward,
    // straight down).
    for (definition, expected) in [
        (0x0400_0000_0000_272d, [x, y + 0.05, z]),
        (0x0400_0000_0000_26f2, [feet[0], feet[1], feet[2] + 1.5]),
    ] {
        let position = player
            .combat
            .spawned_mut()
            .actors()
            .find(|actor| actor.creation.definition == definition)
            .and_then(|actor| actor.creation.position)
            .unwrap();
        assert!(
            position
                .iter()
                .zip(expected)
                .all(|(at, wanted)| (at - wanted).abs() < 0.01),
            "{definition:X} at {position:?}, not {expected:?}; feet {feet:?}"
        );
    }
    assert!((x - feet[0]).abs() < 0.01 && z > feet[2] + 4.0, "{x} {z}");
}

#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn symmetra_photon_barrier_confirmation_creates_the_real_barrier_pet() {
    let mut player = PlacementPlayer::spawn(SYMMETRA);
    // 156B st9 owns 26B0, and node13 plays its 156C graph on that handle.
    player.confirm_actors(0x156b, 33, ULTIMATE, &[(0x0400_0000_0000_26b0, 0x156c, 1)]);
}

#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn baptiste_matrix_confirmation_creates_the_real_matrix_pet() {
    let mut player = PlacementPlayer::spawn(BAPTISTE);
    // 1902 node54 creates 2B50; node55 plays 1909 on its #38 handle.
    player.confirm_actors(0x1902, 9, ULTIMATE, &[(0x0400_0000_0000_2b50, 0x1909, 1)]);
}

#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn mei_ice_wall_confirmation_runs_both_probes_and_creates_five_real_pillars() {
    let mut player = PlacementPlayer::spawn(MEI);
    // 0622 nodes133/136/139/142/145 create 0932, then each plays 0636.
    player.confirm_actors(0x0622, 0, ABILITY_2, &[(0x0400_0000_0000_0932, 0x0636, 5)]);
}

/// The two casts that made one pillar in the game (PlacementPrompts.md, "Real
/// Mei resource selected"): the preview's end unlinked the probes' outputs
/// before the pillars' gates read them. Mei's feet and view and the wall's
/// point are the captured ones.
#[test]
#[ignore = "requires the derived 104319 data and the Practice Range collision"]
fn mei_ice_wall_creates_five_pillars_at_the_captured_casts() {
    for (feet, point) in [
        (
            [54.565_429_687_5, 1.0, 42.147_460_937_5],
            [54.565_429_687_5, 38.192_893_981_933_594],
        ),
        (
            [51.299_804_687_5, 1.0, 22.968_75],
            [51.299_804_687_5, 19.014_095_306_396_484],
        ),
    ] {
        let mut player = PlacementPlayer::spawn_at(MEI, Some((feet, (-32768, 3277))));
        player.confirm_actors(0x0622, 0, ABILITY_2, &[(0x0400_0000_0000_0932, 0x0636, 5)]);
        // The pillars stand at #2478 + k * #6503 * #6274, k from -2 to 2
        // (pos133/136/139/142/145): 1.55 m apart (#6274 = 1.55 times the
        // body's scale of 1), across Mei's view along -z.
        let mut pillars: Vec<_> = player
            .combat
            .spawned_mut()
            .actors()
            .filter(|actor| actor.creation.definition == 0x0400_0000_0000_0932)
            .map(|actor| actor.creation.position.unwrap())
            .collect();
        pillars.sort_by(|a, b| a[0].total_cmp(&b[0]));
        for (k, pillar) in [-2.0, -1.0, 0.0, 1.0, 2.0].into_iter().zip(&pillars) {
            assert!(
                (pillar[0] - (point[0] + k * 1.55)).hypot(pillar[2] - point[1]) < 0.01,
                "{pillars:?} around {point:?}"
            );
        }
    }
}

/// Gravitic Flux's placement only: `1E41` pos23 confirms, and its success
/// plug turns the point into the world's (pos77, #2478) and starts the next
/// phase (pos30, #59 = 2). What lifts Sigma and his targets is another node.
/// The point is the real client's preview, from his place in the air: it is
/// 5 mm beside him, where the 0.115 m ball on his line of sight met a pillar.
#[test]
#[ignore = "requires the derived 104319 data and the Hanamura collision"]
fn sigma_gravitic_flux_confirmation_places_its_point() {
    let mut player = PlacementPlayer::spawn_as_the_client_stood(SIGMA);
    player.open(0x1e41, 7, ULTIMATE);
    assert_eq!(player.position(), [5.5, 2.933_593_75, -3.078_125]);
    let shots = player.shots;
    player.press(FIRE);
    assert!(!player.selecting(0x1e41, 7));
    let instance = player
        .snapshot()
        .instances
        .values()
        .find(|instance| instance.graph == 0x1e41)
        .unwrap();
    assert_eq!(
        instance.variables.get(&59),
        Some(&ScriptValue::Integer(2)),
        "the success plug ran"
    );
    assert_near(
        player.placed_at(0x1e41, 2478),
        [
            5.495_170_116_424_560_5,
            0.010_000_177_659_094_334,
            9.535_859_107_971_191,
        ],
    );
    assert_eq!(player.shots, shots);
}

/// The far end stands on the point the real client previewed. The first point
/// her search finds is nearer than the least distance (#11903, 4 m), so this
/// is also a retry with the aim raised.
#[test]
#[ignore = "requires the derived 104319 data and the Hanamura collision"]
fn symmetra_teleporter_goes_where_the_client_previewed_it() {
    let mut player = PlacementPlayer::spawn_as_the_client_stood(SYMMETRA);
    player.open(0x1571, 39, ABILITY_2);
    player.press(FIRE);
    assert_near(
        player.placed_at(0x1571, 1626),
        [5.5, 1.788_139_343_261_718_8e-7, 1.304_458_618_164_062_5],
    );
}

/// Shadow Step's marker, where the real client previewed it.
#[test]
#[ignore = "requires the derived 104319 data and the Hanamura collision"]
fn reaper_shadow_step_goes_where_the_client_previewed_it() {
    let mut player = PlacementPlayer::spawn_as_the_client_stood(REAPER);
    player.open(0x00f2, 0, ABILITY_2);
    player.press(FIRE);
    assert_near(
        player.placed_at(0x00f2, 985),
        [5.5, 1.788_139_343_261_718_8e-7, 1.338_155_269_622_802_7],
    );
}

/// Within 0.2 mm: the client's eye stood 0.04 mm above the hero's 1.3 m,
/// which moves a point 4 m away by 0.12 mm.
fn assert_near(point: [f64; 3], expected: [f64; 3]) {
    assert!(
        point
            .iter()
            .zip(expected)
            .all(|(at, wanted)| (at - wanted).abs() < 2e-4),
        "{point:?}, not {expected:?}"
    );
}
