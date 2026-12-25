//! Who a capture point counts: Quick Play Assault on Temple of Anubis, its
//! mode graph `0F4A`, its placeables and the players' bodies through a
//! room's ticks and message routing ([`crate::messages`]).

use super::*;
use crate::{
    combat::{Combat, PlayerHit, Shooter},
    match_flow::{ASSAULT, MatchState, Phase, SET_MATCH_TIME_MESSAGE},
    messages::{Backlog, HeldReach, Players, Recipients, deliver, deliver_held, deliver_updates},
    mode_script::{ModeRunner, held},
    scene_assets::install_collision_build,
};
use lucy_content::{
    heroes::ANA,
    maps::{MapCatalog, ObjectiveKind, SpawnChoice},
};
use lucy_script::{
    expr::to_float,
    mode::ModePlayer,
    vm::Unknowns,
    wire::{Value as ScriptValue, Variables},
};
use lucy_wire::entity::GAME_MODE_ENTITY;

const ANUBIS: u64 = 0x0800_0000_0000_005b;
const TICK: f64 = 0.016;
/// Point A's `0E8E`: its progress, and the bodies on it by team.
const POINT_A: u32 = 0x8000_0332;
const PROGRESS: u32 = 9866;
const ON_POINT: [u32; 2] = [9836, 9837];
/// How long a body of the point's own team counts once its aura knows it is
/// off the point or dead, in ticks: `0F00` waits `0E8E`'s #12049 (st4),
/// whose public default is 1 s, 62.5 ticks. The other team's bodies go at
/// once (rid9 compares the teams).
const LINGER: u32 = 63;

struct Player {
    team: u8,
    world: WorldDelivery,
}

struct Match {
    scene: PreparedScene,
    combat: Combat,
    mode: ModeRunner,
    players: Vec<Player>,
    card: PlayerCard,
    held_reach: HeldReach,
    backlog: Backlog,
    tick: u32,
    point_a: [f64; 3],
}

impl Match {
    /// The first round just began, nobody in it yet.
    fn start() -> Self {
        let runtime = lucy_testkit::runtime_dir();
        let mut assets = SceneAssets::load(&runtime)
            .unwrap()
            .with_collision_build(install_collision_build(lucy_testkit::game_dir()));
        assets.set_player_unknowns(Unknowns::Tolerate);
        let map = MapCatalog::load(runtime.join("data"))
            .unwrap()
            .game_map(ANUBIS, ASSAULT, "Assault", false, &[6, 6])
            .unwrap();
        let point_a = map
            .objectives_of(ObjectiveKind::Point)
            .next()
            .unwrap()
            .position;
        let mut scene = assets.prepare(map).unwrap();
        scene.advance_placed(FIRST_TICK, &[]);
        let mut mode = ModeRunner::start(&scene, FIRST_TICK, Vec::new());
        assert!(mode.holds_rooms(), "{:?}", mode.gaps());
        mode.start_match();
        let mut game = Self {
            combat: Combat::new(&scene),
            scene,
            mode,
            players: Vec::new(),
            card: PlayerCard::default(),
            held_reach: HeldReach::default(),
            backlog: Backlog::default(),
            tick: FIRST_TICK,
            point_a,
        };
        for phase in [Phase::Setup, Phase::Round] {
            game.set_clock(TICK);
            game.until(10, |game| game.state().phase == phase);
        }
        game
    }

    fn state(&self) -> MatchState {
        self.mode.match_state().unwrap()
    }

    /// Set Match Time (`08D8`).
    fn set_clock(&mut self, seconds: f64) {
        self.mode.receive_message(&GameMessage {
            sender: 0,
            target: GAME_MODE_ENTITY,
            message: SET_MATCH_TIME_MESSAGE,
            parameters: Variables::from([(0x017e, ScriptValue::Float(seconds))]),
        });
    }

    /// A Soldier: 76 of `team`, standing `offset` metres from A's middle.
    fn join(&mut self, team: u8, offset: f64) -> usize {
        let slot = self.players.len();
        let entity = 0xa000_0100 + 0x100 * slot as u32;
        let mut world = WorldDelivery::new(entity).unbuffered();
        let viewer = viewer(entity, team, &self.card);
        world.start(&self.scene, &viewer, self.tick).unwrap();
        let hero = self.scene.heroes().get(SOLDIER).unwrap();
        world
            .switch(
                &self.scene,
                &viewer,
                self.tick,
                RETAIL_QUANTA,
                entity | 1,
                (hero, SkinTheme::default()),
                true,
            )
            .unwrap();
        let [x, y, z] = self.point_a;
        let mover = self
            .scene
            .player_mover_at(hero.body, team, [x + offset, y, z], 0)
            .unwrap();
        world.mover = Some(mover);
        self.players.push(Player { team, world });
        slot
    }

    /// He leaves the match, as the room lets a player go.
    fn leave(&mut self, player: usize) {
        let mut player = self.players.remove(player);
        self.backlog.end(player.world.end_sends());
    }

