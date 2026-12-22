//! A Workshop script over a player's ticks ([`crate::workshop`]): C32S2,
//! the Doomfist parkour of Hanamura (the DPK archive), on Hanamura Assault
//! with one Doomfist, its actions as their graphs on the mode entity
//! ([`ModeRunner::workshop`]).

use super::*;
use crate::{
    combat::{PlayerHit, Shooter},
    match_flow::ASSAULT,
    messages::{Backlog, HeldReach, Players, Recipients, deliver, deliver_held},
    mode_script::{ModeRunner, held},
    scene_assets::install_collision_build,
    workshop::{WorkshopPlayer, WorkshopRun},
};
use lucy_content::maps::{GameModes, MODES_FILE, MapCatalog, SpawnChoice};
use lucy_script::{
    mode::ModePlayer,
    wire::{Value as ScriptValue, Variables},
};
use lucy_workshop::{Catalog, Logic, parse};

const DOOMFIST: u64 = 0x02e0_0000_0000_012f;
const CREATE_HUD_TEXT: u32 = 0x1d8a;
const CREATE_EFFECT: u32 = 0x1ce8;
/// Create Effect's entity (`1CE8` rid6 `STUStatescriptActionCreateEntity`)
/// and its scope there (st13).
const EFFECT_ENTITY: u64 = 0x0400_0000_0000_304a;
const EFFECT_SCOPE: u32 = 35;
/// Create HUD Text's scope on the mode entity (`1D8A` st36).
const HUD_TEXT_SCOPE: u32 = 31;
/// The command button of Ability 1, Doomfist's Rising Uppercut.
const ABILITY_1: u32 = 0x08;

struct Parkour {
    scene: PreparedScene,
    card: PlayerCard,
    world: WorldDelivery,
    mode: ModeRunner,
    run: WorkshopRun,
    logic: Logic,
    frame: u32,
    /// The room's message routing, as the game service's.
    held_reach: HeldReach,
    backlog: Backlog,
}

impl Parkour {
    /// C32S2 on Hanamura Assault, its player's Doomfist at his spawn.
    fn start() -> Self {
        let path =
            lucy_testkit::dpk_archive().join("workshop.codes/C32S2_OG_doom_parkur_hanamura.txt");
        Self::with_rules(&std::fs::read_to_string(path).unwrap())
    }

    /// The Workshop script `text` on Hanamura Assault, its player's
    /// Doomfist at his spawn.
    fn with_rules(text: &str) -> Self {
        let runtime = lucy_testkit::runtime_dir();
        let data = runtime.join("data");
        let catalog = Arc::new(Catalog::load(&data).unwrap());
        let logic = parse(text, &catalog).unwrap().logic;
        let maps = MapCatalog::load(&data)
            .unwrap()
            .with_modes(GameModes::load(data.join(MODES_FILE)).unwrap());
        let hanamura = maps
            .map_catalog()
            .into_iter()
            .find(|listing| listing.name == "Hanamura")
            .unwrap();
        let map = maps
            .game_map(hanamura.guid, ASSAULT, "Assault", false, &[6, 6])
            .unwrap();
        let mut assets = SceneAssets::load(&runtime)
            .unwrap()
            .with_collision_build(install_collision_build(lucy_testkit::game_dir()));
        assets.set_player_unknowns(lucy_script::vm::Unknowns::Tolerate);
        let scene = assets.prepare(map).unwrap();
        let card = PlayerCard::default();
        let mut world = WorldDelivery::new(OWNER).unbuffered();
        let viewer = viewer(&card);
        world.start(&scene, &viewer, FIRST_TICK).unwrap();
        let hero = scene.heroes().get(DOOMFIST).unwrap();
        world
            .switch(
                &scene,
                &viewer,
                FIRST_TICK,
                RETAIL_QUANTA,
                OWNER | 1,
                (hero, SkinTheme::default()),
                true,
            )
            .unwrap();
        let players = vec![ModePlayer {
            controller: OWNER,
            bodies: world.possession_bodies(),
            hero: world.current_hero(),
            team: 0,
        }];
        let mode = ModeRunner::workshop(&scene, FIRST_TICK, players).expect("a Workshop host");
        Self {
            run: WorkshopRun::new(&logic, catalog, 7),
            scene,
            card,
            world,
            mode,
            logic,
            frame: FIRST_TICK,
            held_reach: HeldReach::default(),
            backlog: Backlog::default(),
        }
    }

    /// One server tick: the player's idle command, the mode entity, the
    /// rules, the room's messages, a respawn that is due.
    fn tick(&mut self) {
        self.step(0);
    }

    /// One server tick with the player's command holding `buttons`.
    fn step(&mut self, buttons: u32) {
        self.frame += 1;
        let viewer = viewer(&self.card);
        self.world.queue_commands(
            self.frame,
            &[Command {
                frame: self.frame,
                buttons,
                ..Command::default()
            }],
        );
        while self.world.has_input_work() {
            self.world
                .advance_input(&self.scene, &viewer, RETAIL_QUANTA, 64, None)
                .unwrap();
        }
        let players = vec![ModePlayer {
            controller: OWNER,
            bodies: self.world.possession_bodies(),
            hero: self.world.current_hero(),
            team: 0,
        }];
        let sent = self.mode.advance(self.frame, &Variables::new(), players);
        let mut players = [WorkshopPlayer {
            controller: OWNER,
            slot: 0,
            team: 0,
            world: &mut self.world,
        }];
        self.run
            .step(self.frame, &self.scene, &mut self.mode, &mut players);
        assert_eq!(self.run.engine().faults(), [] as [String; 0]);
        // The room's messages, as the game service routes them
        // (`route_messages`): a dead body's `0C8E` takes `06FD` from the
        // mode graph and sends `0685`, which makes his respawn due.
        let held = held(Some(&self.mode));
        let mut worlds = [&mut self.world];
        let mut players = Players::new(&mut worlds, self.frame);
        let mut messages = players.take_messages();
        messages.extend(sent);
        let mut recipients: [&mut dyn Recipients; 2] = [&mut players, &mut self.mode];
        deliver_held(&held, &mut self.held_reach, &mut recipients);
        deliver(&mut self.backlog, messages, Vec::new(), &mut recipients);
        let now = self.now();
        // The mode entity's health changes (the Workshop's Kill), as the
        // game service applies them (`Combat::modify_health`: the mode
        // entity's are the environment's).
        let changes = self.mode.script_mut().unwrap().take_health_changes();
        for change in changes {
            if Some(change.target) == self.world.current_body() && !change.heal {
                self.damage(change.amount, change.kill);
            }
        }
        let viewer = self::viewer(&self.card);
        self.world
            .respawn_due(&self.scene, &viewer, self.frame, now, RETAIL_QUANTA)
            .unwrap();
        self.world
            .change_to_forced_hero(&self.scene, &viewer, self.frame, now, RETAIL_QUANTA)
            .unwrap();
    }

    /// The match time of the current tick.
    fn now(&self) -> Duration {
        Duration::from_millis(u64::from(self.frame - FIRST_TICK) * 16)
    }

    /// The environment kills his body (`Combat::environment_kill`), through
    /// the Invincible C32S2 keeps on him.
    fn kill(&mut self) {
        assert!(self.damage(10_000.0, true));
    }

    /// The environment deals `amount` to his body, a kill (which passes
    /// Invincible) or not; true: it died.
    fn damage(&mut self, amount: f64, kill: bool) -> bool {
        let body = self.world.current_body().unwrap();
        let hit = PlayerHit {
            body,
            shooter: Shooter {
                source: body,
                owner: None,
                team: 0,
                bot: false,
            },
            amount,
            critical: false,
            loadout: None,
            frame: self.frame,
            world_tick: Some(self.frame),
            heal: false,
            pools: lucy_script::vitals::HealedPools::ALL,
            tags: lucy_script::weapons::DamageTags::NONE,
            direction: None,
            environment: true,
            from: None,
            source: None,
            health_pack: false,
            kill,
        };
        let now = self.now();
        self.world
            .damage_body(&self.scene, &hit, self.frame, now)
            .unwrap()
            .killed
    }

    fn run(&mut self, seconds: f64) {
        for _ in 0..(seconds / 0.016).round() as u32 {
            self.tick();
        }
    }

    fn player_variable(&self, name: &str) -> ScriptValue {
        let index = self
            .logic
            .player_names
            .iter()
            .position(|item| item == name)
            .unwrap();
        self.world.workshop_variable(index as u8).unwrap()
    }

    fn global(&mut self, name: &str) -> ScriptValue {
        let index = self
            .logic
            .global_names
            .iter()
            .position(|item| item == name)
            .unwrap();
        self.mode
            .script_mut()
            .unwrap()
            .workshop_global(index as i64)
    }