    /// He picks Ana where he stands: a new body.
    fn change_hero(&mut self, player: usize) {
        let Player { team, world } = &mut self.players[player];
        let viewer = viewer(world.owner, *team, &self.card);
        let hero = self.scene.heroes().get(ANA).unwrap();
        let body = world.current_body().unwrap() + 1;
        let pick = (hero, SkinTheme::default());
        world
            .switch(
                &self.scene,
                &viewer,
                self.tick,
                RETAIL_QUANTA,
                body,
                pick,
                true,
            )
            .unwrap();
    }

    /// One tick of the room, as the game service's.
    fn step(&mut self) {
        self.tick += 1;
        let tick = self.tick;
        let now = self.now();
        let Self {
            scene,
            combat,
            mode,
            players,
            card,
            held_reach,
            backlog,
            ..
        } = self;
        let targets: Vec<_> = players
            .iter()
            .filter_map(|player| player.world.combat_target(scene, player.team))
            .collect();
        combat.record_poses(scene, &targets, tick);
        let candidates = combat.target_candidates(scene);
        scene.set_placed_target_candidates(&candidates);
        let mut variables = scene.entity_variables();
        for player in players.iter() {
            variables.extend(player.world.entity_variables());
        }
        let variables: Arc<[(u32, Variables)]> = variables.into();
        scene.set_foreign_variables(&variables);
        let auras = scene.take_placed_aura_changes();
        for player in players.iter_mut() {
            let world = &mut player.world;
            world.set_target_candidates(&candidates);
            world.set_map_variables(&variables);
            for change in &auras {
                if world.current_body() == Some(change.host()) {
                    world.change_aura(change);
                }
            }
            let viewer = viewer(world.owner, player.team, card);
            world
                .respawn_due(scene, &viewer, tick, now, RETAIL_QUANTA)
                .unwrap();
            let idle = Command {
                frame: tick,
                ..Command::default()
            };
            world.queue_commands(tick, &[idle]);
            while world.has_input_work() {
                world
                    .advance_input(scene, &viewer, RETAIL_QUANTA, 64, None)
                    .unwrap();
            }
        }
        scene.advance_placed(tick, &[]);
        mode.update_placeable_variables(&scene.placed_scripts().entity_variables());
        let seats = players
            .iter()
            .map(|player| ModePlayer {
                controller: player.world.owner,
                bodies: player.world.possession_bodies(),
                hero: player.world.current_hero(),
                team: i64::from(player.team),
            })
            .collect();
        let sent = mode.advance(tick, &Variables::new(), seats);

        let mut worlds: Vec<_> = players.iter_mut().map(|player| &mut player.world).collect();
        let mut bodies = Players::new(&mut worlds, tick);
        let (mut messages, mut ends) = scene.take_placed_messages();
        messages.extend(bodies.take_messages());
        messages.extend(sent);
        ends.extend(bodies.take_message_ends());
        ends.extend(mode.take_message_ends());
        let mut updates = bodies.take_message_updates();
        updates.extend(mode.take_message_updates());
        updates.extend(scene.take_placed_message_updates());
        scene.set_placed_mode_variables(mode.entity_variables().unwrap());
        let held = held(Some(mode));
        let (_, placed) = scene.message_recipients(tick);
        let mut recipients: [&mut dyn Recipients; 3] = [&mut bodies, placed, mode];
        deliver_held(&held, held_reach, &mut recipients);
        deliver(backlog, messages, ends, &mut recipients);
        deliver_updates(backlog, updates, &mut recipients);
    }

    /// Ticks until `done`, within `limit` seconds: how many.
    fn until(&mut self, limit: u32, mut done: impl FnMut(&Self) -> bool) -> u32 {
        let from = self.tick;
        while !done(self) {
            assert!(
                f64::from(self.tick - from) * TICK < f64::from(limit),
                "not within {limit} s: {:?}, {} of A, {:X?} on it",
                self.state(),
                self.progress(),
                self.on_point(),
            );
            self.step();
        }
        self.tick - from
    }

    fn now(&self) -> Duration {
        Duration::from_millis(u64::from(self.tick - FIRST_TICK) * 16)
    }

    fn kill(&mut self, player: usize) {
        let now = self.now();
        let world = &mut self.players[player].world;
        let body = world.current_body().unwrap();
        let hit = PlayerHit {
            body,
            shooter: Shooter {
                source: body,
                owner: Some(world.owner),
                team: 0,
                bot: false,
            },
            amount: 10_000.0,
            critical: false,
            loadout: None,
            frame: self.tick,
            world_tick: Some(self.tick),
            heal: false,
            pools: lucy_script::vitals::PoolKinds::ALL,
            tags: lucy_script::weapons::DamageTags::NONE,
            direction: None,
            environment: true,
            from: None,
            source: None,
            health_pack: false,
            kill: true,
        };
        let damage = world.damage_body(&self.scene, &hit, self.tick, now);
        assert!(damage.unwrap().killed);
    }

    fn alive(&self, player: usize) -> bool {
        !self.players[player].world.body_dead()
    }