    /// The first checkpoint's centre and radius (`QCPdata[0][3]`, `[4]`).
    fn first_checkpoint(&mut self) -> ([f64; 3], f64) {
        let ScriptValue::Array(checkpoints) = self.global("QCPdata") else {
            panic!("no checkpoint data");
        };
        let ScriptValue::Array(first) = &checkpoints[0] else {
            panic!("{:?}", checkpoints[0]);
        };
        let (ScriptValue::Vector(centre), radius) = (&first[3], &first[4]) else {
            panic!("{first:?}");
        };
        (*centre, number(radius))
    }

    fn feet(&self) -> [f64; 3] {
        self.world.mover.as_ref().unwrap().pose().position
    }

    fn velocity(&self) -> [f64; 3] {
        self.world.mover.as_ref().unwrap().pose().velocity
    }

    fn on_ground(&self) -> bool {
        self.world.mover.as_ref().unwrap().on_ground()
    }

    /// Puts the body's feet at `position`.
    fn place(&mut self, position: [f64; 3]) {
        let body = self.scene.heroes().get(DOOMFIST).unwrap().body;
        self.world.mover = Some(self.scene.player_mover_at(body, 0, position, 0).unwrap());
    }

    /// The mode entity's instances of `graph` and their scope ids.
    fn instances(&self, graph: u32) -> Vec<Option<u32>> {
        let ModeRunner::Graph { script, .. } = &self.mode else {
            panic!("no graph drives the mode entity");
        };
        script
            .snapshot()
            .unwrap()
            .instances
            .values()
            .filter(|instance| instance.graph == graph)
            .map(|instance| instance.scope.as_ref().map(|scope| scope.id))
            .collect()
    }
}

fn viewer(card: &PlayerCard) -> PlayerAppearance<'_> {
    PlayerAppearance {
        entity: OWNER,
        slot: 0,
        team: 0,
        spawn: 0,
        room: SpawnChoice::First,
        card,
    }
}

/// A Workshop number: False and True are 0 and 1 (Reset sets RunState to
/// False).
fn number(value: &ScriptValue) -> f64 {
    match value {
        ScriptValue::Float(value) => *value,
        ScriptValue::Integer(value) => *value as f64,
        ScriptValue::Bool(value) => f64::from(u8::from(*value)),
        ScriptValue::Null => 0.0,
        other => panic!("{other:?}"),
    }
}

/// The body's ultimate charge and cost, entity variables #342 and #338 of
/// its script.
fn ultimate(world: &WorldDelivery) -> (f64, f64) {
    let script = world.body_script.as_ref().unwrap();
    let snapshot = script.runtime.snapshot().unwrap();
    let read = |id| number(snapshot.variables.get(&id).unwrap_or(&ScriptValue::Null));
    (
        read(lucy_script::ultimate::ULT_CHARGE),
        read(lucy_script::ultimate::ULT_COST),
    )
}

/// Set Ultimate Charge (`1DAB`; C32S2's Meteor Strike easter egg sets 100
/// once): its scope on the player's controller opens one on his body
/// (`STU_69DBE90D(owner())`), whose rid8 sets #342e to the percent of the
/// cost #338e (the cost itself from 99.999 up) in the tick the action
/// runs, without the `14F2.025` message `0B8B` rid82 also takes.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-affected <install>)"]
fn the_workshop_sets_the_ultimate_charge_through_its_action_graph() {
    let mut game = Parkour::with_rules(
        "rule(\"half\")\n{\n\tevent\n\t{\n\t\tOngoing - Each Player;\n\t\tAll;\n\t\tAll;\n\t}\n\n\tactions\n\t{\n\t\tWait(1, Ignore Condition);\n\t\tSet Ultimate Charge(Event Player, 50);\n\t}\n}\n",
    );
    let (_, cost) = ultimate(&game.world);
    assert!(cost > 0.0);
    let half = cost * 50.0 * 0.010_000_001;
    let mut ticks = 0;
    while ultimate(&game.world).0 < half * 0.9 {
        game.tick();
        ticks += 1;
        assert!(ticks < 125, "no charge set: {:?}", ultimate(&game.world));
    }
    // The Wait's 1 s at 16 ms a tick, give or take the rule's start.
    assert!((62..=64).contains(&ticks), "{ticks} ticks");
    let (charge, _) = ultimate(&game.world);
    assert!((charge - half).abs() < 0.01, "{charge} of {cost}");
    // Ultimate Charge Percent reads it back.
    let percent = game
        .world
        .workshop_view(&game.scene)
        .unwrap()
        .ultimate_charge;
    assert!((percent - 50.0).abs() < 0.01, "{percent}");
}

/// Set Status `1C4B` again while the status runs takes the running scope
/// instance on the player's controller (`m_DED58406`, `vm/scopes.rs`): its
/// copy of the scope state is inactive (its begin aborted it), so the
/// reuse's event does nothing and the status ends when the first one's
/// duration does. Rooted is st10, scope 196: `#215` = the duration, a
/// Wait on it, then the instance exits.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-affected <install>)"]
fn a_second_set_status_takes_the_running_one_as_it_is() {
    const ROOTED_SCOPE: u32 = 196;
    let mut game = Parkour::with_rules(
        "rule(\"rooted\")\n{\n\tevent\n\t{\n\t\tOngoing - Each Player;\n\t\tAll;\n\t\tAll;\n\t}\n\n\tactions\n\t{\n\t\tSet Status(Event Player, Null, Rooted, 1);\n\t\tWait(0.5, Ignore Condition);\n\t\tSet Status(Event Player, Null, Rooted, 1);\n\t}\n}\n",
    );
    let mut ticks = 0;
    while game
        .world
        .controller_scope_instances(ROOTED_SCOPE)
        .is_empty()
    {
        game.tick();
        ticks += 1;
        assert!(ticks < 60, "no status");
    }
    let first = game.world.controller_scope_instances(ROOTED_SCOPE);
    let mut lasted = 0;
    while !game
        .world
        .controller_scope_instances(ROOTED_SCOPE)
        .is_empty()
    {
        assert_eq!(game.world.controller_scope_instances(ROOTED_SCOPE), first);
        game.tick();
        lasted += 1;
        assert!(lasted < 125, "the status never ended");
    }
    // The first one's 1 s at 16 ms a tick, not the second's 1.5 s.
    assert!((62..=64).contains(&lasted), "{lasted} ticks");
}

/// Start Forcing Player To Be Hero (`1A7B`) sends `0CBC` with the hero to
/// the player's controller, whose `0C90` rid302 takes it (#18557e, then
/// #940e for StateHero); the server makes the body: Doomfist becomes Ana
/// where he stands.
#[test]
#[ignore = "requires an Overwatch 1.74 install (just test-affected <install>)"]
fn forcing_a_hero_changes_the_players_body() {
    const ANA: u64 = 0x02e0_0000_0000_013b;
    let mut game = Parkour::with_rules(
        "rule(\"ana\")\n{\n\tevent\n\t{\n\t\tOngoing - Each Player;\n\t\tAll;\n\t\tAll;\n\t}\n\n\tactions\n\t{\n\t\tWait(0.5, Ignore Condition);\n\t\tStart Forcing Player To Be Hero(Event Player, Hero(Ana));\n\t}\n}\n",
    );
    assert_eq!(game.world.current_hero(), Some(DOOMFIST));
    let mut ticks = 0;
    while game.world.current_hero() != Some(ANA) {
        game.tick();
        ticks += 1;
        assert!(ticks < 60, "still {:X?}", game.world.current_hero());
    }
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3)
        .map(|axis| (a[axis] - b[axis]).powi(2))
        .sum::<f64>()
        .sqrt()
}

/// The player who joins is reset to the first checkpoint ("Player Joins"
/// calls Reset once he has spawned; Reset's CP Change teleports him to
/// `CPData[3]`, Teleport `1D45`'s scope on his controller moving the body),
/// and his HUD comes up: "Player HUD" creates six HUD texts within 4 s
/// (its waits are random, at most 2 + 2 s), each Create HUD Text `1D8A`
/// keeping its scope 31 on the mode entity for the clients' presenters;
/// "Player Joins" creates the checkpoint's ring (Create Effect `1CE8`).
/// The mode entity's frame, with all of it, can be made.
#[test]
#[ignore = "requires an Overwatch 1.74 install and the DPK archive (just test-dpk <install> <archive>)"]
fn dpk_archive_c32s2_resets_the_player_to_the_first_checkpoint_with_his_hud() {
    let mut parkour = Parkour::start();
    parkour.run(5.0);
    let (centre, radius) = parkour.first_checkpoint();
    assert!(
        distance(parkour.feet(), centre) <= radius + 0.5,
        "at {:?}, the checkpoint at {centre:?} ({radius} m)",
        parkour.feet()
    );
    let scopes = parkour
        .instances(CREATE_HUD_TEXT)
        .into_iter()
        .filter(|scope| *scope == Some(HUD_TEXT_SCOPE))
        .count();
    assert!(scopes >= 6, "{scopes} HUD texts");
    assert!(!parkour.instances(CREATE_EFFECT).is_empty());
    let gaps = parkour.mode.script_mut().unwrap().gaps();
    assert!(parkour.mode.project(None).is_some(), "{gaps:?}");
    // The ring: Create Effect made a `304A`, opened its scope 35 there
    // (`1CE8` st13, the presenters), and its frame can be sent.
    let rings: Vec<u32> = parkour
        .mode
        .created()
        .filter(|made| made.entity.definition == EFFECT_ENTITY && made.frame().is_some())
        .map(|made| made.entity.entity)
        .collect();
    let script = parkour.mode.script_mut().unwrap();
    assert!(
        rings.iter().any(|&ring| {
            script
                .created_script(ring)
                .and_then(|placed| placed.snapshot())
                .is_some_and(|snapshot| {
                    snapshot.instances.values().any(|instance| {
                        instance.graph == CREATE_EFFECT
                            && instance.scope.as_ref().map(|scope| scope.id) == Some(EFFECT_SCOPE)
                    })
                })
        }),
        "no ring among {rings:08X?}"
    );
}