    fn point(&self, id: u32) -> Option<ScriptValue> {
        let scripts = self.scene.placed_scripts().entity_variables();
        let (_, variables) = scripts.into_iter().find(|(entity, _)| *entity == POINT_A)?;
        variables.get(&id).cloned()
    }

    fn progress(&self) -> f64 {
        self.point(PROGRESS).as_ref().map_or(0.0, to_float)
    }

    /// The players A counts, by team.
    fn on_point(&self) -> [Vec<usize>; 2] {
        ON_POINT.map(|list| {
            let Some(ScriptValue::Array(bodies)) = self.point(list) else {
                return Vec::new();
            };
            bodies
                .iter()
                .map(|body| {
                    self.players
                        .iter()
                        .position(|player| {
                            player.world.current_body().map(ScriptValue::Entity)
                                == Some(body.clone())
                        })
                        .unwrap_or_else(|| panic!("{body:?} is no player's"))
                })
                .collect()
        })
    }
}

fn viewer(entity: u32, team: u8, card: &PlayerCard) -> PlayerAppearance<'_> {
    PlayerAppearance {
        entity,
        slot: i8::from(team == 1),
        team,
        spawn: 0,
        room: SpawnChoice::First,
        card,
    }
}

/// A defender who dies on the point counts for [`LINGER`] more, and doesn't
/// count again when he revives in his spawn room 10 s after his death: the
/// attacker's capture runs through his respawn at one attacker's rate, a
/// thirtieth of A a second (`0E8E` #12395). `0F00`'s `08AE` once came back
/// for one tick as he revived, and the point kept him, so the capture
/// stopped until he walked on and off again.
///
/// Before that, every other way off the point: a defender leaves the match
/// (gone at once), another is moved away (he counts for [`LINGER`] more),
/// and one who changes his hero counts once, with his new body.
#[test]
#[ignore = "requires the derived 104319 data and the install (Anubis' collision)"]
fn a_defender_who_died_on_the_point_does_not_hold_it_from_his_spawn() {
    let mut game = Match::start();
    let attacker = game.join(1, 1.0);
    let defender = game.join(0, -1.0);
    let moved = game.join(0, -2.0);
    let leaver = game.join(0, 2.0);
    // The point lists the bodies in its first tick, and their auras report
    // them in the second.
    game.step();
    game.step();
    assert_eq!(
        game.on_point(),
        [vec![defender, moved, leaver], vec![attacker]]
    );
    game.leave(leaver);
    game.step();
    assert_eq!(game.on_point(), [vec![defender, moved], vec![attacker]]);
    let [x, y, z] = game.point_a;
    let world = &mut game.players[moved].world;
    world.teleport_current([x, y, z - 40.0], None);
    let alone = [vec![defender], vec![attacker]];
    // His aura tests the area again in the next tick.
    assert_eq!(game.until(2, |game| game.on_point() == alone), 1 + LINGER);
    game.change_hero(defender);
    game.step();
    game.step();
    assert_eq!(game.on_point(), [vec![defender], vec![attacker]]);

    game.kill(defender);
    let empty = [vec![], vec![attacker]];
    assert_eq!(game.until(2, |game| game.on_point() == empty), LINGER);
    let (released, before) = (game.tick, game.progress());
    assert_eq!(game.until(11, |game| game.alive(defender)), 626 - LINGER);
    for _ in 0..62 {
        game.step();
        assert_eq!(game.on_point(), [vec![], vec![attacker]]);
    }
    let seconds = f64::from(game.tick - released) * TICK;
    let captured = game.progress() - before;
    assert!((captured - seconds / 30.0).abs() < 1e-5, "{captured}");
}

/// Overtime with two attackers and a defender on A: the first attacker dies
/// and revives in his spawn room, where he doesn't count, so once the second
/// is dead too nobody holds the overtime and its fuse (`0F4A` #6971, 5 s)
/// burns down to the end of the match.
#[test]
#[ignore = "requires the derived 104319 data and the install (Anubis' collision)"]
fn an_attacker_who_revived_does_not_hold_overtime_from_his_spawn() {
    let mut game = Match::start();
    let first = game.join(1, 1.0);
    let second = game.join(1, 2.0);
    let defender = game.join(0, -1.0);
    game.step();
    game.step();
    game.set_clock(TICK);
    game.until(1, |game| game.state().overtime);
    game.kill(first);
    game.step();
    assert_eq!(game.on_point(), [vec![defender], vec![second]]);
    assert_eq!(game.until(11, |game| game.alive(first)), 625);
    for _ in 0..62 {
        game.step();
        assert_eq!(game.on_point(), [vec![defender], vec![second]]);
    }
    assert_eq!(game.state().phase, Phase::Round);

    game.kill(second);
    game.step();
    assert_eq!(game.on_point(), [vec![defender], vec![]]);
    // 5 s are 312.5 ticks; the graph ends the round in the tick after the
    // fuse is out.
    let burnt = game.until(6, |game| game.state().phase == Phase::MatchEnd);
    assert_eq!(burnt, 313);
    assert_eq!(game.state().winner, Some(0));
}