/// The run's timer: leaving the first checkpoint in the air starts it
/// ("Timer Start": RunState 1, Chase Player Variable At Rate `1CCC` playing
/// `1CCF` on the controller, RunTime up 1 a second); landing outside the
/// checkpoint fails it in the tick it lands ("CP Clear / Fail", on Is On
/// Ground → CP Fail → Reset): back at the checkpoint, the chase stopped
/// (Stop Chasing `1CCE`'s `0DCF` ends the controller's `1CCF`), RunTime 0
/// and no longer moving.
#[test]
#[ignore = "requires an Overwatch 1.74 install and the DPK archive (just test-dpk <install> <archive>)"]
fn dpk_archive_c32s2_times_the_run_and_resets_it_on_a_fall() {
    let mut parkour = Parkour::start();
    parkour.run(5.0);
    let (centre, radius) = parkour.first_checkpoint();
    parkour.place([centre[0] + radius + 2.0, centre[1] + 12.0, centre[2]]);
    let mut started = None;
    let mut airborne = None;
    let mut ticks = 0;
    // A mover just put somewhere reads as grounded until it first moves:
    // the fall is seen from the first tick on.
    loop {
        parkour.tick();
        ticks += 1;
        assert!(ticks < 300, "never lands");
        if parkour.on_ground() {
            break;
        }
        if started.is_none() && number(&parkour.player_variable("RunState")) == 1.0 {
            started = Some(parkour.frame);
        }
        airborne = Some((parkour.frame, number(&parkour.player_variable("RunTime"))));
    }
    let (Some(started), Some((last, time))) = (started, airborne) else {
        let gaps = parkour.mode.script_mut().unwrap().gaps();
        panic!(
            "the timer didn't start in the air ({ticks} ticks, RunState {:?}, gaps {gaps:?})",
            parkour.player_variable("RunState")
        );
    };
    // The last tick in the air, before the landing's reset.
    let expected = f64::from(last - started) * 0.016;
    assert!(
        (time - expected).abs() <= 0.05,
        "RunTime {time} after {expected} s"
    );
    parkour.run(0.5);
    assert!(distance(parkour.feet(), centre) <= radius + 0.5);
    assert_eq!(number(&parkour.player_variable("RunTime")), 0.0);
    assert_eq!(number(&parkour.player_variable("RunState")), 0.0);
}

/// Level select: from the hub (checkpoint 0, whose ring list `QPos[0]`
/// holds the levels' first checkpoints), landing in level 1's ring
/// (checkpoint 1, 1.872 m, at (18.363, 4.117, 9.094)) clears it ("CP Clear
/// / Fail" → CP Clear: the checkpoint is 1, "First CP of a Level" sets the
/// level to 1, CP Change puts him at its centre). The hub's list is whole
/// only if MLVLicons' Abort returns to "Generate Global Data" (it ends the
/// subroutine, not the rule).
///
/// The player's first Reset ran on his spawn, before "Generate Global Data"
/// finished (here he spawns with the match; in a game he picks his hero
/// later), so his list was the hub's at that time: a fall resets him and
/// takes the hub's list again.
///
/// Level 1's first checkpoint (`Prime[1]` 78 = 2 × 3 × 13) locks Rocket
/// Punch and Rising Uppercut ("AbilityEnableDisable": Set Secondary Fire
/// Enabled and Set Ability 1 Enabled false): `1D3F` plays `1D42` on his
/// controller, whose scope on the possessed body (`STU_69DBE90D(owner())`)
/// stacks `#9535e` false there, which Doomfist's `0DD8` tests. The press
/// lifts him at 40 m/s when the uppercut runs
/// (`doomfists_grounded_slam_leaps_lands_and_ends`); here it doesn't.
#[test]
#[ignore = "requires an Overwatch 1.74 install and the DPK archive (just test-dpk <install> <archive>)"]
fn dpk_archive_c32s2_landing_in_level_ones_ring_selects_it() {
    const LEVEL_ONE: [f64; 3] = [18.363, 4.117, 9.094];
    let mut parkour = Parkour::start();
    parkour.run(5.0);
    let ScriptValue::Array(hub) = parkour.global("QPos") else {
        panic!("no checkpoint positions");
    };
    let ScriptValue::Array(levels) = &hub[0] else {
        panic!("{:?}", hub[0]);
    };
    // 11 levels: level 1 to 10 and the secret one.
    assert_eq!(levels.len(), 11);
    assert_eq!(levels[0], ScriptValue::Vector(LEVEL_ONE));
    let (centre, _) = parkour.first_checkpoint();
    // The ground below the hub's balcony, 2.1 m from level 1's centre.
    parkour.place([20.5, 5.0, 9.6]);
    parkour.run(1.5);
    assert!(distance(parkour.feet(), centre) < 1.0, "the fall reset him");
    parkour.place([18.5, 5.5, 9.1]);
    parkour.run(1.0);
    assert_eq!(number(&parkour.player_variable("Checkpoint")), 1.0);
    assert_eq!(number(&parkour.player_variable("Level")), 1.0);
    assert!(
        distance(parkour.feet(), LEVEL_ONE) < 0.5,
        "{:?}",
        parkour.feet()
    );
    let rises: Vec<f64> = (0..20)
        .map(|_| {
            parkour.step(ABILITY_1);
            parkour.velocity()[1]
        })
        .collect();
    assert!(rises.iter().all(|&vy| vy <= 0.0), "{rises:?}");
}

/// "Death Reset": Player Died → Respawn (`1383`: `06B6` {`0919` true} to
/// his body, whose `0C8E` rid14 sets #30857 and sends `0685` to the mode
/// at once, rid8 → rid6 → rid2), so the body revives on the next tick,
/// not after `0C8E`'s own count (#9575, at least 1 s, rid55 st34).
#[test]
#[ignore = "requires an Overwatch 1.74 install and the DPK archive (just test-dpk <install> <archive>)"]
fn dpk_archive_c32s2_respawns_a_killed_player_at_once() {
    let mut parkour = Parkour::start();
    parkour.run(5.0);
    let body = parkour.world.current_body().unwrap();
    parkour.kill();
    let mut ticks = 0;
    while parkour.world.body_dead() {
        parkour.tick();
        ticks += 1;
        assert!(ticks < 200, "no respawn");
    }
    // The tick after the kill: the rules see him dead (Player Died),
    // Respawn's `06B6` reaches his body, whose `0685` makes the respawn
    // due, and the same body revives, all in that tick.
    assert_eq!(ticks, 1);
    assert_eq!(parkour.world.current_body(), Some(body));
}

/// "Spectate | Uppercut + Slam + Ultimate": the chord stops the run's
/// timer and kills the player (Kill `1482`: its ModifyHealth on
/// `STU_CF348C08` of the player, his body, through the mode entity's
/// health changes) with respawning off (`1CE0`'s `0DE0` to `0C8E`), so he
/// stays dead; "Death Reset" waits for Spectate false. The chord pressed
/// again resurrects him (`1481` → `0A21` → `0C8E` rid76 `STU_621AF478`):
/// the same body where he lay, the timer going again. Before, Kill named no
/// body, and the run ended with the chord held, started over at once and
/// spectated again.
#[test]
#[ignore = "requires an Overwatch 1.74 install and the DPK archive (just test-dpk <install> <archive>)"]
fn dpk_archive_c32s2_spectates_with_the_time_paused() {
    const CHORD: u32 = 0x008 | 0x010 | 0x020;
    let mut parkour = Parkour::start();
    parkour.run(5.0);
    parkour.place([20.5, 5.0, 9.6]);
    parkour.run(1.5);
    parkour.place([18.5, 5.5, 9.1]);
    parkour.run(2.0);
    let body = parkour.world.current_body();
    let alive = |parkour: &Parkour| {
        parkour
            .world
            .workshop_view(&parkour.scene)
            .is_some_and(|view| view.alive)
    };
    for _ in 0..20 {
        parkour.step(CHORD);
    }
    assert!(!alive(&parkour));
    assert_eq!(parkour.player_variable("Spectate"), ScriptValue::Bool(true));
    let paused = number(&parkour.player_variable("RunTime"));
    parkour.run(2.0);
    assert!(!alive(&parkour), "respawned while spectating");
    assert_eq!(number(&parkour.player_variable("RunTime")), paused);
    let mut ticks = 0;
    while !alive(&parkour) {
        parkour.step(CHORD);
        ticks += 1;
        assert!(ticks < 20, "never resurrected");
    }
    parkour.run(1.0);
    assert_eq!(parkour.world.current_body(), body);
    assert!(
        distance(parkour.feet(), [18.363, 4.117, 9.094]) < 0.5,
        "{:?}",
        parkour.feet()
    );
    assert_eq!(
        parkour.player_variable("Spectate"),
        ScriptValue::Bool(false)
    );
    assert!(number(&parkour.player_variable("RunTime")) > paused);
}

/// The checkpoints reset Doomfist's cooldowns: Set Ability Cooldown
/// `2735` opens a scope on the player whose `STU_FFF26F80` writes the
/// value into the cooldown of the body's ability on the button (Seismic
/// Slam, logical button 36, `0B27`'s Ability), and Ability Cooldown reads
/// it. At level 1's checkpoint 1 a slam that lands outside the ring
/// starts its 6 s cooldown and fails the checkpoint in that tick ("CP
/// Clear / Fail" → CP Fail: back to the centre, Wait 0.08, then Reset
/// Ability CDs); the cooldown is 0 again 5 ticks later (the 0.08 s wait,
/// the scope's write reaching the body in the tick it opens), and the next
/// slam leaves the ground at once. Before, Set Ability Cooldown wrote
/// nothing and the slam waited out its cooldown.
#[test]
#[ignore = "requires an Overwatch 1.74 install and the DPK archive (just test-dpk <install> <archive>)"]
fn dpk_archive_c32s2_resets_the_slams_cooldown_at_a_checkpoint() {
    const ABILITY_2: u32 = 0x10;
    const SLAM: i64 = 36;
    let mut parkour = Parkour::start();
    parkour.run(5.0);
    parkour.place([20.5, 5.0, 9.6]);
    parkour.run(1.5);
    parkour.place([18.5, 5.5, 9.1]);
    parkour.run(1.0);
    assert_eq!(number(&parkour.player_variable("Checkpoint")), 1.0);
    let mut began = None;
    let mut reset = None;
    for tick in 0..200 {
        parkour.step(if tick < 3 { ABILITY_2 } else { 0 });
        let cooldown = parkour.world.ability_cooldown(SLAM);
        if began.is_none() && cooldown > 0.0 {
            began = Some((tick, cooldown));
        } else if began.is_some() && cooldown == 0.0 {
            reset = Some(tick);
            break;
        }
    }
    let (Some((began, _)), Some(reset)) = (began, reset) else {
        panic!("began {began:?}, reset {reset:?}");
    };
    assert_eq!(reset - began, 5);
    parkour.run(0.5);
    let rises: Vec<f64> = (0..6)
        .map(|tick| {
            parkour.step(if tick < 3 { ABILITY_2 } else { 0 });
            parkour.velocity()[1]
        })
        .collect();
    assert!(rises.iter().any(|&vy| vy > 0.0), "{rises:?}");
}

/// The rings and icons through level 1 and back to the hub, the user's
/// steps (2026-11-21). A checkpoint shows its next rings and their icons
/// ("Generate Rings": Create Effect, Create Icon, each kept in `Elements`
/// through Last Created Entity, `#20555e`), and "Destroy Elements" removes
/// the last checkpoint's first (Destroy Effect `1CE9`, Destroy Icon
/// `1C17`); the Skip CP arrow (Interact) goes when Interact is let go.
/// The hub's 10 level rings and icons, made at the start for the players
/// with `CPData[13]` ("Generate Global Data", Reevaluation Visible To),
/// stay up all along: out of the hub no player sees them, back at the hub
/// he does again. Before, Last Created Entity gave the list of every
/// effect and icon up (`#20554e`): each Destroy Effect removed every
/// effect, the level rings with it, and no Destroy Icon removed any icon;
/// a level ring's Visible To never followed the player, and its
/// reevaluation sent the radius the graph had frozen back as a value tree
/// the client's ring doesn't evaluate (no ring drawn).
#[test]
#[ignore = "requires an Overwatch 1.74 install and the DPK archive (just test-dpk <install> <archive>)"]
fn dpk_archive_c32s2_shows_only_the_current_checkpoints_rings_and_icons() {
    const ICON_ENTITY: u64 = 0x0400_0000_0000_304b;
    /// The effect scope's copies of Visible To (`1CE8` rid14) and of the
    /// radius (`#2101`, frozen to a number when the Reevaluation leaves it
    /// out: the client's ring reads it as it is).
    const EFFECT_VISIBLE_TO: u32 = 20176;
    const EFFECT_RADIUS: u32 = 2101;
    const NUMBER: u64 = 0x0D80_0000_0000_4876;
    const INTERACT: u32 = 0x004;
    const JUMP: u32 = 0x040;
    const ULTIMATE: u32 = 0x020;
    let made = |parkour: &mut Parkour, definition: u64| -> Vec<u32> {
        let script = parkour.mode.script_mut().unwrap();
        script
            .created()
            .iter()
            .filter(|made| made.definition == definition)
            .map(|made| made.entity)
            .collect()
    };
    // The effects whose Visible To copy is the list `visible`, inside
    // Number as the engine sends a filtered player array, and whose radius
    // is a number.
    let rings_visible_to = |parkour: &mut Parkour, visible: Vec<ScriptValue>| -> usize {
        let copy = lucy_script::expr::workshop_tree(NUMBER, vec![ScriptValue::Array(visible)]);
        let effects = made(parkour, EFFECT_ENTITY);
        let script = parkour.mode.script_mut().unwrap();
        effects
            .into_iter()
            .filter(|&effect| {
                script
                    .created_script(effect)
                    .and_then(|placed| placed.snapshot())
                    .is_some_and(|snapshot| {
                        snapshot.instances.values().any(|instance| {
                            instance.scope.as_ref().map(|scope| scope.id) == Some(EFFECT_SCOPE)
                                && instance.variables.get(&EFFECT_VISIBLE_TO) == Some(&copy)
                                && matches!(
                                    instance.variables.get(&EFFECT_RADIUS),
                                    Some(ScriptValue::Float(_))
                                )
                        })
                    })
            })
            .count()
    };
    let elements = |parkour: &Parkour| -> Vec<u32> {
        let ScriptValue::Array(items) = parkour.player_variable("Elements") else {
            return Vec::new();
        };
        items
            .iter()
            .filter_map(|item| match item {
                ScriptValue::Entity(entity) => Some(*entity),
                ScriptValue::Float(_) | ScriptValue::Integer(_) | ScriptValue::Bool(false) => None,
                other => panic!("an element is no entity: {other:?}"),
            })
            .collect()
    };
    let press = |parkour: &mut Parkour, button: u32| {
        for _ in 0..10 {
            parkour.step(INTERACT);
        }
        for _ in 0..3 {
            parkour.step(INTERACT | button);
        }
        for _ in 0..10 {
            parkour.step(INTERACT);
        }
        parkour.run(1.0);
    };
    let player = || vec![ScriptValue::Entity(OWNER)];
    let mut parkour = Parkour::start();
    parkour.run(5.0);
    let hub_icons = made(&mut parkour, ICON_ENTITY);
    assert_eq!(hub_icons.len(), 10);
    assert_eq!(rings_visible_to(&mut parkour, player()), 10);
    parkour.place([20.5, 5.0, 9.6]);
    parkour.run(1.5);
    parkour.place([18.5, 5.5, 9.1]);
    parkour.run(1.0);
    for checkpoint in 1..=6 {
        if checkpoint > 1 {
            press(&mut parkour, JUMP);
        }
        assert_eq!(
            number(&parkour.player_variable("Checkpoint")),
            f64::from(checkpoint)
        );
        let shown = elements(&parkour);
        assert!(!shown.is_empty());
        let mut expected: Vec<u32> = hub_icons.clone();
        expected.extend(
            made(&mut parkour, ICON_ENTITY)
                .into_iter()
                .filter(|icon| shown.contains(icon)),
        );
        let effects = made(&mut parkour, EFFECT_ENTITY);
        assert!(
            shown
                .iter()
                .all(|element| effects.contains(element) || expected.contains(element)),
            "checkpoint {checkpoint}: {shown:08X?} not all up"
        );
        assert_eq!(
            made(&mut parkour, ICON_ENTITY),
            expected,
            "checkpoint {checkpoint}"
        );
        assert_eq!(rings_visible_to(&mut parkour, Vec::new()), 10);
    }
    // Reset (Interact + Ultimate): back at the hub, his checkpoint's rings
    // and icons go, the level rings show again.
    press(&mut parkour, ULTIMATE);
    assert_eq!(number(&parkour.player_variable("Checkpoint")), 0.0);
    assert_eq!(made(&mut parkour, ICON_ENTITY), hub_icons);
    assert_eq!(rings_visible_to(&mut parkour, player()), 10);
}
